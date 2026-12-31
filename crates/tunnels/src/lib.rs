//! SSH tunnels (MobaXterm's MobaSSHTunnel, TUN-001): the tunnel model, validation and conflict detection, the
//! `tunnels.toml` store, and a runner that drives the system OpenSSH client with structured arguments.
//!
//! Two transports ([`Engine`]): the system OpenSSH client (`ssh -N`, key or agent sign-in only, `BatchMode=yes`; the
//! runner here), and MyXterm's built-in engine with password, keyboard-interactive and MFA sign-in (TUN-004, issue
//! #335; its runner is `myxterm_sshterm::tunnel`). Nothing here runs a shell. Listeners bind to loopback unless a
//! tunnel explicitly allows the LAN.

#![forbid(unsafe_code)]

mod args;
pub mod config_check;
mod runner;
pub mod stdio;
mod store;

pub use args::{command_line, control_dir, control_path, ssh_args};
pub use runner::{
    Event, Reconnect, RunOptions, StartError, State, Tunnels, Wait, backoff_delay, preflight,
    reap_orphans,
};
pub use store::{Error, TunnelStore};

use serde::{Deserialize, Serialize};
use std::net::IpAddr;

/// Forward direction, as in MobaXterm's tunnel builder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// `-L`: listen on this machine, connect to the target from the SSH server.
    #[default]
    Local,
    /// `-R`: listen on the SSH server, connect to the target from this machine.
    Remote,
    /// `-D`: SOCKS proxy on this machine; the SSH server makes the connections.
    Dynamic,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Local => "Local",
            Kind::Remote => "Remote",
            Kind::Dynamic => "Dynamic (SOCKS)",
        }
    }

    /// Whether the listening socket is on this machine (Local, Dynamic) rather than on the SSH server.
    pub fn listens_locally(self) -> bool {
        self != Kind::Remote
    }
}

/// Which SSH client carries a tunnel (TUN-004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// The system OpenSSH client: key or agent sign-in only, reads `~/.ssh/config`. Tunnels saved before TUN-004 have
    /// no `engine` field and stay on it.
    #[default]
    System,
    /// MyXterm's built-in engine: password, keyboard-interactive (MFA), key, agent; MyXterm's host-key checks and
    /// stored credentials; does not read `~/.ssh/config`.
    Builtin,
}

impl Engine {
    /// The engine a tunnel saved with `self` runs on here: the Mac App Store edition has the built-in one only.
    pub const fn here(self) -> Engine {
        if myxterm_paths::MAC_APP_STORE {
            Engine::Builtin
        } else {
            self
        }
    }

    /// What a form saves that had this value, showed [`Self::here`] of it, and shows `shown` now (as in sessions).
    pub fn saved_as(self, shown: Engine) -> Engine {
        if shown == self.here() { self } else { shown }
    }

    fn is_system(&self) -> bool {
        *self == Engine::System
    }
}

/// An explicit SSH carrier: OpenSSH-style destination, optional ProxyJump chain and key file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SshVia {
    /// `[user@]host[:port]` or `[user@][ipv6]:port`.
    pub destination: String,
    /// ProxyJump chain, comma-separated like OpenSSH.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump: Option<String>,
    /// Private key path (never the key itself).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
    /// User certificate for the key (OpenSSH `CertificateFile`, SSH-006).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub certificate_file: Option<String>,
    /// The host was chosen by a team (TEAM-001), so nothing of the person's ssh config may reach it unasked: see
    /// [`config_check`]. Never saved: it is the saved session that says so.
    #[serde(skip)]
    pub team: bool,
}

/// The `-o CertificateFile=` value: quoted (a path with spaces is one file) and with `%` doubled (ssh expands `%`
/// tokens in it). Inside the quotes ssh reads `\\\\` and `\\'` as one character, so a backslash before one of them, or
/// before the closing quote, is doubled (checked with `ssh -G`, OpenSSH 10.3); all others stay, for the older ssh of
/// Windows 10, which knows no escapes. `${` would be an environment variable. A leading `~/` is ssh's to expand.
pub fn certificate_option(path: &str) -> Result<String, ValidationError> {
    if path.trim().is_empty() {
        return Err(err(Field::Via, "certificate file path is empty"));
    }
    clean_text(Field::Via, "certificate file", path, 1024)?;
    if path.contains('"') {
        return Err(err(
            Field::Via,
            "a certificate file path can't contain a double quote",
        ));
    }
    if path.contains("${") {
        return Err(err(
            Field::Via,
            "a certificate file path can't contain ${ (ssh would read a variable)",
        ));
    }
    let path = path.trim();
    let mut out = String::with_capacity(path.len() + 24);
    let mut chars = path.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '%' || (c == '\\' && matches!(chars.peek(), None | Some('\\' | '\''))) {
            out.push(c);
        }
    }
    Ok(format!("CertificateFile=\"{out}\""))
}

