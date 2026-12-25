//! Edge-triggered, bounded notices (TERM-002): however many chunks of output, titles, bells or clipboard writes a
//! remote program sends, the UI gets at most one notice of each kind until it takes it; a drawn tab gets at most one
//! output notice per frame; nothing on the path grows with the flood (counting allocator); the exit is never lost.
//!
//! `measure` (ignored) prints the numbers quoted in the changelog:
//! `cargo test --profile fast -p myxterm-terminal --test notice_flood -- --ignored --nocapture`.

use myxterm_terminal::alerts::{Alert, Quiet};
use myxterm_terminal::{
    MAX_TITLE_CHARS, NoControl, Notice, NoticeInbox, Palette, Session, Size, Stream, StreamSpec,
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

struct Counting;

/// Bytes allocated and not freed, and allocations made, by every thread of this test program.
static LIVE: AtomicIsize = AtomicIsize::new(0);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: forwarded to the system allocator with the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        LIVE.fetch_add(new as isize - layout.size() as isize, Ordering::Relaxed);
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: forwarded to the system allocator.
        unsafe { System.realloc(ptr, layout, new) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// The allocator counts every thread: one test at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner())
}

fn live() -> isize {
    LIVE.load(Ordering::Relaxed)
}

#[derive(Default)]
struct Progress {
    /// (bytes handed to the parser, bytes certainly parsed)
    state: Mutex<(u64, u64)>,
    cond: Condvar,
}

/// One `read` per chunk sent, like a socket delivering packets. Chunks are static: feeding allocates nothing.
struct MemReader {
    rx: Receiver<&'static [u8]>,
    buf: &'static [u8],
    pos: usize,
    progress: Arc<Progress>,
}

impl Read for MemReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.buf.len() {
            {
                let mut s = self.progress.state.lock().unwrap();
                s.1 = s.0;
                self.progress.cond.notify_all();
            }
            match self.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(b) => {
                    self.buf = b;
                    self.pos = 0;
                }
                Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
                Err(RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        self.progress.state.lock().unwrap().0 += n as u64;
        Ok(n)
    }
}

/// Notices the session sent, per kind (in [`Notice::ALL`] order).
#[derive(Default)]
struct Counts([AtomicUsize; Notice::ALL.len()]);

impl Counts {
    fn slot(&self, n: Notice) -> &AtomicUsize {
        let i = Notice::ALL.iter().position(|k| *k == n).expect("kind");
        &self.0[i]
    }

    fn get(&self, n: Notice) -> usize {
        self.slot(n).load(Ordering::SeqCst)
    }

    fn total(&self) -> usize {
        self.0.iter().map(|c| c.load(Ordering::SeqCst)).sum()
    }

    fn reset(&self) {
        for c in &self.0 {
            c.store(0, Ordering::SeqCst);
        }
    }
}

/// A real stream [`Session`] fed from memory and wired like the desktop: its callback posts into a [`NoticeInbox`].
/// `settle` returns once everything sent is parsed (the stream reader parses a chunk completely, and lets go of the
/// terminal lock, before it reads again).
struct Mem {
    session: Arc<Session>,
    tx: Option<SyncSender<&'static [u8]>>,
    sent: u64,
    progress: Arc<Progress>,
    counts: Arc<Counts>,
    inbox: Arc<NoticeInbox>,
}

impl Mem {
    fn open() -> Mem {
        let (tx, rx) = sync_channel(256);
        let progress = Arc::new(Progress::default());
        let reader = MemReader {
            rx,
            buf: &[],
            pos: 0,
            progress: progress.clone(),
        };
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                Ok(Stream {
                    reader: Box::new(reader),
                    writer: Box::new(io::sink()),
                    control: Arc::new(NoControl),
                    banner: None,
                })
            }),
        };
        let size = Size {
            cols: 120,
            rows: 40,
            cell_width: 8,
            cell_height: 16,
        };
        let counts = Arc::new(Counts::default());
        let inbox = Arc::new(NoticeInbox::default());
        let (c, i) = (counts.clone(), inbox.clone());
        let session = Session::spawn_stream(spec, size, move |n| {
            c.slot(n).fetch_add(1, Ordering::SeqCst);
            i.post(n);
        })
        .expect("stream session");
        Mem {
            session: Arc::new(session),
            tx: Some(tx),
            sent: 0,
            progress,
            counts,
            inbox,
        }
    }

    fn send(&mut self, chunk: &'static [u8]) {
        self.sent += chunk.len() as u64;
        self.tx.as_ref().expect("open").send(chunk).expect("reader");
    }

    /// Waits until everything sent is parsed.
    fn settle(&self) {
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut s = self.progress.state.lock().unwrap();
        while s.1 < self.sent {
            assert!(Instant::now() < deadline, "parser timed out");
            s = self
                .progress
                .cond
                .wait_timeout(s, Duration::from_millis(50))
                .unwrap()
                .0;
        }
    }

    fn write(&mut self, bytes: &[u8]) {
        self.send(leak(bytes.to_vec()));
        self.settle();
    }

    /// Takes everything the UI would take, and forgets the counts so far.
    fn take_all(&self) {
        self.inbox.take();
        self.session.take_damage();
        self.session.take_title();
        self.session.take_bell();
        self.session.take_clipboard_request();
        self.session.alerts().take();
        self.counts.reset();
    }
}

