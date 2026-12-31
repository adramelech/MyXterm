//! MyXterm session logging (TERM-014): what a terminal pane *received* goes to a file, in a format a person can read
//! ("plain") or byte for byte ("raw"), with optional per-line timestamps, safe file names from a template, size
//! rotation that never splits or drops a line, and failures that are never silent.
//!
//! ```text
//!  session I/O thread                          writer thread ("myxterm-log-write")
//!  ──────────────────                          ───────────────────────────────────
//!  read chunk ─▶ Tap::observe(&chunk)          wait (idle: blocked, 0 % CPU)
//!                lock, append to the queue ──▶ swap the queue with its spare buffer (O(1) under the lock)
//!                (bounded: QUEUE_CAP), unlock   plain/raw ─▶ BufWriter<File> ─▶ flush + file check per batch
//!                never waits for the disk           └─ error ─▶ Event::Failed (once) + input lock (optional)
//! ```
//!
//! - **Only received output is logged.** There is no input path at all, so text typed at a prompt that doesn't echo
//!   it (passwords, OTP codes) can never reach a log (REG-029). What the remote end echoes is output and is logged.
//! - **The producer never waits for the disk.** [`Tap::observe`] runs on the session's I/O thread while the VT
//!   engine holds the terminal for that read, so it only appends the chunk to a bounded queue (a memcpy under a
//!   mutex the writer holds only to swap two buffers) and wakes the writer. Small chunks coalesce; once the two
//!   buffers have grown to the largest burst, nothing is allocated. When more than [`QUEUE_CAP`] bytes wait (a
//!   stalled or very slow disk), the gap is a failure like any other: reported at once, counted, never silent.
//! - **Every failure is an [`Event::Failed`]** with a [`FailureKind`]: disk full, permission, file or folder removed
//!   (checked after every write batch: an open file whose folder was deleted would otherwise swallow output), the
//!   writer falling behind, an unsafe path. After a failure nothing more is written until [`Logger::retry`] opens a
//!   new file or the logger is stopped; with an input lock configured, the lock is set in the same moment
//!   (the app gates every byte to the PTY on it) and cleared only by a successful retry or by stopping.
//! - **Files are private and never redirected**: created new (`O_CREAT|O_EXCL`: an existing file or a symlink at the
//!   target is never opened, a fresh name is picked), mode 0600 on Unix, folders created 0700 and never through a
//!   symlink below the log root. On Windows files inherit the folder's ACL (the user profile by default).
//! - **Nothing is lost at quit** (F-SEC-3): every writer thread is registered; [`flush_all`] (called when the app
//!   quits) stops every logger, lets each writer drain what was received, write the footer and flush, and waits for
//!   them up to a deadline. A pane closed just before the quit is still draining in the background and is waited for
//!   too. [`Logger::close`] does the same for one logger. The end of each file is synced to disk. Known limit: a
//!   process killed by a signal (SIGKILL, a logout that doesn't let the app quit) skips this; what was still queued
//!   (at most [`QUEUE_CAP`] per pane) is lost.

#![forbid(unsafe_code)]

mod file;
mod plain;
mod save;
mod template;
mod writer;

pub use file::{create_private, private_folder};
pub use plain::{MAX_LINE, PlainText};
pub use save::{SAVE_TEMP_PREFIX, save_atomic};
pub use template::{
    DEFAULT_TEMPLATE, MAX_PIECE, Names, Os, PLACEHOLDERS, PUTTY_CODES, TemplateError, expand,
    from_putty, has_putty_codes, sanitize_piece, validate,
};

use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

/// Bytes that may wait for the disk per logged pane (about 30 ms of a 250 MB/s flood). More is a
/// [`FailureKind::Overflow`].
pub const QUEUE_CAP: usize = 8 * 1024 * 1024;
/// Chunk start times kept per batch for per-line timestamps; later chunks of a batch share the last one.
pub(crate) const MAX_MARKS: usize = 4096;
/// Write buffer of the log file.
pub const BUF_CAP: usize = 64 * 1024;
/// Starting size of each of the two queue buffers (and what a buffer is trimmed back to after a burst), so ordinary
/// scheduling jitter of the writer never makes the producer grow one.
pub(crate) const QUEUE_START: usize = 256 * 1024;
/// Starting number of chunk marks per queue buffer.
const MARKS_START: usize = 1024;