/// TEAM-001: nobody here has been shown where `e` leads yet. A changed place doesn't stop a tunnel: it goes on to the old one.
fn seen_once(e: &myxterm_sessions::Entry) -> Result<(), ValidationError> {
    if (e.team.as_ref()).is_some_and(|m| m.ask == myxterm_sessions::Ask::New) {
        return Err(err(
            Field::Via,
            format!(
                "session `{}` is new from your team: open it once by hand first",
                e.name
            ),
        ));
    }
    Ok(())
}

impl SshVia {
    /// The carrier of a saved SSH session. It refuses one of a team that nobody here has opened, so that no caller can forget to.
    pub fn from_entry(e: &myxterm_sessions::Entry) -> Result<SshVia, ValidationError> {
        seen_once(e)?;
        if e.ssh.knock.is_some() {
            let e = format!(
                "session `{}` knocks on ports before it connects, and this tunnel can't do that yet",
                e.name
            );
            return Err(err(Field::Via, e));
        }
        let host = e.host.trim();
        let host = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        let mut destination = match &e.user {
            Some(u) => format!("{u}@{host}"),
            None => host,
        };
        if let Some(p) = e.port {
            destination.push_str(&format!(":{p}"));
        }
        Ok(SshVia {
            destination,
            jump: e
                .jump
                .as_deref()
                .map(|j| j.split(',').map(str::trim).collect::<Vec<_>>().join(",")),
            identity_file: e.identity_file.clone(),
            certificate_file: e.ssh.certificate_file.clone(),
            team: e.team.is_some(),
        })
    }

    /// Validated `(user, host, port)` of the destination.
    pub fn parts(&self) -> Result<(Option<String>, String, Option<u16>), ValidationError> {
        parse_destination(self.destination.trim()).map_err(|m| err(Field::Via, m))
    }

    fn validate(&self) -> Result<(), ValidationError> {
        let (_, _, port) = self.parts()?;
        if port == Some(0) {
            return Err(err(Field::Via, "SSH port must be 1–65535"));
        }
        if let Some(j) = &self.jump {
            for hop in j.split(',') {
                parse_destination(hop.trim())
                    .map_err(|m| err(Field::Via, format!("jump host: {m}")))?;
            }
        }
        if let Some(i) = &self.identity_file {
            if i.trim().is_empty() {
                return Err(err(Field::Via, "key file path is empty"));
            }
            clean_text(Field::Via, "key file", i, 1024)?;
        }
        if let Some(c) = &self.certificate_file {
            certificate_option(c)?;
        }
        Ok(())
    }
}

/// Which SSH connection carries the tunnel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    Ssh(SshVia),
    /// Id of a saved session in `sessions.toml`.
    Session(String),
}

impl Default for Via {
    fn default() -> Self {
        Via::Ssh(SshVia::default())
    }
}

/// A resolved carrier and the environment tag of its saved session, if any (for the PROD autostart rule).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carrier {
    pub ssh: SshVia,
    pub environment: Option<String>,
}

impl Carrier {
    /// UI_SPEC §5: autostart never connects a PROD carrier on restore.
    pub fn is_prod(&self) -> bool {
        self.environment
            .as_deref()
            .is_some_and(myxterm_sessions::is_prod_env)
    }
}