fn leak(v: Vec<u8>) -> &'static [u8] {
    Box::leak(v.into_boxed_slice())
}

fn b64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        let pick = |shift: u32| T[(n >> shift) as usize & 63] as char;
        out.push(pick(18));
        out.push(pick(12));
        out.push(if c.len() > 1 { pick(6) } else { '=' });
        out.push(if c.len() > 2 { pick(0) } else { '=' });
    }
    out
}

/// What `yes` prints, as a PTY delivers it: 4 KiB of "y" lines.
fn yes_chunk() -> &'static [u8] {
    leak(b"y\r\n".repeat(4096 / 3))
}

/// A short chunk of the same: notices are counted per chunk, whatever its size, and the tests stay quick.
fn small_chunk() -> &'static [u8] {
    leak(b"y\r\n".repeat(16))
}

/// 100 window titles (OSC 2), each followed by a BEL and, with `clipboard`, an OSC 52 clipboard write ("clip NNN").
fn title_chunk(clipboard: bool) -> &'static [u8] {
    let mut v = Vec::new();
    for i in 0..100 {
        v.extend_from_slice(format!("\x1b]2;build {i:03} of 100 on host\x07\x07").as_bytes());
        v.extend_from_slice(format!("\x1b]9;step {i:03}\x07").as_bytes());
        if clipboard {
            let clip = b64(format!("clip {i:03}").as_bytes());
            v.extend_from_slice(format!("\x1b]52;c;{clip}\x07").as_bytes());
        }
    }
    leak(v)
}

/// Fills the scrollback and brings every buffer to its working size.
fn warm(m: &mut Mem, chunk: &'static [u8]) {
    let yes = yes_chunk();
    for _ in 0..64 {
        m.send(yes);
        m.send(chunk);
    }
    m.settle();
    m.take_all();
}

const CHUNKS: usize = 10_000;

/// Heap growth allowed over a flood that nobody drains. A queue grows far past it (measured before the notices were
/// edge-triggered: 528 KB for 16 384 chunks, 8.9 MB for 100 000 titles and bells); the path now holds a few hundred
/// bytes, and the allowance leaves room for what a platform's runtime allocates on the side.
const HELD_MAX: isize = 16 * 1024;

/// A tab nobody draws: 10 000 chunks of output are one notice, and the path holds no memory for them.
#[test]
fn output_into_a_tab_that_is_not_drawn_is_one_notice_and_no_memory() {
    let _alone = alone();
    let mut m = Mem::open();
    let chunk = small_chunk();
    warm(&mut m, chunk);
    let before = live();
    for _ in 0..CHUNKS {
        m.send(chunk);
    }
    m.settle();
    let grown = live() - before;
    assert_eq!(
        m.counts.get(Notice::Damage),
        1,
        "one notice for {CHUNKS} chunks"
    );
    assert_eq!(m.counts.total(), 1);
    assert!(
        grown <= HELD_MAX,
        "{grown} bytes held after {CHUNKS} chunks"
    );
    assert!(m.inbox.take().contains(Notice::Damage));
    assert!(m.session.take_damage(), "pending until taken");
    assert!(!m.session.take_damage(), "taken once");
    // Taken: the next burst is announced again, once.
    for _ in 0..CHUNKS {
        m.send(chunk);
    }
    m.settle();
    assert_eq!(m.counts.get(Notice::Damage), 2);
}

