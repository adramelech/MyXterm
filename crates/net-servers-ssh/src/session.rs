//! One client's connection: what russh asks, answered by us (review R1, M3 and M5).

use crate::place::{MAX_LISTS, MAX_OPEN, Place};
use crate::scp::Scp;
use crate::shell::{self, Pty, Shell, WANTS_A_TERMINAL};
use crate::{ClientKey, HostKey, scp, sftp};
use myxterm_net_servers::login::Gate;
use myxterm_net_servers::share::Share;
use myxterm_net_servers::shell::{Size, term};
use myxterm_net_servers::{
    Door, Guest, Hub, Kind, Leash, Limits, Service, Serving, SignIn, Via, login,
};
use russh::keys::{Algorithm, EcdsaCurve, HashAlg};
use russh::server::{Auth, ChannelOpenHandle, Msg, PublicKeyOffer, Session, VerifiedPublicKey};
use russh::{
    Channel, ChannelId, ChannelMsg, ChannelOpenFailure, MethodKind, MethodSet, Preferred, SshId,
    cipher, compression, kex, mac, server,
};
use std::borrow::Cow;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio::time::timeout;

pub(crate) const LIMITS: Limits = Limits {
    all: 16,
    each: 4,
    sign_in: Some(SignIn {
        time: Duration::from_secs(30),
        bytes: 128 << 10,
        each: 2,
    }),
    silent: Some(Duration::from_secs(if cfg!(test) { 6 } else { 600 })),
    total: None,
};
/// Channels of one connection at a time.
pub(crate) const MAX_CHANNELS: usize = 4;
/// How long an answer may wait to be taken.
const PATIENCE: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 60 });
/// Wrong passwords in one connection.
const MAX_WRONG: u32 = 3;
/// What a client may send on one channel before we read it.
const WINDOW: u32 = 512 << 10;

pub const ONLY_FILES: &str = "This server hands out files only. Use sftp or scp.";

/// An SSH server that hands out one folder, or a shell, or both.
pub struct Ssh {
    pub port: u16,
    pub share: Option<Arc<Share>>,
    /// Whoever signs in controls this computer.
    pub shell: Option<Shell>,
    pub gate: Arc<Gate>,
    /// Signs in without the password.
    pub key: Option<ClientKey>,
    pub host: HostKey,
    /// Weak algorithms for old devices, with an RSA key.
    pub old: Option<HostKey>,
}

const KEX: &[kex::Name] = &[
    kex::MLKEM768X25519_SHA256,
    kex::CURVE25519,
    kex::CURVE25519_PRE_RFC_8731,
    kex::EXTENSION_SUPPORT_AS_SERVER,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
];
const OLD_KEX: &[kex::Name] = &[
    kex::MLKEM768X25519_SHA256,
    kex::CURVE25519,
    kex::CURVE25519_PRE_RFC_8731,
    kex::DH_G14_SHA256,
    kex::DH_G14_SHA1,
    kex::EXTENSION_SUPPORT_AS_SERVER,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_SERVER,
];
const CIPHERS: &[cipher::Name] = &[
    cipher::CHACHA20_POLY1305,
    cipher::AES_256_GCM,
    cipher::AES_128_GCM,
    cipher::AES_256_CTR,
    cipher::AES_192_CTR,
    cipher::AES_128_CTR,
];
const OLD_CIPHERS: &[cipher::Name] = &[
    cipher::CHACHA20_POLY1305,
    cipher::AES_256_GCM,
    cipher::AES_128_GCM,
    cipher::AES_256_CTR,
    cipher::AES_192_CTR,
    cipher::AES_128_CTR,
    cipher::AES_256_CBC,
    cipher::AES_192_CBC,
    cipher::AES_128_CBC,
];
const MACS: &[mac::Name] = &[
    mac::HMAC_SHA256_ETM,
    mac::HMAC_SHA512_ETM,
    mac::HMAC_SHA256,
    mac::HMAC_SHA512,
];
const OLD_MACS: &[mac::Name] = &[
    mac::HMAC_SHA256_ETM,
    mac::HMAC_SHA512_ETM,
    mac::HMAC_SHA256,
    mac::HMAC_SHA512,
    mac::HMAC_SHA1,
];
/// Also what a client's own key may sign with.
const KEYS: &[Algorithm] = &[
    Algorithm::Ed25519,
    Algorithm::Ecdsa {
        curve: EcdsaCurve::NistP256,
    },
    Algorithm::Ecdsa {
        curve: EcdsaCurve::NistP384,
    },
    Algorithm::Ecdsa {
        curve: EcdsaCurve::NistP521,
    },
    Algorithm::Rsa {
        hash: Some(HashAlg::Sha512),
    },
    Algorithm::Rsa {
        hash: Some(HashAlg::Sha256),
    },
];
const OLD_KEYS: &[Algorithm] = &[
    Algorithm::Ed25519,
    Algorithm::Rsa {
        hash: Some(HashAlg::Sha512),
    },
    Algorithm::Rsa {
        hash: Some(HashAlg::Sha256),
    },
    Algorithm::Rsa { hash: None },
];

