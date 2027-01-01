//! The exec runner on the built-in SSH engine (B5, B6, B8).
//!
//! Per host: connect (a separate connection; a run never touches a live terminal), authenticate with only the method
//! shown at Preview, open one `exec` channel with the exact command, close stdin at once, collect stdout and stderr
//! (capped, head and tail kept), wait for the exit status within the per-host time limit, disconnect.
//!
//! Never during a run: a prompt (password, passphrase, keyboard-interactive), an unknown or changed host key accepted,
//! a stored password sent to a jump host or to a host other than the plan's, agent forwarding, X11, port forwarding,
//! a PTY. Concurrency is bounded (a semaphore); a stop rule stops starting hosts while those in flight finish;
//! cancellation closes running channels and reports them as "sent, outcome unknown" (closing a channel without a TTY
//! usually does not stop the remote process).

use crate::ledger::{Ledger, Pass, Stopped, uses};
use crate::outcome::{Capture, Failure, HostResult, HostState, STREAM_CAP, StopTracker};
use crate::plan::{AuthPlan, Endpoint, HopPlan, Target};
use myxterm_ssh::{
    AgentSource, Answer, AuthMethods, Broker, ChannelEvent, ConnectConfig, ConnectPhase,
    Connection, Error as SshError, HopConfig, HopLabel, HostKeyStatus, Keepalive, Notice, Prompt,
    PromptKind, Secret, connect,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::{Semaphore, watch};

/// Where stored passwords come from (the app's vault adapter). Called off the async workers (blocking pool).
pub trait Secrets: Send + Sync + 'static {
    /// The password of saved credential `credential`, only if its scope allows `host` and its user is `user`. `prod`:
    /// the host's session is PROD or has no environment (then an any-host credential is never released).
    fn password(&self, credential: &str, host: &str, user: &str, prod: bool) -> Option<Secret>;
    /// Whether the host key of `host:port` was replaced and nobody signed in to it from a tab since: no saved password
    /// goes there, although known_hosts has the key (HOST_KEY_REPLACE_R3). Asked right before a release.
    fn host_key_replaced(&self, host: &str, port: u16) -> bool;
}

/// No stored passwords (tests, or a locked store: hosts that need one fail with "sign-in failed").
pub struct NoSecrets;

impl Secrets for NoSecrets {
    fn password(&self, _: &str, _: &str, _: &str, _: bool) -> Option<Secret> {
        None
    }
    fn host_key_replaced(&self, _: &str, _: u16) -> bool {
        false
    }
}

/// Engine settings for one stage.
#[derive(Debug, Clone)]
pub struct ExecSettings {
    pub concurrency: usize,
    /// TCP connect, key exchange and authentication, per hop.
    pub connect_timeout: Duration,
    /// Authentication alone, when it may take longer than [`Self::connect_timeout`]; `None`: the engine's usual time.
    pub sign_in_timeout: Option<Duration>,
    /// From the exec request to the exit status.
    pub exec_timeout: Duration,
    pub known_hosts: Vec<PathBuf>,
    /// Where the agent is, for hops whose plan is [`AuthPlan::Agent`]. Other hops never contact it.
    pub agent: AgentSource,
    /// Kept per stream (head and tail).
    pub stream_cap: usize,
}

impl ExecSettings {
    pub fn new(known_hosts: Vec<PathBuf>) -> ExecSettings {
        ExecSettings {
            concurrency: crate::flow::DEFAULT_CONCURRENCY,
            connect_timeout: Duration::from_secs(15),
            sign_in_timeout: None,
            exec_timeout: crate::flow::DEFAULT_TIMEOUT,
            known_hosts,
            agent: AgentSource::Env,
            stream_cap: STREAM_CAP,
        }
    }
}

/// What the runner reports, in order. Every target of the stage gets exactly one terminal `Host` event, then
/// `StageDone` comes last.
#[derive(Debug, Clone)]
pub enum RunEvent {
    Host {
        target: usize,
        result: Box<HostResult>,
    },
    StageDone {
        cancelled: bool,
    },
}

/// A running stage. Dropping it cancels the stage (closing the tab or the window behaves as Cancel, B8).
pub struct StageHandle {
    cancel: watch::Sender<bool>,
}

