//! Non-PTY byte backends: a [`Session`](crate::Session) driven by any bidirectional byte stream (serial port, telnet
//! socket, later an SSH channel) instead of a child process.
//!
//! Two threads per session, both owned by the session and ended by its `Drop`:
//! - the **reader** runs the (possibly slow) `connect` step, then reads into one fixed 64 KiB buffer and feeds the
//!   VT parser under the terminal lock: no allocation per byte or per chunk. A read only happens after the previous
//!   chunk is parsed, so a fast remote is throttled by parsing (backpressure) instead of filling memory;
//! - the **writer** drains a bounded input queue (keystrokes, pastes, terminal replies, resize and BREAK requests)
//!   to the stream, so a stalled device (XOFF, full socket buffer) never blocks the UI thread.
//!
//! Neither thread ever touches the UI. The UI hears about output, title changes and disconnects through the same
//! [`Notice`](crate::Notice) callback as the PTY path.

use crate::end::{EndKind, kind_of};
use crate::feed::Feeder;
use crate::links::LinkTable;
use crate::{Listener, Size};
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::Term;
use std::borrow::Cow;
use std::io::{self, ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Size of the reader's single buffer (one allocation per session).
pub const READ_BUFFER: usize = 64 * 1024;

/// Input queue depth in messages (a keystroke, a paste, a reply each count as one). When a stalled device lets it
/// fill, further input is dropped and counted ([`crate::Session::dropped_input`]) instead of blocking the UI.
pub const INPUT_QUEUE: usize = 4096;

/// Why a session ended whose stream came to its end: the other side closed it.
pub const CLOSED_BY_REMOTE: &str = "closed by the remote end";

/// The control lines of a serial port (SER-102).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PortLines {
    /// What this side set last.
    pub dtr: bool,
    /// The same; `None` while the port's flow control drives it.
    pub rts: Option<bool>,
    /// What the device sets.
    pub cts: bool,
    pub dsr: bool,
    pub dcd: bool,
    pub ri: bool,
}

/// The lines this side sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnLine {
    Dtr,
    Rts,
}

fn no_lines() -> io::Error {
    io::Error::new(ErrorKind::Unsupported, "only a serial port has these lines")
}

/// Transport-specific controls of a stream backend. Every method has a do-nothing default.
///
/// `resize` and `send_break` run on the session's writer thread (they may block briefly); `set_read_timeout` runs
/// on the reader thread; `close` runs on whichever thread ends the session (often the UI thread), so it must not
/// block: shut a socket down, set a flag.
pub trait StreamControl: Send + Sync {
    /// The terminal grid changed size (telnet NAWS). Also called once right after connecting.
    fn resize(&self, _size: Size) {}
    /// Holds the line in the BREAK state for `duration` (serial consoles: ROMMON / boot interrupt).
    fn send_break(&self, _duration: Duration) -> io::Result<()> {
        Err(io::Error::new(
            ErrorKind::Unsupported,
            "BREAK is only available on serial sessions",
        ))
    }
    /// The port's control lines now. May block briefly: not for the UI thread.
    fn lines(&self) -> io::Result<PortLines> {
        Err(no_lines())
    }
    /// Sets a line of this side. May block briefly: not for the UI thread.
    fn set_line(&self, _line: OwnLine, _on: bool) -> io::Result<()> {
        Err(no_lines())
    }
    /// Bounds the next reads (`Some`) or makes them block again (`None`). The reader uses it only while a
    /// synchronized update (DEC mode 2026) is open, so its timeout can fire on a quiet stream. Readers that already
    /// return `TimedOut` periodically can ignore it.
    fn set_read_timeout(&self, _timeout: Option<Duration>) {}
    /// The session's grid, once right after connecting: for a far end that decides the size itself.
    fn grid(&self, _grid: crate::Grid) {}
    /// The status the remote command or shell ended with, once the server said one.
    fn exit_status(&self) -> Option<u32> {
        None
    }
    /// Whether the far end may start a file transfer in the stream (ZMODEM) and name its folder (OSC 7).
    fn transfers(&self) -> bool {
        true
    }
    /// The view has room for this many cells now, after the far end took the size over ([`crate::Grid::resize`]): the
    /// grid stays as it is until the far end changes it. Comes from the view's thread, so it must not block.
    fn wanted(&self, _size: Size) {}
    /// Unblocks a pending read so the reader thread can end. Must not block.
    fn close(&self) {}
}

/// A [`StreamControl`] with no transport-specific behaviour.
pub struct NoControl;
impl StreamControl for NoControl {}

/// An open byte stream.
pub struct Stream {
    /// Bytes from the remote end. `Ok(0)` is end of stream. `TimedOut` / `WouldBlock` / `Interrupted` are treated
    /// as "no data yet"; any other error disconnects the session with that error as the reason.
    pub reader: Box<dyn Read + Send>,
    /// Bytes to the remote end (already transport-encoded by the backend, e.g. telnet IAC escaping).
    pub writer: Box<dyn Write + Send>,
    pub control: Arc<dyn StreamControl>,
    /// A dim line shown once the stream is open, e.g. "Opened /dev/cu.usbserial-1 at 9600 8N1".
    pub banner: Option<String>,
}

