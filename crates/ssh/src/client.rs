//! Connection setup: TCP or jump channel, key exchange with host-key verification, authentication through the broker.

use crate::broker::{
    Answer, AuthOutcome, ConnectPhase, DynBroker, HopLabel, HostKeyStatus, KbdPrompt,
    KeyFileProblem, MAX_ATTEMPTS, MAX_KBD_PROMPTS, Notice, Prompt, PromptKind, PromptKindTag,
    Unverified,
};
use crate::channel::ChannelStream;
use crate::config::{AgentSource, ConnectConfig, HopConfig};
use crate::error::{Error, Result};
use crate::known_hosts::{HostKey, HostKeyCheck, KnownHosts};
use crate::proxy::{self, Proxy};
use crate::x11::InboundGate;
use russh::client::{self, AuthResult, DisconnectReason, KeyboardInteractiveAuthResponse};
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::ssh_key::{Algorithm, EcdsaCurve, HashAlg, PrivateKey};
use russh::keys::{PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{AgentAuthError, MethodKind, MethodSet, Preferred, Signer};
use std::borrow::Cow;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::runtime::Handle as Runtime;
use tokio::sync::watch;
use tokio::time::Instant;
use zeroize::Zeroizing;

/// Upper bound on keyboard-interactive rounds in one attempt (a hostile server could otherwise ask forever).
const MAX_KBD_ROUNDS: usize = 16;
/// Private key files larger than this are not keys.
const MAX_KEY_FILE_BYTES: u64 = 1024 * 1024;
/// Server banners are kept up to this size.
const MAX_BANNER_BYTES: usize = 8 * 1024;

pub(crate) type SshHandle = client::Handle<ClientHandler>;

/// Algorithms negotiated for a hop (for the identity strip and diagnostics).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Negotiated {
    pub kex: String,
    pub host_key: String,
    pub cipher: String,
    /// The MAC in use, or [`IMPLICIT_MAC`] when the cipher is an AEAD (chacha20-poly1305, AES-GCM): their integrity
    /// comes from the cipher, and the MAC name negotiated alongside is not used.
    pub mac: String,
    /// The server's SSH identification line (`SSH-2.0-OpenSSH_9.6`), printable ASCII only, at most 255 bytes
    /// (server-chosen text: for display and coarse decisions such as "Windows OpenSSH", never trusted further).
    pub server_id: String,
}

/// [`Negotiated::mac`] for AEAD ciphers, as OpenSSH prints it (`ssh -v`: "MAC: <implicit>").
pub const IMPLICIT_MAC: &str = "<implicit>";

/// What MAC protects the traffic, given the negotiated cipher and MAC names. Public interop 2026-11-28: with
/// chacha20-poly1305 the engine used to report the unused negotiated `hmac-sha2-256-etm@openssh.com`.
fn mac_in_use(cipher: &russh::cipher::Name, mac: &str) -> String {
    let aead = [
        russh::cipher::CHACHA20_POLY1305,
        russh::cipher::AES_256_GCM,
        russh::cipher::AES_128_GCM,
    ];
    if aead.contains(cipher) {
        IMPLICIT_MAC.to_string()
    } else {
        mac.to_string()
    }
}

/// What is known about one hop after it connected.
#[derive(Debug, Clone)]
pub struct HopInfo {
    pub label: HopLabel,
    pub host_key: HostKey,
    pub host_key_status: HostKeyStatus,
    /// Pre-authentication banner, if the server sent one (server-chosen text). Also delivered as [`Notice::Banner`].
    pub banner: Option<Unverified>,
    pub negotiated: Option<Negotiated>,
    /// The method that completed authentication: `none` (the server required nothing), `publickey`, `password` or
    /// `keyboard-interactive`.
    pub authenticated_with: &'static str,
    /// Legacy algorithms used on this hop because its [`crate::LegacyAlgorithms`] allowed them (never silent).
    pub legacy_used: Vec<String>,
    /// The address the TCP connection went to, for the first hop. `None` for a hop reached through a jump host (the
    /// jump host resolves the name, so this side never learns the address).
    pub peer_addr: Option<std::net::SocketAddr>,
}

// ---------------------------------------------------------------------------------------------------------------------
// Prompt gate: lets timeouts exclude the time a human spends answering (broker prompts, agent touch/confirm).

#[derive(Clone)]
pub(crate) struct PromptGate(Arc<watch::Sender<bool>>);

struct Paused<'a>(&'a watch::Sender<bool>);
impl Drop for Paused<'_> {
    fn drop(&mut self) {
        self.0.send_replace(false);
    }
}

impl PromptGate {
    fn new() -> PromptGate {
        PromptGate(Arc::new(watch::channel(false).0))
    }

    fn pause(&self) -> Paused<'_> {
        self.0.send_replace(true);
        Paused(&self.0)
    }

    async fn ask(&self, broker: &dyn DynBroker, prompt: Prompt) -> Answer {
        let _paused = self.pause();
        broker.prompt_dyn(prompt).await
    }

    /// Runs `fut` with a timeout that is paused while a prompt is open and restarts when it closes.
    async fn timeout<F: Future>(&self, limit: Duration, fut: F) -> Option<F::Output> {
        let mut rx = self.0.subscribe();
        tokio::pin!(fut);
        let mut deadline = Instant::now() + limit;
        loop {
            let prompting = *rx.borrow_and_update();
            tokio::select! {
                out = &mut fut => return Some(out),
                _ = tokio::time::sleep_until(deadline), if !prompting => return None,
                changed = rx.changed() => {
                    if changed.is_err() {
                        // Cannot happen while `self` holds the sender; never spin.
                        return Some(fut.await);
                    }
                    deadline = Instant::now() + limit;
                }
            }
        }
    }
}

/// Set to the reason when any hop's transport ends (M8). First writer wins.
pub(crate) type ClosedTx = Arc<watch::Sender<Option<String>>>;

fn mark_closed(tx: &ClosedTx, reason: String) {
    tx.send_if_modified(|v| {
        if v.is_none() {
            *v = Some(reason);
            true
        } else {
            false
        }
    });
}

/// Flips to true when the `connect()` future is dropped, so a host-key prompt running inside russh's session task
/// resolves as Cancel instead of keeping the socket open (B4).
struct CancelOnDrop(watch::Sender<bool>);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.send_replace(true);
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// russh handler: host-key verification, banner, negotiated names, closure.

#[derive(Default)]
struct HopShared {
    host_key: Option<(HostKey, HostKeyStatus)>,
    refusal: Option<Error>,
    banner: Option<Unverified>,
    negotiated: Option<Negotiated>,
}

pub(crate) struct ClientHandler {
    label: HopLabel,
    broker: Arc<dyn DynBroker>,
    known: Arc<KnownHosts>,
    gate: PromptGate,
    shared: Arc<Mutex<HopShared>>,
    cancelled: watch::Receiver<bool>,
    closed: ClosedTx,
    /// This hop's session task has ended (set when russh drops the handler).
    ended: watch::Sender<bool>,
    /// The target hop's inbound-channel gate (X11 grants). Jump hops have none and refuse every server-opened channel.
    inbound: Option<Arc<InboundGate>>,
}

impl ClientHandler {
    fn refuse(&self, e: Error) {
        if let Ok(mut s) = self.shared.lock() {
            s.refusal = Some(e);
        }
    }
}

