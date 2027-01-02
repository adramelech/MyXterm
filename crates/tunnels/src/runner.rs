//! Runs tunnels with the system OpenSSH client: one supervisor thread per running tunnel, one `ssh -N` child at a
//! time, bounded reconnect with exponential backoff, and deterministic cleanup (the child's whole process group is
//! stopped on `stop()`, on drop of [`Tunnels`] and on a panic in the supervisor).
//!
//! Idle cost: once a tunnel is up its supervisor blocks on a channel; nothing polls. Polling happens only while a
//! tunnel is starting (readiness probe every 100 ms, bounded by `start_timeout`).

use crate::args::{ArgOptions, build, command_line};
use crate::{Bind, Kind, SshVia, Tunnel, ValidationError, host_port, parse_bind_host};
use myxterm_spawn_lock::SpawnAlone as _;
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const PROBE_INTERVAL: Duration = Duration::from_millis(100);
const PROBE_TIMEOUT: Duration = Duration::from_millis(300);
const TERM_GRACE: Duration = Duration::from_secs(2);
/// Longest stderr line kept (longer lines are split); remote banners can be arbitrary.
const MAX_LINE: u64 = 1024;
/// stderr lines kept for the failure reason.
const TAIL_LINES: usize = 16;
/// `Event::Log` lines per ssh run; the rest is dropped with one notice.
const MAX_LOG_LINES: usize = 200;
/// Hard cap of the backoff delay.
const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// Reconnect policy after a failure that may heal by itself (network, server restart, remote port still held).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reconnect {
    pub enabled: bool,
    /// Delay before the first retry; doubles per consecutive failure.
    pub initial_delay: Duration,
    /// Upper bound of the delay (never above 60 s).
    pub max_delay: Duration,
    /// Consecutive failed attempts (the first start included) before giving up. A tunnel that was up starts
    /// counting again from 1 when it drops.
    pub max_attempts: u32,
}

impl Default for Reconnect {
    fn default() -> Self {
        Reconnect {
            enabled: true,
            initial_delay: Duration::from_secs(1),
            max_delay: MAX_BACKOFF,
            max_attempts: 8,
        }
    }
}

/// Delay before the next attempt after `failures` consecutive failures (1-based): `initial · 2^(failures-1)`,
/// capped at `max_delay` and 60 s.
pub fn backoff_delay(policy: &Reconnect, failures: u32) -> Duration {
    let cap = policy.max_delay.min(MAX_BACKOFF);
    let shift = failures.saturating_sub(1).min(16);
    policy
        .initial_delay
        .checked_mul(1u32 << shift)
        .unwrap_or(cap)
        .min(cap)
}

/// How the runner starts and watches ssh.
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// The OpenSSH client (`/usr/bin/ssh`; `System32\OpenSSH\ssh.exe` on Windows).
    pub ssh_program: PathBuf,
    /// Private directory for per-tunnel control sockets ([`crate::control_dir`]); `None` runs without one
    /// (always on Windows).
    pub control_dir: Option<PathBuf>,
    /// `ServerAliveInterval`: a dead connection is noticed after about 3× this.
    pub keepalive_secs: u32,
    /// `ConnectTimeout`.
    pub connect_timeout_secs: u32,
    /// A start that isn't ready by then is stopped and counts as a failure.
    pub start_timeout: Duration,
    /// Remote tunnels: how long ssh must stay alive after its control socket appears (forward requests are sent
    /// before that, and `ExitOnForwardFailure` ends ssh when the server refuses one) before the tunnel is up.
    pub remote_grace: Duration,
    /// Remote tunnels without a control socket (Windows): ssh alive this long after start counts as up.
    pub remote_ready_without_socket: Duration,
    pub reconnect: Reconnect,
}

impl Default for RunOptions {
    fn default() -> Self {
        RunOptions {
            ssh_program: default_ssh_program(),
            control_dir: crate::control_dir(),
            keepalive_secs: 30,
            connect_timeout_secs: 15,
            start_timeout: Duration::from_secs(30),
            remote_grace: Duration::from_secs(2),
            remote_ready_without_socket: Duration::from_secs(8),
            reconnect: Reconnect::default(),
        }
    }
}

/// The system OpenSSH client. Windows ships it in System32\OpenSSH (Windows 10 1809+).
fn default_ssh_program() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(root) = std::env::var_os("SystemRoot") {
            let p = PathBuf::from(root).join("System32\\OpenSSH\\ssh.exe");
            if p.is_file() {
                return p;
            }
        }
        PathBuf::from("ssh.exe")
    }
    // None in the App Store edition, which starts no program: a bare name could be found in `PATH`.
    #[cfg(not(windows))]
    PathBuf::from(if myxterm_paths::MAC_APP_STORE {
        ""
    } else {
        "/usr/bin/ssh"
    })
}

