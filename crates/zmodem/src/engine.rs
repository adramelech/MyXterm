//! The transfer engine: the output filter on the session's I/O thread, one worker thread per transfer, and the
//! UI's handle ([`Pane`]).
//!
//! Threads and locks (design review ZMODEM_R1 M1-M3, M7):
//! - **I/O thread** ([`ZmodemFilter`]): finds offers; during a transfer it owns every received chunk. Downloads are
//!   fed to the receiver right there (so the end of the session is found at its exact byte, and what follows, the
//!   shell prompt, goes back to the parser); uploads only append to a small carry the worker drains.
//! - **worker**: timeouts, the sender's data pumping (file reads happen with the engine lock released), committing
//!   finished downloads (fsync, hard link, quarantine), the drain after an abort, and the final summary.
//! - **UI**: never takes the engine lock. It reads [`Status`] from a short-held link lock and atomics, and acts through
//!   [`Pane`] (start, decline, cancel), which only sets flags, swaps an `Arc` and wakes the worker.
//!
//! Nothing here blocks on the remote end: the [`Wire`] never blocks (a full stream queue is an error, i.e. abort).
//! Memory per transfer is bounded: the upload window (32 subpackets of at most 1 KiB), a 16 KiB input carry, one
//! scratch buffer of the chunk size, one 64 KiB write buffer.

use crate::detect::{Detector, Offer, ZDLE};
use crate::guard::EscapeGuard;
use crate::sink::{Download, Upload};
use myxterm_terminal::OutputFilter;
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use zmodem2::{Action, Event, FileInfo, Position, Receiver, Sender};

/// At most this many files per session; further ones are skipped (ZSKIP).
pub const MAX_FILES: usize = 1000;
/// Received bytes not yet consumed by the protocol (upload: the receiver's headers while a file read is pending).
const CARRY_MAX: usize = 16 * 1024;
/// Subpackets sent before waiting for an acknowledgement (bounds the upload's queued bytes to ~32 KiB).
const WINDOW: usize = 32;
/// The other end must answer the first frame within this time after the user accepted.
const FIRST_FRAME: Duration = Duration::from_secs(10);
/// Our start frame (ZRINIT / ZRQINIT) is sent again this often until the other end answers.
const RETRY: Duration = Duration::from_secs(3);
/// A transfer with nothing received for this long is abandoned (long enough for a 32 KiB window at 9600 baud).
const IDLE: Duration = Duration::from_secs(60);
/// After an abort, output is discarded until the line has been quiet this long…
const DRAIN_QUIET: Duration = Duration::from_millis(300);
/// …or for at most this long / this many bytes.
const DRAIN_MAX: Duration = Duration::from_secs(5);
const DRAIN_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Protocol replies without the file moving forward before we give up (a sender stuck resending).
const MAX_SILENT_REPLIES: u32 = 64;
/// After a clean end, the sender's `OO` is dropped if it arrives within this time.
const SWALLOW: Duration = Duration::from_secs(1);
/// The cancel sequence lrzsz sends: ten CAN, then ten backspaces to erase them from a terminal that shows them.
pub const ABORT: [u8; 20] = [
    ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, 8, 8, 8, 8, 8, 8, 8, 8, 8, 8,
];

/// Where protocol bytes go: the session's raw writer. Must never block.
pub trait Wire: Send + Sync + 'static {
    fn send(&self, bytes: Vec<u8>) -> io::Result<()>;
    /// While owned, ordinary input to the session is dropped.
    fn own(&self, owned: bool);
}

impl Wire for myxterm_terminal::RawWriter {
    fn send(&self, bytes: Vec<u8>) -> io::Result<()> {
        myxterm_terminal::RawWriter::send(self, bytes)
    }
    fn own(&self, owned: bool) {
        self.own_wire(owned);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Download,
    Upload,
}

/// How one file ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Received and saved here.
    Saved(PathBuf),
    /// Sent completely.
    Sent,
    /// The remote `rz` declined it (usually: a file with that name exists there).
    SkippedByRemote,
    /// We declined it (the reason).
    Skipped(String),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileResult {
    /// Download: the name the remote end sent (controls removed). Upload: the local file name.
    pub name: String,
    pub size: u64,
    /// SHA-256 of what was received, in hex (downloads that were saved).
    pub sha256: Option<String>,
    pub outcome: Outcome,
    /// More bytes arrived than the remote end announced.
    pub larger_than_announced: bool,
}

/// What the pane shows.
#[derive(Debug, Clone, Default)]
pub enum Status {
    #[default]
    Idle,
    /// A ZMODEM program announced itself and waits for an answer.
    Offered {
        offer: Offer,
        since: Instant,
    },
    Running(Progress),
    /// Cancelled or failed: discarding what the remote end still sends, then the terminal continues.
    Stopping(Progress),
    Done(Summary),
}

#[derive(Debug, Clone)]
pub struct Progress {
    pub direction: Direction,
    /// The current file (empty before the first one starts).
    pub file: String,
    /// Bytes of the current file so far, and its size (0 = unknown).
    pub done: u64,
    pub size: u64,
    /// Files finished (any outcome), and how many there are when known (uploads).
    pub files_done: usize,
    pub files_total: Option<usize>,
    /// Bytes moved in this session.
    pub bytes: u64,
    pub started: Instant,
}

#[derive(Debug, Clone)]
pub struct Summary {
    pub direction: Direction,
    pub files: Vec<FileResult>,
    /// Why the transfer stopped early.
    pub error: Option<String>,
    /// The user cancelled it.
    pub cancelled: bool,
    pub elapsed: Duration,
}

struct LinkState {
    status: Status,
    offer: Option<Offer>,
    engine: Option<Arc<Engine>>,
    /// The upload failed last time: send the next one with every control byte escaped.
    escape_all: bool,
}

struct Link {
    wake: Box<dyn Fn() + Send + Sync>,
    state: Mutex<LinkState>,
    /// The UI started a transfer: the filter picks up `state.engine` at its next chunk.
    engine_pending: AtomicBool,
    epoch: Instant,
    last_wake_ms: AtomicU64,
}

impl Link {
    fn lock(&self) -> MutexGuard<'_, LinkState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    /// Wakes the UI at most every 100 ms (progress).
    fn wake_throttled(&self) {
        let now = self.now_ms();
        let last = self.last_wake_ms.load(Ordering::Relaxed);
        if now.saturating_sub(last) >= 100
            && self
                .last_wake_ms
                .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            (self.wake)();
        }
    }