impl Via {
    /// The saved SSH session that carries the tunnel (`None` for an explicit destination). Unlike [`Via::resolve`]
    /// a session with a proxy is allowed: the built-in engine carries its proxy.
    pub fn session<'a>(
        &self,
        sessions: &'a [myxterm_sessions::Entry],
    ) -> Result<Option<&'a myxterm_sessions::Entry>, ValidationError> {
        let Via::Session(id) = self else {
            return Ok(None);
        };
        let e = sessions.iter().find(|e| &e.id == id).ok_or_else(|| {
            err(
                Field::Via,
                "the saved session for this tunnel no longer exists",
            )
        })?;
        if e.kind != myxterm_sessions::Kind::Ssh {
            return Err(err(
                Field::Via,
                format!("session `{}` isn't an SSH session", e.name),
            ));
        }
        seen_once(e)?;
        // Issue #465: a tunnel connects with nobody there to answer.
        if e.ssh.ask_sign_in {
            return Err(err(
                Field::Via,
                format!(
                    "session `{}` asks who signs in on every connect, so a tunnel can't use it",
                    e.name
                ),
            ));
        }
        Ok(Some(e))
    }

    /// The SSH carrier: explicit, or taken from the saved session with that id.
    pub fn resolve(
        &self,
        sessions: &[myxterm_sessions::Entry],
    ) -> Result<Carrier, ValidationError> {
        match self {
            Via::Ssh(s) => Ok(Carrier {
                ssh: s.clone(),
                environment: None,
            }),
            Via::Session(_) => {
                let e = self
                    .session(sessions)?
                    .ok_or_else(|| err(Field::Via, "no session"))?;
                // The system runner doesn't carry a session's proxy: refused rather than connecting directly to a
                // host the session reaches only through its proxy (SSH_PROXIES_R1 B4). The built-in one does.
                if e.ssh.proxy.is_some() || !e.ssh.proxy_command.is_empty() {
                    return Err(err(
                        Field::Via,
                        format!(
                            "session `{}` goes through a proxy, which only the built-in SSH engine can use for tunnels",
                            e.name
                        ),
                    ));
                }
                Ok(Carrier {
                    ssh: SshVia::from_entry(e)?,
                    environment: e.environment.clone(),
                })
            }
        }
    }
}

fn default_bind_host() -> String {
    "127.0.0.1".into()
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One saved tunnel. Holds no secret: sign-in uses the carrier's keys or agent, a stored credential (OS keychain or
/// vault) or answers typed into the sign-in card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Tunnel {
    /// Stable id (kept across renames); assigned by [`TunnelStore::add`].
    pub id: String,
    pub name: String,
    pub kind: Kind,
    /// Listen address: an IP literal or `localhost`. On this machine for Local/Dynamic, on the SSH server for Remote.
    #[serde(default = "default_bind_host")]
    pub bind_host: String,
    pub bind_port: u16,
    /// Where connections go (Local: as seen from the SSH server; Remote: as seen from this machine). Not for Dynamic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_port: Option<u16>,
    /// Explicit consent to listen on a non-loopback address (REG-034). Shown as a warning while active.
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_lan: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub autostart: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Written only when not the system client, so files saved before TUN-004 load and save unchanged.
    #[serde(default, skip_serializing_if = "Engine::is_system")]
    pub engine: Engine,
    pub via: Via,
}

impl Tunnel {
    /// A new loopback tunnel (id assigned by [`TunnelStore::add`]).
    pub fn new(name: &str, kind: Kind, bind_port: u16, via: Via) -> Tunnel {
        Tunnel {
            name: name.to_string(),
            kind,
            bind_host: default_bind_host(),
            bind_port,
            via,
            ..Tunnel::default()
        }
    }

    /// `127.0.0.1:8080 → db.internal:5432` style summary for list rows.
    pub fn summary(&self) -> String {
        let bind = host_port(&self.bind_host, self.bind_port);
        match self.kind {
            Kind::Dynamic => format!("SOCKS {bind}"),
            Kind::Local | Kind::Remote => {
                let target = match (&self.target_host, self.target_port) {
                    (Some(h), Some(p)) => host_port(h, p),
                    _ => "?".into(),
                };
                let side = if self.kind == Kind::Remote {
                    "remote "
                } else {
                    ""
                };
                format!("{side}{bind} → {target}")
            }
        }
    }