/// How to open a stream. `connect` runs on the session's reader thread, never on the UI thread, so it may block
/// (TCP connect with a timeout, opening a serial port).
pub struct StreamSpec {
    /// A dim line shown while `connect` runs, e.g. "Connecting to sw1.lab:23…".
    pub connecting: Option<String>,
    pub connect: Box<dyn FnOnce() -> io::Result<Stream> + Send>,
}

pub(crate) enum Out {
    Bytes(Cow<'static, [u8]>),
    /// Bytes whose sender wants to know when they left ([`Handle::sent_out`]).
    Offered(Cow<'static, [u8]>),
    /// A password, wiped once it is written.
    Secret(zeroize::Zeroizing<Vec<u8>>),
    Break(Duration),
    /// Wakes the writer so it applies a pending resize.
    Resize,
    Shutdown,
}

pub(crate) struct Shared {
    closed: AtomicBool,
    /// Until the stream ends: it may own the device (a serial port), and a Disconnected tab must not hold that.
    control: Mutex<Option<Arc<dyn StreamControl>>>,
    size: Mutex<Size>,
    resize_pending: AtomicBool,
    /// Why it ended, and how (issue #327, Fable M8). First writer wins.
    exit: Mutex<Option<(String, EndKind)>>,
    /// [`StreamControl::exit_status`], kept after the control is gone.
    status: Mutex<Option<u32>>,
    dropped: AtomicU64,
    /// [`Out::Offered`] bytes are still on their way.
    leaving: AtomicBool,
}

impl Shared {
    fn control(&self) -> std::sync::MutexGuard<'_, Option<Arc<dyn StreamControl>>> {
        self.control.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The stream is over: closes it and ends the writer, so nothing of it stays open until the tab closes (SER-103).
    fn release(&self, stop: &SyncSender<Out>) {
        self.closed.store(true, Ordering::Release);
        if let Some(c) = self.control().take() {
            *self.status.lock().unwrap_or_else(|e| e.into_inner()) = c.exit_status();
            c.close();
        }
        // A full queue has the writer awake already; it looks at `closed` before the next message.
        let _ = stop.try_send(Out::Shutdown);
    }
}

/// The control lines of a session's port, for a view that shows them. It keeps nothing open: after the session's end
/// every call fails (SER-103).
#[derive(Clone)]
pub struct Port(std::sync::Weak<Shared>);

impl Port {
    fn control(&self) -> io::Result<Arc<dyn StreamControl>> {
        let shared = self.0.upgrade();
        let open = shared.filter(|s| !s.closed.load(Ordering::Acquire));
        (open.and_then(|s| s.control().clone()))
            .ok_or_else(|| io::Error::new(ErrorKind::NotConnected, "the port is closed"))
    }

    /// See [`StreamControl::lines`].
    pub fn lines(&self) -> io::Result<PortLines> {
        self.control()?.lines()
    }

    /// See [`StreamControl::set_line`]. Whether the user may, [`crate::Session::may_switch_lines`] says.
    pub fn set(&self, line: OwnLine, on: bool) -> io::Result<()> {
        self.control()?.set_line(line, on)
    }
}

/// The session's side of a stream backend.
pub(crate) struct Handle {
    tx: SyncSender<Out>,
    shared: Arc<Shared>,
}

impl Handle {
    /// The handle of a stream that ended before it began (a replay): what is written goes nowhere.
    pub(crate) fn nowhere(size: Size) -> Handle {
        let (tx, _) = std::sync::mpsc::sync_channel(1);
        let shared = Arc::new(Shared {
            closed: AtomicBool::new(true),
            control: Mutex::new(None),
            size: Mutex::new(size),
            resize_pending: AtomicBool::new(false),
            exit: Mutex::new(None),
            status: Mutex::new(None),
            dropped: AtomicU64::new(0),
            leaving: AtomicBool::new(false),
        });
        Handle { tx, shared }
    }

    /// Whether the queue took them.
    pub(crate) fn write(&self, bytes: Cow<'static, [u8]>) -> bool {
        let n = bytes.len() as u64;
        let put = self.tx.try_send(Out::Bytes(bytes));
        if let Err(TrySendError::Full(_)) = put {
            self.shared.dropped.fetch_add(n, Ordering::Relaxed);
        }
        put.is_ok()
    }

    /// Queues `bytes` unless the last offered ones are still on their way; whether they were taken.
    pub(crate) fn offer(&self, bytes: Cow<'static, [u8]>) -> bool {
        if self.shared.leaving.swap(true, Ordering::AcqRel) {
            return false;
        }
        let taken = self.tx.try_send(Out::Offered(bytes)).is_ok();
        if !taken {
            self.shared.leaving.store(false, Ordering::Release);
        }
        taken
    }

    /// Queues a password; whether it was taken. A full queue drops it: it is never sent later.
    pub(crate) fn secret(&self, bytes: zeroize::Zeroizing<Vec<u8>>) -> bool {
        self.tx.try_send(Out::Secret(bytes)).is_ok()
    }

    pub(crate) fn sent_out(&self) -> bool {
        !self.shared.leaving.load(Ordering::Acquire)
    }

    /// The writer queue, for protocol bytes ([`crate::RawWriter`]).
    pub(crate) fn sender(&self) -> SyncSender<Out> {
        self.tx.clone()
    }

    pub(crate) fn resize(&self, size: Size) {
        *self.shared.size.lock().unwrap_or_else(|e| e.into_inner()) = size;
        self.shared.resize_pending.store(true, Ordering::Release);
        // If the queue is full the writer applies the pending size after its next message anyway.
        let _ = self.tx.try_send(Out::Resize);
    }

    pub(crate) fn wanted(&self, size: Size) {
        let control = self.shared.control().clone();
        if let Some(c) = control {
            c.wanted(size);
        }
    }

    pub(crate) fn port(&self) -> Port {
        Port(Arc::downgrade(&self.shared))
    }

    pub(crate) fn send_break(&self, duration: Duration) -> io::Result<()> {
        if self.shared.closed.load(Ordering::Acquire) {
            return Err(io::Error::new(
                ErrorKind::NotConnected,
                "the session is closed",
            ));
        }
        match self.tx.try_send(Out::Break(duration)) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(io::Error::new(
                ErrorKind::WouldBlock,
                "the device isn't accepting input (queue full)",
            )),
            Err(TrySendError::Disconnected(_)) => Err(io::Error::new(
                ErrorKind::NotConnected,
                "the session is closed",
            )),
        }
    }

    pub(crate) fn exit_reason(&self) -> Option<String> {
        self.shared
            .exit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(text, _)| text.clone())
    }