/// A drawn tab: a "UI" that takes the damage and reads the screen every 2 ms gets at most one notice per frame.
#[test]
fn a_drawn_tab_gets_at_most_one_output_notice_per_frame() {
    let _alone = alone();
    let mut m = Mem::open();
    let chunk = small_chunk();
    warm(&mut m, chunk);
    let stop = Arc::new(AtomicBool::new(false));
    let frames = Arc::new(AtomicUsize::new(0));
    let ui = {
        let (session, stop, frames) = (m.session.clone(), stop.clone(), frames.clone());
        std::thread::spawn(move || {
            let p = Palette::default();
            while !stop.load(Ordering::SeqCst) {
                // Count the frame before taking: a notice raised right after the take belongs to it.
                frames.fetch_add(1, Ordering::SeqCst);
                session.take_damage();
                let _ = session.snapshot(&p);
                std::thread::sleep(Duration::from_millis(2));
            }
        })
    };
    for _ in 0..CHUNKS {
        m.send(chunk);
    }
    m.settle();
    stop.store(true, Ordering::SeqCst);
    ui.join().expect("ui");
    let damage = m.counts.get(Notice::Damage);
    let frames = frames.load(Ordering::SeqCst);
    assert!(damage >= 1);
    assert!(damage <= frames + 1, "{damage} notices for {frames} frames");
    assert_eq!(m.counts.total(), damage, "nothing but output notices");
}

/// Floods of titles, bells and clipboard writes: one notice each, the latest value kept, the title capped, and no
/// memory held for the rest.
#[test]
fn title_bell_and_clipboard_floods_are_one_notice_each_and_no_memory() {
    let _alone = alone();
    let mut m = Mem::open();
    let chunk = title_chunk(true);
    warm(&mut m, chunk);
    // The slots hold one title and one clipboard request from here on, as they will after the flood.
    m.send(chunk);
    m.settle();
    m.counts.reset();
    let before = live();
    for _ in 0..1000 {
        m.send(chunk);
    }
    m.settle();
    let grown = live() - before;
    assert_eq!(
        m.counts.total(),
        0,
        "nothing was taken: nothing new is sent"
    );
    assert!(grown <= HELD_MAX, "{grown} bytes held after the flood");
    let got = m.inbox.take();
    for n in [
        Notice::Title,
        Notice::Bell,
        Notice::Clipboard,
        Notice::Damage,
        Notice::Alert,
    ] {
        assert!(got.contains(n), "{n:?} is pending");
    }
    assert_eq!(
        m.session.take_title().as_deref(),
        Some("build 099 of 100 on host"),
        "the latest title"
    );
    assert_eq!(m.session.take_title(), None, "latest only");
    assert!(m.session.take_bell());
    assert!(!m.session.take_bell());
    let step = |i: &str| {
        Some(Alert::Message {
            title: String::new(),
            body: format!("step {i}"),
        })
    };
    assert_eq!(m.session.alerts().take(), [step("099"), None], "the latest");
    assert_eq!(m.session.alerts().take(), [None, None]);
    let clip = m
        .session
        .take_clipboard_request()
        .expect("clipboard request");
    assert_eq!(clip.text, "clip 099", "the latest clipboard write");
    assert!(m.session.take_clipboard_request().is_none());
    // Taken: the next ones are announced again, once each; a long title is cut.
    let long = format!("\x1b]2;{}\x07\x07", "é".repeat(MAX_TITLE_CHARS * 4));
    m.write(long.as_bytes());
    m.write(long.as_bytes());
    assert_eq!(m.counts.get(Notice::Title), 1);
    assert_eq!(m.counts.get(Notice::Bell), 1);
    let title = m.session.take_title().expect("title");
    assert_eq!(title.chars().count(), MAX_TITLE_CHARS);
}

/// The clipboard request has its own notice (output before it is still pending) and carries its arrival time.
#[test]
fn a_clipboard_write_is_announced_on_its_own_with_its_time() {
    let _alone = alone();
    let mut m = Mem::open();
    m.write(b"output nobody drew");
    assert_eq!(m.counts.get(Notice::Damage), 1);
    let before = Instant::now();
    m.write(b"\x1b]52;c;aGVsbG8=\x07");
    let after = Instant::now();
    assert_eq!(m.counts.get(Notice::Clipboard), 1);
    assert!(m.inbox.take().contains(Notice::Clipboard));
    let req = m.session.take_clipboard_request().expect("request");
    assert_eq!(req.text, "hello");
    assert!(req.at >= before && req.at <= after);
}