    /// URL for an "Open in browser" button: Local tunnels whose target port is a web port. `None` otherwise.
    pub fn browser_url(&self) -> Option<String> {
        if self.kind != Kind::Local {
            return None;
        }
        let scheme = match self.target_port? {
            443 | 8443 | 9443 => "https",
            80 | 3000 | 5000 | 8000 | 8008 | 8080 | 8081 | 8888 | 9000 | 9090 => "http",
            _ => return None,
        };
        let host = match self.bind_host.as_str() {
            "0.0.0.0" => "127.0.0.1",
            "::" => "::1",
            h => h,
        };
        Some(format!("{scheme}://{}/", host_port(host, self.bind_port)))
    }

    /// Validates every field. `Ok` carries the risks to show (e.g. listening on the LAN).
    pub fn validate(&self) -> Result<Vec<Warning>, ValidationError> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(err(Field::Name, "name is required"));
        }
        clean_text(Field::Name, "name", name, 100)?;
        if let Some(g) = &self.group {
            if g.trim().is_empty() {
                return Err(err(Field::Group, "group name is empty"));
            }
            clean_text(Field::Group, "group", g, 64)?;
        }
        if self.bind_port == 0 {
            return Err(err(Field::BindPort, "port must be 1–65535"));
        }
        let bind = parse_bind_host(&self.bind_host)?;
        let mut warnings = Vec::new();
        if !bind.is_loopback() {
            if !self.allow_lan {
                return Err(err(
                    Field::BindHost,
                    format!(
                        "{} isn't a loopback address; tick \"Allow connections from the network\" to listen on it",
                        self.bind_host
                    ),
                ));
            }
            warnings.push(Warning::ListensOnNetwork {
                address: host_port(&self.bind_host, self.bind_port),
                remote_side: self.kind == Kind::Remote,
            });
        }
        if self.kind.listens_locally() && self.bind_port < 1024 && cfg!(target_os = "linux") {
            warnings.push(Warning::PrivilegedPort(self.bind_port));
        }
        match self.kind {
            Kind::Dynamic => {
                if self.target_host.is_some() || self.target_port.is_some() {
                    return Err(err(Field::Target, "a dynamic (SOCKS) tunnel has no target"));
                }
            }
            Kind::Local | Kind::Remote => {
                let host = self
                    .target_host
                    .as_deref()
                    .map(str::trim)
                    .filter(|h| !h.is_empty())
                    .ok_or_else(|| err(Field::Target, "target host is required"))?;
                if !valid_host(host) {
                    return Err(err(Field::Target, format!("invalid target host `{host}`")));
                }
                match self.target_port {
                    None => return Err(err(Field::TargetPort, "target port is required")),
                    Some(0) => return Err(err(Field::TargetPort, "port must be 1–65535")),
                    Some(_) => {}
                }
            }
        }
        match &self.via {
            Via::Ssh(s) => s.validate()?,
            Via::Session(id) if id.trim().is_empty() => {
                return Err(err(
                    Field::Via,
                    "choose a saved session or an SSH destination",
                ));
            }
            Via::Session(_) => {}
        }
        Ok(warnings)
    }
}

/// Editor field an error belongs to, so the UI can show it next to that field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Name,
    Group,
    BindHost,
    BindPort,
    Target,
    TargetPort,
    Via,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub field: Field,
    pub message: String,
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ValidationError {}

fn err(field: Field, message: impl Into<String>) -> ValidationError {
    ValidationError {
        field,
        message: message.into(),
    }
}

/// A risk the UI shows (and keeps visible while the tunnel is up).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// The listener accepts connections from other machines (REG-034).
    ListensOnNetwork { address: String, remote_side: bool },
    /// Ports below 1024 usually need root on Linux.
    PrivilegedPort(u16),
}

impl std::fmt::Display for Warning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Warning::ListensOnNetwork {
                address,
                remote_side: false,
            } => write!(f, "other machines on your network can connect to {address}"),
            Warning::ListensOnNetwork {
                address,
                remote_side: true,
            } => write!(
                f,
                "machines on the SSH server's network can connect to {address} (if the server allows it)"
            ),
            Warning::PrivilegedPort(p) => write!(f, "port {p} usually needs administrator rights"),
        }
    }
}

/// Two tunnels that would listen on the same address and port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub first: String,
    pub second: String,
    /// `127.0.0.1:8080`, or `127.0.0.1:8080 on ops@bastion` for remote listeners.
    pub address: String,
}

impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "both tunnels listen on {}", self.address)
    }
}