/// Lifecycle: `Stopped → Starting → Up → Failed → (Starting again, or) Stopped`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Stopped,
    /// `attempt` counts consecutive tries (1 = first).
    Starting {
        attempt: u32,
    },
    /// Listening (Local/Dynamic: the local port accepts connections; Remote: ssh survived the forward request).
    Up,
    /// `retry_in: Some` = a retry is scheduled; `None` = gave up (or the failure can't heal by itself) and the
    /// tunnel stays here until it is stopped or retried.
    Failed {
        reason: String,
        attempt: u32,
        retry_in: Option<Duration>,
    },
    /// Stopped by itself and waiting for the user (built-in engine, TUN-004): nothing is retried until they act.
    Waiting {
        reason: String,
        wait: Wait,
    },
}

/// What a [`State::Waiting`] tunnel needs from the user (Fable TUNNELS_SIGN_IN S7: each its own state).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// An automatic attempt needed a typed answer (password, one-time code, "send the stored password?"), or the last
    /// sign-in needed one: **Sign in**.
    SignIn,
    /// An automatic attempt met a host key that isn't trusted yet: **Sign in** shows the host-key card.
    HostKey,
    /// The tunnel never reconnects by itself (PROD, a proxy command, a network listener on every interface):
    /// **Start again**.
    StartAgain,
}

impl State {
    /// Short chip text.
    pub fn label(&self) -> String {
        match self {
            State::Stopped => "Stopped".into(),
            State::Starting { attempt: 1 } => "Starting…".into(),
            State::Starting { attempt } => format!("Reconnecting… (try {attempt})"),
            State::Up => "Up".into(),
            State::Failed {
                retry_in: Some(d), ..
            } => format!("Retrying in {} s", d.as_secs().max(1)),
            State::Failed { .. } => "Failed".into(),
            State::Waiting {
                wait: Wait::SignIn, ..
            } => "Sign-in needed".into(),
            State::Waiting {
                wait: Wait::HostKey,
                ..
            } => "Host key not trusted".into(),
            State::Waiting {
                wait: Wait::StartAgain,
                ..
            } => "Stopped".into(),
        }
    }

    /// Whether the start/stop toggle shows "on" (running or about to retry).
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            State::Starting { .. }
                | State::Up
                | State::Failed {
                    retry_in: Some(_),
                    ..
                }
        )
    }
}

/// Delivered on the tunnel's supervisor thread; hand it to the UI thread, never block in the callback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    State {
        id: String,
        state: State,
    },
    /// One line of ssh's stderr (control characters replaced), or a runner note such as the command line.
    Log {
        id: String,
        line: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    Invalid(ValidationError),
    /// This tunnel is already starting, up or retrying.
    AlreadyRunning,
    /// Pre-flight: another program listens on the tunnel's local port.
    PortInUse {
        host: String,
        port: u16,
    },
    /// Pre-flight: the address can't be listened on (not on this machine, or needs rights).
    CantListen {
        address: String,
        reason: String,
    },
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::Invalid(e) => write!(f, "{e}"),
            StartError::AlreadyRunning => f.write_str("this tunnel is already running"),
            StartError::PortInUse { host, port } => {
                write!(f, "port {port} on {host} is already in use")
            }
            StartError::CantListen { address, reason } => {
                write!(f, "can't listen on {address}: {reason}")
            }
        }
    }
}

impl std::error::Error for StartError {}

enum Msg {
    Stop,
    RetryNow,
    /// ssh's stderr reached EOF (ssh exited); tagged with the run it belongs to.
    Exited(u64),
}

type Notify = Arc<dyn Fn(Event) + Send + Sync>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Handle {
    tx: Sender<Msg>,
    state: Arc<Mutex<State>>,
    /// Its carrier became PROD while it runs (TUN-004 code review S1): no automatic reconnect from now on.
    no_reconnect: Arc<std::sync::atomic::AtomicBool>,
    pid: Arc<Mutex<Option<u32>>>,
    thread: JoinHandle<()>,
}

/// The running tunnels of this app. Dropping it stops every tunnel and waits until each ssh is gone.
pub struct Tunnels {
    opts: RunOptions,
    notify: Notify,
    running: HashMap<String, Handle>,
    /// Supervisors told to stop, still shutting their ssh down (joined before a restart and on drop).
    stopping: Vec<(String, JoinHandle<()>)>,
}