/// Everything is written out: a new default of the library must not come in by itself.
pub(crate) fn config(host: &HostKey, old: Option<&HostKey>) -> server::Config {
    let weak = old.is_some();
    let pick = |a, b| if weak { b } else { a };
    server::Config {
        server_id: SshId::Standard(Cow::Borrowed("SSH-2.0-files")),
        methods: ways(),
        auth_rejection_time: Duration::from_secs(1),
        // OpenSSH asks with "none" first to hear what there is.
        auth_rejection_time_initial: Some(Duration::ZERO),
        keys: [Some(host), old]
            .into_iter()
            .flatten()
            .map(|k| k.0.clone())
            .collect(),
        certificates: Vec::new(),
        window_size: WINDOW,
        maximum_packet_size: 32 << 10,
        channel_buffer_size: 64,
        event_buffer_size: 10,
        preferred: Preferred {
            kex: Cow::Borrowed(if weak { OLD_KEX } else { KEX }),
            key: Cow::Borrowed(if weak { OLD_KEYS } else { KEYS }),
            host_key_certificates: Cow::Borrowed(&[]),
            cipher: Cow::Borrowed(if weak { OLD_CIPHERS } else { CIPHERS }),
            mac: Cow::Borrowed(pick(MACS, OLD_MACS)),
            compression: Cow::Borrowed(&[compression::NONE]),
        },
        // The "none" of the start is one of them; [`MAX_WRONG`] counts the passwords.
        max_auth_attempts: MAX_WRONG as usize + 1,
        // [`LIMITS`] does it, in the middle of a packet, too.
        inactivity_timeout: None,
        keepalive_interval: None,
        nodelay: true,
        ..server::Config::default()
    }
}

/// What a channel has asked for.
#[derive(Default)]
struct Asked {
    /// Something runs on it.
    runs: bool,
    /// It has a terminal.
    pty: bool,
}

/// The channels of a connection.
type Open = Arc<Mutex<HashMap<ChannelId, Asked>>>;

fn open(o: &Open) -> std::sync::MutexGuard<'_, HashMap<ChannelId, Asked>> {
    o.lock().unwrap_or_else(|p| p.into_inner())
}

/// A channel's place; goes back when the work on it ends.
struct Seat(Open, ChannelId);

impl Drop for Seat {
    fn drop(&mut self) {
        open(&self.0).remove(&self.1);
    }
}

struct Handler {
    gate: Arc<Gate>,
    key: Option<ClientKey>,
    old: bool,
    /// What is handed out.
    files: bool,
    shell: bool,
    ip: IpAddr,
    leash: Leash,
    wrong: u32,
    open: Open,
    /// To the work that owns the channels: none may stay here.
    channels: mpsc::Sender<(Channel<Msg>, Seat)>,
}

/// Both ways stay open, or the library takes one away after its first mistake. [`MAX_WRONG`] ends it.
fn no() -> Auth {
    Auth::Reject {
        proceed_with_methods: Some(ways()),
        partial_success: false,
    }
}

fn ways() -> MethodSet {
    MethodSet::from(&[MethodKind::Password, MethodKind::PublicKey][..])
}

impl Handler {
    fn is_key(&self, user: &str, key: &russh::keys::PublicKey, how: &Algorithm) -> bool {
        // SHA-1 only with the switch for old devices.
        let strong = self.old || KEYS.contains(how);
        let known = self
            .key
            .as_ref()
            .is_some_and(|k| k.0.key_data() == key.key_data());
        strong && known && user == login::USER && self.gate.may(self.ip)
    }

    /// The first thing that a channel asks for and can have.
    fn begins(&self, channel: ChannelId) -> bool {
        match open(&self.open).get_mut(&channel) {
            Some(c) => !std::mem::replace(&mut c.runs, true),
            None => false,
        }
    }

    /// Whether `channel` gets a terminal for the shell to come.
    fn terminal(&self, channel: ChannelId) -> bool {
        match open(&self.open).get_mut(&channel) {
            Some(c) if self.shell && !c.runs => {
                c.pty = true;
                true
            }
            _ => false,
        }
    }
}

