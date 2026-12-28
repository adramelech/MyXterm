//! Connection setup: TCP or jump channel, key exchange with host-key verification, authentication through the broker.

use crate::broker::{
    Answer, AuthOutcome, ConnectPhase, DynBroker, HopLabel, HostKeyStatus, KbdPrompt,
    KeyFileProblem, MAX_ATTEMPTS, MAX_KBD_PROMPTS, Notice, Prompt, PromptKind, PromptKindTag,
    Unverified,
};
use crate::certs::{
    AuthorityGap, CertFileProblem, CertProblem, CertSummary, CertifiedHold, HostCertCheck,
    HostCertificate, UserCertificate, load_user_certificate,
};
use crate::channel::ChannelStream;
use crate::config::{AgentSource, ConnectConfig, HopConfig, LegacyAlgorithms};
use crate::error::{Error, Result};
use crate::known_hosts::{HostKey, HostKeyCheck, HostKeyPin, KnownHosts};
use crate::proxy::{self, Proxy};
use crate::timeline::{Place, Reason, Recorder, StepKind};
use crate::x11::InboundGate;
use russh::client::{self, AuthResult, DisconnectReason, KeyboardInteractiveAuthResponse};
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::{AgentClient, AgentStream};
use russh::keys::signature::Signer as _;
use russh::keys::ssh_encoding::Encode as _;
use russh::keys::ssh_key::private::KeypairData;
use russh::keys::ssh_key::public::KeyData;
use russh::keys::ssh_key::{Algorithm, Certificate, EcdsaCurve, HashAlg, PrivateKey, Signature};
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
/// Unattended sign-in (issue #327): an agent that hasn't signed in this long is waiting for a person.
pub const UNATTENDED_AGENT_SIGN: Duration = Duration::from_secs(4);

pub(crate) type SshHandle = client::Handle<ClientHandler>;

/// Algorithms negotiated for a hop (for the identity strip and diagnostics).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Negotiated {
    pub kex: String,
    pub host_key: String,
    /// The cipher towards the server. SSH negotiates each direction by itself; they differ only with a server that
    /// offers different lists.
    pub cipher: String,
    /// The MAC in use towards the server, or [`IMPLICIT_MAC`] when the cipher is an AEAD (chacha20-poly1305, AES-GCM): their integrity
    /// comes from the cipher, and the MAC name negotiated alongside is not used.
    pub mac: String,
    /// [`Negotiated::cipher`] and [`Negotiated::mac`] for what the server sends.
    pub cipher_from_server: String,
    pub mac_from_server: String,
    /// The server's SSH identification line (`SSH-2.0-OpenSSH_9.6`), printable ASCII only, at most 255 bytes
    /// (server-chosen text: for display and coarse decisions such as "Windows OpenSSH", never trusted further).
    pub server_id: String,
    /// Strict key exchange (`kex-strict-*-v00@openssh.com`, the Terrapin countermeasure) is in effect.
    pub strict_kex: bool,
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
    /// The host certificate the hop was trusted through (`host_key` is then the key it certifies). Also set when that key
    /// is recorded as well, with [`HostKeyStatus::Known`].
    pub host_certificate: Option<HostCertificate>,
    /// The user certificate that signed in, if one did.
    pub user_certificate: Option<UserCertificate>,
}

/// Seconds since 1970; 0 for a clock set before that.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// ---------------------------------------------------------------------------------------------------------------------
// Prompt gate: lets timeouts exclude the time a human spends answering (broker prompts, agent touch/confirm).

#[derive(Clone)]
pub(crate) struct PromptGate(Arc<watch::Sender<bool>>, Recorder);

struct Paused<'a>(
    &'a watch::Sender<bool>,
    #[expect(dead_code)] crate::timeline::Waiting,
);
impl Drop for Paused<'_> {
    fn drop(&mut self) {
        self.0.send_replace(false);
    }
}

impl PromptGate {
    fn new(timeline: Recorder) -> PromptGate {
        PromptGate(Arc::new(watch::channel(false).0), timeline)
    }

    fn pause(&self) -> Paused<'_> {
        self.0.send_replace(true);
        Paused(&self.0, self.1.wait())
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

/// How a hop's transport ended (issue #327, Fable M8): what an automatic reconnect may act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportEnd {
    /// The server sent a disconnect message: it said no. Never retried by itself.
    ByServer,
    /// Local evidence the link is gone: our keepalive timed out, or the socket failed or ended with no message.
    Lost,
    /// Anything else (a protocol error, the session task ending): not known to be a lost link.
    Other,
}

impl TransportEnd {
    /// Which errors are a lost link. The rest (protocol, decryption, key errors) are not.
    pub(crate) fn of(e: &russh::Error) -> Self {
        match e {
            russh::Error::HUP
            | russh::Error::ConnectionTimeout
            | russh::Error::KeepaliveTimeout
            | russh::Error::Disconnect
            | russh::Error::IO(_) => TransportEnd::Lost,
            _ => TransportEnd::Other,
        }
    }
}

/// Set to the reason, and how, when any hop's transport ends (M8). First writer wins.
pub(crate) type ClosedTx = Arc<watch::Sender<Option<(String, TransportEnd)>>>;

pub(crate) fn mark_closed(tx: &ClosedTx, reason: String, how: TransportEnd) {
    tx.send_if_modified(|v| {
        if v.is_none() {
            *v = Some((reason, how));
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
    host_certificate: Option<HostCertificate>,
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
    /// Pinned mode: the only key this hop may present (review R2-M4).
    pin: Option<HostKeyPin>,
    /// The user replaced this hop's changed key just before this connection (HOST_KEY_REPLACE_R1 M3).
    just_replaced: bool,
    timeline: Recorder,
}

impl ClientHandler {
    fn refuse(&self, e: Error) {
        if let Ok(mut s) = self.shared.lock() {
            s.refusal = Some(e);
        }
    }

    /// Pinned mode (review R2-M4): the key must equal the pin; then known_hosts may only refuse (`Revoked`, `Changed`).
    /// No broker prompt is reachable and nothing is written.
    fn check_pinned(&self, pin: HostKeyPin, key: HostKey, hop: Box<HopLabel>) -> bool {
        if !pin.matches(&key) {
            self.refuse(Error::HostKeyPinMismatch {
                hop,
                expected: pin.fingerprint(),
                got: key.fingerprint(),
            });
            return false;
        }
        match self.known.check(&hop.host, hop.port, &key) {
            HostKeyCheck::Changed {
                expected,
                algorithm,
                got,
                line,
            } => {
                self.refuse(Error::HostKeyChanged {
                    hop,
                    expected,
                    algorithm,
                    got,
                    line,
                    // Never the key: a pinned connection must have no way to a replace (HOST_KEY_REPLACE_R1 M2).
                    presented: None,
                    certificate: None,
                });
                false
            }
            HostKeyCheck::Revoked(fingerprint) => {
                self.refuse(Error::HostKeyRevoked { hop, fingerprint });
                false
            }
            HostKeyCheck::Known
            | HostKeyCheck::Unknown(_)
            | HostKeyCheck::NotCertified(_)
            | HostKeyCheck::Unverifiable { .. } => {
                if let Ok(mut s) = self.shared.lock() {
                    s.host_key = Some((key, HostKeyStatus::Pinned));
                }
                true
            }
        }
    }
}

impl ClientHandler {
    /// The certificate passed every check: records how far the host is trusted. A recorded key that says otherwise, or a
    /// certificate for a pattern of names, still connects, but no stored secret follows (R1 M2, S2).
    fn certified(
        &self,
        cert: &Certificate,
        key: HostKey,
        line: crate::certs::HostsLine,
        exact_name: bool,
    ) -> bool {
        let (certified, hold) = match self.known.check(&self.label.host, self.label.port, &key) {
            HostKeyCheck::Known => (HostKeyStatus::Known, None),
            HostKeyCheck::Changed { line, .. } => (
                HostKeyStatus::CertifiedUnproven,
                Some(CertifiedHold::KeyDiffers { line }),
            ),
            HostKeyCheck::Unverifiable { line, .. } => (
                HostKeyStatus::CertifiedUnproven,
                Some(CertifiedHold::LineUnreadable { line }),
            ),
            // The certificate's own check rules this out; refused here too, should the two ever differ.
            HostKeyCheck::Revoked(fingerprint) => {
                self.refuse(Error::HostKeyRevoked {
                    hop: self.label.clone().into(),
                    fingerprint,
                });
                return false;
            }
            HostKeyCheck::Unknown(_) | HostKeyCheck::NotCertified(_) => {
                if exact_name {
                    (HostKeyStatus::Certified, None)
                } else {
                    (
                        HostKeyStatus::CertifiedUnproven,
                        Some(CertifiedHold::PatternName),
                    )
                }
            }
        };
        let status = if self.just_replaced {
            HostKeyStatus::JustReplaced
        } else {
            certified
        };
        if let Some(hold) = &hold {
            self.broker
                .notice_dyn(&self.label, Notice::HostCertificateHeld(hold.clone()));
        }
        if let Ok(mut s) = self.shared.lock() {
            s.host_key = Some((key, status));
            s.host_certificate = Some(HostCertificate {
                summary: CertSummary::of(cert),
                line,
                hold,
            });
        }
        true
    }
}

impl Drop for ClientHandler {
    fn drop(&mut self) {
        // The handler lives in russh's session task: dropping it means the transport ended.
        mark_closed(
            &self.closed,
            format!("{}: connection closed", self.label),
            TransportEnd::Other,
        );
        self.ended.send_replace(true);
    }
}

/// Server-opened channels are refused unless we asked for them (X11_R1 M2). Said here for every kind, whatever russh's
/// defaults are (they accepted all until 0.66: GHSA-m769-ww2m-fh88).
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
        channel: russh::Channel<client::Msg>,
        _connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        // Issue #335: only for a remote forward this connection asked for (target hop only; jump hops have no gate).
        match self
            .inbound
            .as_ref()
            .and_then(|g| g.admit_forwarded(connected_port))
        {
            Some(grant) => {
                reply.accept().await;
                grant.spawn(channel);
            }
            None => refuse(reply).await,
        }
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
        // Not an acceptance: `true` only hands the open to `server_channel_open_unknown`, which refuses it. With `false`
        // russh answers twice (its own failure, and the dropped reply handle's), and a server may end the connection
        // over the second one (russh issue #892).
        true
    }

    async fn server_channel_open_unknown(
        &mut self,
        _channel: russh::Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> std::result::Result<(), Self::Error> {
        reply
            .reject(russh::ChannelOpenFailure::UnknownChannelType)
            .await;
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
                cipher: names.client_cipher.as_ref().to_string(),
                mac: mac_in_use(&names.client_cipher, names.client_mac.as_ref()),
                cipher_from_server: names.server_cipher.as_ref().to_string(),
                mac_from_server: mac_in_use(&names.server_cipher, names.server_mac.as_ref()),
                strict_kex: names.strict_kex(),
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
                    TransportEnd::ByServer,
                );
                Ok(())
            }
            DisconnectReason::Error(e) => {
                mark_closed(
                    &self.closed,
                    format!("{}: {e}", self.label),
                    TransportEnd::of(&e),
                );
                Err(e)
            }
        }
    }

    async fn check_server_key(
        &mut self,
        presented: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        // The check is a step of its own inside the key exchange. A re-keying goes to `check_server_key_rekey`.
        let place = Place::Host(self.label.index);
        let step = self.timeline.runs(place, StepKind::KeyExchange);
        if step {
            self.timeline.enter(place, StepKind::HostKey);
        }
        let accepted = self.server_key_accepted(presented).await?;
        if step && accepted {
            self.timeline.enter(place, StepKind::KeyExchange);
        } else if step {
            let why = (self.shared.lock().ok())
                .and_then(|s| s.refusal.as_ref().map(Error::reason))
                .unwrap_or(Reason::HostKeyUnverifiable);
            self.timeline.fail(why);
        }
        Ok(accepted)
    }

    /// A re-keying must present the host key this connection was accepted with (GHSA-2g9f-8rqf-xc75): nobody is asked
    /// and no file is read in the middle of a session, and a certificate counts by the key it certifies (a renewed one
    /// for the same key is the same host). Anything else ends the connection, with the reason in words.
    async fn check_server_key_rekey(
        &mut self,
        server_key: client::RekeyServerKey<'_>,
    ) -> std::result::Result<bool, Self::Error> {
        let presented = host_key_in(server_key.presented);
        let previous = host_key_in(server_key.previous);
        if presented == previous {
            return Ok(true);
        }
        mark_closed(
            &self.closed,
            format!(
                "{}: the server presented another host key in the middle of the connection ({}, before it was {}), so the connection was ended. Connect again to check the key.",
                self.label,
                presented.fingerprint(),
                previous.fingerprint()
            ),
            TransportEnd::Other,
        );
        Ok(false)
    }
}