impl Drop for ClientHandler {
    fn drop(&mut self) {
        // The handler lives in russh's session task: dropping it means the transport ended.
        mark_closed(&self.closed, format!("{}: connection closed", self.label));
        self.ended.send_replace(true);
    }
}

/// Server-opened channels are refused unless we asked for them (X11_R1 M2). russh's defaults accept them all.
fn refuse(reply: client::ChannelOpenHandle) -> impl Future<Output = ()> + Send {
    reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
}

impl client::Handler for ClientHandler {
    type Error = russh::Error;

    // Every server-initiated channel: never an error (that would end the transport), never a wait (X11_R1 M3).

    async fn server_channel_open_x11(
        &mut self,
        channel: russh::Channel<client::Msg>,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        match self.inbound.as_ref().map(|g| g.admit_x11()) {
            Some(Ok(grant)) => {
                reply.accept().await;
                #[cfg(feature = "test-fixture")]
                if grant.close_in_handler {
                    let _ = channel.close().await;
                    return Ok(());
                }
                grant.spawn(channel);
            }
            Some(Err(_)) | None => refuse(reply).await,
        }
        Ok(())
    }

    async fn server_channel_open_session(
        &mut self,
        _channel: russh::Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        refuse(reply).await;
        Ok(())
    }

    async fn server_channel_open_direct_tcpip(
        &mut self,
        _channel: russh::Channel<client::Msg>,
        _host_to_connect: &str,
        _port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        refuse(reply).await;
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        _channel: russh::Channel<client::Msg>,
        _connected_address: &str,
        _connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        refuse(reply).await;
        Ok(())
    }

    async fn server_channel_open_direct_streamlocal(
        &mut self,
        _channel: russh::Channel<client::Msg>,
        _socket_path: &str,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        refuse(reply).await;
        Ok(())
    }

    async fn server_channel_open_forwarded_streamlocal(
        &mut self,
        _channel: russh::Channel<client::Msg>,
        _socket_path: &str,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        refuse(reply).await;
        Ok(())
    }

    async fn server_channel_open_agent_forward(
        &mut self,
        _channel: russh::Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        refuse(reply).await;
        Ok(())
    }

    async fn should_accept_unknown_server_channel(
        &mut self,
        _id: russh::ChannelId,
        _channel_type: &str,
    ) -> bool {
        false
    }

    async fn server_channel_open_unknown(
        &mut self,
        _channel: russh::Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        refuse(reply).await;
        Ok(())
    }