/// How received bytes are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    /// Text as the screen shows it for line-oriented output (escape sequences removed; see [`PlainText`]).
    #[default]
    Plain,
    /// Byte-identical to what was received (replay with `cat`; full-screen programs included). No timestamps.
    Raw,
}

/// Per-line timestamps (plain format only), ISO 8601 with milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Timestamps {
    #[default]
    Off,
    /// `2026-11-28T14:03:07.123+01:00` in the system time zone.
    Local,
    /// `2026-11-28T13:03:07.123Z`.
    Utc,
}

/// What happens when the expanded file name already exists (PuTTY "What to do if the log file already exists").
/// There is deliberately no "overwrite": a setting whose effect is destroying the previous record contradicts the
/// purpose of a log (SESSION_LOGGING_R1 M4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IfExists {
    /// A new file with a number added (`name-1.log`); never opens an existing file.
    #[default]
    New,
    /// Continue at the end of the existing file. Only a regular file owned by this user, with one link, that no one
    /// else can write is appended to; anything else is refused. Size rotation is off for appended logs, and a
    /// second pane logging to the same file at the same time gets a numbered file instead.
    Append,
}

/// What to log and where.
#[derive(Debug, Clone)]
pub struct Config {
    /// The log folder. Created (0700 on Unix) when missing.
    pub root: PathBuf,
    /// File name template below `root` (see [`expand`]).
    pub template: String,
    pub format: Format,
    pub timestamps: Timestamps,
    /// Start a new file once one reaches this many bytes, at the next line end (`None`: never).
    pub rotate_bytes: Option<u64>,
    /// Set while logging is failed ("lock input on failure"); the app drops every byte to the PTY while it is set.
    pub input_lock: Option<Arc<AtomicBool>>,
    pub if_exists: IfExists,
    /// Plain format only: a `=== MyXterm log … ===` line when a file starts and when logging ends (always on for
    /// appended plain logs, so runs stay apart). Raw logs stay byte-identical to what was received.
    pub header: bool,
    /// Continue this file (a path an earlier logger of the same pane opened) instead of expanding the template: a
    /// reconnect of an appending pane carries on in the same file (SESSION_LOGGING_R1 M2). Must be below `root`.
    pub resume: Option<PathBuf>,
}

impl Config {
    /// Whether header and footer lines are written.
    pub fn writes_header(&self) -> bool {
        self.format == Format::Plain && (self.header || self.if_exists == IfExists::Append)
    }
}

/// Why logging stopped writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    DiskFull,
    PermissionDenied,
    /// The file or its folder was deleted or replaced while logging.
    Removed,
    /// The disk didn't keep up: more than [`QUEUE_CAP`] bytes were waiting to be written.
    Overflow,
    /// The path goes through something that is not a folder (a link is never followed below the log root).
    UnsafePath,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub kind: FailureKind,
    /// The file (or the file that was being opened), when known.
    pub path: Option<PathBuf>,
    pub detail: String,
}

impl Failure {
    pub(crate) fn from_io(e: &std::io::Error, path: Option<PathBuf>) -> Failure {
        use std::io::ErrorKind as K;
        let kind = match e.kind() {
            K::StorageFull | K::QuotaExceeded | K::FileTooLarge => FailureKind::DiskFull,
            K::PermissionDenied | K::ReadOnlyFilesystem => FailureKind::PermissionDenied,
            K::NotFound => FailureKind::Removed,
            K::NotADirectory => FailureKind::UnsafePath,
            _ => FailureKind::Other,
        };
        Failure {
            kind,
            path,
            detail: e.to_string(),
        }
    }

    /// One sentence for the warning banner and the identity strip's tooltip.
    pub fn message(&self) -> String {
        let at = self
            .path
            .as_ref()
            .map(|p| format!(" ({})", p.display()))
            .unwrap_or_default();
        match self.kind {
            FailureKind::DiskFull => format!("Logging failed: the disk is full{at}."),
            FailureKind::PermissionDenied => {
                format!("Logging failed: no permission to write the log{at}.")
            }
            FailureKind::Removed => {
                format!("Logging failed: the log file or its folder was removed{at}.")
            }
            FailureKind::Overflow => {
                format!("Logging failed: the disk didn't keep up with the output{at}.")
            }
            FailureKind::UnsafePath | FailureKind::Other => {
                format!("Logging failed: {}{at}.", self.detail)
            }
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message())
    }
}