impl StageHandle {
    /// Queued hosts are not started; running channels are closed (their outcome is unknown).
    pub fn cancel(&self) {
        let _ = self.cancel.send(true);
    }
}

impl Drop for StageHandle {
    fn drop(&mut self) {
        let _ = self.cancel.send(true);
    }
}

fn hop_config(e: &Endpoint, auth: &AuthPlan) -> HopConfig {
    let mut h = HopConfig::new(e.host.clone(), e.port, e.user.clone());
    let none = AuthMethods {
        agent: false,
        key_files: false,
        password: false,
        keyboard_interactive: false,
    };
    h.methods = match auth {
        AuthPlan::Agent => AuthMethods {
            agent: true,
            ..none
        },
        AuthPlan::KeyFiles { files } => {
            h.identity_files = files.clone();
            AuthMethods {
                key_files: true,
                ..none
            }
        }
        AuthPlan::StoredPassword { .. } => AuthMethods {
            password: true,
            ..none
        },
    };
    h
}

/// The engine configuration for one target: only the planned method per hop, agent contacted only when a hop plans
/// it, short keepalive so a lost network is noticed.
pub fn connect_config(t: &Target, s: &ExecSettings) -> ConnectConfig {
    let mut target = hop_config(&t.endpoint, &t.auth);
    target.certificate_files = t.certificates.clone();
    let mut c = ConnectConfig::new(target, s.known_hosts.clone());
    c.jumps = t
        .jumps
        .iter()
        .map(|h: &HopPlan| hop_config(&h.endpoint, &h.auth))
        .collect();
    let wants_agent =
        t.auth == AuthPlan::Agent || t.jumps.iter().any(|h| h.auth == AuthPlan::Agent);
    c.agent = if wants_agent {
        s.agent.clone()
    } else {
        AgentSource::Disabled
    };
    c.timeout = s.connect_timeout;
    if let Some(t) = s.sign_in_timeout {
        c.sign_in_timeout = t;
    }
    c.keepalive = Some(Keepalive {
        interval: Duration::from_secs(15),
        max_missed: 2,
    });
    // A confirm-on-use or touch key would wait for a person; don't let it hold a slot for minutes (B5).
    c.agent_sign_timeout = Duration::from_secs(20);
    c
}

/// Why a host whose replaced key nobody signed in to gets no saved password.
const KEY_REPLACED: &str = "its key was replaced and nobody has signed in to it since, so the saved password wasn't sent. Sign in to this host from a tab first, then run again";

/// A signature that an SSH agent holds longer than this waits for a person, as in an automatic reconnect.
const UNATTENDED_AGENT_SIGN: Duration = Duration::from_secs(4);

/// Answers every prompt without asking anyone (B5).
struct RunBroker {
    endpoint: Endpoint,
    /// PROD or no environment: treated as PROD by the release rules.
    prod: bool,
    auth: AuthPlan,
    secrets: Arc<dyn Secrets>,
    released: AtomicBool,
    /// The saved password left this computer.
    sent: AtomicBool,
    /// The saved password was held back because the host's key was replaced.
    key_replaced: AtomicBool,
    note: Mutex<Option<String>>,
    gate: Option<Gate>,
    /// The hosts on the way, nearest first.
    jumps: Vec<HopPlan>,
    /// What runs now, for the ledger.
    at: Mutex<Under>,
}

/// What a sign-in without a run is held to.
#[derive(Clone)]
pub struct Gate {
    pub ledger: Arc<Ledger>,
    /// Whether the software that calls itself so is signed in to at all. Asked before anything is sent.
    pub server: fn(&str) -> bool,
}

#[derive(Default)]
enum Under {
    /// Nothing of a sign-in has been sent to the hop that is connected to.
    #[default]
    Way,
    /// A sign-in runs: to the target or to a host on the way.
    SigningIn {
        pass: Option<Pass>,
        target: bool,
        since: std::time::Instant,
    },
    Held(Stopped),
    OtherServer,
}

/// Why [`sign_in`] gave no connection.
#[derive(Debug, Clone, PartialEq)]
pub struct NotIn {
    pub state: HostState,
    /// It ended after a sign-in had begun, on the target or on the way: whatever the reason is called, trying again
    /// means signing in again.
    pub signing_in: bool,
    /// Nothing was sent: what it would have used is stopped.
    pub held: Option<Stopped>,
    /// Nothing was sent: [`Gate::server`] said no.
    pub other_server: bool,
}