impl Tunnels {
    pub fn new(opts: RunOptions, notify: impl Fn(Event) + Send + Sync + 'static) -> Tunnels {
        Tunnels {
            opts,
            notify: Arc::new(notify),
            running: HashMap::new(),
            stopping: Vec::new(),
        }
    }

    pub fn options(&self) -> &RunOptions {
        &self.opts
    }

    /// Validates, runs the pre-flight port check (fails fast, nothing spawned) and starts the tunnel over `via`
    /// (for `Via::Session`, pass the resolved carrier from [`crate::Via::resolve`]). Progress arrives as events.
    /// A tunnel that gave up is restarted; one that is starting, up or retrying is refused.
    pub fn start(&mut self, t: &Tunnel, via: &SshVia) -> Result<(), StartError> {
        let policy = self.opts.reconnect.clone();
        self.start_with(t, via, policy)
    }

    /// The tunnel's carrier became PROD while it runs, or leads to another place now (SYNC-001): no automatic reconnect
    /// from now on (UI_SPEC §5; TUN-004 code review S1). It stays so until the tunnel is started again.
    pub fn hold_reconnect(&self, id: &str) {
        if let Some(h) = self.running.get(id) {
            h.no_reconnect
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// [`Tunnels::start`] with this tunnel's own reconnect policy (a PROD carrier never reconnects by itself, UI_SPEC
    /// §5 and Fable TUNNELS_SIGN_IN M8).
    pub fn start_with(
        &mut self,
        t: &Tunnel,
        via: &SshVia,
        reconnect: Reconnect,
    ) -> Result<(), StartError> {
        self.prune();
        if let Some(h) = self.running.get(&t.id) {
            if lock(&h.state).is_active() {
                return Err(StartError::AlreadyRunning);
            }
            self.stop(&t.id);
        }
        self.join_stopping(&t.id);
        if t.id.trim().is_empty() {
            return Err(StartError::Invalid(ValidationError {
                field: crate::Field::Name,
                message: "save the tunnel before starting it".into(),
            }));
        }
        let control_path = self
            .opts
            .control_dir
            .as_deref()
            .map(|d| crate::control_path(d, &t.id));
        let args = build(
            t,
            via,
            &ArgOptions {
                control_path: control_path.as_deref(),
                keepalive_secs: self.opts.keepalive_secs,
                connect_timeout_secs: self.opts.connect_timeout_secs,
            },
        )
        .map_err(StartError::Invalid)?;
        let bind = parse_bind_host(&t.bind_host).map_err(StartError::Invalid)?;
        let destination = args.last().cloned().unwrap_or_default();
        // A crashed earlier run may still hold this tunnel's port; close it before checking the port.
        if let Some(cp) = &control_path {
            clear_control_socket(&self.opts.ssh_program, cp, &destination);
        }
        if t.kind.listens_locally() {
            preflight_bind(bind, t.bind_port, &t.bind_host)?;
        }
        let (tx, rx) = channel();
        let state = Arc::new(Mutex::new(State::Starting { attempt: 1 }));
        let pid = Arc::new(Mutex::new(None));
        let no_reconnect = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ctx = Ctx {
            id: t.id.clone(),
            kind: t.kind,
            bind,
            bind_host: t.bind_host.clone(),
            bind_port: t.bind_port,
            team: via.team.then(|| crate::args::allowed(t)),
            args,
            display: command_line(t, via).unwrap_or_default(),
            destination,
            control_path,
            opts: RunOptions {
                reconnect,
                ..self.opts.clone()
            },
            notify: self.notify.clone(),
            state: state.clone(),
            pid: pid.clone(),
            tx: tx.clone(),
            no_reconnect: no_reconnect.clone(),
        };
        let thread = std::thread::Builder::new()
            .name(format!("tunnel {}", t.name))
            .spawn(move || supervise(ctx, rx))
            .map_err(|e| StartError::CantListen {
                address: host_port(&t.bind_host, t.bind_port),
                reason: format!("can't start a thread: {e}"),
            })?;
        self.running.insert(
            t.id.clone(),
            Handle {
                tx,
                state,
                no_reconnect,
                pid,
                thread,
            },
        );
        Ok(())
    }

    /// Stops the tunnel without blocking: its ssh (and any ProxyJump child) is terminated on the supervisor
    /// thread, which then reports `Stopped`. Returns false if the tunnel wasn't running.
    pub fn stop(&mut self, id: &str) -> bool {
        let Some(h) = self.running.remove(id) else {
            return false;
        };
        let _ = h.tx.send(Msg::Stop);
        self.stopping.push((id.to_string(), h.thread));
        true
    }

    /// Stops every tunnel (non-blocking, like [`Tunnels::stop`]).
    pub fn stop_all(&mut self) {
        let ids: Vec<String> = self.running.keys().cloned().collect();
        for id in ids {
            self.stop(&id);
        }
    }

    /// Skips the backoff wait (or restarts a tunnel that gave up) now.
    pub fn retry_now(&self, id: &str) {
        if let Some(h) = self.running.get(id) {
            let _ = h.tx.send(Msg::RetryNow);
        }
    }

    pub fn state(&self, id: &str) -> State {
        self.running
            .get(id)
            .map_or(State::Stopped, |h| lock(&h.state).clone())
    }

    /// Whether a supervisor exists for the tunnel (including a tunnel that gave up and waits for stop/retry).
    pub fn is_running(&self, id: &str) -> bool {
        self.running.contains_key(id)
    }

    pub fn running_ids(&self) -> Vec<String> {
        self.running.keys().cloned().collect()
    }

    /// Process id of the tunnel's current ssh, for diagnostics and tests.
    pub fn pid(&self, id: &str) -> Option<u32> {
        self.running.get(id).and_then(|h| *lock(&h.pid))
    }

    fn prune(&mut self) {
        self.stopping.retain(|(_, j)| !j.is_finished());
    }

    fn join_stopping(&mut self, id: &str) {
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.stopping)
            .into_iter()
            .partition(|(i, _)| i == id);
        self.stopping = rest;
        for (_, j) in mine {
            let _ = j.join();
        }
    }
}

impl Drop for Tunnels {
    fn drop(&mut self) {
        self.stop_all();
        for (_, j) in self.stopping.drain(..) {
            let _ = j.join();
        }
    }
}

/// Fails fast when another program already listens on a Local/Dynamic tunnel's port (nothing to check for Remote).
/// Validates the tunnel first.
pub fn preflight(t: &Tunnel) -> Result<(), StartError> {
    t.validate().map_err(StartError::Invalid)?;
    if !t.kind.listens_locally() {
        return Ok(());
    }
    let bind = parse_bind_host(&t.bind_host).map_err(StartError::Invalid)?;
    preflight_bind(bind, t.bind_port, &t.bind_host)
}

fn preflight_bind(bind: Bind, port: u16, shown_host: &str) -> Result<(), StartError> {
    for (i, ip) in bind.local_addrs().into_iter().enumerate() {
        match myxterm_sign_in_back::for_forward(SocketAddr::new(ip, port)) {
            Ok(l) => drop(l),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                return Err(StartError::PortInUse {
                    host: shown_host.trim().to_string(),
                    port,
                });
            }
            // `localhost` on a machine without IPv6: the IPv4 loopback alone is fine.
            Err(_) if bind == Bind::Localhost && i > 0 => {}
            Err(e) => {
                return Err(StartError::CantListen {
                    address: host_port(shown_host, port),
                    reason: e.to_string(),
                });
            }
        }
    }
    Ok(())
}