    pub(crate) fn exit_status(&self) -> Option<u32> {
        *(self.shared.status.lock()).unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn end_kind(&self) -> Option<EndKind> {
        self.shared
            .exit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(_, kind)| *kind)
    }

    pub(crate) fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    pub(crate) fn shutdown(&self) {
        self.shared.closed.store(true, Ordering::Release);
        let _ = self.tx.try_send(Out::Shutdown);
        if let Some(c) = self.shared.control().clone() {
            c.close();
        }
    }
}

/// Starts the reader thread (which connects, then starts the writer). Returns the session's handle.
/// Where received output goes besides the grid: the in-band transfer filter (first, on the raw bytes), the
/// session-log tee and the OSC 8 link table.
pub(crate) struct OutputSide {
    pub filter: crate::filter::FilterReader,
    pub tee: crate::tee::TeeReader,
    pub osc7: crate::Osc7Watcher,
    pub links: Arc<LinkTable>,
    pub times: Arc<crate::times::LineTimes>,
    pub alerts: Arc<crate::alerts::AlertSlot>,
    pub grid: crate::Grid,
}

pub(crate) fn start(
    spec: StreamSpec,
    term: Arc<FairMutex<Term<Listener>>>,
    listener: Listener,
    size: Size,
    tx: SyncSender<Out>,
    rx: Receiver<Out>,
    out: OutputSide,
) -> io::Result<Handle> {
    let shared = Arc::new(Shared {
        closed: AtomicBool::new(false),
        control: Mutex::new(None),
        size: Mutex::new(size),
        resize_pending: AtomicBool::new(true),
        exit: Mutex::new(None),
        status: Mutex::new(None),
        dropped: AtomicU64::new(0),
        leaving: AtomicBool::new(false),
    });
    let (reader_shared, stop) = (shared.clone(), tx.clone());
    std::thread::Builder::new()
        .name("myxterm-stream-read".into())
        .spawn(move || {
            // The task boundary of this session: a panic anywhere on its reader (the backend's connect or read, the
            // output tee, a status line) ends this session with a reason. No other session shares anything with
            // this thread, and none is left looking alive with nobody reading.
            let (s, l) = (reader_shared.clone(), listener.clone());
            let run = std::panic::AssertUnwindSafe(|| {
                reader(spec, term, listener, reader_shared, (&stop, rx), out);
            });
            if std::panic::catch_unwind(run).is_err() {
                s.release(&stop);
                finish(&s, &l, Some((ENGINE_ERROR.to_string(), EndKind::Failed)));
            }
        })?;
    Ok(Handle { tx, shared })
}

/// Feeds locally generated text (status lines) through the parser. CAN first aborts any escape sequence the
/// remote left half-finished, so the line can't be swallowed.
fn local_line(
    parser: &mut Feeder,
    term: &FairMutex<Term<Listener>>,
    listener: &Listener,
    style: &str,
    text: &str,
) {
    let mut t = term.lock();
    // Also forgets any half-received OSC the filter was holding.
    parser.reset_filter();
    parser.advance_raw(&mut *t, b"\x18\x1b[0m");
    parser.advance_raw(&mut *t, style.as_bytes());
    // Status text is ours, but may quote an OS error or a device name: never let it carry control characters.
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    parser.advance_raw(&mut *t, clean.as_bytes());
    parser.advance_raw(&mut *t, b"\x1b[0m\r\n");
    drop(t);
    listener.send_event(Event::Wakeup);
}

