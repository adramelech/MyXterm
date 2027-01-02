//! Test-only helpers: an in-process russh SSH server (on its own thread and runtime, so client task counts are not mixed
//! with server tasks) and a scripted broker that records every prompt.
//!
//! Keys are derived at run time from fixed seeds; no key material is stored in the repository.

#![allow(dead_code)]

use bytes::Bytes;
use myxterm_ssh::{
    Answer, AuthOutcome, Broker, HopLabel, HostKey, Notice, Prompt, PromptKind, PromptKindTag,
    Secret,
};
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::ssh_key::{Certificate, HashAlg, LineEnding, PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, Session};
use russh::{Channel, ChannelId, MethodKind, MethodSet};
use std::borrow::Cow;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub fn ed25519(seed: u8) -> PrivateKey {
    PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
}

pub fn host_key_of(key: &PrivateKey) -> HostKey {
    HostKey::from_openssh(&key.public_key().to_openssh().unwrap()).unwrap()
}

/// Writes `key` as an unencrypted OpenSSH private key file.
pub fn write_key(dir: &Path, name: &str, key: &PrivateKey) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, key.to_openssh(LineEnding::LF).unwrap().as_bytes()).unwrap();
    path
}

#[derive(Clone, Default)]
pub struct ServerOpts {
    pub methods: Vec<MethodKind>,
    pub password: Option<String>,
    pub accepted_key: Option<PublicKey>,
    /// Let anyone in with `none`, as an interceptor would.
    pub accept_none: bool,
    /// Wait this long before the first answer of the sign-in, as a server does that looks up the client's name (#555).
    pub first_answer_after: Option<Duration>,
    /// One prompt per keyboard-interactive round: (prompt text, expected answer). Empty: every keyboard-interactive
    /// attempt fails at once, before any question.
    pub kbd_rounds: Vec<(String, String)>,
    /// Rounds (0-based) whose question is shown with echo on (a menu); the others are hidden.
    pub kbd_echo_rounds: Vec<usize>,
    /// Start every keyboard-interactive attempt with an empty info request (M1).
    pub kbd_empty_first: bool,
    /// Ask this many questions in every keyboard-interactive round (default 1).
    pub kbd_prompts_per_round: usize,
    pub banner: Option<String>,
    /// Advertise only `ssh-ed25519` and SHA-1 `ssh-rsa` in server-sig-algs (M9).
    pub sha1_rsa_only: bool,
    /// Serve the `sftp` subsystem with this local `sftp-server` binary (default: the subsystem is refused, like a
    /// switch or router).
    pub sftp_server: Option<PathBuf>,
    /// Send at most this many bytes per second of `sftp`, so that a transfer can be cut off on any machine.
    pub sftp_bytes_per_second: Option<u64>,
    /// Run exec requests with the local `/bin/sh -c` (stdin and exit status forwarded) instead of the canned reply.
    pub exec_shell: bool,
    /// HOME for `exec_shell` commands (default: inherited). Tests that write under `~` set a temporary folder.
    pub exec_home: Option<PathBuf>,
    /// Offer only these ciphers (default: russh's list).
    pub ciphers: Option<Vec<russh::cipher::Name>>,
    /// Offer only these key exchanges (default: russh's list). Old network gear: SHA-1 only (#346).
    pub kex: Option<Vec<russh::kex::Name>>,
    /// Offer only these MACs (default: russh's list).
    pub macs: Option<Vec<russh::mac::Name>>,
    /// Use this host key instead of the seeded Ed25519 one, offered with these algorithms.
    pub host_key: Option<(PrivateKey, Vec<russh::keys::Algorithm>)>,
    /// Refuse `x11-req` (like sshd with `X11Forwarding no`).
    pub x11_refuse: bool,
    /// Take `auth-agent-req@openssh.com` (sshd's default); off = refuse like `AllowAgentForwarding no`.
    pub agent_forwarding: bool,
    /// Keep session channels so `exec pattern <bytes> <packet>` can stream through the channel's window-aware writer
    /// (F-COR-1 flow-control tests).
    pub pattern: bool,
    /// Re-key after this many bytes in either direction (server side), to test rekeys during a flood.
    pub rekey_bytes: Option<usize>,
    /// Honour `tcpip-forward` (remote forwards, issue #335) on 127.0.0.1; off = refuse like `AllowTcpForwarding no`.
    pub remote_forward: bool,
    /// Where the first connections to a remote forward say they come from (default: where they do).
    pub claims: Vec<String>,
    /// Refuse session channels beyond this many open at once on one connection (sshd `MaxSessions`, SESS-106).
    pub max_sessions: Option<usize>,
    /// Listen on this port (default: a free one): the same host after its key was changed.
    pub port: Option<u16>,
    /// Host certificates to present (for the host key), when the client asks for them.
    pub host_certificates: Vec<Certificate>,
    /// Take only certificates of this authority, for a principal that is the user's name, inside their validity. Plain
    /// keys still go through `accepted_key`.
    pub user_authority: Option<PublicKey>,
    /// A good certificate is only the first factor: `password` must follow.
    pub certificate_then_password: bool,
    /// A second host key beside the usual one.
    pub second_host_key: Option<PrivateKey>,
    /// End the connection instead of answering a password.
    pub hang_up_on_password: bool,
    /// Take this long to answer a password, as a slow directory or a fail delay does.
    pub password_answer_after: Option<Duration>,
    /// The right keyboard-interactive answers are only the first factor: `password` must follow.
    pub kbd_then_password: bool,
    /// What an account made for files gets for a shell; exec requests go the same way.
    pub no_shell: Option<NoShell>,
}

