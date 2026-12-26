//! Standalone tunnels on the built-in engine (TUN-004, issue #335): a tunnel from the Tunnels page signs in like a
//! terminal tab (password, keyboard-interactive and MFA, key, agent, stored credentials, MyXterm's host-key checks)
//! and carries exactly its one `-L`, `-R` or `-D` forward over a connection without a shell.
//!
//! One async task per running tunnel on the shared SSH runtime ([`crate::runtime`]): no thread and no process per
//! tunnel; once up, the task waits for the connection to end or for Stop (nothing polls).
//!
//! Rules (design `TUNNELS_SIGN_IN_335`, Fable TUNNELS_SIGN_IN M1–M8):
//! - **Who may ask.** Only an attempt the user started ([`Runner::start`] with a first [`Attempt`]) has a broker whose
//!   cards reach a pane. Every other attempt (autostart, reconnect, backoff) is made with an unattended broker
//!   ([`UiBroker::unattended`]) that answers every question Cancel without queueing it: it signs in with keys, the
//!   agent or a stored credential released without a question, or ends in [`State::Waiting`] ([`Wait::SignIn`],
//!   [`Wait::HostKey`]). So nothing ever prompts in a loop and nothing prompts on a page nobody looks at.
//! - **No automatic attempt** after a sign-in that needed a typed answer (a stored password would be sent only to be
//!   cut off at the one-time code), for PROD, for a proxy command (it would start a program unattended), or for a
//!   listener on every interface ([`Policy`]): a drop goes to [`State::Waiting`].
//! - **Permanent failures** (no retry): authentication, host keys (changed, revoked, unverifiable), configuration, a
//!   busy port, a forward the server refused. A rejected secret is never re-sent (the engine and the broker).
//! - **Stop is awaited** before `Stopped` is reported: the forward's listener task has ended, every hop is disconnected
//!   (bounded), a proxy command child is killed with its stream. Starting a tunnel again waits for its stop first.
//!   A forward that can't be opened after sign-in ends the connection at once.
//! - Cancel on a card ends the attempt with nothing further sent; the tunnel is `Stopped`.
//! - Event log lines are MyXterm's own (states, engine error texts, the listen address); never a secret.

use crate::broker::{Refusal, Request, UiBroker};
use crate::replaced::Withheld;
use crate::target::Target;
use myxterm_ssh::{
    Connection, DynamicForward, ErrorKind, ForwardHandle, LocalForward, Proxy, RemoteForward,
    RemoteForwardHandle,
};
use myxterm_tunnels::{Event, Kind, Reconnect, StartError, State, Tunnel, Wait, backoff_delay};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

/// Concurrent connections one tunnel carries (a SOCKS proxy for a browser opens many); further ones are refused.
pub const MAX_CONNECTIONS: usize = 256;
/// How long Stop waits for the forward's listener task to end after the connection was closed.
const LISTENER_GRACE: Duration = Duration::from_secs(2);
/// How long dropping the runner (app quit) waits for every tunnel to stop.
const QUIT_GRACE: Duration = Duration::from_secs(8);

/// One connection attempt: the target and a new broker (the once-per-connection rules live in it).
pub struct Attempt {
    pub target: Target,
    pub broker: Arc<UiBroker>,
    /// The broker's requests when no pane reads them (unattended attempts): their notes become log lines. `None`
    /// when a pane shows them.
    pub requests: Option<mpsc::Receiver<Request>>,
}

/// Why an unattended attempt couldn't be prepared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unprepared {
    /// It can't be made (the saved session is gone, a bad destination): the tunnel fails.
    Failed(String),
    /// What it signs in with couldn't be read (the keychain or vault refused, is locked): it waits for the user
    /// instead of connecting with less (Fable TUNNELS_SIGN_IN code review C1).
    SignIn(String),
}

impl From<String> for Unprepared {
    fn from(s: String) -> Unprepared {
        Unprepared::Failed(s)
    }
}

impl From<&str> for Unprepared {
    fn from(s: &str) -> Unprepared {
        Unprepared::Failed(s.to_string())
    }
}

/// Builds an unattended attempt (called on the SSH runtime's blocking pool: it reads the credential details it signs
/// in with first).
pub type MakeAttempt = Arc<dyn Fn() -> Result<Attempt, Unprepared> + Send + Sync>;

