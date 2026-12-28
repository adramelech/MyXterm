//! Session channels: interactive shell with a PTY, exec with structured argv, the SFTP subsystem, and the byte stream used
//! by forwards and jump hops.
//!
//! **Flow control (F-COR-1, ADR-0004 point 5, FLOW_CONTROL_R1).** The connection runs russh with
//! `consumer_window_adjust` (our vendored patch): russh doesn't re-open a channel's window when data is taken out of its
//! per-channel queue. Every channel here has a *pump* task that always drains that queue into an engine queue, so the
//! transport never waits on a consumer (russh's queue has a fixed number of message slots, docs/design/RUSSH_0_67.md);
//! the window is re-opened only when **our consumer takes** the data (or when we discard it),
//! in batches of a quarter window, through [`russh::WindowCredit`]. So an honest peer can never have more than one
//! window ([`WINDOW`]) queued here: a fast server with a slow consumer is paused by the protocol, nothing is closed.
//!
//! Three separate limits, three reasons ([`ChannelCloseReason`]):
//! - **Window violation**: the engine counts payload bytes received minus bytes credited; a peer that sends more than
//!   the window it was given has broken RFC 4254 section 5.2. Its channel is closed and gets no more credit.
//! - **Memory cap** (`ConnectConfig::channel_byte_cap`, payload + a per-event overhead): a backstop that an honest
//!   peer cannot reach (small data events are coalesced, and the cap is at least two windows).
//! - **X11 pre-authentication limit**: an X client that sends more than 64 KiB before its cookie is checked.
//!
//! Invariants: the pump never awaits a credit (crediting is a synchronous message to russh's session), and never awaits
//! its consumer. Bytes are credited when the consumer takes them, when the pump drops them (stderr types we don't
//! deliver, a reader that is gone), and when a reader is dropped with data still queued (FLOW_CONTROL_R1 M1). No
//! timers: the liveness argument is that uncredited consumed bytes stay below the quarter-window threshold, so the peer
//! always has three quarters of a window.

use crate::error::{Error, Result};
use crate::timeline::Recorder;
use bytes::{Bytes, BytesMut};
use russh::client::Msg;
use russh::{Channel, ChannelMsg, ChannelWriteHalf, WindowCredit};
use std::collections::VecDeque;
use std::future::poll_fn;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::runtime::Handle as Runtime;

/// The receive window russh grants every channel (its `Config::window_size`; OpenSSH's session default too).
pub const WINDOW: u32 = 2 * 1024 * 1024;
/// Bytes accounted per queued event on top of its payload, so many tiny events are bounded too.
const EVENT_OVERHEAD: usize = 64;
/// Data events smaller than this are appended to the queue's last event of the same kind (FLOW_CONTROL_R1 M3.1)...
const SMALL: usize = 4 * 1024;
/// ...up to this size per coalesced event.
const CHUNK: usize = 64 * 1024;
/// Data accepted before a channel request's reply (F13).
const MAX_PENDING_BYTES: usize = 256 * 1024;
/// A close sent from `Drop` gives up after this long.
const DROP_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Something that arrived on a channel. `recv` returning `None` means the channel is closed; see
/// [`ChannelReader::close_reason`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelEvent {
    /// Stdout (for a PTY shell: everything the terminal shows).
    Data(Bytes),
    /// Stderr (extended data type 1).
    Stderr(Bytes),
    ExitStatus(u32),
    ExitSignal {
        signal: String,
        core_dumped: bool,
    },
    /// The remote will send no more data.
    Eof,
}

impl ChannelEvent {
    fn payload(&self) -> usize {
        match self {
            ChannelEvent::Data(d) | ChannelEvent::Stderr(d) => d.len(),
            _ => 0,
        }
    }
    fn cost(&self) -> usize {
        let extra = match self {
            // A hostile server picks the signal name's length (R3 S12).
            ChannelEvent::ExitSignal { signal, .. } => signal.len(),
            _ => 0,
        };
        EVENT_OVERHEAD + self.payload() + extra
    }
}

/// Why a channel ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelCloseReason {
    /// The server closed it, or the transport ended.
    Closed,
    /// The peer sent more data than the window we gave it (a protocol violation); we closed the channel (only this
    /// channel) and gave it no more window.
    WindowViolation { window: u32 },
    /// An internal memory limit was reached and we closed the channel. A peer that respects the window cannot cause
    /// this; it is a backstop.
    Overflow { cap: usize },
    /// X11: the X client sent more than `cap` bytes before its cookie was checked; closed before anything reached the
    /// local X server.
    X11PreAuthLimit { cap: usize },
}

impl ChannelCloseReason {
    /// One line for the user (pane notice, error text); `None` for an ordinary close.
    pub fn describe(&self) -> Option<String> {
        match *self {
            ChannelCloseReason::Closed => None,
            ChannelCloseReason::WindowViolation { window } => Some(format!(
                "the server sent more data than it was allowed to (SSH window of {} KiB); the channel was closed",
                window / 1024
            )),
            ChannelCloseReason::Overflow { cap } => Some(format!(
                "an internal buffer limit ({} MiB) was reached; the channel was closed",
                cap / (1024 * 1024)
            )),
            ChannelCloseReason::X11PreAuthLimit { cap } => Some(format!(
                "an X11 client sent more than {} KiB before authenticating; its connection was closed",
                cap / 1024
            )),
        }
    }
}