/// TERM-145: "tell me when it goes quiet" is told of the first output after it was armed, and of no more; a shell's
/// marks reach the session's alerts too (a short command makes none).
#[test]
fn quiet_is_told_of_the_first_output_only() {
    let _alone = alone();
    let mut m = Mem::open();
    m.write(b"before\x1b]133;C\x07out\x1b]133;D;1\x07");
    assert_eq!(m.counts.get(Notice::Alert), 0);
    assert_eq!(m.session.alerts().quiet(), Quiet::Off);
    m.session.alerts().watch_quiet(true);
    assert_eq!(m.session.alerts().quiet(), Quiet::NoOutputYet);
    for _ in 0..5 {
        m.write(b"output");
    }
    assert_eq!(m.counts.get(Notice::Alert), 1);
    assert!(matches!(m.session.alerts().quiet(), Quiet::In(d) if !d.is_zero()));
    assert_eq!(m.session.alerts().take(), [None, None]);
}

/// Nothing was taken during a flood, then the stream ends: the exit still arrives, behind one wake.
#[test]
fn the_exit_is_never_lost_behind_a_flood() {
    let _alone = alone();
    let mut m = Mem::open();
    let chunk = title_chunk(false);
    for _ in 0..200 {
        m.send(chunk);
    }
    m.settle();
    assert_eq!(m.counts.get(Notice::Exited), 0);
    drop(m.tx.take()); // end of stream
    let deadline = Instant::now() + Duration::from_secs(20);
    while m.counts.get(Notice::Exited) == 0 {
        assert!(Instant::now() < deadline, "no exit notice");
        std::thread::sleep(Duration::from_millis(5));
    }
    let got = m.inbox.take();
    for n in [Notice::Exited, Notice::Damage, Notice::Title, Notice::Bell] {
        assert!(got.contains(n), "{n:?}");
    }
    assert!(m.inbox.take().is_empty(), "one take has it all");
    let total = m.counts.total();
    assert!(total <= Notice::ALL.len() + 1, "{total} notices sent");
    assert!(m.session.exit_reason().is_some());
}

#[test]
#[ignore = "measurement; numbers are printed, not asserted"]
fn measure() {
    let _alone = alone();
    const CHUNKS: usize = 16_384;
    // A: `yes` into a tab nobody draws.
    let mut m = Mem::open();
    let chunk = yes_chunk();
    warm(&mut m, chunk);
    let (live0, allocs0, t0) = (live(), ALLOCS.load(Ordering::Relaxed), Instant::now());
    for _ in 0..CHUNKS {
        m.send(chunk);
    }
    m.settle();
    let dt = t0.elapsed();
    println!(
        "A undrained yes: chunks={CHUNKS} bytes={} notices={} heap_growth_bytes={} allocs={} MiB/s={:.0}",
        CHUNKS * chunk.len(),
        m.counts.total(),
        live() - live0,
        ALLOCS.load(Ordering::Relaxed) - allocs0,
        (CHUNKS * chunk.len()) as f64 / 1048576.0 / dt.as_secs_f64()
    );
    drop(m);

    // B: a title + bell flood into a tab nobody draws.
    let mut m = Mem::open();
    let chunk = title_chunk(false);
    warm(&mut m, chunk);
    let (live0, allocs0) = (live(), ALLOCS.load(Ordering::Relaxed));
    for _ in 0..1000 {
        m.send(chunk);
    }
    m.settle();
    println!(
        "B undrained titles: titles=100000 bells=100000 notices={} heap_growth_bytes={} allocs={}",
        m.counts.total(),
        live() - live0,
        ALLOCS.load(Ordering::Relaxed) - allocs0,
    );
    drop(m);

    // C: `yes` into a tab drawn at 120 Hz (the "UI" takes the damage and reads the screen every 8.3 ms).
    let mut m = Mem::open();
    let chunk = yes_chunk();
    warm(&mut m, chunk);
    let stop = Arc::new(AtomicBool::new(false));
    let frames = Arc::new(AtomicUsize::new(0));
    let ui = {
        let (session, stop, frames) = (m.session.clone(), stop.clone(), frames.clone());
        std::thread::spawn(move || {
            let p = Palette::default();
            while !stop.load(Ordering::Relaxed) {
                session.take_damage();
                let _ = session.snapshot(&p);
                frames.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(Duration::from_micros(8333));
            }
        })
    };
    let t0 = Instant::now();
    for _ in 0..CHUNKS * 4 {
        m.send(chunk);
    }
    m.settle();
    let dt = t0.elapsed();
    stop.store(true, Ordering::Relaxed);
    ui.join().unwrap();
    println!(
        "C drawn at 120 Hz: chunks={} notices={} frames={} seconds={:.2} MiB/s={:.0}",
        CHUNKS * 4,
        m.counts.total(),
        frames.load(Ordering::Relaxed),
        dt.as_secs_f64(),
        (CHUNKS * 4 * chunk.len()) as f64 / 1048576.0 / dt.as_secs_f64()
    );
}