/// The exit reason of a session whose own I/O thread panicked (a bug in MyXterm, not the remote end).
pub(crate) const ENGINE_ERROR: &str = "terminal engine error (this session's I/O task stopped)";

fn finish(shared: &Shared, listener: &Listener, reason: Option<(String, EndKind)>) {
    if let Some(r) = reason {
        let mut slot = shared.exit.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(r);
        }
    }
    shared.closed.store(true, Ordering::Release);
    listener.send_event(Event::Exit);
}

fn reader(
    spec: StreamSpec,
    term: Arc<FairMutex<Term<Listener>>>,
    listener: Listener,
    shared: Arc<Shared>,
    (stop, rx): (&SyncSender<Out>, Receiver<Out>),
    out: OutputSide,
) {
    let OutputSide {
        mut filter,
        mut tee,
        mut osc7,
        links,
        times,
        alerts,
        grid,
    } = out;
    // Filter + parser + OSC 133 marks (TERM-008, TERM-010).
    let mut parser = Feeder::new(links).with_times(times).with_alerts(alerts);
    if let Some(msg) = &spec.connecting {
        local_line(&mut parser, &term, &listener, "\x1b[2m", msg);
    }
    let stream = match (spec.connect)() {
        Ok(s) => s,
        Err(e) => {
            if !shared.closed.load(Ordering::Acquire) {
                local_line(
                    &mut parser,
                    &term,
                    &listener,
                    "\x1b[33m",
                    &format!("Couldn't connect: {e}"),
                );
            }
            finish(&shared, &listener, Some((e.to_string(), kind_of(&e))));
            return;
        }
    };
    let Stream {
        mut reader,
        writer,
        control,
        banner,
    } = stream;
    *shared.control() = Some(control.clone());
    if shared.closed.load(Ordering::Acquire) {
        // The tab was closed while connecting.
        control.close();
        return;
    }
    control.grid(grid);
    if let Some(b) = &banner {
        local_line(&mut parser, &term, &listener, "\x1b[2m", b);
    }
    {
        let (s, c, l) = (shared.clone(), control.clone(), listener.clone());
        let spawned = std::thread::Builder::new()
            .name("myxterm-stream-write".into())
            .spawn(move || {
                // Same boundary for the writer: a panic in the backend's write closes this stream, and the reader
                // reports the disconnect with this reason.
                let (s2, c2, l2) = (s.clone(), c.clone(), l.clone());
                let run = std::panic::AssertUnwindSafe(|| write_loop(writer, rx, c, s, l));
                if std::panic::catch_unwind(run).is_err() {
                    {
                        let mut slot = s2.exit.lock().unwrap_or_else(|e| e.into_inner());
                        if slot.is_none() {
                            *slot = Some((ENGINE_ERROR.to_string(), EndKind::Failed));
                        }
                    }
                    c2.close();
                    l2.send_event(Event::Wakeup);
                }
            });
        if let Err(e) = spawned {
            control.close();
            finish(&shared, &listener, Some((e.to_string(), EndKind::Failed)));
            return;
        }
    }

    let mut buf = vec![0u8; READ_BUFFER];
    let mut timeout_set = false;
    let transfers = control.transfers();
    let reason = loop {
        if shared.closed.load(Ordering::Acquire) {
            break None;
        }
        match reader.read(&mut buf) {
            Ok(0) => break Some((CLOSED_BY_REMOTE.to_string(), EndKind::Unknown)),
            Ok(n) => {
                // An in-band transfer (ZMODEM) takes its bytes out first, before the OSC filter or the parser sees
                // anything; the output tee (session logging) sees exactly what the parser gets, before it.
                let keep = if transfers {
                    filter.filter(&mut buf[..n])
                } else {
                    n
                };
                if keep > 0 {
                    tee.observe(&buf[..keep]);
                    if transfers {
                        osc7.observe(&buf[..keep]);
                    }
                    let mut t = term.lock();
                    // A bug in the feeder ends this session with a reason instead of a silently dead tab (R2 S7).
                    let fed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        parser.feed(&mut *t, &buf[..keep]);
                    }));
                    drop(t);
                    if fed.is_err() {
                        break Some((
                            "terminal engine error (output parser)".to_string(),
                            EndKind::Failed,
                        ));
                    }
                    // Unless every byte went into an open synchronized update, the screen changed.
                    if parser.sync_bytes_count() < keep {
                        listener.send_event(Event::Wakeup);
                    }
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                ) => {}
            Err(e) => break Some((e.to_string(), kind_of(&e))),
        }
        // DEC 2026 synchronized update: flush it when its timeout passes even if the stream goes quiet.
        match parser.sync_deadline() {
            Some(deadline) => {
                let now = Instant::now();
                if now >= deadline {
                    parser.flush_sync(&mut *term.lock(), true);
                    listener.send_event(Event::Wakeup);
                    if timeout_set {
                        control.set_read_timeout(None);
                        timeout_set = false;
                    }
                } else {
                    control.set_read_timeout(Some(deadline - now));
                    timeout_set = true;
                }
            }
            None if timeout_set => {
                control.set_read_timeout(None);
                timeout_set = false;
            }
            None => {}
        }
    };
    let ours = shared.closed.load(Ordering::Acquire);
    shared.closed.store(true, Ordering::Release);
    shared.release(stop);
    drop((control, reader));
    if !ours {
        // A write failure recorded by the writer explains the disconnect better than the reader's view of it.
        let earlier = shared
            .exit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        // The kind comes from whichever side could tell; the writer's failure is usually unclassified.
        let (text, kind) = match (earlier, reason) {
            (Some((t, EndKind::Unknown)), Some((_, k))) => (t, k),
            (Some(e), _) => e,
            (None, Some(r)) => r,
            (None, None) => ("closed".into(), EndKind::Unknown),
        };
        local_line(
            &mut parser,
            &term,
            &listener,
            "\x1b[33m",
            &format!("Disconnected: {text}"),
        );
        // The writer's text may already be in the slot (first writer wins): put the decided kind there.
        *shared.exit.lock().unwrap_or_else(|e| e.into_inner()) = Some((text.clone(), kind));
        finish(&shared, &listener, Some((text, kind)));
    } else {
        // Closed from this side: no reason, as before (the app knows it closed it; `end_kind` stays `None`).
        finish(&shared, &listener, None);
    }
}

