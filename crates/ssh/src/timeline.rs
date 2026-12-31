//! What happened during one connection attempt (SSH-002): for every hop the steps it went through, when each started, how
//! long it took and how it ended. The app shows it ("Jump host 2 of 3: sign-in refused") and copies it into tickets.
//!
//! - **Typed.** A failure is a [`Reason`] taken from the error's type where it happened, never from its text.
//! - **No secrets by construction.** A record has host names, ports, user names, algorithm names and times. There is no
//!   field for an error's text, a prompt, an answer, a key or a file name, so none can get in.
//! - **A person's time is apart.** While a question is open or the SSH agent works, the step's clock stands still and
//!   the time goes to [`StepRecord::waited`].
//! - **Bounded**: [`MAX_HOPS`] hops, each step once per hop, [`MAX_NAMES`] algorithm names of [`MAX_NAME`] characters.
//! - **Off by default.** [`Recorder::off`] does nothing; an attempt that is recorded takes a lock about twenty times,
//!   and never once data flows.

use crate::broker::HopLabel;
use crate::error::Error;
use std::fmt::Write as _;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

/// Hops kept of one attempt, the proxy included. Later ones are left out (nobody has that many).
pub const MAX_HOPS: usize = 32;
/// Algorithm names kept of each side.
pub const MAX_NAMES: usize = 64;
/// Characters kept of one algorithm name (RFC 4251 section 6 allows no more either).
pub const MAX_NAME: usize = 64;

/// What a hop is on the way to the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// A SOCKS or HTTP proxy in front of the first host, by its kind's name.
    Proxy(&'static str),
    /// Jump host `n` of `of`, counted from 1.
    Jump {
        n: usize,
        of: usize,
    },
    Target,
}

/// The steps of a hop, in the order they happen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StepKind {
    /// Looking the name up. Not there for an address, nor behind a jump host or a proxy, which look it up themselves.
    Dns,
    /// Port knocking: how many and which ports is not recorded.
    Knock,
    Tcp,
    /// The proxy's own handshake: its sign-in and its connection to the first host. With a proxy command, starting it.
    Proxy,
    /// The previous host connects to this one. Its name lookup and its TCP connection are not seen from here.
    JumpChannel,
    KeyExchange,
    HostKey,
    SignIn,
    Channel,
    Pty,
    /// The login shell, or the session's remote command.
    Shell,
    /// The Files panel's SFTP, on its own channel. It runs beside the terminal: its failure is not the connection's.
    Sftp,
}

impl StepKind {
    /// The step in the copied text (English in every language).
    pub fn name(self) -> &'static str {
        match self {
            StepKind::Dns => "name lookup",
            StepKind::Knock => "port knocking",
            StepKind::Tcp => "TCP connection",
            StepKind::Proxy => "proxy",
            StepKind::JumpChannel => "connection from the previous host",
            StepKind::KeyExchange => "key exchange",
            StepKind::HostKey => "host key check",
            StepKind::SignIn => "sign-in",
            StepKind::Channel => "channel",
            StepKind::Pty => "terminal request",
            StepKind::Shell => "shell",
            StepKind::Sftp => "SFTP",
        }
    }
}

/// Whose problem a failure is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    Network,
    Authentication,
    Protocol,
    /// The other side answered and said no, or ended the connection.
    Server,
    /// Somebody here stopped it, or it needed somebody.
    Cancelled,
    /// This computer: settings, a file, the proxy program.
    Local,
}

impl Category {
    pub fn name(self) -> &'static str {
        match self {
            Category::Network => "network",
            Category::Authentication => "authentication",
            Category::Protocol => "protocol",
            Category::Server => "server",
            Category::Cancelled => "cancelled",
            Category::Local => "this computer",
        }
    }
}

/// Which kind of algorithm the two sides have none in common of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algorithms {
    KeyExchange,
    HostKey,
    Cipher,
    Mac,
    Compression,
}

impl Algorithms {
    pub fn name(self) -> &'static str {
        match self {
            Algorithms::KeyExchange => "key exchange",
            Algorithms::HostKey => "host key",
            Algorithms::Cipher => "cipher",
            Algorithms::Mac => "MAC",
            Algorithms::Compression => "compression",
        }
    }
}

/// No algorithm both sides know: what each offered. Names only; the server's are cleaned and cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoCommon {
    pub what: Algorithms,
    pub ours: Vec<String>,
    pub theirs: Vec<String>,
}