/// PTY parameters for [`crate::Connection::open_shell`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pty {
    pub term: String,
    pub cols: u32,
    pub rows: u32,
    /// Sent after the terminal and before the shell (SSH-103), without asking for an answer: a server drops the names it
    /// doesn't accept, and old equipment that knows no such request isn't waited for.
    pub env: Vec<(String, String)>,
    pub(crate) timeline: Recorder,
}

impl Pty {
    pub fn new(term: impl Into<String>, cols: u32, rows: u32) -> Pty {
        Pty {
            term: term.into(),
            cols,
            rows,
            env: Vec::new(),
            timeline: Recorder::off(),
        }
    }

    pub fn with_env(mut self, env: Vec<(String, String)>) -> Pty {
        self.env = env;
        self
    }

    /// Opening the channel, the terminal and the shell are written down in `timeline` (SSH-002).
    pub fn recorded(mut self, timeline: &Recorder) -> Pty {
        self.timeline = timeline.clone();
        self
    }
}

fn to_event(msg: ChannelMsg) -> Option<ChannelEvent> {
    match msg {
        ChannelMsg::Data { data } => Some(ChannelEvent::Data(data)),
        ChannelMsg::ExtendedData { data, ext: 1 } => Some(ChannelEvent::Stderr(data)),
        ChannelMsg::Eof => Some(ChannelEvent::Eof),
        ChannelMsg::ExitStatus { exit_status } => Some(ChannelEvent::ExitStatus(exit_status)),
        ChannelMsg::ExitSignal {
            signal_name,
            core_dumped,
            ..
        } => Some(ChannelEvent::ExitSignal {
            signal: format!("{signal_name:?}"),
            core_dumped,
        }),
        _ => None,
    }
}

