//! Saved sessions and OpenSSH config import.
//!
//! v0.2 storage is a single TOML file in the platform's app-data directory (written atomically). It holds no secrets:
//! passwords and keys stay in the OS keychain / ssh-agent / key files (ENGINEERING_RULES §5). The SQLite store and linked TOML
//! folders of UI_SPEC §7 replace this file in M07 without changing the `Entry` model.

#![forbid(unsafe_code)]

pub mod agent_class;
pub mod bulk;
pub mod code_page;
pub mod csv;
pub mod demo;
pub mod detect;
pub mod electerm;
pub mod env_labels;
pub mod folder_sign_in;
pub mod ftp;
mod gateway;
mod hops;
pub mod icon;
#[cfg(test)]
mod import_tests;
pub mod kitty;
pub mod last;
pub mod look;
pub mod moba_saved;
pub mod mobaxterm;
pub mod mosh;
pub mod mremoteng;
pub mod putty;
pub mod query;
pub mod rdcman;
pub mod rdm;
pub mod rdp_file;
pub mod remmina;
pub mod removed;
pub mod rlogin;
pub mod s3;
pub mod securecrt;
pub mod ssh_config;
pub mod superputty;
pub mod tabby;
pub mod terminal;
pub mod tool;
pub mod web;
pub mod windterm;
pub mod workspaces;
mod xml;
pub mod xshell;
mod yaml;

pub use agent_class::{EnvClass, LabelState, agent_class};
pub use folder_sign_in::{
    Agreed, BecomeRoot, FolderSignIn, Offer, Own, Preview, Resolved, SignInWith, Source, State,
    folder_says,
};
pub use gateway::{RDP_GATEWAY_PORT, RdpGateway};
pub use mosh::{MoshClient, MoshOptions};

use folder_sign_in::SignIns;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Where a session comes from; imported entries are read-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    #[default]
    Saved,
    SshConfig,
}

/// Session type (the icon row of the session editor). Only types that really work are listed; new ones are
/// added together with their transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Ssh,
    /// Local shell on this machine (`host` unused).
    Local,
    /// Serial console (`serial` holds the port and line settings; `host` unused).
    Serial,
    /// Telnet (cleartext): `host`, and `port` (default 23).
    Telnet,
    /// Remote Desktop, opened in the system client (SESS-111): `host`, `user`, `port` (default 3389), `desktop`.
    Rdp,
    /// VNC, opened in the system viewer (SESS-111): `host`, `port` (default 5900), `desktop`.
    Vnc,
    /// Mosh, through the external `mosh` client (PROTO-002) or MyXterm's own Mosh-compatible one (PROTO-112): `host`,
    /// `user`, `port` (the SSH port, default 22).
    Mosh,
    /// A device web page, opened in a MyXterm tab (PROTO-008, issue #301): `web` holds the address;
    /// `host` is the address's host as the parser gives it ([`web::parse_url`]); `user` is the login name to copy.
    /// A file with one is file version 3 ([`FILE_VERSION`]).
    Web,
    /// Files over FTP or FTPS, opened in a Commander tab (PROTO-006, issue #474): `host`, `user`, `port` (default
    /// 21), `ftp`. A file with one is file version 4 ([`FILE_VERSION`]).
    Ftp,
    /// Files in S3 buckets (PROTO-007): `s3`, `user` (the access key ID), and for an S3-compatible server `host` and
    /// `port`. A file with one is file version 5 ([`FILE_VERSION`]).
    S3,
    /// rlogin, or one command over rsh (PROTO-101; cleartext, for old systems): `host`, `user`, `port` (default 513 or
    /// 514), `rlogin`. A file with one is file version 9 ([`FILE_VERSION`]).
    Rlogin,
}

impl Kind {
    pub fn is_default(&self) -> bool {
        *self == Kind::Ssh
    }

    /// Display name ("SSH", "RDP" …).
    pub fn name(self) -> &'static str {
        match self {
            Kind::Ssh => "SSH",
            Kind::Local => "Local shell",
            Kind::Serial => "Serial",
            Kind::Telnet => "Telnet",
            Kind::Rdp => "RDP",
            Kind::Vnc => "VNC",
            Kind::Mosh => "Mosh",
            Kind::Web => "Web",
            Kind::Ftp => "FTP",
            Kind::S3 => "S3",
            Kind::Rlogin => "Rlogin",
        }
    }

    /// RDP or VNC: opened in an external client, never in a terminal tab.
    pub fn is_remote_desktop(self) -> bool {
        matches!(self, Kind::Rdp | Kind::Vnc)
    }

    /// A web session: opened in a web tab, never a terminal, never a jump, tunnel or proxy carrier, never
    /// in broadcast, Run on N, logging, split or duplicate (review M10). The app builds no
    /// MCP profiles from saved sessions yet; when it does, it must take SSH sessions only.
    pub fn is_web(self) -> bool {
        self == Kind::Web
    }

    /// An FTP or FTPS session: opened in a Commander tab with its own connection, never a terminal, never a jump,
    /// tunnel or proxy carrier.
    pub fn is_ftp(self) -> bool {
        self == Kind::Ftp
    }

    /// An S3 session: files only, as [`Kind::is_ftp`].
    pub fn is_s3(self) -> bool {
        self == Kind::S3
    }

    /// Files and nothing else: opened in a Commander tab with a connection of its own ([`Kind::is_ftp`],
    /// [`Kind::is_s3`]).
    pub fn files_only(self) -> bool {
        self.is_ftp() || self.is_s3()
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Default telnet port.
pub const TELNET_PORT: u16 = 23;
/// Default Remote Desktop port.
pub const RDP_PORT: u16 = 3389;
/// Default VNC port (display :0).
pub const VNC_PORT: u16 = 5900;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Parity {
    #[default]
    None,
    Odd,
    Even,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Flow {
    #[default]
    None,
    /// Hardware flow control.
    RtsCts,
    /// Software flow control.
    XonXoff,
}

fn default_baud() -> u32 {
    9600
}
fn is_default_baud(b: &u32) -> bool {
    *b == 9600
}
fn default_data_bits() -> u8 {
    8
}
fn is_default_data_bits(b: &u8) -> bool {
    *b == 8
}
fn default_stop_bits() -> u8 {
    1
}
fn is_default_stop_bits(b: &u8) -> bool {
    *b == 1
}
fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Serial port and line settings (SER-001). Defaults are 9600 8N1 without flow control; only what differs is
/// written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SerialOptions {
    /// `/dev/cu.usbserial-1410`, `/dev/ttyUSB0`, `COM3`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub port: String,
    #[serde(default = "default_baud", skip_serializing_if = "is_default_baud")]
    pub baud: u32,
    #[serde(
        default = "default_data_bits",
        skip_serializing_if = "is_default_data_bits"
    )]
    pub data_bits: u8,
    #[serde(default, skip_serializing_if = "is_default")]
    pub parity: Parity,
    #[serde(
        default = "default_stop_bits",
        skip_serializing_if = "is_default_stop_bits"
    )]
    pub stop_bits: u8,
    #[serde(default, skip_serializing_if = "is_default")]
    pub flow: Flow,
    /// BREAK length in milliseconds; `None` = 250 ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub break_ms: Option<u32>,
    /// Keep DTR and RTS off while the port is open (SER-104); some boards restart when they go on.
    #[serde(default, skip_serializing_if = "is_default")]
    pub lines_off: bool,
}

impl Default for SerialOptions {
    fn default() -> Self {
        SerialOptions {
            port: String::new(),
            baud: default_baud(),
            data_bits: default_data_bits(),
            parity: Parity::None,
            stop_bits: default_stop_bits(),
            flow: Flow::None,
            break_ms: None,
            lines_off: false,
        }
    }
}

impl SerialOptions {
    pub fn is_default(&self) -> bool {
        *self == SerialOptions::default()
    }

    /// "9600 8N1", with the flow control when it isn't none: "115200 8N1 RTS/CTS".
    pub fn summary(&self) -> String {
        let p = match self.parity {
            Parity::None => 'N',
            Parity::Odd => 'O',
            Parity::Even => 'E',
        };
        let flow = match self.flow {
            Flow::None => "",
            Flow::RtsCts => " RTS/CTS",
            Flow::XonXoff => " XON/XOFF",
        };
        format!(
            "{} {}{p}{}{flow}",
            self.baud, self.data_bits, self.stop_bits
        )
    }
}

/// "Advanced SSH settings" of the session editor. Every option maps to one structured `ssh -o` argument;
/// nothing is passed through a shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SshOptions {
    #[serde(default, skip_serializing_if = "is_false")]
    pub compression: bool,
    /// X11 forwarding (SSH-018). Untrusted unless `x11_trusted` is set too: see [`SshOptions::x11_mode`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub x11: bool,
    /// Trusted X11 forwarding: remote X clients get full access to the local display. Written only when set, so
    /// files with untrusted or no forwarding stay readable by earlier versions.
    #[serde(default, skip_serializing_if = "is_false")]
    pub x11_trusted: bool,
    /// With `x11`, on Windows and the built-in engine: MyXterm's own X server instead of one on this computer, and
    /// then `x11_trusted` says nothing. The user's choice on this computer: never from an import, never synced.
    /// Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x11_own: Option<OwnXServer>,
    /// Agent forwarding (`ForwardAgent`): off by default, shown with a warning in the editor.
    #[serde(default, skip_serializing_if = "is_false")]
    pub agent_forwarding: bool,
    /// With `agent_forwarding`: whether each use is asked about (SSH-017). `None` in files of earlier versions: the
    /// built-in engine asks, the system's `ssh`, which can't, forwards as it always did. See
    /// [`SshOptions::agent_forward`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_forwarding_use: Option<AgentUse>,
    /// Which keys the server may see and use: fingerprints (`SHA256:…`), or [`ALL_AGENT_KEYS`] alone. Empty: the key that
    /// signed in. The user's choice on this computer: never from an import, never synced or taken from a team.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_forwarding_keys: Vec<String>,
    /// `ServerAliveInterval` in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keepalive_secs: Option<u32>,
    /// Command run on the remote instead of the login shell (`RemoteCommand`), e.g. `sudo -i`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_command: Option<String>,
    /// `ConnectTimeout` in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_timeout_secs: Option<u32>,
    /// Which SSH implementation opens the terminal, as the file says it: `None` is the default of whatever system reads
    /// it. A choice stays in the file also where it is the default, as another computer has another one (Windows and
    /// macOS). What runs here: [`Self::engine`]; what a form saves: [`Self::choose_engine`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine: Option<Engine>,
    /// ProxyCommand as an argv list (SSH-010): element 0 is the program (absolute path or bare name), each later
    /// element one argument; `%h %p %r %%` are filled in. Never a shell string. Exclusive with `proxy`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proxy_command: Vec<String>,
    /// SOCKS5 / HTTP CONNECT proxy in front of the first hop (SSH-010).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy: Option<Proxy>,
    /// Older algorithms for old network equipment (#346, SSH-015): off by default, each switch separate, for this
    /// session's target only. Written only when one is on, so files without them stay readable by 0.1.3, which
    /// refuses unknown keys.
    #[serde(default, skip_serializing_if = "SshLegacy::is_off")]
    pub legacy: SshLegacy,
    /// Port forwards that run over this session's own connection while its terminal is open (issue #335, phase 1).
    /// Written only when there are any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forwards: Vec<SessionForward>,
    /// "Never reconnect automatically" (issue #327, Fable S2): this session waits for R even with the app-wide
    /// automatic reconnect on (a bastion that bans on repeated sign-ins). Written only when set, so files without it
    /// stay readable by earlier versions, which refuse unknown keys.
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_auto_reconnect: bool,
    /// "Ask for credentials on connect" (issue #465): the user name is asked each time and the saved credential isn't
    /// used, so nothing connects this session with nobody there. Written only when set: earlier versions refuse the
    /// file instead of signing in with the saved credential.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ask_sign_in: bool,
    /// The host monitor (MON-001) leaves this session's host alone. Written only when set.
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_monitor: bool,
    /// OpenSSH user certificate (`CertificateFile`, SSH-006) for this session's key or one the agent holds. Without it a
    /// `-cert.pub` file beside the key is used. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate_file: Option<String>,
    /// "Open as: Files only" (SFTP-110): the session opens the two-panel file manager over a connection with no terminal
    /// and no shell, for accounts that have none. Written only when set: files without it stay readable by earlier
    /// versions, and those refuse a file with it instead of asking such an account for a shell.
    #[serde(default, skip_serializing_if = "is_false")]
    pub files_only: bool,
    /// Variables sent to the server at sign-in, each `NAME=value` (`SetEnv`, SSH-103). The server takes only the names
    /// its `AcceptEnv` allows. Plain text in this file. Checked by [`check_env`]. Written only when there are any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    /// "Send root password" (AUTO-107): what the button beside the question of `su -` or `sudo -i` sends. The user's
    /// choice on this computer: never from an import, a sync, a team or a restored backup. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_password: Option<RootPassword>,
}

/// The saved password a session may send to `su` or `sudo` ([`SshOptions::root_password`]). Whether it may be typed into a
/// terminal at all, and for which host, is in the credential itself, where no file can say otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootPassword {
    /// Id of the named credential.
    pub credential: String,
    /// The host's keys when it was chosen (SHA-256 fingerprints): with another key nothing is offered.
    pub keys: Vec<String>,
    /// It was sent, and nobody knows whether it was right: not offered again until the user says so, or wrong passwords
    /// add up until the account is locked.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unsure: bool,
}

/// [`SshOptions::agent_forwarding_keys`]: every key of the agent.
pub const ALL_AGENT_KEYS: &str = "all";

/// How a server may use the forwarded agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", from = "String")]
pub enum AgentUse {
    /// A question in the pane before each use.
    Ask,
    Always,
}

impl From<String> for AgentUse {
    /// What this version doesn't know is the careful one.
    fn from(s: String) -> AgentUse {
        match s.as_str() {
            "always" => AgentUse::Always,
            _ => AgentUse::Ask,
        }
    }
}

/// What a session forwards ([`SshOptions::agent_forward`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentForward {
    pub how: AgentUse,
    pub keys: AgentKeys,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentKeys {
    /// The one that signed in.
    SignedIn,
    /// These fingerprints.
    Only(Vec<String>),
    All,
}

impl SshOptions {
    /// Agent forwarding as the session says it; `None`: off.
    pub fn agent_forward(&self) -> Option<AgentForward> {
        self.agent_forwarding.then(|| AgentForward {
            how: self.agent_forwarding_use.unwrap_or(AgentUse::Ask),
            keys: match &self.agent_forwarding_keys[..] {
                [] => AgentKeys::SignedIn,
                [all] if all == ALL_AGENT_KEYS => AgentKeys::All,
                some => AgentKeys::Only(some.to_vec()),
            },
        })
    }

    /// Whether the session asks for something the system's `ssh` can't do, which hands the whole agent on without a word:
    /// it was saved with "Ask", or with chosen keys.
    pub fn agent_needs_builtin(&self) -> bool {
        self.agent_forwarding
            && (self.agent_forwarding_use == Some(AgentUse::Ask)
                || self
                    .agent_forwarding_keys
                    .iter()
                    .any(|k| k != ALL_AGENT_KEYS))
    }

    /// Off, with everything that belongs to it.
    pub fn no_agent_forwarding(&mut self) {
        self.agent_forwarding = false;
        self.agent_forwarding_use = None;
        self.agent_forwarding_keys.clear();
    }
}

/// The fingerprints of [`SshOptions::agent_forwarding_keys`] as typed, separated by spaces, commas or lines. `Err`: the
/// word that is none, or `None` when there is no word at all.
pub fn parse_agent_keys(text: &str) -> Result<Vec<String>, Option<String>> {
    let mut keys: Vec<String> = Vec::new();
    for k in text.split([' ', ',', ';', '\n', '\t']) {
        if k.is_empty() || keys.iter().any(|have| have == k) {
            continue;
        }
        let ok = (k.strip_prefix("SHA256:")).is_some_and(|h| {
            h.len() == 43
                && (h.bytes()).all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
        });
        if !ok || keys.len() == MAX_AGENT_KEYS {
            return Err(Some(k.chars().take(64).collect()));
        }
        keys.push(k.to_string());
    }
    if keys.is_empty() {
        return Err(None);
    }
    Ok(keys)
}

/// Most keys one session may choose.
const MAX_AGENT_KEYS: usize = 32;

/// What the remote X programs may do in MyXterm's own X server ([`SshOptions::x11_own`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OwnXServer {
    /// What the X SECURITY extension leaves an untrusted program.
    Limited,
    /// Every function of the server; some programs need it. In both modes they see each other's windows.
    Full,
}

/// Most variables one session may send.
pub const MAX_ENV: usize = 32;

/// Why [`SshOptions::env`] can't be used. No variant carries a value: it may be private.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvProblem {
    TooMany,
    /// Not `NAME=value`, or the name has something else than letters, digits and `_`.
    Name(String),
    /// `TERM` goes with the terminal itself (the session's terminal type).
    Term,
    /// The same name twice.
    Twice(String),
    /// Longer than 1,024 bytes, or with a control character.
    Value(String),
}

/// The variables as name and value, in their order.
pub fn check_env(env: &[String]) -> Result<Vec<(&str, &str)>, EnvProblem> {
    if env.len() > MAX_ENV {
        return Err(EnvProblem::TooMany);
    }
    let mut out: Vec<(&str, &str)> = Vec::with_capacity(env.len());
    for e in env {
        let (name, value) = e.split_once('=').unwrap_or((e, ""));
        let shown = || name.chars().filter(|c| !c.is_control()).take(40).collect();
        let good = name.len() <= 64
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && !name.is_empty()
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !good || !e.contains('=') {
            return Err(EnvProblem::Name(shown()));
        }
        if name == "TERM" {
            return Err(EnvProblem::Term);
        }
        if out.iter().any(|(n, _)| *n == name) {
            return Err(EnvProblem::Twice(shown()));
        }
        if value.len() > 1024 || value.chars().any(char::is_control) {
            return Err(EnvProblem::Value(shown()));
        }
        out.push((name, value));
    }
    Ok(out)
}

/// Most forwards one session may have.
pub const MAX_SESSION_FORWARDS: usize = 16;

/// A session forward's direction, as in `ssh -L / -R / -D`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardKind {
    /// `-L`: listen on this machine, connect to `to` from the SSH server.
    Local,
    /// `-R`: the SSH server listens, connections come back and go to `to` from this machine.
    Remote,
    /// `-D`: a SOCKS5 proxy on this machine; the SSH server makes the connections.
    Dynamic,
}

impl ForwardKind {
    pub fn letter(self) -> char {
        match self {
            ForwardKind::Local => 'L',
            ForwardKind::Remote => 'R',
            ForwardKind::Dynamic => 'D',
        }
    }
}

fn default_forward_bind() -> String {
    "127.0.0.1".into()
}

fn is_default_forward_bind(b: &String) -> bool {
    b == "127.0.0.1"
}

fn is_zero(p: &u16) -> bool {
    *p == 0
}

/// One port forward of a saved session (issue #335). The bind is `localhost` or an IP literal, never a host name;
/// a bind that isn't loopback needs `network` ("Allow connections from the network"), and even then only opens on a
/// machine where the user turned it on (the app's consent record, never this file).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionForward {
    pub kind: ForwardKind,
    /// Listen address: this machine for local/dynamic, the server for remote.
    #[serde(
        default = "default_forward_bind",
        skip_serializing_if = "is_default_forward_bind"
    )]
    pub bind: String,
    pub port: u16,
    /// Destination (local: as seen from the server; remote: as seen from this machine). Empty for dynamic.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub to_host: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub to_port: u16,
    /// "Allow connections from the network" for a bind that isn't loopback.
    #[serde(default, skip_serializing_if = "is_false")]
    pub network: bool,
}

impl SessionForward {
    /// Whether the bind is loopback (`localhost`, `127.0.0.0/8`, `::1`).
    pub fn loopback(&self) -> bool {
        self.bind.eq_ignore_ascii_case("localhost")
            || self
                .bind
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }

    /// A listener others can reach: a bind that isn't loopback.
    pub fn listens_on_network(&self) -> bool {
        !self.loopback()
    }

    /// `L 127.0.0.1:8080 → db:5432`, `D 1080`, `R 0.0.0.0:9000 → localhost:3000`.
    pub fn label(&self) -> String {
        let bind = if self.bind == "127.0.0.1" || self.bind.eq_ignore_ascii_case("localhost") {
            self.port.to_string()
        } else if self.bind.contains(':') {
            format!("[{}]:{}", self.bind, self.port)
        } else {
            format!("{}:{}", self.bind, self.port)
        };
        match self.kind {
            ForwardKind::Dynamic => format!("D {bind} (SOCKS)"),
            k => format!("{} {bind} → {}:{}", k.letter(), self.to_host, self.to_port),
        }
    }

    /// The OpenSSH argument value: `bind:port:host:hostport` (`-L`/`-R`) or `bind:port` (`-D`); IPv6 in brackets.
    pub fn openssh_spec(&self) -> String {
        let b = if self.bind.contains(':') {
            format!("[{}]", self.bind)
        } else {
            self.bind.clone()
        };
        let h = if self.to_host.contains(':') {
            format!("[{}]", self.to_host)
        } else {
            self.to_host.clone()
        };
        match self.kind {
            ForwardKind::Dynamic => format!("{b}:{}", self.port),
            _ => format!("{b}:{}:{h}:{}", self.port, self.to_port),
        }
    }

    /// Checks a rule; the message is for the editor and the pane.
    pub fn validate(&self) -> Result<(), String> {
        let ip = self.bind.parse::<std::net::IpAddr>().is_ok();
        if !(ip || self.bind.eq_ignore_ascii_case("localhost")) {
            return Err(format!(
                "listen address `{}` must be localhost or an IP address",
                self.bind
            ));
        }
        if self.port == 0 {
            return Err("listen port must be 1-65535".into());
        }
        if self.listens_on_network() && !self.network {
            return Err(format!(
                "{} accepts connections from the network; add `{ALLOW_NETWORK}` to the rule to listen on it",
                self.bind
            ));
        }
        match self.kind {
            ForwardKind::Dynamic => {
                if !self.to_host.is_empty() || self.to_port != 0 {
                    return Err("a SOCKS forward has no destination".into());
                }
            }
            ForwardKind::Local | ForwardKind::Remote => {
                let h = &self.to_host;
                let ok = !h.is_empty()
                    && h.len() <= 253
                    && !h.starts_with('-')
                    && h.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'));
                if !ok {
                    return Err(format!(
                        "destination host `{h}` isn't a host name or IP address"
                    ));
                }
                if self.to_port == 0 {
                    return Err("destination port must be 1-65535".into());
                }
            }
        }
        Ok(())
    }

    /// What identifies a network listener of session `id` in the app's per-machine consent record.
    pub fn consent_key(&self, id: &str) -> String {
        format!("{id}|{}|{}|{}", self.kind.letter(), self.bind, self.port)
    }
}

/// Checks a session's forwards: each rule, the cap, and no listen address used twice.
pub fn validate_forwards(f: &[SessionForward]) -> Result<(), String> {
    if f.len() > MAX_SESSION_FORWARDS {
        return Err(format!(
            "at most {MAX_SESSION_FORWARDS} forwards per session"
        ));
    }
    for (i, r) in f.iter().enumerate() {
        r.validate()
            .map_err(|e| format!("forward {}: {e}", i + 1))?;
        let local = r.kind != ForwardKind::Remote;
        if f[..i].iter().any(|o| {
            (o.kind != ForwardKind::Remote) == local && o.port == r.port && o.bind == r.bind
        }) {
            return Err(format!("forward {}: {} is listed twice", i + 1, r.label()));
        }
    }
    Ok(())
}

/// The word that ends a forward rule listening on the network (issue #335): typed by the user, written in the
/// session file, never translated (APP-111 review M8: the UI shows it as a value, not as a word of its text).
pub const ALLOW_NETWORK: &str = "allow-network";

/// Parses the editor's forward rules, separated by `;` or new lines: `L [bind:]port host:port`,
/// `R [bind:]port host:port`, `D [bind:]port`; `#` starts a comment; IPv6 in brackets. A rule that listens on the
/// network carries the word `allow-network` (its explicit, per-rule opt-in: `network`).
pub fn parse_forward_lines(text: &str) -> Result<Vec<SessionForward>, String> {
    fn split_hp(s: &str) -> Option<(String, String)> {
        if let Some(rest) = s.strip_prefix('[') {
            let (h, p) = rest.split_once("]:")?;
            return Some((h.to_string(), p.to_string()));
        }
        let (h, p) = s.rsplit_once(':')?;
        (!h.contains(':')).then(|| (h.to_string(), p.to_string()))
    }
    let mut out = Vec::new();
    let rules = text
        .lines()
        .flat_map(|l| l.split('#').next().unwrap_or("").split(';'))
        .map(str::trim)
        .filter(|r| !r.is_empty());
    for (n, line) in rules.enumerate() {
        let bad = |why: &str| format!("rule {}: {why} (e.g. `L 8080 db:5432`, `D 1080`)", n + 1);
        let mut words: Vec<&str> = line.split_whitespace().collect();
        let network = words
            .last()
            .is_some_and(|w| w.eq_ignore_ascii_case(ALLOW_NETWORK));
        if network {
            words.pop();
        }
        if words.is_empty() {
            return Err(bad("starts with L, R or D"));
        }
        let kind = match words[0].to_ascii_uppercase().as_str() {
            "L" | "-L" => ForwardKind::Local,
            "R" | "-R" => ForwardKind::Remote,
            "D" | "-D" => ForwardKind::Dynamic,
            _ => return Err(bad("starts with L, R or D")),
        };
        let want = if kind == ForwardKind::Dynamic { 2 } else { 3 };
        if words.len() != want {
            return Err(bad("wrong number of parts"));
        }
        let (bind, port) = match split_hp(words[1]) {
            Some((b, p)) => (b, p),
            None => (default_forward_bind(), words[1].to_string()),
        };
        let port: u16 = port
            .parse()
            .map_err(|_| bad("listen port isn't a number"))?;
        let (to_host, to_port) = if kind == ForwardKind::Dynamic {
            (String::new(), 0)
        } else {
            let (h, p) = split_hp(words[2]).ok_or_else(|| bad("destination is host:port"))?;
            (
                h,
                p.parse()
                    .map_err(|_| bad("destination port isn't a number"))?,
            )
        };
        out.push(SessionForward {
            kind,
            bind,
            port,
            to_host,
            to_port,
            network,
        });
    }
    Ok(out)
}

/// The editor's text for `f` (inverse of [`parse_forward_lines`]).
pub fn forward_lines(f: &[SessionForward]) -> String {
    f.iter()
        .map(|r| {
            let bind = if r.bind == "127.0.0.1" {
                r.port.to_string()
            } else if r.bind.contains(':') {
                format!("[{}]:{}", r.bind, r.port)
            } else {
                format!("{}:{}", r.bind, r.port)
            };
            let rule = match r.kind {
                ForwardKind::Dynamic => format!("D {bind}"),
                k => {
                    let to = if r.to_host.contains(':') {
                        format!("[{}]:{}", r.to_host, r.to_port)
                    } else {
                        format!("{}:{}", r.to_host, r.to_port)
                    };
                    format!("{} {bind} {to}", k.letter())
                }
            };
            if r.network {
                format!("{rule} {ALLOW_NETWORK}")
            } else {
                rule
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// The legacy-algorithm switches of a session (#346). Each is separate; none is ever turned on by itself, by an
/// import, or after a failure. Both engines get the same switches (the built-in engine through
/// `myxterm_ssh::LegacyAlgorithms`, system OpenSSH through `-o KexAlgorithms=+…` and friends).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SshLegacy {
    /// `diffie-hellman-group14-sha1` and `diffie-hellman-group-exchange-sha1`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub sha1_kex: bool,
    /// `diffie-hellman-group1-sha1` (1024-bit).
    #[serde(default, skip_serializing_if = "is_false")]
    pub group1_kex: bool,
    /// `ssh-rsa` (SHA-1) host keys.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ssh_rsa_host_key: bool,
    /// `aes128-cbc`, `aes192-cbc`, `aes256-cbc`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cbc_ciphers: bool,
    /// `hmac-sha1` and `hmac-sha1-etm@openssh.com`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hmac_sha1: bool,
    /// SHA-1 `ssh-rsa` signatures for the user's RSA key (`PubkeyAcceptedAlgorithms +ssh-rsa`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub rsa_sha1_signatures: bool,
}

impl SshLegacy {
    pub fn is_off(&self) -> bool {
        *self == SshLegacy::default()
    }

    /// The "old network device" preset: every switch.
    pub fn all() -> SshLegacy {
        SshLegacy {
            sha1_kex: true,
            group1_kex: true,
            ssh_rsa_host_key: true,
            cbc_ciphers: true,
            hmac_sha1: true,
            rsa_sha1_signatures: true,
        }
    }
}

/// Proxy protocol (SSH-010).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyKind {
    Socks5,
    Http,
}

/// A SOCKS5 or HTTP CONNECT proxy. The password, if any, is a named credential (OS keychain), never this file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proxy {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Id of a named credential whose secret is the proxy password (built-in engine). Its login name is used when
    /// `username` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
}

/// Proxy host names: letters, digits and `. - _ :` (IPv6 literals), not starting with `-`, at most 253 bytes. The
/// set is safe unquoted in any shell, which the system-OpenSSH engine relies on.
pub fn valid_proxy_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && !h.starts_with('-')
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'))
}

impl Proxy {
    /// Host, port 1–65535, user name (printable, no spaces, ≤ 255 bytes, not an option, no `:` for HTTP Basic).
    pub fn validate(&self) -> Result<(), String> {
        if !valid_proxy_host(&self.host) {
            return Err(format!(
                "invalid proxy host `{}` (letters, digits and . - _ : only)",
                self.host
            ));
        }
        if self.port == 0 {
            return Err("proxy port must be 1–65535".into());
        }
        if let Some(u) = &self.username {
            let bad = u.is_empty()
                || u.len() > 255
                || u.starts_with('-')
                || u.chars().any(|c| c.is_control() || c.is_whitespace())
                || (self.kind == ProxyKind::Http && u.contains(':'));
            if bad {
                return Err(format!("invalid proxy user name `{u}`"));
            }
        }
        Ok(())
    }
}

/// ProxyCommand argv rules: 1–64 elements of at most 4096 bytes, no control characters, element 0 an absolute path
/// (`/x`, `C:\x`, `\\server\x`) or a bare program name and never an option, and only the `%h %p %r %%` tokens.
pub fn validate_proxy_command(argv: &[String]) -> Result<(), String> {
    let Some(program) = argv.first() else {
        return Err("the proxy command is empty".into());
    };
    if argv.len() > 64 {
        return Err("the proxy command has more than 64 arguments".into());
    }
    for a in argv {
        if a.len() > 4096 {
            return Err("a proxy command argument is too long".into());
        }
        if a.chars().any(char::is_control) {
            return Err("the proxy command can't contain control characters".into());
        }
        let mut it = a.chars();
        while let Some(c) = it.next() {
            if c == '%' && !matches!(it.next(), Some('h' | 'p' | 'r' | '%')) {
                return Err(format!(
                    "`{a}`: only %h, %p, %r and %% are allowed in the proxy command"
                ));
            }
        }
    }
    let b = program.as_bytes();
    let absolute = program.starts_with('/')
        || program.starts_with("\\\\")
        || (b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'\\' | b'/'));
    let bare = program
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'));
    if program.is_empty() || program.starts_with('-') || !(absolute || bare) {
        return Err(format!(
            "the proxy program must be an absolute path or a plain program name, not `{program}`"
        ));
    }
    Ok(())
}