impl NoCommon {
    pub(crate) fn new(what: Algorithms, ours: &[String], theirs: &[String]) -> NoCommon {
        NoCommon {
            what,
            ours: clean_names(ours),
            theirs: clean_names(theirs),
        }
    }
}

/// Algorithm names fit to show: visible ASCII, bounded, without the markers that are no algorithm.
fn clean_names(names: &[String]) -> Vec<String> {
    names
        .iter()
        .filter(|n| !n.starts_with("ext-info-") && !n.starts_with("kex-strict-"))
        .map(|n| {
            n.chars()
                .take(MAX_NAME)
                .map(|c| if c.is_ascii_graphic() { c } else { '?' })
                .collect::<String>()
        })
        .filter(|n| !n.is_empty())
        .take(MAX_NAMES)
        .collect()
}

/// Why a step failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// The name has no address.
    NameLookup,
    /// Nothing listens there, or a firewall says no.
    Refused,
    /// No way to the host or its network.
    Unreachable,
    TimedOut,
    /// Another error of the network.
    Network,
    /// The other side ended the connection in the middle of the step.
    ServerClosed,
    /// The proxy wants a sign-in it didn't get, or refused the one it got.
    ProxySignIn,
    /// The proxy answered, but opened no connection to the first host.
    ProxyRefused,
    /// The previous host couldn't connect to this one: an unknown name, a refused connection or no way there. SSH
    /// doesn't say which.
    JumpConnect,
    /// The previous host doesn't allow connections to go on through it.
    JumpForbidden,
    NoCommon(Box<NoCommon>),
    /// The other side doesn't speak SSH, or not as agreed.
    Protocol,
    /// Another key than the recorded or pinned one.
    HostKeyChanged,
    HostKeyRevoked,
    /// The key can't be compared or its certificate can't be checked.
    HostKeyUnverifiable,
    /// The question about an unknown key was answered with no.
    HostKeyNotAccepted,
    SignInRefused,
    WrongPassphrase,
    /// The server refused the channel, the terminal, the shell or SFTP.
    RequestRefused,
    Cancelled,
    /// Nobody was there for a question (an automatic reconnect).
    NeedsPerson,
    /// Settings, a file or the proxy program on this computer.
    Local,
}

impl Reason {
    pub fn category(&self) -> Category {
        match self {
            Reason::NameLookup
            | Reason::Refused
            | Reason::Unreachable
            | Reason::TimedOut
            | Reason::Network
            | Reason::ProxyRefused
            | Reason::JumpConnect => Category::Network,
            Reason::ProxySignIn
            | Reason::HostKeyChanged
            | Reason::HostKeyRevoked
            | Reason::HostKeyUnverifiable
            | Reason::SignInRefused
            | Reason::WrongPassphrase => Category::Authentication,
            Reason::NoCommon(_) | Reason::Protocol => Category::Protocol,
            Reason::ServerClosed | Reason::JumpForbidden | Reason::RequestRefused => {
                Category::Server
            }
            Reason::HostKeyNotAccepted | Reason::Cancelled | Reason::NeedsPerson => {
                Category::Cancelled
            }
            Reason::Local => Category::Local,
        }
    }

