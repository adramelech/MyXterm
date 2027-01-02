//! One remote-desktop session = one helper child process (RDP_EMBED_R1 B1, Q2), whatever the protocol.
//!
//! - The helper gets no arguments but `--engine` and no environment secrets; the request (password included)
//!   goes over its stdin after start, then our copy is zeroized.
//! - Two threads per session: a writer that drains a bounded input queue into the helper's stdin (so a stalled
//!   helper never blocks the UI thread; input beyond the bound is dropped), and a reader that decodes the helper's
//!   stdout straight into the shared [`Framebuffer`] (one reused scratch buffer, no allocation per rect).
//! - The helper exits when its stdin closes, so it can't outlive this app. Dropping the [`Client`] asks it to
//!   disconnect, closes stdin and kills it if it hasn't exited after a grace period.
//! - **Disconnect wins** (BUG-070): from [`Client::disconnect`] on, nothing queued is written any more (a paste
//!   still waiting in the queue is wiped, not typed), no new input is taken, the protocol's disconnect frame is the
//!   next and last frame on the pipe, and the helper is killed if that frame can't be written at once or the helper
//!   is still there after the grace period. A crash of the helper
//!   (any cause: panic, abort, stack overflow, kill -9) ends only this session: the reader sees EOF and reports
//!   [`Update::Exited`].
//! - The UI is woken through `notify`, at most once until it calls [`Client::poll`] (coalesced).
//!
//! What a protocol supplies is its message set ([`Protocol`]): the hello, connect and disconnect frames, how to
//! decode and sanitize an event, and which events the reader acts on itself ([`Control`]). Its order check
//! (`Sequence`) stays with the protocol.

use crate::framebuffer::{Framebuffer, Rect};
use crate::pipe::{self, DecodeError};
use crate::relay::{Relay, Wire, WireSpec};
use crate::side::{Both, Side};
use myxterm_spawn_lock::SpawnAlone as _;
use std::collections::VecDeque;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// What the reader thread does with an event before it reaches the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// The helper's answer to `Hello`: must come first and carry the protocol's version.
    HelloAck { version: u16 },
    /// A new desktop (connected, or handed over to another server): the framebuffer starts black at this size.
    NewDesktop { width: u16, height: u16 },
    /// The same desktop at a new size: the picture is kept until the server repaints (RC1 S11.04).
    Resize { width: u16, height: u16 },
    /// End of a frame: wake the UI, nothing is queued.
    FrameEnd,
    /// Only the newest of its kind matters (bell, dropped-clipboard counters, the cursor): the event takes the queue
    /// position of the first one not yet polled and the newest value, so a flood of them takes one queue entry and
    /// never ends the session, and the order relative to other events is kept. `slot` < [`SLOTS`].
    Latest { slot: u8 },
    /// Anything else: queued for the UI.
    Other,
}

/// One protocol's message set on the pipe (RDP today; VNC next).
pub trait Protocol: 'static {
    /// The connect request (sent once, right after `Hello`).
    type Request;
    /// What the app sends while connected (keys, pointer, password, ...).
    type Command;
    /// What the helper reports.
    type Event: Send + std::fmt::Debug + 'static;
    /// For messages: "RDP", "VNC".
    const NAME: &'static str;
    /// For thread names: "rdp", "vnc".
    const PREFIX: &'static str;
    /// The pipe version both sides must agree on.
    const VERSION: u16;
    /// The tag of a rect frame (decoded by the reader straight into the framebuffer).
    const RECT_TAG: u8;
    /// The wire messages of a relayed session ([`crate::relay`]); `None`: the protocol has none.
    const WIRE: Option<WireSpec> = None;
    /// Whether a message goes to the session's side service ([`crate::side`]) instead of the UI. One that arrives in a
    /// session without such a service ends the session.
    fn side(tag: u8) -> bool {
        Self::WIRE.is_some_and(|w| w.is_event(tag))
    }
    /// Side messages are refused before the first desktop.
    const SIDE_NEEDS_DESKTOP: bool = false;
    /// Windows: the system ends the helper in the moment the app ends, however that happens. `false` only for a helper
    /// that has something to put right then (keys that it holds down) and that ends by itself for certain, also when it
    /// hangs: it must watch the app's process, not only its pipe.
    const ENDS_WITH_APP: bool = true;

    fn hello() -> Frame;
    fn connect(request: Self::Request) -> Frame;
    fn disconnect() -> Frame;
    fn encode(command: &Self::Command) -> Frame;
    fn decode(tag: u8, payload: &[u8]) -> Result<Self::Event, DecodeError>;
    /// Escapes and caps every string the helper relays from the server before the UI sees it.
    fn sanitize(event: Self::Event) -> Self::Event;
    fn control(event: &Self::Event) -> Control;
    /// Environment variables this request's helper needs besides the fixed list ([`child_env`]). Fixed names only.
    fn extra_env(_request: &Self::Request) -> &'static [&'static str] {
        &[]
    }
}