/// Where a readiness probe connects for a local listener.
fn probe_addrs(bind: Bind, port: u16) -> Vec<SocketAddr> {
    bind.local_addrs()
        .into_iter()
        .map(|ip| match ip {
            IpAddr::V4(v) if v.is_unspecified() => IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            IpAddr::V6(v) if v.is_unspecified() => IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
            ip => ip,
        })
        .map(|ip| SocketAddr::new(ip, port))
        .collect()
}

/// Closes an ssh master left behind by a crashed run of this tunnel and removes its socket file.
#[cfg(unix)]
fn clear_control_socket(ssh: &Path, cp: &Path, destination: &str) {
    use std::os::unix::fs::FileTypeExt;
    let Ok(m) = std::fs::symlink_metadata(cp) else {
        return;
    };
    if !m.file_type().is_socket() {
        return; // Not ours to touch.
    }
    if std::os::unix::net::UnixStream::connect(cp).is_ok() {
        let mut cmd = Command::new(ssh);
        cmd.args([
            "-o".to_string(),
            format!("ControlPath={}", cp.to_string_lossy().replace('%', "%%")),
        ])
        .args(["-O", "exit", "--", destination])
        .env_remove("BW_SESSION")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        if let Ok(child) = cmd.spawn_alone() {
            let mut g = ChildGuard(Some(child));
            g.wait_for_exit(Duration::from_secs(3));
        }
    }
    let _ = std::fs::remove_file(cp);
}

#[cfg(not(unix))]
fn clear_control_socket(_: &Path, _: &Path, _: &str) {}