/// How a server turns a shell away.
#[derive(Clone)]
pub enum NoShell {
    /// The request is refused.
    Refused,
    /// The request is taken, `text` is printed and the channel ends with exit status 1 (`internal-sftp`, `nologin`).
    Ends(&'static str),
    /// A normal shell: it ends with exit status 0 after the first input, as with `exit`.
    AfterInput,
}

/// Byte `i` of the `pattern` stream: varied enough that a lost, repeated or reordered chunk shows.
pub fn pattern_byte(i: u64) -> u8 {
    (i % 251) as u8 ^ (i / 251) as u8 ^ (i >> 16) as u8
}

/// Checks a received slice against the pattern from offset `at`.
pub fn check_pattern(at: u64, data: &[u8]) {
    for (k, b) in data.iter().enumerate() {
        let i = at + k as u64;
        assert_eq!(*b, pattern_byte(i), "pattern mismatch at byte {i}");
    }
}

pub type Log = Arc<Mutex<Vec<String>>>;

pub struct TestServer {
    pub addr: SocketAddr,
    pub host_key: HostKey,
    pub log: Log,
    /// Process ids of the `sftp-server` children serving SFTP channels (a test can kill one to fail that channel).
    pub sftp_pids: Arc<Mutex<Vec<u32>>>,
    /// The server side of every connection that opened a session channel, to open channels towards the client.
    pub handles: Arc<Mutex<Vec<server::Handle>>>,
    /// Every shell channel, to close one from the server side.
    pub shells: Arc<Mutex<Vec<(server::Handle, ChannelId)>>>,
    /// `pattern` bytes the server has sent, all channels. Its writer reserves the client's window before sending, so
    /// this never exceeds what the client granted (initial window + WINDOW_ADJUSTs).
    pub sent: Arc<std::sync::atomic::AtomicU64>,
    /// WINDOW_ADJUST messages received from the client, all channels.
    pub adjusts: Arc<std::sync::atomic::AtomicU64>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl TestServer {
    pub fn start(host_seed: u8, opts: ServerOpts) -> TestServer {
        let (key, key_algs) = match &opts.host_key {
            Some((k, algs)) => (k.clone(), Some(algs.clone())),
            None => (ed25519(host_seed), None),
        };
        let host_key = host_key_of(&key);
        let log: Log = Arc::default();
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let log2 = log.clone();
        let sftp_pids: Arc<Mutex<Vec<u32>>> = Arc::default();
        let pids2 = sftp_pids.clone();
        let handles: Arc<Mutex<Vec<server::Handle>>> = Arc::default();
        let handles2 = handles.clone();
        let shells: Arc<Mutex<Vec<(server::Handle, ChannelId)>>> = Arc::default();
        let shells2 = shells.clone();
        let sent: Arc<std::sync::atomic::AtomicU64> = Arc::default();
        let adjusts: Arc<std::sync::atomic::AtomicU64> = Arc::default();
        let (sent2, adjusts2) = (sent.clone(), adjusts.clone());
        let thread = std::thread::spawn(move || {
            // The server is a fixture, not code under test: counting allocators leave its threads out (#338).
            myxterm_alloc_count::fixture_thread();
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .on_thread_start(myxterm_alloc_count::fixture_thread)
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let port = opts.port.unwrap_or(0);
                let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
                    .await
                    .unwrap();
                addr_tx.send(listener.local_addr().unwrap()).unwrap();
                let mut config = server::Config {
                    methods: MethodSet::from(&opts.methods[..]),
                    auth_rejection_time: Duration::from_millis(1),
                    auth_rejection_time_initial: Some(Duration::ZERO),
                    max_auth_attempts: 20,
                    keys: std::iter::once(key).chain(opts.second_host_key.clone()).collect(),
                    certificates: opts.host_certificates.clone(),
                    ..Default::default()
                };
                if opts.sha1_rsa_only {
                    config.preferred.key = Cow::Owned(vec![
                        russh::keys::Algorithm::Ed25519,
                        russh::keys::Algorithm::Rsa { hash: None },
                    ]);
                }
                if let Some(c) = &opts.ciphers {
                    config.preferred.cipher = Cow::Owned(c.clone());
                }
                if let Some(k) = &opts.kex {
                    config.preferred.kex = Cow::Owned(k.clone());
                }
                if let Some(m) = &opts.macs {
                    config.preferred.mac = Cow::Owned(m.clone());
                }
                if let Some(a) = &key_algs {
                    config.preferred.key = Cow::Owned(a.clone());
                }
                if let Some(b) = opts.rekey_bytes {
                    config.limits = russh::Limits::new(b, b, Duration::from_secs(3600));
                }
                let config = Arc::new(config);
                let mut stop_rx = stop_rx;
                loop {
                    tokio::select! {
                        _ = &mut stop_rx => break,
                        acc = listener.accept() => {
                            let Ok((sock, _)) = acc else { continue };
                            let handler = Handler { opts: opts.clone(), log: log2.clone(), kbd_round: 0, kbd_empty_pending: false, sessions: Default::default(), channels: Default::default(), pids: pids2.clone(), handles: handles2.clone(), shells: shells2.clone(), sent: sent2.clone(), adjusts: adjusts2.clone() };
                            let config = config.clone();
                            let log3 = log2.clone();
                            tokio::spawn(async move {
                                if let Ok(session) = server::run_stream(config, sock, handler).await {
                                    let _ = session.await;
                                }
                                log3.lock().unwrap().push("session:end".into());
                            });
                        }
                    }
                }
            });
            rt.shutdown_timeout(Duration::from_secs(1));
        });
        let addr = addr_rx.recv().unwrap();
        TestServer {
            addr,
            host_key,
            log,
            sftp_pids,
            handles,
            shells,
            sent,
            adjusts,
            stop: Some(stop_tx),
            thread: Some(thread),
        }
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    pub fn events(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    pub fn count(&self, prefix: &str) -> usize {
        self.events()
            .iter()
            .filter(|e| e.starts_with(prefix))
            .count()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// `tokio::io::copy` with at most `pace` bytes per second.
async fn copy_at(
    pace: u64,
    from: &mut (impl tokio::io::AsyncRead + Unpin),
    to: &mut (impl tokio::io::AsyncWrite + Unpin),
) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let mut buf = vec![0; 64 << 10];
    loop {
        let n = from.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        to.write_all(&buf[..n]).await?;
        tokio::time::sleep(std::time::Duration::from_secs_f64(n as f64 / pace as f64)).await;
    }
}

struct Handler {
    opts: ServerOpts,
    log: Log,
    kbd_round: usize,
    kbd_empty_pending: bool,
    /// Only session channels echo; direct-tcpip channels carry raw bytes.
    sessions: std::collections::HashSet<ChannelId>,
    /// Session channels kept for a later subsystem or exec request (only with `sftp_server` / `exec_shell`).
    channels: std::collections::HashMap<ChannelId, Channel<Msg>>,
    pids: Arc<Mutex<Vec<u32>>>,
    handles: Arc<Mutex<Vec<server::Handle>>>,
    shells: Arc<Mutex<Vec<(server::Handle, ChannelId)>>>,
    sent: Arc<std::sync::atomic::AtomicU64>,
    adjusts: Arc<std::sync::atomic::AtomicU64>,
}

impl Handler {
    fn log(&self, s: impl Into<String>) {
        self.log.lock().unwrap().push(s.into());
    }
    fn reject(&self) -> Auth {
        Auth::Reject {
            proceed_with_methods: Some(MethodSet::from(&self.opts.methods[..])),
            partial_success: false,
        }
    }
    fn kbd_prompt(&self) -> Auth {
        let (text, _) = &self.opts.kbd_rounds[self.kbd_round];
        let n = self.opts.kbd_prompts_per_round.max(1);
        let echo = self.opts.kbd_echo_rounds.contains(&self.kbd_round);
        Auth::Partial {
            name: Cow::Borrowed("test-kbd"),
            instructions: Cow::Borrowed("answer the server"),
            prompts: Cow::Owned(vec![(Cow::Owned(text.clone()), echo); n]),
        }
    }
}

impl Handler {
    /// [`ServerOpts::no_shell`] for one shell or exec request; `true`: the request is answered.
    fn turned_away(&self, channel: ChannelId, session: &mut Session) -> Result<bool, russh::Error> {
        match &self.opts.no_shell {
            None | Some(NoShell::AfterInput) => return Ok(false),
            Some(NoShell::Refused) => session.channel_failure(channel)?,
            Some(NoShell::Ends(text)) => {
                session.channel_success(channel)?;
                session.data(channel, text.as_bytes().to_vec())?;
                session.exit_status_request(channel, 1)?;
                session.eof(channel)?;
                session.close(channel)?;
            }
        }
        Ok(true)
    }
}

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn authentication_banner(&mut self) -> Result<Option<String>, Self::Error> {
        Ok(self.opts.banner.clone())
    }

    async fn auth_none(&mut self, _user: &str) -> Result<Auth, Self::Error> {
        self.log("auth:none");
        if let Some(wait) = self.opts.first_answer_after {
            tokio::time::sleep(wait).await;
        }
        if self.opts.accept_none {
            return Ok(Auth::Accept);
        }
        Ok(self.reject())
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if self.opts.hang_up_on_password {
            self.log("auth:password:hung-up");
            return Err(russh::Error::Disconnect);
        }
        let ok = self.opts.password.as_deref() == Some(password);
        self.log(format!(
            "auth:password:{user}:{}",
            if ok { "ok" } else { "bad" }
        ));
        if let Some(wait) = self.opts.password_answer_after {
            tokio::time::sleep(wait).await;
        }
        Ok(if ok { Auth::Accept } else { self.reject() })
    }

    async fn auth_publickey_offered(
        &mut self,
        _user: &str,
        offer: server::PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        let ok = self
            .opts
            .accepted_key
            .as_ref()
            .is_some_and(|k| k.key_data() == offer.public_key.key_data())
            // Which certificate the offered key came in is only known once it signed.
            || self.opts.user_authority.is_some();
        self.log(format!(
            "auth:offer:{}:{}",
            offer.algorithm,
            if ok { "ok" } else { "bad" }
        ));
        Ok(if ok { Auth::Accept } else { self.reject() })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let ok = self
            .opts
            .accepted_key
            .as_ref()
            .is_some_and(|k| k.key_data() == key.public_key.key_data());
        self.log(format!(
            "auth:publickey:{user}:{}",
            if ok { "ok" } else { "bad" }
        ));
        Ok(if ok { Auth::Accept } else { self.reject() })
    }

    async fn auth_openssh_certificate(
        &mut self,
        user: &str,
        certificate: &Certificate,
    ) -> Result<Auth, Self::Error> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let ok = self.opts.user_authority.as_ref().is_some_and(|ca| {
            certificate
                .validate_at(now, &[ca.fingerprint(HashAlg::Sha256)])
                .is_ok()
                && certificate.valid_principals().iter().any(|p| p == user)
        });
        self.log(format!(
            "auth:certificate:{}:{}",
            certificate.key_id(),
            if ok { "ok" } else { "bad" }
        ));
        if ok && self.opts.certificate_then_password {
            return Ok(Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[MethodKind::Password][..])),
                partial_success: true,
            });
        }
        Ok(if ok { Auth::Accept } else { self.reject() })
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        _user: &str,
        _submethods: &str,
        response: Option<server::Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        match response {
            None => {
                self.kbd_round = 0;
                self.log("kbd:start");
                if self.opts.kbd_rounds.is_empty() {
                    self.log("kbd:no-question");
                    return Ok(self.reject());
                }
                if self.opts.kbd_empty_first {
                    self.kbd_empty_pending = true;
                    return Ok(Auth::Partial {
                        name: Cow::Borrowed(""),
                        instructions: Cow::Borrowed(""),
                        prompts: Cow::Owned(vec![]),
                    });
                }
                Ok(self.kbd_prompt())
            }
            Some(_) if self.kbd_empty_pending => {
                self.kbd_empty_pending = false;
                Ok(self.kbd_prompt())
            }
            Some(mut r) => {
                let answer = r.next().map(|b| String::from_utf8_lossy(&b).into_owned());
                let expected = &self.opts.kbd_rounds[self.kbd_round].1;
                if answer.as_deref() != Some(expected.as_str()) {
                    self.log(format!("kbd:round{}:bad", self.kbd_round));
                    return Ok(self.reject());
                }
                self.log(format!("kbd:round{}:ok", self.kbd_round));
                self.kbd_round += 1;
                if self.kbd_round == self.opts.kbd_rounds.len() {
                    if self.opts.kbd_then_password {
                        return Ok(Auth::Reject {
                            proceed_with_methods: Some(MethodSet::from(
                                &[MethodKind::Password][..],
                            )),
                            partial_success: true,
                        });
                    }
                    Ok(Auth::Accept)
                } else {
                    Ok(self.kbd_prompt())
                }
            }
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self
            .opts
            .max_sessions
            .is_some_and(|max| self.sessions.len() >= max)
        {
            self.log("channel:session:refused");
            reply
                .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        }
        self.log("channel:session");
        self.handles.lock().unwrap().push(_session.handle());
        self.sessions.insert(channel.id());
        if self.opts.sftp_server.is_some() || self.opts.exec_shell || self.opts.pattern {
            self.channels.insert(channel.id(), channel);
        }
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _orig: &str,
        _orig_port: u32,
        reply: server::ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(format!("direct-tcpip:{host}:{port}"));
        let target = format!("{host}:{port}");
        match tokio::net::TcpStream::connect(target).await {
            Ok(mut tcp) => {
                reply.accept().await;
                tokio::spawn(async move {
                    let mut stream = channel.into_stream();
                    let _ = tokio::io::copy_bidirectional(&mut tcp, &mut stream).await;
                });
            }
            Err(_) => {
                reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
            }
        }
        Ok(())
    }

    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.log(format!("tcpip-forward:{address}:{port}"));
        if !self.opts.remote_forward {
            return Ok(false);
        }
        let Ok(listener) = tokio::net::TcpListener::bind(("127.0.0.1", *port as u16)).await else {
            return Ok(false);
        };
        *port = u32::from(listener.local_addr().map(|a| a.port()).unwrap_or(0));
        let (handle, addr, p) = (session.handle(), address.to_string(), *port);
        let mut claims: std::collections::VecDeque<String> = self.opts.claims.clone().into();
        tokio::spawn(async move {
            while let Ok((mut sock, peer)) = listener.accept().await {
                let (h, addr, claim) = (handle.clone(), addr.clone(), claims.pop_front());
                tokio::spawn(async move {
                    if let Ok(ch) = h
                        .channel_open_forwarded_tcpip(
                            addr,
                            p,
                            claim.unwrap_or_else(|| peer.ip().to_string()),
                            u32::from(peer.port()),
                        )
                        .await
                    {
                        let mut st = ch.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut sock, &mut st).await;
                    }
                });
            }
        });
        Ok(true)
    }

    /// russh sends the answer from what this returns.
    async fn agent_request(
        &mut self,
        _channel: ChannelId,
        _session: &mut Session,
    ) -> Result<bool, Self::Error> {
        self.log("agent-req".to_string());
        Ok(self.opts.agent_forwarding)
    }

    async fn x11_request(
        &mut self,
        channel: ChannelId,
        single_connection: bool,
        proto: &str,
        cookie: &str,
        screen: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(format!(
            "x11-req:{single_connection}:{proto}:{cookie}:{screen}"
        ));
        if self.opts.x11_refuse {
            session.channel_failure(channel)?;
        } else {
            session.channel_success(channel)?;
        }
        Ok(())
    }

    async fn env_request(
        &mut self,
        _channel: ChannelId,
        name: &str,
        value: &str,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(format!("env:{name}={value}"));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn pty_request(
        &mut self,
        channel: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        _pw: u32,
        _ph: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(format!("pty:{term}:{cols}x{rows}"));
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log("shell");
        self.shells
            .lock()
            .unwrap()
            .push((session.handle(), channel));
        if self.turned_away(channel, session)? {
            return Ok(());
        }
        // Echoed by `data` below; a kept Channel would only queue a copy nobody reads.
        self.channels.remove(&channel);
        session.channel_success(channel)?;
        Ok(())
    }

    async fn channel_close(
        &mut self,
        channel: ChannelId,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(format!("channel:close:{channel}"));
        Ok(())
    }

    async fn window_adjusted(
        &mut self,
        _channel: ChannelId,
        _new_size: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.adjusts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        _channel: ChannelId,
        cols: u32,
        rows: u32,
        _pw: u32,
        _ph: u32,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(format!("resize:{cols}x{rows}"));
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let cmd = String::from_utf8_lossy(data).into_owned();
        self.log(format!("exec:{cmd}"));
        if self.turned_away(channel, session)? {
            return Ok(());
        }
        if let Some(args) = cmd.strip_prefix("pattern ")
            && let Some(ch) = self.channels.remove(&channel)
        {
            let mut it = args.split(' ');
            let mut num = || it.next().unwrap().parse::<u64>().unwrap();
            let (total, packet) = (num(), num() as usize);
            let hold = args.ends_with(" hold");
            self.sessions.remove(&channel);
            session.channel_success(channel)?;
            tokio::spawn(send_pattern(
                ch,
                session.handle(),
                total,
                packet,
                hold,
                self.sent.clone(),
            ));
            return Ok(());
        }
        if self.opts.exec_shell
            && let Some(ch) = self.channels.remove(&channel)
        {
            self.sessions.remove(&channel);
            session.channel_success(channel)?;
            tokio::spawn(run_shell(
                ch,
                session.handle(),
                cmd,
                self.opts.exec_home.clone(),
            ));
            return Ok(());
        }
        if cmd == "refuse" {
            // Like a server whose policy refuses exec (a restricted appliance, some ForceCommand setups).
            session.channel_failure(channel)?;
            return Ok(());
        }
        if cmd == "no answer" {
            // Got the command, and the word about it is still on its way.
            return Ok(());
        }
        session.channel_success(channel)?;
        if cmd == "hang-after-exit" {
            // Like sshd with a background child holding the pipes: the exit status arrives, the channel stays open.
            session.data(channel, Bytes::from_static(b"restarted\n"))?;
            session.exit_status_request(channel, 0)?;
            return Ok(());
        }
        if cmd == "hang" {
            // Never answers: no output, no exit status, no close.
            return Ok(());
        }
        if cmd == "flood" {
            // 128 MiB in 32 KiB chunks, paced only by the client's window.
            let handle = session.handle();
            tokio::spawn(async move {
                let chunk = Bytes::from(vec![b'x'; 32 * 1024]);
                for _ in 0..4096 {
                    if handle.data(channel, chunk.clone()).await.is_err() {
                        break;
                    }
                }
            });
            return Ok(());
        }
        session.data(channel, Bytes::from(format!("ran: {cmd}\n")))?;
        session.extended_data(channel, 1, Bytes::from_static(b"err\n"))?;
        session.exit_status_request(channel, 7)?;
        session.eof(channel)?;
        session.close(channel)?;
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.log(format!("subsystem:{name}"));
        if name == "sftp"
            && let Some(server) = self.opts.sftp_server.clone()
            && let Some(ch) = self.channels.remove(&channel)
        {
            self.sessions.remove(&channel);
            let child = tokio::process::Command::new(server)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .kill_on_drop(true)
                .spawn();
            if let Ok(mut child) = child {
                if let Some(pid) = child.id() {
                    self.pids.lock().unwrap().push(pid);
                }
                session.channel_success(channel)?;
                let handle = session.handle();
                let pace = self.opts.sftp_bytes_per_second;
                tokio::spawn(async move {
                    let (mut out, mut inp) =
                        (child.stdout.take().unwrap(), child.stdin.take().unwrap());
                    let (mut rd, mut wr) = tokio::io::split(ch.into_stream());
                    let up = tokio::io::copy(&mut rd, &mut inp);
                    let down = async {
                        let _ = match pace {
                            Some(pace) => copy_at(pace, &mut out, &mut wr).await,
                            None => tokio::io::copy(&mut out, &mut wr).await.map(drop),
                        };
                        // sftp-server ended (or was killed): close the channel like sshd does.
                        drop(wr);
                        let _ = handle.close(channel).await;
                    };
                    tokio::select! {
                        _ = up => {}
                        () = down => {}
                    }
                    let _ = child.kill().await;
                });
                return Ok(());
            }
        }
        session.channel_failure(channel)?;
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        // Echo, like a terminal with echo on.
        if !self.sessions.contains(&channel) {
            return Ok(());
        }
        session.data(channel, Bytes::copy_from_slice(data))?;
        if matches!(self.opts.no_shell, Some(NoShell::AfterInput)) {
            session.exit_status_request(channel, 0)?;
            session.eof(channel)?;
            session.close(channel)?;
        }
        Ok(())
    }
}