    /// The reason in the copied text (English in every language).
    pub fn words(&self) -> &'static str {
        match self {
            Reason::NameLookup => "the name was not found",
            Reason::Refused => "connection refused",
            Reason::Unreachable => "no route to the host",
            Reason::TimedOut => "no answer in time",
            Reason::Network => "network error",
            Reason::ServerClosed => "the other side closed the connection",
            Reason::ProxySignIn => "the proxy refused the sign-in",
            Reason::ProxyRefused => "the proxy opened no connection",
            Reason::JumpConnect => "the previous host could not connect",
            Reason::JumpForbidden => "the previous host does not allow it",
            Reason::NoCommon(_) => "no algorithm in common",
            Reason::Protocol => "unexpected answer",
            Reason::HostKeyChanged => "the host key is not the recorded one",
            Reason::HostKeyRevoked => "the host key is revoked",
            Reason::HostKeyUnverifiable => "the host key can't be verified",
            Reason::HostKeyNotAccepted => "the host key was not accepted",
            Reason::SignInRefused => "refused",
            Reason::WrongPassphrase => "wrong passphrase",
            Reason::RequestRefused => "refused",
            Reason::Cancelled => "cancelled",
            Reason::NeedsPerson => "needed a person",
            Reason::Local => "a problem on this computer",
        }
    }

    pub(crate) fn of_io(e: &io::Error) -> Reason {
        use io::ErrorKind as K;
        match e.kind() {
            K::ConnectionRefused => Reason::Refused,
            K::HostUnreachable | K::NetworkUnreachable | K::NetworkDown => Reason::Unreachable,
            K::TimedOut => Reason::TimedOut,
            K::UnexpectedEof | K::ConnectionReset | K::ConnectionAborted | K::BrokenPipe => {
                Reason::ServerClosed
            }
            _ => Reason::Network,
        }
    }

    pub(crate) fn of_russh(e: &russh::Error) -> Reason {
        use russh::{AlgorithmKind as A, ChannelOpenFailure as F, Error as E};
        match e {
            E::NoCommonAlgo { kind, ours, theirs } => {
                let what = match kind {
                    A::Kex => Algorithms::KeyExchange,
                    A::Key => Algorithms::HostKey,
                    A::Cipher => Algorithms::Cipher,
                    A::Mac => Algorithms::Mac,
                    A::Compression => Algorithms::Compression,
                };
                Reason::NoCommon(Box::new(NoCommon::new(what, ours, theirs)))
            }
            E::HUP | E::Disconnect | E::SendError | E::RecvError => Reason::ServerClosed,
            E::ConnectionTimeout | E::KeepaliveTimeout | E::InactivityTimeout | E::Elapsed(_) => {
                Reason::TimedOut
            }
            E::IO(e) => Reason::of_io(e),
            E::ChannelOpenFailure(F::ConnectFailed) => Reason::JumpConnect,
            E::ChannelOpenFailure(F::AdministrativelyProhibited) => Reason::JumpForbidden,
            E::ChannelOpenFailure(_) => Reason::RequestRefused,
            _ => Reason::Protocol,
        }
    }
}