/// Where a listener lives: this machine, or a given SSH server.
fn listen_side(t: &Tunnel) -> Option<String> {
    match t.kind {
        Kind::Local | Kind::Dynamic => None,
        Kind::Remote => Some(match &t.via {
            Via::Ssh(s) => format!("ssh:{}", s.destination.trim().to_ascii_lowercase()),
            Via::Session(id) => format!("session:{id}"),
        }),
    }
}

/// Every pair of tunnels in `tunnels` that would listen on the same address (wildcard and `localhost`
/// overlaps included). Remote listeners only clash on the same SSH server.
pub fn conflicts(tunnels: &[Tunnel]) -> Vec<Conflict> {
    let mut out = Vec::new();
    for (i, a) in tunnels.iter().enumerate() {
        for b in &tunnels[i + 1..] {
            if let Some(c) = clash(a, b) {
                out.push(c);
            }
        }
    }
    out
}

/// Conflicts between a candidate (being edited) and the other saved tunnels; the candidate's own id is skipped.
pub fn conflicts_with(candidate: &Tunnel, others: &[Tunnel]) -> Vec<Conflict> {
    others
        .iter()
        .filter(|o| candidate.id.is_empty() || o.id != candidate.id)
        .filter_map(|o| clash(candidate, o))
        .collect()
}

fn clash(a: &Tunnel, b: &Tunnel) -> Option<Conflict> {
    if a.bind_port != b.bind_port || listen_side(a) != listen_side(b) {
        return None;
    }
    let (Ok(x), Ok(y)) = (parse_bind_host(&a.bind_host), parse_bind_host(&b.bind_host)) else {
        return None;
    };
    if !x.overlaps(&y) {
        return None;
    }
    let mut address = host_port(&a.bind_host, a.bind_port);
    if let (Kind::Remote, Via::Ssh(s)) = (a.kind, &a.via) {
        address.push_str(&format!(" on {}", s.destination.trim()));
    }
    Some(Conflict {
        first: a.id.clone(),
        second: b.id.clone(),
        address,
    })
}

/// A listen address: `localhost` (both loopbacks) or one IP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bind {
    Localhost,
    Ip(IpAddr),
}

impl Bind {
    fn is_loopback(&self) -> bool {
        match self {
            Bind::Localhost => true,
            Bind::Ip(ip) => ip.is_loopback(),
        }
    }

    fn overlaps(&self, other: &Bind) -> bool {
        match (self, other) {
            (Bind::Localhost, Bind::Localhost) => true,
            (Bind::Ip(a), Bind::Ip(b)) => a == b || a.is_unspecified() || b.is_unspecified(),
            // OpenSSH's `localhost` binds 127.0.0.1 and ::1 only (not the rest of 127/8).
            (Bind::Localhost, Bind::Ip(ip)) | (Bind::Ip(ip), Bind::Localhost) => {
                Bind::Localhost.local_addrs().contains(ip) || ip.is_unspecified()
            }
        }
    }

    /// Addresses a local listener for this bind would be reachable on (for probes and the pre-flight check).
    pub(crate) fn local_addrs(&self) -> Vec<IpAddr> {
        use std::net::{Ipv4Addr, Ipv6Addr};
        match self {
            Bind::Localhost => vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()],
            Bind::Ip(ip) => vec![*ip],
        }
    }
}

pub(crate) fn parse_bind_host(h: &str) -> Result<Bind, ValidationError> {
    let h = h.trim();
    if h.eq_ignore_ascii_case("localhost") {
        return Ok(Bind::Localhost);
    }
    let inner = h
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .unwrap_or(h);
    inner.parse::<IpAddr>().map(Bind::Ip).map_err(|_| {
        err(
            Field::BindHost,
            format!("listen address must be an IP address or `localhost`, not `{h}`"),
        )
    })
}

/// `host:port`, bracketing IPv6.
pub(crate) fn host_port(host: &str, port: u16) -> String {
    let host = host.trim();
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

// --- Host validation: the same rules as the desktop app's quick connect (apps/desktop/src/connect.rs). ---

pub(crate) fn valid_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && !h.starts_with('-')
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%'))
}

