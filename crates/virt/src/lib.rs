//! The virtual machines and containers of a virtualization server (VIRT-001): Proxmox VE ([`proxmox`]) over its own API.
//! What is said about a guest and what can be done with it ([`Guest`], [`Act`]) is the same for every kind of server with
//! an address and a sign-in of its own, so VMware can be added as another [`Kind`] and another module behind [`Client`].
//! [`hyperv`] is asked over an SSH connection instead and saves nothing.
//!
//! Security: the token goes only to the server it was given for, over TLS whose certificate `myxterm-tlstrust` accepted
//! (the system's trust, or the one certificate the user trusted for this host and port; a changed one stops before a
//! single byte of the request). A redirect is an answer like any other, not followed. Every answer is untrusted and
//! bounded; only checked names and numbers go into a path. Before a guest is started or stopped, the server is asked
//! whether that number still belongs to the guest that was shown.
//!
//! Every call blocks, for a limited time: for a thread of its own.

#![forbid(unsafe_code)]

mod console;
#[cfg(any(test, feature = "test-support"))]
pub mod fake;
mod http;
pub mod hyperv;
mod proxmox;
mod store;
mod ws;

pub use console::{Console, FromGuest, Stop, ToGuest};
pub use myxterm_tlstrust::{CertInfo, CertPin, Trust, fingerprint_hex};
pub use store::{Error, Store};

use serde::{Deserialize, Serialize};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use zeroize::Zeroizing;

/// Most guests shown.
pub const MAX_GUESTS: usize = 5000;
/// Most servers saved.
pub const MAX_SERVERS: usize = 200;
/// Where Proxmox listens.
pub const PROXMOX_PORT: u16 = 8006;
/// The scope of its certificates in the shared pin file.
pub const PIN_SCOPE: &str = "proxmox";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Proxmox,
}

/// A server as it is saved: everything but the secret, which is in the vault under `credential`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub host: String,
    pub port: u16,
    /// `user@realm!name`. No secret.
    pub token: String,
    pub credential: String,
    /// The environment label, as a session has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
}

/// What is wrong with a server's details.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrong {
    Name,
    Host,
    Port,
    Token,
    Secret,
}

impl Server {
    pub fn check(&self) -> Result<(), Wrong> {
        let name = !self.name.is_empty()
            && self.name.chars().count() <= 100
            && self.name == shown(&self.name, 100);
        if !name {
            Err(Wrong::Name)
        } else if !is_host(&self.host) {
            Err(Wrong::Host)
        } else if self.port == 0 {
            Err(Wrong::Port)
        } else if !proxmox::is_token_id(&self.token) {
            Err(Wrong::Token)
        } else {
            Ok(())
        }
    }
}

/// An API token as the server's page shows it. The secret is in no `Debug` output and zeroed when dropped.
#[derive(Clone)]
pub struct Token {
    id: String,
    secret: Zeroizing<String>,
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Token({}, ***)", self.id)
    }
}

impl Token {
    pub fn new(id: &str, secret: &str) -> Result<Token, Wrong> {
        if !proxmox::is_token_id(id) {
            Err(Wrong::Token)
        } else if !proxmox::is_secret(secret) {
            Err(Wrong::Secret)
        } else {
            Ok(Token {
                id: id.into(),
                secret: Zeroizing::new(secret.into()),
            })
        }
    }
}

/// Letters, digits, `.`, `-`, or an IPv6 address.
fn is_host(h: &str) -> bool {
    let label = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    h.parse::<IpAddr>().is_ok() || h.len() <= 253 && h.split('.').all(label)
}

/// Whether somebody could connect there: not this computer itself, and not an address nobody is behind.
fn reachable(ip: IpAddr) -> bool {
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || match ip {
            IpAddr::V4(v) => v.is_link_local() || v.is_broadcast() || v.octets()[0] == 0,
            IpAddr::V6(v) => v.is_unicast_link_local(),
        })
}

/// `text` for showing: no control characters, none that turn text around or can't be seen, not too long.
fn shown(text: &str, most: usize) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}' | '\u{E0000}'..='\u{E01EF}'
                | '\u{FE00}'..='\u{FE0F}' | '\u{115F}' | '\u{1160}' | '\u{3164}' | '\u{FFA0}')
    };
    let clean: String = text.chars().filter(|c| !hidden(*c)).take(most).collect();
    clean.trim().to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Form {
    /// A whole virtual machine.
    Machine,
    /// A Linux container (LXC).
    Container,
}

/// Which guest: its node, form and number.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GuestId {
    node: String,
    form: Form,
    number: u32,
}