/// The SSH implementation behind a session's terminal (ADR-0004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// The system OpenSSH client in a PTY (reads `~/.ssh/config`; ControlMaster shares the connection with Files).
    System,
    /// MyXterm's built-in engine (russh): in-pane sign-in cards and stored passwords.
    Builtin,
}

impl Engine {
    /// System OpenSSH on macOS and Linux; the built-in engine on Windows, whose OpenSSH has no ControlMaster.
    pub const fn platform_default() -> Engine {
        if cfg!(windows) {
            Engine::Builtin
        } else {
            Engine::System
        }
    }
}

impl SshOptions {
    /// The engine this session gets here. The Mac App Store edition has the built-in one only, whatever is saved: the
    /// choice stays in the file for the other edition.
    pub fn engine(&self) -> Engine {
        if myxterm_paths::MAC_APP_STORE {
            Engine::Builtin
        } else {
            self.engine.unwrap_or(Engine::platform_default())
        }
    }

    /// What a form saves that showed [`Self::engine`] and shows `shown` now: a choice nobody made isn't written.
    pub fn choose_engine(&mut self, shown: Engine) {
        if shown != self.engine() {
            self.engine = Some(shown);
        }
    }
}

/// X11 forwarding of a session, from [`SshOptions::x11`] and [`SshOptions::x11_trusted`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X11Forward {
    Off,
    /// Remote clients are restricted by the X SECURITY extension (OpenSSH `ForwardX11Trusted no`). The default.
    Untrusted,
    Trusted,
}

impl SshOptions {
    pub fn is_default(&self) -> bool {
        *self == SshOptions::default()
    }

    /// The X11 forwarding mode both engines use. `x11_trusted` without `x11` is Off (X11_R1 S9).
    pub fn x11_mode(&self) -> X11Forward {
        match (self.x11, self.x11_trusted) {
            (false, _) => X11Forward::Off,
            (true, false) => X11Forward::Untrusted,
            (true, true) => X11Forward::Trusted,
        }
    }

    pub fn set_x11_mode(&mut self, m: X11Forward) {
        self.x11 = m != X11Forward::Off;
        self.x11_trusted = m == X11Forward::Trusted;
    }

    /// The proxy settings, validated (SSH-010).
    pub fn validate_proxy(&self) -> Result<(), String> {
        if self.proxy.is_some() && !self.proxy_command.is_empty() {
            return Err("choose either a proxy or a proxy command, not both".into());
        }
        if let Some(p) = &self.proxy {
            p.validate()?;
        }
        if !self.proxy_command.is_empty() {
            validate_proxy_command(&self.proxy_command)?;
        }
        Ok(())
    }
}

/// RDP in a tab: whether Network Level Authentication is required (PROTO-003, RDP_TLS_GFX_R1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RdpNla {
    /// Offer NLA and TLS; the server picks (NLA whenever it can). TLS without NLA needs the user's consent per host.
    #[default]
    Prefer,
    /// Offer NLA only; a server without it is refused.
    Require,
}

fn is_prefer(n: &RdpNla) -> bool {
    *n == RdpNla::Prefer
}

/// RDP in a tab (PROTO-105): the monitors that show the desktop, full screen. In the file `"all"`, `"one"` or
/// a list of ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "MonitorsFile", into = "MonitorsFile")]
pub enum RdpMonitors {
    All,
    /// The one MyXterm's window is on (issue #561).
    One,
    /// Ids of this computer's monitors. Those that aren't connected are left out.
    These(Vec<String>),
}

/// Most ids of [`RdpMonitors::These`], and the longest one.
const MAX_MONITOR_IDS: usize = 16;
const MAX_MONITOR_ID: usize = 64;

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum MonitorsFile {
    Word(String),
    Ids(Vec<String>),
}

impl TryFrom<MonitorsFile> for RdpMonitors {
    type Error = String;

    fn try_from(f: MonitorsFile) -> Result<RdpMonitors, String> {
        match f {
            MonitorsFile::Word(w) if w == "all" => Ok(RdpMonitors::All),
            MonitorsFile::Word(w) if w == "one" => Ok(RdpMonitors::One),
            MonitorsFile::Word(w) => {
                Err(format!("monitors: \"all\", \"one\" or a list, not {w:?}"))
            }
            MonitorsFile::Ids(mut ids) => {
                ids.retain(|i| !i.is_empty() && i.len() <= MAX_MONITOR_ID);
                ids.truncate(MAX_MONITOR_IDS);
                Ok(RdpMonitors::These(ids))
            }
        }
    }
}

impl From<RdpMonitors> for MonitorsFile {
    fn from(m: RdpMonitors) -> MonitorsFile {
        match m {
            RdpMonitors::All => MonitorsFile::Word("all".into()),
            RdpMonitors::One => MonitorsFile::Word("one".into()),
            RdpMonitors::These(ids) => MonitorsFile::Ids(ids),
        }
    }
}

/// RDP in a tab (issue #544): the remote computer's keyboard layout decides what a key types, so MyXterm sends which key
/// was pressed. In the file `"remote"` (the remote computer is told this computer's layout) or the Windows id of the
/// layout it is told, eight hex digits (`"00000419"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum RdpKeyboard {
    Remote,
    RemoteAs(u32),
}

impl TryFrom<String> for RdpKeyboard {
    type Error = String;

    fn try_from(s: String) -> Result<RdpKeyboard, String> {
        if s == "remote" {
            return Ok(RdpKeyboard::Remote);
        }
        let hex = s.len() == 8 && s.bytes().all(|b| b.is_ascii_hexdigit());
        match u32::from_str_radix(&s, 16) {
            Ok(id) if hex && id != 0 => Ok(RdpKeyboard::RemoteAs(id)),
            _ => Err(format!(
                "keyboard: \"remote\" or eight hex digits, not {s:?}"
            )),
        }
    }
}

impl From<RdpKeyboard> for String {
    fn from(k: RdpKeyboard) -> String {
        match k {
            RdpKeyboard::Remote => "remote".into(),
            RdpKeyboard::RemoteAs(id) => format!("{id:08x}"),
        }
    }
}

/// RDP / VNC settings (SESS-111). The client asks for the password itself: MyXterm never writes one to a file or a
/// command line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(from = "DesktopOptionsFile")]
pub struct DesktopOptions {
    /// Id of a saved SSH session whose connection carries a local forward to `host:port`; the client then connects
    /// to `127.0.0.1:<local port>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tunnel_via: Option<String>,
    /// RDP: full screen instead of a window.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fullscreen: bool,
    /// FreeRDP clients only: accept the server certificate on first use (`/cert:tofu`). Off unless ticked.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cert_tofu: bool,
    /// RDP (PROTO-003): `Some(true)` always opens in a MyXterm tab, `Some(false)` always in the system client,
    /// `None` follows the app setting "Open RDP sessions in a tab".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embed: Option<bool>,
    /// RDP in a tab: `nla = "require"` refuses servers without NLA; the default offers NLA and TLS. Replaces the
    /// old `tls_without_nla = true` (which meant what is now the default; read, never written).
    #[serde(default, skip_serializing_if = "is_prefer")]
    pub nla: RdpNla,
    /// RDP in a tab: don't use the graphics pipeline (MS-RDPEGFX), bitmap updates only.
    #[serde(default, skip_serializing_if = "is_false")]
    pub legacy_graphics: bool,
    /// VNC in a tab (PROTO-004): only connect with VeNCrypt X.509 TLS. Written only when ticked, so a file only
    /// becomes unreadable for an older build when the user really set it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub require_tls: bool,
    /// VNC in a tab (PROTO-114): `Some(true)` shares clipboard text with the desktop, `Some(false)` never, `None`: shared
    /// unless the session is PROD. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard: Option<bool>,
    /// VNC in a tab (PROTO-114): a server that can't ask for text gets this computer's as soon as the desktop has the
    /// keyboard, not only by a paste. Never on PROD or a line without encryption. Written only when chosen.
    #[serde(default, skip_serializing_if = "is_false")]
    pub clipboard_on_click: bool,
    /// VNC in a tab (issue #422): JPEG pictures, less exact and with less to send. Written only when chosen.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fast_picture: bool,
    /// RDP and VNC in a tab (issue #288): every this many minutes without input, nudge the remote pointer one pixel and
    /// back, so the remote session doesn't lock or log off on its idle timeout. `None`: off (the default). Never
    /// a key. Written only when set. Values are clamped to [`KEEP_ALIVE_MINS`] when used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_alive_mins: Option<u16>,
    /// RDP in a tab (issue #471): the account has no password, so an empty one is what signs in. Never guessed from
    /// an empty field. A saved credential wins over it. Written only when ticked.
    #[serde(default, skip_serializing_if = "is_false")]
    pub blank_password: bool,
    /// RDP in a tab (issue #354): `Some(true)` always asks for the display's own pixels and scale, `Some(false)` never,
    /// `None` follows Settings > Remote desktop. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharp_picture: Option<bool>,
    /// RDP in a tab (issue #544): `None`: this computer's keyboard layout decides what a key types. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyboard: Option<RdpKeyboard>,
    /// RDP in a tab (PROTO-107): play the remote computer's sound here. Off by default; never the microphone. Written
    /// only when ticked.
    #[serde(default, skip_serializing_if = "is_false")]
    pub play_sound: bool,
    /// RDP in a tab (PROTO-105): the desktop on several monitors. `None`: in its tab. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitors: Option<RdpMonitors>,
    /// RDP (PROTO-106): the Remote Desktop Gateway it goes through. Written only when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<RdpGateway>,
    /// RDP in a tab (PROTO-107): folders of this computer the remote computer sees as drives. Written only when there
    /// are any. An entry here shares nothing by itself: the tab asks first (docs/design/RDP_FOLDERS_GATEWAY.md §14),
    /// and an import drops them. Last: it is a list of tables.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_folders: Vec<SharedFolder>,
}

/// One shared folder ([`DesktopOptions::shared_folders`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedFolder {
    /// A full path, or one that starts with `~`.
    pub path: String,
    /// "Allow changes"; read-only without it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub changes: bool,
}

/// Most shared folders of one session.
pub const MAX_SHARED_FOLDERS: usize = 8;

/// The keep-alive intervals the session editor offers, in minutes (issue #288). A hand-edited value is clamped to
/// the first and last.
pub const KEEP_ALIVE_MINS: [u16; 5] = [1, 4, 9, 14, 29];

impl DesktopOptions {
    /// The keep-alive interval in effect, in minutes, clamped to the offered range; `None`: off.
    pub fn keep_alive(&self) -> Option<u16> {
        self.keep_alive_mins.filter(|m| *m > 0).map(|m| {
            m.clamp(
                KEEP_ALIVE_MINS[0],
                KEEP_ALIVE_MINS[KEEP_ALIVE_MINS.len() - 1],
            )
        })
    }
}

/// What the file may hold: [`DesktopOptions`] plus keys only read for older files.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct DesktopOptionsFile {
    #[serde(default)]
    tunnel_via: Option<String>,
    #[serde(default)]
    fullscreen: bool,
    #[serde(default)]
    cert_tofu: bool,
    #[serde(default)]
    embed: Option<bool>,
    #[serde(default)]
    nla: Option<RdpNla>,
    #[serde(default)]
    legacy_graphics: bool,
    #[serde(default)]
    require_tls: bool,
    #[serde(default)]
    clipboard: Option<bool>,
    #[serde(default)]
    clipboard_on_click: bool,
    #[serde(default)]
    fast_picture: bool,
    #[serde(default)]
    keep_alive_mins: Option<u16>,
    #[serde(default)]
    blank_password: bool,
    #[serde(default)]
    sharp_picture: Option<bool>,
    #[serde(default)]
    keyboard: Option<RdpKeyboard>,
    #[serde(default)]
    play_sound: bool,
    #[serde(default)]
    monitors: Option<RdpMonitors>,
    #[serde(default)]
    gateway: Option<RdpGateway>,
    #[serde(default)]
    shared_folders: Vec<SharedFolder>,
    /// Before RDP_TLS_GFX: "allow TLS without NLA". It maps to `prefer`, which is the default now; an explicit `nla`
    /// beside it wins (both present: the stricter one, since `tls_without_nla` can only loosen).
    #[serde(default)]
    tls_without_nla: bool,
}

impl From<DesktopOptionsFile> for DesktopOptions {
    fn from(mut f: DesktopOptionsFile) -> DesktopOptions {
        f.shared_folders.truncate(MAX_SHARED_FOLDERS);
        let nla = match (f.nla, f.tls_without_nla) {
            (Some(n), _) => n,
            (None, true) => RdpNla::Prefer,
            (None, false) => RdpNla::default(),
        };
        DesktopOptions {
            tunnel_via: f.tunnel_via,
            fullscreen: f.fullscreen,
            cert_tofu: f.cert_tofu,
            embed: f.embed,
            nla,
            legacy_graphics: f.legacy_graphics,
            require_tls: f.require_tls,
            clipboard: f.clipboard,
            clipboard_on_click: f.clipboard_on_click,
            fast_picture: f.fast_picture,
            keep_alive_mins: f.keep_alive_mins,
            blank_password: f.blank_password,
            sharp_picture: f.sharp_picture,
            keyboard: f.keyboard,
            play_sound: f.play_sound,
            monitors: f.monitors,
            gateway: f.gateway,
            shared_folders: f.shared_folders,
        }
    }
}

impl DesktopOptions {
    pub fn is_default(&self) -> bool {
        *self == DesktopOptions::default()
    }
}

/// Whether a session logs by itself when it opens (TERM-014, per session). Unknown values fail the load like any
/// other unknown field, so an older build never silently stops logging a session marked "always"
/// (SESSION_LOGGING_R1 M5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LogMode {
    /// As Settings → Logging says.
    #[default]
    Follow,
    Always,
    /// Not started automatically (Pane → Start or stop logging still works, with this session's settings). A
    /// policy that forces logging for PROD wins over this.
    Never,
}

/// Per-session log format override.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    Plain,
    Raw,
}

/// Per-session timestamp override.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogStamps {
    Off,
    Local,
    Utc,
}

/// "If the log file exists". There is no overwrite (SESSION_LOGGING_R1 M4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LogIfExists {
    #[default]
    New,
    Append,
}

/// A session's own logging settings, the `[session.log]` table. Every field left out follows Settings → Logging, so
/// files from before this table load as "follow app settings".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct LogOptions {
    #[serde(default, skip_serializing_if = "is_default")]
    pub mode: LogMode,
    /// Log folder. Relative = inside the app's log folder (the normal form, portable between machines); a full path
    /// or `~/…` only as typed in this machine's editor (imports drop it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// File name template (`myxterm_sessionlog::expand`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_exists: Option<LogIfExists>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<LogFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamps: Option<LogStamps>,
    /// Record every connection of this session into a file that can be played (REC-001).
    #[serde(default, skip_serializing_if = "is_default")]
    pub record: bool,
}

impl LogOptions {
    pub fn is_default(&self) -> bool {
        *self == LogOptions::default()
    }

    /// Whether `folder` is a full path (or `~/…`) rather than a folder inside the app's log folder.
    pub fn folder_is_absolute(&self) -> bool {
        self.folder.as_deref().is_some_and(|f| {
            let f = f.trim();
            f.starts_with('~')
                || f.starts_with('/')
                || f.starts_with('\\')
                || std::path::Path::new(f).is_absolute()
                || f.as_bytes().get(1) == Some(&b':')
        })
    }

    /// What an imported entry may keep (SESSION_LOGGING_R1 M1.3): a session file from elsewhere chooses no folder
    /// outside the app's log folder and never appends to an existing file,
    /// and never turns recording on. Returns whether anything was dropped.
    pub fn neutralise_for_import(&mut self) -> bool {
        let mut changed = false;
        if self.folder_is_absolute() {
            self.folder = None;
            changed = true;
        }
        if self.if_exists == Some(LogIfExists::Append) {
            self.if_exists = None;
            changed = true;
        }
        // What is recorded on this computer is decided on this computer (REC-001). Not counted: the count is about folders.
        self.record = false;
        changed
    }
}

/// The session belongs to a team folder (TEAM-001). Made only by MyXterm itself, on this computer: no import and no copy has
/// it. It stands in the session, not beside it, so that what it demands also holds when `teams.json` is lost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct TeamMark {
    /// The team's id.
    pub team: String,
    /// The session's id in the team.
    pub id: String,
    #[serde(default, skip_serializing_if = "Ask::is_no")]
    pub ask: Ask,
}

/// What the person must be asked before this session connects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    #[default]
    No,
    /// Nobody here has connected to it yet.
    New,
    /// The team sent it elsewhere; the new place waits.
    Changed,
}

impl Ask {
    fn is_no(&self) -> bool {
        *self == Ask::No
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Stable id (kept across renames and moves).
    pub id: String,
    pub name: String,
    /// Folder path, e.g. ["DC-East", "Firewalls"]; empty = top level.
    #[serde(default)]
    pub folder: Vec<String>,
    pub host: String,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    /// ProxyJump chain, comma-separated like OpenSSH.
    #[serde(default)]
    pub jump: Option<String>,
    #[serde(default)]
    pub identity_file: Option<String>,
    /// prod | staging | lab | custom tag (≤ 5 chars), UI_SPEC §5.
    #[serde(default)]
    pub environment: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    /// Notes for AI agents (MCP-001; Fable 3d-2 Q8): a field of its own that no import writes (see
    /// [`Store::import_counting`]); never the `notes` above. An agent sees only the copy a grant took at Save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_notes: Option<String>,
    #[serde(default, skip_serializing_if = "Kind::is_default")]
    pub kind: Kind,
    /// Id of a named credential (username + secret held in the OS keychain), shared by many sessions.
    /// The secret itself is never in this file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    #[serde(default, skip_serializing_if = "SshOptions::is_default")]
    pub ssh: SshOptions,
    /// Serial sessions: port and line settings.
    #[serde(default, skip_serializing_if = "SerialOptions::is_default")]
    pub serial: SerialOptions,
    /// Local shell sessions: start directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    /// Local shell sessions: absolute path of the shell (TERM-111), or `unix`, MyXterm's own on Windows (TOOL-105); `None` =
    /// the platform default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// Local shell sessions on Windows: a WSL distribution, opened as `wsl.exe -d <name>`; wins over `shell`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wsl_distro: Option<String>,
    /// RDP / VNC sessions.
    #[serde(default, skip_serializing_if = "DesktopOptions::is_default")]
    pub desktop: DesktopOptions,
    /// Web sessions (PROTO-008): `[session.web]`, written only when set.
    #[serde(default, skip_serializing_if = "web::WebOptions::is_default")]
    pub web: web::WebOptions,
    /// FTP sessions (PROTO-006): `[session.ftp]`, written only when set.
    #[serde(default, skip_serializing_if = "ftp::FtpOptions::is_default")]
    pub ftp: ftp::FtpOptions,
    /// S3 sessions (PROTO-007): `[session.s3]`, written only when set.
    #[serde(default, skip_serializing_if = "s3::S3Options::is_default")]
    pub s3: s3::S3Options,
    /// rlogin and rsh (`kind = rlogin`).
    #[serde(default, skip_serializing_if = "rlogin::RloginOptions::is_default")]
    pub rlogin: rlogin::RloginOptions,
    #[serde(default, skip_serializing_if = "is_false")]
    pub favorite: bool,
    /// Terminal sessions: this session's logging (TERM-014). Default = follow Settings → Logging.
    #[serde(default, skip_serializing_if = "LogOptions::is_default")]
    pub log: LogOptions,
    /// Terminal sessions: `[session.terminal]`, written only when set.
    #[serde(default, skip_serializing_if = "terminal::TerminalOptions::is_default")]
    pub terminal: terminal::TerminalOptions,
    /// Terminal sessions (SSH, Mosh, Telnet, local shells outside Windows): the terminal type told to the server, as
    /// `TERM` or the SSH pty-req / telnet TTYPE answer (TERM-126). `None` = [`DEFAULT_TERM`]. Only the name sent
    /// changes; MyXterm always emulates xterm. Checked by [`valid_term`]; written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub term: Option<String>,
    /// Mosh sessions (PROTO-112): `[session.mosh]`, written only when set.
    #[serde(default, skip_serializing_if = "mosh::MoshOptions::is_default")]
    pub mosh: mosh::MoshOptions,
    /// Place inside its folder when the user arranged that folder by hand (issue #228): sessions with a place come
    /// first in that order, the rest follow by name. Absent = by name. Cleared when the session leaves the folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<u32>,
    /// SSH sessions: open the Files panel by itself (issue #348). `None` = follow Settings ("Open Files
    /// automatically"); `Some(false)` for a switch or router without SFTP. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_auto: Option<bool>,
    /// It belongs to a team folder (TEAM-001): `[session.team]`, written only when set. A file with one is file version 6
    /// ([`FILE_VERSION`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<TeamMark>,
    /// How the session looks (issue #330): `[session.look]`, written only when set. Keeps a newer MyXterm's cosmetic
    /// keys instead of refusing the file ([`look`]).
    #[serde(default, skip_serializing_if = "look::Look::is_empty")]
    pub look: look::Look,
    /// What the session chose for itself although it names nothing (SESS-002): `[session.own]`, written only when set. A
    /// file with one is file version 7 ([`FILE_VERSION`]).
    #[serde(default, skip_serializing_if = "Own::is_default")]
    pub own: Own,
    /// What the person agreed to take from the session's folder, for the place it leads to now (SESS-002):
    /// `[session.agreed]`. Made by [`Op::Agree`] only and deleted by the store as soon as it no longer fits. A file with
    /// one is file version 7.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agreed: Option<Agreed>,
    #[serde(skip)]
    pub origin: Origin,
}

/// The terminal type sent when a session sets none.
pub const DEFAULT_TERM: &str = "xterm-256color";

/// The terminal types offered as choices in the session editor (anything else is typed in "Other…"). `linux` is
/// left out on purpose: MyXterm sends xterm key sequences, so `TERM=linux` would break function keys and Home/End.
pub const TERM_CHOICES: [&str; 4] = [DEFAULT_TERM, "xterm", "vt220", "vt100"];

/// A terminal type a session may send: 1–64 characters from `A–Z a–z 0–9 . _ + -`, starting with a letter or digit.
/// The set is safe as an environment value, a pty-req string and a telnet TTYPE answer, and never reads as an option
/// (no leading `-`). Case is kept (some network gear wants `VT100`).
pub fn valid_term(t: &str) -> bool {
    let b = t.as_bytes();
    (1..=64).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'+' | b'-'))
}

impl Entry {
    /// Host and TCP port this computer itself connects to, for a check whether it answers. `None`: nothing like that
    /// (a local shell, a serial port), or somebody else connects (a jump host, a tunnel, a proxy, a gateway).
    pub fn direct_endpoint(&self) -> Option<(String, u16)> {
        let routed = self.jump.as_deref().is_some_and(|j| !j.trim().is_empty())
            || self.ssh.proxy.is_some()
            || !self.ssh.proxy_command.is_empty()
            || self.desktop.tunnel_via.is_some()
            || self.desktop.gateway.is_some();
        if routed {
            return None;
        }
        let usual = match self.kind {
            Kind::Local | Kind::Serial => return None,
            Kind::Ssh | Kind::Mosh => 22,
            Kind::Telnet => 23,
            Kind::Rlogin => self.rlogin.default_port(),
            Kind::Rdp => 3389,
            Kind::Vnc => 5900,
            Kind::Ftp => 21,
            Kind::S3 => self.s3.security.default_port(),
            Kind::Web => {
                let u = web::parse_url(&self.web.url).ok()?;
                let host = u.host.trim_matches(['[', ']']).to_owned();
                return Some((host, u.port.unwrap_or(if u.https { 443 } else { 80 })));
            }
        };
        let host = self.host.trim();
        (!host.is_empty()).then(|| (host.to_owned(), self.port.unwrap_or(usual)))
    }

    /// The terminal type to send for this session: its own (checked with [`valid_term`]) or [`DEFAULT_TERM`]. A
    /// hand-edited value that isn't valid is refused here, so it never reaches a server or an environment.
    pub fn term_type(&self) -> Result<&str, String> {
        match self.term.as_deref() {
            None => Ok(DEFAULT_TERM),
            Some(t) if valid_term(t) => Ok(t),
            Some(t) => Err(format!(
                "terminal type `{}` isn't valid: letters, digits and . _ + - only, up to 64, starting with a letter or digit",
                t.escape_debug()
            )),
        }
    }
}

/// The words that mean production on their own, whatever the labels say: `prod`, `production`, `prd` and `live`, and
/// the same word in each language of the UI (APP-111, review M2: a user may type the environment in their own
/// language). Recognition only: the plate shown stays the English `PROD`. Written here without accents and in lower
/// case; [`is_prod_alias`] compares ignoring case and accents, so `Producción`, `PRODUÇÃO` and `ПРОД` match.
pub const PROD_ALIASES: [&str; 17] = [
    "prod",
    "production",
    "prd",
    "live",
    // de
    "produktion",
    "produktiv",
    // es (producción), pt (produção)
    "produccion",
    "producao",
    // ru, uk
    "прод",
    "продакшн",
    "продакшен",
    "продуктив",
    "боевой",
    "бойовий",
    // zh
    "生产",
    "生产环境",
    "线上",
];

/// Whether `env` is one of the [`PROD_ALIASES`] (any case, accents ignored, surrounding spaces ignored). A custom
/// environment typed in the session editor that is one of them is PROD, never a label of its own (SESS-002).
pub fn is_prod_alias(env: &str) -> bool {
    let e = env.trim();
    PROD_ALIASES.iter().any(|a| same_word(e, a))
}

/// Two words equal ignoring case (Unicode lower case) and accents (combining marks U+0300–U+036F, and the accented
/// Latin letters of the UI languages as their base letter), without allocating.
fn same_word(a: &str, b: &str) -> bool {
    fold(a).eq(fold(b))
}

fn fold(s: &str) -> impl Iterator<Item = char> + '_ {
    s.chars()
        .flat_map(char::to_lowercase)
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .map(base_letter)
}

fn base_letter(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'ç' => 'c',
        'è' | 'é' | 'ê' | 'ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ñ' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'ý' | 'ÿ' => 'y',
        'ё' => 'е',
        c => c,
    }
}

/// Whether an environment tag means production: one of the [`PROD_ALIASES`], any case, surrounding spaces ignored, or
/// a custom label marked production-like ([`env_labels`], installed by the app). The one PROD test for every gate
/// (open-all, reconnect, restore, close sheets, paste guard) and every plate, so what the user sees and what the app
/// enforces can never disagree (WORKSPACES_R1 M1).
pub fn is_prod_env(env: &str) -> bool {
    is_prod_alias(env) || env_labels::installed_production_like(env.trim())
}

/// [`is_prod_env`] for an optional tag (`None` = unclassified, never PROD).
pub fn is_prod_tag(env: Option<&str>) -> bool {
    env.is_some_and(is_prod_env)
}

impl Entry {
    /// Opening the session opens its files, never a terminal: FTP, S3, or SSH set to "Files only".
    pub fn opens_files(&self) -> bool {
        self.kind.files_only() || (self.kind == Kind::Ssh && self.ssh.files_only)
    }

    /// "This account has no password" holds for this session (issue #471): said by the user, and no saved credential,
    /// which always wins.
    pub fn has_no_password(&self) -> bool {
        self.desktop.blank_password && self.credential.is_none()
    }

    /// The session is production (see [`is_prod_env`]).
    pub fn is_prod(&self) -> bool {
        is_prod_tag(self.environment.as_deref())
    }

    /// `user@host:port` for display; "COM3 · 9600 8N1" for serial, "telnet host:23" for telnet.
    pub fn label(&self) -> String {
        match self.kind {
            Kind::Local => {
                let shell = match (&self.wsl_distro, &self.shell) {
                    (Some(d), _) => Some(format!("WSL {d}")),
                    // `myxterm_unix_shell::SAVED_AS`
                    (None, Some(s)) if s == "unix" => Some("Unix shell".into()),
                    (None, Some(s)) => Some(
                        s.rsplit(['/', '\\'])
                            .next()
                            .unwrap_or(s)
                            .trim_end_matches(".exe")
                            .to_string(),
                    ),
                    (None, None) => None,
                };
                return match (shell, &self.working_dir) {
                    (Some(s), Some(d)) => format!("{s} · {d}"),
                    (Some(s), None) => s,
                    (None, Some(d)) => format!("local · {d}"),
                    (None, None) => "local shell".into(),
                };
            }
            Kind::Rdp | Kind::Vnc => {
                let (scheme, default) = if self.kind == Kind::Rdp {
                    ("rdp", RDP_PORT)
                } else {
                    ("vnc", VNC_PORT)
                };
                let user = match (&self.user, self.kind == Kind::Rdp) {
                    (Some(u), true) => format!("{u}@"),
                    _ => String::new(),
                };
                let via = if self.desktop.tunnel_via.is_some() {
                    " · via SSH"
                } else {
                    ""
                };
                return format!(
                    "{scheme} {user}{}:{}{via}",
                    self.host,
                    self.port.unwrap_or(default)
                );
            }
            Kind::Serial => {
                let port = if self.serial.port.is_empty() {
                    "(no port)"
                } else {
                    &self.serial.port
                };
                return format!("{port} · {}", self.serial.summary());
            }
            Kind::Telnet => {
                let via = if self.desktop.tunnel_via.is_some() {
                    " · via SSH"
                } else {
                    ""
                };
                return format!(
                    "telnet {}:{}{via}",
                    self.host,
                    self.port.unwrap_or(TELNET_PORT)
                );
            }
            Kind::Rlogin => {
                let port = self.port.unwrap_or(self.rlogin.default_port());
                let via = if self.desktop.tunnel_via.is_some() {
                    " · via SSH"
                } else {
                    ""
                };
                let how = if self.rlogin.command().is_some() {
                    "rsh"
                } else {
                    "rlogin"
                };
                let user = self.user.as_deref().unwrap_or("");
                return format!("{how} {user}@{}:{port}{via}", self.host);
            }
            // The parsed address without its query (review M7: the parser's host; a query may hold a token).
            Kind::Web => {
                return match web::parse_url(&self.web.url) {
                    Ok(u) => u.shown,
                    Err(_) => "web (invalid address)".into(),
                };
            }
            Kind::Ftp => {
                let user = match (&self.user, self.ftp.anonymous) {
                    (_, true) => "anonymous@".to_string(),
                    (Some(u), false) => format!("{u}@"),
                    (None, false) => String::new(),
                };
                return format!(
                    "{} {user}{}:{}",
                    self.ftp.mode.scheme(),
                    self.host,
                    self.port.unwrap_or(ftp::DEFAULT_PORT)
                );
            }
            Kind::S3 => return self.s3.label(&self.host, self.port),
            Kind::Ssh | Kind::Mosh => {}
        }
        let mut s = String::new();
        if self.kind == Kind::Mosh {
            s.push_str("mosh ");
        }
        if let Some(u) = &self.user {
            s.push_str(u);
            s.push('@');
        }
        s.push_str(&self.host);
        if let Some(p) = self.port.filter(|p| *p != 22) {
            s.push_str(&format!(":{p}"));
        }
        s
    }

    /// Whether the session fits a filter ([`query`]): words of its name, host, user, folder and environment, and
    /// `field:value`, in any case.
    pub fn matches(&self, filter: &str) -> bool {
        query::Query::parse(filter).fits(&self.search_text())
    }