impl Error {
    /// Why it failed, as far as the error's own type says. What it doesn't say (a protocol error's or a proxy's cause)
    /// is recorded where it happened, before this is asked.
    pub fn reason(&self) -> Reason {
        match self {
            Error::Config(_) | Error::KnownHosts { .. } => Reason::Local,
            Error::Timeout { .. } | Error::NoReply { .. } => Reason::TimedOut,
            Error::Network { source, .. } => Reason::of_io(source),
            Error::JumpRefused { .. } => Reason::JumpConnect,
            Error::Proxy { .. } => Reason::ProxyRefused,
            Error::HostKeyChanged { .. } | Error::HostKeyPinMismatch { .. } => {
                Reason::HostKeyChanged
            }
            Error::HostKeyRevoked { .. } => Reason::HostKeyRevoked,
            Error::HostKeyUnsupported { .. }
            | Error::HostCertificateUnreadable { .. }
            | Error::HostKeyUnverifiable { .. } => Reason::HostKeyUnverifiable,
            Error::HostKeyNotAccepted { .. } => Reason::HostKeyNotAccepted,
            Error::Cancelled { .. } => Reason::Cancelled,
            Error::AgentWaiting { .. } => Reason::NeedsPerson,
            Error::WrongPassphrase { .. } => Reason::WrongPassphrase,
            Error::AuthFailed { .. } => Reason::SignInRefused,
            Error::Protocol { .. } | Error::Channel(_) => Reason::Protocol,
            Error::ChannelOpen(_) | Error::RequestRefused(_) | Error::SftpUnavailable(_) => {
                Reason::RequestRefused
            }
            Error::Forward(_) | Error::ForwardBind { .. } => Reason::Local,
            Error::ClosedBeforeReply(_) | Error::Closed => Reason::ServerClosed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Running,
    Ok,
    Failed(Reason),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRecord {
    pub kind: StepKind,
    /// Since the attempt began.
    pub start: Duration,
    /// The step's own time, without [`Self::waited`].
    pub duration: Duration,
    /// Time spent on this computer's side: a person's answer, the SSH agent, the password store.
    pub waited: Duration,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HopRecord {
    pub role: Role,
    pub host: String,
    pub port: u16,
    /// Empty for a proxy.
    pub user: String,
    /// In their order; empty for a hop that wasn't reached.
    pub steps: Vec<StepRecord>,
    /// The server knows no strict key exchange, so the start of the connection is open to the Terrapin attack.
    pub terrapin: bool,
    /// The session has a row of ports for this host, and it was not used.
    pub not_knocked: Option<crate::knock::NotKnocked>,
}

impl HopRecord {
    /// `user@host:port`, or its place on the way without the names.
    pub fn title(&self, names: bool) -> String {
        let place = match self.role {
            Role::Proxy(_) => "proxy".to_string(),
            Role::Jump { n, .. } => format!("hop {n}"),
            Role::Target => "target".to_string(),
        };
        match (names, self.user.is_empty()) {
            (false, _) => format!("{place}, port {}", self.port),
            (true, true) => format!("{place}, {}:{}", self.host, self.port),
            (true, false) => format!("{place}, {}@{}:{}", self.user, self.host, self.port),
        }
    }
}

/// One attempt to connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub at: SystemTime,
    /// In the order of the way: the proxy, the jump hosts, the target.
    pub hops: Vec<HopRecord>,
    /// A duplicated tab: the steps up to the sign-in are those of the connection it shares, made at this time.
    pub shares: Option<SystemTime>,
    /// It failed before its first step (settings, an unreadable known_hosts file).
    pub before: Option<Reason>,
}

/// Where an attempt failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failed<'a> {
    pub hop: &'a HopRecord,
    pub step: StepKind,
    pub reason: &'a Reason,
}

impl Attempt {
    /// The step that ended the attempt. A failed SFTP is not one: the terminal goes on.
    pub fn failure(&self) -> Option<Failed<'_>> {
        self.hops.iter().find_map(|hop| {
            hop.steps.iter().find_map(|s| match &s.outcome {
                Outcome::Failed(reason) if s.kind != StepKind::Sftp => Some(Failed {
                    hop,
                    step: s.kind,
                    reason,
                }),
                _ => None,
            })
        })
    }

    pub fn is_running(&self) -> bool {
        self.hops
            .iter()
            .flat_map(|h| &h.steps)
            .any(|s| s.outcome == Outcome::Running && s.kind != StepKind::Sftp)
    }

    /// The attempt as text for a ticket, in English. Without `names`, hosts and users are "proxy", "hop 1", "target".
    pub fn report(&self, names: bool) -> String {
        let mut out = String::new();
        let clock = |t: SystemTime| {
            t.duration_since(SystemTime::UNIX_EPOCH)
                .ok()
                .and_then(|d| crate::certs::utc_minute(d.as_secs()))
                .unwrap_or_else(|| "at an unknown time".into())
        };
        let _ = write!(out, "{}: ", clock(self.at));
        match (self.failure(), &self.before) {
            (Some(f), _) => {
                let _ = writeln!(
                    out,
                    "failed at {}, {}: {} ({})",
                    f.hop.title(names),
                    f.step.name(),
                    f.reason.words(),
                    f.reason.category().name()
                );
            }
            (None, Some(r)) => {
                let _ = writeln!(
                    out,
                    "failed before the first step: {} ({})",
                    r.words(),
                    r.category().name()
                );
            }
            (None, None) if self.is_running() => out.push_str("still connecting\n"),
            (None, None) => out.push_str("connected\n"),
        }
        if let Some(t) = self.shares {
            let _ = writeln!(
                out,
                "  shares a connection made {}; its steps up to the sign-in are from then",
                clock(t)
            );
        }
        for hop in &self.hops {
            let kind = match hop.role {
                Role::Proxy(kind) => format!(" ({kind})"),
                _ => String::new(),
            };
            let _ = writeln!(out, "  {}{kind}", hop.title(names));
            if hop.steps.is_empty() {
                out.push_str("    not reached\n");
            }
            if hop.terrapin {
                out.push_str(
                    "    no strict key exchange: open to the Terrapin attack (CVE-2023-48795)\n",
                );
            }
            if let Some(why) = hop.not_knocked {
                let _ = writeln!(out, "    not knocked: {}", why.words());
            }
            for s in &hop.steps {
                let _ = write!(
                    out,
                    "    {:<34} at {:>9}  took {:>9}",
                    s.kind.name(),
                    millis(s.start),
                    millis(s.duration)
                );
                if !s.waited.is_zero() {
                    let _ = write!(out, "  waited {} here", millis(s.waited));
                }
                match &s.outcome {
                    Outcome::Running => out.push_str("  running\n"),
                    Outcome::Ok => out.push_str("  ok\n"),
                    Outcome::Failed(r) => {
                        let _ = writeln!(out, "  FAILED: {} ({})", r.words(), r.category().name());
                        if let Reason::NoCommon(n) = r {
                            let _ = writeln!(out, "      {} algorithms", n.what.name());
                            let _ = writeln!(out, "      offered here:   {}", list(&n.ours));
                            let _ = writeln!(out, "      offered there:  {}", list(&n.theirs));
                        }
                    }
                }
            }
        }
        out
    }
}

fn list(names: &[String]) -> String {
    if names.is_empty() {
        "nothing".into()
    } else {
        names.join(", ")
    }
}

/// `12 ms`, `4.21 s`.
fn millis(d: Duration) -> String {
    if d < Duration::from_secs(1) {
        format!("{} ms", d.as_millis())
    } else {
        format!("{:.2} s", d.as_secs_f64())
    }
}

/// Which hop a step belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Proxy,
    /// A host by its index in the chain; the target is last.
    Host(usize),
}