/// Payload bytes of a message that used up receive window (`Data` and `ExtendedData` of any type).
fn window_bytes(msg: &ChannelMsg) -> usize {
    match msg {
        ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => data.len(),
        _ => 0,
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Limits and window credit.

/// Per-connection channel limits, from [`crate::ConnectConfig`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Memory backstop per channel ([`crate::ConnectConfig::channel_byte_cap`]).
    pub cap: usize,
    /// The window the violation check assumes the peer was given: [`WINDOW`], or less in a test fixture.
    pub window: u32,
}

impl Limits {
    pub(crate) fn of(cfg: &crate::ConnectConfig) -> Limits {
        #[cfg(feature = "test-fixture")]
        let window = if cfg.test_receipt_window {
            u32::MAX
        } else {
            cfg.test_assumed_window.unwrap_or(WINDOW)
        };
        #[cfg(not(feature = "test-fixture"))]
        let window = WINDOW;
        Limits {
            cap: cfg.channel_byte_cap,
            window,
        }
    }
}

/// Data received on a channel before its pump starts (while a request reply was awaited), with the window accounting.
#[derive(Default)]
pub(crate) struct Pending {
    pub events: VecDeque<ChannelEvent>,
    /// Window bytes received (kept and dropped).
    received: u64,
    /// Window bytes already credited (the dropped ones).
    credited: u64,
}

impl Pending {
    pub(crate) fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}

/// Returns window to the peer for bytes the consumer is finished with, batched at a quarter window. Synchronous, never
/// blocks: russh puts it on its session's queue, in blocks of 32 entries that tokio reuses.
struct Flow {
    credit: Sink,
    threshold: u64,
    /// Taken or dropped, not credited yet.
    unsent: AtomicU64,
    /// Credited in total (including before the pump started).
    credited: AtomicU64,
    /// After a violation or a memory-cap cut: no more window for this channel.
    stopped: AtomicBool,
}

/// Where credit goes: russh, or a counter in unit tests.
enum Sink {
    Russh(WindowCredit),
    #[cfg(test)]
    Count(Arc<AtomicU64>),
}

impl Sink {
    fn consumed(&self, n: u64) {
        match self {
            Sink::Russh(c) => c.consumed(usize::try_from(n).unwrap_or(usize::MAX)),
            #[cfg(test)]
            Sink::Count(c) => {
                c.fetch_add(n, Ordering::AcqRel);
            }
        }
    }
}

impl Flow {
    fn new(credit: Sink, credited: u64) -> Flow {
        Flow {
            credit,
            threshold: u64::from((WINDOW / 4).max(1)),
            unsent: AtomicU64::new(0),
            credited: AtomicU64::new(credited),
            stopped: AtomicBool::new(false),
        }
    }

    fn give(&self, n: usize) {
        if n == 0 || self.stopped.load(Ordering::Acquire) {
            return;
        }
        let n = n as u64;
        if self.unsent.fetch_add(n, Ordering::AcqRel) + n >= self.threshold {
            self.flush();
        }
    }

    /// Sends whatever is collected, below the threshold too (a reader that went away).
    fn flush(&self) {
        let n = self.unsent.swap(0, Ordering::AcqRel);
        if n == 0 || self.stopped.load(Ordering::Acquire) {
            return;
        }
        // Counted before russh can send it, so the pump's violation check never sees a credit the peer has and we don't.
        self.credited.fetch_add(n, Ordering::AcqRel);
        self.credit.consumed(n);
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The engine queue between the pump and the consumer.

enum Queued {
    Event(ChannelEvent),
    /// Coalesced small data (stderr when `stderr`).
    Small {
        stderr: bool,
        buf: BytesMut,
    },
}

impl Queued {
    fn cost(&self) -> usize {
        match self {
            Queued::Event(ev) => ev.cost(),
            // Payload, not capacity: buffer growth can at most double the real memory of coalesced data.
            Queued::Small { buf, .. } => EVENT_OVERHEAD + buf.len(),
        }
    }
    fn into_event(self) -> ChannelEvent {
        match self {
            Queued::Event(ev) => ev,
            Queued::Small { stderr: false, buf } => ChannelEvent::Data(buf.freeze()),
            Queued::Small { stderr: true, buf } => ChannelEvent::Stderr(buf.freeze()),
        }
    }
}

#[derive(Default)]
struct State {
    q: VecDeque<Queued>,
    /// Accounted bytes in `q` (payload plus overhead per event).
    bytes: usize,
    /// No more events will be queued (the channel closed or was cut); the reader drains `q`, then sees the end.
    ended: bool,
    reader_gone: bool,
    reason: Option<ChannelCloseReason>,
    /// The server sent EOF or CLOSE on this channel: it ended the channel itself, whatever the transport did after
    /// (issue #327, Fable code review 2).
    peer_ended: bool,
    waker: Option<Waker>,
}

struct Shared {
    st: Mutex<State>,
    flow: Flow,
}

enum Pushed {
    Queued,
    ReaderGone,
    OverCap,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic while holding this lock leaves only counters behind; keep going.
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Queues `ev` unless that would pass `cap`. Small data is appended to the last queued small chunk of the same kind
    /// (also across one small chunk of the other kind: stdout and stderr are separate pipes on the server, so only the
    /// order within each is meaningful). Bounds the event count by about `2 x window / SMALL` for any honest peer.
    fn push(&self, ev: ChannelEvent, cap: usize) -> Pushed {
        let mut st = self.lock();
        if st.reader_gone {
            return Pushed::ReaderGone;
        }
        let small = match &ev {
            ChannelEvent::Data(d) if d.len() < SMALL => Some((false, d)),
            ChannelEvent::Stderr(d) if d.len() < SMALL => Some((true, d)),
            _ => None,
        };
        // An empty queue (a reader that keeps up) takes small data as is: no copy (R3 S11).
        let Some((stderr, d)) = small.filter(|_| !st.q.is_empty()) else {
            return self.enqueue(st, Queued::Event(ev), cap);
        };
        if st.bytes + d.len() > cap {
            return Pushed::OverCap;
        }
        let len = st.q.len();
        // The last chunk of this kind, if nothing but a small chunk of the other kind came after it. Only that one: with
        // no room there, a new chunk follows. An older one that still has room would put this data before newer data.
        let kind = |back: usize| match len.checked_sub(back).map(|i| &st.q[i]) {
            Some(Queued::Small { stderr, buf }) => Some((*stderr, buf.len())),
            _ => None,
        };
        let last_of_kind = match kind(1) {
            Some((s, held)) if s == stderr => Some((1, held)),
            Some(_) => kind(2)
                .filter(|(s, _)| *s == stderr)
                .map(|(_, held)| (2, held)),
            None => None,
        };
        let target = last_of_kind
            .filter(|(_, held)| held + d.len() <= CHUNK)
            .map(|(back, _)| back);
        if let Some(back) = target {
            if let Queued::Small { buf, .. } = &mut st.q[len - back] {
                buf.extend_from_slice(d);
            }
            st.bytes += d.len();
            // A reader waits only on an empty queue, so normally nobody is registered here; wake anyway.
            if let Some(w) = st.waker.take() {
                drop(st);
                w.wake();
            }
            return Pushed::Queued;
        }
        let mut buf = BytesMut::with_capacity(d.len().max(256));
        buf.extend_from_slice(d);
        self.enqueue(st, Queued::Small { stderr, buf }, cap)
    }

    fn enqueue(&self, mut st: MutexGuard<'_, State>, q: Queued, cap: usize) -> Pushed {
        let cost = q.cost();
        if st.bytes + cost > cap {
            return Pushed::OverCap;
        }
        st.bytes += cost;
        st.q.push_back(q);
        if let Some(w) = st.waker.take() {
            drop(st);
            w.wake();
        }
        Pushed::Queued
    }

    /// No more events; `reason` unless one is set already.
    fn end(&self, reason: ChannelCloseReason) {
        let mut st = self.lock();
        st.ended = true;
        if st.reason.is_none() {
            st.reason = Some(reason);
        }
        if let Some(w) = st.waker.take() {
            drop(st);
            w.wake();
        }
    }
}

/// The consumer's end of the engine queue.
struct Inbox {
    sh: Arc<Shared>,
}

impl Inbox {
    fn poll_next(&self, cx: &mut Context<'_>) -> Poll<Option<ChannelEvent>> {
        let mut st = self.sh.lock();
        if let Some(q) = st.q.pop_front() {
            st.bytes -= q.cost();
            drop(st);
            let ev = q.into_event();
            self.sh.flow.give(ev.payload());
            return Poll::Ready(Some(ev));
        }
        if st.ended {
            return Poll::Ready(None);
        }
        if !st.waker.as_ref().is_some_and(|w| w.will_wake(cx.waker())) {
            st.waker = Some(cx.waker().clone());
        }
        Poll::Pending
    }

    fn reason(&self) -> Option<ChannelCloseReason> {
        self.sh.lock().reason
    }

    fn peer_ended(&self) -> bool {
        self.sh.lock().peer_ended
    }

    fn buffered(&self) -> usize {
        self.sh.lock().bytes
    }
}

impl Drop for Inbox {
    /// Credits what is still queued, so a dropped reader with a live writer never leaves the peer's window shut
    /// (FLOW_CONTROL_R1 M1). From now on the pump discards and credits whatever arrives.
    fn drop(&mut self) {
        let mut st = self.sh.lock();
        st.reader_gone = true;
        let q = std::mem::take(&mut st.q);
        st.bytes = 0;
        drop(st);
        let mut n = 0;
        for item in q {
            n += match item {
                Queued::Event(ev) => ev.payload(),
                Queued::Small { buf, .. } => buf.len(),
            };
        }
        self.sh.flow.give(n);
        self.sh.flow.flush();
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// The pump.

/// How a channel's memory cap is chosen.
pub(crate) enum Cap {
    Fixed(usize),
    /// X11: `pre` bytes until `authed` is set, then `post` (X11_R1 M4).
    X11 {
        authed: Arc<AtomicBool>,
        pre: usize,
        post: usize,
    },
}

impl Cap {
    fn now(&self) -> (usize, bool) {
        match self {
            Cap::Fixed(c) => (*c, false),
            Cap::X11 { authed, pre, post } => {
                if authed.load(Ordering::Acquire) {
                    (*post, false)
                } else {
                    (*pre, true)
                }
            }
        }
    }
}

/// Runs when a pump ends (the channel or the transport closed, or we cut it).
pub(crate) type OnEnd = Box<dyn FnOnce() + Send>;

/// Splits a channel into a pumped inbox and a shared write half. The pump task runs on `rt` and ends when the channel
/// (or the transport) closes.
fn pump_with(
    ch: Channel<Msg>,
    pending: Pending,
    cap: Cap,
    window: u32,
    on_end: Option<OnEnd>,
    rt: &Runtime,
) -> (Inbox, Arc<ChannelWriteHalf<Msg>>) {
    let credit = ch.window_credit();
    let (mut read, write) = ch.split();
    let write = Arc::new(write);
    let sh = Arc::new(Shared {
        st: Mutex::new(State::default()),
        flow: Flow::new(Sink::Russh(credit), pending.credited),
    });
    {
        let mut st = sh.lock();
        for ev in pending.events {
            st.bytes += ev.cost();
            st.q.push_back(Queued::Event(ev));
        }
    }
    let (sh2, w2, rt2) = (sh.clone(), write.clone(), rt.clone());
    let mut received = pending.received;
    let window = u64::from(window);
    rt.spawn(async move {
        let mut on_end = on_end;
        // Set once we cut the channel: keep draining russh's queue (the transport must never wait on us), credit nothing.
        let mut cut = false;
        while let Some(msg) = read.wait().await {
            if matches!(msg, ChannelMsg::Close | ChannelMsg::Eof) {
                sh2.lock().peer_ended = true;
            }
            if matches!(msg, ChannelMsg::Close) {
                break;
            }
            let n = window_bytes(&msg);
            if cut {
                continue;
            }
            let mut reason = None;
            if n > 0 {
                received += n as u64;
                let credited = sh2.flow.credited.load(Ordering::Acquire);
                // russh knows best: it compares with the window the server really had. The count here can miss an overrun
                // when a credit is counted before this packet is looked at. After it russh drops all data (RUSSH_0_67_R1 S1).
                if read.window_overrun() || received.saturating_sub(credited) > window {
                    reason = Some(ChannelCloseReason::WindowViolation {
                        window: u32::try_from(window).unwrap_or(u32::MAX),
                    });
                }
            }
            if reason.is_none() {
                match to_event(msg) {
                    // Data we don't deliver (extended data other than stderr) still frees its window.
                    None => sh2.flow.give(n),
                    Some(ev) => {
                        let (c, pre_auth) = cap.now();
                        match sh2.push(ev, c) {
                            Pushed::Queued => {}
                            Pushed::ReaderGone => sh2.flow.give(n),
                            Pushed::OverCap if pre_auth => {
                                reason = Some(ChannelCloseReason::X11PreAuthLimit { cap: c });
                            }
                            Pushed::OverCap => {
                                reason = Some(ChannelCloseReason::Overflow { cap: c })
                            }
                        }
                    }
                }
            }
            if let Some(r) = reason {
                cut = true;
                sh2.flow.stop();
                sh2.end(r);
                // The channel is finished for its owner now, even if the server never answers our CLOSE (X11_R2 F3).
                if let Some(f) = on_end.take() {
                    f();
                }
                // Close from a separate task: this one must keep draining while the close message is queued.
                let w = w2.clone();
                rt2.spawn(async move {
                    let _ = tokio::time::timeout(DROP_CLOSE_TIMEOUT, w.close()).await;
                });
            }
        }
        sh2.end(ChannelCloseReason::Closed);
        if let Some(f) = on_end.take() {
            f();
        }
    });
    (Inbox { sh }, write)
}

/// A session channel between open and its pump (requests and their replies). Dropped on any error, or with a cancelled
/// future, it closes the channel: with consumer-driven windows an orphan would otherwise stay open on the server, its
/// command blocked after one window, until the connection ends (FLOW_CONTROL_R1 S7, R3 S1).
pub(crate) struct Opening {
    ch: Option<Channel<Msg>>,
    rt: Runtime,
}

impl Opening {
    pub(crate) fn new(ch: Channel<Msg>, rt: &Runtime) -> Opening {
        Opening {
            ch: Some(ch),
            rt: rt.clone(),
        }
    }

    /// The channel, for its pump; the guard no longer closes it.
    pub(crate) fn into_inner(mut self) -> Channel<Msg> {
        match self.ch.take() {
            Some(ch) => ch,
            None => unreachable!("Opening always holds its channel until into_inner or drop"),
        }
    }
}

impl std::ops::Deref for Opening {
    type Target = Channel<Msg>;
    fn deref(&self) -> &Channel<Msg> {
        match &self.ch {
            Some(ch) => ch,
            None => unreachable!("Opening always holds its channel until into_inner or drop"),
        }
    }
}

impl std::ops::DerefMut for Opening {
    fn deref_mut(&mut self) -> &mut Channel<Msg> {
        match &mut self.ch {
            Some(ch) => ch,
            None => unreachable!("Opening always holds its channel until into_inner or drop"),
        }
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        if let Some(ch) = self.ch.take() {
            self.rt.spawn(async move {
                let _ = tokio::time::timeout(DROP_CLOSE_TIMEOUT, ch.close()).await;
            });
        }
    }
}

fn spawn_close(rt: &Runtime, tx: Arc<ChannelWriteHalf<Msg>>) {
    rt.spawn(async move {
        let _ = tokio::time::timeout(DROP_CLOSE_TIMEOUT, tx.close()).await;
    });
}

// ---------------------------------------------------------------------------------------------------------------------
// Reader / writer.

/// The receiving side of a channel.
pub struct ChannelReader {
    inbox: Inbox,
    /// Something whose life ends with this reader (the shell's X11 grant, X11_R1 M6).
    _keep: Option<Box<dyn Send + Sync>>,
}

impl ChannelReader {
    /// Next event, or `None` once the channel is closed. Taking data re-opens the peer's window for it.
    ///
    /// While the reader is behind, small `Data`/`Stderr` events are merged into larger ones, and stdout and stderr
    /// data that arrived interleaved may come back regrouped (the order within each stream is kept; the two are
    /// separate pipes on the server anyway). Other events keep their place relative to the data.
    pub async fn recv(&mut self) -> Option<ChannelEvent> {
        poll_fn(|cx| self.inbox.poll_next(cx)).await
    }

    /// Why the channel ended (set once `recv` has returned `None`).
    pub fn close_reason(&self) -> Option<ChannelCloseReason> {
        self.inbox.reason()
    }

    /// The server sent EOF or CLOSE on this channel (so it ended the channel; the network did not). Issue #327.
    pub fn peer_ended(&self) -> bool {
        self.inbox.peer_ended()
    }

    /// Bytes queued for this reader (payload plus bookkeeping). For a peer that respects the window: at most about one
    /// window ([`WINDOW`]).
    pub fn buffered(&self) -> usize {
        self.inbox.buffered()
    }
}

/// The sending side of a channel. Dropping it closes the channel (also from a thread without a tokio runtime).
pub struct ChannelWriter {
    tx: Option<Arc<ChannelWriteHalf<Msg>>>,
    rt: Runtime,
    /// [`ChannelWriter::close_now`] already sent the close: nothing more is sent, and `Drop` sends nothing.
    closed: std::sync::atomic::AtomicBool,
}

impl ChannelWriter {
    fn tx(&self) -> Result<&ChannelWriteHalf<Msg>> {
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err(Error::Closed);
        }
        self.tx.as_deref().ok_or(Error::Closed)
    }

    /// Closes the channel now, from any thread and without waiting, while other holders of this writer may still
    /// exist (a tab's stream control and its writer thread share it). Once only; later writes fail with
    /// [`Error::Closed`]. Unlike dropping the connection, this closes only this channel: a connection shared by
    /// other tabs (SESS-106) keeps running.
    pub fn close_now(&self) {
        if self.closed.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        if let Some(tx) = &self.tx {
            spawn_close(&self.rt, tx.clone());
        }
    }

    /// Sends bytes, waiting for the peer's window (backpressure).
    pub async fn write(&self, data: &[u8]) -> Result<()> {
        self.tx()?
            .data(data)
            .await
            .map_err(|e| Error::Channel(e.to_string()))
    }

    /// Tells the server the terminal size changed (meaningful only with a PTY).
    pub async fn resize(&self, cols: u32, rows: u32) -> Result<()> {
        self.tx()?
            .window_change(cols, rows, 0, 0)
            .await
            .map_err(|e| Error::Channel(e.to_string()))
    }

    /// Half-closes: no more input from us.
    pub async fn eof(&self) -> Result<()> {
        self.tx()?
            .eof()
            .await
            .map_err(|e| Error::Channel(e.to_string()))
    }

    pub async fn close(mut self) -> Result<()> {
        if let Some(tx) = self.tx.take()
            && !*self.closed.get_mut()
        {
            tx.close()
                .await
                .map_err(|e| Error::Channel(e.to_string()))?;
        }
        Ok(())
    }
}

impl Drop for ChannelWriter {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take()
            && !*self.closed.get_mut()
        {
            spawn_close(&self.rt, tx);
        }
    }
}

pub(crate) fn open_halves(
    ch: Channel<Msg>,
    pending: Pending,
    limits: Limits,
    rt: &Runtime,
) -> (ChannelReader, ChannelWriter) {
    open_halves_with(ch, pending, limits, None, rt)
}

/// [`open_halves`] with a hook run when the channel ends and an object kept alive as long as the reader.
pub(crate) fn open_halves_with(
    ch: Channel<Msg>,
    pending: Pending,
    limits: Limits,
    end: Option<(OnEnd, Box<dyn Send + Sync>)>,
    rt: &Runtime,
) -> (ChannelReader, ChannelWriter) {
    let (on_end, keep) = match end {
        Some((f, k)) => (Some(f), Some(k)),
        None => (None, None),
    };
    let (inbox, tx) = pump_with(
        ch,
        pending,
        Cap::Fixed(limits.cap),
        limits.window,
        on_end,
        rt,
    );
    (
        ChannelReader { inbox, _keep: keep },
        ChannelWriter {
            tx: Some(tx),
            rt: rt.clone(),
            closed: std::sync::atomic::AtomicBool::new(false),
        },
    )
}

/// An interactive shell on a PTY.
pub struct Shell {
    pub reader: ChannelReader,
    pub writer: ChannelWriter,
}

impl Shell {
    pub async fn recv(&mut self) -> Option<ChannelEvent> {
        self.reader.recv().await
    }
    pub async fn write(&self, data: &[u8]) -> Result<()> {
        self.writer.write(data).await
    }
    pub async fn resize(&self, cols: u32, rows: u32) -> Result<()> {
        self.writer.resize(cols, rows).await
    }
    /// Separate halves so reading and writing can live in different tasks.
    pub fn split(self) -> (ChannelReader, ChannelWriter) {
        (self.reader, self.writer)
    }
}

/// A running remote command.
pub struct Exec {
    pub reader: ChannelReader,
    pub writer: ChannelWriter,
}

impl Exec {
    pub async fn recv(&mut self) -> Option<ChannelEvent> {
        self.reader.recv().await
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Byte stream (SFTP, forwards, jump hops).

/// A channel as `AsyncRead + AsyncWrite` over the same pump: a reader that stops reading pauses only this channel's
/// sender. Stderr is ignored (and credited) unless asked for; EOF and close read as end of stream. Dropping it closes the channel.
pub struct ChannelStream {
    inbox: Inbox,
    current: Option<Bytes>,
    eof: bool,
    writer: Pin<Box<dyn AsyncWrite + Send + Sync>>,
    tx: Option<Arc<ChannelWriteHalf<Msg>>>,
    rt: Runtime,
    /// Where stderr goes ([`ChannelStream::with_errors`]).
    errors: Option<tokio::sync::mpsc::Sender<Vec<u8>>>,
}

/// Pieces of stderr kept for a reader that is behind; more are dropped.
const ERRORS_KEPT: usize = 64;

impl ChannelStream {
    pub(crate) fn new(ch: Channel<Msg>, limits: Limits, rt: &Runtime) -> ChannelStream {
        ChannelStream::with_pending(ch, Pending::default(), limits, rt)
    }

    /// A stream whose first events arrived while a request reply was awaited (exec output that came early).
    pub(crate) fn with_pending(
        ch: Channel<Msg>,
        pending: Pending,
        limits: Limits,
        rt: &Runtime,
    ) -> ChannelStream {
        let (inbox, tx) = pump_with(ch, pending, Cap::Fixed(limits.cap), limits.window, None, rt);
        ChannelStream::from_parts(inbox, tx, rt)
    }

    /// An X11 stream: memory cap `pre` until `authed` is set (the cookie was checked), then `post`.
    pub(crate) fn x11(
        ch: Channel<Msg>,
        authed: Arc<AtomicBool>,
        pre: usize,
        post: usize,
        window: u32,
        rt: &Runtime,
    ) -> ChannelStream {
        let cap = Cap::X11 { authed, pre, post };
        let (inbox, tx) = pump_with(ch, Pending::default(), cap, window, None, rt);
        ChannelStream::from_parts(inbox, tx, rt)
    }

    fn from_parts(inbox: Inbox, tx: Arc<ChannelWriteHalf<Msg>>, rt: &Runtime) -> ChannelStream {
        let writer = Box::pin(tx.make_writer());
        ChannelStream {
            inbox,
            current: None,
            eof: false,
            writer,
            tx: Some(tx),
            rt: rt.clone(),
            errors: None,
        }
    }

    /// Hands stderr over instead of ignoring it, as the stream is read: what came before a byte (or the end) of the
    /// stream is in the queue when that byte is.
    pub(crate) fn with_errors(mut self) -> (ChannelStream, tokio::sync::mpsc::Receiver<Vec<u8>>) {
        let (tx, rx) = tokio::sync::mpsc::channel(ERRORS_KEPT);
        self.errors = Some(tx);
        (self, rx)
    }

    /// Why the channel ended, once reads return end of stream.
    pub fn close_reason(&self) -> Option<ChannelCloseReason> {
        self.inbox.reason()
    }
}

impl AsyncRead for ChannelStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        loop {
            if let Some(cur) = this.current.as_mut() {
                let n = cur.len().min(buf.remaining());
                buf.put_slice(&cur.split_to(n));
                if cur.is_empty() {
                    this.current = None;
                }
                return Poll::Ready(Ok(()));
            }
            if this.eof {
                return Poll::Ready(Ok(()));
            }
            match this.inbox.poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => {
                    this.eof = true;
                    if let Some(why) = this.inbox.reason().and_then(|r| r.describe()) {
                        return Poll::Ready(Err(io::Error::other(why)));
                    }
                }
                Poll::Ready(Some(ev)) => match ev {
                    ChannelEvent::Data(d) if !d.is_empty() => this.current = Some(d),
                    ChannelEvent::Eof => this.eof = true,
                    ChannelEvent::Stderr(d) => {
                        if let Some(tx) = &this.errors {
                            let _ = tx.try_send(d.to_vec());
                        }
                    }
                    _ => {}
                },
            }
        }
    }
}

impl AsyncWrite for ChannelStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.writer.as_mut().poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.writer.as_mut().poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.writer.as_mut().poll_shutdown(cx)
    }
}