impl RunBroker {
    fn under(&self) -> std::sync::MutexGuard<'_, Under> {
        self.at.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The sign-in that ran has ended, and how the whole attempt did.
    fn ended(&self, e: &SshError, state: HostState) -> NotIn {
        let mut r = NotIn {
            state,
            signing_in: false,
            held: None,
            other_server: false,
        };
        match std::mem::take(&mut *self.under()) {
            Under::Way => {}
            Under::Held(s) => r.held = Some(s),
            Under::OtherServer => r.other_server = true,
            Under::SigningIn {
                pass,
                target,
                since,
            } => {
                r.signing_in = true;
                let waited = matches!(e, SshError::AgentWaiting { .. } | SshError::Timeout { .. });
                self.settle(pass, target, since, waited);
            }
        }
        r
    }

    /// Gives the pass of a sign-in back that wasn't taken: what may have gone out, or waits for somebody, is stopped.
    fn settle(&self, pass: Option<Pass>, target: bool, since: std::time::Instant, waited: bool) {
        let spent = match &self.auth {
            AuthPlan::StoredPassword { .. } if target => self.sent.load(Ordering::SeqCst),
            // A key that is refused says nothing about the agent; an agent that waits for somebody does.
            _ => waited || since.elapsed() >= UNATTENDED_AGENT_SIGN,
        };
        if let Some(p) = pass.filter(|_| !spent) {
            p.fine();
        }
    }

    fn note(&self, s: String) {
        if let Ok(mut n) = self.note.lock() {
            n.get_or_insert(s);
        }
    }

    fn take_note(&self) -> Option<String> {
        self.note.lock().ok().and_then(|mut n| n.take())
    }
}

/// The attempt was given up in the middle.
impl Drop for RunBroker {
    fn drop(&mut self) {
        let at = self.at.get_mut().unwrap_or_else(|p| p.into_inner());
        if let Under::SigningIn {
            pass,
            target,
            since,
        } = std::mem::take(at)
        {
            self.settle(pass, target, since, false);
        }
    }
}

impl Broker for RunBroker {
    async fn prompt(&self, p: Prompt) -> Answer {
        match &p.kind {
            PromptKind::HostKey {
                fingerprint,
                authority,
                ..
            } => {
                self.note(match authority {
                    Some(gap) => format!(
                        "{} is not trusted: {} says it proves itself with a certificate, but {}",
                        p.hop.host, gap.line, gap.problem
                    ),
                    None => format!(
                        "{} ({fingerprint}) is not in known_hosts: connect to it once in a terminal to check and trust its key",
                        p.hop.host
                    ),
                });
                // Not accepted (never Cancel here, so the engine reports it as a host-key failure).
                Answer::SkipKey
            }
            PromptKind::Password => {
                let AuthPlan::StoredPassword { credential, .. } = &self.auth else {
                    self.note(
                        "the server asked for a password; this host's plan doesn't use one".into(),
                    );
                    return Answer::Cancel;
                };
                if p.host_key_status.is_some_and(HostKeyStatus::held) {
                    self.note(
                        "the saved password wasn't sent: known_hosts has another key for this host or a line that can't be read, or its certificate names it only through a pattern"
                            .into(),
                    );
                    return Answer::Cancel;
                }
                let e = &self.endpoint;
                let for_plan = p.hop.is_target()
                    && p.hop.host == e.host
                    && p.hop.port == e.port
                    && p.hop.user == e.user;
                if !for_plan
                    || !p.may_release_stored_secret()
                    || self.released.swap(true, Ordering::SeqCst)
                {
                    self.note(
                        "the saved password can only be sent once, to this host's own sign-in"
                            .into(),
                    );
                    return Answer::Cancel;
                }
                if self.secrets.host_key_replaced(&e.host, e.port) {
                    self.key_replaced.store(true, Ordering::SeqCst);
                    return Answer::Cancel;
                }
                let prod = self.prod;
                let (secrets, cred, host, user) = (
                    self.secrets.clone(),
                    credential.clone(),
                    e.host.clone(),
                    e.user.clone(),
                );
                let got = tokio::task::spawn_blocking(move || {
                    secrets.password(&cred, &host, &user, prod)
                })
                .await
                .ok()
                .flatten();
                match got {
                    Some(s) => {
                        self.sent.store(true, Ordering::SeqCst);
                        Answer::Secret(s)
                    }
                    None => {
                        self.note("the saved password isn't available (credential store locked, or not allowed for this host)".into());
                        Answer::Cancel
                    }
                }
            }
            PromptKind::KeyPassphrase { path, .. } => {
                self.note(format!(
                    "{} is passphrase-protected; unlock it in the agent first",
                    path.display()
                ));
                Answer::SkipKey
            }
            PromptKind::KeyboardInteractive { .. } => {
                self.note(
                    "the server asked an interactive question (one-time code or similar)".into(),
                );
                Answer::Cancel
            }
        }
    }

