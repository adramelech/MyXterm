//! Counting-allocator check for the session-log producer on the PTY / stream read path (ENGINEERING_RULES §4): once its
//! queue buffers have grown, `Tap::observe` allocates nothing on the observing thread, and the log's writer thread
//! that it feeds allocates nothing either (on Windows: per batch, not per byte, issue #340). The counting `#[global_allocator]` (crate `myxterm-alloc-count`) sees every thread (issue #338).

use myxterm_alloc_count::Serial;
use myxterm_sessionlog::{Config, Event, Format, Names, Timestamps};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

/// Allocations on every thread while `f` runs (issue #338: not only on this one).
fn allocations(s: &mut Serial, f: impl FnOnce()) -> usize {
    myxterm_alloc_count::count(s, f).total()
}

#[test]
fn observing_allocates_nothing_in_steady_state() {
    let mut s = myxterm_alloc_count::serial();
    let dir = tempfile::tempdir().expect("tmp");
    let (tx, rx) = mpsc::channel();
    let tx = Mutex::new(tx);
    let cfg = Config {
        root: dir.path().to_path_buf(),
        template: "{session}.log".into(),
        format: Format::Plain,
        timestamps: Timestamps::Utc,
        rotate_bytes: None,
        input_lock: Some(Arc::default()),
        // Header lines are written when the file opens, never per chunk: the steady state stays allocation-free.
        header: true,
        if_exists: myxterm_sessionlog::IfExists::New,
        resume: None,
    };
    let names = Names {
        session: "alloc".into(),
        ..Names::default()
    };
    let logger = myxterm_sessionlog::start(cfg, names, move |e| {
        let _ = tx.lock().map(|t| t.send(e));
    })
    .expect("start");
    let mut tap = logger.tap();
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(Event::Opened { .. })
    ));
    let chunk = b"\x1b[01;34mprojects\x1b[0m  \x1b[32mrun.sh\x1b[0m  notes.txt\r\n".repeat(64);
    // Warm-up: both queue buffers grow to their working size once.
    for _ in 0..50 {
        tap.observe(&chunk);
        tap.observe(b"$ ");
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(50));
    let n = myxterm_alloc_count::count(&mut s, || {
        for _ in 0..500 {
            tap.observe(&chunk);
            tap.observe(b"$ ");
            tap.observe(b"x");
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    assert_eq!(n.this_thread, 0, "allocations on the observing thread: {n}");
    // Windows: the writer checks the log's path after every batch, and std converts the path to UTF-16 in a new
    // buffer each time (issue #340). That is per batch (at most one per observed chunk), never per byte; the bound
    // keeps it from growing. Everywhere else the writer allocates nothing either.
    if cfg!(windows) {
        assert!(n.other_threads <= 4 * 1500, "writer thread: {n}");
    } else {
        assert_eq!(n.other_threads, 0, "allocations on the writer thread: {n}");
    }
    assert!(!logger.is_failed());
    drop(logger);
}

/// The writer thread's plain converter: once its line buffers have grown, converting output (colours, a command line
/// readline wraps and redraws, double-width, combining and tab characters, long wrapped lines) allocates nothing.
#[test]
fn the_plain_converter_allocates_nothing_in_steady_state() {
    let mut s = myxterm_alloc_count::serial();
    use myxterm_sessionlog::PlainText;
    use std::time::SystemTime;
    let mut stream = Vec::new();
    stream.extend_from_slice(b"\x1b[01;34mprojects\x1b[0m  \x1b[32mrun.sh\x1b[0m\tnotes.txt\r\n");
    stream.extend_from_slice(&b"p".repeat(79));
    stream.extend_from_slice(b"e \rcho one; echo two\x08\x1b[K\x1b[A\x1b[3C\x1b[1@x\r\n\r\n");
    stream.extend_from_slice("日本語 cafe\u{301} \u{2714}\u{fe0f}\r\n".as_bytes());
    stream.extend_from_slice(&b"w".repeat(300));
    stream.extend_from_slice(b"\r\n");
    let mut p = PlainText::new();
    p.set_columns(80);
    let t = SystemTime::UNIX_EPOCH;
    let mut seen = 0usize;
    for _ in 0..10 {
        p.feed(&stream, t, &mut |l, _| seen += l.len());
    }
    let n = allocations(&mut s, || {
        for _ in 0..500 {
            p.feed(&stream, t, &mut |l, _| seen += l.len());
        }
    });
    assert_eq!(n, 0, "allocations in the plain converter in steady state");
    assert!(seen > 0);
}