impl Drop for ChannelStream {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            spawn_close(&self.rt, tx);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------

/// Collected output of [`crate::Connection::exec_output`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_status: Option<u32>,
    /// Output exceeded the limit; the channel was closed early.
    pub truncated: bool,
}

/// Quotes argv for the remote POSIX shell. SSH `exec` carries one command string that the server hands to the user's
/// shell, so structured arguments are turned into a string where every argument is literal: words made only of
/// `[A-Za-z0-9_@%+:,./-]` pass as-is, everything else is single-quoted (`'` becomes `'\''`). `=` is quoted too, so a
/// first word like `A=1` can't become an assignment (F14). NUL is rejected.
/// Non-POSIX remote shells (Windows `cmd.exe`, network-device CLIs) do not follow these rules.
pub fn shell_quote<S: AsRef<str>>(argv: &[S]) -> Result<String> {
    if argv.is_empty() {
        return Err(Error::Config("empty argv".into()));
    }
    let mut out = String::new();
    for (i, arg) in argv.iter().enumerate() {
        let arg = arg.as_ref();
        if arg.contains('\0') {
            return Err(Error::Config("argument contains NUL".into()));
        }
        if i > 0 {
            out.push(' ');
        }
        let safe = !arg.is_empty()
            && arg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_@%+:,./-".contains(&b));
        if safe {
            out.push_str(arg);
        } else {
            out.push('\'');
            out.push_str(&arg.replace('\'', r"'\''"));
            out.push('\'');
        }
    }
    Ok(out)
}