/// The host key itself: the one a certificate certifies, for a certificate.
fn host_key_in(presented: &PublicKeyOrCertificate) -> HostKey {
    HostKey::new(match presented {
        PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
        PublicKeyOrCertificate::Certificate(cert) => {
            russh::keys::PublicKey::new(cert.public_key().clone(), "")
        }
    })
}

impl ClientHandler {
    async fn server_key_accepted(
        &mut self,
        presented: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, russh::Error> {
        let hop: Box<HopLabel> = Box::new(self.label.clone());
        let key = host_key_in(presented);
        let cert = match presented {
            PublicKeyOrCertificate::PublicKey { .. } => None,
            PublicKeyOrCertificate::Certificate(cert) => Some(cert),
        };
        let authority = self.known.authority_line(&hop.host, hop.port);
        // Certificates are asked for only where an authority covers the host, and never in pinned mode (`russh_config`):
        // any other one is unexpected; refuse rather than guess.
        if cert.is_some() && (self.pin.is_some() || !matches!(authority, Some((_, true)))) {
            self.refuse(Error::HostKeyUnsupported {
                hop,
                fingerprint: key.fingerprint(),
                reason: "the server presented a host certificate nobody asked for".into(),
            });
            return Ok(false);
        }
        if let Some(pin) = &self.pin {
            return Ok(self.check_pinned(pin.clone(), key, hop));
        }
        let problem = match cert {
            None => match authority {
                Some((_, false)) => CertProblem::AuthorityUnreadable,
                _ => CertProblem::NotPresented,
            },
            Some(cert) => {
                match self
                    .known
                    .check_certificate(&hop.host, hop.port, cert, unix_now())
                {
                    HostCertCheck::Trusted { line, exact_name } => {
                        return Ok(self.certified(cert, key, line, exact_name));
                    }
                    HostCertCheck::Unusable(why) => why,
                    HostCertCheck::Revoked(fingerprint) => {
                        self.refuse(Error::HostKeyRevoked { hop, fingerprint });
                        return Ok(false);
                    }
                    HostCertCheck::Unverifiable { line, reason } => {
                        self.refuse(Error::HostKeyUnverifiable {
                            hop,
                            got: key.fingerprint(),
                            line,
                            reason,
                        });
                        return Ok(false);
                    }
                    HostCertCheck::Bad(why) => {
                        self.refuse(Error::HostKeyUnsupported {
                            hop,
                            fingerprint: key.fingerprint(),
                            reason: why.to_string(),
                        });
                        return Ok(false);
                    }
                }
            }
        };
        // No certificate that counts: the plain key goes through the ordinary check.
        let check = self.known.check(&hop.host, hop.port, &key);
        if cert.is_some() && check == HostKeyCheck::Known {
            self.broker
                .notice_dyn(&self.label, Notice::HostCertificateNotUsed(problem.clone()));
        }
        // Only a certificate that was presented is talked about: with keys recorded, not every one was asked for.
        let presented_problem = cert.is_some().then(|| problem.clone());
        let gap = match (&check, authority) {
            (HostKeyCheck::NotCertified(_), Some((line, _))) => {
                Some(Box::new(AuthorityGap { line, problem }))
            }
            _ => None,
        };
        match check {
            HostKeyCheck::Known => {
                let status = if self.just_replaced {
                    HostKeyStatus::JustReplaced
                } else {
                    HostKeyStatus::Known
                };
                if let Ok(mut s) = self.shared.lock() {
                    s.host_key = Some((key, status));
                }
                Ok(true)
            }
            HostKeyCheck::Unknown(fingerprint) | HostKeyCheck::NotCertified(fingerprint) => {
                let prompt = Prompt {
                    hop: (*hop).clone(),
                    kind: PromptKind::HostKey {
                        algorithm: key.algorithm(),
                        fingerprint: fingerprint.clone(),
                        authority: gap,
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
                algorithm,
                got,
                line,
            } => {
                self.refuse(Error::HostKeyChanged {
                    hop,
                    expected,
                    algorithm,
                    got,
                    line,
                    presented: Some(Box::new(key)),
                    certificate: presented_problem.map(Box::new),
                });
                Ok(false)
            }
            HostKeyCheck::Revoked(fingerprint) => {
                self.refuse(Error::HostKeyRevoked { hop, fingerprint });
                Ok(false)
            }
            HostKeyCheck::Unverifiable { got, line, reason } => {
                self.refuse(Error::HostKeyUnverifiable {
                    hop,
                    got,
                    line,
                    reason: match presented_problem {
                        Some(p) => format!("{reason}; the server's certificate doesn't count: {p}"),
                        None => reason,
                    },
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
/// SHA-1 `ssh-rsa` only with the hop's legacy switch, and then last of all, also when an RSA key is known (#346 M5.5).
pub(crate) fn host_key_preference(
    known: &[Algorithm],
    legacy: &LegacyAlgorithms,
) -> Vec<Algorithm> {
    let is_known = |a: &Algorithm| is_recorded(known, a);
    let mut out: Vec<Algorithm> = HOST_KEY_ALGS
        .iter()
        .filter(|a| is_known(a))
        .cloned()
        .collect();
    out.extend(HOST_KEY_ALGS.iter().filter(|a| !is_known(a)).cloned());
    if legacy.ssh_rsa_host_key {
        out.push(Algorithm::Rsa { hash: None });
    }
    out
}

/// The larger Diffie-Hellman groups (RFC 8268), which russh offered by default until 0.65 and only has on request since
/// (they are slow, not weak). Some appliances offer nothing newer, so they stay, where they were: before group 14.
const LARGE_DH: [russh::kex::Name; 4] = [
    russh::kex::DH_G18_SHA512,
    russh::kex::DH_G17_SHA512,
    russh::kex::DH_G16_SHA512,
    russh::kex::DH_G15_SHA512,
];

/// russh's safe KEX list with [`LARGE_DH`], plus the NIST ECDH groups (modern, needed by many devices and FIPS hosts: F22), then the
/// hop's legacy SHA-1 exchanges (#346: after every modern one), before the extension pseudo-algorithms.
fn kex_preference(legacy: &LegacyAlgorithms) -> Vec<russh::kex::Name> {
    let mut kex: Vec<russh::kex::Name> = Preferred::DEFAULT.kex.to_vec();
    kex.retain(|n| !LARGE_DH.contains(n));
    let at = kex
        .iter()
        .position(|n| *n == russh::kex::DH_G14_SHA256)
        .unwrap_or(kex.len());
    kex.splice(at..at, LARGE_DH);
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
    let at = kex
        .iter()
        .position(|n| {
            let s: &str = n.as_ref();
            s.starts_with("ext-info") || s.starts_with("kex-strict")
        })
        .unwrap_or(kex.len());
    let legacy: Vec<russh::kex::Name> = legacy
        .kex()
        .into_iter()
        .filter_map(|name| {
            [
                russh::kex::DH_G14_SHA1,
                russh::kex::DH_GEX_SHA1,
                russh::kex::DH_G1_SHA1,
            ]
            .into_iter()
            .find(|n| n.as_ref() == name)
        })
        .collect();
    kex.splice(at..at, legacy);
    kex
}

/// The cipher list: russh's safe defaults, then AES-CBC with the hop's legacy switch.
fn cipher_preference(legacy: &LegacyAlgorithms) -> Vec<russh::cipher::Name> {
    let mut v = Preferred::DEFAULT.cipher.to_vec();
    if legacy.cbc_ciphers {
        v.extend([
            russh::cipher::AES_128_CBC,
            russh::cipher::AES_192_CBC,
            russh::cipher::AES_256_CBC,
        ]);
    }
    v
}

/// The MAC list: russh's safe defaults (SHA-2), then the SHA-1 HMACs with the hop's legacy switch.
fn mac_preference(legacy: &LegacyAlgorithms) -> Vec<russh::mac::Name> {
    let mut v = Preferred::DEFAULT.mac.to_vec();
    if legacy.hmac_sha1 {
        v.extend([russh::mac::HMAC_SHA1_ETM, russh::mac::HMAC_SHA1]);
    }
    v
}

/// The legacy algorithms a connection actually negotiated, in words for the identity strip (#346 M5.7). A CBC cipher
/// with an EtM MAC and no strict key exchange is the Terrapin-affected combination: said so (S5).
pub(crate) fn negotiated_legacy(n: &Negotiated) -> Vec<String> {
    let mut v = Vec::new();
    if crate::config::LEGACY_KEX.contains(&n.kex.as_str()) {
        v.push(format!("key exchange {}", n.kex));
    }
    if n.host_key == "ssh-rsa" {
        v.push("host key ssh-rsa".to_string());
    }
    let directions = [
        (n.cipher.as_str(), n.mac.as_str()),
        (n.cipher_from_server.as_str(), n.mac_from_server.as_str()),
    ];
    let mut add = |s: String| {
        if !v.contains(&s) {
            v.push(s);
        }
    };
    let cbc = |c: &str| crate::config::LEGACY_CIPHERS.contains(&c);
    for (c, _) in directions.iter().filter(|(c, _)| cbc(c)) {
        add(format!("cipher {c}"));
    }
    for (_, m) in directions {
        if crate::config::LEGACY_MACS.contains(&m) {
            add(format!("MAC {m}"));
        }
    }
    if directions
        .iter()
        .any(|(c, m)| cbc(c) && m.contains("-etm@"))
        && !n.strict_kex
    {
        v.push(
            "CBC with an EtM MAC and no strict key exchange (open to the Terrapin attack)"
                .to_string(),
        );
    }
    v
}

/// For "no common algorithm": which legacy switch of this session would add a name the server offers (never
/// applied by itself, M5.6). `None` when no switch would help or it is already on.
pub(crate) fn legacy_hint(e: &russh::Error, legacy: &LegacyAlgorithms) -> Option<String> {
    let russh::Error::NoCommonAlgo { kind, theirs, .. } = e else {
        return None;
    };
    let offers = |names: &[&str]| theirs.iter().any(|t| names.contains(&t.as_str()));
    let switch = match kind {
        russh::AlgorithmKind::Kex
            if !legacy.sha1_kex && offers(&crate::config::LEGACY_KEX[..2]) =>
        {
            "SHA-1 key exchange"
        }
        russh::AlgorithmKind::Kex
            if !legacy.group1_kex && offers(&crate::config::LEGACY_KEX[2..]) =>
        {
            "group1 key exchange (1024-bit)"
        }
        russh::AlgorithmKind::Key if !legacy.ssh_rsa_host_key && offers(&["ssh-rsa"]) => {
            "ssh-rsa host key"
        }
        russh::AlgorithmKind::Cipher
            if !legacy.cbc_ciphers && offers(crate::config::LEGACY_CIPHERS) =>
        {
            "CBC ciphers"
        }
        russh::AlgorithmKind::Mac if !legacy.hmac_sha1 && offers(crate::config::LEGACY_MACS) => {
            "hmac-sha1"
        }
        _ => return None,
    };
    Some(format!(
        "The server offers only older algorithms. If it is old equipment you trust, allow \"{switch}\" for this session in Edit session > Advanced SSH > Legacy algorithms; it is never turned on by itself."
    ))
}

#[cfg(feature = "test-fixture")]
fn consumer_window(cfg: &ConnectConfig) -> bool {
    !cfg.test_receipt_window
}

#[cfg(not(feature = "test-fixture"))]
fn consumer_window(_: &ConnectConfig) -> bool {
    true
}

/// Whether the server is asked for a host certificate: only where a readable `@cert-authority` line covers the host, so
/// nothing changes for anybody else, and never in pinned mode (an authority must not widen a pin).
fn asks_for_certificate(known: &KnownHosts, hop: &HopConfig, pin: Option<&HostKeyPin>) -> bool {
    pin.is_none() && matches!(known.authority_line(&hop.host, hop.port), Some((_, true)))
}

fn is_recorded(known: &[Algorithm], a: &Algorithm) -> bool {
    known.iter().any(|k| match (k, a) {
        (Algorithm::Rsa { .. }, Algorithm::Rsa { .. }) => true,
        _ => k == a,
    })
}

/// The host-certificate algorithms to ask for. With keys recorded for the host, only those of their types: russh names
/// certificates before every plain key, so a certificate for another type of key would be presented instead of the
/// recorded key, and look like a changed one (SSH_CERTIFICATES_CODE_R1 M1).
fn certificate_algorithms(known: &[Algorithm]) -> Vec<Algorithm> {
    HOST_KEY_ALGS
        .iter()
        .filter(|a| known.is_empty() || is_recorded(known, a))
        .cloned()
        .collect()
}

fn russh_config(
    cfg: &ConnectConfig,
    hop: &HopConfig,
    known: &KnownHosts,
    pin: Option<&HostKeyPin>,
) -> Arc<client::Config> {
    let key = match pin {
        // Pinned mode: offer the pin's algorithms only (review R2-M4).
        Some(p) => p.algorithms(hop.legacy.ssh_rsa_host_key),
        None => host_key_preference(&known.known_algorithms(&hop.host, hop.port), &hop.legacy),
    };
    let certificates = match asks_for_certificate(known, hop, pin) {
        true => certificate_algorithms(&known.known_algorithms(&hop.host, hop.port)),
        false => Vec::new(),
    };
    let preferred = Preferred {
        kex: Cow::Owned(kex_preference(&hop.legacy)),
        key: Cow::Owned(key),
        host_key_certificates: Cow::Owned(certificates),
        cipher: Cow::Owned(cipher_preference(&hop.legacy)),
        mac: Cow::Owned(mac_preference(&hop.legacy)),
        // No compression unless asked for (F22).
        compression: Cow::Borrowed(&[russh::compression::NONE]),
    };
    // `client::Config` is `#[non_exhaustive]`: fields are set one by one.
    let mut c = client::Config::default();
    c.client_id = russh::SshId::Standard(Cow::Borrowed("SSH-2.0-MyXterm"));
    c.preferred = preferred;
    c.inactivity_timeout = None;
    c.keepalive_interval = cfg.keepalive.map(|k| k.interval);
    c.keepalive_max = cfg.keepalive.map(|k| k.max_missed).unwrap_or(3);
    c.channel_buffer_size = cfg.channel_buffer.max(1);
    c.nodelay = true;
    // F-COR-1: every channel's window re-opens only when our consumer takes the data (crate::channel).
    c.window_size = crate::channel::WINDOW;
    c.consumer_window_adjust = consumer_window(cfg);
    Arc::new(c)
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
    timeline: &Recorder,
) -> Result<Vec<ConnectedHop>> {
    let r = connect_hops(cfg, broker, rt, closed, gate, timeline).await;
    timeline.ended(r.as_ref().err());
    r
}

async fn connect_hops(
    cfg: &ConnectConfig,
    broker: Arc<dyn DynBroker>,
    rt: &Runtime,
    closed: ClosedTx,
    gate: Arc<InboundGate>,
    timeline: &Recorder,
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
    timeline.route(
        match &cfg.proxy {
            Some(Proxy::Server(p)) => Some((p.kind.name(), p.host.as_str(), p.port)),
            _ => None,
        },
        &labels,
    );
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
            // Pinned mode has a pin for every hop (`validate`); never fall back to the normal flow for one.
            pin: match &cfg.pinned_host_keys {
                Some(p) => match p.get(i) {
                    Some(k) => Some(k.clone()),
                    None => return Err(Error::Config("a pinned host key is missing".into())),
                },
                None => None,
            },
            timeline,
        };
        let prev = done.last().map(|c| &c.handle);
        match connect_hop(ctx, prev).await {
            Ok(h) => done.push(h),
            Err(e) => {
                // Before the hops are torn down: that takes its own time.
                timeline.fail(e.reason());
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
    pin: Option<HostKeyPin>,
    timeline: &'a Recorder,
}

/// Looks the name up (an address needs no lookup) and connects: two steps, so a wrong name is told from a silent host.
pub(crate) async fn open_tcp(
    host: &str,
    port: u16,
    timeline: &Recorder,
    place: Place,
) -> std::io::Result<tokio::net::TcpStream> {
    let addrs: Vec<std::net::SocketAddr> = match host.parse::<std::net::IpAddr>() {
        Ok(ip) => vec![(ip, port).into()],
        Err(_) => {
            timeline.enter(place, StepKind::Dns);
            tokio::net::lookup_host((host, port)).await?.collect()
        }
    };
    if addrs.is_empty() {
        return Err(std::io::Error::other("the name has no address"));
    }
    timeline.enter(place, StepKind::Tcp);
    tokio::net::TcpStream::connect(&addrs[..]).await
}

/// How long to wait for word that the transport ended, after a sign-in that got no answer.
const ENDED_WAIT: Duration = Duration::from_millis(200);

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
        pin,
        timeline,
    } = ctx;
    let place = Place::Host(label.index);
    let gate = PromptGate::new(timeline.clone());
    let shared = Arc::new(Mutex::new(HopShared::default()));
    let (ended_tx, mut ended) = watch::channel(false);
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
        pin: pin.clone(),
        just_replaced: cfg
            .replaced_host_keys
            .iter()
            .any(|r| r.is(&hop_cfg.host, hop_cfg.port)),
        timeline: timeline.clone(),
    };
    let rcfg = russh_config(cfg, hop_cfg, &known, pin.as_ref());
    let asked_for_certificate = asks_for_certificate(&known, hop_cfg, pin.as_ref());
    let phase = |p: ConnectPhase| {
        match p {
            ConnectPhase::KeyExchange => timeline.enter(place, StepKind::KeyExchange),
            ConnectPhase::Authenticating => timeline.enter(place, StepKind::SignIn),
            _ => {}
        }
        broker.notice_dyn(&label, Notice::Phase(p));
    };
    phase(ConnectPhase::Connecting);

    // Only a direct TCP connection has a meaningful peer address; via a proxy it stays None.
    let mut peer_addr = None;
    let handshake = match (prev, &cfg.proxy) {
        (None, Some(Proxy::Server(p))) => {
            let what = format!("{} {}:{}", p.kind.name(), p.host, p.port);
            let tcp = proxy::connect_via(p, &hop_cfg.host, hop_cfg.port, cfg.timeout, timeline)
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
            timeline.enter(place, StepKind::Proxy);
            let argv = proxy::expand_command(argv, &hop_cfg.host, hop_cfg.port, &hop_cfg.user)
                .map_err(proxy_err)
                .inspect_err(|_| timeline.fail(Reason::Local))?;
            let child = proxy::ChildStream::spawn(&argv)
                .map_err(|e| proxy_err(format!("can't start {:?}: {e}", argv[0])))
                .inspect_err(|_| timeline.fail(Reason::Local))?;
            phase(ConnectPhase::KeyExchange);
            // The child lives inside russh's session task: when the transport ends, the stream is dropped and the
            // child killed (REG-057).
            gate.timeout(cfg.timeout, client::connect_stream(rcfg, child, handler))
                .await
        }
        (None, None) => {
            let tcp = tokio::time::timeout(
                cfg.timeout,
                open_tcp(&hop_cfg.host, hop_cfg.port, timeline, place),
            )
            .await
            .map_err(|_| Error::Timeout {
                hop: label.clone().into(),
                // Both under the one timeout.
                phase: match timeline.runs(place, StepKind::Dns) {
                    true => "name lookup",
                    false => "TCP connect",
                },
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
            timeline.enter(place, StepKind::JumpChannel);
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
            .map_err(|e| {
                timeline.fail(Reason::of_russh(&e));
                Error::JumpRefused {
                    hop: label.clone().into(),
                    to: format!("{}:{}", hop_cfg.host, hop_cfg.port),
                    reason: e.to_string(),
                }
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
        // Before any key check: what the server sent as its key or certificate didn't parse.
        Some(Err(source @ (russh::Error::SshKey(_) | russh::Error::SshEncoding(_))))
            if asked_for_certificate =>
        {
            return Err(
                take_refusal().unwrap_or_else(|| Error::HostCertificateUnreadable {
                    hop: label.into(),
                    reason: crate::keys::display_safe(&source.to_string()),
                }),
            );
        }
        // Without a refusal of ours it is russh's: a certificate of the wrong type, before any key check.
        Some(Err(russh::Error::UnknownKey)) if asked_for_certificate => {
            return Err(take_refusal().unwrap_or_else(|| {
                timeline.fail(Reason::HostKeyUnverifiable);
                Error::HostCertificateWrongType { hop: label.into() }
            }));
        }
        Some(Err(source)) => {
            // Not for a refused host key: that is recorded where it was refused.
            timeline.fail(Reason::of_russh(&source));
            let mut message = source.to_string();
            if let Some(hint) = legacy_hint(&source, &hop_cfg.legacy) {
                message.push_str(". ");
                message.push_str(&hint);
            }
            return Err(take_refusal().unwrap_or(Error::Protocol {
                hop: label.into(),
                message,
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
        nothing_left: false,
    };
    let auth = gate
        .timeout(
            cfg.timeout,
            authenticate(&mut handle, cfg, hop_cfg, &mut asker),
        )
        .await;
    if let Some(Err(e)) = &auth {
        // russh answers "refused, nothing left" for a transport that ended in the middle of the sign-in.
        let cut = match e {
            Error::Protocol { .. } => true,
            Error::AuthFailed { .. } => asker.nothing_left,
            _ => false,
        } && tokio::time::timeout(ENDED_WAIT, ended.wait_for(|e| *e))
            .await
            .is_ok();
        timeline.fail(if cut {
            Reason::ServerClosed
        } else {
            e.reason()
        });
    } else if auth.is_none() {
        timeline.fail(Reason::TimedOut);
    }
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

    let (banner, negotiated, host_certificate) = shared
        .lock()
        .ok()
        .map(|mut s| {
            (
                s.banner.take(),
                s.negotiated.take(),
                s.host_certificate.take(),
            )
        })
        .unwrap_or_default();
    let mut legacy_used = negotiated
        .as_ref()
        .map(negotiated_legacy)
        .unwrap_or_default();
    legacy_used.extend(done.legacy_used);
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
            legacy_used,
            peer_addr,
            host_certificate,
            user_certificate: done.certificate,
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
    /// The last answer left no method to go on with: a refusal, or a transport that ended.
    nothing_left: bool,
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
            host_key_first_use: !self.host_key_status.verified_before(),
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
    /// Unattended (issue #327): a key or method was left out because it needs a person (a passphrase, a touch, an
    /// agent that asks). A failure then says the sign-in needs you, not that the server refused.
    skipped_for_user: bool,
    /// The certificates chosen for this hop, until each was offered.
    chosen: Vec<Chosen>,
    /// Certificates that look unusable from here, offered after every plain key (R1 S8).
    doubtful: Vec<(CertSigner, Certificate, String)>,
    /// What the server refused, in words, for the error.
    /// Fingerprints of the authorities whose certificates the server refused.
    refused_authorities: Vec<String>,
    refused_certificates: String,
    /// The certificate that signed in.
    certificate: Option<UserCertificate>,
}

/// A certificate file chosen for the hop.
struct Chosen {
    name: String,
    cert: Certificate,
    offered: bool,
}

/// Who holds a certificate's private key.
enum CertSigner {
    /// The agent, under this identity.
    Agent(Box<AgentIdentity>),
    Key(Arc<PrivateKey>),
}

impl AuthState {
    /// Takes the chosen certificates that belong to `key` and weren't offered yet.
    fn take_chosen(&mut self, key: &KeyData) -> Vec<(Certificate, String)> {
        self.chosen
            .iter_mut()
            .filter(|c| !c.offered && c.cert.public_key() == key)
            .map(|c| {
                c.offered = true;
                (c.cert.clone(), c.name.clone())
            })
            .collect()
    }

    fn offers(&self, m: MethodKind) -> bool {
        self.remaining.contains(&m)
    }

    fn can_offer_key(&self) -> bool {
        self.key_offers_left > 0 && self.offers(MethodKind::PublicKey)
    }

    fn take_key_offer(&mut self) {
        self.key_offers_left = self.key_offers_left.saturating_sub(1);
    }

    /// The server refused a certificate of this one's authority on this hop: it may well not know the authority, so the
    /// others wait behind the plain keys (SSH_CERTIFICATES_CODE_R1 S1).
    fn authority_refused(&self, cert: &Certificate) -> bool {
        self.refused_authorities
            .contains(&crate::certs::fingerprint(cert.signature_key()))
    }

    /// Records a failed attempt: the server's updated list of acceptable methods.
    fn failed(&mut self, remaining: MethodSet) {
        self.remaining = remaining;
    }
}

#[derive(PartialEq)]
enum Step {
    Done,
    Continue,
    /// The server took this key and wants another method.
    Partial,
}

struct AuthDone {
    method: &'static str,
    legacy_used: Vec<String>,
    certificate: Option<UserCertificate>,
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
                certificate: None,
            });
        }
        AuthResult::Failure {
            remaining_methods, ..
        } => AuthState {
            offered: remaining_methods.clone(),
            remaining: remaining_methods,
            tried: Vec::new(),
            skipped_for_user: false,
            key_offers_left: cfg.max_key_offers,
            legacy_used: Vec::new(),
            chosen: Vec::new(),
            doubtful: Vec::new(),
            refused_certificates: String::new(),
            refused_authorities: Vec::new(),
            certificate: None,
        },
    };
    let done = |method: &'static str, st: AuthState| {
        Ok(AuthDone {
            method,
            legacy_used: st.legacy_used,
            certificate: st.certificate,
        })
    };

    // Issue #327 (Fable M4): unattended, only methods that need no person.
    let methods = if cfg.unattended {
        crate::AuthMethods {
            password: false,
            keyboard_interactive: false,
            ..hop.methods
        }
    } else {
        hop.methods
    };
    if (methods.agent || methods.key_files)
        && st.offers(MethodKind::PublicKey)
        && let Step::Done = auth_public_keys(handle, cfg, hop, methods, asker, &mut st).await?
    {
        return done("publickey", st);
    }
    // Keyboard-interactive before password when the server offers both (#359), as OpenSSH
    // (`PreferredAuthentications`) and PuTTY do: a server that needs a second factor asks it only there, and refuses
    // the plain password. Lockout exposure does not grow: each method keeps its own MAX_ATTEMPTS and the broker's
    // once-per-connection release, so a stored password is still sent at most once.
    if methods.keyboard_interactive
        && st.offers(MethodKind::KeyboardInteractive)
        && let Step::Done = auth_kbd(handle, &user, asker, &mut st).await?
    {
        return done("keyboard-interactive", st);
    }
    if methods.password
        && st.offers(MethodKind::Password)
        && let Step::Done = auth_password(handle, &user, asker, &mut st).await?
    {
        return done("password", st);
    }
    if st.skipped_for_user {
        // Issue #327 (Fable review NIT): what was left out needs a person; the server never refused it.
        return Err(Error::Cancelled { hop: label.into() });
    }
    asker.nothing_left = st.remaining.is_empty();
    Err(Error::AuthFailed {
        hop: label.into(),
        tried: if st.tried.is_empty() {
            "nothing usable".into()
        } else {
            st.tried.join(", ")
        },
        remaining: remaining_text(&st),
        certificates: st.refused_certificates,
    })
}

/// Every public-key offer of the hop, in this order: the certificates chosen for it (with an agent key, else with one of
/// its key files), the agent, the key files, and last the certificates that look unusable from here. A certificate found
/// beside a key or in the agent comes right before its plain key (OpenSSH's order for `CertificateFile`; R1 S8).
async fn auth_public_keys(
    handle: &mut SshHandle,
    cfg: &ConnectConfig,
    hop: &HopConfig,
    methods: crate::AuthMethods,
    asker: &mut Asker,
    st: &mut AuthState,
) -> Result<Step> {
    for path in &hop.certificate_files {
        let owned = path.clone();
        let loaded = tokio::task::spawn_blocking(move || load_user_certificate(&owned))
            .await
            .unwrap_or(Err(CertFileProblem::Unreadable));
        match loaded {
            Ok(cert) => st.chosen.push(Chosen {
                name: display_name(path),
                cert,
                offered: false,
            }),
            Err(problem) => certificate_not_used(asker, st, display_name(path), problem),
        }
    }
    let mut agent = match methods.agent {
        true => open_agent(cfg, hop, st).await,
        false => None,
    };
    if let Some(a) = agent.as_mut()
        && !st.chosen.is_empty()
        && auth_agent(handle, cfg, hop, asker, st, a, true).await? == Step::Done
    {
        return Ok(Step::Done);
    }
    let configured = || hop.identity_files.iter().map(|p| (p, true));
    let defaults = hop
        .default_identity_files
        .iter()
        .filter(|p| !hop.identity_files.contains(p))
        .map(|p| (p, false));
    // A chosen certificate the agent has no key for: its key file comes before the agent's other keys.
    let files_first = st.chosen.iter().any(|c| !c.offered);
    let mut files: Vec<(&PathBuf, bool)> = Vec::new();
    if methods.key_files {
        if files_first {
            for (path, explicit) in configured() {
                if !st.can_offer_key() {
                    break;
                }
                if auth_key_file(handle, cfg, hop, path, explicit, asker, st).await? == Step::Done {
                    return Ok(Step::Done);
                }
            }
        } else {
            files.extend(configured());
        }
        files.extend(defaults);
    }
    if let Some(a) = agent.as_mut()
        && st.can_offer_key()
        && auth_agent(handle, cfg, hop, asker, st, a, false).await? == Step::Done
    {
        return Ok(Step::Done);
    }
    for (path, explicit) in files {
        if !st.can_offer_key() {
            break;
        }
        if auth_key_file(handle, cfg, hop, path, explicit, asker, st).await? == Step::Done {
            return Ok(Step::Done);
        }
    }
    for (signer, cert, name) in std::mem::take(&mut st.doubtful) {
        if !st.can_offer_key() {
            break;
        }
        let step = match signer {
            CertSigner::Key(key) => {
                offer_key_certificate(handle, hop, key, cert, name, asker, st).await?
            }
            CertSigner::Agent(id) => match agent.as_mut() {
                Some(a) => {
                    offer_agent_key(handle, cfg, hop, asker, st, a, *id, Some((cert, name))).await?
                }
                None => Step::Continue,
            },
        };
        match step {
            Step::Done => return Ok(Step::Done),
            Step::Partial => break,
            Step::Continue => {}
        }
    }
    for c in std::mem::take(&mut st.chosen) {
        // One that ran out of offers isn't blamed on a missing key.
        if !c.offered && st.can_offer_key() {
            certificate_not_used(asker, st, c.name, CertFileProblem::NoKey);
        }
    }
    Ok(Step::Continue)
}

fn certificate_not_used(asker: &Asker, st: &mut AuthState, name: String, problem: CertFileProblem) {
    let name = crate::keys::display_safe(&name);
    st.tried.push(format!(
        "certificate {name} (not used: {})",
        problem.phrase()
    ));
    asker.notice(Notice::CertificateNotUsed { name, problem });
}

/// The server refused a certificate: kept for the error, and told to the broker.
fn certificate_refused(asker: &Asker, st: &mut AuthState, cert: UserCertificate) {
    st.refused_authorities.push(cert.summary.authority.clone());
    st.refused_certificates.push_str(". ");
    st.refused_certificates
        .push_str(cert.refused_text().trim_end_matches('.'));
    asker.notice(Notice::CertificateRefused(Box::new(cert)));
}

/// Signs with a private key held here.
struct KeySigner(Arc<PrivateKey>);

impl Signer for KeySigner {
    type Error = AgentAuthError;

    #[allow(clippy::manual_async_fn)]
    fn auth_sign(
        &mut self,
        _: &AgentIdentity,
        hash_alg: Option<HashAlg>,
        mut to_sign: Vec<u8>,
    ) -> impl Future<Output = std::result::Result<Vec<u8>, Self::Error>> + Send {
        let signed = (|| {
            let signature: Signature = match self.0.key_data() {
                KeypairData::Rsa(k) => (k, hash_alg).try_sign(&to_sign).ok()?,
                _ => self.0.try_sign(&to_sign).ok()?,
            };
            let mut blob = Vec::new();
            signature.encode(&mut blob).ok()?;
            blob.encode(&mut to_sign).ok()?;
            Some(to_sign)
        })();
        async move { signed.ok_or(AgentAuthError::Key(russh::keys::Error::CouldNotReadKey)) }
    }
}

/// Offers `cert`, whose private key is `key`, the same way as a certificate from an agent. For RSA the certificate is
/// named after the hash that is used (servers refuse `ssh-rsa-cert-v01`, which means SHA-1).
async fn offer_key_certificate(
    handle: &mut SshHandle,
    hop: &HopConfig,
    key: Arc<PrivateKey>,
    cert: Certificate,
    name: String,
    asker: &mut Asker,
    st: &mut AuthState,
) -> Result<Step> {
    let hash = match rsa_signature(handle, &key.algorithm(), hop).await {
        RsaSig::NotRsa => None,
        RsaSig::Sha2(h) => Some(h),
        RsaSig::Sha1 { listed } => {
            st.legacy_used
                .push(sha1_used(&format!("certificate {name}"), listed));
            None
        }
        RsaSig::Unlisted => Some(HashAlg::Sha256),
        // The plain key says so right after.
        RsaSig::Sha1Refused => return Ok(Step::Continue),
    };
    let described = UserCertificate::of(&cert, name, &hop.user, unix_now());
    st.tried.push(format!("certificate {}", described.source));
    st.take_key_offer();
    let res = handle
        .authenticate_certificate_with(hop.user.clone(), cert, hash, &mut KeySigner(key))
        .await;
    match res {
        Ok(AuthResult::Success) => {
            st.certificate = Some(described);
            Ok(Step::Done)
        }
        Ok(AuthResult::Failure {
            remaining_methods,
            partial_success,
        }) => {
            st.failed(remaining_methods);
            if partial_success {
                // Accepted, and another factor follows: the connected line still names it.
                st.certificate = Some(described);
                asker.after_partial_success = true;
                return Ok(Step::Partial);
            }
            certificate_refused(asker, st, described);
            Ok(Step::Continue)
        }
        // The server would take the certificate, but its key can't sign here.
        Err(AgentAuthError::Key(_)) => {
            certificate_not_used(asker, st, described.source, CertFileProblem::CannotSign);
            Ok(Step::Continue)
        }
        Err(AgentAuthError::Send(_)) => Err(Error::Protocol {
            hop: asker.label.clone().into(),
            message: "connection lost during public-key authentication".into(),
        }),
    }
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
#[derive(Debug, PartialEq, Eq)]
enum RsaSig {
    NotRsa,
    Sha2(HashAlg),
    /// SHA-256, although the server doesn't say which signatures it accepts (OpenSSH before 7.2 doesn't, and takes
    /// only SHA-1).
    Unlisted,
    /// Legacy, allowed by the user. `listed`: the server says itself that it accepts only this; otherwise it says
    /// nothing, which someone on the way can also bring about.
    Sha1 {
        listed: bool,
    },
    Sha1Refused,
}

/// `listed`: the signatures in the server's `server-sig-algs`; `None` when it sent no list.
fn rsa_signature_for(listed: Option<&[Algorithm]>, sha1_allowed: bool) -> RsaSig {
    let Some(listed) = listed else {
        // Nothing listed and the user says it is that old (as OpenSSH's `PubkeyAcceptedAlgorithms +ssh-rsa` does):
        // legacy, never silent (BUG-310). Without the switch: assume a modern server rather than fall back to SHA-1.
        return if sha1_allowed {
            RsaSig::Sha1 { listed: false }
        } else {
            RsaSig::Unlisted
        };
    };
    let has = |hash| listed.contains(&Algorithm::Rsa { hash });
    for hash in [HashAlg::Sha512, HashAlg::Sha256] {
        if has(Some(hash)) {
            return RsaSig::Sha2(hash);
        }
    }
    match (has(None), sha1_allowed) {
        (true, true) => RsaSig::Sha1 { listed: true },
        (true, false) => RsaSig::Sha1Refused,
        // A list without any RSA: never SHA-1. The list is only a hint (RFC 8308), so the modern signature is tried.
        (false, _) => RsaSig::Sha2(HashAlg::Sha256),
    }
}

/// What `legacy_used` says about a SHA-1 signature with `what` ("key id_rsa").
fn sha1_used(what: &str, listed: bool) -> String {
    if listed {
        format!("SHA-1 RSA signature ({what})")
    } else {
        format!("SHA-1 RSA signature ({what}; the server doesn't say which signatures it accepts)")
    }
}

/// What the "tried" line says after a key that is signed for as [`RsaSig::Unlisted`].
const MAYBE_SHA1_ONLY: &str = " (SHA-256; if this server is very old, it may need \"SHA-1 signatures with my RSA key (ssh-rsa)\" switched on in the session)";
/// The same after a server that lists only SHA-1.
const SHA1_ONLY: &str = ": server accepts only SHA-1 RSA signatures (\"SHA-1 signatures with my RSA key (ssh-rsa)\" is off in the session)";

async fn rsa_signature(handle: &SshHandle, alg: &Algorithm, hop: &HopConfig) -> RsaSig {
    if !matches!(alg, Algorithm::Rsa { .. }) {
        return RsaSig::NotRsa;
    }
    match handle.server_sig_algs().await {
        Ok(listed) => rsa_signature_for(listed.as_deref(), hop.legacy.rsa_sha1_user_sig),
        // The connection is gone; the sign-in says so.
        Err(_) => RsaSig::Sha2(HashAlg::Sha256),
    }
}

/// Wraps the agent so a signature (which may wait for a touch or a confirmation dialog) pauses the auth timeout, is
/// announced to the broker, and has its own upper bound (M3).
struct AgentSigner<'a> {
    agent: &'a mut DynAgent,
    gate: &'a PromptGate,
    asker: &'a Asker,
    limit: Duration,
    /// The identity the agent signs with. For a certificate chosen from a file it is the agent's plain key: the agent
    /// doesn't know the certificate.
    identity: AgentIdentity,
    /// The agent did not sign within `limit`.
    timed_out: bool,
}

impl Signer for AgentSigner<'_> {
    type Error = AgentAuthError;

    #[allow(clippy::manual_async_fn)]
    fn auth_sign(
        &mut self,
        _: &AgentIdentity,
        hash_alg: Option<HashAlg>,
        to_sign: Vec<u8>,
    ) -> impl Future<Output = std::result::Result<Vec<u8>, Self::Error>> + Send {
        let fingerprint = self
            .identity
            .public_key()
            .fingerprint(HashAlg::Sha256)
            .to_string();
        async move {
            self.asker.notice(Notice::AgentSigning { fingerprint });
            let out = {
                let _paused = self.gate.pause();
                tokio::time::timeout(
                    self.limit,
                    self.agent.auth_sign(&self.identity, hash_alg, to_sign),
                )
                .await
            };
            self.asker.notice(Notice::AgentDone);
            match out {
                Ok(r) => r,
                Err(_) => {
                    self.timed_out = true;
                    Err(AgentAuthError::Key(russh::keys::Error::AgentFailure))
                }
            }
        }
    }
}

/// The agent and what it holds, as far as this hop uses it.
struct OpenAgent {
    agent: DynAgent,
    ids: Vec<AgentIdentity>,
}

fn identity_fingerprint(id: &AgentIdentity) -> String {
    id.public_key().fingerprint(HashAlg::Sha256).to_string()
}

async fn open_agent(cfg: &ConnectConfig, hop: &HopConfig, st: &mut AuthState) -> Option<OpenAgent> {
    // A hung agent is skipped, not allowed to fail the hop (M3).
    let Ok(Some((mut agent, which))) =
        tokio::time::timeout(cfg.agent_timeout, agent_client(&cfg.agent)).await
    else {
        return None;
    };
    let ids = match tokio::time::timeout(cfg.agent_timeout, agent.request_identities()).await {
        Ok(Ok(ids)) => ids,
        _ => {
            st.tried.push(format!("agent ({which}, not answering)"));
            return None;
        }
    };
    // Named keys only, in the order given (M6); otherwise the agent's order. A key and its certificates share one
    // fingerprint: all of them count.
    let ids: Vec<AgentIdentity> = if hop.identity_fingerprints.is_empty() {
        ids
    } else {
        hop.identity_fingerprints
            .iter()
            .flat_map(|want| {
                ids.iter()
                    .filter(move |id| identity_fingerprint(id) == *want)
            })
            .cloned()
            .collect()
    };
    if ids.is_empty() {
        return None;
    }
    st.tried.push(format!("agent ({which})"));
    Some(OpenAgent { agent, ids })
}

/// Offers what the agent holds. `chosen_only`: only the hop's chosen certificates whose key is in the agent.
async fn auth_agent(
    handle: &mut SshHandle,
    cfg: &ConnectConfig,
    hop: &HopConfig,
    asker: &mut Asker,
    st: &mut AuthState,
    agent: &mut OpenAgent,
    chosen_only: bool,
) -> Result<Step> {
    let mut offers: Vec<(AgentIdentity, Option<(Certificate, String)>)> = Vec::new();
    let is_cert = |id: &AgentIdentity| matches!(id, AgentIdentity::Certificate { .. });
    if chosen_only {
        // The plain key first: an agent that holds only a certificate signs under that one's name.
        for id in agent
            .ids
            .iter()
            .filter(|id| !is_cert(id))
            .chain(agent.ids.iter().filter(|id| is_cert(id)))
        {
            for c in st.take_chosen(id.public_key().key_data()) {
                offers.push((id.clone(), Some(c)));
            }
        }
    } else {
        let mut done = Vec::new();
        for first in &agent.ids {
            let fp = identity_fingerprint(first);
            if done.contains(&fp) {
                continue;
            }
            let same = || agent.ids.iter().filter(|id| identity_fingerprint(id) == fp);
            for id in same() {
                let AgentIdentity::Certificate { certificate, .. } = id else {
                    continue;
                };
                let name = "SSH agent".to_string();
                let doubt =
                    UserCertificate::of(certificate, name.clone(), &hop.user, unix_now()).doubt;
                if doubt.is_some() {
                    st.doubtful.push((
                        CertSigner::Agent(Box::new(id.clone())),
                        certificate.clone(),
                        name,
                    ));
                } else {
                    offers.push((id.clone(), Some((certificate.clone(), name))));
                }
            }
            offers.extend(
                same()
                    .filter(|id| !is_cert(id))
                    .map(|id| (id.clone(), None)),
            );
            done.push(fp);
        }
    }
    for (id, cert) in offers {
        if !st.can_offer_key() {
            break;
        }
        if !chosen_only
            && let Some((c, name)) = &cert
            && st.authority_refused(c)
        {
            let signer = CertSigner::Agent(Box::new(id));
            st.doubtful.push((signer, c.clone(), name.clone()));
            continue;
        }
        match offer_agent_key(handle, cfg, hop, asker, st, agent, id, cert).await? {
            Step::Continue => {}
            step => return Ok(step),
        }
    }
    Ok(Step::Continue)
}

/// Offers one agent key, or a certificate the agent signs for with `id`.
#[allow(clippy::too_many_arguments)]
async fn offer_agent_key(
    handle: &mut SshHandle,
    cfg: &ConnectConfig,
    hop: &HopConfig,
    asker: &mut Asker,
    st: &mut AuthState,
    agent: &mut OpenAgent,
    id: AgentIdentity,
    cert: Option<(Certificate, String)>,
) -> Result<Step> {
    let id_fp = identity_fingerprint(&id);
    let alg = id.public_key().algorithm();
    if cfg.unattended && is_security_key(&alg) {
        st.tried.push(format!(
            "agent key {id_fp} (security key: not used without you)"
        ));
        st.skipped_for_user = true;
        return Ok(Step::Continue);
    }
    let hash = match rsa_signature(handle, &alg, hop).await {
        RsaSig::NotRsa => None,
        RsaSig::Sha2(h) => Some(h),
        RsaSig::Sha1 { listed } => {
            st.legacy_used
                .push(sha1_used(&format!("agent key {id_fp}"), listed));
            None
        }
        RsaSig::Unlisted => {
            st.tried.push(format!("agent key {id_fp}{MAYBE_SHA1_ONLY}"));
            Some(HashAlg::Sha256)
        }
        RsaSig::Sha1Refused => {
            st.tried.push(format!("agent key {id_fp}{SHA1_ONLY}"));
            return Ok(Step::Continue);
        }
    };
    st.take_key_offer();
    let mut signer = AgentSigner {
        agent: &mut agent.agent,
        gate: &asker.gate,
        asker,
        // Issue #327 (Fable code review 6): unattended, an agent that takes longer than a machine would is asking
        // someone (1Password, Secretive, `ssh-add -c`, pinentry): give up at once instead of waiting 120 s.
        limit: if cfg.unattended {
            cfg.unattended_agent_sign_timeout
        } else {
            cfg.agent_sign_timeout
        },
        identity: id.clone(),
        timed_out: false,
    };
    let mut described = None;
    let res = match (cert, id) {
        (Some((cert, name)), _) => {
            let d = UserCertificate::of(&cert, name, &hop.user, unix_now());
            st.tried.push(format!("certificate {}", d.source));
            described = Some(d);
            handle
                .authenticate_certificate_with(hop.user.clone(), cert, hash, &mut signer)
                .await
        }
        (None, AgentIdentity::PublicKey { key, .. }) => {
            handle
                .authenticate_publickey_with(hop.user.clone(), key, hash, &mut signer)
                .await
        }
        // A certificate identity always comes with its certificate.
        (None, AgentIdentity::Certificate { .. }) => return Ok(Step::Continue),
    };
    let timed_out = signer.timed_out;
    match res {
        Ok(AuthResult::Success) => {
            st.certificate = described;
            Ok(Step::Done)
        }
        Ok(AuthResult::Failure {
            remaining_methods,
            partial_success,
        }) => {
            st.failed(remaining_methods);
            if partial_success {
                st.certificate = described;
                asker.after_partial_success = true;
                return Ok(Step::Partial);
            }
            if let Some(d) = described {
                certificate_refused(asker, st, d);
            }
            Ok(Step::Continue)
        }
        // Unattended: the agent is waiting for a person. Stop the whole sign-in: the next key would ask again.
        Err(AgentAuthError::Key(_)) if cfg.unattended && timed_out => {
            st.tried.push(format!(
                "agent key {id_fp} (the agent asks for a confirmation: not used without you)"
            ));
            Err(Error::AgentWaiting {
                hop: asker.label.clone().into(),
            })
        }
        // The agent declined to sign (locked, confirmation refused, key gone, timed out): next identity.
        Err(AgentAuthError::Key(_)) => Ok(Step::Continue),
        // The transport is gone: not the agent's fault, stop here.
        Err(AgentAuthError::Send(_)) => Err(Error::Protocol {
            hop: asker.label.clone().into(),
            message: "connection lost during public-key authentication".into(),
        }),
    }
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
/// A FIDO security key (`sk-*`): signing waits for a touch on the device.
fn is_security_key(alg: &russh::keys::Algorithm) -> bool {
    matches!(
        alg,
        russh::keys::Algorithm::SkEcdsaSha2NistP256 | russh::keys::Algorithm::SkEd25519
    )
}

async fn auth_key_file(
    handle: &mut SshHandle,
    cfg: &ConnectConfig,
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
    // russh reports an encrypted `.ppk` as a parse error, so its header decides whether to ask for the passphrase.
    let locked_ppk = match crate::keys::locked_ppk(&text) {
        Ok(l) => l,
        Err(why) => {
            st.tried.push(format!("key {} ({why})", display_name(path)));
            return Ok(Step::Continue);
        }
    };
    let first = if locked_ppk.is_some() {
        Err(russh::keys::Error::KeyIsEncrypted)
    } else {
        russh::keys::decode_secret_key(&text, None)
    };
    let key: PrivateKey = match first {
        Ok(k) => k,
        Err(russh::keys::Error::KeyIsEncrypted) if cfg.unattended => {
            // Issue #327 (Fable M4): a passphrase is never asked for with nobody at the pane.
            st.tried.push(format!(
                "key {} (needs its passphrase: not asked without you)",
                display_name(path)
            ));
            st.skipped_for_user = true;
            return Ok(Step::Continue);
        }
        Err(russh::keys::Error::KeyIsEncrypted) => {
            let fingerprint = locked_ppk.unwrap_or_else(|| {
                PrivateKey::from_openssh(text.as_bytes())
                    .ok()
                    .map(|k| k.public_key().fingerprint(HashAlg::Sha256).to_string())
            });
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
                // bcrypt-pbkdf (Argon2 for a .ppk) takes tens to hundreds of milliseconds (more with `-a 100`): never on a runtime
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
            st.tried.push(format!(
                "key {} ({})",
                display_name(path),
                crate::keys::unsupported_phrase(&text)
            ));
            return Ok(Step::Continue);
        }
    };
    if cfg.unattended && is_security_key(&key.algorithm()) {
        st.tried.push(format!(
            "key {} (security key: not used without you)",
            display_name(path)
        ));
        st.skipped_for_user = true;
        return Ok(Step::Continue);
    }
    let key = Arc::new(key);
    let mut note = "";
    let hash = match rsa_signature(handle, &key.algorithm(), hop).await {
        RsaSig::NotRsa => None,
        RsaSig::Sha2(h) => Some(h),
        RsaSig::Sha1 { listed } => {
            st.legacy_used
                .push(sha1_used(&format!("key {}", display_name(path)), listed));
            None
        }
        RsaSig::Unlisted => {
            note = MAYBE_SHA1_ONLY;
            Some(HashAlg::Sha256)
        }
        RsaSig::Sha1Refused => {
            st.tried
                .push(format!("key {}{SHA1_ONLY}", display_name(path)));
            return Ok(Step::Continue);
        }
    };
    st.tried.push(format!("key {}{note}", display_name(path)));

    let mut certs = st.take_chosen(key.public_key().key_data());
    if hop.certificate_files.is_empty() {
        // `<key>-cert.pub` next to the key, as OpenSSH does.
        let mut cert_path = path.as_os_str().to_owned();
        cert_path.push("-cert.pub");
        let cert_path = PathBuf::from(cert_path);
        let name = display_name(&cert_path);
        let loaded = tokio::task::spawn_blocking(move || load_user_certificate(&cert_path))
            .await
            .unwrap_or(Err(CertFileProblem::Unreadable));
        match loaded {
            Ok(cert) if cert.public_key() != key.public_key().key_data() => {
                certificate_not_used(asker, st, name, CertFileProblem::OtherKey);
            }
            Ok(cert) => {
                let doubt = UserCertificate::of(&cert, name.clone(), &hop.user, unix_now()).doubt;
                if doubt.is_some() || st.authority_refused(&cert) {
                    st.doubtful.push((CertSigner::Key(key.clone()), cert, name));
                } else {
                    certs.push((cert, name));
                }
            }
            Err(CertFileProblem::NotFound) => {}
            Err(problem) => certificate_not_used(asker, st, name, problem),
        }
    }
    for (cert, name) in certs {
        if !st.can_offer_key() {
            return Ok(Step::Continue);
        }
        match offer_key_certificate(handle, hop, key.clone(), cert, name, asker, st).await? {
            Step::Continue => {}
            step => return Ok(step),
        }
    }
    if !st.can_offer_key() {
        return Ok(Step::Continue);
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
                    certificates: st.refused_certificates.clone(),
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
                            certificates: st.refused_certificates.clone(),
                        });
                    }
                    let answers: Vec<String> = if prompts.is_empty() {
                        // An empty round needs no user input (OpenSSH answers it silently too).
                        Vec::new()
                    } else {
                        // The server's line breaks are kept (#359: a menu of choices is one prompt), under
                        // each field's caps and one budget for the whole round (BUG-180); the card shows every
                        // line in its "from the server" frame.
                        let (name, instructions, texts) = Unverified::kbd_round(
                            &name,
                            &instructions,
                            prompts.iter().map(|p| p.prompt.as_str()),
                        );
                        let kind = PromptKind::KeyboardInteractive {
                            name,
                            instructions,
                            prompts: texts
                                .into_iter()
                                .zip(&prompts)
                                .map(|(text, p)| KbdPrompt { text, echo: p.echo })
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
    /// Every algorithm offered without a legacy switch, in order: the list of 1.0.1 (russh 0.65.4), so an update of russh
    /// can't drop or add one unseen (0.67 no longer has groups 15 to 18 in its defaults).
    #[test]
    fn the_offered_algorithms_are_exactly_these() {
        let none = LegacyAlgorithms::default();
        let kex = super::kex_preference(&none);
        assert_eq!(
            kex.iter().map(|n| n.as_ref()).collect::<Vec<&str>>(),
            [
                "mlkem768x25519-sha256",
                "curve25519-sha256",
                "curve25519-sha256@libssh.org",
                "diffie-hellman-group-exchange-sha256",
                "diffie-hellman-group18-sha512",
                "diffie-hellman-group17-sha512",
                "diffie-hellman-group16-sha512",
                "diffie-hellman-group15-sha512",
                "diffie-hellman-group14-sha256",
                "ecdh-sha2-nistp256",
                "ecdh-sha2-nistp384",
                "ecdh-sha2-nistp521",
                "ext-info-c",
                "ext-info-s",
                "kex-strict-c-v00@openssh.com",
                "kex-strict-s-v00@openssh.com",
            ]
        );
        let ciphers = super::cipher_preference(&none);
        assert_eq!(
            ciphers.iter().map(|n| n.as_ref()).collect::<Vec<&str>>(),
            [
                "chacha20-poly1305@openssh.com",
                "aes256-gcm@openssh.com",
                "aes256-ctr",
                "aes192-ctr",
                "aes128-ctr",
            ]
        );
        let macs = super::mac_preference(&none);
        assert_eq!(
            macs.iter().map(|n| n.as_ref()).collect::<Vec<&str>>(),
            [
                "hmac-sha2-512-etm@openssh.com",
                "hmac-sha2-256-etm@openssh.com",
                "hmac-sha2-512",
                "hmac-sha2-256",
            ]
        );
        let keys = super::host_key_preference(&[], &none);
        assert_eq!(
            keys.iter().map(|k| k.as_str()).collect::<Vec<&str>>(),
            [
                "ssh-ed25519",
                "ecdsa-sha2-nistp256",
                "ecdsa-sha2-nistp384",
                "ecdsa-sha2-nistp521",
                "rsa-sha2-512",
                "rsa-sha2-256",
            ]
        );
    }

    #[test]
    fn post_quantum_key_exchange_is_offered_first() {
        // SSH-106: the hybrid ML-KEM-768 + X25519 exchange leads the list, so every server that supports it
        // (OpenSSH 9.9+) gets a post-quantum session; classic curves follow for older servers, and the extension
        // pseudo-algorithms stay last.
        let kex = super::kex_preference(&LegacyAlgorithms::default());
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
            skipped_for_user: false,
            chosen: Vec::new(),
            doubtful: Vec::new(),
            refused_certificates: String::new(),
            refused_authorities: Vec::new(),
            certificate: None,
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
        let def = host_key_preference(&[], &LegacyAlgorithms::default());
        assert_eq!(def[0], Algorithm::Ed25519);
        assert!(!def.contains(&Algorithm::Rsa { hash: None }));
        let rsa_known = host_key_preference(
            &[Algorithm::Rsa { hash: None }],
            &LegacyAlgorithms::default(),
        );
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
        let kex = kex_preference(&LegacyAlgorithms::default());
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

    /// BUG-310: a server that doesn't list its signatures gets SHA-1 with the switch on, and only then; one that lists
    /// them never gets a signature it doesn't list, unless that is a modern one.
    #[test]
    fn a_server_without_a_signature_list_gets_sha1_only_with_the_switch() {
        let rsa = |hash| Algorithm::Rsa { hash };
        let sha2 = [rsa(None), rsa(Some(HashAlg::Sha256))];
        let best = [rsa(Some(HashAlg::Sha256)), rsa(Some(HashAlg::Sha512))];
        let no_rsa = [Algorithm::Ed25519];
        for on in [false, true] {
            assert_eq!(
                rsa_signature_for(Some(&sha2), on),
                RsaSig::Sha2(HashAlg::Sha256)
            );
            assert_eq!(
                rsa_signature_for(Some(&best), on),
                RsaSig::Sha2(HashAlg::Sha512)
            );
            // It lists signatures, but none for RSA: no SHA-1, and no word about an old server.
            for list in [&no_rsa[..], &[]] {
                assert_eq!(
                    rsa_signature_for(Some(list), on),
                    RsaSig::Sha2(HashAlg::Sha256)
                );
            }
        }
        assert_eq!(rsa_signature_for(None, false), RsaSig::Unlisted);
        assert_eq!(
            rsa_signature_for(None, true),
            RsaSig::Sha1 { listed: false }
        );
        assert_eq!(
            rsa_signature_for(Some(&[rsa(None)]), false),
            RsaSig::Sha1Refused
        );
        assert_eq!(
            rsa_signature_for(Some(&[rsa(None)]), true),
            RsaSig::Sha1 { listed: true }
        );
        // The two cases read differently: only the second can be brought about by someone on the way.
        assert_ne!(sha1_used("key a", true), sha1_used("key a", false));
        for hint in [MAYBE_SHA1_ONLY, SHA1_ONLY] {
            assert!(hint.contains("SHA-1 signatures with my RSA key (ssh-rsa)"));
        }
    }

    fn all_legacy() -> LegacyAlgorithms {
        LegacyAlgorithms {
            rsa_sha1_user_sig: true,
            sha1_kex: true,
            group1_kex: true,
            ssh_rsa_host_key: true,
            cbc_ciphers: true,
            hmac_sha1: true,
        }
    }

    /// #346 M5.1/M5.3/M5.5: with every legacy switch on, each list minus the legacy names is the default list in the
    /// same order; legacy names come after every modern one (KEX: before the extension markers), in the order
    /// group14-sha1, group-exchange-sha1, group1-sha1; ssh-rsa is last also when an RSA key is known.
    #[test]
    fn legacy_names_come_after_every_modern_one() {
        fn check<T: Clone + PartialEq + std::fmt::Debug>(on: Vec<T>, off: Vec<T>, legacy: &[T]) {
            let modern: Vec<T> = on.iter().filter(|n| !legacy.contains(n)).cloned().collect();
            assert_eq!(modern, off, "modern order unchanged");
            for l in legacy {
                let at = on.iter().position(|n| n == l).expect("legacy offered");
                assert!(
                    off.iter()
                        .all(|m| on.iter().position(|n| n == m).unwrap() < at),
                    "{l:?} after every modern name"
                );
            }
        }
        let none = LegacyAlgorithms::default();
        let all = all_legacy();
        // KEX: every legacy name before the first extension marker and after every real modern exchange.
        let on = kex_preference(&all);
        let names: Vec<&str> = on.iter().map(|n| n.as_ref()).collect();
        let legacy = [
            "diffie-hellman-group14-sha1",
            "diffie-hellman-group-exchange-sha1",
            "diffie-hellman-group1-sha1",
        ];
        let off_names = kex_preference(&none);
        let off: Vec<&str> = off_names.iter().map(|n| n.as_ref()).collect();
        let modern: Vec<&str> = names
            .iter()
            .filter(|n| !legacy.contains(n))
            .copied()
            .collect();
        assert_eq!(modern, off);
        let first_ext = names
            .iter()
            .position(|n| n.starts_with("ext-info") || n.starts_with("kex-strict"))
            .unwrap();
        let pos: Vec<usize> = legacy
            .iter()
            .map(|l| names.iter().position(|n| n == l).unwrap())
            .collect();
        assert_eq!(
            pos,
            vec![first_ext - 3, first_ext - 2, first_ext - 1],
            "{names:?}"
        );
        // Only the switch that is on adds its names.
        let g1_only: Vec<String> = kex_preference(&LegacyAlgorithms {
            group1_kex: true,
            ..none
        })
        .iter()
        .map(|n| n.as_ref().to_string())
        .collect();
        assert!(g1_only.contains(&"diffie-hellman-group1-sha1".to_string()));
        assert!(!g1_only.iter().any(|n| n.contains("group14-sha1")));
        // Host keys, ciphers, MACs.
        for known in [
            vec![],
            vec![Algorithm::Rsa { hash: None }],
            vec![Algorithm::Ed25519],
        ] {
            let on = host_key_preference(&known, &all);
            assert_eq!(on.last(), Some(&Algorithm::Rsa { hash: None }));
            check(
                on,
                host_key_preference(&known, &none),
                &[Algorithm::Rsa { hash: None }],
            );
        }
        let cbc = [
            russh::cipher::AES_128_CBC,
            russh::cipher::AES_192_CBC,
            russh::cipher::AES_256_CBC,
        ];
        let on = cipher_preference(&all);
        assert_eq!(on[on.len() - 3..], cbc);
        check(on, cipher_preference(&none), &cbc);
        assert!(
            !cipher_preference(&all)
                .iter()
                .any(|c| c.as_ref() == "3des-cbc")
        );
        let sha1 = [russh::mac::HMAC_SHA1_ETM, russh::mac::HMAC_SHA1];
        let on = mac_preference(&all);
        assert_eq!(on[on.len() - 2..], sha1);
        check(on, mac_preference(&none), &sha1);
        // Nothing legacy by default.
        assert!(
            !cipher_preference(&none)
                .iter()
                .any(|c| c.as_ref().ends_with("-cbc"))
        );
        assert!(
            !mac_preference(&none)
                .iter()
                .any(|m| m.as_ref().contains("sha1"))
        );
    }

    #[test]
    fn negotiated_legacy_names_what_is_in_use_and_flags_terrapin() {
        let n = |kex: &str, key: &str, cipher: &str, mac: &str, strict: bool| Negotiated {
            kex: kex.into(),
            host_key: key.into(),
            cipher: cipher.into(),
            mac: mac.into(),
            cipher_from_server: cipher.into(),
            mac_from_server: mac.into(),
            server_id: String::new(),
            strict_kex: strict,
        };
        let modern = n(
            "curve25519-sha256",
            "ssh-ed25519",
            "chacha20-poly1305@openssh.com",
            IMPLICIT_MAC,
            true,
        );
        assert!(negotiated_legacy(&modern).is_empty());
        let old = n(
            "diffie-hellman-group14-sha1",
            "ssh-rsa",
            "aes128-cbc",
            "hmac-sha1",
            false,
        );
        assert_eq!(
            negotiated_legacy(&old),
            vec![
                "key exchange diffie-hellman-group14-sha1",
                "host key ssh-rsa",
                "cipher aes128-cbc",
                "MAC hmac-sha1"
            ]
        );
        let terrapin = n(
            "curve25519-sha256",
            "ssh-ed25519",
            "aes256-cbc",
            "hmac-sha1-etm@openssh.com",
            false,
        );
        assert!(
            negotiated_legacy(&terrapin)
                .last()
                .unwrap()
                .contains("Terrapin")
        );
        // A server with other lists for its own direction: that one counts too, and is named once.
        let one_way = Negotiated {
            cipher_from_server: "aes128-cbc".into(),
            mac_from_server: "hmac-sha1-etm@openssh.com".into(),
            strict_kex: false,
            ..modern
        };
        let said = negotiated_legacy(&one_way);
        assert_eq!(
            said[..2],
            ["cipher aes128-cbc", "MAC hmac-sha1-etm@openssh.com"]
        );
        assert!(said[2].contains("Terrapin"), "{said:?}");
        assert_eq!(said.len(), 3);
        let strict = Negotiated {
            strict_kex: true,
            ..terrapin
        };
        assert!(
            !negotiated_legacy(&strict)
                .iter()
                .any(|s| s.contains("Terrapin"))
        );
    }

    #[test]
    fn no_common_algorithm_names_the_switch_that_would_help() {
        let err = |kind, theirs: &[&str]| russh::Error::NoCommonAlgo {
            kind,
            ours: vec![],
            theirs: theirs.iter().map(|s| s.to_string()).collect(),
        };
        let none = LegacyAlgorithms::default();
        let kex = err(russh::AlgorithmKind::Kex, &["diffie-hellman-group1-sha1"]);
        assert!(
            legacy_hint(&kex, &none)
                .unwrap()
                .contains("group1 key exchange")
        );
        let kex14 = err(
            russh::AlgorithmKind::Kex,
            &["diffie-hellman-group14-sha1", "diffie-hellman-group1-sha1"],
        );
        assert!(
            legacy_hint(&kex14, &none)
                .unwrap()
                .contains("\"SHA-1 key exchange\"")
        );
        let mac = err(russh::AlgorithmKind::Mac, &["hmac-sha1"]);
        assert!(legacy_hint(&mac, &none).unwrap().contains("hmac-sha1"));
        assert!(
            legacy_hint(
                &mac,
                &LegacyAlgorithms {
                    hmac_sha1: true,
                    ..none
                }
            )
            .is_none(),
            "already on: nothing to suggest"
        );
        let unknown = err(russh::AlgorithmKind::Cipher, &["3des-cbc"]);
        assert!(legacy_hint(&unknown, &none).is_none(), "no 3DES switch");
        assert!(legacy_hint(&russh::Error::Version, &none).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_pauses_while_prompting() {
        let gate = PromptGate::new(Recorder::off());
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

#[cfg(test)]
mod transport_end_tests {
    use super::TransportEnd;

    /// Issue #327, Fable M8: only local evidence is a lost link.
    #[test]
    fn only_local_evidence_is_a_lost_link() {
        for e in [
            russh::Error::HUP,
            russh::Error::ConnectionTimeout,
            russh::Error::KeepaliveTimeout,
            russh::Error::Disconnect,
            russh::Error::IO(std::io::ErrorKind::ConnectionReset.into()),
        ] {
            assert_eq!(TransportEnd::of(&e), TransportEnd::Lost, "{e:?}");
        }
        for e in [
            russh::Error::DecryptionError,
            russh::Error::WrongServerSig,
            russh::Error::Inconsistent,
            russh::Error::PacketAuth,
        ] {
            assert_eq!(TransportEnd::of(&e), TransportEnd::Other, "{e:?}");
        }
    }
}