    fn notice(&self, _hop: &HopLabel, notice: Notice) {
        // This hop took the sign-in: what it used is free for the next host.
        if matches!(notice, Notice::Phase(ConnectPhase::Authenticated))
            && let Under::SigningIn { pass: Some(p), .. } = std::mem::take(&mut *self.under())
        {
            p.fine();
        }
    }

    async fn admit(&self, hop: &HopLabel, server: &str) -> bool {
        let target = hop.is_target();
        let mut pass = None;
        if let Some(gate) = &self.gate {
            // The hosts on the way only carry the connection: any SSH server does that.
            if target && !(gate.server)(server) {
                *self.under() = Under::OtherServer;
                return false;
            }
            let plan = match self.jumps.get(hop.index).filter(|_| !target) {
                Some(j) => uses(&j.auth, &j.endpoint),
                None => uses(&self.auth, &self.endpoint),
            };
            match gate.ledger.enter(plan, self.endpoint.display()).await {
                Ok(p) => pass = Some(p),
                Err(s) => {
                    *self.under() = Under::Held(s);
                    return false;
                }
            }
        }
        *self.under() = Under::SigningIn {
            pass,
            target,
            since: std::time::Instant::now(),
        };
        true
    }
}

fn classify(e: &SshError, note: Option<String>) -> HostState {
    let f = match e {
        SshError::Timeout { .. } => return HostState::TimedOut { sent: false },
        SshError::Network { .. } | SshError::JumpRefused { .. } => Failure::Network(e.to_string()),
        SshError::HostKeyChanged { .. }
        | SshError::HostKeyRevoked { .. }
        | SshError::HostKeyUnsupported { .. }
        | SshError::HostCertificateUnreadable { .. }
        | SshError::HostKeyUnverifiable { .. } => Failure::HostKey(e.to_string()),
        SshError::HostKeyNotAccepted { .. } => {
            Failure::HostKey(note.unwrap_or_else(|| e.to_string()))
        }
        SshError::Cancelled { .. }
        | SshError::WrongPassphrase { .. }
        | SshError::AuthFailed { .. } => Failure::Auth(match note {
            Some(n) => format!("{e}: {n}"),
            None => e.to_string(),
        }),
        SshError::Protocol { .. } => Failure::Network(e.to_string()),
        _ => Failure::Other(e.to_string()),
    };
    HostState::NotStarted { failure: f }
}

async fn cancelled(mut rx: watch::Receiver<bool>) {
    let _ = rx.wait_for(|c| *c).await;
    // A dropped sender means the stage was dropped: same as cancel.
}

/// After the exit status arrives, wait at most this long for the channel to close (a background process that kept
/// the pipes open holds it, C7).
pub const EXIT_GRACE: Duration = Duration::from_secs(2);

/// Hosts that are still signing in, counted against the always-on sign-in stop (S3): a new host starts only while
/// failures in a row plus hosts still signing in stay below [`AUTH_FAILURE_STOP`], so concurrency can never push
/// the number of failed logins past it.
#[derive(Default)]
struct AuthGate {
    signing_in: Mutex<usize>,
    changed: tokio::sync::Notify,
}

impl AuthGate {
    fn release(&self, done: &AtomicBool) {
        if !done.swap(true, Ordering::SeqCst) {
            let mut n = self.signing_in.lock().unwrap_or_else(|p| p.into_inner());
            *n = n.saturating_sub(1);
            drop(n);
            self.changed.notify_waiters();
        }
    }
}