impl GuestId {
    pub fn node(&self) -> &str {
        &self.node
    }

    pub fn form(&self) -> Form {
        self.form
    }

    pub fn number(&self) -> u32 {
        self.number
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Running,
    Stopped,
    Paused,
    /// Its node doesn't answer.
    Unknown,
    /// Another word, for showing.
    Other(String),
}

/// A guest. Everything but the id is for showing only, and clean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guest {
    pub id: GuestId,
    pub name: String,
    pub state: State,
    pub tags: Vec<String>,
    /// What holds it at the moment ("backup", "migrate"); mostly nothing.
    pub lock: String,
    pub processors: u32,
    /// Bytes.
    pub memory: u64,
    /// Seconds since it was started.
    pub uptime: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    pub online: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Inventory {
    pub nodes: Vec<Node>,
    /// By node, then number. Templates are left out: they can't be started.
    pub guests: Vec<Guest>,
    pub more: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Act {
    Start,
    /// Asks the guest's system to shut down.
    Shutdown,
    /// Cuts the power.
    Stop,
}

/// What became of an [`Act`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Done {
    Well,
    /// The server is still at it.
    StillAtIt,
    /// The server began and gave up. Its words.
    Failed(String),
}

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// Nobody vouches for this certificate: the first-use question. Nothing was sent.
    Untrusted(Box<CertInfo>),
    /// Another certificate than the trusted one: a stop. Nothing was sent.
    Changed {
        trusted: [u8; 32],
        now: Box<CertInfo>,
    },
    /// The token isn't accepted: wrong, expired or removed.
    Token,
    /// The token may not do this. The server's words.
    NotAllowed(String),
    /// The number belongs to another guest than the one shown.
    NotTheSame,
    /// The guest doesn't run, so it has no screen.
    NotRunning,
    /// No connection. The system's words.
    NoServer(String),
    /// Something answered that isn't Proxmox's API.
    NotUnderstood,
    /// The request was sent and its answer lost: nobody knows whether it was carried out.
    Unsure,
    /// The server said no. Its words.
    Refused(String),
}

/// An address that a guest says it has. Nobody checks that: it may claim any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Address {
    pub ip: IpAddr,
    /// Of a network inside the guest (its containers), so mostly of no use from outside.
    pub inner: bool,
}

/// How to reach a server.
#[derive(Debug, Clone)]
pub struct At {
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    pub trust: Trust,
    /// The certificate trusted for exactly this host and port.
    pub pin: Option<CertPin>,
    /// Connect here instead of resolving the host (a tunnel, tests). The certificate stays the host's.
    pub connect_to: Option<SocketAddr>,
}

/// A server that is asked things.
#[derive(Debug, Clone)]
pub struct Client {
    at: At,
    token: Token,
}

impl Client {
    pub fn new(at: At, token: Token) -> Client {
        Client { at, token }
    }

    pub fn inventory(&self) -> Result<Inventory, Trouble> {
        self.inventory_after(&[])
    }

    /// The list, with the guests of `touched` (and their names) asked one by one for how they do now: a server collects
    /// the states of its list only every few seconds, so a guest that was just started is still "stopped" there.
    pub fn inventory_after(&self, touched: &[(GuestId, String)]) -> Result<Inventory, Trouble> {
        match self.at.kind {
            Kind::Proxmox => proxmox::inventory(&self.at, &self.token, touched),
        }
    }

    /// Asks for the addresses of running `guests` and gives them to `found` one by one; those that say nothing (no
    /// guest agent) are left out. Ends after a limited time, whatever is missing.
    pub fn addresses(&self, guests: &[GuestId], found: impl FnMut(&GuestId, Vec<Address>)) {
        match self.at.kind {
            Kind::Proxmox => proxmox::addresses(&self.at, &self.token, guests, found),
        }
    }

    /// Does `act` with the guest, if it is still the one named `name`.
    pub fn act(&self, guest: &GuestId, name: &str, act: Act) -> Result<Done, Trouble> {
        match self.at.kind {
            Kind::Proxmox => proxmox::act(&self.at, &self.token, guest, name, act),
        }
    }

    /// The screen of a virtual machine as a VNC server shows it, if it is still the one named `name` and runs. Not for
    /// containers.
    pub fn console(&self, guest: &GuestId, name: &str) -> Result<Console, Trouble> {
        match self.at.kind {
            Kind::Proxmox => console::open(&self.at, &self.token, guest, name),
        }
    }
}

#[cfg(test)]
mod tests;