/// Writes one attempt down while it runs. Cheap to clone (all clones are the same record); [`Recorder::off`] records
/// nothing. The engine writes, anybody may read a [`Recorder::snapshot`] at any time.
#[derive(Clone, Default)]
pub struct Recorder(Option<Arc<Mutex<Inner>>>);

/// The same record, not an equal one.
impl PartialEq for Recorder {
    fn eq(&self, other: &Recorder) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}
impl Eq for Recorder {}

impl std::fmt::Debug for Recorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "Recorder(on)"
        } else {
            "Recorder(off)"
        })
    }
}

impl Recorder {
    /// A record that already holds `attempt`: for tests of what shows it. No engine writes to it.
    #[doc(hidden)]
    pub fn of(attempt: Attempt) -> Recorder {
        Recorder(Some(Arc::new(Mutex::new(Inner {
            attempt,
            began: Instant::now(),
            now: None,
        }))))
    }
}

struct Inner {
    attempt: Attempt,
    began: Instant,
    /// The step that runs: hop, kind, and since when its clock goes (`None`: it stands still for a wait).
    now: Option<Now>,
}

struct Now {
    hop: usize,
    kind: StepKind,
    since: Instant,
    waiting: bool,
}

impl Inner {
    fn index(&self, place: Place) -> usize {
        let proxy =
            matches!(self.attempt.hops.first(), Some(h) if matches!(h.role, Role::Proxy(_)));
        match place {
            Place::Proxy => 0,
            Place::Host(i) => i + usize::from(proxy),
        }
    }

    fn step(&mut self, hop: usize, kind: StepKind) -> Option<&mut StepRecord> {
        self.attempt
            .hops
            .get_mut(hop)?
            .steps
            .iter_mut()
            .find(|s| s.kind == kind)
    }

    /// Books the time since the clock last changed hands.
    fn book(&mut self) {
        let Some(now) = &mut self.now else { return };
        let (hop, kind, waiting) = (now.hop, now.kind, now.waiting);
        let passed = now.since.elapsed();
        now.since += passed;
        if let Some(s) = self.step(hop, kind) {
            if waiting {
                s.waited += passed;
            } else {
                s.duration += passed;
            }
        }
    }

    fn end(&mut self, outcome: Outcome) -> bool {
        self.book();
        let Some(now) = self.now.take() else {
            return false;
        };
        if let Some(s) = self.step(now.hop, now.kind) {
            s.outcome = outcome;
        }
        true
    }

    fn begin(&mut self, hop: usize, kind: StepKind) {
        self.end(Outcome::Ok);
        let start = self.began.elapsed();
        let Some(record) = self.attempt.hops.get_mut(hop) else {
            return;
        };
        match record.steps.iter_mut().find(|s| s.kind == kind) {
            // The key exchange goes on after the host key was checked.
            Some(s) => s.outcome = Outcome::Running,
            None => {
                let at = record.steps.partition_point(|s| s.kind < kind);
                record.steps.insert(
                    at,
                    StepRecord {
                        kind,
                        start,
                        duration: Duration::ZERO,
                        waited: Duration::ZERO,
                        outcome: Outcome::Running,
                    },
                );
            }
        }
        self.now = Some(Now {
            hop,
            kind,
            since: Instant::now(),
            waiting: false,
        });
    }
}

impl Recorder {
    /// Records nothing.
    pub const fn off() -> Recorder {
        Recorder(None)
    }

    /// A record for one attempt that starts now.
    pub fn new() -> Recorder {
        Recorder(Some(Arc::new(Mutex::new(Inner {
            attempt: Attempt {
                at: SystemTime::now(),
                hops: Vec::new(),
                shares: None,
                before: None,
            },
            began: Instant::now(),
            now: None,
        }))))
    }

    pub fn is_on(&self) -> bool {
        self.0.is_some()
    }