/// At app start: closes every tunnel ssh master left behind by a crashed run (they would keep holding ports and
/// remote connections) and removes stale socket files. Returns how many sockets were cleared. No-op on Windows.
pub fn reap_orphans(opts: &RunOptions) -> usize {
    let Some(dir) = &opts.control_dir else {
        return 0;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut n = 0;
    for e in entries.flatten() {
        let p = e.path();
        let is_ours = p
            .file_name()
            .and_then(|f| f.to_str())
            .is_some_and(|f| f.len() == 16 && f.bytes().all(|b| b.is_ascii_hexdigit()));
        if is_ours && std::fs::symlink_metadata(&p).is_ok() {
            clear_control_socket(&opts.ssh_program, &p, "localhost");
            n += usize::from(!p.exists());
        }
    }
    n
}

/// Owns the ssh child; terminating it (explicitly, or on drop during a panic) stops its whole process group.
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn id(&self) -> Option<u32> {
        self.0.as_ref().map(Child::id)
    }

    /// Asks the group to exit (SIGTERM), waits up to `grace`, then kills it (SIGKILL) and reaps the child.
    fn wait_for_exit(&mut self, grace: Duration) -> Option<ExitStatus> {
        let mut child = self.0.take()?;
        signal_group(&mut child, false);
        let deadline = Instant::now() + grace;
        loop {
            match child.try_wait() {
                Ok(Some(s)) => return Some(s),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                _ => break,
            }
        }
        signal_group(&mut child, true);
        child.wait().ok()
    }

    fn terminate(&mut self) -> Option<ExitStatus> {
        self.wait_for_exit(TERM_GRACE)
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// Signals ssh's process group (ssh and its ProxyJump children). Called before the leader is reaped, so the
/// group id can't have been reused.
#[cfg(unix)]
fn signal_group(child: &mut Child, kill: bool) {
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;
    let Ok(pid) = i32::try_from(child.id()) else {
        return;
    };
    let sig = if kill {
        Signal::SIGKILL
    } else {
        Signal::SIGTERM
    };
    if killpg(Pid::from_raw(pid), sig).is_err() {
        let _ = child.kill();
    }
}

/// Windows: TerminateProcess on ssh.exe. A ProxyJump child ssh.exe exits when its pipes close (unverified).
#[cfg(not(unix))]
fn signal_group(child: &mut Child, _kill: bool) {
    let _ = child.kill();
}

struct Ctx {
    id: String,
    kind: Kind,
    bind: Bind,
    bind_host: String,
    bind_port: u16,
    /// The carrier's host was chosen by a team: what of ssh's answer is this tunnel's own (TEAM-001).
    team: Option<crate::config_check::Allowed>,
    args: Vec<String>,
    display: String,
    destination: String,
    control_path: Option<PathBuf>,
    opts: RunOptions,
    notify: Notify,
    state: Arc<Mutex<State>>,
    pid: Arc<Mutex<Option<u32>>>,
    tx: Sender<Msg>,
    no_reconnect: Arc<std::sync::atomic::AtomicBool>,
}

impl Ctx {
    fn set(&self, s: State) {
        *lock(&self.state) = s.clone();
        (self.notify)(Event::State {
            id: self.id.clone(),
            state: s,
        });
    }

    fn log(&self, line: String) {
        (self.notify)(Event::Log {
            id: self.id.clone(),
            line,
        });
    }
}

enum Outcome {
    Stopped,
    Failed {
        reason: String,
        permanent: bool,
        was_up: bool,
    },
}

fn supervise(ctx: Ctx, rx: Receiver<Msg>) {
    // A panic here must cost this tunnel only; ChildGuard's drop has already stopped ssh by the time it lands.
    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| supervise_inner(&ctx, &rx)));
    if ok.is_err() {
        *lock(&ctx.pid) = None;
        ctx.set(State::Stopped);
    }
}