/// When a tunnel may connect by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    pub reconnect: Reconnect,
    /// The carrier or any hop is a PROD session (UI_SPEC §5: no automatic reconnect).
    pub prod: bool,
    /// Listens on every interface (`0.0.0.0`, `::`): a reconnect could come up on another network unseen.
    pub wildcard_listener: bool,
}

impl Policy {
    fn reconnects(&self) -> bool {
        self.reconnect.enabled && !self.prod && !self.wildcard_listener
    }
}

type Notify = Arc<dyn Fn(Event) + Send + Sync>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Run {
    stop: watch::Sender<bool>,
    state: Arc<Mutex<State>>,
    /// Became PROD while running (code review S1): no automatic attempt from now on.
    prod: Arc<AtomicBool>,
    /// Its session leads to another place now: the same (SYNC-001).
    moved: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

/// The built-in-engine tunnels of this app. Dropping it stops every tunnel and waits (bounded) until each is down.
pub struct Runner {
    notify: Notify,
    runs: HashMap<String, Run>,
}

impl Runner {
    pub fn new(notify: impl Fn(Event) + Send + Sync + 'static) -> Runner {
        Runner {
            notify: Arc::new(notify),
            runs: HashMap::new(),
        }
    }

    /// Starts `t`. `first`: the attempt the user started (its broker's cards go to a pane); `None` for an automatic
    /// start (autostart), which is unattended like every later attempt, each made by `next`. A tunnel that is
    /// starting, up or retrying is refused; one that stopped, failed or waits is started again (after its previous
    /// run has fully stopped). Validation and, when nothing is still stopping, the port check fail here at once.
    pub fn start(
        &mut self,
        t: &Tunnel,
        policy: Policy,
        first: Option<Attempt>,
        next: MakeAttempt,
    ) -> Result<(), StartError> {
        if t.id.trim().is_empty() {
            return Err(StartError::Invalid(myxterm_tunnels::ValidationError {
                field: myxterm_tunnels::Field::Name,
                message: "save the tunnel before starting it".into(),
            }));
        }
        let prev = match self.runs.remove(&t.id) {
            Some(r) if lock(&r.state).is_active() => {
                self.runs.insert(t.id.clone(), r);
                return Err(StartError::AlreadyRunning);
            }
            Some(r) => {
                let _ = r.stop.send(true);
                Some(r.task)
            }
            None => None,
        };
        let check = if prev.as_ref().is_some_and(|p| !p.is_finished()) {
            t.validate().map(|_| ()).map_err(StartError::Invalid)
        } else {
            myxterm_tunnels::preflight(t)
        };
        if let Err(e) = check {
            if let Some(p) = prev {
                // Keep waiting for it under a run that shows the refusal.
                self.runs.insert(t.id.clone(), stopped_run(p));
            }
            return Err(e);
        }
        let rt = crate::runtime().map_err(|e| StartError::CantListen {
            address: t.summary(),
            reason: e.to_string(),
        })?;
        let (stop, stop_rx) = watch::channel(false);
        let state = Arc::new(Mutex::new(State::Starting { attempt: 1 }));
        let prod = Arc::new(AtomicBool::new(false));
        let moved = Arc::new(AtomicBool::new(false));
        let ctx = Ctx {
            tunnel: t.clone(),
            policy,
            prod_now: prod.clone(),
            moved: moved.clone(),
            notify: self.notify.clone(),
            state: state.clone(),
        };
        ctx.emit();
        let task = rt.spawn(supervise(ctx, stop_rx, prev, first, next));
        self.runs.insert(
            t.id.clone(),
            Run {
                stop,
                state,
                prod,
                moved,
                task,
            },
        );
        Ok(())
    }

    /// The tunnel's session (or a hop) became PROD while it runs: it makes no automatic attempt from now on (code
    /// review S1). Marking it not PROD again doesn't lift that until it is started again.
    pub fn set_prod(&self, id: &str, prod: bool) {
        if prod && let Some(r) = self.runs.get(id) {
            r.prod.store(true, Ordering::SeqCst);
        }
    }

    /// The tunnel's session leads to another place now (SYNC-001): it makes no automatic attempt until it is started again.
    pub fn set_moved(&self, id: &str) {
        if let Some(r) = self.runs.get(id) {
            r.moved.store(true, Ordering::SeqCst);
        }
    }

    /// Stops the tunnel: a waiting card is cancelled (nothing more is sent), the listener and the connection are
    /// closed, then `Stopped` is reported. Non-blocking. Returns false if it wasn't running.
    pub fn stop(&mut self, id: &str) -> bool {
        match self.runs.get(id) {
            Some(r) if !r.task.is_finished() => {
                let _ = r.stop.send(true);
                true
            }
            _ => false,
        }
    }

    pub fn stop_all(&mut self) {
        for r in self.runs.values() {
            let _ = r.stop.send(true);
        }
    }

    pub fn state(&self, id: &str) -> State {
        self.runs
            .get(id)
            .map_or(State::Stopped, |r| lock(&r.state).clone())
    }

    /// Whether the tunnel is starting, up or about to retry (its Start/Stop toggle shows "Stop").
    pub fn is_running(&self, id: &str) -> bool {
        self.runs
            .get(id)
            .is_some_and(|r| lock(&r.state).is_active())
    }

    /// Tunnels starting, up or retrying (the quit guard counts them).
    pub fn running_ids(&self) -> Vec<String> {
        self.runs
            .iter()
            .filter(|(_, r)| lock(&r.state).is_active())
            .map(|(id, _)| id.clone())
            .collect()
    }
}

/// A run that only waits for an earlier one to finish stopping.
fn stopped_run(task: JoinHandle<()>) -> Run {
    let (stop, _) = watch::channel(true);
    Run {
        stop,
        state: Arc::new(Mutex::new(State::Stopped)),
        prod: Arc::new(AtomicBool::new(false)),
        moved: Arc::new(AtomicBool::new(false)),
        task,
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        self.stop_all();
        let tasks: Vec<JoinHandle<()>> = self.runs.drain().map(|(_, r)| r.task).collect();
        if tasks.is_empty() || tokio::runtime::Handle::try_current().is_ok() {
            return; // Inside the runtime (tests): the tasks finish by themselves.
        }
        if let Ok(rt) = crate::runtime() {
            rt.block_on(async move {
                let _ = tokio::time::timeout(QUIT_GRACE, async {
                    for t in tasks {
                        let _ = t.await;
                    }
                })
                .await;
            });
        }
    }
}

struct Ctx {
    tunnel: Tunnel,
    policy: Policy,
    prod_now: Arc<AtomicBool>,
    moved: Arc<AtomicBool>,
    notify: Notify,
    state: Arc<Mutex<State>>,
}

impl Ctx {
    /// PROD when started, or marked PROD since.
    fn prod(&self) -> bool {
        self.policy.prod || self.prod_now.load(Ordering::SeqCst)
    }

    /// Nobody may connect it by itself any more.
    fn held(&self) -> bool {
        self.prod() || self.moved.load(Ordering::SeqCst)
    }

    fn set(&self, s: State) {
        *lock(&self.state) = s;
        self.emit();
    }

    fn emit(&self) {
        (self.notify)(Event::State {
            id: self.tunnel.id.clone(),
            state: lock(&self.state).clone(),
        });
    }

    fn log(&self, line: impl Into<String>) {
        (self.notify)(Event::Log {
            id: self.tunnel.id.clone(),
            line: line.into(),
        });
    }

    fn wait(&self, wait: Wait, reason: impl Into<String>) {
        self.set(State::Waiting {
            reason: reason.into(),
            wait,
        });
    }
}

/// How one attempt ended.
enum Outcome {
    Stopped,
    /// The user cancelled a card: nothing more was sent.
    Cancelled,
    /// An unattended attempt needs the user.
    Needs(Wait, String),
    Failed {
        reason: String,
        permanent: bool,
        was_up: bool,
        /// The sign-in of this connection needed a typed answer (M2).
        typed: bool,
    },
}

fn failed(reason: impl Into<String>, permanent: bool) -> Outcome {
    Outcome::Failed {
        reason: reason.into(),
        permanent,
        was_up: false,
        typed: false,
    }
}

async fn stopped(stop: &mut watch::Receiver<bool>) {
    // A dropped sender (the runner went away) stops too.
    let _ = stop.wait_for(|s| *s).await;
}

async fn supervise(
    ctx: Ctx,
    mut stop: watch::Receiver<bool>,
    prev: Option<JoinHandle<()>>,
    mut first: Option<Attempt>,
    next: MakeAttempt,
) {
    if let Some(p) = prev {
        // M5: the earlier run of this tunnel has released its port and its connection first.
        let _ = p.await;
    }
    let mut failures = 0u32;
    loop {
        if *stop.borrow() {
            ctx.set(State::Stopped);
            return;
        }
        ctx.set(State::Starting {
            attempt: failures + 1,
        });
        if let Err(e) = myxterm_tunnels::preflight(&ctx.tunnel) {
            ctx.set(State::Failed {
                reason: e.to_string(),
                attempt: failures + 1,
                retry_in: None,
            });
            return;
        }
        let (attempt, interactive) = match first.take() {
            Some(a) => (a, true),
            None => {
                let make = next.clone();
                let made = tokio::select! {
                    r = tokio::task::spawn_blocking(move || make()) => r,
                    () = stopped(&mut stop) => {
                        ctx.set(State::Stopped);
                        return;
                    }
                };
                match made {
                    Ok(Ok(a)) => (a, false),
                    Ok(Err(Unprepared::SignIn(why))) => {
                        ctx.wait(Wait::SignIn, format!("{why}: click Sign in"));
                        return;
                    }
                    Ok(Err(Unprepared::Failed(e))) => {
                        ctx.set(State::Failed {
                            reason: e,
                            attempt: failures + 1,
                            retry_in: None,
                        });
                        return;
                    }
                    Err(_) => {
                        ctx.set(State::Failed {
                            reason: "preparing the connection failed unexpectedly".into(),
                            attempt: failures + 1,
                            retry_in: None,
                        });
                        return;
                    }
                }
            }
        };
        // M6: a proxy command is a program; only a start by hand runs it.
        if !interactive && matches!(attempt.target.proxy, Some(Proxy::Command(_))) {
            ctx.wait(
                Wait::StartAgain,
                "this tunnel's session goes through a proxy command, which only runs when you start the tunnel",
            );
            return;
        }
        match run_once(&ctx, attempt, interactive, &mut stop).await {
            Outcome::Stopped => {
                ctx.set(State::Stopped);
                return;
            }
            Outcome::Cancelled => {
                ctx.log("Sign-in cancelled; nothing more was sent.");
                ctx.set(State::Stopped);
                return;
            }
            Outcome::Needs(wait, reason) => {
                ctx.wait(wait, reason);
                return;
            }
            Outcome::Failed {
                reason,
                permanent,
                was_up,
                typed,
            } => {
                failures = if was_up { 1 } else { failures + 1 };
                if was_up && typed {
                    // M2: the next sign-in needs the user again; don't send a stored password only to be cut off.
                    ctx.wait(
                        Wait::SignIn,
                        format!("{reason}. Its sign-in needs you: click Sign in"),
                    );
                    return;
                }
                if was_up && (!ctx.policy.reconnects() || ctx.held()) {
                    let why = if ctx.prod() {
                        "PROD tunnels never reconnect by themselves"
                    } else if ctx.held() {
                        "its session leads to another place now"
                    } else if ctx.policy.wildcard_listener {
                        "tunnels that listen on every network interface never reconnect by themselves"
                    } else {
                        "automatic reconnect is off"
                    };
                    ctx.wait(Wait::StartAgain, format!("{reason} ({why})"));
                    return;
                }
                let policy = &ctx.policy.reconnect;
                if permanent
                    || !policy.enabled
                    || ctx.held()
                    || failures >= policy.max_attempts.max(1)
                {
                    ctx.set(State::Failed {
                        reason,
                        attempt: failures,
                        retry_in: None,
                    });
                    return;
                }
                let delay = backoff_delay(policy, failures);
                ctx.set(State::Failed {
                    reason,
                    attempt: failures,
                    retry_in: Some(delay),
                });
                tokio::select! {
                    () = tokio::time::sleep(delay) => {}
                    () = stopped(&mut stop) => {
                        ctx.set(State::Stopped);
                        return;
                    }
                }
            }
        }
    }
}

/// A forward the tunnel holds.
enum Held {
    Local(ForwardHandle),
    Remote(RemoteForwardHandle),
}

/// The listen address of a local or dynamic tunnel (`localhost` is 127.0.0.1 on the built-in engine).
fn local_bind(t: &Tunnel) -> Result<SocketAddr, String> {
    let h = t.bind_host.trim();
    let h = h
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .unwrap_or(h);
    let ip = if h.eq_ignore_ascii_case("localhost") {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        h.parse::<IpAddr>()
            .map_err(|_| format!("`{h}` isn't an IP address"))?
    };
    Ok(SocketAddr::new(ip, t.bind_port))
}

/// Opens the tunnel's one forward. Returns where it listens and its handle.
async fn open(conn: &Connection, t: &Tunnel) -> Result<(String, Held), String> {
    match t.kind {
        Kind::Local | Kind::Dynamic => {
            let bind = local_bind(t)?;
            let allow_non_loopback = !bind.ip().is_loopback();
            if allow_non_loopback && !t.allow_lan {
                return Err(format!("{bind} isn't a loopback address"));
            }
            let h = if t.kind == Kind::Local {
                let mut spec = LocalForward::new(
                    t.target_host.clone().unwrap_or_default(),
                    t.target_port.unwrap_or(0),
                );
                spec.bind = bind;
                spec.allow_non_loopback = allow_non_loopback;
                spec.max_connections = MAX_CONNECTIONS;
                conn.forward_local(spec).await
            } else {
                conn.forward_dynamic(DynamicForward {
                    bind,
                    allow_non_loopback,
                    max_connections: MAX_CONNECTIONS,
                })
                .await
            }
            .map_err(|e| e.to_string())?;
            Ok((h.local_addr().to_string(), Held::Local(h)))
        }
        Kind::Remote => {
            let bind = t.bind_host.trim();
            let bind = bind
                .strip_prefix('[')
                .and_then(|r| r.strip_suffix(']'))
                .unwrap_or(bind);
            let h = conn
                .forward_remote(RemoteForward {
                    bind: bind.to_string(),
                    port: t.bind_port,
                    to_host: t.target_host.clone().unwrap_or_default(),
                    to_port: t.target_port.unwrap_or(0),
                    max_connections: MAX_CONNECTIONS,
                })
                .await
                .map_err(|e| e.to_string())?;
            Ok((format!("server port {}", h.port()), Held::Remote(h)))
        }
    }
}

/// M5: closes the forward and the connection and waits until both are gone (each bounded).
async fn close(held: Option<Held>, conn: Connection) {
    match held {
        Some(Held::Local(h)) => {
            // The connection's stop ends the listener task; then the port is free.
            conn.disconnect().await;
            let _ = tokio::time::timeout(LISTENER_GRACE, async {
                while !h.is_finished() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
            drop(h);
        }
        Some(Held::Remote(h)) => {
            // Stop admitting its channels first; the server stops listening when the connection ends at the latest.
            drop(h);
            conn.disconnect().await;
        }
        None => conn.disconnect().await,
    }
}

/// Notes of a broker no pane reads become log lines.
fn drain(ctx: &Ctx, mut rx: mpsc::Receiver<Request>) {
    let (notify, id) = (ctx.notify.clone(), ctx.tunnel.id.clone());
    tokio::spawn(async move {
        while let Some(r) = rx.recv().await {
            if let Request::Note(n) = r {
                notify(Event::Log {
                    id: id.clone(),
                    line: n.text,
                });
            }
        }
    });
}

async fn run_once(
    ctx: &Ctx,
    attempt: Attempt,
    interactive: bool,
    stop: &mut watch::Receiver<bool>,
) -> Outcome {
    let Attempt {
        target,
        broker,
        requests,
    } = attempt;
    if let Some(rx) = requests {
        drain(ctx, rx);
    }
    ctx.log(format!(
        "Connecting to {} (built-in SSH{})",
        target.label(),
        if interactive { "" } else { ", automatic" }
    ));
    let config = target.connect_config();
    let conn = tokio::select! {
        r = myxterm_ssh::connect(config, broker.clone()) => r,
        // Dropping the connect cancels a waiting card: nothing more is sent.
        () = stopped(stop) => return Outcome::Stopped,
    };
    let conn = match conn {
        Ok(c) => c,
        Err(e) => {
            broker.failed(&e);
            let reason = e.to_string();
            // An unattended attempt that refused a question needs the user, whatever error the refusal surfaced as
            // (a refused proxy password ends as a proxy error, not Cancelled; code review S2).
            match broker.refusal() {
                Some(Refusal::HostKey) => {
                    return Outcome::Needs(
                        Wait::HostKey,
                        "the server's host key isn't trusted yet: click Sign in to check it".into(),
                    );
                }
                Some(Refusal::SignIn) => {
                    return Outcome::Needs(
                        Wait::SignIn,
                        "signing in needs a password or a code: click Sign in".into(),
                    );
                }
                None => {}
            }
            return match e.kind() {
                ErrorKind::Cancelled if interactive => Outcome::Cancelled,
                ErrorKind::Cancelled => failed(reason, false),
                ErrorKind::HostKey | ErrorKind::Auth | ErrorKind::Config => failed(reason, true),
                // M2 / code review S3: the user typed an answer in this attempt; an automatic retry would send a
                // stored password only to stop at the code.
                ErrorKind::Network | ErrorKind::Protocol | ErrorKind::Channel
                    if broker.asked_for_credentials() =>
                {
                    Outcome::Needs(
                        Wait::SignIn,
                        format!("{reason}. Its sign-in needs you: click Sign in"),
                    )
                }
                ErrorKind::Network | ErrorKind::Protocol | ErrorKind::Channel => {
                    failed(reason, false)
                }
            };
        }
    };
    // HOST_KEY_REPLACE_R2 F2: a remote forward lets the server reach this side; not by itself right after its key was
    // replaced.
    let held = match ctx.tunnel.kind {
        Kind::Remote => broker.withholds_acts(&conn),
        Kind::Local | Kind::Dynamic => Withheld::No,
    };
    broker.connected(&conn);
    if let Some(why) = broker.note_withheld(
        held,
        "The remote forward wasn't opened",
        "Start the tunnel again to open it.",
    ) {
        close(None, conn).await;
        return Outcome::Needs(Wait::StartAgain, why);
    }
    let typed = broker.asked_for_credentials();
    let opened = tokio::select! {
        r = open(&conn, &ctx.tunnel) => r,
        () = stopped(stop) => {
            close(None, conn).await;
            return Outcome::Stopped;
        }
    };
    let (at, held) = match opened {
        Ok(o) => o,
        Err(e) => {
            // Like `ExitOnForwardFailure=yes`: never left signed in without the forward.
            close(None, conn).await;
            return failed(format!("the forward didn't start: {e}"), true);
        }
    };
    ctx.log(format!("Listening on {at}"));
    ctx.set(State::Up);
    let closed = conn.closed();
    tokio::select! {
        why = closed => {
            close(Some(held), conn).await;
            Outcome::Failed {
                reason: format!("connection lost: {why}"),
                permanent: false,
                was_up: true,
                typed,
            }
        }
        () = stopped(stop) => {
            close(Some(held), conn).await;
            Outcome::Stopped
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Policy {
        Policy {
            reconnect: Reconnect::default(),
            prod: false,
            wildcard_listener: false,
        }
    }

    #[test]
    fn prod_and_wildcard_listeners_never_reconnect_by_themselves() {
        assert!(policy().reconnects());
        assert!(
            !Policy {
                prod: true,
                ..policy()
            }
            .reconnects()
        );
        assert!(
            !Policy {
                wildcard_listener: true,
                ..policy()
            }
            .reconnects()
        );
    }

    #[test]
    fn localhost_binds_the_ipv4_loopback_and_brackets_are_stripped() {
        let mut t = Tunnel::new(
            "t",
            Kind::Local,
            8080,
            myxterm_tunnels::Via::Session("s".into()),
        );
        t.bind_host = "localhost".into();
        assert_eq!(local_bind(&t).unwrap().to_string(), "127.0.0.1:8080");
        t.bind_host = "[::1]".into();
        assert_eq!(local_bind(&t).unwrap().to_string(), "[::1]:8080");
        t.bind_host = "host".into();
        assert!(local_bind(&t).is_err());
    }
}