/// Finds a helper next to the running executable `exe`. Only when `allow_override` (debug builds) may `over`
/// (an environment variable) point elsewhere: release builds never do, so no environment variable can choose the
/// program that receives a password.
pub fn resolve_engine(
    name: &str,
    over: Option<std::ffi::OsString>,
    exe: &Path,
    allow_override: bool,
) -> Option<PathBuf> {
    if allow_override && let Some(p) = over {
        let p = PathBuf::from(p);
        return p.is_file().then_some(p);
    }
    let p = exe.parent()?.join(name);
    p.is_file().then_some(p)
}

/// The only environment variables the helper inherits (it gets nothing else from the app's environment). Windows
/// sockets need the system root; the rest is locale/time zone for messages and certificate validity. Names compare
/// case-insensitively on Windows (`windir` and `WINDIR` are the same variable there).
///
/// Deliberately **not** passed: `SSL_CERT_FILE` / `SSL_CERT_DIR` (and anything else a TLS stack reads). On Linux the
/// platform verifier would otherwise trust whatever CA file the app's environment names; the helper uses the system
/// trust store and MyXterm's pins only, so no environment variable can widen what a certificate is trusted for.
const ENV_ALLOW: &[&str] = &["SYSTEMROOT", "WINDIR", "TZ", "LANG", "LC_ALL"];

pub fn child_env(
    vars: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    case_insensitive: bool,
    extra: &[&str],
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    vars.filter(|(k, _)| {
        let Some(k) = k.to_str() else {
            return false;
        };
        ENV_ALLOW.iter().chain(extra).any(|a| {
            if case_insensitive {
                k.eq_ignore_ascii_case(a)
            } else {
                k == *a
            }
        })
    })
    .collect()
}

/// Bound of the input queue (keys, mouse moves). Mouse moves beyond it are dropped, never queued without limit.
pub const INPUT_QUEUE: usize = 512;
/// Bound of the event queue for the UI (rect data never goes here: it is in the framebuffer).
pub const EVENT_QUEUE: usize = 256;
/// How long a disconnected or dropped client waits for the helper to exit before killing it.
const EXIT_GRACE: Duration = Duration::from_secs(2);
/// How long `Disconnect` may take to reach the helper's pipe. A healthy helper reads its pipe all the time, so the
/// write is immediate; one that doesn't take it in this time is stalled with input still ahead of the `Disconnect`,
/// and is killed instead of being left to work through it.
const DISCONNECT_DELIVERY: Duration = Duration::from_millis(250);

/// Number of [`Control::Latest`] slots.
pub const SLOTS: usize = 5;

/// What the UI gets from [`Client::poll`].
#[derive(Debug, PartialEq, Eq)]
pub enum Update<E> {
    Event(E),
    /// The helper exited. `None` = clean exit after a close; `Some` = why it went away unexpectedly.
    Exited(Option<String>),
}

/// What the reader thread and the UI share (fields public for the protocols' own reader tests).
#[doc(hidden)]
pub struct Shared<E> {
    pub fb: Framebuffer,
    pub events: VecDeque<Update<E>>,
    /// Where each [`Control::Latest`] slot's not-yet-polled event sits in `events`.
    pub latest: [Option<usize>; SLOTS],
}

impl<E> Default for Shared<E> {
    fn default() -> Self {
        Shared {
            fb: Framebuffer::default(),
            events: VecDeque::new(),
            latest: [None; SLOTS],
        }
    }
}

/// What [`Client::disconnect`] and the writer thread share.
#[derive(Default)]
#[doc(hidden)]
pub struct Hangup {
    /// Disconnect (or kill) was asked for: no input is taken or written from now on.
    pub closing: AtomicBool,
    /// The writer is done: it wrote the disconnect frame and closed the pipe, or the pipe broke.
    pub said: AtomicBool,
    /// The watchdog that kills a helper which doesn't go has been started (once).
    pub watched: AtomicBool,
}

pub struct Client<P: Protocol> {
    input: SyncSender<Zeroizing<Vec<u8>>>,
    shared: Arc<Mutex<Shared<P::Event>>>,
    pending: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    hangup: Arc<Hangup>,
    pid: u32,
}

impl<P: Protocol> std::fmt::Debug for Client<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}::Client", P::PREFIX)
    }
}

/// Queues an update for the UI. A full queue is not a reason to lose state (a dropped `Connected` or `Failed`
/// would leave the card wrong): it ends the session instead (`false`).
#[doc(hidden)]
pub fn push<E>(shared: &Mutex<Shared<E>>, u: Update<E>) -> bool {
    let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
    if s.events.len() >= EVENT_QUEUE {
        return false;
    }
    s.events.push_back(u);
    true
}

/// The final update always fits: it replaces whatever is left if the queue is full.
#[doc(hidden)]
pub fn push_final<E>(shared: &Mutex<Shared<E>>, u: Update<E>) {
    let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
    if s.events.len() >= EVENT_QUEUE {
        s.events.pop_back();
        let gone = s.events.len();
        for at in &mut s.latest {
            if *at == Some(gone) {
                *at = None;
            }
        }
    }
    s.events.push_back(u);
}