/// Waits for the reply to a `want_reply` channel request. Events that arrive first are kept for the reader (bounded);
/// data that is not kept is credited at once (FLOW_CONTROL_R1 S3), and both are counted for the window check.
pub(crate) async fn wait_reply(
    ch: &mut Channel<Msg>,
    pending: &mut Pending,
    what: &'static str,
    timeout: Duration,
) -> Result<()> {
    let credit = ch.window_credit();
    let mut dropped = 0usize;
    let fut = async {
        let mut bytes = pending.events.iter().map(ChannelEvent::cost).sum::<usize>();
        loop {
            match ch.wait().await {
                Some(ChannelMsg::Success) => return Ok(()),
                Some(ChannelMsg::Failure) => return Err(Error::RequestRefused(what)),
                None | Some(ChannelMsg::Close) => {
                    return Err(Error::ClosedBeforeReply(what));
                }
                Some(other) => {
                    let n = window_bytes(&other);
                    pending.received += n as u64;
                    if let Some(ev) = to_event(other) {
                        bytes += ev.cost();
                        if bytes > MAX_PENDING_BYTES {
                            return Err(Error::Channel("too much data before the reply".into()));
                        }
                        pending.events.push_back(ev);
                    } else if n > 0 {
                        dropped += n;
                    }
                }
            }
        }
    };
    let r = tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| Error::NoReply { what, timeout });
    // Data we did not keep (other extended-data types) frees its window, once per request (R3 S6).
    if dropped > 0 {
        pending.credited += dropped as u64;
        credit.consumed(dropped);
    }
    r?
}