fn supervise_inner(ctx: &Ctx, rx: &Receiver<Msg>) {
    let mut failures = 0u32;
    let mut generation = 0u64;
    loop {
        let attempt = failures + 1;
        ctx.set(State::Starting { attempt });
        // The first run's pre-flight check already ran synchronously in `Tunnels::start`.
        let outcome = if generation > 0 && ctx.kind.listens_locally() {
            match preflight_bind(ctx.bind, ctx.bind_port, &ctx.bind_host) {
                Ok(()) => None,
                Err(e) => Some(Outcome::Failed {
                    reason: e.to_string(),
                    permanent: true,
                    was_up: false,
                }),
            }
        } else {
            None
        };
        generation += 1;
        let outcome = outcome.unwrap_or_else(|| run_once(ctx, rx, generation));
        let (reason, permanent, was_up) = match outcome {
            Outcome::Stopped => {
                ctx.set(State::Stopped);
                return;
            }
            Outcome::Failed {
                reason,
                permanent,
                was_up,
            } => (reason, permanent, was_up),
        };
        failures = if was_up { 1 } else { failures + 1 };
        let policy = &ctx.opts.reconnect;
        let held = ctx.no_reconnect.load(std::sync::atomic::Ordering::SeqCst);
        if permanent || !policy.enabled || held || failures >= policy.max_attempts.max(1) {
            ctx.set(State::Failed {
                reason,
                attempt: failures,
                retry_in: None,
            });
            // Wait (no CPU) for the user: stop, or retry from scratch.
            loop {
                match rx.recv() {
                    Ok(Msg::Stop) | Err(_) => {
                        ctx.set(State::Stopped);
                        return;
                    }
                    Ok(Msg::RetryNow) => {
                        failures = 0;
                        break;
                    }
                    Ok(Msg::Exited(_)) => {}
                }
            }
            continue;
        }
        let delay = backoff_delay(policy, failures);
        ctx.set(State::Failed {
            reason,
            attempt: failures,
            retry_in: Some(delay),
        });
        let deadline = Instant::now() + delay;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => {
                    ctx.set(State::Stopped);
                    return;
                }
                Ok(Msg::RetryNow) | Err(RecvTimeoutError::Timeout) => break,
                Ok(Msg::Exited(_)) => {}
            }
        }
    }
}