fn write_loop(
    mut writer: Box<dyn Write + Send>,
    rx: Receiver<Out>,
    control: Arc<dyn StreamControl>,
    shared: Arc<Shared>,
    listener: Listener,
) {
    let apply_resize = |control: &Arc<dyn StreamControl>| {
        if shared.resize_pending.swap(false, Ordering::AcqRel) {
            let size = *shared.size.lock().unwrap_or_else(|e| e.into_inner());
            control.resize(size);
        }
    };
    // The initial size (telnet NAWS) goes out right after connecting.
    apply_resize(&control);
    while let Ok(msg) = rx.recv() {
        if shared.closed.load(Ordering::Acquire) {
            break;
        }
        let result = match msg {
            Out::Bytes(b) => writer.write_all(&b).and_then(|()| writer.flush()),
            Out::Offered(b) => {
                let done = writer.write_all(&b).and_then(|()| writer.flush());
                shared.leaving.store(false, Ordering::Release);
                done
            }
            Out::Secret(b) => writer.write_all(&b).and_then(|()| writer.flush()),
            Out::Break(d) => {
                // A failed BREAK doesn't end the session: if the port is gone, the reader reports it.
                let _ = control.send_break(d);
                Ok(())
            }
            Out::Resize => Ok(()),
            Out::Shutdown => break,
        };
        if let Err(e) = result {
            {
                let mut slot = shared.exit.lock().unwrap_or_else(|e| e.into_inner());
                if slot.is_none() {
                    *slot = Some((format!("write failed: {e}"), kind_of(&e)));
                }
            }
            // Unblocks the reader, which reports the disconnect.
            control.close();
            listener.send_event(Event::Wakeup);
            break;
        }
        apply_resize(&control);
    }
}

#[cfg(test)]
mod tests {
    use crate::end::EndKind;
    use crate::{Notice, Palette, Session, Size, Stream, StreamControl, StreamSpec};
    use std::io::{self, Read, Write};
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// A reader fed from a channel: blocks until bytes arrive, `Ok(0)` once the sender is gone.
    struct ChanReader {
        rx: mpsc::Receiver<Vec<u8>>,
        pending: Vec<u8>,
    }