    fn lock(&self) -> Option<MutexGuard<'_, Inner>> {
        self.0
            .as_ref()
            .map(|m| m.lock().unwrap_or_else(|p| p.into_inner()))
    }

    /// The attempt as it stands; `None` for a recorder that is off.
    pub fn snapshot(&self) -> Option<Attempt> {
        let mut inner = self.lock()?;
        inner.book();
        Some(inner.attempt.clone())
    }

    /// A new record for a tab that shares this one's connection: what happened up to the sign-in, and nothing of the
    /// other tab's shell or files.
    pub fn sharing(&self) -> Recorder {
        let new = Recorder::new();
        if let (Some(from), Some(mut to)) = (self.snapshot(), new.lock()) {
            to.attempt.shares = Some(from.shares.unwrap_or(from.at));
            to.attempt.hops = from.hops;
            for h in &mut to.attempt.hops {
                h.steps.retain(|s| s.kind <= StepKind::SignIn);
            }
        }
        new
    }

    /// What the key exchange with `place` came to.
    pub(crate) fn terrapin(&self, place: Place, open: bool) {
        let Some(mut inner) = self.lock() else { return };
        let hop = inner.index(place);
        if let Some(h) = inner.attempt.hops.get_mut(hop) {
            h.terrapin = open;
        }
    }

    pub(crate) fn not_knocked(&self, place: Place, why: crate::knock::NotKnocked) {
        let Some(mut inner) = self.lock() else { return };
        let hop = inner.index(place);
        if let Some(h) = inner.attempt.hops.get_mut(hop) {
            h.not_knocked = Some(why);
        }
    }

    /// The way to the target, before the first step. `proxy`: its kind, host and port.
    pub(crate) fn route(&self, proxy: Option<(&'static str, &str, u16)>, hops: &[HopLabel]) {
        let Some(mut inner) = self.lock() else { return };
        let hop = |role, host: &str, port, user: &str| HopRecord {
            role,
            host: host.chars().take(255).collect(),
            port,
            user: user.chars().take(255).collect(),
            steps: Vec::new(),
            terrapin: false,
            not_knocked: None,
        };
        let proxy = proxy.map(|(kind, host, port)| hop(Role::Proxy(kind), host, port, ""));
        let hosts = hops.iter().map(|h| {
            let role = if h.is_target() {
                Role::Target
            } else {
                Role::Jump {
                    n: h.index + 1,
                    of: h.count - 1,
                }
            };
            hop(role, &h.host, h.port, &h.user)
        });
        inner.attempt.hops = proxy.into_iter().chain(hosts).take(MAX_HOPS).collect();
    }

    /// The running step is done and `kind` of `place` begins.
    pub(crate) fn enter(&self, place: Place, kind: StepKind) {
        if let Some(mut inner) = self.lock() {
            let hop = inner.index(place);
            inner.begin(hop, kind);
        }
    }

    /// [`Recorder::enter`] for a step on the target.
    pub(crate) fn enter_target(&self, kind: StepKind) {
        if let Some(mut inner) = self.lock()
            && let Some(hop) = inner.attempt.hops.len().checked_sub(1)
        {
            inner.begin(hop, kind);
        }
    }

    /// The running step is done; nothing follows for now.
    pub(crate) fn done(&self) {
        if let Some(mut inner) = self.lock() {
            inner.end(Outcome::Ok);
        }
    }

    /// The running step failed. The first reason stays: what follows from it changes nothing.
    pub(crate) fn fail(&self, reason: Reason) {
        let Some(mut inner) = self.lock() else { return };
        // The name lookup has one way to fail, whatever the system calls it.
        let reason = match (&inner.now, reason) {
            (Some(n), Reason::Network | Reason::Refused) if n.kind == StepKind::Dns => {
                Reason::NameLookup
            }
            (_, r) => r,
        };
        let failed = inner.end(Outcome::Failed(reason.clone()));
        let untouched = inner.attempt.hops.iter().all(|h| h.steps.is_empty());
        if !failed && untouched && inner.attempt.before.is_none() {
            inner.attempt.before = Some(reason);
        }
    }

    /// A row of steps is over, well or with `error`.
    pub(crate) fn ended(&self, error: Option<&Error>) {
        match error {
            Some(e) => self.fail(e.reason()),
            None => self.done(),
        }
    }

    /// `kind` runs at `place` now.
    pub(crate) fn runs(&self, place: Place, kind: StepKind) -> bool {
        self.lock().is_some_and(|inner| {
            let hop = inner.index(place);
            matches!(&inner.now, Some(n) if n.hop == hop && n.kind == kind)
        })
    }

    /// Until the guard goes, time counts as waiting on this computer's side.
    pub(crate) fn wait(&self) -> Waiting {
        self.set_waiting(true);
        Waiting(self.clone())
    }

    fn set_waiting(&self, waiting: bool) {
        if let Some(mut inner) = self.lock() {
            inner.book();
            if let Some(n) = &mut inner.now {
                n.waiting = waiting;
            }
        }
    }

    /// Time already spent waiting for what this step needed.
    pub(crate) fn add_waited(&self, waited: Duration) {
        if let Some(mut inner) = self.lock()
            && let Some((hop, kind)) = inner.now.as_ref().map(|n| (n.hop, n.kind))
            && let Some(s) = inner.step(hop, kind)
        {
            s.waited += waited;
        }
    }

    /// A step that is still running when this goes was cancelled: the tab was closed.
    pub(crate) fn guard(&self) -> CancelGuard {
        CancelGuard(self.clone())
    }

    /// SFTP on the target, beside whatever else runs there.
    pub(crate) fn sftp(&self) -> SftpStep {
        let began = Instant::now();
        let start = self.lock().map(|i| i.began.elapsed()).unwrap_or_default();
        let step = SftpStep {
            rec: self.clone(),
            start,
            began,
            told: false,
        };
        step.write(Outcome::Running);
        step
    }
}