    async fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        let text = Unverified::banner(banner, MAX_BANNER_BYTES);
        self.broker
            .notice_dyn(&self.label, Notice::Banner(text.clone()));
        if let Ok(mut s) = self.shared.lock() {
            s.banner = Some(text);
        }
        Ok(())
    }

    async fn kex_done(
        &mut self,
        _shared_secret: Option<&[u8]>,
        names: &russh::Names,
        session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        let server_id: String = session
            .remote_sshid()
            .iter()
            .take(255)
            .filter(|b| b.is_ascii_graphic() || **b == b' ')
            .map(|&b| b as char)
            .collect();
        if let Ok(mut s) = self.shared.lock() {
            s.negotiated = Some(Negotiated {
                server_id,
                kex: names.kex.as_ref().to_string(),
                host_key: names.key.as_str().to_string(),
                cipher: names.cipher.as_ref().to_string(),
                mac: mac_in_use(&names.cipher, names.client_mac.as_ref()),
            });
        }
        Ok(())
    }

    async fn disconnected(
        &mut self,
        reason: DisconnectReason<Self::Error>,
    ) -> std::result::Result<(), Self::Error> {
        match reason {
            DisconnectReason::ReceivedDisconnect(info) => {
                mark_closed(
                    &self.closed,
                    format!(
                        "{}: server disconnected: {}",
                        self.label,
                        Unverified::line(&info.message).as_str()
                    ),
                );
                Ok(())
            }
            DisconnectReason::Error(e) => {
                mark_closed(&self.closed, format!("{}: {e}", self.label));
                Err(e)
            }
        }
    }

    async fn check_server_key(
        &mut self,
        presented: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        let key = match presented {
            PublicKeyOrCertificate::PublicKey { key, .. } => HostKey::new(key.clone()),
            PublicKeyOrCertificate::Certificate(cert) => {
                // We never advertise certificate host-key algorithms, so this is unexpected; refuse rather than guess.
                let fp = HostKey::new(russh::keys::PublicKey::new(cert.public_key().clone(), ""))
                    .fingerprint();
                self.refuse(Error::HostKeyUnsupported {
                    hop: self.label.clone().into(),
                    fingerprint: fp,
                    reason: "the server presented a host certificate, which is not supported yet",
                });
                return Ok(false);
            }
        };
        let hop: Box<HopLabel> = Box::new(self.label.clone());
        match self.known.check(&hop.host, hop.port, &key) {
            HostKeyCheck::Known => {
                if let Ok(mut s) = self.shared.lock() {
                    s.host_key = Some((key, HostKeyStatus::Known));
                }
                Ok(true)
            }
            HostKeyCheck::Unknown(fingerprint) => {
                let prompt = Prompt {
                    hop: (*hop).clone(),
                    kind: PromptKind::HostKey {
                        algorithm: key.algorithm(),
                        fingerprint: fingerprint.clone(),
                    },
                    attempt: 1,
                    host_key: key.clone(),
                    host_key_status: None,
                    host_key_first_use: false,
                    after_partial_success: false,
                };
                let mut cancelled = self.cancelled.clone();
                let answer = tokio::select! {
                    a = self.gate.ask(&*self.broker, prompt) => a,
                    _ = cancelled.wait_for(|c| *c) => Answer::Cancel,
                };
                match answer {
                    Answer::AcceptHostKey => {
                        if let Ok(mut s) = self.shared.lock() {
                            s.host_key = Some((key, HostKeyStatus::AcceptedFirstUse));
                        }
                        Ok(true)
                    }
                    Answer::Cancel => {
                        self.refuse(Error::Cancelled { hop });
                        Ok(false)
                    }
                    _ => {
                        self.refuse(Error::HostKeyNotAccepted { hop, fingerprint });
                        Ok(false)
                    }
                }
            }
            HostKeyCheck::Changed {
                expected,
                got,
                line,
            } => {
                self.refuse(Error::HostKeyChanged {
                    hop,
                    expected,
                    got,
                    line,
                });
                Ok(false)
            }
            HostKeyCheck::Revoked(fingerprint) => {
                self.refuse(Error::HostKeyRevoked { hop, fingerprint });
                Ok(false)
            }
            HostKeyCheck::CertAuthorityUnsupported(fingerprint) => {
                self.refuse(Error::HostKeyUnsupported {
                    hop,
                    fingerprint,
                    reason: "known_hosts trusts a @cert-authority for this host, and host certificates are not supported yet",
                });
                Ok(false)
            }
            HostKeyCheck::Unverifiable { got, line, reason } => {
                self.refuse(Error::HostKeyUnverifiable {
                    hop,
                    got,
                    line,
                    reason,
                });
                Ok(false)
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Algorithm preferences.

/// Host-key algorithms we offer: russh's defaults minus SHA-1 `ssh-rsa` (legacy, opt-in only: SSH-015).
const HOST_KEY_ALGS: &[Algorithm] = &[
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

/// Puts algorithms we already have keys for first, so a genuine server presents a key we can compare (as OpenSSH does).
pub(crate) fn host_key_preference(known: &[Algorithm]) -> Vec<Algorithm> {
    let is_known = |a: &Algorithm| {
        known.iter().any(|k| match (k, a) {
            (Algorithm::Rsa { .. }, Algorithm::Rsa { .. }) => true,
            _ => k == a,
        })
    };
    let mut out: Vec<Algorithm> = HOST_KEY_ALGS
        .iter()
        .filter(|a| is_known(a))
        .cloned()
        .collect();
    out.extend(HOST_KEY_ALGS.iter().filter(|a| !is_known(a)).cloned());
    out
}

/// russh's safe KEX list plus the NIST ECDH groups (modern, needed by many devices and FIPS hosts: F22), before the
/// extension pseudo-algorithms.
fn kex_preference() -> Vec<russh::kex::Name> {
    let mut kex: Vec<russh::kex::Name> = Preferred::DEFAULT.kex.to_vec();
    let at = kex
        .iter()
        .position(|n| {
            let s: &str = n.as_ref();
            s.starts_with("ext-info") || s.starts_with("kex-strict")
        })
        .unwrap_or(kex.len());
    for (i, n) in [
        russh::kex::ECDH_SHA2_NISTP256,
        russh::kex::ECDH_SHA2_NISTP384,
        russh::kex::ECDH_SHA2_NISTP521,
    ]
    .into_iter()
    .enumerate()
    {
        if !kex.contains(&n) {
            kex.insert(at + i, n);
        }
    }
    kex
}

#[cfg(feature = "test-fixture")]
fn consumer_window(cfg: &ConnectConfig) -> bool {
    !cfg.test_receipt_window
}

#[cfg(not(feature = "test-fixture"))]
fn consumer_window(_: &ConnectConfig) -> bool {
    true
}

fn russh_config(cfg: &ConnectConfig, known_algs: &[Algorithm]) -> Arc<client::Config> {
    let preferred = Preferred {
        kex: Cow::Owned(kex_preference()),
        key: Cow::Owned(host_key_preference(known_algs)),
        // No compression unless asked for (F22).
        compression: Cow::Borrowed(&[russh::compression::NONE]),
        ..Preferred::DEFAULT
    };
    Arc::new(client::Config {
        client_id: russh::SshId::Standard(Cow::Borrowed("SSH-2.0-MyXterm")),
        preferred,
        inactivity_timeout: None,
        keepalive_interval: cfg.keepalive.map(|k| k.interval),
        keepalive_max: cfg.keepalive.map(|k| k.max_missed).unwrap_or(3),
        channel_buffer_size: cfg.channel_buffer.max(1),
        nodelay: true,
        // F-COR-1: every channel's window re-opens only when our consumer takes the data (crate::channel).
        window_size: crate::channel::WINDOW,
        consumer_window_adjust: consumer_window(cfg),
        ..Default::default()
    })
}

// ---------------------------------------------------------------------------------------------------------------------
// Connecting.

pub(crate) struct ConnectedHop {
    pub handle: SshHandle,
    pub info: HopInfo,
    pub ended: watch::Receiver<bool>,
}

pub(crate) async fn connect_chain(
    cfg: &ConnectConfig,
    broker: Arc<dyn DynBroker>,
    rt: &Runtime,
    closed: ClosedTx,
    gate: Arc<InboundGate>,
) -> Result<Vec<ConnectedHop>> {
    cfg.validate().map_err(Error::Config)?;
    let hops: Vec<&HopConfig> = cfg.hops().collect();
    let count = hops.len();
    let labels: Vec<HopLabel> = hops
        .iter()
        .enumerate()
        .map(|(index, h)| HopLabel {
            index,
            count,
            host: h.host.clone(),
            port: h.port,
            user: h.user.clone(),
        })
        .collect();
    // File I/O off the executor (M7): known_hosts may be large or on a network home directory.
    let paths = cfg.known_hosts.clone();
    let loaded = tokio::task::spawn_blocking(move || KnownHosts::load(&paths))
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))
        .and_then(|r| r);
    let known = Arc::new(loaded.map_err(|source| Error::KnownHosts {
        hop: labels[0].clone().into(),
        source,
    })?);

    let (cancel_tx, cancel_rx) = watch::channel(false);
    let _cancel = CancelOnDrop(cancel_tx);
    let mut done: Vec<ConnectedHop> = Vec::with_capacity(count);
    for (i, hop_cfg) in hops.iter().enumerate() {
        let ctx = HopCtx {
            cfg,
            hop_cfg,
            label: labels[i].clone(),
            broker: broker.clone(),
            known: known.clone(),
            rt,
            cancelled: cancel_rx.clone(),
            closed: closed.clone(),
            gate: (i + 1 == count).then(|| gate.clone()),
        };
        let prev = done.last().map(|c| &c.handle);
        match connect_hop(ctx, prev).await {
            Ok(h) => done.push(h),
            Err(e) => {
                // Tear down the hops already up, innermost first; their sockets close with their session tasks.
                for c in done.into_iter().rev() {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(2),
                        c.handle
                            .disconnect(russh::Disconnect::ByApplication, "", "en"),
                    )
                    .await;
                }
                return Err(e);
            }
        }
    }
    Ok(done)
}

struct HopCtx<'a> {
    cfg: &'a ConnectConfig,
    hop_cfg: &'a HopConfig,
    label: HopLabel,
    broker: Arc<dyn DynBroker>,
    known: Arc<KnownHosts>,
    rt: &'a Runtime,
    cancelled: watch::Receiver<bool>,
    closed: ClosedTx,
    gate: Option<Arc<InboundGate>>,
}