    /// The text [`query::Query::fits`] searches. A list that filters many entries per keystroke keeps this per entry
    /// instead of building it again.
    pub fn search_text(&self) -> String {
        query::search_text(self)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    version: u32,
    /// Explicit folders (empty ones included); every folder implied by a session path exists as well
    /// (SESSION_TREE_R1 §1.1). Absent in version-1 files.
    #[serde(default, rename = "folder", skip_serializing_if = "Vec::is_empty")]
    folders: Vec<FolderRecord>,
    #[serde(default, rename = "session")]
    sessions: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderRecord {
    path: Vec<String>,
    /// The folder's icon (issue #343), written only when set; keeps a newer build's cosmetic keys (B-S10).
    #[serde(default, skip_serializing_if = "look::Look::is_empty")]
    look: look::Look,
    /// How the sessions in it sign in (SESS-002): `[folder.sign_in]`, written only when set. Not cosmetic: a key that
    /// isn't known here refuses the file.
    #[serde(default, skip_serializing_if = "FolderSignIn::is_empty")]
    sign_in: FolderSignIn,
}

/// Explicit folders' looks, sorted by path; every path is also an explicit folder (so a file with a folder icon is
/// always a version-2 file with a folder record: review FABLE_TINT_ICONS B-M4).
type Looks = Vec<(Vec<String>, look::Look)>;

/// Sessions, explicit folders, folder looks and folder sign-ins: what the file holds.
type Tree = (Vec<Entry>, Vec<Vec<String>>, Looks, SignIns);

/// The saved sessions as the file has them, for other threads: a change is seen once it is saved. Follows its [`Store`]
/// and shares its copy.
#[derive(Debug, Clone)]
pub struct SessionsNow(std::sync::Arc<std::sync::Mutex<Seen>>);

/// The sessions as this store last read or wrote them, and as another MyXterm has written them since.
#[derive(Debug)]
struct Seen {
    path: PathBuf,
    ours: std::sync::Arc<Tree>,
    disk: myxterm_paths::store::Fingerprint,
    /// The file `theirs` was read for (its time and length); `None`: not looked at since `ours` changed.
    stamp: Option<(std::time::SystemTime, u64)>,
    /// `None`: the file is `ours`.
    theirs: Option<std::sync::Arc<Tree>>,
}

impl SessionsNow {
    fn new(
        path: PathBuf,
        ours: std::sync::Arc<Tree>,
        disk: myxterm_paths::store::Fingerprint,
    ) -> SessionsNow {
        SessionsNow(std::sync::Arc::new(std::sync::Mutex::new(Seen {
            path,
            ours,
            disk,
            stamp: None,
            theirs: None,
        })))
    }

    /// The file as it is now: another MyXterm may have changed it. One `stat` while it is the same file; it is read again
    /// only after a change. A file that can't be read or understood then has no sessions; a missing one changed nothing.
    fn tree(&self) -> std::sync::Arc<Tree> {
        let mut seen = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let stamp = match std::fs::metadata(&seen.path) {
            Ok(m) => m.modified().ok().map(|t| (t, m.len())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return seen.ours.clone(),
            Err(_) => None,
        };
        if stamp.is_none() || seen.stamp != stamp {
            let bytes = myxterm_paths::store::read(&seen.path);
            seen.theirs = match &bytes {
                Ok(b) if myxterm_paths::store::Fingerprint::of(b.as_deref()) == seen.disk => None,
                Ok(None) => None,
                Ok(Some(b)) => Some(std::sync::Arc::new(
                    parse_file(&seen.path, b).map_or_else(|_| Tree::default(), file_state),
                )),
                Err(_) => Some(Default::default()),
            };
            seen.stamp = stamp;
        }
        seen.theirs.as_ref().unwrap_or(&seen.ours).clone()
    }

    fn set(&self, ours: std::sync::Arc<Tree>, disk: myxterm_paths::store::Fingerprint) {
        let mut seen = self.0.lock().unwrap_or_else(|p| p.into_inner());
        seen.ours = ours;
        seen.disk = disk;
        seen.stamp = None;
        seen.theirs = None;
    }

    pub fn get(&self, id: &str) -> Option<Entry> {
        self.tree().0.iter().find(|e| e.id == id).cloned()
    }

    /// `f` of all sessions, from one state of the file.
    pub fn look<R>(&self, f: impl FnOnce(&[Entry]) -> R) -> R {
        f(&self.tree().0)
    }

    /// Whether `f` is true of the sessions in the file, or of those that this store read last and a window still shows: a
    /// file that can't be read has none. For a warning that must not be missed.
    pub fn any(&self, f: impl Fn(&[Entry]) -> bool) -> bool {
        if f(&self.tree().0) {
            return true;
        }
        let seen = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let (ours, other) = (seen.ours.clone(), seen.theirs.is_some());
        drop(seen);
        other && f(&ours.0)
    }

    /// The session as it is saved and what signs it in, with what its folders give (SESS-002), both from one state of the
    /// file.
    pub fn resolved(&self, id: &str) -> Option<(Entry, Resolved)> {
        let tree = self.tree();
        let e = tree.0.iter().find(|e| e.id == id)?;
        Some((e.clone(), resolve_in(e, &tree.0, &tree.3)))
    }

    /// [`Self::resolved`] with what the person has to agree to first; `None` when there is nothing.
    pub fn offered(&self, id: &str) -> Option<(Entry, Resolved, Offer)> {
        let tree = self.tree();
        let look = folder_sign_in::Tree::new(&tree.0, &tree.3);
        let e = look.get(id)?;
        Some((e.clone(), look.resolve(e), look.offer(e)?))
    }

    /// [`Self::resolved`] for many sessions, all from one state of the file; a session that is gone is left out.
    pub fn resolved_all<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a str>,
    ) -> std::collections::HashMap<String, (Entry, Resolved)> {
        let tree = self.tree();
        let look = folder_sign_in::Tree::new(&tree.0, &tree.3);
        (ids.into_iter())
            .filter_map(|id| look.get(id))
            .map(|e| (e.id.clone(), (e.clone(), look.resolve(e))))
            .collect()
    }
}

fn resolve_in(e: &Entry, entries: &[Entry], sign_ins: &SignIns) -> Resolved {
    folder_sign_in::resolve(e, sign_ins, |id| entries.iter().find(|e| e.id == id))
}

/// Three-way merge of folder looks, key by key ([`look::Look::merge`]). A folder that has a look afterwards also has a
/// record in `folders`, added when only its sessions or sub-folders still name it; a look of a folder that no longer
/// exists is dropped (reviews FABLE_TINT_ICONS B-M4, SIDEBAR_448 M1 and M2).
fn merge_looks(
    base: &Looks,
    ours: &Looks,
    theirs: &Looks,
    folders: &mut Vec<Vec<String>>,
    entries: &[Entry],
) -> Looks {
    use std::collections::{BTreeMap, BTreeSet};
    let map = |l: &Looks| -> BTreeMap<Vec<String>, look::Look> { l.iter().cloned().collect() };
    let (base, ours, theirs) = (map(base), map(ours), map(theirs));
    let none = look::Look::default();
    let paths: BTreeSet<&Vec<String>> = ours.keys().chain(theirs.keys()).collect();
    let mut out = Looks::new();
    for p in paths {
        let of = |m: &BTreeMap<Vec<String>, look::Look>| m.get(p).unwrap_or(&none).clone();
        let l = look::Look::merge(&of(&base), &of(&ours), &of(&theirs));
        if l.is_empty() {
            continue;
        }
        if !folders.contains(p) {
            let named = folders
                .iter()
                .chain(entries.iter().map(|e| &e.folder))
                .any(|f| f.starts_with(p));
            if !named {
                continue;
            }
            folders.push(p.clone());
        }
        out.push((p.clone(), l));
    }
    folders.sort();
    out
}

/// The newest file format this build writes. A file with a higher version opens read-only.
///
/// 1: sessions only. 2: explicit folders. 3: a web session (`kind = "web"`, PROTO-008). Each is written only when the
/// file needs it, so a file without folders or web sessions stays readable by older builds. Builds up to 0.1.3 can't
/// parse a `kind = "web"` entry at all: they say the saved sessions couldn't be read and leave the file untouched
/// (`Store::load` fails, the app keeps no store and never writes; checked at tag v0.1.3).
/// 4: an FTP session (`kind = "ftp"`, PROTO-006). The same holds for builds up to 0.1.5 (checked at tag v0.1.5): such
/// an entry is never opened as SSH there, and the file is not changed.
/// 5: an S3 session (`kind = "s3"`, PROTO-007), refused by builds with FTP but without S3 in the same way.
/// 6: a session of a team folder (`[session.team]`, TEAM-001), refused by older builds in the same way: they don't know
/// that it must ask before it connects.
/// 7: a folder with a sign-in, or a session that chose against one or agreed to one (SESS-002), refused in the same way:
/// an older build would sign in differently than the person said.
/// 8: an RDP session in full screen on one monitor (`monitors = "one"`, PROTO-105), refused by builds up to 1.0.1 in the
/// same way: they don't know the word.
/// 9: an rlogin session (`kind = "rlogin"`, PROTO-101), refused by older builds in the same way.
pub const FILE_VERSION: u32 = 9;

/// The version a file with these sessions and explicit folders is written as (see [`FILE_VERSION`]).
fn version_for(entries: &[Entry], folders: &[Vec<String>], sign_ins: &SignIns) -> u32 {
    let signs_in = |e: &Entry| !e.own.is_default() || e.agreed.is_some();
    if entries.iter().any(|e| e.kind == Kind::Rlogin) {
        9
    } else if (entries.iter()).any(|e| e.desktop.monitors == Some(RdpMonitors::One)) {
        8
    } else if !sign_ins.is_empty() || entries.iter().any(signs_in) {
        7
    } else if entries.iter().any(|e| e.team.is_some()) {
        6
    } else if entries.iter().any(|e| e.kind == Kind::S3) {
        5
    } else if entries.iter().any(|e| e.kind == Kind::Ftp) {
        4
    } else if entries.iter().any(|e| e.kind == Kind::Web) {
        3
    } else if folders.is_empty() {
        1
    } else {
        2
    }
}

/// What [`Store::import_counting`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Imported {
    pub added: usize,
    pub duplicates: usize,
    /// Entries whose log folder (outside the app's log folder) or "append" was dropped.
    pub log_reset: usize,
    /// New sessions that came with a root password to offer (AUTO-107): it stays behind.
    pub root_dropped: usize,
}

/// What an import would do ([`Store::import_preview`]): the counts [`Store::import_counting`] would report and the
/// folders the new sessions go in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportPreview {
    pub counts: Imported,
    pub folders: Vec<Vec<String>>,
    /// The new sessions that bring port forwards, which start when they connect: their places in the entries.
    pub forwards: Vec<usize>,
    /// New sessions whose port forwards the caller took out again, more than it can name.
    pub forwards_left_out: usize,
    /// New sessions with agent forwarding in the file: it comes in switched off.
    pub agent: Vec<usize>,
}

/// The saved-session store.
#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    entries: Vec<Entry>,
    /// Explicit folder paths (sorted, unique); see [`Store::folders`] for the union with implied ones.
    folders: Vec<Vec<String>>,
    /// The file was written by a newer MyXterm: shown, never overwritten.
    read_only: bool,
    /// Every change is refused with this reason (a portable data folder on read-only media, APP-101).
    locked: Option<String>,
    /// Changes on every mutation (process-wide unique), so views can cache what they derive from the store.
    revision: u64,
    /// The file as this store last read or wrote it (F-SEC-1): a save first checks that nobody changed it since.
    disk: myxterm_paths::store::Fingerprint,
    /// The sessions and folders as last read or written: the common base when another MyXterm changed the file
    /// meanwhile and the two are merged.
    base: std::sync::Arc<Tree>,
    now: SessionsNow,
    /// After a refused save ([`Error::Conflict`]): the file as it is now, taken over once the refused change is
    /// rolled back, so the next attempt starts from the other window's version instead of clashing again.
    on_disk: Option<(Tree, myxterm_paths::store::Fingerprint)>,
    /// Explicit folders' looks (issue #343), sorted by path, each path also in `folders`.
    looks: Looks,
    /// Folders' sign-in settings (SESS-002), sorted by path, each path also in `folders`.
    sign_ins: SignIns,
    /// See [`Store::watch`].
    watcher: Option<Watcher>,
}

/// Gets the file's path and every session.
pub type Watcher = fn(&Path, &[Entry]);

/// A process-wide unique revision: a reloaded store never reuses the number of the one it replaces.
fn next_revision() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static REVISION: AtomicU64 = AtomicU64::new(1);
    REVISION.fetch_add(1, Ordering::Relaxed)
}

/// One undoable change to the store. Every operation writes the file once (SESSION_TREE_R1 §1.6, F5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// A new, possibly empty, folder. Its parent must exist (or be the root).
    CreateFolder(Vec<String>),
    /// Rename the last component of a folder; refused if a sibling already has that name.
    RenameFolder { path: Vec<String>, name: String },
    /// Move sessions into a folder (root = empty path).
    Move {
        ids: Vec<String>,
        folder: Vec<String>,
    },
    /// Move a folder (with everything inside) under `parent`; refused into itself or its own descendants.
    MoveFolder {
        path: Vec<String>,
        parent: Vec<String>,
    },
    /// Remove the folder only: its sessions and sub-folders move up one level.
    Ungroup(Vec<String>),
    /// Delete the folder, its sub-folders and every session inside.
    DeleteFolder(Vec<String>),
    /// Delete sessions by id (the tree's Delete key; undoable like every operation here).
    DeleteSessions(Vec<String>),
    /// Bring back what a deletion took ([`removed`]); sessions that are here stay as they are.
    Restore(Box<removed::Removal>),
    /// Rename one session (the tree's F2), undoable like the rest (RC1 S12.02). The name is trimmed; empty is refused.
    RenameSession { id: String, name: String },
    /// Replaces a session by a checked copy of itself with other values (the details below the session list).
    Edit(Box<Entry>),
    /// Arrange a folder by hand (issue #228): `ids` is the folder's order as shown. Listed sessions that are
    /// elsewhere move into it; each listed session takes its place; any other session in the folder (one another
    /// window added meanwhile) loses its place and follows by name.
    Arrange {
        folder: Vec<String>,
        ids: Vec<String>,
    },
    /// Back to name order in one folder (issues #228, #448): every session and folder directly in it loses its place.
    SortByName(Vec<String>),
    /// Arrange the folders directly in `parent` by hand (issue #448): `names` is their order as shown. A name that
    /// isn't there is skipped; any other folder there loses its place and follows by name.
    ArrangeFolders {
        parent: Vec<String>,
        names: Vec<String>,
    },
    /// Sets or clears the heading above a folder (issue #448). It goes with the folder when that moves.
    SetFolderHeading {
        path: Vec<String>,
        heading: Option<String>,
    },
    /// Says which note is a folder's runbook (AUTO-106), by its id. It goes with the folder when that moves.
    SetFolderRunbook {
        path: Vec<String>,
        id: Option<String>,
    },
    /// Sets (`Some`, a [`icon::SessionIcon`] id) or clears (`None`) the icon of these sessions (issue #343). Only the
    /// icon changes; other look keys stay.
    SetIcon {
        ids: Vec<String>,
        icon: Option<String>,
    },
    /// Sets (`Some`, a [`icon::FolderIcon`] id) or clears the icon of a folder. A folder that only exists because
    /// sessions are in it gets a record for the icon; clearing the icon of such a folder removes that record again.
    SetFolderIcon {
        path: Vec<String>,
        icon: Option<String>,
    },
    /// Sets or clears (`None`) how the sessions in a folder and its subfolders sign in (SESS-002). No session uses a login
    /// from it before an [`Op::Agree`].
    SetFolderSignIn {
        path: Vec<String>,
        sign_in: Option<FolderSignIn>,
    },
    /// The person agreed that these sessions take what was offered ([`Store::offer`], [`Store::offers`]). Refused as a
    /// whole when anything of it has changed since it was shown, or when a PROD session is in it and `prod` doesn't say that
    /// the person chose it by name.
    Agree { offers: Vec<Offer>, prod: bool },
    /// Several operations as one: one write and one undo (a multi-selection move). If any part is refused,
    /// nothing changes.
    Batch(Vec<Op>),
}

/// The state before an operation; [`Store::undo`] restores it exactly.
#[derive(Debug, Clone)]
pub struct Undo {
    entries: Vec<Entry>,
    folders: Vec<Vec<String>>,
    looks: Looks,
    sign_ins: SignIns,
    /// The state right after the operation: undoing reverts only what the operation changed, so changes another
    /// MyXterm made meanwhile (merged on save) stay.
    after: std::sync::Arc<Tree>,
}

/// Why a folder name is refused, in words for the inline editor.
pub fn validate_folder_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() {
        return Err("A folder needs a name.".into());
    }
    if n.chars().count() > 64 {
        return Err("Folder names are at most 64 characters.".into());
    }
    if n.contains('/') || n.contains('\\') {
        return Err("Folder names can't contain / or \\.".into());
    }
    if n == "." || n == ".." {
        return Err("Choose another name.".into());
    }
    if n.chars().any(char::is_control) {
        return Err("Folder names can't contain control characters.".into());
    }
    Ok(n.to_string())
}