/// What the logger reports, from its writer thread (and, for [`FailureKind::Overflow`], from the producer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Logging started into this file.
    Opened { path: PathBuf },
    /// The previous file reached the size limit; logging continues here.
    Rotated { path: PathBuf },
    /// Nothing more is written until [`Logger::retry`] or stop. Reported once per failure (and again for a retry
    /// that fails).
    Failed(Failure),
    /// A retry opened this file; `unlogged_bytes` were received while logging was failed and are not in any file.
    Resumed { path: PathBuf, unlogged_bytes: u64 },
    /// Logging ended (stopped, or the pane closed) after writing `bytes` in total.
    Stopped { bytes: u64 },
    /// Something the user should know once that isn't a failure (an appended file other users can read).
    Note(String),
    /// The file reached the size cap given to [`start_encoded`]: it was finished and nothing more is written.
    /// [`Event::Stopped`] follows.
    Full { path: PathBuf, bytes: u64 },
}

/// A file format that another crate writes with this one's queue, writer thread and private files (session recording,
/// REC-001). Runs on the writer thread; what it puts into `out` goes to the file as it is.
pub trait Encoder: Send {
    /// The start of the file.
    fn begin(&mut self, out: &mut Vec<u8>);
    /// Received bytes, at most [`ENCODE_PIECE`] of them, with the time they arrived and the pane's size then (0: not
    /// known).
    fn chunk(&mut self, bytes: &[u8], at: SystemTime, size: (u16, u16), out: &mut Vec<u8>);
    /// Something MyXterm did in the session by itself, at this time. Never as if the host had sent it.
    fn note(&mut self, _what: &str, _at: SystemTime, _out: &mut Vec<u8>) {}
    /// Recording ends: whatever was held back.
    fn finish(&mut self, out: &mut Vec<u8>);
}

/// The most bytes an [`Encoder`] gets at once.
pub const ENCODE_PIECE: usize = 16 * 1024;

type OnEvent = Arc<dyn Fn(Event) + Send + Sync>;

/// Received bytes waiting for the writer, with the time each chunk arrived.
#[derive(Default)]
pub(crate) struct Queue {
    pub(crate) data: Vec<u8>,
    /// (offset into `data`, arrival time, the pane's columns and rows then); the first mark is always at 0.
    pub(crate) marks: Vec<(usize, SystemTime, (u16, u16))>,
}

impl Queue {
    pub(crate) fn with_capacity() -> Queue {
        Queue {
            data: Vec::with_capacity(QUEUE_START),
            marks: Vec::with_capacity(MARKS_START),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.data.clear();
        self.marks.clear();
    }
}

pub(crate) struct Shared {
    pub(crate) queue: Mutex<Queue>,
    /// Signalled when the queue becomes non-empty or a stop / retry is requested.
    pub(crate) ready: Condvar,
    failed: AtomicBool,
    stop: AtomicBool,
    retry: AtomicBool,
    /// The writer thread ended (normally or by a panic).
    gone: AtomicBool,
    unlogged: AtomicU64,
    /// The pane's columns (low half) and rows (0: not known), set by the UI on every resize; each chunk carries the
    /// value it was received with, so the plain format wraps lines where the screen did.
    size: AtomicU32,
    input_lock: Option<Arc<AtomicBool>>,
    on_event: OnEvent,
}

impl Shared {
    /// Enters the failed state; the first failure is reported and sets the input lock.
    pub(crate) fn fail(&self, f: Failure) {
        if !self.failed.swap(true, Ordering::AcqRel) {
            if !self.stop.load(Ordering::Acquire)
                && let Some(l) = &self.input_lock
            {
                l.store(true, Ordering::Release);
            }
            (self.on_event)(Event::Failed(f));
        }
    }