async fn connect_hop(ctx: HopCtx<'_>, prev: Option<&SshHandle>) -> Result<ConnectedHop> {
    let HopCtx {
        cfg,
        hop_cfg,
        label,
        broker,
        known,
        rt,
        cancelled,
        closed,
        gate: inbound,
    } = ctx;
    let gate = PromptGate::new();
    let shared = Arc::new(Mutex::new(HopShared::default()));
    let (ended_tx, ended) = watch::channel(false);
    let handler = ClientHandler {
        label: label.clone(),
        broker: broker.clone(),
        known: known.clone(),
        gate: gate.clone(),
        shared: shared.clone(),
        cancelled,
        closed,
        ended: ended_tx,
        inbound,
    };
    let rcfg = russh_config(cfg, &known.known_algorithms(&hop_cfg.host, hop_cfg.port));
    let phase = |p: ConnectPhase| broker.notice_dyn(&label, Notice::Phase(p));
    phase(ConnectPhase::Connecting);

    // Only a direct TCP connection has a meaningful peer address; via a proxy it stays None.
    let mut peer_addr = None;
    let handshake = match (prev, &cfg.proxy) {
        (None, Some(Proxy::Server(p))) => {
            let what = format!("{} {}:{}", p.kind.name(), p.host, p.port);
            let tcp = proxy::connect_via(p, &hop_cfg.host, hop_cfg.port, cfg.timeout)
                .await
                .map_err(|e| Error::Proxy {
                    hop: label.clone().into(),
                    proxy: what,
                    message: e.to_string(),
                })?;
            phase(ConnectPhase::KeyExchange);
            gate.timeout(cfg.timeout, client::connect_stream(rcfg, tcp, handler))
                .await
        }
        (None, Some(Proxy::Command(argv))) => {
            let proxy_err = |message: String| Error::Proxy {
                hop: label.clone().into(),
                proxy: "command".into(),
                message,
            };
            let argv = proxy::expand_command(argv, &hop_cfg.host, hop_cfg.port, &hop_cfg.user)
                .map_err(proxy_err)?;
            let child = proxy::ChildStream::spawn(&argv)
                .map_err(|e| proxy_err(format!("can't start {:?}: {e}", argv[0])))?;
            phase(ConnectPhase::KeyExchange);
            // The child lives inside russh's session task: when the transport ends, the stream is dropped and the
            // child killed (REG-057).
            gate.timeout(cfg.timeout, client::connect_stream(rcfg, child, handler))
                .await
        }
        (None, None) => {
            let tcp = tokio::time::timeout(
                cfg.timeout,
                tokio::net::TcpStream::connect((hop_cfg.host.as_str(), hop_cfg.port)),
            )
            .await
            .map_err(|_| Error::Timeout {
                hop: label.clone().into(),
                phase: "TCP connect",
                timeout: cfg.timeout,
            })?
            .map_err(|source| Error::Network {
                hop: label.clone().into(),
                source,
            })?;
            let _ = tcp.set_nodelay(true);
            peer_addr = tcp.peer_addr().ok();
            phase(ConnectPhase::KeyExchange);
            gate.timeout(cfg.timeout, client::connect_stream(rcfg, tcp, handler))
                .await
        }
        (Some(outer), _) => {
            let ch = tokio::time::timeout(
                cfg.timeout,
                outer.channel_open_direct_tcpip(
                    hop_cfg.host.clone(),
                    u32::from(hop_cfg.port),
                    "127.0.0.1",
                    0,
                ),
            )
            .await
            .map_err(|_| Error::Timeout {
                hop: label.clone().into(),
                phase: "jump channel open",
                timeout: cfg.timeout,
            })?
            .map_err(|e| Error::JumpRefused {
                hop: label.clone().into(),
                to: format!("{}:{}", hop_cfg.host, hop_cfg.port),
                reason: e.to_string(),
            })?;
            // Pumped, so a slow inner hop can never stall the outer transport (B1).
            let stream = ChannelStream::new(ch, crate::channel::Limits::of(cfg), rt);
            phase(ConnectPhase::KeyExchange);
            gate.timeout(cfg.timeout, client::connect_stream(rcfg, stream, handler))
                .await
        }
    };

    let take_refusal = || shared.lock().ok().and_then(|mut s| s.refusal.take());
    let mut handle = match handshake {
        None => {
            return Err(Error::Timeout {
                hop: label.into(),
                phase: "key exchange",
                timeout: cfg.timeout,
            });
        }
        Some(Err(source)) => {
            return Err(take_refusal().unwrap_or(Error::Protocol {
                hop: label.into(),
                message: source.to_string(),
            }));
        }
        Some(Ok(h)) => h,
    };

    let (host_key, host_key_status) = shared
        .lock()
        .ok()
        .and_then(|s| s.host_key.clone())
        .ok_or_else(|| Error::Protocol {
            hop: label.clone().into(),
            message: "host key was not verified".into(),
        })?;

    phase(ConnectPhase::Authenticating);
    let mut asker = Asker {
        label: label.clone(),
        broker: broker.clone(),
        gate: gate.clone(),
        host_key: host_key.clone(),
        host_key_status,
        counts: HashMap::new(),
        after_partial_success: false,
    };
    let auth = gate
        .timeout(
            cfg.timeout,
            authenticate(&mut handle, cfg, hop_cfg, &mut asker),
        )
        .await;
    let fail = |e: Error| async {
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            handle.disconnect(russh::Disconnect::ByApplication, "", "en"),
        )
        .await;
        Err(e)
    };
    let done = match auth {
        None => {
            return fail(Error::Timeout {
                hop: label.into(),
                phase: "authentication",
                timeout: cfg.timeout,
            })
            .await;
        }
        Some(Err(e)) => return fail(e).await,
        Some(Ok(d)) => d,
    };
    broker.notice_dyn(&label, Notice::Phase(ConnectPhase::Authenticated));

    let (banner, negotiated) = shared
        .lock()
        .ok()
        .map(|mut s| (s.banner.take(), s.negotiated.take()))
        .unwrap_or_default();
    Ok(ConnectedHop {
        handle,
        ended,
        info: HopInfo {
            label,
            host_key,
            host_key_status,
            banner,
            negotiated,
            authenticated_with: done.method,
            legacy_used: done.legacy_used,
            peer_addr,
        },
    })
}

// ---------------------------------------------------------------------------------------------------------------------
// Authentication.

struct Asker {
    label: HopLabel,
    broker: Arc<dyn DynBroker>,
    gate: PromptGate,
    host_key: HostKey,
    host_key_status: HostKeyStatus,
    /// Attempts per (kind, key path): enforces "at most once per kind per connection" unless the broker opted in.
    counts: HashMap<(PromptKindTag, Option<PathBuf>), u32>,
    /// A method on this hop already returned partial success: what is asked now is a further factor.
    after_partial_success: bool,
}

impl Asker {
    fn ledger_key(kind: &PromptKind) -> (PromptKindTag, Option<PathBuf>) {
        let path = match kind {
            PromptKind::KeyPassphrase { path, .. } => Some(path.clone()),
            _ => None,
        };
        (kind.tag(), path)
    }

    /// Asks the broker. `new_attempt` must be true for the first prompt of every attempt (and only then); later
    /// keyboard-interactive rounds of the same attempt pass false.
    async fn ask(&mut self, kind: PromptKind, new_attempt: bool) -> Answer {
        let key = Self::ledger_key(&kind);
        let n = self.counts.entry(key).or_insert(0);
        if new_attempt {
            *n += 1;
        }
        if *n == 0 || *n > MAX_ATTEMPTS {
            return Answer::Cancel;
        }
        let prompt = Prompt {
            hop: self.label.clone(),
            kind,
            attempt: *n,
            host_key: self.host_key.clone(),
            host_key_status: Some(self.host_key_status),
            host_key_first_use: self.host_key_status == HostKeyStatus::AcceptedFirstUse,
            after_partial_success: self.after_partial_success,
        };
        self.gate.ask(&*self.broker, prompt).await
    }

    /// After a rejected answer: may we ask this kind again?
    fn may_retry(&self, tag: PromptKindTag, path: Option<&Path>) -> bool {
        let n = self
            .counts
            .get(&(tag, path.map(Path::to_path_buf)))
            .copied()
            .unwrap_or(0);
        n < MAX_ATTEMPTS && self.broker.allow_retry_dyn(&self.label, tag, n)
    }

    fn outcome(&self, tag: PromptKindTag, outcome: AuthOutcome) {
        self.broker.outcome_dyn(&self.label, tag, outcome);
    }

    fn notice(&self, notice: Notice) {
        self.broker.notice_dyn(&self.label, notice);
    }
}

struct AuthState {
    remaining: MethodSet,
    /// What the server offered before the first attempt (for the error: after a failure it may offer nothing more).
    offered: MethodSet,
    tried: Vec<String>,
    /// Public-key offers left on this hop (agent identities, key files and certificates share it: M6).
    key_offers_left: usize,
    legacy_used: Vec<String>,
}

impl AuthState {
    fn offers(&self, m: MethodKind) -> bool {
        self.remaining.contains(&m)
    }

    fn can_offer_key(&self) -> bool {
        self.key_offers_left > 0 && self.offers(MethodKind::PublicKey)
    }

    fn take_key_offer(&mut self) {
        self.key_offers_left = self.key_offers_left.saturating_sub(1);
    }