pub(crate) async fn collect(mut exec: Exec, max_bytes: usize) -> ExecOutput {
    let mut out = ExecOutput {
        stdout: Vec::new(),
        stderr: Vec::new(),
        exit_status: None,
        truncated: false,
    };
    while let Some(ev) = exec.recv().await {
        match ev {
            ChannelEvent::Data(d) | ChannelEvent::Stderr(d)
                if out.stdout.len() + out.stderr.len() + d.len() > max_bytes =>
            {
                out.truncated = true;
                let _ = exec.writer.close().await;
                return out;
            }
            ChannelEvent::Data(d) => out.stdout.extend_from_slice(&d),
            ChannelEvent::Stderr(d) => out.stderr.extend_from_slice(&d),
            ChannelEvent::ExitStatus(s) => out.exit_status = Some(s),
            ChannelEvent::ExitSignal { .. } | ChannelEvent::Eof => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared() -> (Arc<Shared>, Arc<AtomicU64>) {
        let sent = Arc::new(AtomicU64::new(0));
        let sh = Arc::new(Shared {
            st: Mutex::new(State::default()),
            flow: Flow::new(Sink::Count(sent.clone()), 0),
        });
        (sh, sent)
    }

    fn take(sh: &Arc<Shared>) -> Option<ChannelEvent> {
        let inbox = Inbox { sh: sh.clone() };
        let mut cx = Context::from_waker(Waker::noop());
        let r = match inbox.poll_next(&mut cx) {
            Poll::Ready(ev) => ev,
            Poll::Pending => None,
        };
        // Not a real reader going away: keep `reader_gone` clear.
        std::mem::forget(inbox);
        r
    }

    #[test]
    fn credit_goes_out_in_quarter_window_batches_and_flush_sends_the_rest() {
        let (sh, sent) = shared();
        let q = (WINDOW / 4) as usize;
        sh.flow.give(q - 1);
        assert_eq!(sent.load(Ordering::Acquire), 0);
        sh.flow.give(1);
        assert_eq!(sent.load(Ordering::Acquire), q as u64);
        sh.flow.give(10);
        sh.flow.flush();
        assert_eq!(sent.load(Ordering::Acquire), q as u64 + 10);
        assert_eq!(sh.flow.credited.load(Ordering::Acquire), q as u64 + 10);
    }

    /// R3 S2: after a violation or a cut, nothing is credited: neither batches nor a reader's drop flush.
    #[test]
    fn a_stopped_flow_credits_nothing() {
        let (sh, sent) = shared();
        sh.flow.give(100);
        sh.flow.stop();
        sh.flow.give(WINDOW as usize);
        sh.flow.flush();
        drop(Inbox { sh: sh.clone() });
        assert_eq!(sent.load(Ordering::Acquire), 0);
    }

    /// M1: a reader dropped with data queued credits all of it at once, and the pump then credits what arrives.
    #[test]
    fn dropping_the_reader_credits_what_was_queued() {
        let (sh, sent) = shared();
        for _ in 0..3 {
            assert!(matches!(
                sh.push(
                    ChannelEvent::Data(Bytes::from(vec![1u8; 10_000])),
                    usize::MAX
                ),
                Pushed::Queued
            ));
        }
        drop(Inbox { sh: sh.clone() });
        assert_eq!(sent.load(Ordering::Acquire), 30_000);
        assert!(matches!(
            sh.push(ChannelEvent::Data(Bytes::from_static(b"x")), usize::MAX),
            Pushed::ReaderGone
        ));
    }

    /// M3.1 / R3 S11: small data into an empty queue is kept as is (no copy); behind a backlog it is coalesced, so a
    /// whole window of 1-byte stdout/stderr events, interleaved, stays within one window plus little bookkeeping, and
    /// each stream keeps its order.
    #[test]
    fn small_events_are_coalesced_behind_a_backlog_and_each_stream_keeps_its_order() {
        let (sh, _) = shared();
        let first = Bytes::from_static(b"a");
        sh.push(ChannelEvent::Data(first.clone()), usize::MAX);
        match take(&sh) {
            Some(ChannelEvent::Data(d)) => assert_eq!(d.as_ptr(), first.as_ptr(), "copied"),
            other => panic!("{other:?}"),
        }
        let n = WINDOW as usize;
        for i in 0..n {
            let b = Bytes::copy_from_slice(&[(i / 2) as u8]);
            let ev = if i % 2 == 0 {
                ChannelEvent::Data(b)
            } else {
                ChannelEvent::Stderr(b)
            };
            assert!(matches!(sh.push(ev, 2 * n), Pushed::Queued), "event {i}");
        }
        let (bytes, events) = {
            let st = sh.lock();
            (st.bytes, st.q.len())
        };
        assert!(
            bytes <= n + 64 * 1024,
            "{bytes} accounted for {n} payload bytes"
        );
        assert!(events <= 2 * n / CHUNK + 2, "{events} events");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        while let Some(ev) = take(&sh) {
            match ev {
                ChannelEvent::Data(d) => out.extend_from_slice(&d),
                ChannelEvent::Stderr(d) => err.extend_from_slice(&d),
                other => panic!("{other:?}"),
            }
        }
        let want: Vec<u8> = (0..n / 2).map(|i| i as u8).collect();
        assert_eq!(out, want);
        assert_eq!(err, want);
        assert_eq!(sh.lock().bytes, 0);
    }

    /// Pieces of every size behind a reader that is behind: a piece that doesn't fit the last chunk must not go into an
    /// older one that still has room (BUG-320). Both streams at once, each byte in its place.
    #[test]
    fn small_events_of_changing_sizes_keep_their_order() {
        let (sh, _) = shared();
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let (mut sent, mut got) = ([0u64; 2], [0u64; 2]);
        let byte = |i: u64| (i % 251) as u8 ^ (i / 251) as u8;
        for _ in 0..4000 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            // Long stretches of stdout, now and then a piece of stderr between.
            let k = usize::from(seed.is_multiple_of(97));
            let n = 1 + (seed >> 8) % (SMALL as u64 - 1);
            let d: Bytes = (sent[k]..sent[k] + n).map(byte).collect::<Vec<u8>>().into();
            sent[k] += n;
            let ev = [ChannelEvent::Data, ChannelEvent::Stderr][k](d);
            assert!(matches!(sh.push(ev, usize::MAX), Pushed::Queued));
        }
        while let Some(ev) = take(&sh) {
            let (k, d) = match ev {
                ChannelEvent::Data(d) => (0, d),
                ChannelEvent::Stderr(d) => (1, d),
                other => panic!("{other:?}"),
            };
            for b in d.iter() {
                assert_eq!(*b, byte(got[k]), "stream {k} at byte {}", got[k]);
                got[k] += 1;
            }
        }
        assert_eq!(got, sent);
    }

    #[test]
    fn the_memory_cap_refuses_instead_of_growing() {
        let (sh, _) = shared();
        assert!(matches!(
            sh.push(ChannelEvent::Data(Bytes::from(vec![0u8; 8192])), 10_000),
            Pushed::Queued
        ));
        assert!(matches!(
            sh.push(ChannelEvent::Data(Bytes::from(vec![0u8; 8192])), 10_000),
            Pushed::OverCap
        ));
        assert!(matches!(
            sh.push(ChannelEvent::Data(Bytes::from(vec![0u8; 3000])), 10_000),
            Pushed::OverCap
        ));
        let long = ChannelEvent::ExitSignal {
            signal: "x".repeat(20_000),
            core_dumped: false,
        };
        assert!(matches!(sh.push(long, 10_000), Pushed::OverCap));
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote(&["uname", "-a"]).unwrap(), "uname -a");
        assert_eq!(
            shell_quote(&["echo", "a b", "it's", "$(rm -rf /)", "`x`", ""]).unwrap(),
            r"echo 'a b' 'it'\''s' '$(rm -rf /)' '`x`' ''"
        );
        assert_eq!(
            shell_quote(&["ls", "/tmp/x.y,z@h:1"]).unwrap(),
            "ls /tmp/x.y,z@h:1"
        );
        assert_eq!(shell_quote(&["A=1", "env"]).unwrap(), "'A=1' env");
        assert!(shell_quote::<&str>(&[]).is_err());
        assert!(shell_quote(&["a\0b"]).is_err());
        assert_eq!(shell_quote(&["a\nb"]).unwrap(), "'a\nb'");
    }
}