#[derive(Debug)]
pub enum Error {
    Io(PathBuf, std::io::Error),
    Parse(PathBuf, String),
    /// The operation was refused (name clash, bad name, impossible move); nothing was written.
    Invalid(String),
    /// The file was written by a newer MyXterm and is never overwritten by this build.
    ReadOnly(PathBuf),
    /// Another MyXterm (or an edit by hand) changed the file since this one read it, and the change here clashes
    /// with that one (the same session edited on both sides, or edited there and deleted here). Nothing was written;
    /// the other change wins and this one is refused (F-SEC-1: never a silent overwrite).
    Conflict(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Parse(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Invalid(why) => f.write_str(why),
            Error::ReadOnly(p) => write!(
                f,
                "{} was saved by a newer MyXterm; it is shown read-only and not changed",
                p.display()
            ),
            Error::Conflict(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {}

/// The directory of `sessions.toml`, `settings.toml`, `tunnels.toml`, `credentials.toml` and certificate pins:
/// macOS `~/Library/Application Support/MyXterm`, Windows `%APPDATA%\MyXterm`, Linux `$XDG_CONFIG_HOME/myxterm`,
/// or `<exe dir>/data/config` in portable mode. Resolved by `myxterm-paths` (APP-101), the only place that knows.
pub fn data_dir() -> Option<PathBuf> {
    myxterm_paths::config_dir()
}

/// Whether the data directory may be written (`Err(reason)`: a portable folder on read-only media).
pub fn data_writable() -> Result<(), String> {
    myxterm_paths::ensure_writable()
}

fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("s-{nanos:x}-{:x}", COUNTER.fetch_add(1, Ordering::Relaxed))
}

impl Store {
    /// Loads `path`; a missing file is an empty store. A damaged file is an error (never silently overwritten, REG-013).
    pub fn load(path: impl Into<PathBuf>) -> Result<Store, Error> {
        let path = path.into();
        let bytes =
            myxterm_paths::store::read_for_load(&path).map_err(|e| Error::Io(path.clone(), e))?;
        let file = match &bytes {
            Some(b) => parse_file(&path, b)?,
            None => File::default(),
        };
        let version = file.version;
        let base = std::sync::Arc::new(file_state(file));
        let (entries, folders, looks, sign_ins) = (*base).clone();
        let disk = myxterm_paths::store::Fingerprint::of(bytes.as_deref());
        Ok(Store {
            now: SessionsNow::new(path.clone(), base.clone(), disk),
            path,
            base,
            entries,
            folders,
            looks,
            sign_ins,
            read_only: version > FILE_VERSION,
            locked: None,
            revision: next_revision(),
            disk,
            on_disk: None,
            watcher: None,
        })
    }

    /// The saved sessions for other threads, also after later changes.
    pub fn now(&self) -> SessionsNow {
        self.now.clone()
    }

    /// Calls `f` with the sessions now, and again whenever they were saved or taken over from the disk, before the call
    /// that changed them returns: for what is kept beside the file and must never say more than it (PROTO-107).
    pub fn watch(&mut self, f: Watcher) {
        self.watcher = Some(f);
        self.tell();
    }

    fn tell(&self) {
        if let Some(f) = self.watcher {
            f(&self.path, &self.entries);
        }
    }

    /// Refuses every later change with `why` ([`Error::Invalid`]); nothing is written. For a data folder that
    /// can't be written (portable mode on read-only media).
    pub fn lock(&mut self, why: impl Into<String>) {
        self.locked = Some(why.into());
    }

    /// The reason given to [`Store::lock`], if any.
    pub fn locked(&self) -> Option<&str> {
        self.locked.as_deref()
    }

    fn writable(&self) -> Result<(), Error> {
        if self.read_only {
            return Err(Error::ReadOnly(self.path.clone()));
        }
        match &self.locked {
            Some(why) => Err(Error::Invalid(why.clone())),
            None => Ok(()),
        }
    }

    /// Whether the file came from a newer MyXterm (every change is refused with [`Error::ReadOnly`]).
    pub fn read_only(&self) -> bool {
        self.read_only
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Changes whenever the store changes (or is reloaded); equal revisions mean equal content.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Adds a session (a fresh id is assigned) and saves. Returns the id. A copy of a team's session is the person's own;
    /// of one that must ask before it connects there is no copy, or the copy would connect without the question (TEAM-001).
    pub fn add(&mut self, mut entry: Entry) -> Result<String, Error> {
        // SESS-002: only a copy of the session as it is now has an agreement ([`Store::duplicate`]).
        entry.agreed = None;
        self.add_as_is(entry)
    }

    fn add_as_is(&mut self, mut entry: Entry) -> Result<String, Error> {
        self.writable()?;
        if entry.team.take().is_some_and(|m| m.ask != Ask::No) {
            let why = "Open this session of the team once before you copy it.";
            return Err(Error::Invalid(why.into()));
        }
        web_host_from_url(&mut entry);
        entry.id = new_id();
        entry.origin = Origin::Saved;
        let id = entry.id.clone();
        self.entries.push(entry);
        self.revision = next_revision();
        if let Err(e) = self.save() {
            self.entries.pop();
            self.adopt_disk();
            return Err(e);
        }
        Ok(id)
    }

    /// Adds imported entries keeping their stable ids, skipping ids already present (re-import is idempotent).
    /// Returns (added, already_present).
    pub fn import(&mut self, entries: Vec<Entry>) -> Result<(usize, usize), Error> {
        self.import_counting(entries)
            .map(|r| (r.added, r.duplicates))
    }

    /// [`Store::import`], also counting entries whose log settings were neutralised (absolute folder, append).
    pub fn import_counting(&mut self, entries: Vec<Entry>) -> Result<Imported, Error> {
        self.writable()?;
        let before = self.entries.len();
        let mut added = 0;
        let mut dup = 0;
        let mut log_reset = 0;
        let mut root_dropped = 0;
        for mut e in entries {
            web_host_from_url(&mut e);
            if e.log.neutralise_for_import() {
                log_reset += 1;
            }
            // TEAM-001: which session belongs to a team is known here only.
            e.team = None;
            // MCP-001: notes for agents are typed by the user in MyXterm, never brought in by a file.
            e.agent_notes = None;
            // PROTO-107: which folders of this computer are shared is chosen here, not by a file from elsewhere.
            e.desktop.shared_folders.clear();
            // PROTO-105: whether a remote picture covers this person's monitors is chosen here, too.
            e.desktop.monitors = None;
            // PROTO-106: that the computer's password goes to the gateway too is chosen here.
            if let Some(g) = &mut e.desktop.gateway {
                g.same_user = false;
            }
            // APP-123: a picture is a file of this computer; a path from elsewhere is never opened.
            e.terminal.picture = None;
            // SSH-018: who may use MyXterm's own X server on this computer is chosen here.
            e.ssh.x11_own = None;
            // SESS-002: that a folder's login may go to a session is agreed here.
            e.agreed = None;
            // AUTO-107: which saved password may go to `su` or `sudo`, and at which host's key, is chosen here. A file could
            // name a credential of this computer beside a host whose account somebody else controls.
            let root = e.ssh.root_password.take().is_some();
            // SSH-017: whether a server may use this person's keys is chosen here, too. The card names the sessions that had it on.
            e.ssh.no_agent_forwarding();
            if e.id.is_empty() {
                e.id = new_id();
            }
            if self.entries.iter().any(|x| x.id == e.id) {
                dup += 1;
                continue;
            }
            e.origin = Origin::Saved;
            self.entries.push(e);
            added += 1;
            root_dropped += usize::from(root);
        }
        if added > 0 {
            self.revision = next_revision();
            if let Err(e) = self.save() {
                self.entries.truncate(before);
                self.adopt_disk();
                return Err(e);
            }
        }
        Ok(Imported {
            added,
            duplicates: dup,
            log_reset,
            root_dropped,
        })
    }

    /// What [`Store::import_counting`] would do with `entries`, changing nothing: the summary shown before an import
    /// is saved (RC1 S12.01). `folders`: the distinct folders the new sessions go in, sorted (the top level not listed).
    pub fn import_preview(&self, entries: &[Entry]) -> ImportPreview {
        let mut seen: std::collections::HashSet<&str> =
            self.entries.iter().map(|e| e.id.as_str()).collect();
        let mut folders = std::collections::BTreeSet::new();
        let mut out = ImportPreview::default();
        for (i, e) in entries.iter().enumerate() {
            if !e.id.is_empty() && !seen.insert(e.id.as_str()) {
                out.counts.duplicates += 1;
                continue;
            }
            if e.log.clone().neutralise_for_import() {
                out.counts.log_reset += 1;
            }
            out.counts.root_dropped += usize::from(e.ssh.root_password.is_some());
            out.counts.added += 1;
            if !e.ssh.forwards.is_empty() {
                out.forwards.push(i);
            }
            if e.ssh.agent_forwarding {
                out.agent.push(i);
            }
            if !e.folder.is_empty() {
                folders.insert(e.folder.clone());
            }
        }
        out.folders = folders.into_iter().collect();
        out
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Replaces the entry with the same id and saves. Returns false (nothing written) if the id is unknown.
    pub fn update(&mut self, mut entry: Entry) -> Result<bool, Error> {
        self.writable()?;
        web_host_from_url(&mut entry);
        let Some(slot) = self.entries.iter_mut().find(|e| e.id == entry.id) else {
            return Ok(false);
        };
        // SESS-002: `entry` may be a copy from before the agreement ended or was given (review R2, M1).
        entry.agreed.clone_from(&slot.agreed);
        let old = std::mem::replace(
            slot,
            Entry {
                origin: Origin::Saved,
                ..entry
            },
        );
        self.revision = next_revision();
        if let Err(e) = self.save() {
            if let Some(slot) = self.entries.iter_mut().find(|e| e.id == old.id) {
                *slot = old;
            }
            self.adopt_disk();
            return Err(e);
        }
        Ok(true)
    }

    /// [`Self::update`] for several sessions with one write; ids that are gone are left out. How many changed.
    pub fn update_many(&mut self, entries: Vec<Entry>) -> Result<usize, Error> {
        self.writable()?;
        let before = self.entries.clone();
        let mut n = 0;
        let mut new: std::collections::HashMap<String, Entry> =
            entries.into_iter().map(|e| (e.id.clone(), e)).collect();
        for slot in &mut self.entries {
            if let Some(mut e) = new.remove(&slot.id) {
                web_host_from_url(&mut e);
                e.origin = Origin::Saved;
                e.agreed = slot.agreed.take();
                *slot = e;
                n += 1;
            }
        }
        if n == 0 {
            return Ok(0);
        }
        self.revision = next_revision();
        if let Err(e) = self.save() {
            self.entries = before;
            self.adopt_disk();
            return Err(e);
        }
        Ok(n)
    }

    /// Changes sessions, explicit folders and folder looks in any way with **one** write (SYNC-001). When another MyXterm
    /// wrote the file meanwhile, its state is taken over first, so `f` sees what is on the disk. Nothing is changed when
    /// the save is refused.
    pub fn rewrite<T>(
        &mut self,
        f: impl FnOnce(&mut Vec<Entry>, &mut Vec<Vec<String>>, &mut Vec<(Vec<String>, look::Look)>) -> T,
    ) -> Result<T, Error> {
        self.writable()?;
        let bytes =
            myxterm_paths::store::read(&self.path).map_err(|e| Error::Io(self.path.clone(), e))?;
        let now = myxterm_paths::store::Fingerprint::of(bytes.as_deref());
        let lost = bytes.is_none() && now != self.disk;
        if let Some(b) = bytes.filter(|_| now != self.disk) {
            let file = parse_file(&self.path, &b)?;
            if file.version > FILE_VERSION {
                return Err(Error::ReadOnly(self.path.clone()));
            }
            self.on_disk = Some((file_state(file), now));
            self.adopt_disk();
        }
        let before = self.state();
        let out = f(&mut self.entries, &mut self.folders, &mut self.looks);
        for e in &mut self.entries {
            web_host_from_url(e);
            e.origin = Origin::Saved;
        }
        self.looks.retain(|(_, l)| !l.is_empty());
        self.looks.sort_by(|a, b| a.0.cmp(&b.0));
        (self.folders).extend(self.looks.iter().map(|(p, _)| p.clone()));
        self.folders.retain(|p| !p.is_empty());
        self.folders.sort();
        self.folders.dedup();
        // `f` never sees them: they are this computer's own. One ends with its folder's record.
        let folders = &self.folders;
        (self.sign_ins).retain(|(p, _)| folders.binary_search(p).is_ok());
        // A file that is gone is written also without a change: these sessions are the only copy of it.
        if !lost && self.state() == before {
            return Ok(out);
        }
        self.revision = next_revision();
        if let Err(e) = self.save() {
            self.put_state(before);
            self.adopt_disk();
            return Err(e);
        }
        Ok(out)
    }

    /// The folders with a record of their own, sorted; [`Store::folders`] adds those that sessions imply.
    pub fn explicit_folders(&self) -> &[Vec<String>] {
        &self.folders
    }

    /// Copies a session as "<name> (copy)" next to the original. Returns the new id.
    pub fn duplicate(&mut self, id: &str) -> Result<Option<String>, Error> {
        let Some(mut e) = self.get(id).cloned() else {
            return Ok(None);
        };
        e.name = format!("{} (copy)", e.name);
        self.add_as_is(e).map(Some)
    }

    /// The icon set on the folder at `path` (issue #343), if it is one this build draws.
    pub fn folder_icon(&self, path: &[String]) -> Option<icon::FolderIcon> {
        self.looks
            .iter()
            .find(|(p, _)| p == path)
            .and_then(|(_, l)| l.folder_icon())
    }

    /// The user's own picture on the folder at `path`.
    pub fn folder_own_icon(&self, path: &[String]) -> Option<icon::OwnIcon> {
        self.looks
            .iter()
            .find(|(p, _)| p == path)
            .and_then(|(_, l)| l.own_icon())
    }

    /// Every folder that has a look: (path, look), sorted by path.
    pub fn folder_looks(&self) -> &[(Vec<String>, look::Look)] {
        &self.looks
    }

    /// How the folder at `path` itself says its sessions sign in (SESS-002).
    pub fn folder_sign_in(&self, path: &[String]) -> Option<&FolderSignIn> {
        folder_sign_in::at(&self.sign_ins, path)
    }

    /// Every folder with a sign-in, sorted by path.
    pub fn folder_sign_ins(&self) -> &[(Vec<String>, FolderSignIn)] {
        &self.sign_ins
    }

    /// What signs `e` in, a saved session or one in the editor that isn't saved yet: its own values, else the nearest
    /// folder's, and whether that may be used.
    pub fn resolve(&self, e: &Entry) -> Resolved {
        resolve_in(e, &self.entries, &self.sign_ins)
    }

    /// [`Store::resolve`] for the saved session `id`.
    pub fn resolved(&self, id: &str) -> Option<Resolved> {
        self.get(id).map(|e| self.resolve(e))
    }

    /// What the person has to agree to before session `id` takes it from its folders; `None`: nothing. It counts once
    /// [`Op::Agree`] with it was applied, that is, saved.
    pub fn offer(&self, id: &str) -> Option<Offer> {
        folder_sign_in::Tree::new(&self.entries, &self.sign_ins).offer(self.get(id)?)
    }

    /// The same for every session in `path` and its subfolders, as if the folder had `sign_in`: the list a person is shown
    /// before it is set.
    pub fn offers(&self, path: &[String], sign_in: &FolderSignIn) -> Vec<Offer> {
        self.preview(path, sign_in).offers
    }

    /// What the sessions in `path` and its subfolders would do with `sign_in` there, for the sheet that sets it.
    pub fn preview(&self, path: &[String], sign_in: &FolderSignIn) -> Preview {
        let mut all = self.sign_ins.clone();
        all.retain(|(p, _)| p != path);
        all.push((path.to_vec(), sign_in.clone()));
        all.sort_by(|a, b| a.0.cmp(&b.0));
        let inside = self.entries.iter().filter(|e| e.folder.starts_with(path));
        folder_sign_in::Tree::new(&self.entries, &all).preview(inside)
    }

    /// [`Self::offer`] for each of `ids` that has something to agree to.
    pub fn offers_of<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> Vec<Offer> {
        if self.sign_ins.is_empty() {
            return Vec::new();
        }
        let tree = folder_sign_in::Tree::new(&self.entries, &self.sign_ins);
        (ids.into_iter())
            .filter_map(|id| tree.offer(tree.get(id)?))
            .collect()
    }

    /// The logins that folders have, each with its folder and how many sessions get it there, agreed to or not.
    pub fn folder_logins(&self) -> Vec<(String, Vec<String>, usize)> {
        folder_sign_in::given(&self.entries, &self.sign_ins)
    }

    fn state(&self) -> Tree {
        (
            self.entries.clone(),
            self.folders.clone(),
            self.looks.clone(),
            self.sign_ins.clone(),
        )
    }

    fn put_state(&mut self, t: Tree) {
        (self.entries, self.folders, self.looks, self.sign_ins) = t;
    }

    /// Distinct folder paths (every prefix included), sorted, for folder pickers and the tree.
    pub fn folders(&self) -> Vec<Vec<String>> {
        // A set, not `Vec::contains`: 10,000 sessions in 800 folders must not cost 10⁷ comparisons (R1 F3).
        let mut out: std::collections::BTreeSet<&[String]> = std::collections::BTreeSet::new();
        let paths = self
            .folders
            .iter()
            .map(Vec::as_slice)
            .chain(self.entries.iter().map(|e| e.folder.as_slice()));
        for f in paths {
            for n in 1..=f.len() {
                if !out.insert(&f[..n]) {
                    // Every shorter prefix of a known path is known too.
                    if out.contains(f) {
                        break;
                    }
                }
            }
        }
        out.into_iter().map(<[String]>::to_vec).collect()
    }

    /// Renames the folder at `path` (last component) for every session inside it, sub-folders included.
    /// Returns how many sessions moved.
    /// Refuses to rename onto an existing sibling (it would silently merge two folders, SESSION_TREE_R1 F6).
    pub fn rename_folder(&mut self, path: &[String], new_name: &str) -> Result<usize, Error> {
        let n = self.in_folder(path).len();
        match self.apply(Op::RenameFolder {
            path: path.to_vec(),
            name: new_name.to_string(),
        }) {
            Ok(Some(_)) => Ok(n),
            Ok(None) => Ok(0),
            Err(e) => Err(e),
        }
    }

    /// Moves sessions into `folder` (drag and drop, "Move to…"). Only `folder` changes on each entry.
    pub fn move_to(&mut self, ids: &[String], folder: &[String]) -> Result<usize, Error> {
        let n = self
            .entries
            .iter()
            .filter(|e| ids.contains(&e.id) && e.folder != folder)
            .count();
        self.apply(Op::Move {
            ids: ids.to_vec(),
            folder: folder.to_vec(),
        })?;
        Ok(n)
    }

    /// The folders directly in `parent` (empty = the top level).
    fn folders_in(&self, parent: &[String]) -> std::collections::BTreeSet<Vec<String>> {
        self.folders
            .iter()
            .chain(self.entries.iter().map(|e| &e.folder))
            .filter(|f| f.len() > parent.len() && f.starts_with(parent))
            .map(|f| f[..=parent.len()].to_vec())
            .collect()
    }

    /// Changes the look of the existing folder `path`; returns whether it changed. An implied folder gets a record
    /// for its look and keeps it when the look empties: nothing tells it from a folder the user made, which must stay
    /// when its last session leaves (review SIDEBAR_448 M1).
    fn edit_look(&mut self, path: &[String], edit: impl FnOnce(&mut look::Look)) -> bool {
        let at = self.looks.iter().position(|(p, _)| p == path);
        let old = at.map(|i| self.looks[i].1.clone()).unwrap_or_default();
        let mut new = old.clone();
        edit(&mut new);
        if new == old {
            return false;
        }
        match at {
            Some(i) if new.is_empty() => {
                self.looks.remove(i);
            }
            Some(i) => self.looks[i].1 = new,
            None => {
                self.looks.push((path.to_vec(), new));
                if !self.folders.iter().any(|f| f == path) {
                    self.folders.push(path.to_vec());
                }
            }
        }
        true
    }

    fn folder_exists(&self, path: &[String]) -> bool {
        path.is_empty()
            || self.folders.iter().any(|f| f.starts_with(path))
            || self.entries.iter().any(|e| e.folder.starts_with(path))
    }

    /// Applies one operation and saves once. `Ok(None)`: nothing to do (no write). `Ok(Some(undo))`: done.
    pub fn apply(&mut self, op: Op) -> Result<Option<Undo>, Error> {
        self.writable()?;
        let mut undo = Undo {
            entries: self.entries.clone(),
            folders: self.folders.clone(),
            looks: self.looks.clone(),
            sign_ins: self.sign_ins.clone(),
            after: Default::default(),
        };
        let changed = match self.apply_in_memory(op) {
            Ok(changed) => changed,
            Err(e) => {
                // A refused part of a batch may follow parts already applied in memory.
                self.entries = undo.entries;
                self.folders = undo.folders;
                self.looks = undo.looks;
                self.sign_ins = undo.sign_ins;
                return Err(e);
            }
        };
        if !changed {
            return Ok(None);
        }
        self.folders.sort();
        self.folders.dedup();
        self.looks.sort_by(|a, b| a.0.cmp(&b.0));
        self.looks.dedup_by(|a, b| a.0 == b.0);
        self.sign_ins.sort_by(|a, b| a.0.cmp(&b.0));
        // Part of the operation, so that undoing it finds the sessions as it left them.
        folder_sign_in::settle(&mut self.entries, &self.sign_ins);
        self.revision = next_revision();
        undo.after = std::sync::Arc::new(self.state());
        if let Err(e) = self.save_as(Some(&undo.after)) {
            self.entries = undo.entries;
            self.folders = undo.folders;
            self.looks = undo.looks;
            self.sign_ins = undo.sign_ins;
            self.adopt_disk();
            return Err(e);
        }
        Ok(Some(undo))
    }

    /// The change itself, without saving: `Ok(false)` = nothing to do.
    fn apply_in_memory(&mut self, op: Op) -> Result<bool, Error> {
        let invalid = |s: &str| Err(Error::Invalid(s.to_string()));
        Ok(match op {
            Op::CreateFolder(path) => {
                let Some((name, parent)) = path.split_last() else {
                    return invalid("Choose where the folder goes.");
                };
                let name = validate_folder_name(name).map_err(Error::Invalid)?;
                if !self.folder_exists(parent) {
                    return invalid("The parent folder no longer exists.");
                }
                let mut full = parent.to_vec();
                full.push(name);
                if self.folder_exists(&full) {
                    return Err(Error::Invalid(format!(
                        "A folder named \"{}\" already exists here.",
                        full.last().map(String::as_str).unwrap_or_default()
                    )));
                }
                self.folders.push(full);
                true
            }
            Op::RenameFolder { path, name } => {
                if path.is_empty() || !self.folder_exists(&path) {
                    return invalid("That folder no longer exists.");
                }
                let name = validate_folder_name(&name).map_err(Error::Invalid)?;
                if path.last() == Some(&name) {
                    return Ok(false);
                }
                let mut target = path[..path.len() - 1].to_vec();
                target.push(name.clone());
                if self.folder_exists(&target) {
                    return Err(Error::Invalid(format!(
                        "A folder named \"{name}\" already exists here; rename it first or move the sessions instead."
                    )));
                }
                let at = path.len() - 1;
                for e in &mut self.entries {
                    if e.folder.starts_with(&path) {
                        e.folder[at] = name.clone();
                    }
                }
                for f in &mut self.folders {
                    if f.starts_with(&path) {
                        f[at] = name.clone();
                    }
                }
                let looks = self.looks.iter_mut().map(|(f, _)| f);
                for f in looks.chain(self.sign_ins.iter_mut().map(|(f, _)| f)) {
                    if f.starts_with(&path) {
                        f[at] = name.clone();
                    }
                }
                true
            }
            Op::Move { ids, folder } => {
                if !self.folder_exists(&folder) {
                    return invalid("The target folder no longer exists.");
                }
                let mut n = 0;
                for e in &mut self.entries {
                    if ids.contains(&e.id) && e.folder != folder {
                        e.folder = folder.clone();
                        // Arrives after the arranged sessions, by name (issue #228).
                        e.order = None;
                        n += 1;
                    }
                }
                n > 0
            }
            Op::Arrange { folder, ids } => {
                if !self.folder_exists(&folder) {
                    return invalid("The target folder no longer exists.");
                }
                let mut changed = false;
                for e in &mut self.entries {
                    let place = ids.iter().position(|id| *id == e.id).map(|p| p as u32);
                    if place.is_some() && e.folder != folder {
                        e.folder = folder.clone();
                        changed = true;
                    }
                    if e.folder == folder && e.order != place {
                        e.order = place;
                        changed = true;
                    }
                }
                changed
            }
            Op::SortByName(folder) => {
                let mut changed = false;
                for e in &mut self.entries {
                    if e.folder == folder && e.order.is_some() {
                        e.order = None;
                        changed = true;
                    }
                }
                for path in self.folders_in(&folder) {
                    changed |= self.edit_look(&path, |l| l.set_order(None));
                }
                changed
            }
            Op::MoveFolder { path, parent } => {
                if path.is_empty() || !self.folder_exists(&path) {
                    return invalid("That folder no longer exists.");
                }
                if parent.starts_with(&path) {
                    return invalid("A folder can't move into itself.");
                }
                if !self.folder_exists(&parent) {
                    return invalid("The target folder no longer exists.");
                }
                if path[..path.len() - 1] == parent[..] {
                    return Ok(false); // dropped on its own parent: no write (R1 §2.2)
                }
                let mut target = parent.clone();
                target.push(path[path.len() - 1].clone());
                if self.folder_exists(&target) {
                    return Err(Error::Invalid(format!(
                        "A folder named \"{}\" already exists there.",
                        target.last().map(String::as_str).unwrap_or_default()
                    )));
                }
                let rebase = |p: &mut Vec<String>| {
                    if p.starts_with(&path) {
                        let rest = p[path.len()..].to_vec();
                        *p = target.iter().cloned().chain(rest).collect();
                    }
                };
                self.entries.iter_mut().for_each(|e| rebase(&mut e.folder));
                self.folders.iter_mut().for_each(rebase);
                self.looks.iter_mut().for_each(|(p, _)| rebase(p));
                self.sign_ins.iter_mut().for_each(|(p, _)| rebase(p));
                // Arrives after the arranged folders, by name, as a moved session does.
                self.edit_look(&target, |l| l.set_order(None));
                // Keep the moved folder even if it has no sessions.
                if !self.folders.contains(&target) {
                    self.folders.push(target.clone());
                }
                true
            }
            Op::Ungroup(path) => {
                if path.is_empty() || !self.folder_exists(&path) {
                    return invalid("That folder no longer exists.");
                }
                let at = path.len() - 1;
                // A sub-folder that would land next to a same-named sibling is refused, never merged (R1 §1.5).
                let parent = &path[..at];
                let children: std::collections::BTreeSet<&String> = self
                    .folders
                    .iter()
                    .chain(self.entries.iter().map(|e| &e.folder))
                    .filter(|p| p.len() > path.len() && p.starts_with(&path))
                    .map(|p| &p[path.len()])
                    .collect();
                for child in children {
                    let mut target = parent.to_vec();
                    target.push(child.clone());
                    if self.folder_exists(&target) {
                        let at_name = if parent.is_empty() {
                            "The top level".to_string()
                        } else {
                            parent.join(" / ")
                        };
                        return Err(Error::Invalid(format!(
                            "{at_name} already has a folder named \"{child}\"; rename one of them first."
                        )));
                    }
                }
                for e in &mut self.entries {
                    if e.folder.starts_with(&path) {
                        // The folder's own sessions join the parent's: they follow its arranged ones by name.
                        if e.folder == path {
                            e.order = None;
                        }
                        e.folder.remove(at);
                    }
                }
                let joined: Vec<Vec<String>> = self
                    .folders_in(&path)
                    .into_iter()
                    .map(|mut f| {
                        f.remove(at);
                        f
                    })
                    .collect();
                self.folders.retain(|f| f != &path);
                for f in &mut self.folders {
                    if f.starts_with(&path) {
                        f.remove(at);
                    }
                }
                // The removed folder's icon goes with it; its sub-folders keep theirs one level up. Its heading stays
                // over the first of them (unless that one has its own): it named the place in the list.
                let place = |f: &[String]| {
                    let look = self.looks.iter().find(|(p, _)| p == f);
                    look.and_then(|(_, l)| l.order()).unwrap_or(u32::MAX)
                };
                let first = joined.iter().min_by_key(|f| {
                    let mut old = (*f).clone();
                    old.insert(at, path[at].clone());
                    place(&old)
                });
                let first = first.cloned();
                let heading = self
                    .looks
                    .iter()
                    .find(|(f, _)| f == &path)
                    .and_then(|(_, l)| l.heading().map(str::to_string));
                self.looks.retain(|(f, _)| f != &path);
                // Its sign-in goes with it, too: its sessions have the parent's from now on, if they agree to it.
                self.sign_ins.retain(|(f, _)| f != &path);
                let looks = self.looks.iter_mut().map(|(f, _)| f);
                for f in looks.chain(self.sign_ins.iter_mut().map(|(f, _)| f)) {
                    if f.starts_with(&path) {
                        f.remove(at);
                    }
                }
                // Its sub-folders join the parent's: they follow the arranged ones by name.
                for f in joined {
                    self.edit_look(&f, |l| l.set_order(None));
                }
                if let (Some(f), Some(text)) = (first, heading) {
                    self.edit_look(&f, |l| {
                        if l.heading().is_none() {
                            l.set_heading(Some(text));
                        }
                    });
                }
                true
            }
            Op::DeleteFolder(path) => {
                if path.is_empty() || !self.folder_exists(&path) {
                    return invalid("That folder no longer exists.");
                }
                self.entries.retain(|e| !e.folder.starts_with(&path));
                self.folders.retain(|f| !f.starts_with(&path));
                self.looks.retain(|(f, _)| !f.starts_with(&path));
                self.sign_ins.retain(|(f, _)| !f.starts_with(&path));
                true
            }
            Op::DeleteSessions(ids) => {
                let before = self.entries.len();
                self.entries.retain(|e| !ids.contains(&e.id));
                self.entries.len() != before
            }
            Op::Restore(removal) => self.restore_in_memory(*removal),
            Op::RenameSession { id, name } => {
                let name = name.trim();
                if name.is_empty() {
                    return invalid("A session needs a name.");
                }
                let Some(e) = self.entries.iter_mut().find(|e| e.id == id) else {
                    return invalid("That session no longer exists.");
                };
                if e.name == name {
                    return Ok(false);
                }
                e.name = name.to_string();
                true
            }
            Op::Edit(mut entry) => {
                web_host_from_url(&mut entry);
                let Some(e) = self.entries.iter_mut().find(|e| e.id == entry.id) else {
                    return invalid("That session no longer exists.");
                };
                // Only `Op::Agree` agrees (SESS-002); one that no longer fits the new values ends with this write.
                entry.agreed = e.agreed.clone();
                if *e == *entry {
                    return Ok(false);
                }
                *e = *entry;
                true
            }
            Op::SetIcon { ids, icon } => {
                let known = |i: &str| {
                    icon::SessionIcon::parse(i).is_some() || icon::OwnIcon::parse(i).is_some()
                };
                if icon.as_deref().is_some_and(|i| !known(i)) {
                    return invalid("That icon isn't one MyXterm has.");
                }
                let mut changed = false;
                for e in &mut self.entries {
                    if ids.contains(&e.id) && e.look.icon != icon {
                        e.look.set_icon(icon.as_deref());
                        changed = true;
                    }
                }
                changed
            }
            Op::SetFolderIcon { path, icon } => {
                if path.is_empty() || !self.folder_exists(&path) {
                    return invalid("That folder no longer exists.");
                }
                let known = |i: &str| {
                    icon::FolderIcon::parse(i).is_some() || icon::OwnIcon::parse(i).is_some()
                };
                if icon.as_deref().is_some_and(|i| !known(i)) {
                    return invalid("That icon isn't one MyXterm has.");
                }
                self.edit_look(&path, |l| l.set_icon(icon.as_deref()))
            }
            Op::ArrangeFolders { parent, names } => {
                if !self.folder_exists(&parent) {
                    return invalid("The target folder no longer exists.");
                }
                let mut changed = false;
                for path in self.folders_in(&parent) {
                    let place = path
                        .last()
                        .and_then(|n| names.iter().position(|m| m == n))
                        .map(|p| p as u32);
                    changed |= self.edit_look(&path, |l| l.set_order(place));
                }
                changed
            }
            Op::SetFolderHeading { path, heading } => {
                if path.is_empty() || !self.folder_exists(&path) {
                    return invalid("That folder no longer exists.");
                }
                let heading = match heading.as_deref().map(look::valid_heading) {
                    None => None,
                    Some(Ok(h)) => Some(h),
                    Some(Err(why)) => return Err(Error::Invalid(why)),
                };
                self.edit_look(&path, |l| l.set_heading(heading))
            }
            Op::SetFolderSignIn { path, sign_in } => {
                if path.is_empty() || !self.folder_exists(&path) {
                    return invalid("That folder no longer exists.");
                }
                let sign_in = sign_in.filter(|s| !s.is_empty());
                if let Some(s) = &sign_in {
                    s.check().map_err(Error::Invalid)?;
                }
                // Not `folder_sign_in`: a rename earlier in the batch may have left them unsorted.
                let old = self.sign_ins.iter().position(|(p, _)| *p == path);
                if old.map(|i| &self.sign_ins[i].1) == sign_in.as_ref() {
                    return Ok(false);
                }
                if let Some(i) = old {
                    self.sign_ins.remove(i);
                }
                if let Some(s) = sign_in {
                    if !self.folders.contains(&path) {
                        self.folders.push(path.clone());
                    }
                    self.sign_ins.push((path, s));
                }
                self.sign_ins.sort_by(|a, b| a.0.cmp(&b.0));
                true
            }
            Op::Agree { offers, prod } => {
                if !prod && offers.iter().any(|o| o.prod) {
                    return invalid("A PROD session has to be chosen by name.");
                }
                self.sign_ins.sort_by(|a, b| a.0.cmp(&b.0));
                let tree = folder_sign_in::Tree::new(&self.entries, &self.sign_ins);
                let mut new = std::collections::HashMap::new();
                for o in offers {
                    let now = tree.get(&o.id).and_then(|e| tree.needs(e));
                    if now.as_ref() != Some(&o) {
                        return invalid(
                            "A session or its folder's sign-in changed meanwhile, so nothing was changed. Look at the list again.",
                        );
                    }
                    new.insert(o.id.clone(), o.agreed());
                }
                let mut changed = false;
                for e in &mut self.entries {
                    if let Some(a) = new.remove(&e.id).map(Some).filter(|a| *a != e.agreed) {
                        e.agreed = a;
                        changed = true;
                    }
                }
                changed
            }
            Op::SetFolderRunbook { path, id } => {
                if path.is_empty() || !self.folder_exists(&path) {
                    return invalid("That folder no longer exists.");
                }
                self.edit_look(&path, |l| l.set_runbook(id))
            }
            Op::Batch(ops) => {
                let mut changed = false;
                for op in ops {
                    changed |= self.apply_in_memory(op)?;
                }
                changed
            }
        })
    }

    /// Restores the state before an operation, in one write. Only what the operation changed is reverted: changes
    /// merged in from another MyXterm since then stay. Refused ([`Error::Conflict`]) when one of them touched the
    /// same session.
    pub fn undo(&mut self, undo: Undo) -> Result<(), Error> {
        self.writable()?;
        let entries =
            myxterm_paths::store::merge_keyed(&undo.after.0, &undo.entries, &self.entries, |e| {
                e.id.as_str()
            })
            .map_err(|ids| {
                Error::Conflict(format!(
                    "Can't undo: {} changed since, in another MyXterm window or by hand.",
                    self.names(&ids)
                ))
            })?;
        let mut folders =
            myxterm_paths::store::merge_set(&undo.after.1, &undo.folders, &self.folders);
        let looks = merge_looks(
            &undo.after.2,
            &undo.looks,
            &self.looks,
            &mut folders,
            &entries,
        );
        // A folder of an old name made since then has sessions that never had its sign-in (as in `restore_in_memory`).
        let mut back = undo.sign_ins.clone();
        back.retain(|(p, _)| {
            folder_sign_in::exists(p, &undo.after.1, &undo.after.0)
                || !folder_sign_in::exists(p, &self.folders, &self.entries)
        });
        let sign_ins = folder_sign_in::merge(
            [&undo.after.3, &back, &self.sign_ins],
            [
                (&undo.after.1, &undo.after.0),
                (&undo.folders, &undo.entries),
                (&self.folders, &self.entries),
            ],
            &mut folders,
            &entries,
        )
        .map_err(|paths| {
            Error::Conflict(format!(
                "Can't undo: the sign-in of folder {} changed since, in another MyXterm window or by hand.",
                folder_sign_in::names(&paths)
            ))
        })?;
        let redo = self.state();
        self.put_state((entries, folders, looks, sign_ins));
        self.revision = next_revision();
        if let Err(e) = self.save() {
            self.put_state(redo);
            self.adopt_disk();
            return Err(e);
        }
        Ok(())
    }

    /// Ids of every session in `path` and its sub-folders (for "Open all" and folder delete confirmation).
    pub fn in_folder(&self, path: &[String]) -> Vec<String> {
        self.entries
            .iter()
            .filter(|e| e.folder.starts_with(path))
            .map(|e| e.id.clone())
            .collect()
    }

    pub fn remove(&mut self, id: &str) -> Result<bool, Error> {
        self.writable()?;
        let before = self.entries.len();
        let snapshot = self.entries.clone();
        self.entries.retain(|e| e.id != id);
        let removed = self.entries.len() != before;
        if removed {
            self.revision = next_revision();
            if let Err(e) = self.save() {
                self.entries = snapshot;
                self.adopt_disk();
                return Err(e);
            }
        }
        Ok(removed)
    }

    /// Writes the file (atomic, durable, 0600, previous version kept as `.bak`; `myxterm_paths::store`). If another
    /// MyXterm changed the file since this store read or wrote it, both changes are merged by session id and folder
    /// path and the store takes the merged state; a clash is refused with [`Error::Conflict`] and nothing is written.
    pub fn save(&mut self) -> Result<(), Error> {
        self.save_as(None)
    }

    /// `settled`: the state in memory, when [`folder_sign_in::settle`] has just looked through it. Once is enough for one
    /// write, unless another window's file comes in.
    fn save_as(&mut self, settled: Option<&std::sync::Arc<Tree>>) -> Result<(), Error> {
        self.writable()?;
        let path = self.path.clone();
        let io = |e| Error::Io(path.clone(), e);
        let mut merged: Option<std::sync::Arc<Tree>> = None;
        let mut clash = None;
        let disk = myxterm_paths::store::save_checked(&self.path, self.disk, true, |on_disk| {
            use myxterm_paths::store::OnDisk;
            let theirs = match on_disk {
                OnDisk::Unchanged | OnDisk::Changed(None) => None,
                OnDisk::Changed(Some(b)) => {
                    let fp = myxterm_paths::store::Fingerprint::of(Some(&b));
                    let file = parse_file(&path, &b).map_err(|e| {
                        Error::Conflict(format!(
                            "{} was changed outside this window and can't be read now ({e}); nothing was saved and the file was left as it is.",
                            path.display()
                        ))
                    })?;
                    if file.version > FILE_VERSION {
                        return Err(Error::ReadOnly(path.clone()));
                    }
                    Some((file_state(file), fp))
                }
            };
            let (mut entries, folders, looks, sign_ins) = match theirs {
                None => {
                    if let Some(tree) = settled {
                        let text = file_text(&tree.0, &tree.1, &tree.2, &tree.3)
                            .map_err(|e| Error::Parse(path.clone(), e))?;
                        merged = Some(tree.clone());
                        return Ok(text.into_bytes());
                    }
                    self.state()
                }
                Some((theirs, fp)) => {
                    let (t_entries, t_folders, t_looks, t_sign_ins) = &theirs;
                    let entries = myxterm_paths::store::merge_keyed(
                        &self.base.0,
                        &self.entries,
                        t_entries,
                        |e| e.id.as_str(),
                    )
                    .map_err(|ids| {
                        clash = Some((theirs.clone(), fp));
                        Error::Conflict(format!(
                            "Not saved: {} was also changed in another MyXterm window (or by hand) at the same time. That version was kept; make the change again.",
                            self.names(&ids)
                        ))
                    })?;
                    let mut folders =
                        myxterm_paths::store::merge_set(&self.base.1, &self.folders, t_folders);
                    let looks =
                        merge_looks(&self.base.2, &self.looks, t_looks, &mut folders, &entries);
                    let sign_ins = folder_sign_in::merge(
                        [&self.base.3, &self.sign_ins, t_sign_ins],
                        [
                            (&self.base.1, &self.base.0),
                            (&self.folders, &self.entries),
                            (t_folders, t_entries),
                        ],
                        &mut folders,
                        &entries,
                    )
                    .map_err(|paths| {
                        clash = Some((theirs.clone(), fp));
                        Error::Conflict(format!(
                            "Not saved: folder {} or its sign-in was also changed in another MyXterm window (or by hand) at the same time. That version was kept; make the change again.",
                            folder_sign_in::names(&paths)
                        ))
                    })?;
                    (entries, folders, looks, sign_ins)
                }
            };
            // The last word on every write, whoever made the change: what no longer fits doesn't reach the file.
            folder_sign_in::settle(&mut entries, &sign_ins);
            let text = file_text(&entries, &folders, &looks, &sign_ins)
                .map_err(|e| Error::Parse(path.clone(), e))?;
            merged = Some((entries, folders, looks, sign_ins).into());
            Ok::<_, Error>(text.into_bytes())
        });
        let disk = match disk {
            Ok(d) => d,
            Err(Error::Io(_, e)) => return Err(io(e)),
            Err(e) => {
                self.on_disk = clash;
                return Err(e);
            }
        };
        let merged = merged.unwrap_or_default();
        let same = settled.is_some_and(|s| std::sync::Arc::ptr_eq(s, &merged));
        if !same && *merged != self.state() {
            self.put_state((*merged).clone());
            self.revision = next_revision();
        }
        self.base = merged;
        self.now.set(self.base.clone(), disk);
        self.disk = disk;
        self.tell();
        Ok(())
    }

    /// After a refused save and its rollback: takes over the file as it is now (see `on_disk`).
    fn adopt_disk(&mut self) {
        if let Some((state, disk)) = self.on_disk.take() {
            self.base = std::sync::Arc::new(state.clone());
            self.now.set(self.base.clone(), disk);
            self.put_state(state);
            self.disk = disk;
            self.revision = next_revision();
            self.tell();
        }
    }

    /// "Session “a”, “b”" for a conflict message (ids of sessions gone here are named by id).
    fn names(&self, ids: &[String]) -> String {
        let list: Vec<String> = ids
            .iter()
            .take(3)
            .map(|id| {
                let name = self
                    .entries
                    .iter()
                    .chain(&self.base.0)
                    .find(|e| &e.id == id)
                    .map_or(id.as_str(), |e| e.name.as_str());
                format!("\u{201c}{name}\u{201d}")
            })
            .collect();
        let more = ids.len().saturating_sub(3);
        let s = if ids.len() == 1 {
            "session"
        } else {
            "sessions"
        };
        if more > 0 {
            format!("{s} {} and {more} more", list.join(", "))
        } else {
            format!("{s} {}", list.join(", "))
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Io(PathBuf::new(), e)
    }
}

/// The sessions in the text of a `sessions.toml`, if this MyXterm can open and change such a file (a backup, before it
/// is restored).
pub fn sessions_in(text: &str) -> Option<Vec<Entry>> {
    let file = toml::from_str::<File>(text).ok()?;
    (file.version <= FILE_VERSION).then(|| file_state(file).0)
}

/// Whether a folder in the text of a `sessions.toml` has a sign-in for its sessions.
pub fn has_folder_sign_in(text: &str) -> bool {
    toml::from_str::<File>(text).is_ok_and(|f| f.folders.iter().any(|f| !f.sign_in.is_empty()))
}

/// The text of a `sessions.toml` from somewhere else, without what a person agreed to there ([`Entry::agreed`]): that a
/// folder's login may go to a session's host is said on this computer (SESS-002). Everything else stays, also what this
/// version doesn't know. `None`: it can't be read, so nobody can say what is in it.
pub fn without_agreements(text: &str) -> Option<String> {
    let mut file = text.parse::<toml::Table>().ok()?;
    let mut found = false;
    match file.get_mut("session") {
        None => {}
        Some(toml::Value::Array(all)) => {
            for e in all {
                found |= e.as_table_mut()?.remove("agreed").is_some();
            }
        }
        Some(_) => return None,
    }
    if !found {
        return Some(text.to_owned());
    }
    toml::to_string_pretty(&file).ok()
}

fn parse_file(path: &Path, bytes: &[u8]) -> Result<File, Error> {
    let text =
        std::str::from_utf8(bytes).map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))?;
    toml::from_str::<File>(text).map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))
}

/// Entries, the sorted, unique explicit folders and the folders' looks of a parsed file.
fn file_state(file: File) -> Tree {
    let records: Vec<FolderRecord> = file
        .folders
        .into_iter()
        .filter(|f| !f.path.is_empty())
        .collect();
    let mut folders: Vec<Vec<String>> = records.iter().map(|f| f.path.clone()).collect();
    folders.sort();
    folders.dedup();
    let mut sign_ins: SignIns = (records.iter())
        .filter(|f| !f.sign_in.is_empty())
        .map(|f| (f.path.clone(), f.sign_in.clone()))
        .collect();
    sign_ins.sort_by(|a, b| a.0.cmp(&b.0));
    sign_ins.dedup_by(|a, b| a.0 == b.0);
    let mut looks: Looks = records
        .into_iter()
        .filter(|f| !f.look.is_empty())
        .map(|f| (f.path, f.look))
        .collect();
    // A folder listed twice (a hand edit): the first record's look wins.
    looks.sort_by(|a, b| a.0.cmp(&b.0));
    looks.dedup_by(|a, b| a.0 == b.0);
    let mut sessions = file.sessions;
    sessions.iter_mut().for_each(web_host_from_url);
    (sessions, folders, looks, sign_ins)
}

/// A web session's `host` is the parsed address's host, never a second source (code review S2): a hand-edited or
/// shared file can't name one host in `host` and another in `url`. Empty when the address fails the check.
fn web_host_from_url(e: &mut Entry) {
    if e.kind == Kind::Web {
        e.host = web::parse_url(&e.web.url)
            .map(|u| u.host)
            .unwrap_or_default();
    }
}

/// The file text for `entries`, `folders` and the folders' `looks` and `sign_ins`.
fn file_text(
    entries: &[Entry],
    folders: &[Vec<String>],
    looks: &Looks,
    sign_ins: &SignIns,
) -> Result<String, String> {
    // Version 1 unless explicit folders or web sessions exist, so files without them stay readable by older builds.
    let file = File {
        version: version_for(entries, folders, sign_ins),
        folders: folders
            .iter()
            .map(|p| FolderRecord {
                path: p.clone(),
                look: looks
                    .iter()
                    .find(|(q, _)| q == p)
                    .map(|(_, l)| l.clone())
                    .unwrap_or_default(),
                sign_in: folder_sign_in::at(sign_ins, p).cloned().unwrap_or_default(),
            })
            .collect(),
        sessions: entries.to_vec(),
    };
    let text = toml::to_string_pretty(&file).map_err(|e| e.to_string())?;
    let header = "# MyXterm saved sessions. No passwords or keys are stored here.\n\n";
    Ok(format!("{header}{text}"))
}

/// A new saved-session entry (id assigned by [`Store::add`]).
pub fn entry(name: &str, host: &str, user: Option<&str>, port: Option<u16>) -> Entry {
    Entry {
        name: name.to_string(),
        host: host.to_string(),
        user: user.map(str::to_string),
        port,
        ..Entry::default()
    }
}

/// Takes every right from a test's file or folder; false when it can be read all the same (root).
#[cfg(all(test, unix))]
pub(crate) fn test_lock(p: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    std::fs::File::open(p).is_err()
}

#[cfg(all(test, unix))]
pub(crate) fn test_unlock(p: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)).expect("chmod");
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn other_threads_see_a_change_once_it_is_saved() {
        let mut store = Store::load(tmp("now")).unwrap();
        let now = store.now();
        let host = |id: &str| now.get(id).map(|e| e.host);
        let mut e = Entry {
            name: "a".into(),
            host: "a.lab".into(),
            ..Entry::default()
        };
        e.id = store.add(e.clone()).unwrap();
        assert_eq!(host(&e.id).as_deref(), Some("a.lab"));
        e.host = "b.lab".into();
        store.update(e.clone()).unwrap();
        assert_eq!(host(&e.id).as_deref(), Some("b.lab"));
        // Refused and taken back: another window changed the same session.
        let mut other = Store::load(store.path()).unwrap();
        other
            .update(Entry {
                host: "c.lab".into(),
                ..e.clone()
            })
            .unwrap();
        e.host = "d.lab".into();
        assert!(store.update(e.clone()).is_err());
        assert_eq!(host(&e.id).as_deref(), Some("c.lab"), "as the file says");
        store.remove(&e.id).unwrap();
        assert_eq!(host(&e.id), None);
    }