    /// Records a failed attempt: the server's updated list of acceptable methods.
    fn failed(&mut self, remaining: MethodSet) {
        self.remaining = remaining;
    }
}

enum Step {
    Done,
    Continue,
}

struct AuthDone {
    method: &'static str,
    legacy_used: Vec<String>,
}

fn outcome_of(r: &AuthResult) -> AuthOutcome {
    match r {
        AuthResult::Success => AuthOutcome::Accepted,
        AuthResult::Failure {
            partial_success: true,
            ..
        } => AuthOutcome::PartialSuccess,
        AuthResult::Failure { .. } => AuthOutcome::Rejected,
    }
}

fn method_names(m: &MethodSet) -> String {
    let names: Vec<&str> = m.iter().map(<&str>::from).collect();
    if names.is_empty() {
        "nothing".into()
    } else {
        names.join(", ")
    }
}

fn protocol(label: &HopLabel) -> impl Fn(russh::Error) -> Error + '_ {
    move |source| Error::Protocol {
        hop: label.clone().into(),
        message: source.to_string(),
    }
}

async fn authenticate(
    handle: &mut SshHandle,
    cfg: &ConnectConfig,
    hop: &HopConfig,
    asker: &mut Asker,
) -> Result<AuthDone> {
    let label = asker.label.clone();
    let user = hop.user.clone();
    let mut st = match handle
        .authenticate_none(user.clone())
        .await
        .map_err(protocol(&label))?
    {
        AuthResult::Success => {
            return Ok(AuthDone {
                method: "none",
                legacy_used: Vec::new(),
            });
        }
        AuthResult::Failure {
            remaining_methods, ..
        } => AuthState {
            offered: remaining_methods.clone(),
            remaining: remaining_methods,
            tried: Vec::new(),
            key_offers_left: cfg.max_key_offers,
            legacy_used: Vec::new(),
        },
    };
    let done = |method: &'static str, st: AuthState| {
        Ok(AuthDone {
            method,
            legacy_used: st.legacy_used,
        })
    };

    if hop.methods.agent
        && st.can_offer_key()
        && let Step::Done = auth_agent(handle, cfg, hop, asker, &mut st).await?
    {
        return done("publickey", st);
    }
    if hop.methods.key_files {
        let configured = hop.identity_files.iter().map(|p| (p, true));
        let defaults = hop
            .default_identity_files
            .iter()
            .filter(|p| !hop.identity_files.contains(p))
            .map(|p| (p, false));
        for (path, explicit) in configured.chain(defaults) {
            if !st.can_offer_key() {
                break;
            }
            if let Step::Done = auth_key_file(handle, hop, path, explicit, asker, &mut st).await? {
                return done("publickey", st);
            }
        }
    }
    if hop.methods.password
        && st.offers(MethodKind::Password)
        && let Step::Done = auth_password(handle, &user, asker, &mut st).await?
    {
        return done("password", st);
    }
    if hop.methods.keyboard_interactive
        && st.offers(MethodKind::KeyboardInteractive)
        && let Step::Done = auth_kbd(handle, &user, asker, &mut st).await?
    {
        return done("keyboard-interactive", st);
    }
    Err(Error::AuthFailed {
        hop: label.into(),
        tried: if st.tried.is_empty() {
            "nothing usable".into()
        } else {
            st.tried.join(", ")
        },
        remaining: remaining_text(&st),
    })
}

/// "server accepts: …" for the error. A server that answers a failed attempt with an empty list ends the sign-in;
/// saying what it offered at first tells a wrong password from a method this client didn't try (issue #208).
fn remaining_text(st: &AuthState) -> String {
    let now = method_names(&st.remaining);
    if st.remaining.is_empty() && !st.offered.is_empty() {
        format!(
            "nothing more; it first offered {}",
            method_names(&st.offered)
        )
    } else {
        now
    }
}

type DynAgent = AgentClient<Box<dyn AgentStream + Send + Unpin + 'static>>;

/// Connects to the configured agent. Returns the client and a short name of which agent answered.
async fn agent_client(src: &AgentSource) -> Option<(DynAgent, &'static str)> {
    match src {
        AgentSource::Disabled => None,
        #[cfg(unix)]
        AgentSource::Env => {
            let path = std::env::var_os("SSH_AUTH_SOCK")?;
            AgentClient::connect_uds(path)
                .await
                .ok()
                .map(|a| (a.dynamic(), "ssh-agent"))
        }
        #[cfg(unix)]
        AgentSource::Path(p) => AgentClient::connect_uds(p)
            .await
            .ok()
            .map(|a| (a.dynamic(), "ssh-agent")),
        #[cfg(windows)]
        AgentSource::Env => {
            // Several Windows agents (1Password, gpg-agent bridges) publish their pipe in SSH_AUTH_SOCK.
            if let Some(p) = std::env::var_os("SSH_AUTH_SOCK")
                && let Ok(a) = AgentClient::connect_named_pipe(p).await
            {
                return Some((a.dynamic(), "SSH_AUTH_SOCK pipe"));
            }
            if let Ok(a) = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await {
                return Some((a.dynamic(), "Windows OpenSSH agent"));
            }
            AgentClient::connect_pageant()
                .await
                .ok()
                .map(|a| (a.dynamic(), "Pageant"))
        }
        #[cfg(windows)]
        AgentSource::Path(p) => AgentClient::connect_named_pipe(p)
            .await
            .ok()
            .map(|a| (a.dynamic(), "agent pipe")),
        #[cfg(not(any(unix, windows)))]
        _ => None,
    }
}

/// The identities an agent holds, for the key manager (SSH-014). Called only on an explicit user act: some agents
/// (1Password) show an unlock window when asked (KEY_MANAGER_R1 S6). Bounded by `timeout` and
/// [`crate::keys::MAX_AGENT_IDENTITIES`].
#[derive(Debug, Clone)]
pub struct AgentListing {
    /// Which agent answered (`ssh-agent`, `Windows OpenSSH agent`, `Pageant` …).
    pub agent: &'static str,
    /// Public facts only; certificates are listed by their certified key, with `certificate` set.
    pub identities: Vec<AgentKey>,
    /// The agent held more than the cap.
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct AgentKey {
    pub info: crate::keys::KeyInfo,
    pub certificate: bool,
}

/// Lists the agent's identities. `Ok(None)`: no agent is configured or reachable.
pub async fn agent_identities(
    src: &AgentSource,
    timeout: Duration,
) -> std::result::Result<Option<AgentListing>, String> {
    let Ok(conn) = tokio::time::timeout(timeout, agent_client(src)).await else {
        return Err("the agent did not answer in time".into());
    };
    let Some((mut agent, which)) = conn else {
        return Ok(None);
    };
    let ids = match tokio::time::timeout(timeout, agent.request_identities()).await {
        Ok(Ok(ids)) => ids,
        Ok(Err(e)) => return Err(format!("the agent refused to list keys ({e})")),
        Err(_) => return Err("the agent did not answer in time".into()),
    };
    let truncated = ids.len() > crate::keys::MAX_AGENT_IDENTITIES;
    let identities = ids
        .into_iter()
        .take(crate::keys::MAX_AGENT_IDENTITIES)
        .map(|id| match id {
            AgentIdentity::PublicKey { key, comment } => AgentKey {
                info: crate::keys::KeyInfo::from_public(&russh::keys::PublicKey::new(
                    key.key_data().clone(),
                    comment.as_str(),
                )),
                certificate: false,
            },
            AgentIdentity::Certificate {
                certificate,
                comment,
            } => AgentKey {
                info: crate::keys::KeyInfo::from_public(&russh::keys::PublicKey::new(
                    certificate.public_key().clone(),
                    comment.as_str(),
                )),
                certificate: true,
            },
        })
        .collect();
    Ok(Some(AgentListing {
        agent: which,
        identities,
        truncated,
    }))
}

/// How to sign with an RSA key, or why not (M9).
enum RsaSig {
    NotRsa,
    Hash(Option<HashAlg>),
    Sha1Refused,
}

async fn rsa_signature(handle: &SshHandle, alg: &Algorithm, hop: &HopConfig) -> RsaSig {
    if !matches!(alg, Algorithm::Rsa { .. }) {
        return RsaSig::NotRsa;
    }
    match handle.best_supported_rsa_hash().await {
        Ok(Some(Some(h))) => RsaSig::Hash(Some(h)),
        // The server lists only SHA-1 `ssh-rsa`: legacy, never silent.
        Ok(Some(None)) if hop.legacy.rsa_sha1_user_sig => RsaSig::Hash(None),
        Ok(Some(None)) => RsaSig::Sha1Refused,
        // No server-sig-algs: assume a modern server rather than fall back to SHA-1.
        _ => RsaSig::Hash(Some(HashAlg::Sha256)),
    }
}

/// Wraps the agent so a signature (which may wait for a touch or a confirmation dialog) pauses the auth timeout, is
/// announced to the broker, and has its own upper bound (M3).
struct AgentSigner<'a> {
    agent: &'a mut DynAgent,
    gate: &'a PromptGate,
    asker: &'a Asker,
    limit: Duration,
}