/// Queues a latest-wins event ([`Control::Latest`]): replaces the slot's queued event if there is one, else queues
/// it like [`push`]. `false` for a slot out of range or a full queue.
#[doc(hidden)]
pub fn push_latest<E>(shared: &Mutex<Shared<E>>, slot: u8, ev: E) -> bool {
    let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
    let Some(at) = s.latest.get(usize::from(slot)).copied() else {
        return false;
    };
    if let Some(i) = at
        && let Some(e) = s.events.get_mut(i)
    {
        *e = Update::Event(ev);
        return true;
    }
    if s.events.len() >= EVENT_QUEUE {
        return false;
    }
    s.events.push_back(Update::Event(ev));
    let i = s.events.len() - 1;
    s.latest[usize::from(slot)] = Some(i);
    true
}

/// How a helper is started: `--engine`, the pipe on stdin and stdout, stderr dropped, an allow-listed environment.
/// On Windows also CREATE_NO_WINDOW: the helper is a console program and the app is not, so without the flag Windows
/// opens a console window for every session (issue #324). The pipes don't need a console.
pub(crate) fn engine_command(engine: &Path, extra_env: &[&str]) -> Process {
    let mut cmd = Process::new(engine);
    cmd.arg("--engine")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // A panic message from the protocol code can carry server bytes or the user name: not into the app's log.
        .stderr(Stdio::null())
        .env_clear()
        .envs(child_env(std::env::vars_os(), cfg!(windows), extra_env));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Win32 `CREATE_NO_WINDOW`.
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

impl<P: Protocol> Client<P> {
    /// Starts the helper at `engine` and asks it to connect. `notify` is called (from the reader thread) when there
    /// is something new to [`Client::poll`]; it is not called again until the UI has polled.
    pub fn spawn(
        engine: &Path,
        request: P::Request,
        notify: Box<dyn Fn() + Send + Sync>,
    ) -> std::io::Result<Client<P>> {
        Self::start(engine, request, notify, None)
    }

    /// As [`Client::spawn`] for a session whose server bytes the app relays ([`crate::relay`]): the helper's wire
    /// frames go to the returned [`Relay`], never to the UI. Fails for a protocol without wire messages.
    pub fn spawn_relayed(
        engine: &Path,
        request: P::Request,
        notify: Box<dyn Fn() + Send + Sync>,
    ) -> std::io::Result<(Client<P>, Relay)> {
        let spec = P::WIRE.ok_or_else(|| std::io::Error::other("no wire messages"))?;
        let relay = Relay(Arc::new(Wire::new(spec)));
        let client = Self::start(engine, request, notify, Some(relay.0.clone()))?;
        Ok((client, relay))
    }

    /// As [`Client::spawn_relayed`] with a side service beside the relay ([`Client::spawn_beside`]).
    pub fn spawn_relayed_beside(
        engine: &Path,
        request: P::Request,
        notify: Box<dyn Fn() + Send + Sync>,
        side: Arc<dyn Side>,
    ) -> std::io::Result<(Client<P>, Relay)> {
        let spec = P::WIRE.ok_or_else(|| std::io::Error::other("no wire messages"))?;
        let relay = Relay(Arc::new(Wire::new(spec)));
        let both = Both::new(relay.0.clone(), side);
        let client = Self::start(engine, request, notify, Some(Arc::new(both)))?;
        Ok((client, relay))
    }

    /// As [`Client::spawn`] with a side service (shared folders): it gets the messages [`Protocol::side`] names.
    pub fn spawn_beside(
        engine: &Path,
        request: P::Request,
        notify: Box<dyn Fn() + Send + Sync>,
        side: Arc<dyn Side>,
    ) -> std::io::Result<Client<P>> {
        Self::start(engine, request, notify, Some(side))
    }

    fn start(
        engine: &Path,
        request: P::Request,
        notify: Box<dyn Fn() + Send + Sync>,
        side: Option<Arc<dyn Side>>,
    ) -> std::io::Result<Client<P>> {
        let mut child = engine_command(engine, P::extra_env(&request)).spawn_alone()?;
        // Windows: the helper dies with the job when the app's handle closes, also if the app is killed.
        #[cfg(windows)]
        let job = if P::ENDS_WITH_APP {
            use std::os::windows::io::AsRawHandle;
            let mut info = win32job::ExtendedLimitInfo::new();
            info.limit_kill_on_job_close();
            match win32job::Job::create_with_limit_info(&info)
                .and_then(|j| j.assign_process(child.as_raw_handle() as isize).map(|()| j))
            {
                Ok(j) => Some(j),
                Err(e) => {
                    let _ = child.kill();
                    return Err(std::io::Error::other(format!(
                        "couldn't contain the {} engine in a job object: {e}",
                        P::NAME
                    )));
                }
            }
        } else {
            None
        };
        // Elsewhere the helper exits on stdin EOF (and, on Linux, with PR_SET_PDEATHSIG set by itself).
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("no helper stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("no helper stdout"))?;
        let (tx, rx) = sync_channel::<Zeroizing<Vec<u8>>>(INPUT_QUEUE);
        // Hello and Connect go first, through the same queue (ordering), before any input.
        tx.send(P::hello())
            .map_err(|_| std::io::Error::other("input queue closed"))?;
        tx.send(P::connect(request))
            .map_err(|_| std::io::Error::other("input queue closed"))?;
        let hangup = Arc::new(Hangup::default());
        if let Some(s) = &side {
            s.set_writer(Some(tx.clone()));
        }
        {
            let hangup = hangup.clone();
            let side = side.clone();
            std::thread::Builder::new()
                .name(format!("{}-input", P::PREFIX))
                .spawn(move || writer_beside(stdin, rx, &hangup, P::disconnect, side.as_deref()))?;
        }

        let shared = Arc::new(Mutex::new(Shared::default()));
        let pending = Arc::new(AtomicBool::new(false));
        let child = Arc::new(Mutex::new(Some(child)));
        {
            let shared = shared.clone();
            let pending = pending.clone();
            let hangup = hangup.clone();
            let child = child.clone();
            std::thread::Builder::new()
                .name(format!("{}-frames", P::PREFIX))
                .spawn(move || {
                    let wake = || {
                        if !pending.swap(true, Ordering::AcqRel) {
                            notify();
                        }
                    };
                    let result = reader_beside::<P>(
                        BufReader::with_capacity(256 << 10, stdout),
                        &shared,
                        &wake,
                        side.as_deref(),
                    );
                    if let Some(s) = &side {
                        s.helper_gone();
                    }
                    // Reap the process so it is not left a zombie; report how it ended. A helper that closed its
                    // output but keeps running is killed after the grace period; one that broke the protocol is
                    // killed at once.
                    let grace = if result.is_err() {
                        Duration::ZERO
                    } else {
                        EXIT_GRACE
                    };
                    let status = reap(&child, grace);
                    // The job (Windows) closes only now, after the helper is gone.
                    #[cfg(windows)]
                    drop(job);
                    let why = match (result, hangup.closing.load(Ordering::Acquire)) {
                        (_, true) => None,
                        (Err(e), false) => Some(format!("the {} engine stopped: {e}", P::NAME)),
                        (Ok(()), false) => match status {
                            Some(s) if s.success() => None,
                            Some(s) => {
                                Some(format!("the {} engine exited unexpectedly ({s})", P::NAME))
                            }
                            None => Some(format!("the {} engine exited unexpectedly", P::NAME)),
                        },
                    };
                    push_final(&shared, Update::Exited(why));
                    wake();
                })?;
        }
        Ok(Client {
            input: tx,
            shared,
            pending,
            child,
            hangup,
            pid,
        })
    }

    /// A client without a helper process, over an input queue and a child slot the caller provides (the protocols'
    /// own tests drive the real writer with it).
    #[doc(hidden)]
    pub fn from_parts(
        input: SyncSender<Zeroizing<Vec<u8>>>,
        child: Option<Child>,
        hangup: Arc<Hangup>,
    ) -> Client<P> {
        Client {
            input,
            shared: Arc::new(Mutex::new(Shared::default())),
            pending: Arc::new(AtomicBool::new(false)),
            child: Arc::new(Mutex::new(child)),
            hangup,
            pid: 0,
        }
    }

    #[doc(hidden)]
    pub fn hangup(&self) -> &Hangup {
        &self.hangup
    }

    #[doc(hidden)]
    pub fn input(&self) -> &SyncSender<Zeroizing<Vec<u8>>> {
        &self.input
    }

    /// The helper's process id (tests: checking it exits).
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Queues input for the helper. Never blocks: when the queue is full the event is dropped. After
    /// [`Client::disconnect`] nothing is taken.
    pub fn send(&self, c: &P::Command) -> bool {
        if self.hangup.closing.load(Ordering::Acquire) {
            return false;
        }
        match self.input.try_send(P::encode(c)) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => false,
        }
    }

    pub fn send_all(&self, cmds: &[P::Command]) {
        for c in cmds {
            self.send(c);
        }
    }

    /// Queues one encoded command if there is room (see [`Outbox`]): never blocks, never drops. After
    /// [`Client::disconnect`] the answer is [`TrySend::Gone`]: the backlog is discarded, not kept for later.
    pub fn try_send_frame(&self, frame: Frame) -> TrySend {
        if self.hangup.closing.load(Ordering::Acquire) {
            return TrySend::Gone;
        }
        match self.input.try_send(frame) {
            Ok(()) => TrySend::Sent,
            Err(TrySendError::Full(back)) => TrySend::Full(back),
            Err(TrySendError::Disconnected(_)) => TrySend::Gone,
        }
    }

    /// Takes everything that arrived since the last poll and re-arms the wake-up.
    pub fn poll(&self, out: &mut Vec<Update<P::Event>>) {
        self.pending.store(false, Ordering::Release);
        let mut s = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        out.extend(s.events.drain(..));
        s.latest = [None; SLOTS];
    }

    /// Runs `f` with the framebuffer locked (the UI copies damaged tiles out of it).
    pub fn with_framebuffer<R>(&self, f: impl FnOnce(&mut Framebuffer) -> R) -> R {
        let mut s = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        f(&mut s.fb)
    }

    /// Ends the session now, cleanly if the helper lets it (BUG-070). From here on:
    ///
    /// - no input is taken ([`Client::send`], [`Client::try_send_frame`]);
    /// - everything still in the queue is wiped unwritten (a paste backlog is never typed after this call);
    /// - the disconnect frame is the next frame on the helper's pipe, and the pipe closes behind it;
    /// - a helper that doesn't take that frame within [`DISCONNECT_DELIVERY`] (it is stalled, with input still
    ///   ahead of the disconnect), or hasn't exited [`EXIT_GRACE`] later, is killed.
    ///
    /// Never blocks. Calling it again does nothing more.
    pub fn disconnect(&self) {
        self.hangup.closing.store(true, Ordering::Release);
        // Wakes a writer waiting on an empty queue. With a full queue it is awake already; it doesn't matter which
        // frame it takes next, because from now on it writes the disconnect frame in place of anything it finds.
        let _ = self.input.try_send(P::disconnect());
        if self.hangup.watched.swap(true, Ordering::AcqRel) {
            return;
        }
        let (hangup, child) = (self.hangup.clone(), self.child.clone());
        let started = std::thread::Builder::new()
            .name(format!("{}-reap", P::PREFIX))
            .spawn(move || {
                let _ = hang_up(&hangup.said, &child, DISCONNECT_DELIVERY, EXIT_GRACE);
            });
        if started.is_err() {
            // No thread to wait with: the helper goes now.
            kill_child(&self.child);
        }
    }

    /// Kills the helper at once (it is untrusted and may be stuck).
    pub fn kill(&self) {
        self.hangup.closing.store(true, Ordering::Release);
        kill_child(&self.child);
    }
}

impl<P: Protocol> Drop for Client<P> {
    fn drop(&mut self) {
        // The same as a disconnect: nothing queued is written any more, the disconnect frame goes out, the pipe
        // closes (the helper exits on EOF), and the helper is killed if it is still there after the grace period
        // (a deadlocked decoder must not outlive its tab).
        self.disconnect();
    }
}

fn kill_child(child: &Mutex<Option<Child>>) {
    if let Some(c) = child.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
        let _ = c.kill();
    }
}