/// Connects and signs in to one target with the rules of a run (only the planned method, no question to anybody, only a
/// trusted host key, a saved password once and only to the target's own sign-in) and sends nothing. The state of a
/// failure is [`HostState::NotStarted`] or [`HostState::TimedOut`]. Dropping the future ends the attempt.
///
/// With a `gate` nobody started this for one host by hand: only what needs nobody at the keyboard is used, one sign-in
/// at a time with the same secret, and none with one that was refused before (see [`crate::ledger`]).
pub async fn sign_in(
    t: &Target,
    s: &ExecSettings,
    secrets: Arc<dyn Secrets>,
    gate: Option<Gate>,
) -> Result<Connection, NotIn> {
    let mut config = connect_config(t, s);
    if gate.is_some() {
        // An agent that takes longer than a machine would is asking somebody. Unattended there would be no password.
        config.agent_sign_timeout = UNATTENDED_AGENT_SIGN;
        config.unattended = !matches!(t.auth, AuthPlan::StoredPassword { .. });
    }
    let broker = Arc::new(RunBroker {
        endpoint: t.endpoint.clone(),
        prod: !matches!(t.env, crate::plan::Env::Other(_)),
        auth: t.auth.clone(),
        secrets,
        released: AtomicBool::new(false),
        sent: AtomicBool::new(false),
        key_replaced: AtomicBool::new(false),
        note: Mutex::new(None),
        gate,
        jumps: t.jumps.clone(),
        at: Mutex::default(),
    });
    connect(config, broker.clone()).await.map_err(|e| {
        let state = match broker.key_replaced.load(Ordering::SeqCst) {
            // Nothing was sent and no sign-in failed: it doesn't count towards the stop after failed sign-ins.
            true => HostState::NotStarted {
                failure: Failure::HostKey(KEY_REPLACED.into()),
            },
            false => classify(&e, broker.take_note()),
        };
        broker.ended(&e, state)
    })
}