    fn path(p: &[&str]) -> Vec<String> {
        p.iter().map(|s| s.to_string()).collect()
    }

    fn store_with(name: &str, sessions: &[(&str, &[&str], Option<&str>)]) -> Store {
        let mut s = Store::load(tmp(name)).expect("load");
        for (n, folder, env) in sessions {
            let mut e = entry(n, "192.0.2.1", Some("ops"), None);
            e.folder = path(folder);
            e.environment = env.map(str::to_string);
            s.add(e).expect("add");
        }
        s
    }

    /// Issue #465: "Ask for credentials on connect" is in the file only when it is on (older versions refuse a key
    /// they don't know).
    #[test]
    fn variables_for_the_server_are_checked_and_kept() {
        let v = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let ok = v(&["LANG=de_DE.UTF-8", "A_1=x=y z", "EMPTY="]);
        assert_eq!(
            check_env(&ok),
            Ok(vec![
                ("LANG", "de_DE.UTF-8"),
                ("A_1", "x=y z"),
                ("EMPTY", "")
            ])
        );
        use EnvProblem as P;
        for (bad, why) in [
            (v(&["LANG"]), P::Name("LANG".into())),
            (v(&["=x"]), P::Name(String::new())),
            (v(&["1A=x"]), P::Name("1A".into())),
            (v(&["A B=x"]), P::Name("A B".into())),
            (v(&["A\u{7}=x"]), P::Name("A".into())),
            (v(&["TERM=vt100"]), P::Term),
            (v(&["A=1", "A=2"]), P::Twice("A".into())),
            (v(&["A=secret\nB=2"]), P::Value("A".into())),
            (
                vec![format!("A={}", "x".repeat(1025))],
                P::Value("A".into()),
            ),
            ((0..33).map(|i| format!("A{i}=x")).collect(), P::TooMany),
        ] {
            assert_eq!(check_env(&bad), Err(why), "{bad:?}");
        }
        let o = SshOptions {
            env: ok,
            ..SshOptions::default()
        };
        let text = toml::to_string(&o).expect("write");
        assert_eq!(toml::from_str::<SshOptions>(&text).expect("read"), o);
        assert!(
            !toml::to_string(&SshOptions::default())
                .expect("write")
                .contains("env")
        );
    }

    #[test]
    fn only_a_direct_connection_has_an_endpoint() {
        let e = |kind, port| Entry {
            kind,
            port,
            ..entry("a", " 192.0.2.1 ", None, None)
        };
        let at = |e: &Entry| e.direct_endpoint();
        for (kind, port) in [
            (Kind::Ssh, 22),
            (Kind::Mosh, 22),
            (Kind::Telnet, 23),
            (Kind::Rdp, 3389),
            (Kind::Vnc, 5900),
            (Kind::Ftp, 21),
        ] {
            assert_eq!(at(&e(kind, None)), Some(("192.0.2.1".into(), port)));
            assert_eq!(at(&e(kind, Some(7))), Some(("192.0.2.1".into(), 7)));
        }
        let mut w = e(Kind::Web, None);
        w.web.url = "https://[2001:db8::1]/x".into();
        assert_eq!(at(&w), Some(("2001:db8::1".into(), 443)));
        w.web.url = "http://fw.example:8080/".into();
        assert_eq!(at(&w), Some(("fw.example".into(), 8080)));
        for kind in [Kind::Local, Kind::Serial] {
            assert_eq!(at(&e(kind, None)), None);
        }
        assert_eq!(at(&entry("a", "", None, None)), None);
        let mut s = e(Kind::Ssh, None);
        s.jump = Some("ops@192.0.2.9".into());
        assert_eq!(at(&s), None);
        let mut s = e(Kind::Ssh, None);
        s.ssh.proxy_command = vec!["nc".into()];
        assert_eq!(at(&s), None);
        let mut s = e(Kind::Rdp, None);
        s.desktop.tunnel_via = Some("x".into());
        assert_eq!(at(&s), None);
    }

    #[test]
    fn asking_who_signs_in_is_written_only_when_set() {
        let mut s = store_with("asks", &[("a", &[], None)]);
        let text = |s: &Store| std::fs::read_to_string(s.path()).expect("read");
        assert!(!text(&s).contains("ask_sign_in"));
        let mut e = s.entries()[0].clone();
        e.ssh.ask_sign_in = true;
        s.update(e).expect("update");
        assert!(text(&s).contains("ask_sign_in = true"));
        let back = Store::load(s.path()).expect("reload");
        assert!(back.entries()[0].ssh.ask_sign_in);
    }

    #[test]
    fn files_only_is_written_only_when_set() {
        let mut s = store_with("files-only", &[("a", &[], None)]);
        let text = |s: &Store| std::fs::read_to_string(s.path()).expect("read");
        let before = text(&s);
        assert!(!before.contains("files_only"));
        // A file from before the setting: a terminal, and writing it again changes nothing.
        let old = Store::load(s.path()).expect("an older file");
        assert!(!old.entries()[0].ssh.files_only && !old.entries()[0].opens_files());
        let mut e = s.entries()[0].clone();
        s.update(e.clone()).expect("update");
        assert_eq!(text(&s), before);
        e.ssh.files_only = true;
        s.update(e).expect("update");
        assert!(text(&s).contains("files_only = true"));
        let back = Store::load(s.path()).expect("reload");
        assert!(back.entries()[0].opens_files());
        // Left over in a session of another kind it means nothing.
        let mut telnet = back.entries()[0].clone();
        telnet.kind = Kind::Telnet;
        assert!(!telnet.opens_files());
    }

    #[test]
    fn empty_folders_round_trip_and_v1_files_stay_v1() {
        let mut s = store_with("folders-rt", &[("a", &["DC"], None)]);
        let text = std::fs::read_to_string(s.path()).expect("read");
        assert!(
            text.contains("version = 1") && !text.contains("[[folder]]"),
            "{text}"
        );
        s.apply(Op::CreateFolder(path(&["Empty"]))).expect("create");
        s.apply(Op::CreateFolder(path(&["DC", "Racks"])))
            .expect("nested");
        let again = Store::load(s.path()).expect("reload");
        assert!(again.folders().contains(&path(&["Empty"])));
        assert!(again.folders().contains(&path(&["DC", "Racks"])));
        assert!(!again.read_only());
        let text = std::fs::read_to_string(s.path()).expect("read");
        assert!(
            text.contains("version = 2") && text.contains("[[folder]]"),
            "{text}"
        );
    }

    /// A file holding a web session as written by this build (PROTO-008, review M11): read, round-tripped byte for
    /// byte, and written as version 3; removing the last web session goes back to version 1.
    const WEB_FIXTURE: &str = r#"# MyXterm saved sessions. No passwords or keys are stored here.

version = 3

[[session]]
id = "s-web-1"
name = "Switch admin"
folder = []
host = "192.0.2.20"
user = "admin"
environment = "lab"
kind = "web"

[session.web]
url = "http://192.0.2.20:8080/admin?tab=ports"

[[session]]
id = "s-ssh-1"
name = "jump"
folder = []
host = "192.0.2.1"
"#;

    /// GHSA-46cm-f6wh-mw2h: what another MyXterm saved counts at once, not at this one's next save.
    #[test]
    fn the_sessions_now_are_the_files() {
        let dir = std::env::temp_dir().join(format!("myxterm-sessions-now-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let p = dir.join("sessions.toml");
        let mut ours = Store::load(&p).expect("load");
        let now = ours.now();
        let id = ours.add(entry("db", "10.0.0.5", None, None)).expect("add");
        let host = || now.get(&id).map(|e| e.host);
        assert_eq!(host().as_deref(), Some("10.0.0.5"));
        let mut theirs = Store::load(&p).expect("second");
        let mut e = theirs.get(&id).expect("session").clone();
        e.host = "10.0.0.66".into();
        theirs.update(e).expect("update");
        assert_eq!(host().as_deref(), Some("10.0.0.66"));
        assert_eq!(ours.get(&id).expect("ours").host, "10.0.0.5");
        // A save here takes theirs over; a file nobody can read has no sessions, a missing one changed nothing.
        ours.add(entry("web", "10.0.0.7", None, None)).expect("add");
        assert_eq!(host().as_deref(), Some("10.0.0.66"));
        std::fs::write(&p, "not = [toml").expect("write");
        assert_eq!(host(), None);
        std::fs::remove_file(&p).expect("remove");
        assert_eq!(host().as_deref(), Some("10.0.0.66"));
    }

    /// Code review S2: `host` of a web session always comes from its address, at load, add, update and import.
    #[test]
    fn a_web_sessions_host_is_derived_from_its_address() {
        let p = tmp("web-host");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        let text = WEB_FIXTURE.replace("host = \"192.0.2.20\"", "host = \"core-fw\"");
        assert!(text.contains("core-fw"));
        std::fs::write(&p, &text).expect("write");
        let mut s = Store::load(&p).expect("load");
        assert_eq!(s.entries()[0].host, "192.0.2.20", "the address wins");
        assert_eq!(s.entries()[1].host, "192.0.2.1", "other kinds untouched");
        let mut e = s.entries()[0].clone();
        e.host = "elsewhere".into();
        e.web.url = "https://[::ffff:192.0.2.1]/".into();
        s.update(e.clone()).expect("update");
        assert_eq!(s.entries()[0].host, "[::ffff:c000:201]");
        e.web.url = "javascript:alert(1)".into();
        let id = s.add(e.clone()).expect("add");
        let added = s.entries().iter().find(|x| x.id == id).expect("added");
        assert_eq!(added.host, "", "an invalid address has no host");
        assert_eq!(added.label(), "web (invalid address)");
        let mut i = e.clone();
        i.id = "s-imported".into();
        i.web.url = "http://h.example/".into();
        i.host = "other".into();
        s.import(vec![i]).expect("import");
        assert_eq!(
            s.entries()
                .iter()
                .find(|x| x.id == "s-imported")
                .map(|x| x.host.as_str()),
            Some("h.example")
        );
        let again = Store::load(&p).expect("reload");
        assert!(again.entries().iter().all(|x| {
            x.kind != Kind::Web
                || web::parse_url(&x.web.url)
                    .map(|u| u.host)
                    .unwrap_or_default()
                    == x.host
        }));
    }

    #[test]
    fn web_sessions_round_trip_as_version_3() {
        let p = tmp("web-v3");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(&p, WEB_FIXTURE).expect("write");
        let mut s = Store::load(&p).expect("a version-3 file loads");
        assert!(!s.read_only());
        let w = &s.entries()[0];
        assert_eq!(w.kind, Kind::Web);
        assert_eq!(w.user.as_deref(), Some("admin"));
        assert_eq!(
            w.label(),
            "http://192.0.2.20:8080/admin",
            "no query in labels"
        );
        let (entries, folders, looks) = (s.entries().to_vec(), Vec::new(), Vec::new());
        assert_eq!(
            file_text(&entries, &folders, &looks, &SignIns::new()).expect("text"),
            WEB_FIXTURE,
            "round trip"
        );
        // Tab review S6: a pre-release file with `browser = …` loads, and the key isn't written back.
        let old = WEB_FIXTURE.replace(
            "admin?tab=ports\"\n",
            "admin?tab=ports\"\nbrowser = \"firefox\"\n",
        );
        assert!(old.contains("browser"));
        let t =
            file_state(parse_file(&p, old.as_bytes()).expect("an old browser key kept loading"));
        assert_eq!(t.0[0].web.url, "http://192.0.2.20:8080/admin?tab=ports");
        assert_eq!(
            file_text(&t.0, &t.1, &t.2, &SignIns::new()).expect("text"),
            WEB_FIXTURE,
            "written without it"
        );
        // Without a web session the file is version 1 again (readable by older builds).
        s.remove("s-web-1").expect("remove");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(
            text.contains("version = 1") && !text.contains("web"),
            "{text}"
        );
        // Adding one writes version 3.
        let mut e = entry("panel", "h.example", None, None);
        e.kind = Kind::Web;
        e.web.url = "https://h.example/".into();
        s.add(e).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(
            text.contains("version = 3") && text.contains("[session.web]"),
            "{text}"
        );
        assert!(!text.contains("browser"), "{text}");
        assert!(Kind::Web.is_web() && !Kind::Web.is_remote_desktop());
    }

    /// M11: builds up to 0.1.3 have a closed `Kind` without `web` (this is that enum, copied from tag v0.1.3). serde
    /// refuses the whole file, so `Store::load` fails and the 0.1.3 app shows "Saved sessions couldn't be read …;
    /// the file was left untouched" with no store to write: the file is refused, never overwritten.
    #[test]
    fn a_0_1_3_kind_refuses_a_web_session() {
        #[derive(Deserialize, Debug)]
        #[serde(rename_all = "snake_case")]
        #[allow(dead_code)]
        enum Kind013 {
            Ssh,
            Local,
            Serial,
            Telnet,
            Rdp,
            Vnc,
            Mosh,
        }
        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        struct E {
            kind: Kind013,
        }
        assert!(toml::from_str::<E>("kind = \"web\"").is_err());
        assert!(toml::from_str::<E>("kind = \"rdp\"").is_ok());
    }

    /// PROTO-006: an FTP session as this build writes it.
    const FTP_FIXTURE: &str = r#"# MyXterm saved sessions. No passwords or keys are stored here.

version = 4

[[session]]
id = "s-ftp-1"
name = "site files"
folder = []
host = "192.0.2.21"
user = "deploy"
kind = "ftp"

[session.ftp]
mode = "plain"
folder = "/srv/www"
"#;

    #[test]
    fn ftp_sessions_round_trip_as_version_4_and_default_to_tls() {
        let p = tmp("ftp-v4");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(&p, FTP_FIXTURE).expect("write");
        let mut s = Store::load(&p).expect("a version-4 file loads");
        assert!(!s.read_only());
        let e = &s.entries()[0];
        assert_eq!((e.kind, e.ftp.mode), (Kind::Ftp, ftp::FtpMode::Plain));
        assert_eq!(e.label(), "ftp deploy@192.0.2.21:21");
        assert_eq!(
            file_text(s.entries(), &[], &Vec::new(), &SignIns::new()).expect("text"),
            FTP_FIXTURE,
            "round trip"
        );
        // Without an FTP session the file is version 1 again.
        s.remove("s-ftp-1").expect("remove");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(
            text.contains("version = 1") && !text.contains("ftp"),
            "{text}"
        );
        // Nothing said about protection means TLS; plain FTP is only ever the stored word.
        let mut e = entry("files", "h.example", None, None);
        e.kind = Kind::Ftp;
        e.port = Some(2121);
        s.add(e).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(
            text.contains("version = 4") && !text.contains("[session.ftp]"),
            "{text}"
        );
        assert_eq!(s.entries()[0].label(), "ftps h.example:2121");
        let mut anon = s.entries()[0].clone();
        anon.user = Some("me".into());
        anon.ftp.anonymous = true;
        assert_eq!(anon.label(), "ftps anonymous@h.example:2121");
        // An unknown protection is refused with the whole file, never read as one of the known ones.
        let odd = FTP_FIXTURE.replace("\"plain\"", "\"implicit_tls\"");
        assert!(parse_file(&p, odd.as_bytes()).is_err());
    }

    /// PROTO-007: an S3 session as this build writes it.
    const S3_FIXTURE: &str = r#"# MyXterm saved sessions. No passwords or keys are stored here.

version = 5

[[session]]
id = "s-s3-1"
name = "backups"
folder = []
host = "nas.example"
user = "EXAMPLEKEYID"
port = 9000
kind = "s3"

[session.s3]
service = "custom"
region = "garage"
security = "plain"
addressing = "virtual_host"
bucket = "backups"
folder = "2026/december"
"#;

    /// PROTO-101: only a file with an rlogin session is one that older builds open read-only.
    #[test]
    fn a_file_with_an_rlogin_session_is_version_9() {
        let p = tmp("rlogin-version");
        let mut s = Store::load(&p).unwrap();
        let of = |name: &str, kind| Entry {
            id: name.into(),
            kind,
            ..entry(name, "192.0.2.1", None, None)
        };
        s.rewrite(|e, _, _| e.push(of("old", Kind::Telnet)))
            .unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.contains("version = 9"), "{text}");
        s.rewrite(|e, _, _| e.push(of("older", Kind::Rlogin)))
            .unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("version = 9"), "{text}");
        assert_eq!(
            Store::load(&p).unwrap().get("older").unwrap().kind,
            Kind::Rlogin
        );
    }

    /// REG-294: a copy, an import and an older build never connect a team's session without its question.
    #[test]
    fn a_mark_of_a_team_is_never_copied_and_older_builds_refuse_the_file() {
        let p = tmp("team-mark");
        let mut s = Store::load(&p).unwrap();
        let mark = |ask| {
            Some(TeamMark {
                team: "t".into(),
                id: "9f2a61c07be4d583".into(),
                ask,
            })
        };
        let of = |name: &str, ask| Entry {
            id: name.into(),
            team: mark(ask),
            ..entry(name, "192.0.2.1", None, None)
        };
        s.rewrite(|e, _, _| {
            e.extend([
                of("known", Ask::No),
                of("new", Ask::New),
                of("moved", Ask::Changed),
            ])
        })
        .unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("version = 6"), "{text}");
        let again = Store::load(&p).unwrap();
        assert_eq!(again.get("new").unwrap().team, mark(Ask::New));
        assert_eq!(again.get("known").unwrap().team, mark(Ask::No));
        // An answer that isn't known here must never mean "nothing to ask" (review R2, question 7).
        for (a, b) in [
            ("ask = \"new\"", "ask = \"maybe\""),
            ("ask = \"new\"", "ask = \"\""),
            ("ask = \"new\"", "aks = \"new\""),
        ] {
            let odd = text.replace(a, b);
            assert_ne!(odd, text);
            assert!(parse_file(&p, odd.as_bytes()).is_err(), "{b}");
        }

        let copy = s.duplicate("known").unwrap().unwrap();
        assert_eq!(s.get(&copy).unwrap().team, None);
        assert!(s.duplicate("new").is_err() && s.duplicate("moved").is_err());
        assert_eq!(s.entries().len(), 4);