    pub(crate) fn resumed(&self, path: PathBuf) {
        self.failed.store(false, Ordering::Release);
        if let Some(l) = &self.input_lock {
            l.store(false, Ordering::Release);
        }
        let unlogged_bytes = self.unlogged.swap(0, Ordering::AcqRel);
        (self.on_event)(Event::Resumed {
            path,
            unlogged_bytes,
        });
    }

    pub(crate) fn emit(&self, e: Event) {
        (self.on_event)(e);
    }

    /// Bytes received while failed, not yet reported by a resume.
    pub(crate) fn unlogged(&self) -> u64 {
        self.unlogged.load(Ordering::Acquire)
    }

    pub(crate) fn add_unlogged(&self, n: u64) {
        self.unlogged.fetch_add(n, Ordering::Relaxed);
    }

    pub(crate) fn is_failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }

    pub(crate) fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub(crate) fn retry_requested(&self) -> bool {
        self.retry.load(Ordering::Acquire)
    }

    pub(crate) fn take_retry(&self) -> bool {
        self.retry.swap(false, Ordering::AcqRel)
    }

    pub(crate) fn set_gone(&self) {
        self.gone.store(true, Ordering::Release);
    }

    /// Stops logging: the writer drains what was received, writes the footer and ends. Stopping resolves a
    /// failure: input flows again.
    pub(crate) fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
        if let Some(l) = &self.input_lock {
            l.store(false, Ordering::Release);
        }
        self.wake();
    }

    /// Wakes the writer after a flag change. Taking the lock first means the writer is either before its flag check
    /// (and sees the flag) or already waiting (and gets the signal): no lost wake-up.
    fn wake(&self) {
        drop(self.queue.lock().unwrap_or_else(|e| e.into_inner()));
        self.ready.notify_one();
    }
}

#[derive(Debug)]
pub enum StartError {
    Template(TemplateError),
    /// The writer thread couldn't be started.
    Spawn(std::io::Error),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::Template(e) => write!(f, "the log file name template is invalid: {e}"),
            StartError::Spawn(e) => write!(f, "couldn't start the log writer: {e}"),
        }
    }
}

impl std::error::Error for StartError {}

/// The UI side of one pane's log. Dropping it stops logging (output already received is still written, then the
/// file is closed); it never waits for the disk.
pub struct Logger {
    shared: Arc<Shared>,
}

/// Starts logging into a new file from `config` for a session called `names`. Returns at once: folders and the file
/// are created on the writer thread, which reports [`Event::Opened`] or [`Event::Failed`]. `on_event` runs on the
/// writer thread or the session's I/O thread: it must be cheap and must not block.
pub fn start(
    config: Config,
    names: Names,
    on_event: impl Fn(Event) + Send + Sync + 'static,
) -> Result<Logger, StartError> {
    let label = header_label(&names);
    let opener = file::RealOpener::new(&config.root, &config.template, names)
        .map_err(StartError::Template)?
        .with(config.if_exists, config.resume.clone());
    let config = &config;
    start_with(Box::new(opener), config, None, Arc::new(on_event), label).map_err(StartError::Spawn)
}

/// [`start`] with a format of the caller's own. The file gets exactly what `encoder` writes: no header line, no line
/// stamps, no rotation; its name ends in `extension` (in place of the template's). Once it would grow past `max_bytes` it is finished and [`Event::Full`] is reported.
pub fn start_encoded(
    config: Config,
    names: Names,
    extension: &'static str,
    encoder: Box<dyn Encoder>,
    max_bytes: u64,
    on_event: impl Fn(Event) + Send + Sync + 'static,
) -> Result<Logger, StartError> {
    let config = Config {
        format: Format::Raw,
        rotate_bytes: None,
        if_exists: IfExists::New,
        resume: None,
        ..config
    };
    let opener = file::RealOpener::new(&config.root, &config.template, names)
        .map_err(StartError::Template)?
        .ending(extension);
    let encoder = Some((encoder, max_bytes));
    let label = String::new();
    start_with(
        Box::new(opener),
        &config,
        encoder,
        Arc::new(on_event),
        label,
    )
    .map_err(StartError::Spawn)
}

/// Longest session label in a header line, in characters.
const MAX_LABEL: usize = 160;