    impl Read for ChanReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.pending.is_empty() {
                match self.rx.recv() {
                    Ok(b) => self.pending = b,
                    Err(_) => return Ok(0),
                }
            }
            let n = self.pending.len().min(buf.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            Ok(n)
        }
    }

    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);

    impl Write for Sink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("sink").extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct Recorder {
        sizes: Mutex<Vec<(u16, u16)>>,
        breaks: Mutex<Vec<Duration>>,
        closed: Mutex<bool>,
    }

    impl StreamControl for Recorder {
        fn resize(&self, size: Size) {
            self.sizes
                .lock()
                .expect("sizes")
                .push((size.cols, size.rows));
        }
        fn send_break(&self, d: Duration) -> io::Result<()> {
            self.breaks.lock().expect("breaks").push(d);
            Ok(())
        }
        fn close(&self) {
            *self.closed.lock().expect("closed") = true;
        }
    }

    fn size(cols: u16, rows: u16) -> Size {
        Size {
            cols,
            rows,
            cell_width: 8,
            cell_height: 16,
        }
    }

    fn wait(what: &str, mut ok: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }

    fn screen(s: &Session) -> String {
        s.snapshot(&Palette::default())
            .lines
            .iter()
            .map(|l| l.text.trim_end().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn wait_exit(notices: &mpsc::Receiver<Notice>) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(Notice::Exited) = notices.recv_timeout(Duration::from_millis(100)) {
                return true;
            }
        }
        false
    }

    struct Rig {
        session: Session,
        feed: Option<mpsc::Sender<Vec<u8>>>,
        sink: Sink,
        control: Arc<Recorder>,
        notices: mpsc::Receiver<Notice>,
    }

    fn rig() -> Rig {
        let (feed, rx) = mpsc::channel();
        let sink = Sink::default();
        let control = Arc::new(Recorder::default());
        let (ntx, notices) = mpsc::channel();
        let (sink2, control2) = (sink.clone(), control.clone());
        let spec = StreamSpec {
            connecting: Some("Connecting to test…".into()),
            connect: Box::new(move || {
                Ok(Stream {
                    reader: Box::new(ChanReader {
                        rx,
                        pending: Vec::new(),
                    }),
                    writer: Box::new(sink2),
                    control: control2,
                    banner: Some("Connected.".into()),
                })
            }),
        };
        let session = Session::spawn_stream(spec, size(80, 24), move |n| {
            let _ = ntx.send(n);
        })
        .expect("spawn_stream");
        Rig {
            session,
            feed: Some(feed),
            sink,
            control,
            notices,
        }
    }

    impl Rig {
        fn feed(&self, bytes: &[u8]) {
            self.feed
                .as_ref()
                .expect("feed")
                .send(bytes.to_vec())
                .expect("send");
        }
    }

    /// ROOT_PASSWORD_R2, B1: whether the echo is found in the bytes or only on the screen, neither the log nor the screen
    /// has the password afterwards.
    #[test]
    fn an_echoed_password_is_in_neither_the_log_nor_the_screen() {
        for (echo, shown) in [
            (&b"hunter22\r\n"[..], crate::Shown::Blanked),
            (b"hunter2\x08\x08r22\r\n", crate::Shown::Blanked),
            (b"\r\n", crate::Shown::No),
        ] {
            let r = rig();
            let log = Arc::new(Mutex::new(Vec::new()));
            let l = log.clone();
            r.session
                .set_output_sink(Some(Box::new(move |b: &[u8]| {
                    l.lock().expect("log").extend_from_slice(b)
                })))
                .expect("sink");
            r.feed(b"Password: ");
            wait("question", || screen(&r.session).contains("Password:"));
            assert!((r.session).write_secret(b"hunter22", Some(Duration::from_secs(60))));
            r.feed(echo);
            r.feed(b"root# ");
            wait("prompt", || screen(&r.session).contains("root#"));
            assert_eq!(r.session.secret_shown(), shown);
            r.feed(b"the end");
            wait("end", || screen(&r.session).contains("the end"));
            let text = String::from_utf8_lossy(&log.lock().expect("log")).into_owned();
            for t in [&text, &screen(&r.session)] {
                assert!(!t.contains("r22") && !t.contains("hunt"), "{t:?}");
            }
            assert_eq!(text.contains("[not logged]"), shown != crate::Shown::No);
            assert!(text.ends_with("the end"), "{text:?}");
        }
    }

    /// BUG-240: a shell behind a stream (SSH, Telnet) reports its folder like a local one, also in two reads, and
    /// nothing of the report is printed.
    #[test]
    fn a_folder_report_of_a_remote_shell_becomes_a_cwd_notice() {
        let r = rig();
        r.feed(b"\x1b]7;file://h/a/../b\x07\x1b]7;file://Web1/srv/my%20");
        r.feed(b"dir\x1b\\after-osc7");
        let end = Instant::now() + Duration::from_secs(10);
        let mut got = None;
        while got.is_none() && Instant::now() < end {
            if let Ok(Notice::Cwd) = r.notices.recv_timeout(Duration::from_millis(200)) {
                got = r.session.take_cwd();
            }
        }
        let got = got.expect("a report");
        assert_eq!((&*got.host, &*got.path), ("web1", "/srv/my dir"));
        let end = Instant::now() + Duration::from_secs(10);
        let shown = |s: &str| {
            let snap = r.session.snapshot(&Palette::default());
            snap.lines.iter().any(|l| l.text.contains(s))
        };
        while !shown("after-osc7") && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(shown("after-osc7") && !shown("file://"));
    }

    /// TERM-014: the tee gets exactly the received bytes (not the locally drawn status lines), and while the input
    /// lock is set nothing reaches the stream.
    #[test]
    fn the_output_tee_sees_received_bytes_only_and_the_input_lock_drops_writes() {
        let r = rig();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        r.session
            .set_output_sink(Some(Box::new(move |b: &[u8]| {
                s2.lock().expect("seen").extend_from_slice(b)
            })))
            .expect("streams can be observed");
        assert!(r.session.can_observe_output());
        r.feed(b"\x1b[31mremote\x1b[0m\r\n");
        wait("tee", || seen.lock().expect("seen").ends_with(b"\r\n"));
        assert_eq!(&*seen.lock().expect("seen"), b"\x1b[31mremote\x1b[0m\r\n");

        let lock = r.session.input_lock();
        lock.store(true, std::sync::atomic::Ordering::Release);
        assert!(!r.session.write(b"typed-while-locked".to_vec()));
        assert!(!r.session.paste("pasted-while-locked"));
        std::thread::sleep(Duration::from_millis(100));
        lock.store(false, std::sync::atomic::Ordering::Release);
        assert!(r.session.write(b"after-unlock".to_vec()));
        wait("write", || {
            String::from_utf8_lossy(&r.sink.0.lock().expect("sink")).contains("after-unlock")
        });
        let sent = String::from_utf8_lossy(&r.sink.0.lock().expect("sink")).into_owned();
        assert!(!sent.contains("while-locked"), "{sent}");

        // Removing the observer: later output isn't passed on.
        r.session.set_output_sink(None).expect("remove");
        r.feed(b"later\r\n");
        wait("text", || screen(&r.session).contains("later"));
        assert!(!String::from_utf8_lossy(&seen.lock().expect("seen")).contains("later"));
    }

    /// SAFE-002: nothing of ours reaches the stream while the pane is watch only, and the terminal still answers.
    #[test]
    fn watch_only_closes_every_way_out_but_the_terminals_own_replies() {
        let r = rig();
        let sent = || String::from_utf8_lossy(&r.sink.0.lock().expect("sink")).into_owned();
        let running = r.session.raw_writer();
        r.session.set_watch_only(true);
        assert!(r.session.input_dropped());
        r.session.write(b"typed".to_vec());
        r.session.paste("pasted");
        assert!(!r.session.offer(b"offered".to_vec()));
        assert!(r.session.send_break(Duration::from_millis(1)).is_err());
        assert!(r.session.raw_writer().send(b"started".to_vec()).is_err());
        running.send(b"(end)".to_vec()).expect("it ends in order");
        r.feed(b"\x1b[6n");
        wait("the reply", || sent().contains("\x1b["));
        assert!(sent().starts_with("(end)\x1b["), "{:?}", sent());
        r.session.set_watch_only(false);
        r.session.write(b"typed".to_vec());
        wait("typing", || sent().ends_with("typed"));
    }

    #[test]
    fn bytes_in_become_grid_text() {
        let r = rig();
        r.feed(b"hello \x1b[31mred\x1b[0m world\r\nsecond line");
        wait("text", || screen(&r.session).contains("second line"));
        let text = screen(&r.session);
        assert!(text.contains("Connecting to test…"), "{text}");
        assert!(text.contains("Connected."), "{text}");
        assert!(text.contains("hello red world"), "{text}");
        let p = Palette::default();
        let snap = r.session.snapshot(&p);
        let line = snap
            .lines
            .iter()
            .find(|l| l.text.contains("hello red"))
            .expect("line");
        assert!(line.runs.iter().any(|run| run.fg == p.ansi[1]), "red run");
        assert!(r.session.is_stream());
        let mut damage = false;
        while let Ok(n) = r.notices.try_recv() {
            damage |= n == Notice::Damage;
        }
        assert!(damage, "damage was reported for the redraw");
    }

    #[test]
    fn a_chunk_split_inside_an_escape_sequence_still_parses() {
        let r = rig();
        r.feed(b"a\x1b[3");
        r.feed(b"2mGREEN\x1b[0m end");
        wait("text", || screen(&r.session).contains("aGREEN end"));
    }

    #[test]
    fn input_resize_replies_and_break_reach_the_backend() {
        let mut r = rig();
        // The writer reports the initial size once connected (telnet sends NAWS from this).
        wait("initial size", || {
            !r.control.sizes.lock().expect("sizes").is_empty()
        });
        assert_eq!(r.control.sizes.lock().expect("sizes")[0], (80, 24));

        r.session.write(b"show version\r".to_vec());
        wait("input", || {
            r.sink.0.lock().expect("sink").ends_with(b"show version\r")
        });

        r.session.resize(size(132, 50));
        wait("resize", || {
            r.control.sizes.lock().expect("sizes").last() == Some(&(132, 50))
        });
        let snap = r.session.snapshot(&Palette::default());
        assert_eq!((snap.cols, snap.rows), (132, 50), "the grid follows");

        // A cursor-position query is answered through the stream (terminal replies reach the device).
        r.sink.0.lock().expect("sink").clear();
        r.feed(b"\x1b[6n");
        wait("DSR reply", || {
            let out = r.sink.0.lock().expect("sink").clone();
            out.starts_with(b"\x1b[") && out.ends_with(b"R")
        });

        r.session
            .send_break(Duration::from_millis(250))
            .expect("queued");
        wait("break", || {
            r.control.breaks.lock().expect("breaks").as_slice() == [Duration::from_millis(250)]
        });
    }

    #[test]
    fn end_of_stream_is_a_clean_disconnect() {
        let mut r = rig();
        r.feed(b"bye");
        wait("text", || screen(&r.session).contains("bye"));
        drop(r.feed.take());
        assert!(wait_exit(&r.notices), "Exited notice");
        assert_eq!(
            r.session.exit_reason().as_deref(),
            Some("closed by the remote end")
        );
        assert_eq!(
            r.session.end_kind(),
            Some(EndKind::Unknown),
            "a bare end of stream is not \"lost\" (issue #327, Fable M8)"
        );
        wait("disconnect line", || {
            screen(&r.session).contains("Disconnected: closed by the remote end")
        });
        assert!(*r.control.closed.lock().expect("closed"));
        // SER-103: reader, writer and control are gone although the tab is still open.
        wait("everything released", || {
            Arc::strong_count(&r.control) == 1 && Arc::strong_count(&r.sink.0) == 1
        });
        // Writing after the end is a no-op, not a panic.
        r.session.write(b"ignored".to_vec());
        assert!(r.session.send_break(Duration::from_millis(10)).is_err());
    }

    /// Issue #327, Fable M8: the backend's classified end reaches the session; the text is unchanged.
    #[test]
    fn a_classified_end_keeps_its_kind() {
        struct Lost;
        impl Read for Lost {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(crate::end::ended(
                    EndKind::Lost,
                    "connection lost: keepalive timeout",
                ))
            }
        }
        let (ntx, notices) = mpsc::channel();
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(|| {
                Ok(Stream {
                    reader: Box::new(Lost),
                    writer: Box::new(Sink::default()),
                    control: Arc::new(Recorder::default()),
                    banner: None,
                })
            }),
        };
        let s = Session::spawn_stream(spec, size(80, 24), move |n| {
            let _ = ntx.send(n);
        })
        .expect("spawn_stream");
        assert!(wait_exit(&notices));
        assert_eq!(s.end_kind(), Some(EndKind::Lost));
        assert_eq!(
            s.exit_reason().as_deref(),
            Some("connection lost: keepalive timeout")
        );
        // A connect error that says nothing is unknown, never lost.
        let (ntx, notices) = mpsc::channel();
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(|| Err(io::Error::other("no route to host"))),
        };
        let s = Session::spawn_stream(spec, size(80, 24), move |n| {
            let _ = ntx.send(n);
        })
        .expect("spawn_stream");
        assert!(wait_exit(&notices));
        assert_eq!(s.end_kind(), Some(EndKind::Unknown));
    }

    #[test]
    fn a_failed_connect_is_shown_and_reported() {
        let (ntx, notices) = mpsc::channel();
        let spec = StreamSpec {
            connecting: Some("Opening /dev/cu.nothing…".into()),
            connect: Box::new(|| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "permission denied\x1b[2J",
                ))
            }),
        };
        let s = Session::spawn_stream(spec, size(80, 24), move |n| {
            let _ = ntx.send(n);
        })
        .expect("spawn_stream");
        assert!(wait_exit(&notices));
        assert!(
            s.exit_reason()
                .expect("reason")
                .contains("permission denied")
        );
        wait("error line", || {
            screen(&s).contains("Couldn't connect: permission denied[2J")
        });
        // Control characters in the error never reach the parser (the screen wasn't cleared).
        assert!(screen(&s).contains("Opening /dev/cu.nothing…"));
    }

    #[test]
    fn dropping_the_session_closes_the_backend() {
        let r = rig();
        wait("connected", || screen(&r.session).contains("Connected."));
        let control = r.control.clone();
        drop(r.session);
        wait("close", || *control.closed.lock().expect("closed"));
    }

    #[test]
    fn a_stalled_device_drops_input_instead_of_blocking() {
        struct Stalled;
        impl Write for Stalled {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                std::thread::sleep(Duration::from_secs(3600));
                Ok(0)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let (_feed, rx) = mpsc::channel::<Vec<u8>>();
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                Ok(Stream {
                    reader: Box::new(ChanReader {
                        rx,
                        pending: Vec::new(),
                    }),
                    writer: Box::new(Stalled),
                    control: Arc::new(crate::NoControl),
                    banner: None,
                })
            }),
        };
        let s = Session::spawn_stream(spec, size(80, 24), |_| {}).expect("spawn_stream");
        let t = Instant::now();
        for _ in 0..(crate::INPUT_QUEUE + 100) {
            s.write(&b"x"[..]);
        }
        assert!(t.elapsed() < Duration::from_secs(2), "write never blocks");
        assert!(s.dropped_input() > 0, "overflow is counted");
        // A paced paste is told so instead: nothing it offers is lost unnoticed.
        assert!(!s.offer(b"line\r".to_vec()));
        // The stalled writer thread sleeps past the test; the test process ends with it.
        std::mem::forget(s);
    }
}