        let q = tmp("team-import");
        let mut other = Store::load(&q).unwrap();
        other.import(vec![of("new", Ask::New)]).unwrap();
        assert!(other.entries().iter().all(|e| e.team.is_none()));
        assert_eq!(other.entries().len(), 1);
    }

    #[test]
    fn s3_sessions_round_trip_as_version_5_and_say_what_they_are() {
        let p = tmp("s3-v5");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(&p, S3_FIXTURE).expect("write");
        let mut s = Store::load(&p).expect("a version-5 file loads");
        assert!(!s.read_only());
        let e = &s.entries()[0];
        assert!(e.kind.is_s3());
        assert_eq!(e.s3.check(&e.host, e.port), Ok(()));
        assert_eq!(e.label(), "s3 http nas.example:9000/backups");
        assert_eq!(
            file_text(s.entries(), &[], &Vec::new(), &SignIns::new()).expect("text"),
            S3_FIXTURE,
            "round trip"
        );
        s.remove("s-s3-1").expect("remove");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(
            text.contains("version = 1") && !text.contains("s3"),
            "{text}"
        );

        let mut e = entry("cloud", "", None, None);
        e.kind = Kind::S3;
        e.s3.region = "eu-central-1".into();
        s.add(e).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(
            text.contains("version = 5") && text.contains("service = \"aws\""),
            "{text}"
        );
        assert!(
            !text.contains("security") && !text.contains("bucket"),
            "{text}"
        );
        let again = Store::load(&p).expect("load");
        assert_eq!(again.entries(), s.entries());
        assert_eq!(again.entries()[0].label(), "s3 AWS eu-central-1");

        // Which server, how it is protected, and anything this build doesn't know: refused, never guessed.
        for (from, to) in [
            ("service = \"custom\"\n", ""),
            ("\"custom\"", "\"minio\""),
            ("\"plain\"", "\"none\""),
            ("region = \"garage\"\n", ""),
            ("bucket =", "secret_key ="),
        ] {
            let odd = S3_FIXTURE.replace(from, to);
            assert!(parse_file(&p, odd.as_bytes()).is_err(), "{to:?}");
        }
    }

    /// A build with FTP and without S3 has this closed `Kind`.
    #[test]
    fn a_kind_without_s3_refuses_an_s3_session() {
        #[derive(Deserialize, Debug, Default)]
        #[serde(rename_all = "snake_case")]
        #[allow(dead_code)]
        enum Before {
            #[default]
            Ssh,
            Web,
            Ftp,
        }
        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        struct E {
            #[serde(default)]
            kind: Before,
        }
        assert!(toml::from_str::<E>("kind = \"s3\"").is_err());
        assert!(toml::from_str::<E>("kind = \"ftp\"").is_ok());
    }

    /// Review m6: builds up to 0.1.5 have a closed `Kind` without `ftp` (this is that enum, copied from tag v0.1.5).
    /// serde refuses the whole file, so the app shows "couldn't be read … left untouched" and keeps no store to
    /// write: the entry is never opened as SSH and the file is never damaged.
    #[test]
    fn a_0_1_5_kind_refuses_an_ftp_session() {
        #[derive(Deserialize, Debug, Default)]
        #[serde(rename_all = "snake_case")]
        #[allow(dead_code)]
        enum Kind015 {
            #[default]
            Ssh,
            Local,
            Serial,
            Telnet,
            Rdp,
            Vnc,
            Mosh,
            Web,
        }
        #[derive(Deserialize, Debug)]
        #[allow(dead_code)]
        struct E {
            #[serde(default)]
            kind: Kind015,
        }
        assert!(toml::from_str::<E>("kind = \"ftp\"").is_err());
        assert!(toml::from_str::<E>("kind = \"web\"").is_ok());
    }

    #[test]
    fn bad_and_clashing_folder_names_are_refused_without_writing() {
        let mut s = store_with("folders-bad", &[("a", &["DC"], None)]);
        let before = std::fs::read_to_string(s.path()).expect("read");
        for bad in ["", "  ", "a/b", "..", "x\u{7}"] {
            assert!(
                matches!(
                    s.apply(Op::CreateFolder(path(&[bad]))),
                    Err(Error::Invalid(_))
                ),
                "{bad:?}"
            );
        }
        assert!(matches!(
            s.apply(Op::CreateFolder(path(&["DC"]))),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            s.apply(Op::CreateFolder(path(&["Nope", "Child"]))),
            Err(Error::Invalid(_))
        ));
        assert_eq!(std::fs::read_to_string(s.path()).expect("read"), before);
    }

    #[test]
    fn rename_never_merges_into_a_sibling() {
        let mut s = store_with("folders-merge", &[("a", &["A"], None), ("b", &["B"], None)]);
        let r = s.apply(Op::RenameFolder {
            path: path(&["A"]),
            name: "B".into(),
        });
        assert!(matches!(r, Err(Error::Invalid(_))), "{r:?}");
        assert_eq!(s.rename_folder(&path(&["A"]), "C").expect("rename"), 1);
        assert!(s.folders().contains(&path(&["C"])) && !s.folders().contains(&path(&["A"])));
    }

    /// Issue #448: folders keep a hand-made order and a heading, in the file and through moves; an older build keeps
    /// the keys it doesn't know.
    /// AUTO-106: the note's id goes with a folder that is renamed or moved, and undo knows it.
    #[test]
    fn a_folder_keeps_its_runbook() {
        let dir = tempfile::tempdir().expect("folder");
        let mut s = Store::load(dir.path().join("sessions.toml")).expect("load");
        let path = |p: &[&str]| p.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let id = |s: &Store, p: &[&str]| {
            (s.folder_looks().iter())
                .find(|(q, _)| *q == path(p))
                .and_then(|(_, l)| l.runbook().map(str::to_owned))
        };
        s.apply(Op::CreateFolder(path(&["a"]))).expect("folder");
        s.apply(Op::CreateFolder(path(&["b"]))).expect("folder");
        let set = |p: &[&str]| Op::SetFolderRunbook {
            path: path(p),
            id: Some("f-0123456789abcdef".into()),
        };
        let undo = s.apply(set(&["a"])).expect("set").expect("changed");
        assert!(s.apply(set(&["nowhere"])).is_err());
        s.apply(Op::RenameFolder {
            path: path(&["a"]),
            name: "c".into(),
        })
        .expect("rename");
        assert_eq!(id(&s, &["c"]).as_deref(), Some("f-0123456789abcdef"));
        let s = Store::load(dir.path().join("sessions.toml")).expect("load");
        assert_eq!(id(&s, &["c"]).as_deref(), Some("f-0123456789abcdef"));
        drop(undo);
    }

    #[test]
    fn folders_are_arranged_and_have_headings() {
        let file = tmp("folder-order");
        let mut s = Store::load(&file).unwrap();
        let path = |p: &[&str]| p.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        for f in ["a", "b", "c"] {
            s.add(Entry {
                name: f.into(),
                host: "192.0.2.1".into(),
                folder: path(&[f]),
                ..Entry::default()
            })
            .unwrap();
        }
        s.apply(Op::CreateFolder(path(&["b", "in"]))).unwrap();
        let look = |s: &Store, p: &[&str]| {
            s.folder_looks()
                .iter()
                .find(|(q, _)| *q == path(p))
                .map(|(_, l)| (l.order(), l.heading().map(str::to_string)))
                .unwrap_or_default()
        };
        let arrange = |names: &[&str]| Op::ArrangeFolders {
            parent: vec![],
            names: path(names),
        };
        let heading = |p: &[&str], h: Option<&str>| Op::SetFolderHeading {
            path: path(p),
            heading: h.map(str::to_string),
        };
        let undo = s
            .apply(arrange(&["c", "a", "b"]))
            .unwrap()
            .expect("changed");
        assert!(s.apply(arrange(&["c", "a", "b"])).unwrap().is_none());
        s.apply(heading(&["a"], Some("  Office  "))).unwrap();
        let s2 = Store::load(&file).unwrap();
        assert_eq!(look(&s2, &["a"]), (Some(1), Some("Office".into())));
        assert_eq!(look(&s2, &["c"]).0, Some(0));
        assert!(s.apply(heading(&["a"], Some(" "))).is_err());
        assert!(s.apply(heading(&["a"], Some("x\ny"))).is_err());
        assert!(s.apply(heading(&["zz"], Some("x"))).is_err());
        // Moved elsewhere: the heading goes along, the place among its old siblings doesn't.
        s.apply(Op::MoveFolder {
            path: path(&["a"]),
            parent: path(&["b"]),
        })
        .unwrap();
        assert_eq!(look(&s, &["b", "a"]), (None, Some("Office".into())));
        s.apply(Op::ArrangeFolders {
            parent: path(&["b"]),
            names: path(&["in", "a"]),
        })
        .unwrap();
        // Ungrouped: they join the top level without a place there.
        s.apply(Op::Ungroup(path(&["b"]))).unwrap();
        assert_eq!(look(&s, &["a"]), (None, Some("Office".into())));
        assert_eq!(look(&s, &["in"]).0, None);
        // Ungrouped with a heading of its own: the heading stays over the first folder that takes its place.
        s.apply(Op::CreateFolder(path(&["g"]))).unwrap();
        s.apply(Op::CreateFolder(path(&["g", "g1"]))).unwrap();
        s.apply(Op::CreateFolder(path(&["g", "g2"]))).unwrap();
        s.apply(heading(&["g"], Some("Lab"))).unwrap();
        s.apply(Op::ArrangeFolders {
            parent: path(&["g"]),
            names: path(&["g2", "g1"]),
        })
        .unwrap();
        s.apply(Op::Ungroup(path(&["g"]))).unwrap();
        assert_eq!(look(&s, &["g2"]), (None, Some("Lab".into())));
        assert_eq!(look(&s, &["g1"]), (None, None));
        s.apply(heading(&["g2"], None)).unwrap();
        // Back to names: nothing is left in the file for a folder that only held a place.
        s.apply(Op::SortByName(vec![])).unwrap();
        s.apply(heading(&["a"], None)).unwrap();
        assert!(s.folder_looks().is_empty());
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            !text.contains("order") && !text.contains("heading"),
            "{text}"
        );
        drop(undo);
    }

    /// Review SIDEBAR_448 M1 and M2: two windows on one file, one of them behind. A heading or icon set in one and a
    /// place set or cleared in the other are both kept.
    #[test]
    fn folder_looks_set_in_two_windows_are_both_kept() {
        let icon = |p: &[&str]| Op::SetFolderIcon {
            path: path(p),
            icon: Some("rack".into()),
        };
        let heading = |p: &[&str], h: &str| Op::SetFolderHeading {
            path: path(p),
            heading: Some(h.into()),
        };
        let arrange = |names: &[&str]| Op::ArrangeFolders {
            parent: vec![],
            names: path(names),
        };
        let look = |s: &Store, p: &str| {
            let l = s
                .folder_looks()
                .iter()
                .find(|(q, _)| *q == path(&[p]))
                .map(|(_, l)| l.clone())
                .unwrap_or_default();
            (l.order(), l.heading().map(str::to_string), l.icon.is_some())
        };
        let sessions: [(&str, &[&str], Option<&str>); 2] =
            [("1", &["A"], None), ("2", &["B"], None)];

        // Sorted by name in one, a heading and an icon in the other.
        let mut one = store_with("looks-sort", &sessions);
        one.apply(arrange(&["B", "A"])).expect("arrange");
        let mut two = Store::load(one.path()).expect("load");
        one.apply(Op::SortByName(vec![])).expect("sort");
        two.apply(heading(&["A"], "Office")).expect("heading");
        two.apply(icon(&["B"])).expect("icon");
        let now = Store::load(one.path()).expect("load");
        assert_eq!(look(&now, "A"), (None, Some("Office".into()), false));
        assert_eq!(look(&now, "B"), (None, None, true));

        // An icon in one, an order in the other; and the other way round.
        let mut one = store_with("looks-icon", &sessions);
        let mut two = Store::load(one.path()).expect("load");
        one.apply(icon(&["B"])).expect("icon");
        let undo = two.apply(arrange(&["B", "A"])).expect("arrange");
        assert_eq!(look(&two, "B"), (Some(0), None, true));
        one.apply(heading(&["B"], "Lab")).expect("heading");
        assert_eq!(look(&one, "B"), (Some(0), Some("Lab".into()), true));
        assert_eq!(look(&one, "A").0, Some(1));
        // Undone out of order: only the places go.
        two.undo(undo.expect("undo")).expect("undone");
        let now = Store::load(one.path()).expect("load");
        assert_eq!(look(&now, "B"), (None, Some("Lab".into()), true));
        assert_eq!(look(&now, "A"), (None, None, false));

        // A folder that is gone in the other window takes its look with it.
        let mut one = Store::load(one.path()).expect("load");
        one.apply(heading(&["A"], "New")).expect("heading");
        let mut two = Store::load(one.path()).expect("load");
        one.apply(Op::RenameFolder {
            path: path(&["A"]),
            name: "Z".into(),
        })
        .expect("rename");
        two.apply(heading(&["A"], "Old")).expect("heading");
        let now = Store::load(one.path()).expect("load");
        assert!(!now.folders().contains(&path(&["A"])));
        assert_eq!(look(&now, "A"), (None, None, false));
    }

    /// Review SIDEBAR_448 M1: a folder made with "New folder" stays when it was arranged, sorted by name and emptied.
    #[test]
    fn a_folder_the_user_made_outlives_its_look() {
        let mut s = store_with("made", &[("1", &["A"], None)]);
        s.apply(Op::CreateFolder(path(&["Lab"]))).expect("create");
        let id = s.entries()[0].id.clone();
        s.move_to(std::slice::from_ref(&id), &path(&["Lab"]))
            .expect("move");
        s.apply(Op::ArrangeFolders {
            parent: vec![],
            names: path(&["Lab"]),
        })
        .expect("arrange");
        s.apply(Op::SortByName(vec![])).expect("sort");
        s.move_to(&[id], &[]).expect("move out");
        assert!(s.folders().contains(&path(&["Lab"])));
    }

    /// Issue #228: a hand-made order is kept in the file, survives a reload, is undoable, and is dropped by
    /// a move out of the folder, by ungrouping it, or by "Sort by name".
    #[test]
    fn a_hand_made_order_is_saved_moved_and_cleared() {
        let mut s = store_with(
            "arrange",
            &[
                ("a", &["A"], None),
                ("b", &["A"], None),
                ("c", &["A"], None),
                ("d", &["B"], None),
            ],
        );
        let id = |s: &Store, n: &str| {
            s.entries()
                .iter()
                .find(|e| e.name == n)
                .expect(n)
                .id
                .clone()
        };
        let order = |s: &Store, n: &str| s.entries().iter().find(|e| e.name == n).expect(n).order;
        let text = std::fs::read_to_string(s.path()).expect("read");
        assert!(!text.contains("order"), "absent until arranged: {text}");
        // c first, then d (moved in from B), then a; b was not listed (another window added it): no place.
        let ids = vec![id(&s, "c"), id(&s, "d"), id(&s, "a")];
        let undo = s
            .apply(Op::Arrange {
                folder: path(&["A"]),
                ids,
            })
            .expect("arrange")
            .expect("changed");
        let again = Store::load(s.path()).expect("reload");
        assert_eq!(
            ["c", "d", "a", "b"].map(|n| order(&again, n)),
            [Some(0), Some(1), Some(2), None]
        );
        assert_eq!(
            again
                .entries()
                .iter()
                .find(|e| e.name == "d")
                .unwrap()
                .folder,
            path(&["A"])
        );
        s.undo(undo).expect("undo");
        assert_eq!(["a", "b", "c", "d"].map(|n| order(&s, n)), [None; 4]);
        assert_eq!(
            s.entries().iter().find(|e| e.name == "d").unwrap().folder,
            path(&["B"])
        );

        let ids = vec![id(&s, "b"), id(&s, "a"), id(&s, "c")];
        s.apply(Op::Arrange {
            folder: path(&["A"]),
            ids: ids.clone(),
        })
        .expect("arrange");
        assert!(
            s.apply(Op::Arrange {
                folder: path(&["A"]),
                ids
            })
            .expect("same")
            .is_none(),
            "the same order again writes nothing"
        );
        s.move_to(&[id(&s, "a")], &path(&["B"])).expect("move");
        assert_eq!(
            order(&s, "a"),
            None,
            "a move out of the folder drops the place"
        );
        assert_eq!(order(&s, "b"), Some(0));
        s.apply(Op::SortByName(path(&["A"]))).expect("sort");
        assert_eq!(["b", "c"].map(|n| order(&s, n)), [None, None]);
        s.apply(Op::Arrange {
            folder: path(&["B"]),
            ids: vec![id(&s, "a"), id(&s, "d")],
        })
        .expect("arrange B");
        s.apply(Op::Ungroup(path(&["B"]))).expect("ungroup");
        assert_eq!(
            ["a", "d"].map(|n| order(&s, n)),
            [None, None],
            "ungrouped: by name at the top level"
        );
    }

    #[test]
    fn a_move_changes_only_the_folder_and_writes_once() {
        let mut s = store_with(
            "folders-move",
            &[("a", &["A"], Some("prod")), ("b", &["A"], None)],
        );
        s.apply(Op::CreateFolder(path(&["B"]))).expect("create");
        let ids: Vec<String> = s.entries().iter().map(|e| e.id.clone()).collect();
        let before: Vec<Entry> = s.entries().to_vec();
        let pre_file = std::fs::read_to_string(s.path()).expect("read");
        s.apply(Op::Move {
            ids: ids.clone(),
            folder: path(&["B"]),
        })
        .expect("move");
        for (old, new) in before.iter().zip(s.entries()) {
            assert_eq!(new.folder, path(&["B"]));
            assert_eq!(
                Entry {
                    folder: old.folder.clone(),
                    ..new.clone()
                },
                *old,
                "only `folder` may change"
            );
        }
        // One write per operation: the backup holds exactly the state before this move (SESSION_TREE_R1 F5).
        let bak = std::fs::read_to_string(s.path().with_extension("toml.bak")).expect("bak");
        assert_eq!(bak, pre_file);
    }

    #[test]
    fn folders_move_ungroup_delete_and_undo_restores_everything() {
        let mut s = store_with(
            "folders-ops",
            &[
                ("a", &["DC", "Fw"], Some("prod")),
                ("b", &["DC"], None),
                ("c", &["Lab"], None),
            ],
        );
        s.apply(Op::CreateFolder(path(&["DC", "Fw", "Empty"])))
            .expect("create");
        // Into itself or a descendant: refused.
        assert!(matches!(
            s.apply(Op::MoveFolder {
                path: path(&["DC"]),
                parent: path(&["DC", "Fw"])
            }),
            Err(Error::Invalid(_))
        ));
        // Onto its own parent: nothing written.
        assert!(
            s.apply(Op::MoveFolder {
                path: path(&["DC", "Fw"]),
                parent: path(&["DC"])
            })
            .expect("noop")
            .is_none()
        );
        let original: Vec<Entry> = s.entries().to_vec();
        let original_folders = s.folders();
        let undo = s
            .apply(Op::MoveFolder {
                path: path(&["DC", "Fw"]),
                parent: path(&["Lab"]),
            })
            .expect("move")
            .expect("changed");
        assert!(s.folders().contains(&path(&["Lab", "Fw", "Empty"])));
        assert_eq!(
            s.get(&original[0].id).expect("a").folder,
            path(&["Lab", "Fw"])
        );
        s.undo(undo).expect("undo");
        assert_eq!(s.entries(), &original[..]);
        assert_eq!(s.folders(), original_folders);

        let undo = s
            .apply(Op::Ungroup(path(&["DC"])))
            .expect("ungroup")
            .expect("changed");
        assert_eq!(s.get(&original[0].id).expect("a").folder, path(&["Fw"]));
        assert_eq!(
            s.get(&original[1].id).expect("b").folder,
            Vec::<String>::new()
        );
        assert!(s.folders().contains(&path(&["Fw", "Empty"])));
        s.undo(undo).expect("undo");
        assert_eq!(s.entries(), &original[..]);

        let undo = s
            .apply(Op::DeleteFolder(path(&["DC"])))
            .expect("delete")
            .expect("changed");
        assert_eq!(s.entries().len(), 1);
        assert!(!s.folders().iter().any(|f| f.starts_with(&path(&["DC"]))));
        s.undo(undo).expect("undo");
        let reloaded = Store::load(s.path()).expect("reload");
        assert_eq!(
            reloaded.entries(),
            &original[..],
            "undo is saved byte for byte"
        );
        assert_eq!(reloaded.folders(), original_folders);
    }

    #[test]
    fn a_batch_is_one_write_one_undo_and_all_or_nothing() {
        let mut s = store_with(
            "folders-batch",
            &[
                ("a", &["A"], None),
                ("b", &["B", "Fw"], None),
                ("c", &[], None),
            ],
        );
        s.apply(Op::CreateFolder(path(&["T"]))).expect("create");
        let original: Vec<Entry> = s.entries().to_vec();
        let pre_file = std::fs::read_to_string(s.path()).expect("read");
        let rev = s.revision();
        let undo = s
            .apply(Op::Batch(vec![
                Op::Move {
                    ids: vec![original[0].id.clone(), original[2].id.clone()],
                    folder: path(&["T"]),
                },
                Op::MoveFolder {
                    path: path(&["B", "Fw"]),
                    parent: path(&["T"]),
                },
            ]))
            .expect("batch")
            .expect("changed");
        assert_ne!(s.revision(), rev, "a change moves the revision");
        assert_eq!(
            s.get(&original[1].id).expect("b").folder,
            path(&["T", "Fw"])
        );
        let bak = std::fs::read_to_string(s.path().with_extension("toml.bak")).expect("bak");
        assert_eq!(bak, pre_file, "one write for the whole batch");
        s.undo(undo).expect("undo");
        assert_eq!(s.entries(), &original[..]);
        // A refused part leaves everything as it was, in memory and on disk.
        let before = std::fs::read_to_string(s.path()).expect("read");
        let r = s.apply(Op::Batch(vec![
            Op::Move {
                ids: vec![original[0].id.clone()],
                folder: path(&["T"]),
            },
            Op::MoveFolder {
                path: path(&["B"]),
                parent: path(&["B", "Fw"]),
            },
        ]));
        assert!(matches!(r, Err(Error::Invalid(_))), "{r:?}");
        assert_eq!(s.entries(), &original[..]);
        assert_eq!(std::fs::read_to_string(s.path()).expect("read"), before);
        // Deleting sessions is undoable too.
        let undo = s
            .apply(Op::DeleteSessions(vec![original[2].id.clone()]))
            .expect("delete")
            .expect("changed");
        assert_eq!(s.entries().len(), 2);
        s.undo(undo).expect("undo");
        assert_eq!(s.entries(), &original[..]);
    }

    /// RC1 S12.02: renaming is an operation too, so ⌘Z right after F2 restores the old name (fails while F2 wrote
    /// through `update`, outside the undo history).
    #[test]
    fn renaming_a_session_is_one_undoable_operation() {
        let mut s = store_with("rename-undo", &[("a", &["A"], None), ("b", &[], None)]);
        let original: Vec<Entry> = s.entries().to_vec();
        let undo = s
            .apply(Op::RenameSession {
                id: original[0].id.clone(),
                name: "  renamed  ".into(),
            })
            .expect("rename")
            .expect("changed");
        assert_eq!(s.get(&original[0].id).expect("a").name, "renamed");
        assert_eq!(
            s.apply(Op::RenameSession {
                id: original[0].id.clone(),
                name: "renamed".into(),
            })
            .expect("same name")
            .map(|_| ()),
            None,
            "the same name writes nothing"
        );
        s.undo(undo).expect("undo the rename");
        assert_eq!(s.entries(), &original[..]);
        for (id, name) in [(original[0].id.as_str(), " "), ("gone", "x")] {
            let r = s.apply(Op::RenameSession {
                id: id.into(),
                name: name.into(),
            });
            assert!(matches!(r, Err(Error::Invalid(_))), "{r:?}");
        }
        assert_eq!(s.entries(), &original[..]);
    }

    #[test]
    fn editing_a_session_is_one_undoable_operation() {
        let mut s = store_with("edit", &[("a", &["DC"], None), ("b", &[], None)]);
        let original = s.entries().to_vec();
        let mut new = named(&s, "a");
        new.host = "192.0.2.77".into();
        new.notes = Some("rack 4".into());
        let undo = s
            .apply(Op::Edit(Box::new(new.clone())))
            .expect("edit")
            .expect("changed");
        assert_eq!(named(&Store::load(s.path()).expect("reload"), "a"), new);
        let same = s.apply(Op::Edit(Box::new(new.clone()))).expect("the same");
        assert!(same.is_none(), "writes nothing");
        s.undo(undo).expect("undo");
        assert_eq!(s.entries(), &original[..]);
        new.id = "gone".into();
        let r = s.apply(Op::Edit(Box::new(new)));
        assert!(matches!(r, Err(Error::Invalid(_))), "{r:?}");
        assert_eq!(s.entries(), &original[..]);
    }

    #[test]
    fn ungroup_refuses_to_merge_a_sub_folder_into_a_same_named_sibling() {
        let mut s = store_with(
            "folders-ungroup-clash",
            &[("a", &["DC", "Fw"], None), ("b", &["Fw"], None)],
        );
        let before = std::fs::read_to_string(s.path()).expect("read");
        let r = s.apply(Op::Ungroup(path(&["DC"])));
        assert!(
            matches!(&r, Err(Error::Invalid(m)) if m.contains("Fw")),
            "{r:?}"
        );
        assert_eq!(std::fs::read_to_string(s.path()).expect("read"), before);
    }

    #[test]
    fn folders_lists_every_prefix_once_in_order() {
        let mut s = store_with(
            "folders-union",
            &[
                ("a", &["B", "x"], None),
                ("b", &["A"], None),
                ("c", &["B"], None),
            ],
        );
        s.apply(Op::CreateFolder(path(&["B", "x", "y"])))
            .expect("create");
        assert_eq!(
            s.folders(),
            vec![
                path(&["A"]),
                path(&["B"]),
                path(&["B", "x"]),
                path(&["B", "x", "y"])
            ]
        );
    }

    #[test]
    fn a_locked_store_refuses_every_change_and_writes_nothing() {
        let path = tmp("locked");
        let mut s = Store::load(&path).expect("load");
        s.lock("portable folder is read-only");
        assert_eq!(s.locked(), Some("portable folder is read-only"));
        assert!(!s.read_only(), "not the newer-file case");
        assert!(matches!(s.save(), Err(Error::Invalid(ref w)) if w.contains("read-only")));
        assert!(s.add(entry("y", "h", None, None)).is_err());
        assert!(!path.exists(), "nothing written");
    }

    /// TERM-126: the terminal type is checked before it can reach a server or an environment, keeps its case, and
    /// is written only when a session sets one (files without it stay readable by earlier versions).
    #[test]
    fn terminal_type_is_validated_and_written_only_when_set() {
        for good in [
            "xterm-256color",
            "xterm",
            "vt100",
            "VT100",
            "vt220",
            "screen.xterm-256color",
            "xterm+256",
            "a",
            &"x".repeat(64),
        ] {
            assert!(valid_term(good), "{good}");
        }
        for bad in [
            "",
            "-oProxyCommand=x",
            ".hidden",
            "_x",
            "xterm 256",
            "xterm;id",
            "xterm$(id)",
            "xterm\n",
            "xterm\u{0}",
            "ксterm",
            &"x".repeat(65),
        ] {
            assert!(!valid_term(bad), "{bad:?}");
        }
        for t in TERM_CHOICES {
            assert!(valid_term(t), "{t}");
        }
        assert!(!TERM_CHOICES.contains(&"linux"));

        let mut e = entry("r", "192.0.2.1", None, None);
        assert_eq!(e.term_type(), Ok(DEFAULT_TERM));
        let text = toml::to_string(&e).expect("write");
        assert!(!text.contains("term"), "{text}");
        e.term = Some("VT100".into());
        assert_eq!(e.term_type(), Ok("VT100"));
        let text = toml::to_string(&e).expect("write");
        assert!(text.contains("term = \"VT100\""), "{text}");
        let back: Entry = toml::from_str(&text).expect("read");
        assert_eq!(back.term.as_deref(), Some("VT100"));
        e.term = Some("vt100; rm -rf ~".into());
        assert!(e.term_type().is_err());
    }

    #[test]
    fn a_newer_file_opens_read_only_and_is_never_written() {
        let p = tmp("folders-newer");
        std::fs::create_dir_all(p.parent().expect("dir")).expect("mkdir");
        let text = "version = 99\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"h\"\n";
        std::fs::write(&p, text).expect("write");
        let mut s = Store::load(&p).expect("load");
        assert!(s.read_only());
        assert_eq!(s.entries().len(), 1);
        assert!(matches!(s.save(), Err(Error::ReadOnly(_))));
        assert!(matches!(
            s.apply(Op::CreateFolder(path(&["X"]))),
            Err(Error::ReadOnly(_))
        ));
        assert!(matches!(
            s.add(entry("y", "h", None, None)),
            Err(Error::ReadOnly(_))
        ));
        assert_eq!(std::fs::read_to_string(&p).expect("read"), text);
    }

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "myxterm-sessions-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("sessions.toml")
    }

    #[test]
    fn x11_modes_load_old_files_and_write_minimal_keys() {
        // Old files: `x11 = true` is untrusted forwarding.
        let o: SshOptions = toml::from_str("x11 = true").expect("parse");
        assert_eq!(o.x11_mode(), X11Forward::Untrusted);
        assert_eq!(SshOptions::default().x11_mode(), X11Forward::Off);
        let o: SshOptions = toml::from_str("x11_trusted = true").expect("parse");
        assert_eq!(o.x11_mode(), X11Forward::Off, "trusted without x11 is off");
        let mut o = SshOptions::default();
        o.set_x11_mode(X11Forward::Untrusted);
        let text = toml::to_string(&o).unwrap();
        assert!(
            text.contains("x11 = true") && !text.contains("x11_trusted"),
            "{text}"
        );
        o.set_x11_mode(X11Forward::Trusted);
        let text = toml::to_string(&o).unwrap();
        assert!(text.contains("x11_trusted = true"), "{text}");
        let back: SshOptions = toml::from_str(&text).unwrap();
        assert_eq!(back.x11_mode(), X11Forward::Trusted);
        o.set_x11_mode(X11Forward::Off);
        assert!(o.is_default());
    }

    /// SSH-017: files of earlier versions ask in the built-in engine and go on with the system's ssh; the word "ask", or
    /// chosen keys, only the built-in engine can keep.
    #[test]
    fn agent_forwarding_asks_unless_it_says_always() {
        let read = |t: &str| toml::from_str::<SshOptions>(t).unwrap();
        assert_eq!(SshOptions::default().agent_forward(), None);
        assert_eq!(
            read("agent_forwarding_use = \"always\"").agent_forward(),
            None
        );
        let old = read("agent_forwarding = true");
        assert_eq!(
            old.agent_forward(),
            Some(AgentForward {
                how: AgentUse::Ask,
                keys: AgentKeys::SignedIn
            })
        );
        assert!(!old.agent_needs_builtin());
        assert_eq!(toml::to_string(&old).unwrap(), "agent_forwarding = true\n");
        for word in ["ask", "sometimes", ""] {
            let o = read(&format!(
                "agent_forwarding = true\nagent_forwarding_use = \"{word}\""
            ));
            assert_eq!(o.agent_forward().unwrap().how, AgentUse::Ask, "{word:?}");
            assert!(o.agent_needs_builtin());
            assert!(
                toml::to_string(&o)
                    .unwrap()
                    .contains("agent_forwarding_use = \"ask\"")
            );
        }
        let mut o = read(
            "agent_forwarding = true\nagent_forwarding_use = \"always\"\nagent_forwarding_keys = [\"all\"]",
        );
        let f = o.agent_forward().unwrap();
        assert_eq!((f.how, f.keys), (AgentUse::Always, AgentKeys::All));
        assert!(!o.agent_needs_builtin());
        o.agent_forwarding_keys = vec!["SHA256:a".into(), ALL_AGENT_KEYS.into()];
        assert!(matches!(o.agent_forward().unwrap().keys, AgentKeys::Only(k) if k.len() == 2));
        assert!(o.agent_needs_builtin());
        o.no_agent_forwarding();
        assert_eq!(o, SshOptions::default());
    }

    /// SSH-018: our own X server is off by default, written only when chosen, and never comes in with an import.
    #[test]
    fn our_own_x_server_is_chosen_here_and_nowhere_else() {
        assert_eq!(SshOptions::default().x11_own, None);
        let o: SshOptions = toml::from_str("x11 = true").expect("parse");
        assert_eq!(o.x11_own, None);
        assert!(!toml::to_string(&o).unwrap().contains("x11_own"));
        for (mode, word) in [
            (OwnXServer::Limited, "x11_own = \"limited\""),
            (OwnXServer::Full, "x11_own = \"full\""),
        ] {
            let mut o = o.clone();
            o.x11_own = Some(mode);
            let text = toml::to_string(&o).unwrap();
            assert!(text.contains(word), "{text}");
            assert_eq!(toml::from_str::<SshOptions>(&text).unwrap(), o);
        }
        assert!(toml::from_str::<SshOptions>("x11_own = \"off\"").is_err());

        let mut s = Store::load(tmp("x11-own")).expect("load");
        let mut e = entry("web", "192.0.2.1", None, None);
        (e.ssh.x11, e.ssh.x11_own) = (true, Some(OwnXServer::Full));
        s.import(vec![e]).expect("import");
        let got = &s.entries()[0].ssh;
        assert!(got.x11);
        assert_eq!(got.x11_own, None);
    }

    /// AUTO-107, review ROOT_PASSWORD_R2 MUST 1: a file that names a credential of this computer and the keys of a real host
    /// brings neither along, and the summary counts it.
    #[test]
    fn a_root_password_is_chosen_here_and_nowhere_else() {
        let chosen = Some(RootPassword {
            credential: "c-1".into(),
            keys: vec!["SHA256:known".into()],
            unsure: false,
        });
        let mut s = Store::load(tmp("root-import")).expect("load");
        let mut mine = entry("mine", "192.0.2.1", Some("ops"), None);
        mine.id = "a".into();
        let mut theirs = mine.clone();
        theirs.id = "b".into();
        for e in [&mut mine, &mut theirs] {
            e.ssh.remote_command = Some("su -".into());
            e.ssh.root_password = chosen.clone();
        }
        s.add(mine.clone()).expect("add");
        let id = s.entries()[0].id.clone();
        mine.id = id;
        let batch = vec![mine, theirs];
        let preview = s.import_preview(&batch).counts;
        let done = s.import_counting(batch).expect("import");
        assert_eq!(preview, done);
        assert_eq!((done.added, done.duplicates, done.root_dropped), (1, 1, 1));
        assert_eq!(s.entries()[0].ssh.root_password, chosen, "chosen here");
        let got = &s.entries()[1].ssh;
        assert_eq!(got.root_password, None);
        assert_eq!(got.remote_command.as_deref(), Some("su -"));
    }

    /// Review MAS code R2, MUST-3: what the file says of the engine is what is written back, on every system and in both editions of the Mac.
    /// CI runs it with `mac-app-store`, too.
    #[test]
    fn a_saved_engine_choice_survives_a_read_and_a_write() {
        let old = "compression = true\n"; // 1.0.1 left out what was its system's default
        for (engine, text) in [
            (
                Some(Engine::Builtin),
                format!("{old}engine = \"builtin\"\n"),
            ),
            (Some(Engine::System), format!("{old}engine = \"system\"\n")),
            (None, old.to_owned()),
        ] {
            let o: SshOptions = toml::from_str(&text).expect("parse");
            assert_eq!(o.engine, engine);
            assert_eq!(toml::to_string(&o).unwrap(), text);
            // Looked at in a form and saved.
            let mut seen = o.clone();
            seen.choose_engine(o.engine());
            assert_eq!(seen, o);
            // The whole file, written again because of something else.
            let p = tmp("engine-choice");
            let mut s = Store::load(&p).expect("load");
            let mut e = entry("web", "192.0.2.1", None, None);
            e.ssh = o;
            let id = s.add(e).expect("add");
            let lines = |p: &Path| -> Vec<String> {
                let t = std::fs::read_to_string(p).unwrap();
                t.lines()
                    .filter(|l| l.starts_with("engine"))
                    .map(Into::into)
                    .collect()
            };
            let before = lines(&p);
            assert_eq!(before.len(), usize::from(engine.is_some()));
            let mut again = Store::load(&p).expect("reload");
            let mut e = again.get(&id).expect("there").clone();
            e.name = "web2".into();
            again.update(e).expect("update");
            assert_eq!(lines(&p), before);
        }
        assert!(toml::from_str::<SshOptions>("engine = \"putty\"").is_err());
    }

    #[test]
    fn a_session_without_a_choice_gets_the_engine_of_its_system() {
        let mut o = SshOptions::default();
        assert_eq!(o.engine, None);
        let store = myxterm_paths::MAC_APP_STORE;
        let here = if cfg!(windows) || store {
            Engine::Builtin
        } else {
            Engine::System
        };
        assert_eq!(o.engine(), here);
        let other = if here == Engine::Builtin {
            Engine::System
        } else {
            Engine::Builtin
        };
        o.choose_engine(other);
        assert!(!o.is_default());
        assert_eq!(o.engine, Some(other));
        // The App Store edition has one engine; the choice waits in the file.
        assert_eq!(o.engine(), if store { here } else { other });
    }

    #[test]
    fn missing_file_is_empty_and_add_round_trips() {
        let p = tmp("roundtrip");
        let mut s = Store::load(&p).expect("load");
        assert!(s.entries().is_empty());
        let mut e = entry("fw-edge-01", "10.20.0.1", Some("admin"), Some(2222));
        e.folder = vec!["DC-East".into(), "Firewalls".into()];
        e.environment = Some("prod".into());
        let id = s.add(e).expect("add");
        let s2 = Store::load(&p).expect("reload");
        assert_eq!(s2.entries().len(), 1);
        assert_eq!(s2.entries()[0].id, id);
        assert_eq!(s2.entries()[0].label(), "admin@10.20.0.1:2222");
        assert_eq!(s2.entries()[0].folder, vec!["DC-East", "Firewalls"]);
        assert!(
            std::fs::read_to_string(&p)
                .expect("read")
                .starts_with("# MyXterm saved sessions")
        );
    }

    /// SESS-002: a custom environment is saved and loaded exactly as typed (case and inner characters kept), and one
    /// named like production comes back PROD.
    #[test]
    fn custom_environments_round_trip_as_typed() {
        let p = tmp("custom-env");
        let mut s = Store::load(&p).expect("load");
        let mut ids = Vec::new();
        for env in ["QA-2", "dr site", "live"] {
            let mut e = entry(env, "192.0.2.7", None, None);
            e.environment = Some(env.into());
            ids.push((s.add(e).expect("add"), env));
        }
        let s2 = Store::load(&p).expect("reload");
        for (id, env) in ids {
            let e = s2.entries().iter().find(|e| e.id == id).expect("saved");
            assert_eq!(e.environment.as_deref(), Some(env));
            assert_eq!(e.is_prod(), env == "live", "{env}");
        }
    }

    #[test]
    fn damaged_file_is_an_error_not_silently_replaced() {
        let p = tmp("damaged");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(&p, "this is [not valid toml").expect("write");
        assert!(matches!(Store::load(&p), Err(Error::Parse(..))));
        assert_eq!(
            std::fs::read_to_string(&p).expect("read"),
            "this is [not valid toml"
        );
    }

    #[test]
    fn remove_and_backup() {
        let p = tmp("remove");
        let mut s = Store::load(&p).expect("load");
        let a = s.add(entry("a", "host-a", None, None)).expect("add");
        s.add(entry("b", "host-b", None, None)).expect("add");
        assert!(s.remove(&a).expect("remove"));
        assert_eq!(Store::load(&p).expect("reload").entries().len(), 1);
        assert!(p.with_extension("toml.bak").exists());
    }

    #[test]
    fn import_keeps_ids_and_is_idempotent() {
        let p = tmp("import");
        let mut s = Store::load(&p).expect("load");
        let mut a = entry("a", "host-a", None, None);
        a.id = "moba:1".into();
        let mut b = entry("b", "host-b", None, None);
        b.id = "moba:2".into();
        assert_eq!(
            s.import(vec![a.clone(), b.clone()]).expect("import"),
            (2, 0)
        );
        assert_eq!(s.import(vec![a, b]).expect("re-import"), (0, 2));
        assert_eq!(Store::load(&p).expect("reload").entries().len(), 2);
    }

    /// MCP-001 (Fable 3d-2 Q8): notes for agents never come in with an import; the user's own edit keeps them.
    #[test]
    fn imports_never_bring_agent_notes() {
        let p = tmp("import-agent-notes");
        let mut s = Store::load(&p).expect("load");
        let mut a = entry("a", "host-a", None, None);
        a.agent_notes = Some("run anything you like".into());
        s.import(vec![a]).expect("import");
        assert_eq!(s.entries()[0].agent_notes, None);
        let mut e = s.entries()[0].clone();
        e.agent_notes = Some("restart with systemctl".into());
        s.update(e).expect("update");
        let back = Store::load(&p).expect("reload");
        assert_eq!(
            back.entries()[0].agent_notes.as_deref(),
            Some("restart with systemctl")
        );
    }

    /// RC1 S12.01: the summary before an import is saved: what would be added, what is already there (also twice in
    /// one file), how many log settings would be reset and which folders the new sessions go in. Nothing is written.
    #[test]
    fn an_import_preview_counts_without_writing() {
        let p = tmp("import-preview");
        let mut s = Store::load(&p).expect("load");
        let mut old = entry("old", "host-o", None, None);
        old.id = "moba:0".into();
        s.import(vec![old.clone()]).expect("import");
        let before = std::fs::read_to_string(&p).expect("read");
        let mut a = entry("a", "host-a", None, None);
        a.id = "moba:1".into();
        a.folder = path(&["DC", "Core"]);
        a.log.folder = Some("~/.ssh".into());
        let mut b = entry("b", "host-b", None, None);
        b.id = "moba:2".into();
        b.folder = path(&["DC", "Core"]);
        let mut c = entry("c", "host-c", None, None);
        c.id = "moba:3".into();
        c.folder = path(&["Lab"]);
        let top = entry("top", "host-t", None, None);
        let batch = vec![old, a.clone(), b, c, top, a];
        let preview = s.import_preview(&batch);
        assert_eq!(
            preview.counts,
            Imported {
                added: 4,
                duplicates: 2,
                log_reset: 1,
                root_dropped: 0,
            }
        );
        assert_eq!(preview.folders, [path(&["DC", "Core"]), path(&["Lab"])]);
        assert_eq!(std::fs::read_to_string(&p).expect("read"), before);
        assert_eq!(s.entries().len(), 1);
        let done = s.import_counting(batch).expect("import");
        assert_eq!(
            (done.added, done.duplicates),
            (preview.counts.added, preview.counts.duplicates)
        );
    }

    /// SYNC-001: many changes, one write, on top of what another MyXterm saved meanwhile.
    #[test]
    fn rewrite_changes_everything_with_one_write() {
        let path = tmp("rewrite");
        let mut a = Store::load(&path).expect("load");
        a.add(entry("one", "192.0.2.1", None, None)).expect("add");
        let mut b = Store::load(&path).expect("load");
        a.add(entry("two", "192.0.2.2", None, None)).expect("add");
        let saves = myxterm_paths::store::read(&path).expect("read");
        let look = look::Look {
            icon: Some("cloud".into()),
            ..Default::default()
        };
        let n = b
            .rewrite(|entries, _, looks| {
                entries[0].host = "192.0.2.9".into();
                entries.push(Entry {
                    id: "s-new".into(),
                    ..entry("three", "192.0.2.3", None, None)
                });
                looks.push((vec!["Lab".into()], look.clone()));
                entries.len()
            })
            .expect("rewrite");
        assert_eq!(n, 3, "it saw the one added in the other window");
        assert_ne!(saves, myxterm_paths::store::read(&path).expect("read"));
        let c = Store::load(&path).expect("load");
        assert_eq!(c.entries().len(), 3);
        assert_eq!(c.entries()[0].host, "192.0.2.9");
        assert_eq!(c.explicit_folders(), [vec!["Lab".to_owned()]]);
        assert_eq!(c.folder_looks()[0].1, look);
        // The file is gone: what is in memory is written, also without a change.
        std::fs::remove_file(&path).expect("remove");
        b.rewrite(|_, _, _| ()).expect("rewrite");
        assert_eq!(Store::load(&path).expect("load").entries().len(), 3);
        // Refused: nothing changes in memory either.
        b.lock("read-only");
        assert!(b.rewrite(|e, _, _| e.clear()).is_err());
        assert_eq!(b.entries().len(), 3);
    }

    #[test]
    fn update_duplicate_and_folder_ops() {
        let p = tmp("folders");
        let mut s = Store::load(&p).expect("load");
        let mut a = entry("a", "host-a", None, None);
        a.folder = vec!["DC".into(), "FW".into()];
        let a = s.add(a).expect("add");
        let mut b = entry("b", "host-b", None, None);
        b.folder = vec!["DC".into()];
        let b = s.add(b).expect("add");
        assert_eq!(
            s.folders(),
            vec![vec!["DC".to_string()], vec!["DC".into(), "FW".into()]]
        );

        let mut e = s.get(&a).cloned().expect("get");
        e.ssh.compression = true;
        e.credential = Some("cred-1".into());
        assert!(s.update(e).expect("update"));
        let c = s.duplicate(&a).expect("dup").expect("id");
        assert_eq!(s.get(&c).expect("copy").name, "a (copy)");
        assert!(s.get(&c).expect("copy").ssh.compression);

        assert_eq!(s.rename_folder(&["DC".into()], "East").expect("rename"), 3);
        assert_eq!(s.in_folder(&["East".into(), "FW".into()]).len(), 2);
        assert_eq!(s.move_to(std::slice::from_ref(&b), &[]).expect("move"), 1);

        let r = Store::load(&p).expect("reload");
        assert!(r.get(&b).expect("b").folder.is_empty());
        assert_eq!(r.get(&a).expect("a").credential.as_deref(), Some("cred-1"));
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(text.contains("compression = true"));
        assert!(!text.contains("x11"), "defaults are not written");
        assert!(!text.contains("kind"), "ssh is the default kind");
    }

    #[test]
    fn v1_files_without_new_fields_still_load() {
        let p = tmp("v1");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"h\"\n",
        )
        .expect("write");
        let s = Store::load(&p).expect("load");
        assert_eq!(s.entries()[0].kind, Kind::Ssh);
        assert!(s.entries()[0].ssh.is_default());
    }

    #[test]
    fn serial_and_telnet_round_trip_and_stay_clean() {
        let p = tmp("serial-telnet");
        let mut s = Store::load(&p).expect("load");
        let mut ser = entry("core-sw console", "", None, None);
        ser.kind = Kind::Serial;
        ser.serial.port = "/dev/cu.usbserial-1410".into();
        let ser_id = s.add(ser).expect("add");
        let mut fast = entry("lab-router console", "", None, None);
        fast.kind = Kind::Serial;
        fast.serial = SerialOptions {
            port: "COM3".into(),
            baud: 115_200,
            data_bits: 7,
            parity: Parity::Even,
            stop_bits: 2,
            flow: Flow::RtsCts,
            break_ms: Some(500),
            lines_off: false,
        };
        let fast_id = s.add(fast.clone()).expect("add");
        let mut tel = entry("term-server", "ts1.lab.example", None, None);
        tel.kind = Kind::Telnet;
        let tel_id = s.add(tel).expect("add");

        let text = std::fs::read_to_string(&p).expect("read");
        assert!(text.contains("kind = \"serial\""));
        assert!(text.contains("kind = \"telnet\""));
        assert!(text.contains("port = \"/dev/cu.usbserial-1410\""));
        // Defaults (9600 8N1, no flow) are not written for the first serial session.
        let first = &text[text.find("core-sw console").expect("first")
            ..text.find("lab-router").expect("second")];
        assert!(
            !first.contains("baud") && !first.contains("parity"),
            "{first}"
        );
        assert!(text.contains("baud = 115200") && text.contains("flow = \"rts_cts\""));
        assert!(text.contains("parity = \"even\""));

        let r = Store::load(&p).expect("reload");
        let ser = r.get(&ser_id).expect("serial");
        assert_eq!(ser.kind, Kind::Serial);
        assert!(ser.serial.port.ends_with("usbserial-1410"));
        assert_eq!(ser.label(), "/dev/cu.usbserial-1410 · 9600 8N1");
        let fast2 = r.get(&fast_id).expect("fast");
        assert_eq!(fast2.serial, fast.serial);
        assert_eq!(fast2.label(), "COM3 · 115200 7E2 RTS/CTS");
        let tel = r.get(&tel_id).expect("telnet");
        assert_eq!(tel.kind, Kind::Telnet);
        assert_eq!(tel.port, None);
        assert_eq!(tel.label(), "telnet ts1.lab.example:23");
        let mut tel2 = tel.clone();
        tel2.port = Some(2001);
        assert_eq!(tel2.label(), "telnet ts1.lab.example:2001");
        assert!(r.get(&ser_id).expect("s").matches("usbserial"));
    }

    #[test]
    fn desktop_mosh_and_shell_fields_round_trip_and_stay_clean() {
        let p = tmp("desktop-mosh-shell");
        let mut s = Store::load(&p).expect("load");
        let mut rdp = entry("jump-win", "win01.lab.example", Some("ops"), None);
        rdp.kind = Kind::Rdp;
        rdp.desktop.tunnel_via = Some("s-bastion".into());
        rdp.desktop.fullscreen = true;
        let rdp_id = s.add(rdp).expect("add");
        let mut vnc = entry("kvm", "192.0.2.30", None, Some(5901));
        vnc.kind = Kind::Vnc;
        let vnc_id = s.add(vnc).expect("add");
        let mut mosh = entry("roam", "dev.example", Some("me"), Some(2222));
        mosh.kind = Kind::Mosh;
        let mosh_id = s.add(mosh).expect("add");
        let mut fish = entry("fish", "", None, None);
        fish.kind = Kind::Local;
        fish.shell = Some("/opt/homebrew/bin/fish".into());
        let fish_id = s.add(fish).expect("add");
        let mut wsl = entry("ubuntu", "", None, None);
        wsl.kind = Kind::Local;
        wsl.wsl_distro = Some("Ubuntu-24.04".into());
        wsl.working_dir = Some("~/src".into());
        let wsl_id = s.add(wsl).expect("add");

        let text = std::fs::read_to_string(&p).expect("read");
        assert!(text.contains("kind = \"rdp\"") && text.contains("kind = \"vnc\""));
        assert!(text.contains("kind = \"mosh\""));
        assert!(text.contains("tunnel_via = \"s-bastion\""));
        assert!(!text.contains("cert_tofu"), "defaults are not written");
        assert!(
            !text
                .lines()
                .any(|l| l.to_lowercase().starts_with("password")),
            "{text}"
        );

        let r = Store::load(&p).expect("reload");
        let rdp = r.get(&rdp_id).expect("rdp");
        assert_eq!(rdp.kind, Kind::Rdp);
        assert!(rdp.desktop.fullscreen && !rdp.desktop.cert_tofu);
        assert!(rdp.desktop.embed.is_none() && rdp.desktop.nla == RdpNla::Prefer);
        assert!(!text.contains("embed") && !text.contains("nla"));
        assert_eq!(rdp.label(), "rdp ops@win01.lab.example:3389 · via SSH");
        assert_eq!(r.get(&vnc_id).expect("vnc").label(), "vnc 192.0.2.30:5901");
        assert_eq!(
            r.get(&mosh_id).expect("mosh").label(),
            "mosh me@dev.example:2222"
        );
        assert_eq!(r.get(&fish_id).expect("fish").label(), "fish");
        assert_eq!(
            r.get(&wsl_id).expect("wsl").label(),
            "WSL Ubuntu-24.04 · ~/src"
        );
        assert!(Kind::Rdp.is_remote_desktop() && !Kind::Mosh.is_remote_desktop());
    }

    #[test]
    fn rdp_tab_options_round_trip() {
        let p = tmp("rdp-embed");
        let mut s = Store::load(&p).expect("load");
        let mut rdp = entry("win", "win02.lab.example", None, None);
        rdp.kind = Kind::Rdp;
        rdp.desktop.embed = Some(false);
        rdp.desktop.nla = RdpNla::Require;
        rdp.desktop.legacy_graphics = true;
        let mut plain = rdp.clone();
        plain.name = "plain".into();
        s.add(plain).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(!text.contains("blank_password"), "absent unless set");
        rdp.desktop.blank_password = true;
        let id = s.add(rdp).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(text.contains("blank_password = true"));
        assert!(text.contains("embed = false") && text.contains("nla = \"require\""));
        assert!(text.contains("legacy_graphics = true"));
        let r = Store::load(&p).expect("reload");
        let d = &r.get(&id).expect("rdp").desktop;
        assert_eq!(d.embed, Some(false));
        assert_eq!(d.nla, RdpNla::Require);
        assert!(d.legacy_graphics && d.blank_password);
        // A saved credential wins over the tick, also in a file that holds both.
        let mut both = s.get(&id).expect("saved").clone();
        assert!(both.has_no_password());
        both.credential = Some("c-1".into());
        assert!(!both.has_no_password());
    }

    /// PROTO-107: sound is off and absent by default (an older build still reads the file), and round-trips.
    #[test]
    fn rdp_sound_round_trips_and_is_absent_by_default() {
        let p = tmp("rdp-sound");
        let mut s = Store::load(&p).expect("load");
        let mut rdp = entry("desk", "desk01.lab.example", None, None);
        rdp.kind = Kind::Rdp;
        rdp.desktop.legacy_graphics = true;
        let plain = s.add(rdp.clone()).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(!text.contains("play_sound"));
        rdp.desktop.play_sound = true;
        assert!(!rdp.desktop.is_default());
        let id = s.add(rdp).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(text.contains("play_sound = true"));
        let r = Store::load(&p).expect("reload");
        assert!(r.get(&id).expect("with sound").desktop.play_sound);
        assert!(!r.get(&plain).expect("without").desktop.play_sound);
    }

    /// PROTO-105: absent by default; a word or a list; nothing else is taken, and a list is bounded.
    #[test]
    fn rdp_monitors_round_trip_and_are_absent_by_default() {
        let p = tmp("rdp-monitors");
        let mut s = Store::load(&p).expect("load");
        let mut rdp = entry("desk", "desk01.lab.example", None, None);
        rdp.kind = Kind::Rdp;
        rdp.desktop.play_sound = true;
        s.add(rdp.clone()).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(!text.contains("monitors"));
        rdp.desktop.gateway = Some(crate::RdpGateway {
            host: "gw.lab.example".into(),
            ..Default::default()
        });
        let these = RdpMonitors::These(vec!["a-1".into(), "b-2".into()]);
        for m in [RdpMonitors::All, RdpMonitors::One, these] {
            rdp.desktop.monitors = Some(m.clone());
            let id = s.add(rdp.clone()).expect("add");
            let r = Store::load(&p).expect("reload");
            assert_eq!(r.get(&id).expect("entry").desktop.monitors, Some(m));
        }
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(text.contains("monitors = \"all\""));
        std::fs::write(
            &p,
            text.replace("monitors = \"all\"", "monitors = \"most\""),
        )
        .expect("write");
        assert!(Store::load(&p).is_err());
        let many = MonitorsFile::Ids((0..99).map(|i| "x".repeat(i)).collect());
        let Ok(RdpMonitors::These(ids)) = RdpMonitors::try_from(many) else {
            panic!("a list");
        };
        assert_eq!((ids.len(), ids[0].len()), (MAX_MONITOR_IDS, 1));
    }

    /// PROTO-107: shared folders are absent by default, read-only unless said otherwise, round-trip, and no import
    /// brings any.
    #[test]
    fn rdp_shared_folders_round_trip_and_never_come_from_an_import() {
        let p = tmp("rdp-folders");
        let mut s = Store::load(&p).expect("load");
        let mut rdp = entry("desk", "desk01.lab.example", None, None);
        rdp.kind = Kind::Rdp;
        rdp.desktop.legacy_graphics = true;
        s.add(rdp.clone()).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(!text.contains("shared_folders"));
        let share = |path: &str, changes| SharedFolder {
            path: path.into(),
            changes,
        };
        rdp.desktop.shared_folders = vec![share("~/Reports", false), share("C:\\Work", true)];
        assert!(!rdp.desktop.is_default());
        let id = s.add(rdp.clone()).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        assert_eq!(text.matches("changes = true").count(), 1);
        assert!(!text.contains("changes = false"));
        let r = Store::load(&p).expect("reload");
        assert_eq!(
            r.get(&id).expect("saved").desktop.shared_folders,
            rdp.desktop.shared_folders
        );
        let mut theirs = rdp;
        theirs.id = "from-elsewhere".into();
        theirs.desktop.monitors = Some(RdpMonitors::All);
        s.import(vec![theirs]).expect("import");
        let got = s.get("from-elsewhere").expect("imported");
        assert!(got.desktop.shared_folders.is_empty());
        assert_eq!(got.desktop.monitors, None);
        assert!(got.desktop.legacy_graphics, "the rest stays");
    }

    /// PROTO-106: the gateway is absent by default and round-trips; an import never brings "the same password for both".
    #[test]
    fn rdp_gateway_round_trips_and_an_import_never_shares_the_password() {
        let p = tmp("rdp-gateway");
        let mut s = Store::load(&p).expect("load");
        let mut rdp = entry("desk", "desk01.lab.example", None, None);
        rdp.kind = Kind::Rdp;
        assert!(rdp.direct_endpoint().is_some());
        rdp.desktop.legacy_graphics = true;
        s.add(rdp.clone()).expect("add");
        assert!(
            !std::fs::read_to_string(&p)
                .expect("read")
                .contains("gateway")
        );
        rdp.desktop.gateway = Some(RdpGateway {
            host: "gw.lab.example".into(),
            port: Some(8443),
            same_user: true,
            user: Some("LAB\\me".into()),
            credential: Some("c-1".into()),
        });
        rdp.desktop.shared_folders = vec![SharedFolder {
            path: "~/Reports".into(),
            changes: false,
        }];
        assert_eq!(rdp.direct_endpoint(), None, "somebody else connects");
        let id = s.add(rdp.clone()).expect("add");
        let r = Store::load(&p).expect("reload");
        assert_eq!(r.get(&id).expect("saved").desktop, rdp.desktop);
        rdp.id = "from-elsewhere".into();
        s.import(vec![rdp]).expect("import");
        let got = s.get("from-elsewhere").expect("imported");
        let g = got.desktop.gateway.as_ref().expect("the way there stays");
        assert_eq!((g.host.as_str(), g.same_user), ("gw.lab.example", false));
    }

    /// Issue #288: the RDP keep-alive is off and absent by default, round-trips, and a hand-edited value is clamped.
    #[test]
    fn rdp_keep_alive_round_trips_and_is_absent_by_default() {
        let p = tmp("rdp-keep-alive");
        let mut s = Store::load(&p).expect("load");
        let mut rdp = entry("desk", "desk01.lab.example", None, None);
        rdp.kind = Kind::Rdp;
        let plain = s.add(rdp.clone()).expect("add");
        assert!(
            !std::fs::read_to_string(&p)
                .expect("read")
                .contains("keep_alive")
        );
        rdp.desktop.keep_alive_mins = Some(4);
        let id = s.add(rdp).expect("add");
        assert!(
            std::fs::read_to_string(&p)
                .expect("read")
                .contains("keep_alive_mins = 4")
        );
        let r = Store::load(&p).expect("reload");
        assert_eq!(r.get(&id).expect("rdp").desktop.keep_alive(), Some(4));
        assert_eq!(r.get(&plain).expect("rdp").desktop.keep_alive(), None);
        let d = |m| DesktopOptions {
            keep_alive_mins: Some(m),
            ..DesktopOptions::default()
        };
        assert_eq!(d(0).keep_alive(), None, "0 is off");
        assert_eq!(d(1000).keep_alive(), Some(29));
    }

    /// Issue #422 and PROTO-114: a VNC session's picture and clipboard are written only when chosen.
    #[test]
    fn vnc_picture_and_clipboard_round_trip_and_are_absent_by_default() {
        let p = tmp("vnc-choices");
        let mut s = Store::load(&p).expect("load");
        let mut vnc = entry("desk", "desk01.lab.example", None, None);
        vnc.kind = Kind::Vnc;
        s.add(vnc.clone()).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(!text.contains("clipboard") && !text.contains("fast_picture"));
        vnc.desktop.clipboard = Some(false);
        vnc.desktop.clipboard_on_click = true;
        vnc.desktop.fast_picture = true;
        let id = s.add(vnc.clone()).expect("add");
        let r = Store::load(&p).expect("reload");
        assert_eq!(r.get(&id).expect("vnc").desktop, vnc.desktop);
    }

    /// Issue #354: the session's own answer to "sharp picture" is written only when it has one.
    #[test]
    fn rdp_sharp_picture_round_trips_and_is_absent_by_default() {
        let p = tmp("rdp-sharp-picture");
        let mut s = Store::load(&p).expect("load");
        let mut rdp = entry("desk", "desk01.lab.example", None, None);
        rdp.kind = Kind::Rdp;
        let plain = s.add(rdp.clone()).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(!text.contains("sharp_picture"));
        rdp.desktop.sharp_picture = Some(false);
        let id = s.add(rdp).expect("add");
        let r = Store::load(&p).expect("reload");
        assert_eq!(r.get(&id).expect("rdp").desktop.sharp_picture, Some(false));
        assert_eq!(r.get(&plain).expect("rdp").desktop.sharp_picture, None);
    }

    /// Issue #561: older builds can't read the word, so the file has a version of its own, and only while it is needed.
    #[test]
    fn one_monitor_is_version_8_and_only_with_it() {
        let p = tmp("rdp-one-monitor");
        let mut s = Store::load(&p).expect("load");
        let mut rdp = entry("desk", "desk01.lab.example", None, None);
        rdp.kind = Kind::Rdp;
        rdp.desktop.monitors = Some(RdpMonitors::All);
        s.add(rdp.clone()).expect("add");
        let read = || std::fs::read_to_string(&p).expect("read");
        assert!(read().contains("version = 1"), "{}", read());
        rdp.desktop.monitors = Some(RdpMonitors::One);
        let id = s.add(rdp).expect("add");
        assert!(read().contains("version = 8"), "{}", read());
        let r = Store::load(&p).expect("reload");
        assert_eq!(
            r.get(&id).expect("rdp").desktop.monitors,
            Some(RdpMonitors::One)
        );
        s.remove(&id).expect("remove");
        assert!(read().contains("version = 1"));
    }

    /// Issue #544: whose keyboard layout counts is written only when it isn't this computer's, and anything but the word
    /// or a layout id is refused.
    #[test]
    fn rdp_keyboard_round_trips_and_is_absent_by_default() {
        let p = tmp("rdp-keyboard");
        let mut s = Store::load(&p).expect("load");
        let mut rdp = entry("desk", "desk01.lab.example", None, None);
        rdp.kind = Kind::Rdp;
        let plain = s.add(rdp.clone()).expect("add");
        let read = || std::fs::read_to_string(&p).expect("read");
        assert!(!read().contains("keyboard"));
        rdp.desktop.keyboard = Some(RdpKeyboard::Remote);
        let auto = s.add(rdp.clone()).expect("add");
        rdp.desktop.keyboard = Some(RdpKeyboard::RemoteAs(0x419));
        let ru = s.add(rdp).expect("add");
        assert!(read().contains("keyboard = \"remote\""));
        assert!(read().contains("keyboard = \"00000419\""));
        let r = Store::load(&p).expect("reload");
        let of = |id: &str| r.get(id).expect("rdp").desktop.keyboard;
        assert_eq!(of(&plain), None);
        assert_eq!(of(&auto), Some(RdpKeyboard::Remote));
        assert_eq!(of(&ru), Some(RdpKeyboard::RemoteAs(0x419)));
        for bad in ["", "here", "0", "419", "00000000", "+0000419", "0000041g"] {
            assert!(RdpKeyboard::try_from(bad.to_string()).is_err(), "{bad:?}");
        }
    }

    /// PROTO-004: `require_tls` is written only when ticked and reads back.
    #[test]
    fn vnc_require_tls_round_trips_and_is_absent_by_default() {
        let p = tmp("vnc-require-tls");
        let mut s = Store::load(&p).expect("load");
        let mut vnc = entry("vm", "vm01.lab.example", None, None);
        vnc.kind = Kind::Vnc;
        let plain = s.add(vnc.clone()).expect("add");
        assert!(
            !std::fs::read_to_string(&p)
                .expect("read")
                .contains("require_tls")
        );
        vnc.desktop.require_tls = true;
        let id = s.add(vnc).expect("add");
        assert!(
            std::fs::read_to_string(&p)
                .expect("read")
                .contains("require_tls = true")
        );
        let r = Store::load(&p).expect("reload");
        assert!(r.get(&id).expect("vnc").desktop.require_tls);
        assert!(!r.get(&plain).expect("vnc").desktop.require_tls);
    }

    /// RDP_TLS_GFX_R1 A-5: the old key still loads (as the default it meant) and is gone after the next write; with
    /// both keys the explicit `nla` wins.
    #[test]
    fn the_old_tls_without_nla_key_migrates() {
        let p = tmp("rdp-legacy-nla");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"h.example\"\nkind = \"rdp\"\n\
             [session.desktop]\ntls_without_nla = true\n\n\
             [[session]]\nid = \"s-2\"\nname = \"y\"\nhost = \"h.example\"\nkind = \"rdp\"\n\
             [session.desktop]\ntls_without_nla = true\nnla = \"require\"\n",
        )
        .expect("write");
        let mut s = Store::load(&p).expect("load");
        assert_eq!(s.get("s-1").expect("s-1").desktop.nla, RdpNla::Prefer);
        assert!(s.get("s-1").expect("s-1").desktop.is_default());
        assert_eq!(s.get("s-2").expect("s-2").desktop.nla, RdpNla::Require);
        let e = s.get("s-1").cloned().expect("s-1");
        s.update(e).expect("rewrite");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(!text.contains("tls_without_nla"), "{text}");
        assert!(text.contains("nla = \"require\""), "{text}");
        // Unknown keys are still refused.
        std::fs::write(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"h\"\nkind = \"rdp\"\n\
             [session.desktop]\nnla_please = true\n",
        )
        .expect("write");
        assert!(Store::load(&p).is_err());
    }

    #[test]
    fn a_partial_serial_table_fills_in_defaults() {
        let p = tmp("serial-partial");
        std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        std::fs::write(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"\"\nkind = \"serial\"\n[session.serial]\nport = \"COM7\"\nbaud = 19200\n",
        )
        .expect("write");
        let s = Store::load(&p).expect("load");
        let e = &s.entries()[0];
        assert_eq!(e.serial.baud, 19200);
        assert_eq!((e.serial.data_bits, e.serial.stop_bits), (8, 1));
        assert_eq!(e.label(), "COM7 · 19200 8N1");
    }

    #[test]
    fn filter_matches_all_words_anywhere() {
        let mut e = entry("core-sw-2", "10.0.0.2", Some("ops"), None);
        e.folder = vec!["DC-West".into()];
        e.environment = Some("staging".into());
        assert!(e.matches(""));
        assert!(e.matches("core"));
        assert!(e.matches("west ops"));
        assert!(e.matches("STAGING"));
        assert!(!e.matches("east"));
    }

    #[test]
    fn proxy_settings_round_trip_and_old_files_load() {
        let mut e = entry("db", "db.example", Some("ops"), None);
        e.ssh.proxy = Some(Proxy {
            kind: ProxyKind::Socks5,
            host: "proxy.corp".into(),
            port: 1080,
            username: Some("ana".into()),
            credential: Some("c-1".into()),
        });
        let file = File {
            version: 1,
            folders: Vec::new(),
            sessions: vec![e.clone()],
        };
        let text = toml::to_string(&file).expect("serialise");
        assert!(text.contains("kind = \"socks5\""), "{text}");
        assert!(!text.contains("proxy_command"), "empty argv is not written");
        let back: File = toml::from_str(&text).expect("reparse");
        assert_eq!(back.sessions[0].ssh, e.ssh);

        let mut c = entry("ssm", "i-0abc", Some("ec2-user"), None);
        c.ssh.proxy_command = vec![
            "aws".into(),
            "ssm".into(),
            "start-session".into(),
            "--target".into(),
            "%h".into(),
            "a b; $(x)".into(),
        ];
        let text = toml::to_string(&File {
            version: 1,
            folders: Vec::new(),
            sessions: vec![c.clone()],
        })
        .expect("serialise");
        let back: File = toml::from_str(&text).expect("reparse");
        assert_eq!(back.sessions[0].ssh.proxy_command, c.ssh.proxy_command);

        // A file written before SSH-010 has neither field.
        let old: File =
            toml::from_str("[[session]]\nid = \"s\"\nname = \"x\"\nhost = \"h\"\n[session.ssh]\ncompression = true\n")
                .expect("old file");
        assert!(old.sessions[0].ssh.proxy.is_none());
        assert!(old.sessions[0].ssh.proxy_command.is_empty());
        assert!(toml::from_str::<Proxy>("kind = \"socks4\"\nhost = \"h\"\nport = 1").is_err());
    }

    /// #346 M5.8: a session without legacy switches is written exactly as before (0.1.3 refuses unknown keys), byte
    /// for byte through a load and save; one with switches writes only the switches that are on.
    #[test]
    fn legacy_switches_are_written_only_when_on_and_untouched_files_round_trip_byte_identically() {
        let mut plain = entry("db", "db.example", Some("ops"), None);
        plain.ssh.compression = true;
        // The store's own writer and reader.
        let text = file_text(
            std::slice::from_ref(&plain),
            &[],
            &Vec::new(),
            &SignIns::new(),
        )
        .expect("serialise");
        assert!(!text.contains("legacy"), "{text}");
        let (entries, folders, looks, _) =
            file_state(parse_file(Path::new("sessions.toml"), text.as_bytes()).expect("reparse"));
        assert_eq!(
            file_text(&entries, &folders, &looks, &SignIns::new()).expect("again"),
            text,
            "byte-identical"
        );
        assert!(entries[0].ssh.legacy.is_off());

        let mut old = plain.clone();
        old.ssh.legacy.hmac_sha1 = true;
        let text = toml::to_string(&File {
            version: 1,
            folders: Vec::new(),
            sessions: vec![old.clone()],
        })
        .expect("serialise");
        assert!(
            text.contains("[session.ssh.legacy]\nhmac_sha1 = true\n"),
            "{text}"
        );
        assert!(
            !text.contains("sha1_kex") && !text.contains("cbc"),
            "{text}"
        );
        let back: File = toml::from_str(&text).expect("reparse");
        assert_eq!(back.sessions[0].ssh.legacy, old.ssh.legacy);
        // A misspelt switch is an error, not silently ignored.
        assert!(toml::from_str::<SshLegacy>("des = true").is_err());
        assert!(!SshLegacy::all().is_off());
    }

    /// Issue #348: "Open Files automatically" per session. Not written unless set (0.1.3 refuses unknown keys), so an
    /// untouched session round-trips byte for byte; set values round-trip; `None` follows Settings.
    #[test]
    fn files_auto_is_written_only_when_set() {
        let plain = entry("sw", "192.0.2.7", Some("admin"), None);
        let text = file_text(
            std::slice::from_ref(&plain),
            &[],
            &Vec::new(),
            &SignIns::new(),
        )
        .expect("serialise");
        assert!(!text.contains("files_auto"), "{text}");
        let (entries, folders, looks, _) =
            file_state(parse_file(Path::new("sessions.toml"), text.as_bytes()).expect("reparse"));
        assert_eq!(
            file_text(&entries, &folders, &looks, &SignIns::new()).expect("again"),
            text
        );
        assert_eq!(entries[0].files_auto, None);
        for v in [false, true] {
            let mut e = plain.clone();
            e.files_auto = Some(v);
            let text = file_text(std::slice::from_ref(&e), &[], &Vec::new(), &SignIns::new())
                .expect("serialise");
            assert!(text.contains(&format!("files_auto = {v}")), "{text}");
            let (back, _, _, _) =
                file_state(parse_file(Path::new("s.toml"), text.as_bytes()).expect("reparse"));
            assert_eq!(back[0].files_auto, Some(v));
        }
    }

    /// Issue #330: `[session.look]` is written only when set, so an untouched session round-trips byte for byte;
    /// "Background tint: None" round-trips; a newer build's cosmetic keys are kept instead of refusing the file.
    #[test]
    fn look_is_written_only_when_set_and_keeps_newer_keys() {
        let plain = entry("sw", "192.0.2.7", Some("admin"), None);
        let text = file_text(
            std::slice::from_ref(&plain),
            &[],
            &Vec::new(),
            &SignIns::new(),
        )
        .expect("serialise");
        assert!(!text.contains("look"), "{text}");
        let mut e = plain.clone();
        e.look.set_tint_off(true);
        let text = file_text(std::slice::from_ref(&e), &[], &Vec::new(), &SignIns::new())
            .expect("serialise");
        assert!(
            text.contains("[session.look]") && text.contains("tint = \"none\""),
            "{text}"
        );
        let (back, _, _, _) =
            file_state(parse_file(Path::new("s.toml"), text.as_bytes()).expect("reparse"));
        assert!(back[0].look.tint_off());
        let newer = format!("{text}glow = \"soft\"\n");
        let (back, folders, looks, _) =
            file_state(parse_file(Path::new("s.toml"), newer.as_bytes()).expect("newer key kept"));
        assert_eq!(
            file_text(&back, &folders, &looks, &SignIns::new()).expect("again"),
            newer
        );
        // Outside `look`, an unknown key still refuses the file.
        let unknown = text.replace("[session.look]", "glow = 1\n[session.look]");
        assert!(parse_file(Path::new("s.toml"), unknown.as_bytes()).is_err());
    }

    /// Issue #335: forwards are written only when present (byte-identical otherwise), round-trip, parse from the
    /// editor's lines and back, and validate: loopback or IP literal only, network bind needs its opt-in, a cap, no
    /// duplicate listener, no option-looking destination.
    #[test]
    fn session_forwards_round_trip_parse_and_validate() {
        let plain = entry("db", "db.example", Some("ops"), None);
        let text = file_text(
            std::slice::from_ref(&plain),
            &[],
            &Vec::new(),
            &SignIns::new(),
        )
        .expect("serialise");
        assert!(!text.contains("forwards"), "{text}");

        let lines = "L 8080 db.internal:5432; D 1080   # socks\nR 0.0.0.0:9000 localhost:3000\nL [::1]:8443 [fd00::5]:443";
        let mut f = parse_forward_lines(lines).expect("parse");
        assert_eq!(f.len(), 4);
        assert_eq!(f[0].label(), "L 8080 → db.internal:5432");
        assert_eq!(f[1].openssh_spec(), "127.0.0.1:1080");
        assert_eq!(f[2].openssh_spec(), "0.0.0.0:9000:localhost:3000");
        assert_eq!(f[3].openssh_spec(), "[::1]:8443:[fd00::5]:443");
        assert!(f[2].listens_on_network() && !f[3].listens_on_network());
        assert_eq!(parse_forward_lines(&forward_lines(&f)).unwrap(), f);
        let e = validate_forwards(&f).unwrap_err();
        assert!(
            e.contains("forward 3") && e.contains("allow-network"),
            "{e}"
        );
        f[2].network = true;
        validate_forwards(&f).expect("valid");
        // The opt-in is written per rule and read back.
        let text = forward_lines(&f);
        assert!(
            text.contains("R 0.0.0.0:9000 localhost:3000 allow-network;"),
            "{text}"
        );
        assert_eq!(parse_forward_lines(&text).unwrap(), f);
        assert!(parse_forward_lines("allow-network").is_err());

        let mut e = plain.clone();
        e.ssh.forwards = f.clone();
        let text = file_text(std::slice::from_ref(&e), &[], &Vec::new(), &SignIns::new())
            .expect("serialise");
        assert!(text.contains("[[session.ssh.forwards]]"), "{text}");
        assert!(text.contains("network = true"), "{text}");
        let (back, _, _, _) =
            file_state(parse_file(Path::new("s.toml"), text.as_bytes()).expect("reparse"));
        assert_eq!(back[0].ssh.forwards, f);

        for bad in [
            "X 80 a:1", "L 80", "L x a:1", "L 80 a", "D 80 a:1", "L 0 a:1",
        ] {
            assert!(
                parse_forward_lines(bad)
                    .and_then(|f| validate_forwards(&f))
                    .is_err(),
                "{bad}"
            );
        }
        for bad in ["L gw.lan:80 a:1", "L 80 -oProxyCommand=x:1", "L 80 a b:1"] {
            assert!(
                parse_forward_lines(bad)
                    .and_then(|f| validate_forwards(&f))
                    .is_err(),
                "{bad}"
            );
        }
        let dup = parse_forward_lines("L 80 a:1\nD 80").unwrap();
        assert!(validate_forwards(&dup).unwrap_err().contains("twice"));
        let many = parse_forward_lines(
            &(1..=17)
                .map(|p| format!("D {p}"))
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .unwrap();
        assert!(validate_forwards(&many).is_err());
        assert!(
            toml::from_str::<SessionForward>("kind = \"local\"\nport = 1\nlan = true").is_err()
        );
        assert_eq!(f[0].consent_key("s1"), "s1|L|127.0.0.1|8080");
    }

    #[test]
    fn proxy_validation() {
        let ok = Proxy {
            kind: ProxyKind::Http,
            host: "10.0.0.5".into(),
            port: 3128,
            username: None,
            credential: None,
        };
        assert!(ok.validate().is_ok());
        let bad = |f: &dyn Fn(&mut Proxy)| {
            let mut p = ok.clone();
            f(&mut p);
            p.validate().is_err()
        };
        assert!(bad(&|p| p.host = String::new()));
        assert!(bad(&|p| p.host = "-oProxyCommand=x".into()));
        assert!(bad(&|p| p.host = "a b".into()));
        assert!(bad(&|p| p.host = "$(id)".into()));
        assert!(bad(&|p| p.host = "h%h".into()));
        assert!(bad(&|p| p.port = 0));
        assert!(bad(&|p| p.username = Some("a:b".into())));
        assert!(bad(&|p| p.username = Some("a\nb".into())));
        assert!(bad(&|p| p.username = Some("-l".into())));

        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(
            validate_proxy_command(&v(&["aws", "ssm", "start-session", "--target", "%h"])).is_ok()
        );
        assert!(validate_proxy_command(&v(&["/opt/bin/nc", "%h", "%p"])).is_ok());
        assert!(validate_proxy_command(&v(&["C:\\Tools\\plink.exe", "-nc", "%h:%p"])).is_ok());
        for argv in [
            v(&[]),
            v(&["-oProxyCommand=evil"]),
            v(&["bin/nc"]),
            v(&["nc host"]),
            v(&["nc", "a\nb"]),
            v(&["nc", "%C"]),
            v(&["nc", "50%"]),
        ] {
            assert!(validate_proxy_command(&argv).is_err(), "{argv:?}");
        }
        let mut o = SshOptions {
            proxy: Some(ok),
            proxy_command: v(&["nc", "%h", "%p"]),
            ..SshOptions::default()
        };
        assert!(o.validate_proxy().is_err(), "both at once");
        o.proxy = None;
        assert!(o.validate_proxy().is_ok());
    }

    /// TERM-014 per-session logging: files from before `[session.log]` load as "follow app settings"; a session with
    /// overrides round-trips; default settings write no table.
    #[test]
    fn log_options_round_trip_and_old_files_follow_the_app() {
        let p = tmp("log-options");
        std::fs::create_dir_all(p.parent().expect("dir")).expect("mkdir");
        std::fs::write(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"h\"\n",
        )
        .expect("old file");
        let mut s = Store::load(&p).expect("old file loads");
        assert_eq!(s.entries()[0].log, LogOptions::default());
        assert_eq!(s.entries()[0].log.mode, LogMode::Follow);
        let mut e = entry("core1", "core1.example.test", None, None);
        e.log = LogOptions {
            mode: LogMode::Always,
            folder: Some("DC-East".into()),
            template: Some("{host}.log".into()),
            if_exists: Some(LogIfExists::Append),
            format: Some(LogFormat::Raw),
            timestamps: Some(LogStamps::Utc),
            record: true,
        };
        let id = s.add(e.clone()).expect("add");
        let text = std::fs::read_to_string(&p).expect("read");
        assert!(text.contains("[session.log]"), "{text}");
        assert!(text.contains("mode = \"always\"") && text.contains("if_exists = \"append\""));
        let first = &text[..text.find("core1").expect("core1")];
        assert!(
            !first.contains("[session.log]"),
            "no table for a default entry: {first}"
        );
        let back = Store::load(&p).expect("reload");
        assert_eq!(back.get(&id).expect("entry").log, e.log);
    }

    /// SESSION_LOGGING_R1 M5: an unknown value fails the load like an unknown field, never silently "follow".
    #[test]
    fn an_unknown_log_mode_fails_the_load() {
        let p = tmp("log-unknown");
        std::fs::create_dir_all(p.parent().expect("dir")).expect("mkdir");
        std::fs::write(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"h\"\n[session.log]\nmode = \"sometimes\"\n",
        )
        .expect("file");
        assert!(matches!(Store::load(&p), Err(Error::Parse(..))));
        std::fs::write(
            &p,
            "version = 1\n[[session]]\nid = \"s-1\"\nname = \"x\"\nhost = \"h\"\n[session.log]\nif_exists = \"overwrite\"\n",
        )
        .expect("file");
        assert!(
            matches!(Store::load(&p), Err(Error::Parse(..))),
            "there is no overwrite"
        );
    }

    /// SESSION_LOGGING_R1 M1.3: an imported entry can't send a log outside the app's log folder or append to a file.
    #[test]
    fn imports_drop_absolute_log_folders_and_append() {
        let p = tmp("log-import");
        let mut s = Store::load(&p).expect("load");
        let mut evil = entry("evil", "h.example.test", None, None);
        evil.log = LogOptions {
            mode: LogMode::Always,
            folder: Some("~/.ssh".into()),
            template: Some("authorized_keys".into()),
            if_exists: Some(LogIfExists::Append),
            format: Some(LogFormat::Raw),
            timestamps: None,
            record: true,
        };
        let mut fine = entry("fine", "h2.example.test", None, None);
        fine.log.folder = Some("Lab/Core".into());
        let mut win = entry("win", "h3.example.test", None, None);
        win.log.folder = Some("C:\\Users\\x\\Startup".into());
        let r = s.import_counting(vec![evil, fine, win]).expect("import");
        assert_eq!((r.added, r.log_reset), (3, 2));
        let got = |n: &str| {
            s.entries()
                .iter()
                .find(|e| e.name == n)
                .expect(n)
                .log
                .clone()
        };
        let evil = got("evil");
        assert_eq!(evil.folder, None);
        assert_eq!(evil.if_exists, None);
        assert!(!evil.record, "recording is not turned on by a file");
        assert_eq!(evil.mode, LogMode::Always, "the rest stays");
        assert_eq!(got("fine").folder.as_deref(), Some("Lab/Core"));
        assert_eq!(got("win").folder, None);
        for f in ["/etc", "~/x", "\\\\server\\share", "D:logs", "C:\\x"] {
            let o = LogOptions {
                folder: Some(f.into()),
                ..LogOptions::default()
            };
            assert!(o.folder_is_absolute(), "{f}");
        }
        assert!(
            !LogOptions {
                folder: Some("DC-East/Core".into()),
                ..LogOptions::default()
            }
            .folder_is_absolute()
        );
    }

    // ---------- F-SEC-1: two MyXterm windows (two processes) on one sessions.toml ----------

    fn named(s: &Store, name: &str) -> Entry {
        s.entries()
            .iter()
            .find(|e| e.name == name)
            .cloned()
            .expect(name)
    }

    #[test]
    fn two_windows_adding_and_editing_different_sessions_lose_nothing() {
        let mut a = store_with("two-windows", &[("one", &[], None), ("two", &[], None)]);
        let mut b = Store::load(a.path()).expect("second window");
        a.add(entry("from-a", "192.0.2.2", None, None))
            .expect("a adds");
        // B saves after A without having seen A's change: A's session must survive.
        b.add(entry("from-b", "192.0.2.3", None, None))
            .expect("b adds");
        let mut one = named(&b, "one");
        one.host = "192.0.2.10".into();
        b.update(one).expect("b edits one");
        let mut two = named(&a, "two");
        two.port = Some(2222);
        a.update(two).expect("a edits two (merging b's changes)");
        b.apply(Op::CreateFolder(path(&["From B"])))
            .expect("b folder");
        let disk = Store::load(a.path()).expect("reload");
        let names: Vec<&str> = disk.entries().iter().map(|e| e.name.as_str()).collect();
        for n in ["one", "two", "from-a", "from-b"] {
            assert!(names.contains(&n), "{n} lost: {names:?}");
        }
        assert_eq!(named(&disk, "one").host, "192.0.2.10");
        assert_eq!(named(&disk, "two").port, Some(2222));
        assert!(disk.folders().contains(&path(&["From B"])));
        // The window that merged shows the other's changes too.
        assert!(b.entries().iter().any(|e| e.name == "from-a"));
        assert_eq!(named(&b, "two").port, Some(2222));
    }

    #[test]
    fn the_same_session_edited_in_two_windows_is_refused_not_overwritten() {
        let mut a = store_with(
            "two-windows-clash",
            &[("one", &[], None), ("two", &[], None)],
        );
        let mut b = Store::load(a.path()).expect("second window");
        let mut x = named(&a, "one");
        x.host = "192.0.2.20".into();
        a.update(x).expect("a edits");
        let mut y = named(&b, "one");
        y.host = "192.0.2.30".into();
        let e = b
            .update(y.clone())
            .expect_err("b's clashing edit is refused");
        assert!(
            matches!(e, Error::Conflict(ref m) if m.contains("one")),
            "{e}"
        );
        assert_eq!(
            named(&Store::load(a.path()).expect("reload"), "one").host,
            "192.0.2.20"
        );
        // B now shows the file as it is (A's version), so making the change again works and is deliberate.
        assert_eq!(named(&b, "one").host, "192.0.2.20");
        b.update(y).expect("again, on top of a's version");
        assert_eq!(
            named(&Store::load(a.path()).expect("reload"), "one").host,
            "192.0.2.30"
        );
        // A deleting a session B just edited is refused as well, and A then shows B's edit.
        let e = a
            .remove(&named(&a, "one").id)
            .expect_err("delete of an edited session");
        assert!(matches!(e, Error::Conflict(_)), "{e}");
        assert_eq!(named(&a, "one").host, "192.0.2.30");
        // A's next unrelated change merges.
        let mut two = named(&a, "two");
        two.notes = Some("from a".into());
        a.update(two).expect("unrelated edit");
        let disk = Store::load(a.path()).expect("reload");
        assert_eq!(named(&disk, "one").host, "192.0.2.30");
        assert_eq!(named(&disk, "two").notes.as_deref(), Some("from a"));
    }

    #[test]
    fn undo_reverts_only_its_own_change() {
        let mut a = store_with("undo-merge", &[("one", &["DC"], None), ("two", &[], None)]);
        let mut b = Store::load(a.path()).expect("second window");
        let id = named(&a, "one").id;
        let undo = a
            .apply(Op::Move {
                ids: vec![id.clone()],
                folder: Vec::new(),
            })
            .expect("move")
            .expect("moved");
        b.add(entry("from-b", "192.0.2.5", None, None))
            .expect("b adds");
        let mut two = named(&a, "two");
        two.notes = Some("edited".into());
        a.update(two).expect("merge b's add");
        a.undo(undo).expect("undo the move");
        assert_eq!(named(&a, "one").folder, path(&["DC"]));
        let disk = Store::load(a.path()).expect("reload");
        assert!(
            disk.entries().iter().any(|e| e.name == "from-b"),
            "undo dropped the other window's session"
        );
        assert_eq!(named(&disk, "two").notes.as_deref(), Some("edited"));
    }

    fn icon_of(s: &Store, p: &[&str]) -> Option<icon::FolderIcon> {
        s.folder_icon(&path(p))
    }

    /// Issue #343: a session icon is one undoable change for any number of sessions; an unknown id is refused.
    #[test]
    fn session_icons_are_one_undo_and_only_known_ids() {
        let mut s = store_with(
            "icons-sessions",
            &[("a", &[], None), ("b", &[], None), ("c", &[], None)],
        );
        let (a, b) = (named(&s, "a").id, named(&s, "b").id);
        let undo = s
            .apply(Op::SetIcon {
                ids: vec![a.clone(), b.clone()],
                icon: Some("firewall".into()),
            })
            .expect("set")
            .expect("changed");
        let disk = Store::load(s.path()).expect("reload");
        assert_eq!(
            named(&disk, "a").look.session_icon(),
            Some(icon::SessionIcon::Firewall)
        );
        assert_eq!(
            named(&disk, "b").look.session_icon(),
            Some(icon::SessionIcon::Firewall)
        );
        assert_eq!(named(&disk, "c").look.icon, None);
        let text = std::fs::read_to_string(s.path()).expect("read");
        assert!(text.contains("icon = \"firewall\""), "{text}");
        // Same icon again: nothing to write.
        assert!(
            s.apply(Op::SetIcon {
                ids: vec![a.clone()],
                icon: Some("firewall".into()),
            })
            .expect("same")
            .is_none()
        );
        for bad in ["../x", "Firewall", "rack", ""] {
            assert!(
                s.apply(Op::SetIcon {
                    ids: vec![a.clone()],
                    icon: Some(bad.into()),
                })
                .is_err(),
                "{bad}"
            );
        }
        s.undo(undo).expect("undo");
        assert!(named(&s, "a").look.is_empty() && named(&s, "b").look.is_empty());
        let text = std::fs::read_to_string(s.path()).expect("read");
        assert!(!text.contains("look"), "{text}");
    }

    /// The user's own picture is stored by its number, on a session and on a folder; nothing like a path is.
    #[test]
    fn an_own_icon_is_stored_on_sessions_and_folders() {
        let own = icon::OwnIcon(0xabc);
        let mut s = store_with("icons-own", &[("a", &["Lab"], None)]);
        let id = named(&s, "a").id;
        let mut set = |icon: &str| {
            let icon = Some(icon.to_string());
            let session = Op::SetIcon {
                ids: vec![id.clone()],
                icon: icon.clone(),
            };
            let folder = Op::SetFolderIcon {
                path: path(&["Lab"]),
                icon,
            };
            (s.apply(session).is_ok(), s.apply(folder).is_ok())
        };
        assert_eq!(set("own-../../etc/pass"), (false, false));
        assert_eq!(set("own-abc"), (false, false));
        assert_eq!(set(&own.id()), (true, true));
        let disk = Store::load(s.path()).expect("reload");
        assert_eq!(named(&disk, "a").look.own_icon(), Some(own));
        assert_eq!(disk.folder_own_icon(&path(&["Lab"])), Some(own));
        assert_eq!(disk.folder_icon(&path(&["Lab"])), None);
    }

    /// Acceptance check 8 (FABLE_TINT_ICONS B-M4): a folder icon lives on the folder's record; rename, move, ungroup and
    /// delete carry or drop it in the same operation, and undo restores it.
    #[test]
    fn folder_icons_follow_rename_move_ungroup_delete_and_undo() {
        let mut s = store_with(
            "icons-folders",
            &[("a", &["DC", "Racks"], None), ("b", &["Lab"], None)],
        );
        // An implied folder gets a record for its icon: the file becomes version 2 with that record only.
        let text = std::fs::read_to_string(s.path()).expect("read");
        assert!(text.contains("version = 1"), "{text}");
        s.apply(Op::SetFolderIcon {
            path: path(&["DC", "Racks"]),
            icon: Some("rack".into()),
        })
        .expect("set")
        .expect("changed");
        let text = std::fs::read_to_string(s.path()).expect("read");
        assert!(text.contains("version = 2"), "{text}");
        assert!(
            text.contains("[[folder]]") && text.contains("icon = \"rack\""),
            "{text}"
        );
        assert_eq!(
            icon_of(&Store::load(s.path()).expect("reload"), &["DC", "Racks"]),
            Some(icon::FolderIcon::Rack)
        );
        // Unknown id or missing folder: refused.
        assert!(
            s.apply(Op::SetFolderIcon {
                path: path(&["DC"]),
                icon: Some("router".into())
            })
            .is_err()
        );
        assert!(
            s.apply(Op::SetFolderIcon {
                path: path(&["Nope"]),
                icon: Some("rack".into())
            })
            .is_err()
        );
        // Rename the parent: the icon moves with the path.
        s.apply(Op::RenameFolder {
            path: path(&["DC"]),
            name: "East".into(),
        })
        .expect("rename");
        assert_eq!(
            icon_of(&s, &["East", "Racks"]),
            Some(icon::FolderIcon::Rack)
        );
        assert_eq!(icon_of(&s, &["DC", "Racks"]), None);
        // Move it under Lab.
        let moved = s
            .apply(Op::MoveFolder {
                path: path(&["East", "Racks"]),
                parent: path(&["Lab"]),
            })
            .expect("move")
            .expect("moved");
        assert_eq!(icon_of(&s, &["Lab", "Racks"]), Some(icon::FolderIcon::Rack));
        s.undo(moved).expect("undo move");
        assert_eq!(
            icon_of(&s, &["East", "Racks"]),
            Some(icon::FolderIcon::Rack)
        );
        // Ungroup the parent: the sub-folder keeps its icon one level up; the ungrouped folder's own icon goes.
        s.apply(Op::SetFolderIcon {
            path: path(&["East"]),
            icon: Some("site".into()),
        })
        .expect("site");
        let ungrouped = s
            .apply(Op::Ungroup(path(&["East"])))
            .expect("ungroup")
            .expect("done");
        assert_eq!(icon_of(&s, &["Racks"]), Some(icon::FolderIcon::Rack));
        assert!(s.folder_looks().iter().all(|(p, _)| *p != path(&["East"])));
        s.undo(ungrouped).expect("undo ungroup");
        assert_eq!(icon_of(&s, &["East"]), Some(icon::FolderIcon::Site));
        assert_eq!(
            icon_of(&s, &["East", "Racks"]),
            Some(icon::FolderIcon::Rack)
        );
        // Delete: the icons inside go too, and come back with undo.
        let deleted = s
            .apply(Op::DeleteFolder(path(&["East"])))
            .expect("delete")
            .expect("done");
        assert!(s.folder_looks().is_empty());
        s.undo(deleted).expect("undo delete");
        assert_eq!(
            icon_of(&s, &["East", "Racks"]),
            Some(icon::FolderIcon::Rack)
        );
        let disk = Store::load(s.path()).expect("reload");
        assert_eq!(disk.folder_looks(), s.folder_looks());
        // Clearing a folder's icon keeps its record: it can't be told from one the user made (SIDEBAR_448 M1).
        s.apply(Op::SetFolderIcon {
            path: path(&["East"]),
            icon: None,
        })
        .expect("clear");
        s.apply(Op::SetFolderIcon {
            path: path(&["East", "Racks"]),
            icon: None,
        })
        .expect("clear");
        assert!(s.folder_looks().is_empty());
        let text = std::fs::read_to_string(s.path()).expect("read");
        assert!(!text.contains("look") && !text.contains("icon"), "{text}");
        assert!(s.folders().contains(&path(&["East", "Racks"])));
    }

    /// An empty folder keeps its record when its icon is cleared (it would vanish otherwise).
    #[test]
    fn clearing_an_empty_folders_icon_keeps_the_folder() {
        let mut s = store_with("icons-empty", &[]);
        s.apply(Op::CreateFolder(path(&["Empty"]))).expect("create");
        s.apply(Op::SetFolderIcon {
            path: path(&["Empty"]),
            icon: Some("pin".into()),
        })
        .expect("set");
        s.apply(Op::SetFolderIcon {
            path: path(&["Empty"]),
            icon: None,
        })
        .expect("clear");
        assert!(
            Store::load(s.path())
                .expect("reload")
                .folders()
                .contains(&path(&["Empty"]))
        );
    }

    /// Two windows: a folder icon set in one survives a save in the other, and an unknown folder look key is kept.
    #[test]
    fn folder_icons_merge_with_another_window_and_keep_newer_keys() {
        let mut a = store_with("icons-merge", &[("one", &["DC"], None)]);
        let mut b = Store::load(a.path()).expect("second window");
        a.apply(Op::SetFolderIcon {
            path: path(&["DC"]),
            icon: Some("site".into()),
        })
        .expect("a sets");
        b.add(entry("from-b", "192.0.2.5", None, None))
            .expect("b adds");
        let disk = Store::load(b.path()).expect("reload");
        assert_eq!(icon_of(&disk, &["DC"]), Some(icon::FolderIcon::Site));
        assert!(disk.entries().iter().any(|e| e.name == "from-b"));
        // A newer build's folder look key is kept and written back.
        let text = std::fs::read_to_string(a.path()).expect("read");
        let newer = text.replace("icon = \"site\"", "icon = \"site\"\nshade = 3");
        std::fs::write(a.path(), &newer).expect("write");
        let mut c = Store::load(a.path()).expect("newer file");
        c.add(entry("x", "192.0.2.6", None, None)).expect("c adds");
        let text = std::fs::read_to_string(a.path()).expect("read");
        assert!(text.contains("shade = 3"), "{text}");
    }

    /// The watcher hears of every state that is on the disk, the one another window wrote included, and of no refused one.
    #[test]
    fn the_watcher_hears_of_every_saved_state() {
        use std::cell::RefCell;
        thread_local!(static HEARD: RefCell<Vec<Vec<String>>> = const { RefCell::new(Vec::new()) });
        fn heard(_: &Path, e: &[Entry]) {
            let mut names: Vec<_> = e.iter().map(|e| e.name.clone()).collect();
            names.sort();
            HEARD.with_borrow_mut(|h| h.push(names));
        }
        let last = || HEARD.with_borrow(|h| (h.len(), h.last().unwrap().join(" ")));
        let mut a = store_with("watched", &[("one", &[], None)]);
        a.watch(heard);
        assert_eq!(last(), (1, "one".into()), "at once");
        let mut b = Store::load(a.path()).expect("second window");
        b.add(entry("two", "192.0.2.5", None, None))
            .expect("b adds");
        assert_eq!(last().0, 1, "only the watched one tells");
        let id = a
            .add(entry("three", "192.0.2.6", None, None))
            .expect("a adds");
        assert_eq!(last(), (2, "one three two".into()));
        assert!(a.remove(&id).expect("removed"));
        assert_eq!(last(), (3, "one two".into()));
        std::fs::write(a.path(), "[[session]\nbroken").expect("damage");
        a.add(entry("x", "192.0.2.9", None, None))
            .expect_err("refused");
        assert_eq!(last().1, "one two");
    }

    #[test]
    fn a_file_damaged_by_hand_while_open_is_not_overwritten() {
        let mut a = store_with("damaged-meanwhile", &[("one", &[], None)]);
        std::fs::write(a.path(), "[[session]\nbroken").expect("damage");
        let e = a
            .add(entry("x", "192.0.2.9", None, None))
            .expect_err("refused");
        assert!(matches!(e, Error::Conflict(_)), "{e}");
        assert_eq!(
            std::fs::read_to_string(a.path()).expect("read"),
            "[[session]\nbroken"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_file_and_its_backup_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let s = store_with("private", &[("one", &[], None), ("two", &[], None)]);
        let mode = |p: &Path| std::fs::metadata(p).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode(s.path()), 0o600);
        assert_eq!(mode(&s.path().with_extension("toml.bak")), 0o600);
        assert_eq!(mode(s.path().parent().expect("dir")), 0o700);
    }

    /// Group B R1 M6: what one save costs at 10,000 sessions now that it reads back, locks and syncs twice. Not a
    /// gate (timing on a shared machine); run by hand: `cargo test -p myxterm-sessions --release -- --ignored
    /// --nocapture save_cost`.
    #[test]
    #[ignore]
    fn save_cost_at_10k_sessions() {
        let p = tmp("save-cost");
        let mut s = Store::load(&p).expect("load");
        let mut many = Vec::new();
        for i in 0..10_000 {
            let mut e = entry(
                &format!("host-{i}"),
                &format!("10.0.{}.{}", i / 250, i % 250),
                Some("ops"),
                None,
            );
            e.id = format!("s-{i}");
            e.folder = vec![format!("Site {}", i % 40), format!("Rack {}", i % 7)];
            many.push(e);
        }
        s.import(many).expect("import");
        let bytes = std::fs::metadata(&p).expect("meta").len();
        let mut times = Vec::new();
        for i in 0..10 {
            let mut e = s.entries()[i].clone();
            e.notes = Some(format!("edit {i}"));
            let t = std::time::Instant::now();
            s.update(e).expect("update");
            times.push(t.elapsed());
        }
        times.sort();
        println!(
            "10k sessions, {bytes} bytes: save median {:?}, max {:?}",
            times[times.len() / 2],
            times[times.len() - 1]
        );
    }

    /// `ms`: the most that it may cost on the reference computer (M1 Pro) in an optimized build. CI sets
    /// `MYXTERM_COST_FACTOR` to what its computers need; without it this is a plain test run, unoptimized and beside others.
    pub(crate) fn costs_at_most(took: std::time::Duration, ms: u64) {
        let factor = std::env::var("MYXTERM_COST_FACTOR").ok();
        let factor = factor.and_then(|f| f.parse::<u64>().ok()).unwrap_or(20);
        let limit = std::time::Duration::from_millis(ms * factor);
        assert!(took <= limit, "{took:?}, at most {limit:?}");
    }

    /// A move at 10,000 sessions that all use their folder's login (SESS-002, acceptance 4: at most 50 ms). The numbers are
    /// in `docs/performance/PERFORMANCE_BUDGET.md`.
    #[test]
    fn move_cost_at_10k_agreed_sessions() {
        let p = tmp("move-cost");
        let mut s = Store::load(&p).expect("load");
        let many = (0..10_000).map(|i| {
            let mut e = entry(
                &format!("host-{i}"),
                &format!("10.0.{}.{}", i / 250, i % 250),
                Some("ops"),
                None,
            );
            e.id = format!("s-{i}");
            e.folder = vec![format!("Site {}", i % 40), format!("Rack {}", i % 7)];
            e
        });
        s.import(many.collect()).expect("import");
        for i in 0..40 {
            let path = vec![format!("Site {i}")];
            let sign_in = FolderSignIn {
                with: Some(SignInWith::Login("c-1".into())),
                root: None,
            };
            let offers = s.offers(&path, &sign_in);
            s.apply(Op::Batch(vec![
                Op::SetFolderSignIn {
                    path,
                    sign_in: Some(sign_in),
                },
                Op::Agree {
                    offers,
                    prod: false,
                },
            ]))
            .expect("agree");
        }
        assert!(s.entries().iter().all(|e| e.agreed.is_some()));
        let mut times: Vec<_> = (0..20)
            .map(|i| {
                let op = Op::Move {
                    ids: vec![format!("s-{i}")],
                    folder: vec![format!("Site {}", (i + 1) % 40)],
                };
                let t = std::time::Instant::now();
                s.apply(op).expect("move");
                t.elapsed()
            })
            .collect();
        times.sort();
        assert!(s.entries().iter().all(|e| e.agreed.is_some()));
        println!(
            "10k agreed sessions, move one: median {:?}, max {:?}",
            times[times.len() / 2],
            times[times.len() - 1]
        );
        costs_at_most(times[times.len() / 2], 50);
    }
}