/// `exec pattern <total> <packet> [hold]`: `total` pattern bytes in `packet`-byte data messages through the channel's
/// writer (which waits for the client's window), then exit status 0, EOF, close. With `hold`, nothing follows the data
/// and the channel stays open until the client closes it. Reads and ignores what the client sends.
async fn send_pattern(
    ch: Channel<Msg>,
    handle: server::Handle,
    total: u64,
    packet: usize,
    hold: bool,
    sent: Arc<std::sync::atomic::AtomicU64>,
) {
    let id = ch.id();
    let (mut rd, wr) = ch.split();
    let reader = tokio::spawn(async move { while rd.wait().await.is_some() {} });
    let mut at = 0u64;
    // Build one buffer covering every packet start modulo the pattern period is not possible (it depends on i>>16), so
    // build a block per 64 KiB and slice packets out of it.
    while at < total {
        let block_len = (total - at).min(64 * 1024);
        let block: Bytes = (at..at + block_len)
            .map(pattern_byte)
            .collect::<Vec<u8>>()
            .into();
        let mut off = 0usize;
        while off < block.len() {
            let n = packet.min(block.len() - off);
            if wr.data_bytes(block.slice(off..off + n)).await.is_err() {
                return;
            }
            sent.fetch_add(n as u64, std::sync::atomic::Ordering::SeqCst);
            off += n;
        }
        at += block_len;
    }
    if hold {
        let _ = reader.await;
        drop(wr);
        return;
    }
    let _ = handle.exit_status_request(id, 0).await;
    let _ = handle.eof(id).await;
    let _ = handle.close(id).await;
}