/// What a channel runs for files.
enum What {
    Sftp,
    Scp(Scp),
}

impl What {
    fn subsystem(name: &str) -> Option<What> {
        (name == "sftp").then_some(What::Sftp)
    }

    fn exec(command: &[u8]) -> Option<What> {
        Scp::parse(command).map(What::Scp)
    }
}

/// None of these ever waits for the client or the disk: see the crate's first lines.
impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_none(&mut self, _: &str) -> Result<Auth, Self::Error> {
        Ok(no())
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if self.wrong < MAX_WRONG && self.gate.opens(self.ip, user, password.as_bytes()) {
            return Ok(Auth::Accept);
        }
        self.wrong += 1;
        Ok(no())
    }

    async fn auth_publickey_offered(
        &mut self,
        user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(match self.is_key(user, offer.public_key, offer.algorithm) {
            true => Auth::Accept,
            false => no(),
        })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(match self.is_key(user, key.public_key, key.algorithm) {
            true => Auth::Accept,
            false => no(),
        })
    }

    /// No certificate opens anything here. Said so, or the library takes the public keys away after it.
    async fn auth_openssh_certificate(
        &mut self,
        _: &str,
        _: &russh::keys::Certificate,
    ) -> Result<Auth, Self::Error> {
        Ok(no())
    }

    async fn auth_succeeded(&mut self, _: &mut Session) -> Result<(), Self::Error> {
        self.leash.signed_in();
        Ok(())
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        let id = channel.id();
        let room = {
            let mut all = open(&self.open);
            let room = all.len() < MAX_CHANNELS;
            if room {
                all.insert(id, Asked::default());
            }
            room
        };
        let seat = room.then(|| Seat(Arc::clone(&self.open), id));
        match seat.map(|s| self.channels.try_send((channel, s))) {
            Some(Ok(())) => reply.accept().await,
            _ => reply.reject(ChannelOpenFailure::ResourceShortage).await,
        }
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match self.files && What::subsystem(name).is_some() && self.begins(channel) {
            true => session.channel_success(channel),
            false => session.channel_failure(channel),
        }
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match self.files && What::exec(command).is_some() && self.begins(channel) {
            true => session.channel_success(channel),
            false => session.channel_failure(channel),
        }
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if !self.begins(channel) {
            return session.channel_failure(channel);
        }
        session.channel_success(channel)?;
        // [`channel`] decides the same way, and starts it.
        if self.shell && open(&self.open).get(&channel).is_some_and(|c| c.pty) {
            return Ok(());
        }
        let why = match self.shell {
            true => WANTS_A_TERMINAL,
            false => ONLY_FILES,
        };
        session.extended_data(channel, 1, format!("{why}\r\n"))?;
        session.exit_status_request(channel, 1)?;
        session.eof(channel)?;
        session.close(channel)
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        match self.terminal(channel) {
            true => session.channel_success(channel),
            false => session.channel_failure(channel),
        }
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        _: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }

    async fn x11_request(
        &mut self,
        channel: ChannelId,
        _: bool,
        _: &str,
        _: &str,
        _: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_failure(channel)
    }
    // Everything else is refused by the library when nobody takes it: channels to elsewhere, forwarding, the agent,
    // certificates, questions. Each has its test.
}

/// What a signed-in client can have.
#[derive(Clone)]
struct Offer {
    place: Option<Place>,
    shell: Option<Shell>,
    hub: Arc<Hub>,
    ip: IpAddr,
}

/// Runs what a channel asks for, by the same rules as [`Handler`] answers it. `c` ends with this function: the rule of
/// this crate.
async fn channel(mut c: Channel<Msg>, seat: Seat, offer: Offer) {
    let mut pty = None;
    let (what, place) = loop {
        let what = match c.wait().await {
            Some(ChannelMsg::RequestSubsystem { name, .. }) => What::subsystem(&name),
            Some(ChannelMsg::Exec { command, .. }) => What::exec(&command),
            Some(ChannelMsg::RequestPty {
                term: name,
                col_width,
                row_height,
                ..
            }) => {
                pty = Some(Pty {
                    term: term(&name),
                    size: Size::of(col_width, row_height),
                });
                None
            }
            Some(ChannelMsg::WindowChange {
                col_width,
                row_height,
                ..
            }) => {
                if let Some(p) = &mut pty {
                    p.size = Size::of(col_width, row_height);
                }
                None
            }
            Some(ChannelMsg::RequestShell { .. }) => {
                if let (Some(s), Some(p)) = (&offer.shell, pty) {
                    shell::serve(c, s, p, &offer.hub, offer.ip, PATIENCE).await;
                }
                return;
            }
            Some(ChannelMsg::Close) | None => return,
            _ => None,
        };
        if let (Some(w), Some(p)) = (what, &offer.place) {
            break (w, p);
        }
    };
    let writer = c.make_writer();
    let code = {
        let mut both = tokio::io::join(c.make_reader(), writer);
        match what {
            What::Sftp => {
                sftp::serve(&mut both, place, PATIENCE).await;
                0
            }
            What::Scp(s) => u32::from(!scp::serve(&mut both, place, s, PATIENCE).await),
        }
    };
    let bye = async {
        let _ = c.exit_status(code).await;
        let _ = c.eof().await;
        let _ = c.close().await;
    };
    let _ = timeout(PATIENCE, bye).await;
    drop(seat);
}