async fn run_host(
    t: Target,
    command: Arc<str>,
    s: Arc<ExecSettings>,
    secrets: Arc<dyn Secrets>,
    cancel: watch::Receiver<bool>,
    gate: Arc<AuthGate>,
    signed_in: Arc<AtomicBool>,
) -> HostResult {
    let started = Instant::now();
    let done = |mut r: HostResult| {
        r.duration = Some(started.elapsed());
        r
    };
    let conn = tokio::select! {
        r = sign_in(&t, &s, secrets, None) => r,
        () = cancelled(cancel.clone()) => return done(HostResult::new(HostState::Cancelled { sent: false })),
    };
    let conn = match conn {
        Ok(c) => c,
        Err(why) => return done(HostResult::new(why.state)),
    };
    gate.release(&signed_in);
    let mut result = HostResult::new(HostState::Running);
    if let Some(target_hop) = conn.hops().last() {
        result.host_key = Some(target_hop.host_key.fingerprint());
    }
    result.connected_ip = match conn.hops().first().and_then(|h| h.peer_addr) {
        Some(a) if t.jumps.is_empty() => Some(a.ip().to_string()),
        Some(a) => Some(format!("via {}", a.ip())),
        None => None,
    };
    let exec = tokio::select! {
        r = conn.exec_command(&command) => r,
        () = cancelled(cancel.clone()) => {
            // The request may already be on the wire.
            result.state = HostState::Cancelled { sent: true };
            conn.disconnect().await;
            return done(result);
        }
    };
    let mut exec = match exec {
        Ok(x) => x,
        Err(f) => {
            result.state = match (&f.error, f.sent) {
                (SshError::RequestRefused(_), _) => HostState::NotStarted {
                    failure: Failure::ExecRefused("the server refused the exec request".into()),
                },
                (_, false) => HostState::NotStarted {
                    failure: Failure::Other(f.error.to_string()),
                },
                (_, true) => HostState::OutcomeUnknown {
                    why: format!("sent, no reply: {}", f.error),
                },
            };
            conn.disconnect().await;
            return done(result);
        }
    };
    let mut out = Capture::new(s.stream_cap);
    let mut err = Capture::new(s.stream_cap);
    let mut exit = None;
    let mut signal = None;
    let deadline = tokio::time::sleep(s.exec_timeout);
    tokio::pin!(deadline);
    let cancel_fut = cancelled(cancel.clone());
    tokio::pin!(cancel_fut);
    let mut end: Option<HostState> = None;
    let shorten = |d: std::pin::Pin<&mut tokio::time::Sleep>| {
        let grace = tokio::time::Instant::now() + EXIT_GRACE;
        if grace < d.deadline() {
            d.reset(grace);
        }
    };
    loop {
        tokio::select! {
            ev = exec.recv() => match ev {
                Some(ChannelEvent::Data(d)) => out.push(&d),
                Some(ChannelEvent::Stderr(d)) => err.push(&d),
                Some(ChannelEvent::ExitStatus(c)) => {
                    exit = Some(c);
                    shorten(deadline.as_mut());
                }
                Some(ChannelEvent::ExitSignal { signal: sig, .. }) => {
                    signal = Some(sig);
                    shorten(deadline.as_mut());
                }
                Some(ChannelEvent::Eof) => {}
                None => break,
            },
            () = &mut deadline => { end = Some(HostState::TimedOut { sent: true }); break; }
            () = &mut cancel_fut => { end = Some(HostState::Cancelled { sent: true }); break; }
        }
    }
    let known = exit.is_some() || signal.is_some();
    if end.is_some() && known {
        // The command ended; only the channel stayed open (C7). Never "outcome unknown" with an exit status in hand.
        result.note = Some(
            "the command exited but the channel stayed open (a background process may hold its output); later output is not kept".into(),
        );
        end = None;
    }
    if end.is_none() && !known {
        // Ended without an exit status: give a dropped transport a moment to say so.
        let _ = tokio::time::timeout(Duration::from_millis(500), conn.closed()).await;
    }
    result.state = match end {
        Some(s) => s,
        None if known => HostState::Finished { exit, signal },
        None if conn.is_closed() => HostState::OutcomeUnknown {
            why: "the connection was lost before the command ended".into(),
        },
        None => HostState::Finished {
            exit: None,
            signal: None,
        },
    };
    result.stdout = out.finish();
    result.stderr = err.finish();
    drop(exec);
    conn.disconnect().await;
    done(result)
}