fn valid_user(u: &str) -> bool {
    // `@` is allowed (issue #261, BUG-132): e-mail-style names (`a@b.com`) and bastion/PAM gateways that carry the
    // target in the user name (`admin@target`). `user@host` is split at the last `@`, here and by OpenSSH (`ssh`,
    // `-J`, `sftp`), so such a name still reaches the server whole. Never whitespace, a control or shell character,
    // or a leading `-`.
    !u.is_empty()
        && u.len() <= 255
        && !u.starts_with('-')
        && u.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '\\' | '@'))
}

/// `[user@]host[:port]` or `[user@][ipv6]:port`.
pub(crate) fn parse_destination(d: &str) -> Result<(Option<String>, String, Option<u16>), String> {
    let (user, rest) = match d.rsplit_once('@') {
        Some((u, r)) => (Some(u.to_string()), r),
        None => (None, d),
    };
    if let Some(u) = &user
        && !valid_user(u)
    {
        return Err(format!("invalid user name `{u}`"));
    }
    let (host, port) = if let Some(inner) = rest.strip_prefix('[') {
        let (h, after) = inner
            .split_once(']')
            .ok_or("unclosed `[` in IPv6 address")?;
        let port = match after.strip_prefix(':') {
            Some(p) => Some(
                p.parse::<u16>()
                    .map_err(|_| format!("invalid port `{p}`"))?,
            ),
            None if after.is_empty() => None,
            None => return Err("unexpected text after `]`".into()),
        };
        (h.to_string(), port)
    } else if rest.matches(':').count() == 1 {
        let (h, p) = rest.split_once(':').unwrap_or((rest, ""));
        (
            h.to_string(),
            Some(
                p.parse::<u16>()
                    .map_err(|_| format!("invalid port `{p}`"))?,
            ),
        )
    } else {
        (rest.to_string(), None)
    };
    if !valid_host(&host) {
        return Err(format!("invalid host `{host}`"));
    }
    Ok((user, host, port))
}