    fn wake(&self) {
        self.last_wake_ms.store(self.now_ms(), Ordering::Relaxed);
        (self.wake)();
    }
}

/// Creates the UI handle and the filter for one terminal session. `wake` is called (from any thread, cheap, never
/// blocking) when the [`Status`] changed. Install the filter with `Session::set_output_filter`.
pub fn pane(wake: impl Fn() + Send + Sync + 'static) -> (Pane, ZmodemFilter) {
    let link = Arc::new(Link {
        wake: Box::new(wake),
        state: Mutex::new(LinkState {
            status: Status::Idle,
            offer: None,
            engine: None,
            escape_all: false,
        }),
        engine_pending: AtomicBool::new(false),
        epoch: Instant::now(),
        last_wake_ms: AtomicU64::new(0),
    });
    (
        Pane { link: link.clone() },
        ZmodemFilter {
            link,
            detector: Detector::default(),
            offered: None,
            engine: None,
        },
    )
}

/// The UI's side. Dropping it cancels a running transfer.
pub struct Pane {
    link: Arc<Link>,
}

impl Pane {
    /// The current state, with live progress numbers.
    pub fn status(&self) -> Status {
        let st = self.link.lock();
        let mut s = st.status.clone();
        if let (Status::Running(p) | Status::Stopping(p), Some(e)) = (&mut s, &st.engine) {
            p.done = e.done.load(Ordering::Relaxed);
            p.bytes = e.bytes.load(Ordering::Relaxed);
            p.files_done = e.files_done.load(Ordering::Relaxed);
        }
        s
    }

    /// Whether a transfer is running or stopping (input to the session is dropped meanwhile).
    pub fn busy(&self) -> bool {
        self.link.lock().engine.is_some()
    }