/// `exec_shell`: runs the exec command with the local `/bin/sh -c`, client data → stdin (EOF closes it), stdout →
/// channel data, stderr → extended data, then the exit status, EOF and close.
async fn run_shell(
    mut ch: Channel<Msg>,
    handle: server::Handle,
    cmd: String,
    home: Option<PathBuf>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let id = ch.id();
    let mut command = tokio::process::Command::new("/bin/sh");
    if let Some(h) = home {
        command.env("HOME", h);
    }
    let child = command
        .arg("-c")
        .arg(&cmd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let Ok(mut child) = child else {
        let _ = handle.exit_status_request(id, 127).await;
        let _ = handle.close(id).await;
        return;
    };
    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let feed = async {
        while let Some(msg) = ch.wait().await {
            match msg {
                russh::ChannelMsg::Data { data } => {
                    if let Some(i) = stdin.as_mut() {
                        let _ = i.write_all(&data).await;
                    }
                }
                russh::ChannelMsg::Eof => break,
                _ => {}
            }
        }
        stdin = None; // EOF for the command
    };
    let pump = async {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match stdout.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if handle
                        .data(id, Bytes::copy_from_slice(&buf[..n]))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    };
    let errors = async {
        let mut buf = vec![0u8; 4096];
        while let Ok(n @ 1..) = stderr.read(&mut buf).await {
            let said = Bytes::copy_from_slice(&buf[..n]);
            if handle.extended_data(id, 1, said).await.is_err() {
                break;
            }
        }
    };
    tokio::join!(feed, pump, errors);
    let code = child
        .wait()
        .await
        .ok()
        .and_then(|s| s.code())
        .unwrap_or(255);
    let _ = handle.exit_status_request(id, code as u32).await;
    let _ = handle.eof(id).await;
    let _ = handle.close(id).await;
}

/// A broker that answers from a script and records every prompt it was shown.
pub struct ScriptBroker {
    pub prompts: Mutex<Vec<Prompt>>,
    answers: Mutex<Vec<(PromptKindTag, Answer)>>,
    pub retry: bool,
    pub outcomes: Mutex<Vec<(usize, PromptKindTag, AuthOutcome)>>,
    pub notices: Mutex<Vec<(usize, Notice)>>,
    /// Never answer host-key prompts (to test a dropped connect).
    pub hang_on_host_key: bool,
}

impl ScriptBroker {
    fn build(answers: Vec<(PromptKindTag, Answer)>, retry: bool, hang: bool) -> Arc<ScriptBroker> {
        Arc::new(ScriptBroker {
            prompts: Mutex::default(),
            answers: Mutex::new(answers),
            retry,
            outcomes: Mutex::default(),
            notices: Mutex::default(),
            hang_on_host_key: hang,
        })
    }

    pub fn new(answers: Vec<(PromptKindTag, Answer)>) -> Arc<ScriptBroker> {
        Self::build(answers, false, false)
    }

    pub fn with_retry(answers: Vec<(PromptKindTag, Answer)>) -> Arc<ScriptBroker> {
        Self::build(answers, true, false)
    }

    pub fn hanging() -> Arc<ScriptBroker> {
        Self::build(vec![], false, true)
    }

    pub fn seen(&self) -> Vec<Prompt> {
        self.prompts.lock().unwrap().clone()
    }

    pub fn kinds(&self) -> Vec<(usize, PromptKindTag)> {
        self.seen()
            .iter()
            .map(|p| (p.hop.index, p.kind.tag()))
            .collect()
    }

    pub fn outcomes(&self) -> Vec<(usize, PromptKindTag, AuthOutcome)> {
        self.outcomes.lock().unwrap().clone()
    }

    pub fn notices(&self) -> Vec<(usize, Notice)> {
        self.notices.lock().unwrap().clone()
    }
}

impl Broker for ScriptBroker {
    async fn prompt(&self, prompt: Prompt) -> Answer {
        let tag = prompt.kind.tag();
        self.prompts.lock().unwrap().push(prompt);
        if self.hang_on_host_key && tag == PromptKindTag::HostKey {
            std::future::pending::<()>().await;
        }
        let mut answers = self.answers.lock().unwrap();
        match answers.iter().position(|(t, _)| *t == tag) {
            Some(i) => answers.remove(i).1,
            None => Answer::Cancel,
        }
    }

    fn allow_retry(&self, _hop: &HopLabel, _kind: PromptKindTag, _failed: u32) -> bool {
        self.retry
    }

    fn outcome(&self, hop: &HopLabel, kind: PromptKindTag, outcome: AuthOutcome) {
        self.outcomes
            .lock()
            .unwrap()
            .push((hop.index, kind, outcome));
    }

    fn notice(&self, hop: &HopLabel, notice: Notice) {
        self.notices.lock().unwrap().push((hop.index, notice));
    }
}

pub fn password(s: &str) -> (PromptKindTag, Answer) {
    (PromptKindTag::Password, Answer::Secret(Secret::new(s)))
}

pub fn accept_host() -> (PromptKindTag, Answer) {
    (PromptKindTag::HostKey, Answer::AcceptHostKey)
}

pub fn is_host_key_prompt(p: &Prompt) -> bool {
    matches!(p.kind, PromptKind::HostKey { .. })
}