/// `session "Core switch" · ops@sw1.example.test:22` for the header line. Only the session name, user, host and port:
/// never a credential, key path, proxy, note, local user or machine name (SESSION_LOGGING_R1 Q2). Control, line and
/// paragraph separator and bidi control characters are replaced, and the label is capped.
pub fn header_label(n: &Names) -> String {
    let mut s = format!("session \"{}\"", n.session);
    if !n.host.is_empty() {
        s.push_str(" · ");
        if !n.user.is_empty() {
            s.push_str(&n.user);
            s.push('@');
        }
        s.push_str(&n.host);
        if !n.port.is_empty() {
            s.push(':');
            s.push_str(&n.port);
        }
    }
    clean_line(&s, MAX_LABEL)
}

/// One printable line: controls, U+2028/2029 and bidi controls become U+FFFD; at most `max` characters.
pub fn clean_line(s: &str, max: usize) -> String {
    s.chars()
        .take(max)
        .map(|c| if is_unsafe_char(c) { '\u{fffd}' } else { c })
        .collect()
}

/// Characters that must never reach a saved line as they are: C0/C1 controls and DEL, line and paragraph
/// separators, and the bidi embedding/override/isolate controls (they reorder what a reader sees).
pub fn is_unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{2028}' | '\u{2029}' | '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

pub(crate) fn start_with(
    opener: Box<dyn writer::Opener>,
    config: &Config,
    encoder: Option<(Box<dyn Encoder>, u64)>,
    on_event: OnEvent,
    label: String,
) -> std::io::Result<Logger> {
    let shared = Arc::new(Shared {
        queue: Mutex::new(Queue::with_capacity()),
        ready: Condvar::new(),
        failed: AtomicBool::new(false),
        stop: AtomicBool::new(false),
        retry: AtomicBool::new(false),
        gone: AtomicBool::new(false),
        unlogged: AtomicU64::new(0),
        size: AtomicU32::new(0),
        input_lock: config.input_lock.clone(),
        on_event,
    });
    let w = writer::Writer::new(opener, config, encoder, shared.clone(), label);
    let handle = std::thread::Builder::new()
        .name("myxterm-log-write".into())
        .spawn(move || w.run())?;
    let mut reg = WRITERS.lock().unwrap_or_else(|e| e.into_inner());
    // Finished writers leave the list here (and in `flush_all`), so it stays as long as the live ones.
    reg.retain(|w| !w.handle.is_finished());
    reg.push(Registered {
        shared: Arc::downgrade(&shared),
        handle,
    });
    Ok(Logger { shared })
}

/// One writer thread: what [`flush_all`] stops and waits for.
struct Registered {
    /// Weak: the registry never keeps a logger's buffers alive (the writer thread holds them while it runs).
    shared: Weak<Shared>,
    handle: JoinHandle<()>,
}

/// Every writer thread started and not yet seen finished.
static WRITERS: Mutex<Vec<Registered>> = Mutex::new(Vec::new());

/// Stops every logger of the process and waits up to `timeout` for their writers to write what was received, the
/// footer, and flush (F-SEC-3: called when the app quits). Returns how many writers were still busy at the deadline
/// (a stalled disk); they keep running until the process ends.
pub fn flush_all(timeout: Duration) -> usize {
    let deadline = Instant::now() + timeout;
    let writers = std::mem::take(&mut *WRITERS.lock().unwrap_or_else(|e| e.into_inner()));
    for w in &writers {
        if let Some(s) = w.shared.upgrade() {
            s.request_stop();
        }
    }
    let mut busy = 0;
    for w in writers {
        if wait_until(&w.handle, deadline) {
            let _ = w.handle.join();
        } else {
            busy += 1;
        }
    }
    busy
}