pub(crate) struct Waiting(Recorder);
impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.set_waiting(false);
    }
}

pub(crate) struct CancelGuard(Recorder);
impl Drop for CancelGuard {
    fn drop(&mut self) {
        if let Some(mut inner) = self.0.lock() {
            inner.end(Outcome::Failed(Reason::Cancelled));
        }
    }
}

pub(crate) struct SftpStep {
    rec: Recorder,
    start: Duration,
    began: Instant,
    told: bool,
}

impl SftpStep {
    fn write(&self, outcome: Outcome) {
        let Some(mut inner) = self.rec.lock() else {
            return;
        };
        let Some(target) = inner.attempt.hops.last_mut() else {
            return;
        };
        target.steps.retain(|s| s.kind != StepKind::Sftp);
        target.steps.push(StepRecord {
            kind: StepKind::Sftp,
            start: self.start,
            duration: self.began.elapsed(),
            waited: Duration::ZERO,
            outcome,
        });
    }

    pub(crate) fn finish(mut self, failed: Option<Reason>) {
        self.told = true;
        self.write(failed.map_or(Outcome::Ok, Outcome::Failed));
    }
}

impl Drop for SftpStep {
    fn drop(&mut self) {
        if !self.told {
            self.write(Outcome::Failed(Reason::Cancelled));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(n: usize) -> Vec<HopLabel> {
        (0..n)
            .map(|index| HopLabel {
                index,
                count: n,
                host: format!("host{index}.example"),
                port: 22,
                user: "ops".into(),
            })
            .collect()
    }

    fn kinds(h: &HopRecord) -> Vec<StepKind> {
        h.steps.iter().map(|s| s.kind).collect()
    }

    /// Waiting for a person is not the server's time.
    #[test]
    fn a_wait_is_counted_apart() {
        let r = Recorder::new();
        r.route(None, &labels(1));
        r.enter(Place::Host(0), StepKind::SignIn);
        {
            let _w = r.wait();
            std::thread::sleep(Duration::from_millis(120));
        }
        r.done();
        let a = r.snapshot().unwrap();
        let s = &a.hops[0].steps[0];
        assert!(s.waited >= Duration::from_millis(120), "{s:?}");
        assert!(s.duration < Duration::from_millis(100), "{s:?}");
        assert_eq!(s.outcome, Outcome::Ok);
    }

    /// The host key is checked inside the key exchange: that goes on afterwards, as one step.
    #[test]
    fn the_key_exchange_goes_on_after_the_host_key() {
        let r = Recorder::new();
        r.route(None, &labels(1));
        let h = Place::Host(0);
        r.enter(h, StepKind::KeyExchange);
        r.enter(h, StepKind::HostKey);
        r.enter(h, StepKind::KeyExchange);
        r.enter(h, StepKind::SignIn);
        r.done();
        let a = r.snapshot().unwrap();
        assert_eq!(
            kinds(&a.hops[0]),
            [StepKind::KeyExchange, StepKind::HostKey, StepKind::SignIn]
        );
        assert!(a.hops[0].steps.iter().all(|s| s.outcome == Outcome::Ok));
    }

    #[test]
    fn the_first_reason_stays_and_a_closed_tab_is_a_cancel() {
        let r = Recorder::new();
        r.route(None, &labels(2));
        r.enter(Place::Host(1), StepKind::JumpChannel);
        r.fail(Reason::JumpConnect);
        r.fail(Reason::Protocol);
        drop(r.guard());
        let a = r.snapshot().unwrap();
        let f = a.failure().unwrap();
        assert_eq!(
            (f.step, f.reason),
            (StepKind::JumpChannel, &Reason::JumpConnect)
        );
        assert_eq!(f.hop.role, Role::Target);
        assert!(a.hops[0].steps.is_empty());

        let r = Recorder::new();
        r.route(None, &labels(1));
        let g = r.guard();
        r.enter(Place::Host(0), StepKind::Tcp);
        drop(g);
        let a = r.snapshot().unwrap();
        assert_eq!(a.failure().unwrap().reason, &Reason::Cancelled);
    }

    /// REG-039's other half: a server picks its algorithm names, so they are cleaned, cut and counted.
    #[test]
    fn a_servers_algorithm_names_are_cleaned_and_bounded() {
        let mut theirs = vec![
            "ext-info-s".to_string(),
            "evil\u{1b}[31m\nname".to_string(),
            "x".repeat(5000),
        ];
        theirs.extend((0..500).map(|i| format!("alg-{i}")));
        let n = NoCommon::new(
            Algorithms::KeyExchange,
            &["curve25519-sha256".into()],
            &theirs,
        );
        assert_eq!(n.ours, ["curve25519-sha256"]);
        assert_eq!(n.theirs.len(), MAX_NAMES);
        assert_eq!(n.theirs[0], "evil?[31m?name");
        assert_eq!(n.theirs[1].len(), MAX_NAME);
        assert!(
            n.theirs
                .iter()
                .all(|t| t.chars().all(|c| c.is_ascii_graphic()))
        );
    }

    #[test]
    fn a_shared_connection_brings_its_steps_but_not_the_other_tabs_shell() {
        let r = Recorder::new();
        r.route(None, &labels(1));
        r.enter(Place::Host(0), StepKind::SignIn);
        r.enter_target(StepKind::Channel);
        r.enter_target(StepKind::Shell);
        r.done();
        r.sftp().finish(None);
        let s = r.sharing();
        assert_ne!(r, s);
        let a = s.snapshot().unwrap();
        assert!(a.shares.is_some());
        assert_eq!(kinds(&a.hops[0]), [StepKind::SignIn]);
        assert_eq!(r.snapshot().unwrap().hops[0].steps.len(), 4);
    }

    /// SFTP runs beside the terminal: its failure is shown, and is not the connection's.
    #[test]
    fn a_failed_sftp_does_not_fail_the_connection() {
        let r = Recorder::new();
        r.route(None, &labels(1));
        r.enter_target(StepKind::Shell);
        r.done();
        r.sftp().finish(Some(Reason::RequestRefused));
        let a = r.snapshot().unwrap();
        assert!(a.failure().is_none());
        assert!(a.report(false).contains("FAILED: refused (server)"));
        assert!(a.report(false).contains(": connected\n"));
    }

    #[test]
    fn off_records_nothing() {
        let r = Recorder::off();
        r.route(None, &labels(1));
        r.enter(Place::Host(0), StepKind::Tcp);
        r.fail(Reason::Refused);
        r.sftp().finish(None);
        assert!(r.snapshot().is_none() && !r.is_on());
    }

    #[test]
    fn a_report_has_names_only_when_asked() {
        let r = Recorder::new();
        r.route(Some(("SOCKS5", "proxy.example", 1080)), &labels(2));
        r.enter(Place::Proxy, StepKind::Proxy);
        r.enter(Place::Host(0), StepKind::KeyExchange);
        r.fail(Reason::TimedOut);
        let a = r.snapshot().unwrap();
        let (plain, named) = (a.report(false), a.report(true));
        assert!(
            !plain.contains("example") && !plain.contains("ops"),
            "{plain}"
        );
        for part in [
            "proxy, port 1080 (SOCKS5)",
            "hop 1, port 22",
            "target, port 22",
        ] {
            assert!(plain.contains(part), "{part} in {plain}");
        }
        assert!(
            plain.contains("failed at hop 1, port 22, key exchange: no answer in time (network)")
        );
        assert!(plain.contains("not reached"));
        assert!(
            named.contains("hop 1, ops@host0.example:22") && named.contains("proxy.example:1080")
        );
    }
}