impl Signer for AgentSigner<'_> {
    type Error = AgentAuthError;

    #[allow(clippy::manual_async_fn)]
    fn auth_sign(
        &mut self,
        key: &AgentIdentity,
        hash_alg: Option<HashAlg>,
        to_sign: Vec<u8>,
    ) -> impl Future<Output = std::result::Result<Vec<u8>, Self::Error>> + Send {
        let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
        async move {
            self.asker.notice(Notice::AgentSigning { fingerprint });
            let out = {
                let _paused = self.gate.pause();
                tokio::time::timeout(self.limit, self.agent.auth_sign(key, hash_alg, to_sign)).await
            };
            self.asker.notice(Notice::AgentDone);
            match out {
                Ok(r) => r,
                Err(_) => Err(AgentAuthError::Key(russh::keys::Error::AgentFailure)),
            }
        }
    }
}

async fn auth_agent(
    handle: &mut SshHandle,
    cfg: &ConnectConfig,
    hop: &HopConfig,
    asker: &mut Asker,
    st: &mut AuthState,
) -> Result<Step> {
    // A hung agent is skipped, not allowed to fail the hop (M3).
    let Ok(Some((mut agent, which))) =
        tokio::time::timeout(cfg.agent_timeout, agent_client(&cfg.agent)).await
    else {
        return Ok(Step::Continue);
    };
    let ids = match tokio::time::timeout(cfg.agent_timeout, agent.request_identities()).await {
        Ok(Ok(ids)) => ids,
        _ => {
            st.tried.push(format!("agent ({which}, not answering)"));
            return Ok(Step::Continue);
        }
    };
    let fp = |id: &AgentIdentity| id.public_key().fingerprint(HashAlg::Sha256).to_string();
    // Named keys only, in the order given (M6); otherwise the agent's order.
    let ids: Vec<AgentIdentity> = if hop.identity_fingerprints.is_empty() {
        ids
    } else {
        let mut picked = Vec::new();
        for want in &hop.identity_fingerprints {
            if let Some(id) = ids.iter().find(|id| &fp(id) == want) {
                picked.push(id.clone());
            }
        }
        picked
    };
    if ids.is_empty() {
        return Ok(Step::Continue);
    }
    st.tried.push(format!("agent ({which})"));
    for id in ids {
        if !st.can_offer_key() {
            break;
        }
        let alg = id.public_key().algorithm();
        let hash = match rsa_signature(handle, &alg, hop).await {
            RsaSig::NotRsa => None,
            RsaSig::Hash(h) => {
                if h.is_none() {
                    st.legacy_used
                        .push(format!("SHA-1 RSA signature (agent key {})", fp(&id)));
                }
                h
            }
            RsaSig::Sha1Refused => {
                st.tried.push(format!(
                    "agent key {}: server accepts only SHA-1 RSA signatures (legacy opt-in needed)",
                    fp(&id)
                ));
                continue;
            }
        };
        st.take_key_offer();
        let mut signer = AgentSigner {
            agent: &mut agent,
            gate: &asker.gate,
            asker,
            limit: cfg.agent_sign_timeout,
        };
        let res = match id {
            AgentIdentity::PublicKey { key, .. } => {
                handle
                    .authenticate_publickey_with(hop.user.clone(), key, hash, &mut signer)
                    .await
            }
            AgentIdentity::Certificate { certificate, .. } => {
                handle
                    .authenticate_certificate_with(hop.user.clone(), certificate, hash, &mut signer)
                    .await
            }
        };
        match res {
            Ok(AuthResult::Success) => return Ok(Step::Done),
            Ok(AuthResult::Failure {
                remaining_methods,
                partial_success,
            }) => {
                st.failed(remaining_methods);
                if partial_success {
                    asker.after_partial_success = true;
                    break;
                }
            }
            // The agent declined to sign (locked, confirmation refused, key gone, timed out): next identity.
            Err(AgentAuthError::Key(_)) => continue,
            // The transport is gone: not the agent's fault, stop here.
            Err(AgentAuthError::Send(_)) => {
                return Err(Error::Protocol {
                    hop: asker.label.clone().into(),
                    message: "connection lost during public-key authentication".into(),
                });
            }
        }
    }
    Ok(Step::Continue)
}

fn read_key_file(path: &Path) -> std::io::Result<Zeroizing<String>> {
    // Regular files only, checked on the open handle, never blocking on a FIFO (KEY_MANAGER_R1 S2).
    let bytes = crate::keys::read_small_file(path, MAX_KEY_FILE_BYTES)?;
    std::str::from_utf8(&bytes)
        .map(|s| Zeroizing::new(s.to_string()))
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "not UTF-8"))
}

/// Key-passphrase KDFs (bcrypt-pbkdf) running at once on the blocking pool.
const KDF_PERMITS: usize = 4;

/// A counting semaphore for blocking threads (tokio's is async; the KDF runs on a blocking-pool thread).
struct KdfPermits {
    free: std::sync::Mutex<usize>,
    freed: std::sync::Condvar,
}

struct KdfPermit(&'static KdfPermits);

impl KdfPermits {
    fn lock_blocking(&'static self) -> KdfPermit {
        let mut free = self.free.lock().unwrap_or_else(|p| p.into_inner());
        while *free == 0 {
            free = self.freed.wait(free).unwrap_or_else(|p| p.into_inner());
        }
        *free -= 1;
        KdfPermit(self)
    }
}

impl Drop for KdfPermit {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap_or_else(|p| p.into_inner()) += 1;
        self.0.freed.notify_one();
    }
}