/// Waits (polling, the writer may be inside a blocking write) until the thread ends or `deadline` passes.
fn wait_until(h: &JoinHandle<()>, deadline: Instant) -> bool {
    let mut delay = Duration::from_millis(1);
    loop {
        if h.is_finished() {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        std::thread::sleep(delay.min(deadline - now));
        delay = (delay * 2).min(Duration::from_millis(20));
    }
}

impl Logger {
    /// A producer for one session's output. Call again for the next session of the same pane (reconnect): taps
    /// share one queue, so everything lands in the same file in arrival order.
    pub fn tap(&self) -> Tap {
        Tap {
            shared: self.shared.clone(),
        }
    }

    /// After a failure: open a new file and continue (reported as [`Event::Resumed`], or [`Event::Failed`] again).
    pub fn retry(&self) {
        self.shared.retry.store(true, Ordering::Release);
        self.shared.wake();
    }

    pub fn is_failed(&self) -> bool {
        self.shared.is_failed()
    }

    /// The pane's width in columns: call before the first chunk and on every resize. The plain format needs it to
    /// tell a soft-wrapped row (joined into one line, like a screen copy) from a line end, and to apply a carriage
    /// return or cursor move after a wrap to the row the screen applied it to (a shell redrawing a long command
    /// line). Output received after the call uses the new width. 0 means unknown: lines are never wrapped.
    pub fn set_columns(&self, cols: u16) {
        self.set_size(cols, 0);
    }

    /// [`Logger::set_columns`] with the rows, which an [`Encoder`] may want to know.
    pub fn set_size(&self, cols: u16, rows: u16) {
        let packed = u32::from(rows) << 16 | u32::from(cols);
        self.shared.size.store(packed, Ordering::Relaxed);
    }

    /// Stops logging (same as dropping it).
    pub fn stop(self) {}

    /// Stops logging and waits up to `timeout` for the writer to write what was received, the footer, and flush.
    /// True when it finished in time. Blocks the calling thread: not for the UI thread except at quit.
    pub fn close(self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        self.shared.request_stop();
        let me = Arc::downgrade(&self.shared);
        drop(self);
        let w = {
            let mut reg = WRITERS.lock().unwrap_or_else(|e| e.into_inner());
            reg.iter()
                .position(|w| w.shared.ptr_eq(&me))
                .map(|i| reg.swap_remove(i))
        };
        let Some(w) = w else { return true };
        if wait_until(&w.handle, deadline) {
            let _ = w.handle.join();
            true
        } else {
            // Still busy: back in the list, so the quit waits for it too.
            WRITERS.lock().unwrap_or_else(|e| e.into_inner()).push(w);
            false
        }
    }
}

impl Drop for Logger {
    fn drop(&mut self) {
        self.shared.request_stop();
    }
}

/// The producer side, owned by the session's I/O thread.
pub struct Tap {
    shared: Arc<Shared>,
}

impl Tap {
    /// Queues one received chunk for the writer. Never waits for the disk; allocates only while the queue buffers
    /// grow to the size of the largest burst (bounded by [`QUEUE_CAP`]).
    pub fn observe(&mut self, bytes: &[u8]) {
        self.observe_at(bytes, SystemTime::now());
    }

    /// [`Tap::observe`] of bytes that belong to another moment than now (a recording's first screen).
    pub fn observe_at(&mut self, bytes: &[u8], at: SystemTime) {
        let s = &*self.shared;
        if bytes.is_empty() || s.stopping() {
            return;
        }
        if s.is_failed() {
            s.add_unlogged(bytes.len() as u64);
            return;
        }
        if s.gone.load(Ordering::Acquire) {
            self.lost(
                bytes.len(),
                FailureKind::Other,
                "the log writer ended unexpectedly",
            );
            return;
        }
        let mut q = s.queue.lock().unwrap_or_else(|e| e.into_inner());
        if q.data.len() + bytes.len() > QUEUE_CAP {
            drop(q);
            self.lost(
                bytes.len(),
                FailureKind::Overflow,
                "the disk didn't keep up",
            );
            return;
        }
        let was_empty = q.data.is_empty();
        let size = s.size.load(Ordering::Relaxed);
        if q.marks.len() < MAX_MARKS {
            let off = q.data.len();
            q.marks.push((off, at, (size as u16, (size >> 16) as u16)));
        }
        q.data.extend_from_slice(bytes);
        drop(q);
        if was_empty {
            s.ready.notify_one();
        }
    }

    fn lost(&self, n: usize, kind: FailureKind, detail: &str) {
        self.shared.add_unlogged(n as u64);
        self.shared.fail(Failure {
            kind,
            path: None,
            detail: detail.to_string(),
        });
    }
}

#[cfg(test)]
mod tests;