struct Server {
    config: Arc<server::Config>,
    gate: Arc<Gate>,
    key: Option<ClientKey>,
    old: bool,
    hub: Arc<Hub>,
    share: Option<Arc<Share>>,
    shell: Option<Shell>,
    files: Arc<Semaphore>,
    lists: Arc<Semaphore>,
}

impl Server {
    async fn one(self: Arc<Self>, guest: Guest) {
        let Guest { ip, stream, leash } = guest;
        let (tx, mut channels) = mpsc::channel(MAX_CHANNELS);
        let handler = Handler {
            gate: Arc::clone(&self.gate),
            key: self.key.clone(),
            old: self.old,
            files: self.share.is_some(),
            shell: self.shell.is_some(),
            ip,
            leash: leash.clone(),
            wrong: 0,
            open: Open::default(),
            channels: tx,
        };
        let place = self.share.as_ref().map(|share| Place {
            hub: Arc::clone(&self.hub),
            share: Arc::clone(share),
            open: Arc::clone(&self.files),
            lists: Arc::clone(&self.lists),
            ip,
        });
        let offer = Offer {
            place,
            shell: self.shell.clone(),
            hub: Arc::clone(&self.hub),
            ip,
        };
        let config = Arc::clone(&self.config);
        let work = async move {
            let Ok(mut session) = server::run_stream(config, stream, handler).await else {
                return;
            };
            let mut open = JoinSet::new();
            loop {
                tokio::select! {
                    _ = &mut session => break,
                    Some((c, s)) = channels.recv() => drop(open.spawn(channel(c, s, offer.clone()))),
                    Some(_) = open.join_next() => {}
                }
            }
            // The channels hear of the end now, and say it on the page.
            let last = async { while open.join_next().await.is_some() {} };
            let _ = timeout(Duration::from_secs(2), last).await;
        };
        leash.hold(work).await;
    }
}

/// Until the memory numbers of all systems and the tests by hand are there (code review R1, X3 and X4).
const FILES_ONLY_HERE: bool = true;

impl Service for Ssh {
    fn kind(&self) -> Kind {
        Kind::Ssh
    }

    fn wants(&self) -> Vec<(Via, u16)> {
        vec![(Via::Tcp, self.port)]
    }

    /// Nobody on the way can read this sign-in.
    fn may_stay_open(&self) -> bool {
        true
    }

    /// Files and the shell are opened to the network one after the other, never the shell by the way (code review R2, S6).
    fn only_here(&self) -> bool {
        FILES_ONLY_HERE || self.shell.is_some()
    }

    fn serve(self: Box<Self>, mut doors: Vec<Door>, hub: Arc<Hub>) -> Serving {
        // An open shell may say nothing for as long as it may be without a key.
        let quiet = (self.shell.as_ref()).map(|s| s.idle + Duration::from_secs(60));
        let limits = Limits {
            silent: LIMITS.silent.max(quiet),
            ..LIMITS
        };
        let server = Arc::new(Server {
            config: Arc::new(config(&self.host, self.old.as_ref())),
            gate: self.gate,
            key: self.key,
            old: self.old.is_some(),
            hub: Arc::clone(&hub),
            share: self.share,
            shell: self.shell,
            files: Arc::new(Semaphore::new(MAX_OPEN)),
            lists: Arc::new(Semaphore::new(MAX_LISTS)),
        });
        Box::pin(async move {
            let Some(Door::Tcp(door)) = doors.pop() else {
                return std::io::ErrorKind::NotConnected.into();
            };
            let mut open = JoinSet::new();
            loop {
                tokio::select! {
                    g = door.accept(&hub, &limits) => match g {
                        Ok(g) => drop(open.spawn(Arc::clone(&server).one(g))),
                        Err(e) => return e,
                    },
                    Some(_) = open.join_next() => {}
                }
            }
        })
    }
}