/// After a disconnect: gives the writer `delivery` to put the frame on the helper's pipe and kills the helper if
/// it didn't (see [`DISCONNECT_DELIVERY`]); then waits up to `grace` for the helper to exit and kills it if it is
/// still there.
#[doc(hidden)]
pub fn hang_up(
    said: &AtomicBool,
    child: &Mutex<Option<Child>>,
    delivery: Duration,
    grace: Duration,
) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + delivery;
    while !said.load(Ordering::Acquire) {
        if Instant::now() >= deadline {
            kill_child(child);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    reap(child, grace)
}

#[doc(hidden)]
/// Waits up to `grace` for the helper to exit (the lock is held only for each check), then kills it.
pub fn reap(child: &Mutex<Option<Child>>, grace: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + grace;
    loop {
        {
            let mut g = child.lock().unwrap_or_else(|p| p.into_inner());
            let c = g.as_mut()?;
            match c.try_wait() {
                Ok(Some(s)) => return Some(s),
                Ok(None) if Instant::now() < deadline => {}
                _ => {
                    let _ = c.kill();
                    return c.wait().ok();
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Writes each frame straight to the pipe, unbuffered: a password frame is never copied into a buffer that isn't
/// wiped (each frame is a zeroizing `Vec`, dropped right after the write).
///
/// Once a disconnect was asked for ([`Hangup::closing`]), nothing that is still queued is written: the frames are
/// dropped (wiped) and the disconnect frame (`disconnect()`) goes out in their place, as the last frame. At most the
/// one frame that was already being written when the user disconnected is completed (a frame is never cut in half).
#[doc(hidden)]
pub fn writer(
    pipe: impl Write,
    rx: Receiver<Zeroizing<Vec<u8>>>,
    hangup: &Hangup,
    disconnect: fn() -> Frame,
) {
    writer_beside(pipe, rx, hangup, disconnect, None)
}

/// [`writer`] with a side service's frames: control frames always go first; a side frame is written only when no
/// control frame is waiting, one at a time; after a disconnect none is written (review VNC-TUNNEL-R1 M1).
#[doc(hidden)]
pub fn writer_beside(
    mut pipe: impl Write,
    rx: Receiver<Zeroizing<Vec<u8>>>,
    hangup: &Hangup,
    disconnect: fn() -> Frame,
    side: Option<&dyn Side>,
) {
    loop {
        let frame = match rx.try_recv() {
            Ok(f) => f,
            Err(TryRecvError::Disconnected) => break,
            Err(TryRecvError::Empty) => {
                if let Some(f) = side.and_then(Side::take) {
                    if hangup.closing.load(Ordering::Acquire) {
                        drop(f);
                        while rx.try_recv().is_ok() {}
                        let _ = pipe.write_all(&disconnect());
                        break;
                    }
                    if pipe.write_all(&f).is_err() {
                        break;
                    }
                    continue;
                }
                match rx.recv() {
                    Ok(f) => f,
                    Err(_) => break,
                }
            }
        };
        if hangup.closing.load(Ordering::Acquire) {
            drop(frame);
            while rx.try_recv().is_ok() {}
            let _ = pipe.write_all(&disconnect());
            break;
        }
        // An empty frame only wakes the writer for a side frame.
        if frame.is_empty() {
            if let Some(s) = side {
                s.nudge_taken();
            }
            continue;
        }
        if pipe.write_all(&frame).is_err() {
            break;
        }
    }
    // Queue closed (client dropped), disconnect, or a broken pipe: stdin closes here and the helper exits.
    drop(pipe);
    if let Some(s) = side {
        s.set_writer(None);
        s.writer_gone();
    }
    hangup.said.store(true, Ordering::Release);
}

/// Decodes the helper's output until EOF. Rects go straight into the framebuffer after validation.
#[doc(hidden)]
pub fn reader<P: Protocol>(
    r: impl Read,
    shared: &Mutex<Shared<P::Event>>,
    wake: &dyn Fn(),
) -> std::io::Result<()> {
    reader_beside::<P>(r, shared, wake, None)
}

/// [`reader`] with a side service: its messages go to `side`, never to the UI. Without `side` such a message ends the
/// session, as does one that breaks the service's rules.
#[doc(hidden)]
pub fn reader_beside<P: Protocol>(
    mut r: impl Read,
    shared: &Mutex<Shared<P::Event>>,
    wake: &dyn Fn(),
    side: Option<&dyn Side>,
) -> std::io::Result<()> {
    let mut scratch: Vec<u8> = Vec::new();
    let mut hello = false;
    let mut desktop = false;
    while let Some((tag, len)) = pipe::read_header(&mut r)? {
        if tag == P::RECT_TAG {
            if len < 8 {
                return Err(DecodeError("short rect").into());
            }
            let mut head = [0u8; 8];
            r.read_exact(&mut head)?;
            let rect = Rect {
                x: u16::from_le_bytes([head[0], head[1]]),
                y: u16::from_le_bytes([head[2], head[3]]),
                w: u16::from_le_bytes([head[4], head[5]]),
                h: u16::from_le_bytes([head[6], head[7]]),
            };
            let n = len - 8;
            if n != usize::from(rect.w) * usize::from(rect.h) * 4 {
                return Err(DecodeError("rect length").into());
            }
            // Grows to the largest strip once, then reused (no allocation per rect).
            if scratch.len() < n {
                scratch.resize(n, 0);
            }
            r.read_exact(&mut scratch[..n])?;
            let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
            // An out-of-bounds rect from the (untrusted) helper is dropped, not trusted.
            let _ = s.fb.write_rect(rect, &scratch[..n]);
            continue;
        }
        if scratch.len() < len {
            scratch.resize(len, 0);
        }
        r.read_exact(&mut scratch[..len])?;
        if P::side(tag) {
            let Some(s) = side else {
                return Err(DecodeError("a message nothing here asked for").into());
            };
            if !hello {
                return Err(DecodeError("no hello").into());
            }
            let relayed = P::WIRE.is_some_and(|w| w.is_event(tag));
            if P::SIDE_NEEDS_DESKTOP && !desktop && !relayed {
                return Err(DecodeError("a side message before the desktop").into());
            }
            s.event(tag, &scratch[..len])
                .map_err(std::io::Error::other)?;
            continue;
        }
        let ev = P::sanitize(P::decode(tag, &scratch[..len])?);
        match P::control(&ev) {
            Control::HelloAck { version } => {
                if version != P::VERSION {
                    return Err(std::io::Error::other(format!(
                        "{} engine protocol {version}, app expects {}: reinstall MyXterm",
                        P::NAME,
                        P::VERSION
                    )));
                }
                hello = true;
                continue;
            }
            _ if !hello => return Err(DecodeError("no hello").into()),
            // A new desktop starts black: nothing of another session's picture is ever shown under it.
            Control::NewDesktop { width, height } => {
                desktop = true;
                let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
                if let Err(e) = s.fb.resize(width, height) {
                    return Err(std::io::Error::other(e.to_string()));
                }
            }
            // The same desktop at a new size keeps its picture until the server repaints (RC1 S11.04).
            Control::Resize { width, height } => {
                let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
                if let Err(e) = s.fb.resize_keeping(width, height) {
                    return Err(std::io::Error::other(e.to_string()));
                }
            }
            Control::FrameEnd => {
                wake();
                continue;
            }
            Control::Latest { slot } => {
                if !push_latest(shared, slot, ev) {
                    return Err(std::io::Error::other(format!(
                        "the {} engine sent more messages than the app can take",
                        P::NAME
                    )));
                }
                wake();
                continue;
            }
            Control::Other => {}
        }
        if !push(shared, Update::Event(ev)) {
            return Err(std::io::Error::other(format!(
                "the {} engine sent more messages than the app can take",
                P::NAME
            )));
        }
        wake();
    }
    Ok(())
}

/// One encoded command on its way to the helper (wiped when dropped: it may be text the user typed).
pub type Frame = Zeroizing<Vec<u8>>;

/// The result of offering one frame to the helper's input queue.
pub enum TrySend {
    Sent,
    /// The queue is full: the frame comes back.
    Full(Frame),
    /// The helper is gone.
    Gone,
}

/// What [`Outbox::flush`] left.
#[derive(Debug, PartialEq, Eq)]
pub enum Flush {
    /// Everything went out.
    Empty,
    /// The queue filled up: the rest waits (try again shortly).
    Blocked,
    /// The helper is gone: the backlog was discarded.
    Gone,
}

/// The pane's input backlog in front of the helper's bounded queue: when the queue is full, input waits here in
/// order instead of being dropped (a long text commit, a burst of keys on a slow link). Bounded too: past
/// [`Outbox::MAX`] frames a whole new batch is refused (never part of one, so no key is left pressed) and counted.
#[derive(Default)]
pub struct Outbox {
    queue: VecDeque<Frame>,
    refused: usize,
    /// The queue ends with a reset ([`Outbox::push_reset`]).
    reset: bool,
}

impl Outbox {
    /// About 32,000 typed characters (two frames each).
    pub const MAX: usize = 65_536;

    /// Appends one batch (the commands of one input event). False when it was refused (backlog full).
    pub fn push_batch(&mut self, frames: Vec<Frame>) -> bool {
        if self.queue.len() + frames.len() > Self::MAX {
            self.refused += frames.len();
            return false;
        }
        self.reset &= frames.is_empty();
        self.queue.extend(frames);
        true
    }

    /// After a refused batch: what lets go of every key and button, so that no release is lost with it (issue #462). It is
    /// taken over the limit, once until the next batch gets in, which keeps the queue bounded.
    pub fn push_reset(&mut self, frames: Vec<Frame>) {
        if !std::mem::replace(&mut self.reset, true) {
            self.queue.extend(frames);
        }
    }

    /// Hands frames to `send` in order until it is full or the backlog is empty.
    pub fn flush(&mut self, mut send: impl FnMut(Frame) -> TrySend) -> Flush {
        while let Some(f) = self.queue.pop_front() {
            match send(f) {
                TrySend::Sent => {}
                TrySend::Full(back) => {
                    self.queue.push_front(back);
                    return Flush::Blocked;
                }
                TrySend::Gone => {
                    self.clear();
                    return Flush::Gone;
                }
            }
        }
        Flush::Empty
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn clear(&mut self) {
        self.queue.clear();
        self.reset = false;
    }

    /// Frames refused since the last call (for a notice).
    pub fn take_refused(&mut self) -> usize {
        std::mem::take(&mut self.refused)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Control, DecodeError, EVENT_QUEUE, Flush, Frame, Outbox, Protocol, Shared, TrySend, Update,
        push_final, reader,
    };
    use std::sync::Mutex;

    /// A protocol with just enough to drive the reader: hello, an ordinary event and two latest-wins kinds.
    #[derive(Debug, PartialEq, Eq)]
    enum Toy {
        Hello,
        Note(u8),
        Bell(u8),
        Cut(u8),
    }

    struct ToyProtocol;

    impl Protocol for ToyProtocol {
        type Request = ();
        type Command = ();
        type Event = Toy;
        const NAME: &'static str = "Toy";
        const PREFIX: &'static str = "toy";
        const VERSION: u16 = 1;
        const RECT_TAG: u8 = 0xEE;
        fn hello() -> Frame {
            frame(0)
        }
        fn connect((): ()) -> Frame {
            frame(0)
        }
        fn disconnect() -> Frame {
            frame(0)
        }
        fn encode((): &()) -> Frame {
            frame(0)
        }
        fn decode(tag: u8, p: &[u8]) -> Result<Toy, DecodeError> {
            match (tag, p) {
                (1, []) => Ok(Toy::Hello),
                (2, [n]) => Ok(Toy::Note(*n)),
                (3, [n]) => Ok(Toy::Bell(*n)),
                (4, [n]) => Ok(Toy::Cut(*n)),
                _ => Err(DecodeError("toy")),
            }
        }
        fn sanitize(e: Toy) -> Toy {
            e
        }
        fn control(e: &Toy) -> Control {
            match e {
                Toy::Hello => Control::HelloAck { version: 1 },
                Toy::Note(_) => Control::Other,
                Toy::Bell(_) => Control::Latest { slot: 0 },
                Toy::Cut(_) => Control::Latest { slot: 1 },
            }
        }
    }

    fn msg(tag: u8, payload: &[u8]) -> Vec<u8> {
        let mut v = u32::try_from(payload.len() + 1)
            .unwrap()
            .to_le_bytes()
            .to_vec();
        v.push(tag);
        v.extend_from_slice(payload);
        v
    }

    fn drain(s: &Mutex<Shared<Toy>>) -> Vec<Update<Toy>> {
        let mut g = s.lock().unwrap();
        g.latest = [None; super::SLOTS];
        g.events.drain(..).collect()
    }

    #[test]
    fn latest_wins_events_keep_their_place_and_never_flood_the_queue() {
        let s = Mutex::new(Shared::<Toy>::default());
        let mut bytes = msg(1, &[]);
        bytes.extend(msg(2, &[1]));
        for i in 0..10_000u32 {
            bytes.extend(msg(3, &[(i % 251) as u8]));
            bytes.extend(msg(4, &[(i % 241) as u8]));
        }
        bytes.extend(msg(2, &[2]));
        bytes.extend(msg(3, &[200]));
        reader::<ToyProtocol>(&bytes[..], &s, &|| {}).unwrap();
        // The first bell and cut keep their place (before Note(2)) and carry the newest values.
        assert_eq!(
            drain(&s),
            vec![
                Update::Event(Toy::Note(1)),
                Update::Event(Toy::Bell(200)),
                Update::Event(Toy::Cut((9_999 % 241) as u8)),
                Update::Event(Toy::Note(2)),
            ]
        );
        // After a poll, the next one queues anew.
        let mut more = msg(1, &[]);
        more.extend(msg(3, &[5]));
        reader::<ToyProtocol>(&more[..], &s, &|| {}).unwrap();
        assert_eq!(drain(&s), vec![Update::Event(Toy::Bell(5))]);
    }

    #[test]
    fn a_full_queue_still_ends_the_session_and_slots_stay_consistent() {
        let s = Mutex::new(Shared::<Toy>::default());
        let mut bytes = msg(1, &[]);
        for i in 0..EVENT_QUEUE - 1 {
            bytes.extend(msg(2, &[(i % 251) as u8]));
        }
        bytes.extend(msg(3, &[1]));
        reader::<ToyProtocol>(&bytes[..], &s, &|| {}).unwrap();
        assert_eq!(s.lock().unwrap().events.len(), EVENT_QUEUE);
        // A full queue refuses a new kind; the queued bell is still replaced in place.
        assert!(
            reader::<ToyProtocol>(&[msg(1, &[]), msg(4, &[1])].concat()[..], &s, &|| {}).is_err()
        );
        reader::<ToyProtocol>(&[msg(1, &[]), msg(3, &[9])].concat()[..], &s, &|| {}).unwrap();
        assert_eq!(
            s.lock().unwrap().events.back(),
            Some(&Update::Event(Toy::Bell(9)))
        );
        // The final update replaces the bell; the slot no longer points at it.
        push_final(&s, Update::Exited(None));
        assert_eq!(s.lock().unwrap().latest, [None; super::SLOTS]);
        assert_eq!(s.lock().unwrap().events.back(), Some(&Update::Exited(None)));
    }

    #[test]
    fn a_slot_out_of_range_ends_the_session() {
        let s = Mutex::new(Shared::<Toy>::default());
        assert!(!super::push_latest(&s, super::SLOTS as u8, Toy::Bell(1)));
    }

    fn frame(n: u8) -> Frame {
        zeroize::Zeroizing::new(vec![n])
    }

    #[test]
    fn a_full_queue_keeps_input_in_order_and_drops_nothing() {
        let mut out = Outbox::default();
        // 1,500 typed characters = 3,000 frames; the helper queue takes 512 at a time.
        let batch: Vec<Frame> = (0..3000u32).map(|i| frame((i % 251) as u8)).collect();
        assert!(out.push_batch(batch));
        let mut delivered: Vec<u8> = Vec::new();
        let mut room = 512;
        let mut rounds = 0;
        loop {
            let r = out.flush(|f| {
                if room == 0 {
                    return TrySend::Full(f);
                }
                room -= 1;
                delivered.push(f[0]);
                TrySend::Sent
            });
            rounds += 1;
            if r == Flush::Empty {
                break;
            }
            assert_eq!(r, Flush::Blocked);
            room = 512; // the writer drained the queue
        }
        assert_eq!(delivered.len(), 3000);
        assert!(
            delivered
                .iter()
                .enumerate()
                .all(|(i, b)| *b == (i % 251) as u8),
            "in order"
        );
        assert_eq!(rounds, 6);
        assert_eq!(out.take_refused(), 0);
    }

    #[test]
    fn the_backlog_is_bounded_by_whole_batches_and_cleared_when_the_helper_is_gone() {
        let mut out = Outbox::default();
        assert!(out.push_batch((0..Outbox::MAX - 1).map(|_| frame(1)).collect()));
        // A key press + release never splits: the whole batch is refused and counted.
        assert!(!out.push_batch(vec![frame(2), frame(3)]));
        assert_eq!(out.len(), Outbox::MAX - 1);
        assert_eq!(out.take_refused(), 2);
        // The release among them isn't lost: a reset follows, over the limit and once until something gets in again.
        for _ in 0..3 {
            assert!(!out.push_batch(vec![frame(2), frame(3)]));
            out.push_reset(vec![frame(9), frame(9)]);
        }
        assert_eq!(out.len(), Outbox::MAX + 1);
        let mut left = 4;
        let sent = out.flush(|f| {
            if left == 0 {
                return TrySend::Full(f);
            }
            left -= 1;
            TrySend::Sent
        });
        assert_eq!(sent, Flush::Blocked);
        assert!(out.push_batch(vec![frame(1), frame(1), frame(1)]));
        assert!(!out.push_batch(vec![frame(1)]));
        out.push_reset(vec![frame(9)]);
        assert_eq!(out.len(), Outbox::MAX + 1);
        assert_eq!(out.flush(|_| TrySend::Gone), Flush::Gone);
        assert!(out.is_empty());
    }
}