/// Runs `targets` (one stage) on `rt`. `tracker` is the flow's stop tracker at the start of the stage: the runner
/// applies the same rules in the same order, so a rule that fires stops starting hosts at once. `sink` receives every
/// event (from runtime threads; forward it to the UI thread).
pub fn run_stage(
    rt: &Handle,
    targets: Vec<Target>,
    command: Arc<str>,
    settings: ExecSettings,
    secrets: Arc<dyn Secrets>,
    tracker: StopTracker,
    sink: impl Fn(RunEvent) + Send + Sync + 'static,
) -> StageHandle {
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let settings = Arc::new(ExecSettings {
        concurrency: settings.concurrency.clamp(1, crate::flow::MAX_CONCURRENCY),
        ..settings
    });
    let sink = Arc::new(sink);
    let tracker = Arc::new(Mutex::new(tracker));
    let handle = rt.clone();
    rt.spawn(async move {
        let sem = Arc::new(Semaphore::new(settings.concurrency));
        let mut tasks = Vec::with_capacity(targets.len());
        // Reports one terminal state: the tracker and the sink see the same order (one lock).
        // A stage counts as cancelled only if the cancel reached a host (S10: a late cancel doesn't mark a finished stage).
        let any_cancelled = Arc::new(AtomicBool::new(false));
        let report = {
            let (sink, tracker, any) = (sink.clone(), tracker.clone(), any_cancelled.clone());
            move |target: usize, result: HostResult| {
                if matches!(result.state, HostState::Cancelled { .. }) {
                    any.store(true, Ordering::SeqCst);
                }
                let mut tr = tracker.lock().unwrap_or_else(|p| p.into_inner());
                tr.record(&result.state);
                sink(RunEvent::Host {
                    target,
                    result: Box::new(result),
                });
            }
        };
        let report = Arc::new(report);
        let gate = Arc::new(AuthGate::default());
        for t in targets {
            let permit = tokio::select! {
                p = sem.clone().acquire_owned() => p.ok(),
                () = cancelled(cancel_rx.clone()) => None,
            };
            let Some(permit) = permit.filter(|_| !*cancel_rx.borrow()) else {
                report(t.id, HostResult::new(HostState::Cancelled { sent: false }));
                continue;
            };
            // Wait until starting this host can't take sign-in failures past the stop (S3), or a rule fires.
            let mut took = false;
            let stopped = loop {
                let changed = gate.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                {
                    let tr = tracker.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(r) = tr.stopped() {
                        break Some(r.clone());
                    }
                    let mut n = gate.signing_in.lock().unwrap_or_else(|p| p.into_inner());
                    if tr.auth_in_a_row() + *n < crate::outcome::AUTH_FAILURE_STOP {
                        *n += 1;
                        took = true;
                        break None;
                    }
                }
                tokio::select! {
                    () = &mut changed => {}
                    () = cancelled(cancel_rx.clone()) => break None,
                }
            };
            if *cancel_rx.borrow() && stopped.is_none() {
                // Cancelled while waiting: give the slot back if one was taken.
                if took {
                    gate.release(&AtomicBool::new(false));
                }
                report(t.id, HostResult::new(HostState::Cancelled { sent: false }));
                continue;
            }
            if let Some(r) = stopped {
                report(
                    t.id,
                    HostResult::new(HostState::Skipped {
                        why: format!("not run: {}", r.text()),
                    }),
                );
                continue;
            }
            let (cmd, s, sec, rx, report, h, gate) = (
                command.clone(),
                settings.clone(),
                secrets.clone(),
                cancel_rx.clone(),
                report.clone(),
                handle.clone(),
                gate.clone(),
            );
            let signed_in = Arc::new(AtomicBool::new(false));
            tasks.push(handle.spawn(async move {
                let id = t.id;
                // An inner task so a panic costs one host, reported as such, never the stage.
                let r = h
                    .spawn(run_host(
                        t,
                        cmd,
                        s,
                        sec,
                        rx,
                        gate.clone(),
                        signed_in.clone(),
                    ))
                    .await;
                let r = r.unwrap_or_else(|_| {
                    HostResult::new(HostState::OutcomeUnknown {
                        why: "internal error while running this host".into(),
                    })
                });
                // Record the outcome first, then free the sign-in slot, so the next host sees both together.
                report(id, r);
                gate.release(&signed_in);
                drop(permit);
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
        sink(RunEvent::StageDone {
            cancelled: any_cancelled.load(Ordering::SeqCst),
        });
    });
    StageHandle { cancel: cancel_tx }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Env;

    fn target(auth: AuthPlan, jumps: Vec<HopPlan>) -> Target {
        Target {
            id: 0,
            session_id: "s".into(),
            name: "n".into(),
            folder: vec![],
            env: Env::Prod,
            endpoint: Endpoint::new("db", 22, "root"),
            jumps,
            auth,
            certificates: vec![],
            also: vec![],
            folded: vec![],
        }
    }

    /// B5: each hop gets only its planned method; the agent is contacted only when a hop plans it.
    #[test]
    fn only_the_planned_method_is_enabled() {
        let s = ExecSettings::new(vec!["kh".into()]);
        let c = connect_config(
            &target(
                AuthPlan::StoredPassword {
                    credential: "c".into(),
                    label: "l".into(),
                },
                vec![],
            ),
            &s,
        );
        assert_eq!(c.agent, AgentSource::Disabled);
        let m = c.target.methods;
        assert!(m.password && !m.agent && !m.key_files && !m.keyboard_interactive);
        let c = connect_config(
            &target(
                AuthPlan::KeyFiles {
                    files: vec!["/k".into()],
                },
                vec![HopPlan {
                    endpoint: Endpoint::new("bastion", 22, "ops"),
                    auth: AuthPlan::Agent,
                }],
            ),
            &s,
        );
        assert_eq!(c.agent, AgentSource::Env);
        assert!(
            c.target.methods.key_files && !c.target.methods.agent && !c.target.methods.password
        );
        assert_eq!(c.target.identity_files, vec![PathBuf::from("/k")]);
        assert!(c.jumps[0].methods.agent && !c.jumps[0].methods.password);
        assert!(c.jumps[0].identity_files.is_empty());
    }
}