fn clean_text(field: Field, what: &str, v: &str, max: usize) -> Result<(), ValidationError> {
    if v.len() > max {
        return Err(err(
            field,
            format!("{what} is too long (max {max} characters)"),
        ));
    }
    if v.chars().any(char::is_control) {
        return Err(err(
            field,
            format!("{what} can't contain control characters"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn via(dest: &str) -> Via {
        Via::Ssh(SshVia {
            destination: dest.into(),
            ..SshVia::default()
        })
    }

    /// Issue #261 (BUG-132): a tunnel's SSH user may contain `@`, split at the last `@` as in the desktop app.
    #[test]
    fn a_user_name_with_an_at_sign_is_accepted() {
        assert_eq!(
            parse_destination("a@b.com@bastion:2222").unwrap(),
            (Some("a@b.com".into()), "bastion".into(), Some(2222))
        );
        assert!(parse_destination("-x@bastion").is_err());
        assert!(parse_destination("a;b@c@bastion").is_err());
    }

    pub(crate) fn local(id: &str, port: u16) -> Tunnel {
        let mut t = Tunnel::new("web", Kind::Local, port, via("ops@bastion.example"));
        t.id = id.into();
        t.target_host = Some("10.0.0.5".into());
        t.target_port = Some(80);
        t
    }

    #[test]
    fn valid_tunnels_pass() {
        assert_eq!(local("a", 8080).validate(), Ok(vec![]));
        let mut d = Tunnel::new("socks", Kind::Dynamic, 1080, via("bastion.example:2222"));
        d.bind_host = "::1".into();
        assert_eq!(d.validate(), Ok(vec![]));
        let mut r = local("r", 9000);
        r.kind = Kind::Remote;
        r.bind_host = "localhost".into();
        assert_eq!(r.validate(), Ok(vec![]));
    }

    #[test]
    fn ports_must_be_1_to_65535() {
        let mut t = local("a", 0);
        assert_eq!(t.validate().map_err(|e| e.field), Err(Field::BindPort));
        t.bind_port = 65535;
        t.target_port = Some(0);
        assert_eq!(t.validate().map_err(|e| e.field), Err(Field::TargetPort));
        t.target_port = None;
        assert_eq!(t.validate().map_err(|e| e.field), Err(Field::TargetPort));
        assert!(
            toml::from_str::<Tunnel>(
                "id='x'\nname='x'\nkind='local'\nbind_port=70000\nvia={session='s'}"
            )
            .is_err()
        );
    }

    #[test]
    fn non_loopback_bind_needs_explicit_consent_and_is_a_risk() {
        let mut t = local("a", 8080);
        t.bind_host = "0.0.0.0".into();
        let e = t.validate().expect_err("needs allow_lan");
        assert_eq!(e.field, Field::BindHost);
        t.allow_lan = true;
        let w = t.validate().expect("ok with consent");
        assert!(
            matches!(&w[0], Warning::ListensOnNetwork { address, remote_side: false } if address == "0.0.0.0:8080")
        );
        assert!(w[0].to_string().contains("other machines"));
        t.bind_host = "192.168.1.10".into();
        assert!(!t.validate().expect("ok").is_empty());
        t.bind_host = "127.0.0.2".into();
        t.allow_lan = false;
        assert!(t.validate().expect("loopback /8").is_empty());
    }

    #[test]
    fn hosts_are_validated_like_quick_connect() {
        let mut t = local("a", 8080);
        t.bind_host = "my-laptop".into();
        assert_eq!(t.validate().map_err(|e| e.field), Err(Field::BindHost));
        t.bind_host = "127.0.0.1".into();
        for bad in ["-oProxyCommand=x", "host;reboot", "a b", ""] {
            t.target_host = Some(bad.into());
            assert_eq!(
                t.validate().map_err(|e| e.field),
                Err(Field::Target),
                "{bad}"
            );
        }
        t.target_host = Some("db.internal".into());
        for bad in [
            "user@-host",
            "us er@host",
            "-oProxyCommand=x",
            "h:0",
            "[::1",
        ] {
            t.via = via(bad);
            assert_eq!(t.validate().map_err(|e| e.field), Err(Field::Via), "{bad}");
        }
        t.via = Via::Ssh(SshVia {
            destination: "ops@[2001:db8::1]:2222".into(),
            jump: Some("j1@a.example, j2@b.example:2206".into()),
            identity_file: Some("~/.ssh/id_ed25519".into()),
            certificate_file: None,
            team: false,
        });
        assert!(t.validate().is_ok());
        t.via = Via::Ssh(SshVia {
            destination: "ops@host".into(),
            jump: Some("ok@host,-bad".into()),
            identity_file: None,
            certificate_file: None,
            team: false,
        });
        assert!(t.validate().is_err());
        t.via = Via::Ssh(SshVia {
            destination: "ops@host".into(),
            jump: None,
            identity_file: Some("key\nfile".into()),
            certificate_file: None,
            team: false,
        });
        assert!(t.validate().is_err());
    }

    #[test]
    fn dynamic_has_no_target_and_names_are_checked() {
        let mut d = Tunnel::new("socks", Kind::Dynamic, 1080, via("h"));
        d.target_port = Some(80);
        assert_eq!(d.validate().map_err(|e| e.field), Err(Field::Target));
        let mut t = local("a", 1);
        t.name = "  ".into();
        assert_eq!(t.validate().map_err(|e| e.field), Err(Field::Name));
        t.name = "x".into();
        t.group = Some("bad\tgroup".into());
        assert_eq!(t.validate().map_err(|e| e.field), Err(Field::Group));
    }

    #[test]
    fn conflicts_are_detected_across_tunnels() {
        let a = local("a", 8080);
        let mut b = local("b", 8080);
        b.bind_host = "localhost".into();
        let mut c = local("c", 8080);
        c.bind_host = "127.0.0.2".into();
        let mut d = Tunnel::new("socks", Kind::Dynamic, 8080, via("other"));
        d.id = "d".into();
        d.bind_host = "0.0.0.0".into();
        d.allow_lan = true;
        let e = local("e", 8081);
        let found = conflicts(&[a.clone(), b.clone(), c.clone(), d.clone(), e.clone()]);
        let pairs: Vec<(&str, &str)> = found
            .iter()
            .map(|c| (c.first.as_str(), c.second.as_str()))
            .collect();
        // a~b (localhost covers 127.0.0.1), a~d, b~d, c~d (wildcard); c is a different loopback IP than a.
        assert_eq!(pairs, [("a", "b"), ("a", "d"), ("b", "d"), ("c", "d")]);
        assert_eq!(
            found[0].to_string(),
            "both tunnels listen on 127.0.0.1:8080"
        );
        // Editing `a` itself never conflicts with its saved copy.
        assert_eq!(conflicts_with(&a, &[a.clone(), e.clone()]), vec![]);
        assert_eq!(conflicts_with(&a, &[b.clone()]).len(), 1);
    }

    #[test]
    fn remote_listeners_only_clash_on_the_same_server() {
        let mut r1 = local("r1", 9000);
        r1.kind = Kind::Remote;
        let mut r2 = r1.clone();
        r2.id = "r2".into();
        let mut r3 = r1.clone();
        r3.id = "r3".into();
        r3.via = via("ops@other.example");
        let l = local("l", 9000);
        let found = conflicts(&[r1, r2, r3, l]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].address, "127.0.0.1:9000 on ops@bastion.example");
    }

    #[test]
    fn browser_url_only_for_local_web_targets() {
        let t = local("a", 8080);
        assert_eq!(t.browser_url().as_deref(), Some("http://127.0.0.1:8080/"));
        let mut s = local("s", 8443);
        s.target_port = Some(443);
        s.bind_host = "::1".into();
        assert_eq!(s.browser_url().as_deref(), Some("https://[::1]:8443/"));
        let mut db = local("db", 15432);
        db.target_port = Some(5432);
        assert_eq!(db.browser_url(), None);
        assert_eq!(t.summary(), "127.0.0.1:8080 → 10.0.0.5:80");
    }

    #[test]
    fn saved_session_carriers_resolve_with_their_environment() {
        let mut e = myxterm_sessions::entry("db", "2001:db8::7", Some("ops"), Some(2222));
        e.id = "s-1".into();
        e.jump = Some("j1@a.example, j2@b.example".into());
        e.environment = Some("prod".into());
        let c = Via::Session("s-1".into())
            .resolve(std::slice::from_ref(&e))
            .expect("resolves");
        assert_eq!(c.ssh.destination, "ops@[2001:db8::7]:2222");
        assert_eq!(c.ssh.jump.as_deref(), Some("j1@a.example,j2@b.example"));
        assert!(c.is_prod() && !c.ssh.team);
        assert_eq!(c.ssh.parts().expect("valid").1, "2001:db8::7");
        assert!(Via::Session("gone".into()).resolve(&[e.clone()]).is_err());
        // Nobody is there to say who signs in (issue #465): both runners refuse.
        let mut asks = e.clone();
        asks.ssh.ask_sign_in = true;
        let asks = [asks];
        assert!(Via::Session("s-1".into()).session(&asks).is_err());
        assert!(Via::Session("s-1".into()).resolve(&asks).is_err());
        // REG-294: new from a team and never opened here is refused; one that the team has moved goes on to the old place.
        for (ask, ok) in [
            (myxterm_sessions::Ask::New, false),
            (myxterm_sessions::Ask::Changed, true),
            (myxterm_sessions::Ask::No, true),
        ] {
            let mut of_team = e.clone();
            of_team.team = Some(myxterm_sessions::TeamMark {
                team: "t".into(),
                id: "i".into(),
                ask,
            });
            assert_eq!(SshVia::from_entry(&of_team).is_ok(), ok, "{ask:?}");
            let of_team = [of_team];
            let via = Via::Session("s-1".into());
            assert_eq!(via.session(&of_team).is_ok(), ok, "{ask:?}");
            assert_eq!(via.resolve(&of_team).is_ok(), ok, "{ask:?}");
            // REG-296: whoever runs the carrier knows that a team chose its host (review R2 N1).
            assert!(via.resolve(&of_team).map_or(true, |c| c.ssh.team));
        }
        // A carrier with a proxy is refused, never reached directly (SSH_PROXIES_R1 B4).
        let mut p = e.clone();
        p.ssh.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
        let err = Via::Session(p.id.clone())
            .resolve(std::slice::from_ref(&p))
            .unwrap_err();
        assert!(format!("{err:?}").contains("proxy"), "{err:?}");
        p.ssh.proxy_command.clear();
        p.ssh.proxy = Some(myxterm_sessions::Proxy {
            kind: myxterm_sessions::ProxyKind::Http,
            host: "proxy.corp".into(),
            port: 3128,
            username: None,
            credential: None,
        });
        assert!(
            Via::Session(p.id.clone())
                .resolve(std::slice::from_ref(&p))
                .is_err()
        );
    }
}