    fn take_offer(&self, want: Offer) -> Result<MutexGuard<'_, LinkState>, String> {
        let mut st = self.link.lock();
        if st.engine.is_some() {
            return Err("a transfer is already running in this pane".into());
        }
        if st.offer != Some(want) {
            return Err("the remote program stopped waiting; run it again".into());
        }
        st.offer = None;
        Ok(st)
    }

    /// Receives the files the remote `sz` sends into `dir`. Only while its offer is live.
    pub fn start_download(&self, wire: Arc<dyn Wire>, dir: PathBuf) -> Result<(), String> {
        if !dir.is_dir() {
            return Err(format!("{} is not a folder", dir.display()));
        }
        let mut st = self.take_offer(Offer::Download)?;
        let rx = Receiver::with_flow_control(0, true).map_err(|e| e.to_string())?;
        let mut rx = Box::new(rx);
        rx.set_manual_file_accept(true);
        let engine = Engine::new(
            self.link.clone(),
            wire,
            Proto::Recv(rx),
            dir,
            VecDeque::new(),
            false,
        );
        st.status = Status::Running(engine.progress(Direction::Download, None));
        self.launch(st, engine)
    }

    /// Sends `files` to the remote `rz`. Only while its offer is live.
    pub fn start_upload(&self, wire: Arc<dyn Wire>, files: Vec<PathBuf>) -> Result<(), String> {
        if files.is_empty() {
            return Err("no files chosen".into());
        }
        let mut st = self.take_offer(Offer::Upload)?;
        let mut tx = Box::new(Sender::new().map_err(|e| e.to_string())?);
        tx.set_streaming_window(WINDOW);
        let total = files.len();
        let escape_all = st.escape_all;
        let engine = Engine::new(
            self.link.clone(),
            wire,
            Proto::Send(tx),
            PathBuf::new(),
            files.into(),
            escape_all,
        );
        st.status = Status::Running(engine.progress(Direction::Upload, Some(total)));
        self.launch(st, engine)
    }

    fn launch(&self, mut st: MutexGuard<'_, LinkState>, engine: Arc<Engine>) -> Result<(), String> {
        engine.wire.own(true);
        st.engine = Some(engine.clone());
        drop(st);
        self.link.engine_pending.store(true, Ordering::Release);
        let spawned = std::thread::Builder::new()
            .name("myxterm-zmodem".into())
            .spawn({
                let engine = engine.clone();
                move || engine.run()
            });
        if let Err(e) = spawned {
            let mut st = self.link.lock();
            st.engine = None;
            st.status = Status::Idle;
            engine.closed.store(true, Ordering::Release);
            engine.wire.own(false);
            return Err(e.to_string());
        }
        self.link.wake();
        Ok(())
    }

    /// Declines a live offer: the remote program is told to stop (the cancel sequence). A stale offer (other output
    /// came since) sends nothing, because the bytes would land in whatever runs there now.
    pub fn decline(&self, wire: &dyn Wire) {
        let mut st = self.link.lock();
        if st.offer.take().is_some() {
            let _ = wire.send(ABORT.to_vec());
        }
        if matches!(st.status, Status::Offered { .. }) {
            st.status = Status::Idle;
        }
        drop(st);
        self.link.wake();
    }

    /// Drops a live offer without answering it (nothing is sent): for an offer seen while a full-screen program
    /// (pager, editor) shows output, which is a printed header rather than a waiting program.
    pub fn ignore(&self) {
        let mut st = self.link.lock();
        st.offer = None;
        if matches!(st.status, Status::Offered { .. }) {
            st.status = Status::Idle;
        }
        drop(st);
        self.link.wake();
    }

    /// Stops a running transfer: the cancel sequence goes out, partial files are removed, the terminal continues.
    pub fn cancel(&self) {
        if let Some(e) = self.link.lock().engine.clone() {
            e.cancel.store(true, Ordering::Release);
            e.cv.notify_all();
        }
    }

    /// Clears a finished transfer's summary.
    pub fn dismiss(&self) {
        let mut st = self.link.lock();
        if matches!(st.status, Status::Done(_)) {
            st.status = Status::Idle;
        }
        drop(st);
        self.link.wake();
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Bytes that may sit between or around ZMODEM headers without being "other output".
fn noise(b: u8) -> bool {
    matches!(
        b,
        b'\r' | b'\n' | 0x8a | 0x8d | 0x11 | 0x13 | b'*' | ZDLE | b'B'
    ) || b.is_ascii_hexdigit()
}

/// The filter in front of the session's parser.
pub struct ZmodemFilter {
    link: Arc<Link>,
    detector: Detector,
    offered: Option<Offer>,
    engine: Option<Arc<Engine>>,
}

impl ZmodemFilter {
    /// Removes every header from `chunk` (compacting it); returns the new length.
    fn strip_headers(&mut self, chunk: &mut [u8]) -> usize {
        let (mut w, mut r) = (0, 0);
        let mut first = true;
        loop {
            let hit = self.detector.find(chunk, if first { 0 } else { r });
            first = false;
            match hit {
                Some(h) if h.start >= r => {
                    chunk.copy_within(r..h.start, w);
                    w += h.start - r;
                    r = h.end;
                }
                _ => {
                    chunk.copy_within(r.., w);
                    w += chunk.len() - r;
                    return w;
                }
            }
        }
    }

    fn idle(&mut self, chunk: &mut [u8]) -> usize {
        let Some(hit) = self.detector.find(chunk, 0) else {
            return chunk.len();
        };
        // Output after the header (other than more headers) means it was printed, not sent by a waiting program:
        // `cat` of a capture. No offer (ZMODEM_R1 M6).
        if !chunk[hit.end..].iter().all(|&b| noise(b)) {
            return chunk.len();
        }
        self.offered = Some(hit.offer);
        {
            let mut st = self.link.lock();
            if st.engine.is_some() {
                return chunk.len();
            }
            st.offer = Some(hit.offer);
            st.status = Status::Offered {
                offer: hit.offer,
                since: Instant::now(),
            };
        }
        self.link.wake();
        // The handshake is not shown (S1): only what came before it is parsed.
        hit.start
    }

    fn offered(&mut self, chunk: &mut [u8]) -> usize {
        let (live, taken) = {
            let st = self.link.lock();
            let running = |e: &Arc<Engine>| !e.closed.load(Ordering::Acquire);
            (st.offer.is_some(), st.engine.clone().filter(running))
        };
        if let Some(e) = taken {
            // Accepted while this chunk was on its way here: it is the transfer's, not the terminal's (BUG-257).
            self.offered = None;
            self.engine = Some(e);
            return self.filter(chunk);
        }
        if !live {
            // Answered (declined) by the UI.
            self.offered = None;
            return self.idle(chunk);
        }
        let n = self.strip_headers(chunk);
        if chunk[..n].iter().all(|&b| noise(b)) {
            return 0; // retransmits and their framing
        }
        // Something else printed (the program gave up, Ctrl+C, a prompt): the offer is stale.
        self.offered = None;
        {
            let mut st = self.link.lock();
            st.offer = None;
            if matches!(st.status, Status::Offered { .. }) {
                st.status = Status::Idle;
            }
        }
        self.link.wake();
        n
    }
}

impl OutputFilter for ZmodemFilter {
    fn filter(&mut self, chunk: &mut [u8]) -> usize {
        if self.link.engine_pending.load(Ordering::Relaxed)
            && self.link.engine_pending.swap(false, Ordering::AcqRel)
        {
            self.engine = self.link.lock().engine.clone();
            self.offered = None;
        }
        if let Some(e) = &self.engine {
            let keep = e.input(chunk);
            if e.closed.load(Ordering::Acquire) {
                self.engine = None;
                self.detector = Detector::default();
                if keep > 0 {
                    // What follows may already be the next program's header (`sz a; sz b`).
                    return self.idle(&mut chunk[..keep]);
                }
            }
            return keep;
        }
        if self.offered.is_some() {
            self.offered(chunk)
        } else {
            self.idle(chunk)
        }
    }
}

enum Proto {
    Recv(Box<Receiver>),
    Send(Box<Sender>),
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Running,
    /// After an abort: discard what is still in flight.
    Draining {
        since: Instant,
        bytes: u64,
    },
    /// After a clean end: drop the sender's trailing `OO` and framing, then hand over.
    Swallow {
        since: Instant,
        os: u8,
    },
    Closed,
}

struct Core {
    proto: Proto,
    phase: Phase,
    guard: EscapeGuard,
    /// Consecutive CAN bytes received (five = the other end cancelled).
    cans: u8,
    carry: Vec<u8>,
    scratch: Vec<u8>,
    out: Vec<u8>,
    // Downloads.
    dir: PathBuf,
    current: Option<Download>,
    to_commit: Vec<Download>,
    files_started: usize,
    silent_replies: u32,
    // Uploads.
    queue: VecDeque<PathBuf>,
    src: Option<Upload>,
    read_buf: Vec<u8>,
    results: Vec<FileResult>,
    error: Option<String>,
    cancelled: bool,
    /// The other end answered our first frame.
    answered: bool,
    last_retry: Instant,
}

struct Engine {
    link: Arc<Link>,
    wire: Arc<dyn Wire>,
    core: Mutex<Core>,
    cv: Condvar,
    cancel: AtomicBool,
    /// The filter hands the session back to the parser and drops this engine.
    closed: AtomicBool,
    done: AtomicU64,
    bytes: AtomicU64,
    files_done: AtomicUsize,
    started: Instant,
    /// Milliseconds since `started` of the last received chunk.
    last_input_ms: AtomicU64,
    direction: Direction,
}

impl Engine {
    fn new(
        link: Arc<Link>,
        wire: Arc<dyn Wire>,
        proto: Proto,
        dir: PathBuf,
        queue: VecDeque<PathBuf>,
        escape_all: bool,
    ) -> Arc<Engine> {
        let direction = match proto {
            Proto::Recv(_) => Direction::Download,
            Proto::Send(_) => Direction::Upload,
        };
        Arc::new(Engine {
            link,
            wire,
            core: Mutex::new(Core {
                proto,
                phase: Phase::Running,
                guard: EscapeGuard::new(escape_all),
                cans: 0,
                carry: Vec::new(),
                scratch: Vec::new(),
                out: Vec::new(),
                dir,
                current: None,
                to_commit: Vec::new(),
                files_started: 0,
                silent_replies: 0,
                queue,
                src: None,
                read_buf: Vec::new(),
                results: Vec::new(),
                error: None,
                cancelled: false,
                answered: false,
                last_retry: Instant::now(),
            }),
            cv: Condvar::new(),
            cancel: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            done: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            files_done: AtomicUsize::new(0),
            started: Instant::now(),
            last_input_ms: AtomicU64::new(0),
            direction,
        })
    }

    fn progress(&self, direction: Direction, files_total: Option<usize>) -> Progress {
        Progress {
            direction,
            file: String::new(),
            done: 0,
            size: 0,
            files_done: 0,
            files_total,
            bytes: 0,
            started: self.started,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Core> {
        self.core.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn since_input(&self) -> Duration {
        let now = self.started.elapsed().as_millis() as u64;
        Duration::from_millis(now.saturating_sub(self.last_input_ms.load(Ordering::Relaxed)))
    }

    fn set_file(&self, name: &str, size: u64) {
        self.done.store(0, Ordering::Relaxed);
        let mut st = self.link.lock();
        if let Status::Running(p) = &mut st.status {
            p.file = name.to_string();
            p.size = size;
        }
        drop(st);
        self.link.wake();
    }

    /// A received chunk (I/O thread). Returns how many leading bytes of `chunk` go to the parser.
    fn input(&self, chunk: &mut [u8]) -> usize {
        let now_ms = self.started.elapsed().as_millis() as u64;
        let prev_ms = self.last_input_ms.swap(now_ms, Ordering::Relaxed);
        let len = chunk.len();
        let mut c = self.lock();
        match c.phase {
            Phase::Closed => return len,
            Phase::Draining { since, bytes } => {
                let quiet = Duration::from_millis(now_ms.saturating_sub(prev_ms)) >= DRAIN_QUIET;
                if quiet || since.elapsed() >= DRAIN_MAX || bytes + len as u64 > DRAIN_MAX_BYTES {
                    c.close(self);
                    return len;
                }
                c.phase = Phase::Draining {
                    since,
                    bytes: bytes + len as u64,
                };
                return 0;
            }
            Phase::Swallow { since, os } => {
                let (keep, os) = swallow_trailer(chunk, since, os);
                if keep > 0 || since.elapsed() >= SWALLOW {
                    c.close(self);
                } else {
                    c.phase = Phase::Swallow { since, os };
                }
                return keep;
            }
            Phase::Running => {}
        }
        // The other end cancelled: five CAN in a row never occur in valid ZMODEM data (ZDLE is always escaped).
        for &b in chunk.iter() {
            if b == ZDLE {
                c.cans += 1;
                if c.cans >= 5 {
                    c.stop(
                        self,
                        "the remote program cancelled the transfer".into(),
                        false,
                    );
                    return 0;
                }
            } else {
                c.cans = 0;
            }
        }
        // XON/XOFF from a flow-controlled line are not data (senders escape real ones), as lrzsz drops them. Their
        // 8-bit forms stay: they are UTF-8 continuation bytes in whatever follows the session (R2).
        let mut scratch = std::mem::take(&mut c.scratch);
        scratch.clear();
        scratch.append(&mut c.carry);
        scratch.extend(chunk.iter().copied().filter(|b| !matches!(b, 0x11 | 0x13)));
        if scratch.len() > CARRY_MAX + len {
            c.scratch = scratch;
            c.stop(
                self,
                "the remote end sent more than the protocol allows".into(),
                true,
            );
            return 0;
        }
        if matches!(c.proto, Proto::Send(_)) {
            // Upload: the worker feeds it to the sender (which takes nothing while it waits for file data, M7).
            if scratch.len() > CARRY_MAX {
                c.scratch = scratch;
                c.stop(
                    self,
                    "the remote end sent more than the protocol allows".into(),
                    true,
                );
                return 0;
            }
            std::mem::swap(&mut c.carry, &mut scratch);
            c.scratch = scratch;
            drop(c);
            self.cv.notify_all();
            return 0;
        }
        let mut off = 0;
        let mut stuck = 0;
        loop {
            if let Err(e) = c.drive_recv(self) {
                c.stop(self, e, true);
                break;
            }
            if !matches!(c.phase, Phase::Running) || off >= scratch.len() {
                break;
            }
            let Proto::Recv(rx) = &mut c.proto else { break };
            match rx.submit_wire(&scratch[off..]) {
                Ok(0) => {
                    stuck += 1;
                    if stuck > 2 {
                        let rest = &scratch[off..];
                        if rest.len() > CARRY_MAX {
                            c.stop(self, "the transfer stalled".into(), true);
                        } else {
                            c.carry.extend_from_slice(rest);
                        }
                        break;
                    }
                }
                Ok(n) => {
                    off += n;
                    stuck = 0;
                }
                Err(e) => {
                    c.stop(self, format!("transfer failed: {e}"), true);
                    break;
                }
            }
        }
        let mut keep = 0;
        if let Phase::Swallow { since, os } = c.phase
            && off < scratch.len()
        {
            // What follows the session (the shell prompt) goes back to the parser.
            let rest = &scratch[off..];
            let n = rest.len().min(len);
            chunk[..n].copy_from_slice(&rest[..n]);
            let (k, os) = swallow_trailer(&mut chunk[..n], since, os);
            keep = k;
            if keep > 0 {
                c.close(self);
            } else {
                c.phase = Phase::Swallow { since, os };
            }
        }
        c.scratch = scratch;
        drop(c);
        self.cv.notify_all();
        keep
    }

    /// The worker thread: runs until the transfer is closed, then publishes the summary.
    fn run(self: Arc<Self>) {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.work()));
        let mut c = self.lock();
        if outcome.is_err() {
            c.error
                .get_or_insert_with(|| "internal error in the transfer engine".into());
            if let Some(d) = c.current.take() {
                d.discard();
            }
            let _ = self.wire.send(ABORT.to_vec());
        }
        for d in std::mem::take(&mut c.to_commit) {
            d.discard();
        }
        if let Some(d) = c.current.take() {
            d.discard();
        }
        c.phase = Phase::Closed;
        let summary = Summary {
            direction: self.direction,
            files: std::mem::take(&mut c.results),
            error: c.error.clone(),
            cancelled: c.cancelled,
            elapsed: self.started.elapsed(),
        };
        drop(c);
        self.wire.own(false);
        self.closed.store(true, Ordering::Release);
        let mut st = self.link.lock();
        st.escape_all =
            self.direction == Direction::Upload && summary.error.is_some() && !summary.cancelled;
        st.engine = None;
        st.status = Status::Done(summary);
        drop(st);
        self.link.wake();
    }

    fn work(&self) {
        let mut c = self.lock();
        if let Proto::Send(_) = c.proto {
            let (guard, r) = next_upload(self, c);
            c = guard;
            if let Err(e) = r {
                c.stop(self, e, true);
            }
        }
        loop {
            if self.cancel.load(Ordering::Acquire) && matches!(c.phase, Phase::Running) {
                c.cancelled = true;
                c.stop(self, "cancelled".into(), true);
            }
            // Finished downloads are committed with the lock released.
            if !c.to_commit.is_empty() {
                let list = std::mem::take(&mut c.to_commit);
                drop(c);
                for d in list {
                    self.commit(d);
                }
                c = self.lock();
                continue;
            }
            match c.phase {
                Phase::Running => {
                    let step = if matches!(c.proto, Proto::Send(_)) {
                        let (guard, busy) = drive_send(self, c);
                        c = guard;
                        busy
                    } else {
                        c.drive_recv(self).map(|()| false)
                    };
                    match step {
                        Ok(true) => continue,
                        Ok(false) => {}
                        Err(e) => {
                            c.stop(self, e, true);
                            continue;
                        }
                    }
                    if !c.answered {
                        if self.started.elapsed() >= FIRST_FRAME {
                            c.stop(
                                self,
                                "no ZMODEM program answered (it may have given up, or a multiplexer such as \
                                 tmux or screen is in the way)"
                                    .into(),
                                true,
                            );
                            continue;
                        }
                        if c.last_retry.elapsed() >= RETRY {
                            c.last_retry = Instant::now();
                            let r = match &mut c.proto {
                                Proto::Recv(rx) => rx.timeout().map_err(|e| e.to_string()),
                                Proto::Send(tx) => tx.timeout().map_err(|e| e.to_string()),
                            };
                            if let Err(e) = r {
                                c.stop(self, e, true);
                            }
                            continue;
                        }
                    } else if self.since_input() >= IDLE {
                        c.stop(
                            self,
                            "the remote end stopped responding (60 s)".into(),
                            true,
                        );
                        continue;
                    }
                }
                Phase::Draining { since, .. } => {
                    if self.since_input() >= DRAIN_QUIET && since.elapsed() >= DRAIN_QUIET
                        || since.elapsed() >= DRAIN_MAX
                    {
                        c.close(self);
                    }
                }
                Phase::Swallow { since, .. } => {
                    if since.elapsed() >= SWALLOW {
                        c.close(self);
                    }
                }
                Phase::Closed => return,
            }
            c = self
                .cv
                .wait_timeout(c, Duration::from_millis(100))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn commit(&self, d: Download) {
        let name = d.remote_name.clone();
        let size = d.written;
        let larger = d.announced > 0 && d.written > d.announced;
        let (res, sha) = d.commit();
        let result = match res {
            Ok(path) => FileResult {
                name,
                size,
                sha256: Some(sha),
                outcome: Outcome::Saved(path),
                larger_than_announced: larger,
            },
            Err(e) => FileResult {
                name,
                size,
                sha256: None,
                outcome: Outcome::Failed(format!("couldn't save: {e}")),
                larger_than_announced: larger,
            },
        };
        self.lock().results.push(result);
        self.files_done.fetch_add(1, Ordering::Relaxed);
        self.link.wake();
    }
}

/// Drops the `OO` a sender ends with and the framing around it from the front of `chunk` (within a second of the
/// end); `os` = how many `O` were already dropped. Returns how many bytes remain at the front for the parser.
fn swallow_trailer(chunk: &mut [u8], since: Instant, mut os: u8) -> (usize, u8) {
    if since.elapsed() >= SWALLOW {
        return (chunk.len(), os);
    }
    let mut k = 0;
    while k < chunk.len() && k < 8 {
        match chunk[k] {
            b'O' if os < 2 => os += 1,
            b'\r' | b'\n' | 0x8a | 0x8d | 0x11 => {}
            _ => break,
        }
        k += 1;
    }
    chunk.copy_within(k.., 0);
    (chunk.len() - k, os)
}

impl Core {
    /// Ends the transfer early: the cancel sequence goes out (unless the other end already cancelled), the file in
    /// progress is removed, and received output is discarded until the line is quiet.
    fn stop(&mut self, e: &Engine, reason: String, send_abort: bool) {
        if !matches!(self.phase, Phase::Running) {
            return;
        }
        if send_abort {
            let _ = e.wire.send(ABORT.to_vec());
        }
        if let Some(d) = self.current.take() {
            self.results.push(FileResult {
                name: d.remote_name.clone(),
                size: d.written,
                sha256: None,
                outcome: Outcome::Failed(reason.clone()),
                larger_than_announced: false,
            });
            d.discard();
        }
        if let Some(s) = self.src.take() {
            self.results.push(FileResult {
                name: s.name.clone(),
                size: s.size,
                sha256: None,
                outcome: Outcome::Failed(reason.clone()),
                larger_than_announced: false,
            });
        }
        self.error.get_or_insert(reason);
        self.carry.clear();
        self.phase = Phase::Draining {
            since: Instant::now(),
            bytes: 0,
        };
        let mut st = e.link.lock();
        if let Status::Running(p) = &st.status {
            st.status = Status::Stopping(p.clone());
        }
        drop(st);
        e.link.wake();
        e.cv.notify_all();
    }

    /// Hands the session back to the parser.
    fn close(&mut self, e: &Engine) {
        self.phase = Phase::Closed;
        e.wire.own(false);
        e.closed.store(true, Ordering::Release);
        e.cv.notify_all();
    }

    fn send_out(&mut self, e: &Engine) -> Result<(), String> {
        let bytes = std::mem::take(&mut self.out);
        e.wire
            .send(bytes)
            .map_err(|err| format!("couldn't send: {err}"))
    }

    /// Runs the receiver until it has nothing more to do without input.
    fn drive_recv(&mut self, e: &Engine) -> Result<(), String> {
        enum Step {
            Wire(usize),
            File(usize),
            Started(Vec<u8>, u64),
            Completed,
            SessionDone,
            Aborted,
            Idle,
        }
        loop {
            let step = {
                let Core {
                    proto,
                    guard,
                    out,
                    current,
                    ..
                } = self;
                let Proto::Recv(rx) = proto else {
                    return Ok(());
                };
                match rx.poll() {
                    Action::WriteWire(b) => {
                        out.clear();
                        guard.encode(b, out);
                        Step::Wire(b.len())
                    }
                    Action::WriteFile(b) => {
                        if let Some(d) = current.as_mut() {
                            d.write(b)
                                .map_err(|err| format!("couldn't write {}: {err}", d.name))?;
                        }
                        Step::File(b.len())
                    }
                    Action::Event(Event::FileStarted(info)) => Step::Started(
                        info.name.to_vec(),
                        info.size.map(Position::get).map_or(0, u64::from),
                    ),
                    Action::Event(Event::FileCompleted) => Step::Completed,
                    Action::Event(Event::SessionCompleted) => Step::SessionDone,
                    Action::Event(Event::Aborted) => Step::Aborted,
                    _ => Step::Idle,
                }
            };
            let Proto::Recv(rx) = &mut self.proto else {
                return Ok(());
            };
            match step {
                Step::Wire(n) => {
                    rx.wire_written(n);
                    self.send_out(e)?;
                    self.silent_replies += 1;
                    if self.silent_replies > MAX_SILENT_REPLIES {
                        return Err("the remote end keeps resending without progress".into());
                    }
                }
                Step::File(n) => {
                    rx.file_written(n).map_err(|err| err.to_string())?;
                    self.silent_replies = 0;
                    e.done.fetch_add(n as u64, Ordering::Relaxed);
                    e.bytes.fetch_add(n as u64, Ordering::Relaxed);
                    e.link.wake_throttled();
                }
                Step::Started(raw, size) => {
                    // A new file is progress too (a run of empty files sends replies and writes nothing, R2 N2).
                    self.silent_replies = 0;
                    self.answered = true;
                    self.files_started += 1;
                    if let Some(d) = self.current.take() {
                        // A second ZFILE while one is open: the first is abandoned.
                        self.results.push(FileResult {
                            name: d.remote_name.clone(),
                            size: d.written,
                            sha256: None,
                            outcome: Outcome::Failed("restarted by the remote end".into()),
                            larger_than_announced: false,
                        });
                        d.discard();
                    }
                    let shown: String = String::from_utf8_lossy(&raw)
                        .chars()
                        .filter(|c| !crate::name::hidden(*c))
                        .take(256)
                        .collect();
                    let name = crate::name::sanitize(&raw);
                    let decision = if self.files_started > MAX_FILES {
                        Err(format!("more than {MAX_FILES} files in one transfer"))
                    } else {
                        Download::create(&self.dir, &name, shown.clone(), size).map_err(|err| {
                            format!("couldn't create a file in {}: {err}", self.dir.display())
                        })
                    };
                    let Proto::Recv(rx) = &mut self.proto else {
                        return Ok(());
                    };
                    match decision {
                        Ok(d) => {
                            rx.accept_file_at(0).map_err(|err| err.to_string())?;
                            e.set_file(&shown, size);
                            self.current = Some(d);
                        }
                        Err(reason) => {
                            rx.skip_file().map_err(|err| err.to_string())?;
                            self.results.push(FileResult {
                                name: shown,
                                size,
                                sha256: None,
                                outcome: Outcome::Skipped(reason),
                                larger_than_announced: false,
                            });
                            e.files_done.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
                Step::Completed => {
                    if let Some(mut d) = self.current.take() {
                        d.flush()
                            .map_err(|err| format!("couldn't write {}: {err}", d.name))?;
                        self.to_commit.push(d);
                        e.cv.notify_all();
                    }
                }
                Step::SessionDone => {
                    // zmodem2 reports the end before its queued reply (our ZFIN): keep driving to send it.
                    self.answered = true;
                    self.phase = Phase::Swallow {
                        since: Instant::now(),
                        os: 0,
                    };
                }
                Step::Aborted => {
                    return Err("the transfer was aborted".into());
                }
                Step::Idle => return Ok(()),
            }
        }
    }
}

/// Opens the next queued local file (with the engine lock released: a file on a stalled network mount must not hold
/// up the session's I/O thread, ZMODEM_R2 N1) and offers it, or ends the session when none is left.
fn next_upload<'a>(
    e: &'a Engine,
    mut c: MutexGuard<'a, Core>,
) -> (MutexGuard<'a, Core>, Result<(), String>) {
    while let Some(path) = c.queue.pop_front() {
        drop(c);
        let opened = Upload::open(&path);
        c = e.lock();
        if !matches!(c.phase, Phase::Running) {
            return (c, Ok(()));
        }
        match opened {
            Ok(u) => {
                let mut info = FileInfo::new(u.name.as_bytes(), Some(Position::new(u.size as u32)));
                if let Some(m) = u.modified {
                    info = info.with_modified(m);
                }
                let r = match &mut c.proto {
                    Proto::Send(tx) => tx.start_file(info).map_err(|err| err.to_string()),
                    Proto::Recv(_) => Ok(()),
                };
                if r.is_ok() {
                    e.set_file(&u.name, u.size);
                    c.src = Some(u);
                }
                return (c, r);
            }
            Err(reason) => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                c.results.push(FileResult {
                    name,
                    size: 0,
                    sha256: None,
                    outcome: Outcome::Failed(reason),
                    larger_than_announced: false,
                });
                e.files_done.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    let r = match &mut c.proto {
        Proto::Send(tx) => tx.finish().map_err(|err| err.to_string()),
        Proto::Recv(_) => Ok(()),
    };
    (c, r)
}

/// One step of the sender (worker thread): the lock is released around file reads, so the guard is passed through.
/// Returns whether there is more to do right away.
fn drive_send<'a>(
    e: &'a Engine,
    mut c: MutexGuard<'a, Core>,
) -> (MutexGuard<'a, Core>, Result<bool, String>) {
    enum Step {
        Wire(usize),
        Read(u32, usize),
        Completed,
        SessionDone,
        Aborted,
        Idle,
    }
    // What the receiver said, as far as the sender takes it now (nothing while it waits for file data, M7).
    if !c.carry.is_empty() {
        let core = &mut *c;
        if let Proto::Send(tx) = &mut core.proto {
            match tx.submit_wire(&core.carry) {
                Ok(n) => {
                    core.carry.drain(..n);
                }
                Err(err) => return (c, Err(format!("transfer failed: {err}"))),
            }
        }
    }
    let step = {
        let Core {
            proto, guard, out, ..
        } = &mut *c;
        let Proto::Send(tx) = proto else {
            return (c, Ok(false));
        };
        match tx.poll() {
            Action::WriteWire(b) => {
                out.clear();
                guard.encode(b, out);
                Step::Wire(b.len())
            }
            Action::ReadFile { offset, max_len } => Step::Read(offset.get(), max_len),
            Action::Event(Event::FileCompleted) => Step::Completed,
            Action::Event(Event::SessionCompleted) => Step::SessionDone,
            Action::Event(Event::Aborted) => Step::Aborted,
            _ => Step::Idle,
        }
    };
    match step {
        Step::Wire(n) => {
            if let Proto::Send(tx) = &mut c.proto {
                tx.wire_written(n);
            }
            let r = c.send_out(e).map(|()| true);
            (c, r)
        }
        Step::Read(offset, max) => {
            c.answered = true;
            let Some(mut src) = c.src.take() else {
                return (c, Err("no file is open".into()));
            };
            let mut buf = std::mem::take(&mut c.read_buf);
            drop(c);
            let read = src.read_at(u64::from(offset), max, &mut buf);
            let mut c = e.lock();
            let cap = src.size.saturating_mul(3) + 64 * 1024;
            let over = src.sent_total > cap;
            let high = src.high;
            c.src = Some(src);
            if let Err(err) = read {
                return (c, Err(err));
            }
            if over {
                return (
                    c,
                    Err("the remote end kept asking for the same data again".into()),
                );
            }
            if buf.is_empty() {
                return (
                    c,
                    Err("the remote end asked for data past the end of the file".into()),
                );
            }
            e.done.store(high, Ordering::Relaxed);
            e.bytes.fetch_add(buf.len() as u64, Ordering::Relaxed);
            let r = match &mut c.proto {
                Proto::Send(tx) => tx
                    .submit_file(&buf)
                    .map_err(|err| format!("transfer failed: {err}")),
                Proto::Recv(_) => Ok(()),
            };
            c.read_buf = buf;
            e.link.wake_throttled();
            (c, r.map(|()| true))
        }
        Step::Completed => {
            c.answered = true;
            if let Some(src) = c.src.take() {
                // zmodem2 reports a file the receiver skipped (ZSKIP) as completed too (ZMODEM_R1 S13).
                let outcome = if src.high >= src.size && (src.size > 0 || src.sent_total == 0) {
                    Outcome::Sent
                } else {
                    Outcome::SkippedByRemote
                };
                c.results.push(FileResult {
                    name: src.name.clone(),
                    size: src.size,
                    sha256: None,
                    outcome,
                    larger_than_announced: false,
                });
                e.files_done.fetch_add(1, Ordering::Relaxed);
            }
            let (c, r) = next_upload(e, c);
            (c, r.map(|()| true))
        }
        Step::SessionDone => {
            c.answered = true;
            // `rz` sends no `OO`: only the framing of its last header is dropped (os = 2: no `O` is taken).
            c.phase = Phase::Swallow {
                since: Instant::now(),
                os: 2,
            };
            // The closing `OO` is queued behind the event.
            loop {
                let n = {
                    let Core {
                        proto, guard, out, ..
                    } = &mut *c;
                    let Proto::Send(tx) = proto else { break };
                    match tx.poll() {
                        Action::WriteWire(b) => {
                            out.clear();
                            guard.encode(b, out);
                            b.len()
                        }
                        _ => break,
                    }
                };
                if let Proto::Send(tx) = &mut c.proto {
                    tx.wire_written(n);
                }
                let _ = c.send_out(e);
            }
            (c, Ok(true))
        }
        Step::Aborted => (c, Err("the transfer was aborted".into())),
        Step::Idle => (c, Ok(false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nowhere;
    impl Wire for Nowhere {
        fn send(&self, _: Vec<u8>) -> io::Result<()> {
            Ok(())
        }
        fn own(&self, _: bool) {}
    }

    /// BUG-257: `sz` repeats its header while it waits. One that came in the moment the offer was accepted was shown.
    #[test]
    fn a_header_in_the_moment_of_accepting_is_not_shown() {
        let header = b"**\x18B00000000000000\r\x8a\x11";
        let (pane, mut filter) = pane(|| {});
        assert_eq!(filter.filter(&mut header.to_vec()), 0);
        {
            // `launch` as far as this: the engine is there, the filter hasn't been told yet.
            let mut st = pane.take_offer(Offer::Download).expect("offered");
            let rx = Receiver::with_flow_control(0, true).expect("receiver");
            st.engine = Some(Engine::new(
                pane.link.clone(),
                Arc::new(Nowhere),
                Proto::Recv(Box::new(rx)),
                std::env::temp_dir(),
                VecDeque::new(),
                false,
            ));
        }
        assert_eq!(filter.filter(&mut header.to_vec()), 0, "nothing is shown");
        assert!(filter.engine.is_some(), "the transfer has it");
    }
}