fn kdf_permits() -> &'static KdfPermits {
    static P: std::sync::OnceLock<KdfPermits> = std::sync::OnceLock::new();
    P.get_or_init(|| KdfPermits {
        free: std::sync::Mutex::new(KDF_PERMITS),
        freed: std::sync::Condvar::new(),
    })
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Why a key file couldn't be read, for the user: missing, or anything else (permissions, not a regular file, too large,
/// not text).
fn key_file_problem(e: &std::io::Error) -> KeyFileProblem {
    if e.kind() == std::io::ErrorKind::NotFound {
        KeyFileProblem::NotFound
    } else {
        KeyFileProblem::Unreadable
    }
}

/// `explicit`: the user configured this file (reported when it can't be read); otherwise it is one of OpenSSH's
/// default identities, skipped silently when missing or unreadable, as OpenSSH does.
async fn auth_key_file(
    handle: &mut SshHandle,
    hop: &HopConfig,
    path: &Path,
    explicit: bool,
    asker: &mut Asker,
    st: &mut AuthState,
) -> Result<Step> {
    let owned = path.to_path_buf();
    let text = match tokio::task::spawn_blocking(move || read_key_file(&owned)).await {
        Ok(Ok(text)) => text,
        failed => {
            if explicit {
                let problem = match &failed {
                    Ok(Err(e)) => key_file_problem(e),
                    _ => KeyFileProblem::Unreadable,
                };
                let name = display_name(path);
                st.tried.push(format!("key {name} ({})", problem.phrase()));
                asker.notice(Notice::KeyFileUnavailable { name, problem });
            }
            return Ok(Step::Continue);
        }
    };
    let text = Arc::new(text);
    let key: PrivateKey = match russh::keys::decode_secret_key(&text, None) {
        Ok(k) => k,
        Err(russh::keys::Error::KeyIsEncrypted) => {
            let fingerprint = PrivateKey::from_openssh(text.as_bytes())
                .ok()
                .map(|k| k.public_key().fingerprint(HashAlg::Sha256).to_string());
            loop {
                let kind = PromptKind::KeyPassphrase {
                    path: path.to_path_buf(),
                    fingerprint: fingerprint.clone(),
                };
                let pass = match asker.ask(kind, true).await {
                    Answer::Secret(s) => s,
                    Answer::SkipKey => {
                        st.tried
                            .push(format!("key {} (skipped)", display_name(path)));
                        return Ok(Step::Continue);
                    }
                    _ => {
                        return Err(Error::Cancelled {
                            hop: asker.label.clone().into(),
                        });
                    }
                };
                // bcrypt-pbkdf takes tens to hundreds of milliseconds (more with `-a 100`): never on a runtime
                // worker, which carries every other SSH tab (F-PERF-4). The blocking pool is capped where the
                // runtime is built.
                let (t, p) = (text.clone(), pass);
                let decoded = tokio::task::spawn_blocking(move || {
                    // At most KDF_PERMITS at once, so a burst of sign-ins can't take the whole blocking pool
                    // (FLOW_CONTROL_R2 M1). The permit is held for the KDF only.
                    let _permit = kdf_permits().lock_blocking();
                    let r = russh::keys::decode_secret_key(&t, Some(p.expose()));
                    drop(p);
                    r
                })
                .await;
                let Ok(decoded) = decoded else {
                    // The decrypting thread panicked: not a wrong passphrase, so nothing is reported as rejected.
                    return Err(Error::Protocol {
                        hop: asker.label.clone().into(),
                        message: format!("couldn't decrypt the key {}", display_name(path)),
                    });
                };
                match decoded {
                    Ok(k) => {
                        asker.outcome(PromptKindTag::KeyPassphrase, AuthOutcome::Accepted);
                        break k;
                    }
                    Err(_) => {
                        asker.outcome(PromptKindTag::KeyPassphrase, AuthOutcome::Rejected);
                        if asker.may_retry(PromptKindTag::KeyPassphrase, Some(path)) {
                            continue;
                        }
                        return Err(Error::WrongPassphrase {
                            hop: asker.label.clone().into(),
                            path: display_name(path),
                        });
                    }
                }
            }
        }
        Err(_) => {
            st.tried
                .push(format!("key {} (unsupported format)", display_name(path)));
            return Ok(Step::Continue);
        }
    };
    let key = Arc::new(key);
    let hash = match rsa_signature(handle, &key.algorithm(), hop).await {
        RsaSig::NotRsa => None,
        RsaSig::Hash(h) => {
            if h.is_none() {
                st.legacy_used
                    .push(format!("SHA-1 RSA signature (key {})", display_name(path)));
            }
            h
        }
        RsaSig::Sha1Refused => {
            st.tried.push(format!(
                "key {}: server accepts only SHA-1 RSA signatures (legacy opt-in needed)",
                display_name(path)
            ));
            return Ok(Step::Continue);
        }
    };
    st.tried.push(format!("key {}", display_name(path)));

    // `<key>-cert.pub` next to the key, as OpenSSH does.
    let mut cert_path = path.as_os_str().to_owned();
    cert_path.push("-cert.pub");
    if let Ok(cert) = russh::keys::load_openssh_certificate(&cert_path) {
        st.take_key_offer();
        match handle
            .authenticate_openssh_cert(hop.user.clone(), key.clone(), cert)
            .await
            .map_err(protocol(&asker.label))?
        {
            AuthResult::Success => return Ok(Step::Done),
            AuthResult::Failure {
                remaining_methods,
                partial_success,
            } => {
                st.failed(remaining_methods);
                asker.after_partial_success |= partial_success;
                if partial_success || !st.can_offer_key() {
                    return Ok(Step::Continue);
                }
            }
        }
    }

    st.take_key_offer();
    match handle
        .authenticate_publickey(hop.user.clone(), PrivateKeyWithHashAlg::new(key, hash))
        .await
        .map_err(protocol(&asker.label))?
    {
        AuthResult::Success => Ok(Step::Done),
        AuthResult::Failure {
            remaining_methods, ..
        } => {
            st.failed(remaining_methods);
            Ok(Step::Continue)
        }
    }
}

async fn auth_password(
    handle: &mut SshHandle,
    user: &str,
    asker: &mut Asker,
    st: &mut AuthState,
) -> Result<Step> {
    st.tried.push("password".into());
    loop {
        let secret = match asker.ask(PromptKind::Password, true).await {
            Answer::Secret(s) => s,
            _ => {
                return Err(Error::Cancelled {
                    hop: asker.label.clone().into(),
                });
            }
        };
        let res = handle
            .authenticate_password(user.to_string(), secret.expose().to_string())
            .await
            .map_err(protocol(&asker.label))?;
        drop(secret);
        asker.outcome(PromptKindTag::Password, outcome_of(&res));
        match res {
            AuthResult::Success => return Ok(Step::Done),
            AuthResult::Failure {
                remaining_methods,
                partial_success,
            } => {
                st.failed(remaining_methods);
                asker.after_partial_success |= partial_success;
                // Never re-send automatically; only a fresh answer, and only if the broker opted in.
                if partial_success
                    || !st.offers(MethodKind::Password)
                    || !asker.may_retry(PromptKindTag::Password, None)
                {
                    return Ok(Step::Continue);
                }
            }
        }
    }
}