fn spawn_ssh(ctx: &Ctx) -> std::io::Result<Child> {
    let mut cmd = Command::new(&ctx.opts.ssh_program);
    cmd.args(&ctx.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        // Never pop up a GUI askpass (OpenSSH 8.4+); BatchMode already refuses terminal prompts.
        .env("SSH_ASKPASS_REQUIRE", "never")
        // Never inherit a Bitwarden session key from MyXterm's launch environment (VAULT-102 F10).
        .env_remove("BW_SESSION");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own process group, so stop() reaches ProxyJump children too.
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    cmd.spawn_alone()
}

fn run_once(ctx: &Ctx, rx: &Receiver<Msg>, generation: u64) -> Outcome {
    if let Some(cp) = &ctx.control_path {
        clear_control_socket(&ctx.opts.ssh_program, cp, &ctx.destination);
    }
    ctx.log(ctx.display.clone());
    // Every time anew: the ssh config may have changed since. On this thread, at most `config_check::LIMIT`.
    if let Some(allowed) = &ctx.team
        && let Err(e) = crate::config_check::check(&ctx.opts.ssh_program, &ctx.args, &[], allowed)
    {
        return Outcome::Failed {
            reason: e.to_string(),
            permanent: true,
            was_up: false,
        };
    }
    let mut child = match spawn_ssh(ctx) {
        Ok(c) => c,
        Err(e) => {
            return Outcome::Failed {
                reason: format!("can't run {}: {e}", ctx.opts.ssh_program.display()),
                permanent: true,
                was_up: false,
            };
        }
    };
    let stderr = child.stderr.take();
    let mut guard = ChildGuard(Some(child));
    *lock(&ctx.pid) = guard.id();
    let tail = Arc::new(Mutex::new(VecDeque::new()));
    if let Some(stderr) = stderr {
        let (tail, tx, notify, id) = (
            tail.clone(),
            ctx.tx.clone(),
            ctx.notify.clone(),
            ctx.id.clone(),
        );
        let spawned = std::thread::Builder::new()
            .name("tunnel ssh stderr".into())
            .spawn(move || read_stderr(stderr, &tail, &notify, &id, &tx, generation));
        if spawned.is_err() {
            guard.terminate();
            *lock(&ctx.pid) = None;
            return Outcome::Failed {
                reason: "can't start a thread".into(),
                permanent: false,
                was_up: false,
            };
        }
    }
    let finish = |guard: &mut ChildGuard, was_up: bool| {
        let status = guard.terminate();
        *lock(&ctx.pid) = None;
        let (reason, permanent) = classify(&lock(&tail), status, ctx);
        let reason = if was_up {
            format!("connection lost: {reason}")
        } else {
            reason
        };
        Outcome::Failed {
            reason,
            permanent,
            was_up,
        }
    };
    let stop = |guard: &mut ChildGuard| {
        guard.terminate();
        *lock(&ctx.pid) = None;
        Outcome::Stopped
    };

    // Starting: probe until ready, ssh exits, the user stops, or the start times out.
    let spawned = Instant::now();
    let mut socket_seen: Option<Instant> = None;
    loop {
        match rx.recv_timeout(PROBE_INTERVAL) {
            Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => return stop(&mut guard),
            Ok(Msg::Exited(g)) if g == generation => return finish(&mut guard, false),
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
        }
        if is_ready(ctx, spawned, &mut socket_seen) {
            break;
        }
        if spawned.elapsed() >= ctx.opts.start_timeout {
            guard.terminate();
            *lock(&ctx.pid) = None;
            return Outcome::Failed {
                reason: format!(
                    "no connection within {} s",
                    ctx.opts.start_timeout.as_secs_f32().round()
                ),
                permanent: false,
                was_up: false,
            };
        }
    }
    ctx.set(State::Up);

    // Up: block until ssh exits or the user stops. Nothing polls.
    loop {
        match rx.recv() {
            Ok(Msg::Stop) | Err(_) => return stop(&mut guard),
            Ok(Msg::Exited(g)) if g == generation => return finish(&mut guard, true),
            Ok(_) => {}
        }
    }
}

fn is_ready(ctx: &Ctx, spawned: Instant, socket_seen: &mut Option<Instant>) -> bool {
    match ctx.kind {
        Kind::Local | Kind::Dynamic => probe_addrs(ctx.bind, ctx.bind_port)
            .iter()
            .any(|a| TcpStream::connect_timeout(a, PROBE_TIMEOUT).is_ok()),
        Kind::Remote => match &ctx.control_path {
            // ssh sends the forward requests before it opens the control socket.
            Some(cp) => {
                if socket_seen.is_none() && cp.exists() {
                    *socket_seen = Some(Instant::now());
                }
                socket_seen.is_some_and(|t| t.elapsed() >= ctx.opts.remote_grace)
            }
            None => spawned.elapsed() >= ctx.opts.remote_ready_without_socket,
        },
    }
}

fn read_stderr(
    stderr: ChildStderr,
    tail: &Mutex<VecDeque<String>>,
    notify: &Notify,
    id: &str,
    tx: &Sender<Msg>,
    generation: u64,
) {
    let mut r = BufReader::new(stderr);
    let mut buf = Vec::new();
    let mut emitted = 0usize;
    loop {
        buf.clear();
        match (&mut r).take(MAX_LINE).read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let line: String = String::from_utf8_lossy(&buf)
            .trim_end()
            .chars()
            .map(|c| if c.is_control() { '?' } else { c })
            .collect();
        if line.trim().is_empty() {
            continue;
        }
        {
            let mut t = lock(tail);
            if t.len() == TAIL_LINES {
                t.pop_front();
            }
            t.push_back(line.clone());
        }
        emitted += 1;
        if emitted <= MAX_LOG_LINES {
            notify(Event::Log {
                id: id.to_string(),
                line,
            });
        } else if emitted == MAX_LOG_LINES + 1 {
            notify(Event::Log {
                id: id.to_string(),
                line: "… further ssh output not shown".into(),
            });
        }
    }
    let _ = tx.send(Msg::Exited(generation));
}

/// A user-facing reason from ssh's last stderr lines, and whether retrying can't help.
fn classify(tail: &VecDeque<String>, status: Option<ExitStatus>, ctx: &Ctx) -> (String, bool) {
    let bind = host_port(&ctx.bind_host, ctx.bind_port);
    let said = |l: &&String| !crate::config_check::no_kerberos(l);
    for line in tail.iter().rev().filter(said) {
        if let Some(r) = classify_line(line, &bind, ctx.bind_port, ctx.kind) {
            return r;
        }
    }
    let last = tail.iter().rev().find(said).cloned();
    let reason = match (last, status.and_then(|s| s.code())) {
        (Some(l), _) => l,
        (None, Some(c)) => format!("ssh exited with status {c}"),
        (None, None) => "ssh ended".into(),
    };
    (reason, false)
}

fn classify_line(line: &str, bind: &str, port: u16, kind: Kind) -> Option<(String, bool)> {
    let l = line.to_ascii_lowercase();
    let has = |p: &str| l.contains(p);
    if has("permission denied") || has("too many authentication failures") {
        return Some((
            "authentication failed: this tunnel uses system OpenSSH, which signs in with your SSH key or agent only. For a password or a one-time code, edit the tunnel and choose the built-in SSH engine".into(),
            true,
        ));
    }
    if has("host key verification failed")
        || has("remote host identification has changed")
        || (has("host key for") && has("has changed"))
    {
        return Some((
            "the server's host key isn't trusted yet (or it changed): open an SSH session to that server once, check \
             the fingerprint MyXterm shows and save it, then start the tunnel again"
                .into(),
            true,
        ));
    }
    if has("remote port forwarding failed") {
        // Often the server still holds the port for the previous connection; that clears on its own.
        return Some((
            format!("the server refused to listen on port {port} (in use there, or not allowed)"),
            false,
        ));
    }
    if has("address already in use")
        || has("cannot listen to port")
        || has("could not request local forwarding")
        || has("could not request dynamic forwarding")
    {
        let side = if kind == Kind::Remote {
            " on the server"
        } else {
            ""
        };
        return Some((format!("{bind}{side} is already in use"), true));
    }
    if has("bad configuration option")
        || has("bad local forwarding")
        || has("bad remote forwarding")
        || has("bad dynamic forwarding")
        || has("bad port")
        || has("command-line line")
    {
        return Some((format!("ssh refused the settings: {line}"), true));
    }
    if has("could not resolve hostname") {
        return Some((
            "can't resolve the server name (offline or DNS problem)".into(),
            false,
        ));
    }
    for (p, msg) in [
        ("connection refused", "the server refused the connection"),
        ("timed out", "the server didn't answer (timed out)"),
        ("network is unreachable", "network is unreachable"),
        ("no route to host", "no route to the server"),
        ("not responding", "the server stopped responding"),
        ("connection closed", "the server closed the connection"),
        ("connection reset", "the connection was reset"),
        ("broken pipe", "the connection broke"),
    ] {
        if has(p) {
            return Some((msg.into(), false));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn backoff_doubles_and_is_capped_at_60_s() {
        let r = Reconnect::default();
        let secs: Vec<u64> = (1..=9).map(|n| backoff_delay(&r, n).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        let r = Reconnect {
            max_delay: Duration::from_secs(600),
            ..Reconnect::default()
        };
        assert_eq!(backoff_delay(&r, 30), Duration::from_secs(60));
        assert_eq!(backoff_delay(&r, u32::MAX), Duration::from_secs(60));
    }

    #[test]
    fn ssh_messages_are_classified() {
        let c = |l: &str| classify_line(l, "127.0.0.1:8080", 8080, Kind::Local);
        assert!(c("ops@h: Permission denied (publickey).").expect("auth").1);
        assert!(c("Host key verification failed.").expect("hk").1);
        assert!(
            c("bind [127.0.0.1]:8080: Address already in use")
                .expect("in use")
                .1
        );
        assert!(
            !c("Error: remote port forwarding failed for listen port 9000")
                .expect("remote")
                .1
        );
        assert!(
            !c("ssh: connect to host h port 22: Connection refused")
                .expect("refused")
                .1
        );
        assert!(
            !c("ssh: Could not resolve hostname h: nodename nor servname provided")
                .expect("dns")
                .1
        );
        assert!(!c("Timeout, server h not responding.").expect("alive").1);
        assert_eq!(c("Welcome to the server"), None);
        assert_eq!(
            StartError::PortInUse {
                host: "127.0.0.1".into(),
                port: 8080
            }
            .to_string(),
            "port 8080 on 127.0.0.1 is already in use"
        );
    }

    #[test]
    fn state_chips() {
        assert_eq!(State::Starting { attempt: 1 }.label(), "Starting…");
        assert_eq!(
            State::Failed {
                reason: "x".into(),
                attempt: 2,
                retry_in: Some(Duration::from_secs(4))
            }
            .label(),
            "Retrying in 4 s"
        );
        assert!(!State::Stopped.is_active());
        assert!(
            !State::Failed {
                reason: "x".into(),
                attempt: 1,
                retry_in: None
            }
            .is_active()
        );
    }

    /// BUG-350: on macOS the port looked free beside such a program, and ssh then took it.
    #[cfg(unix)]
    #[test]
    fn preflight_sees_a_program_that_listens_on_every_address() {
        let l = TcpListener::bind("0.0.0.0:0").expect("bind");
        let port = l.local_addr().expect("addr").port();
        assert!(preflight_bind(Bind::Localhost, port, "localhost").is_err());
    }

    #[test]
    fn preflight_reports_a_busy_port() {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = l.local_addr().expect("addr").port();
        let e = preflight_bind(
            Bind::Ip("127.0.0.1".parse().expect("ip")),
            port,
            "127.0.0.1",
        )
        .expect_err("busy");
        assert_eq!(
            e.to_string(),
            format!("port {port} on 127.0.0.1 is already in use")
        );
        assert!(preflight_bind(Bind::Localhost, port, "localhost").is_err());
        drop(l);
        assert!(
            preflight_bind(
                Bind::Ip("127.0.0.1".parse().expect("ip")),
                port,
                "127.0.0.1"
            )
            .is_ok()
        );
        // An address that isn't on this machine can't be listened on.
        assert!(matches!(
            preflight_bind(
                Bind::Ip("192.0.2.1".parse().expect("ip")),
                port,
                "192.0.2.1"
            ),
            Err(StartError::CantListen { .. })
        ));
    }
}