async fn auth_kbd(
    handle: &mut SshHandle,
    user: &str,
    asker: &mut Asker,
    st: &mut AuthState,
) -> Result<Step> {
    st.tried.push("keyboard-interactive".into());
    loop {
        let mut resp = handle
            .authenticate_keyboard_interactive_start(user.to_string(), None)
            .await
            .map_err(protocol(&asker.label))?;
        // Counted once per attempt, at its first non-empty round, whatever empty rounds come before it (M1).
        let mut counted = false;
        let mut asked = false;
        let mut rounds = 0usize;
        let failed = loop {
            rounds += 1;
            if rounds > MAX_KBD_ROUNDS {
                return Err(Error::AuthFailed {
                    hop: asker.label.clone().into(),
                    tried: st.tried.join(", "),
                    remaining: "the server kept asking keyboard-interactive questions".into(),
                });
            }
            match resp {
                KeyboardInteractiveAuthResponse::Success => {
                    if asked {
                        asker.outcome(PromptKindTag::KeyboardInteractive, AuthOutcome::Accepted);
                    }
                    return Ok(Step::Done);
                }
                KeyboardInteractiveAuthResponse::Failure {
                    remaining_methods,
                    partial_success,
                } => break (remaining_methods, partial_success),
                KeyboardInteractiveAuthResponse::InfoRequest {
                    name,
                    instructions,
                    prompts,
                } => {
                    if prompts.len() > MAX_KBD_PROMPTS {
                        return Err(Error::AuthFailed {
                            hop: asker.label.clone().into(),
                            tried: st.tried.join(", "),
                            remaining: format!(
                                "the server asked {} questions in one round (limit {MAX_KBD_PROMPTS})",
                                prompts.len()
                            ),
                        });
                    }
                    let answers: Vec<String> = if prompts.is_empty() {
                        // An empty round needs no user input (OpenSSH answers it silently too).
                        Vec::new()
                    } else {
                        let kind = PromptKind::KeyboardInteractive {
                            name: Unverified::line(&name),
                            instructions: Unverified::new(&instructions),
                            prompts: prompts
                                .iter()
                                .map(|p| KbdPrompt {
                                    text: Unverified::line(&p.prompt),
                                    echo: p.echo,
                                })
                                .collect(),
                        };
                        let new_attempt = !counted;
                        counted = true;
                        asked = true;
                        match asker.ask(kind, new_attempt).await {
                            Answer::Responses(r) if r.len() == prompts.len() => {
                                r.iter().map(|s| s.expose().to_string()).collect()
                            }
                            _ => {
                                return Err(Error::Cancelled {
                                    hop: asker.label.clone().into(),
                                });
                            }
                        }
                    };
                    resp = handle
                        .authenticate_keyboard_interactive_respond(answers)
                        .await
                        .map_err(protocol(&asker.label))?;
                }
            }
        };
        let (remaining, partial) = failed;
        asker.after_partial_success |= partial;
        if asked {
            asker.outcome(
                PromptKindTag::KeyboardInteractive,
                if partial {
                    AuthOutcome::PartialSuccess
                } else {
                    AuthOutcome::Rejected
                },
            );
        }
        st.failed(remaining);
        // An attempt that never reached a question is not retried either: the loop must make progress.
        if !counted
            || partial
            || !st.offers(MethodKind::KeyboardInteractive)
            || !asker.may_retry(PromptKindTag::KeyboardInteractive, None)
        {
            return Ok(Step::Continue);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn post_quantum_key_exchange_is_offered_first() {
        // SSH-106: the hybrid ML-KEM-768 + X25519 exchange leads the list, so every server that supports it
        // (OpenSSH 9.9+) gets a post-quantum session; classic curves follow for older servers, and the extension
        // pseudo-algorithms stay last.
        let kex = super::kex_preference();
        let names: Vec<&str> = kex.iter().map(|n| n.as_ref()).collect();
        assert_eq!(names.first(), Some(&"mlkem768x25519-sha256"), "{names:?}");
        assert!(names.contains(&"curve25519-sha256"));
        assert!(
            names.contains(&"ecdh-sha2-nistp256"),
            "NIST curves for FIPS hosts and devices"
        );
        let first_ext = names
            .iter()
            .position(|n| n.starts_with("ext-info") || n.starts_with("kex-strict"))
            .expect("extension markers present");
        assert!(
            names[first_ext..]
                .iter()
                .all(|n| n.starts_with("ext-info") || n.starts_with("kex-strict"))
        );
        assert!(
            !names.iter().any(|n| n.contains("sha1")),
            "no SHA-1 key exchange by default"
        );
    }

    use super::*;

    #[test]
    fn empty_list_after_a_failure_names_what_the_server_first_offered() {
        let st = |remaining: &[MethodKind], offered: &[MethodKind]| AuthState {
            remaining: remaining.into(),
            offered: offered.into(),
            tried: vec!["password".into()],
            key_offers_left: 0,
            legacy_used: Vec::new(),
        };
        use MethodKind::{KeyboardInteractive as Kbd, Password};
        assert_eq!(
            remaining_text(&st(&[], &[Password, Kbd])),
            "nothing more; it first offered password, keyboard-interactive"
        );
        assert_eq!(
            remaining_text(&st(&[Kbd], &[Password, Kbd])),
            "keyboard-interactive"
        );
        assert_eq!(remaining_text(&st(&[], &[])), "nothing");
    }

    #[test]
    fn aead_ciphers_report_an_implicit_mac() {
        for c in [
            russh::cipher::CHACHA20_POLY1305,
            russh::cipher::AES_256_GCM,
            russh::cipher::AES_128_GCM,
        ] {
            assert_eq!(
                mac_in_use(&c, "hmac-sha2-256-etm@openssh.com"),
                IMPLICIT_MAC
            );
        }
        assert_eq!(
            mac_in_use(&russh::cipher::AES_256_CTR, "hmac-sha2-256-etm@openssh.com"),
            "hmac-sha2-256-etm@openssh.com"
        );
    }

    #[test]
    fn host_key_preference_puts_known_first_and_drops_sha1_rsa() {
        let def = host_key_preference(&[]);
        assert_eq!(def[0], Algorithm::Ed25519);
        assert!(!def.contains(&Algorithm::Rsa { hash: None }));
        let rsa_known = host_key_preference(&[Algorithm::Rsa { hash: None }]);
        assert_eq!(
            rsa_known[0],
            Algorithm::Rsa {
                hash: Some(HashAlg::Sha512)
            }
        );
        assert_eq!(rsa_known.len(), HOST_KEY_ALGS.len());
    }

    #[test]
    fn kex_list_adds_nist_ecdh_before_extensions() {
        let kex = kex_preference();
        let names: Vec<&str> = kex.iter().map(|n| n.as_ref()).collect();
        let ecdh = names
            .iter()
            .position(|n| *n == "ecdh-sha2-nistp256")
            .unwrap();
        let ext = names
            .iter()
            .position(|n| n.starts_with("ext-info"))
            .unwrap();
        assert!(ecdh < ext, "{names:?}");
        assert!(!names.iter().any(|n| n.contains("sha1")), "{names:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_pauses_while_prompting() {
        let gate = PromptGate::new();
        let g2 = gate.clone();
        // The work takes 10 s, 8 s of which are a "prompt"; the limit is 5 s. It must not time out.
        let work = async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let p = g2.pause();
            tokio::time::sleep(Duration::from_secs(8)).await;
            drop(p);
            tokio::time::sleep(Duration::from_secs(1)).await;
            42
        };
        assert_eq!(gate.timeout(Duration::from_secs(5), work).await, Some(42));
        // Without a prompt it does time out.
        let slow = tokio::time::sleep(Duration::from_secs(10));
        assert_eq!(gate.timeout(Duration::from_secs(5), slow).await, None);
    }
}
