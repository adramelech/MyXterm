//! One session's panic costs that session, never another one (REG-015): a panic is injected into each place where
//! code runs on a session's own I/O threads (the backend's connect, read and write, the output tee, the output
//! filter), and a second session must keep working while the first one reports that it ended (or, for the filter,
//! keeps working itself). On Unix the same for local PTY sessions.

use myxterm_terminal::{
    Notice, OutputFilter, Palette, Session, Size, Stream, StreamControl, StreamSpec,
};
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

const ENGINE_ERROR: &str = "terminal engine error";

fn size() -> Size {
    Size {
        cols: 60,
        rows: 10,
        cell_width: 8,
        cell_height: 16,
    }
}

/// Bytes from a channel. The chunk `PANIC-IN-READ` makes the backend's `read` panic.
struct MemReader {
    rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
    closed: Arc<AtomicBool>,
}

/// Like a real backend: `close` makes the pending and later reads fail, so the reader thread can end.
struct Control(Arc<AtomicBool>);

impl StreamControl for Control {
    fn close(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Read for MemReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        if self.pos == self.buf.len() {
            match self.rx.recv_timeout(Duration::from_millis(20)) {
                Ok(b) => {
                    assert!(b != b"PANIC-IN-READ", "injected: the backend's read panics");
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
        Ok(n)
    }
}

/// Typed input containing `PANIC-IN-WRITE` makes the backend's `write` panic.
struct MemWriter;

impl Write for MemWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        assert!(
            !buf.windows(14).any(|w| w == b"PANIC-IN-WRITE"),
            "injected: the backend's write panics"
        );
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Mem {
    session: Session,
    tx: Sender<Vec<u8>>,
    exited: Arc<AtomicBool>,
}

fn open_with(panic_in_connect: bool) -> Mem {
    let (tx, rx) = channel();
    let closed = Arc::new(AtomicBool::new(false));
    let reader = MemReader {
        rx,
        buf: Vec::new(),
        pos: 0,
        closed: closed.clone(),
    };
    let spec = StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            assert!(!panic_in_connect, "injected: the backend's connect panics");
            Ok(Stream {
                reader: Box::new(reader),
                writer: Box::new(MemWriter),
                control: Arc::new(Control(closed)),
                banner: None,
            })
        }),
    };
    let exited = Arc::new(AtomicBool::new(false));
    let e = exited.clone();
    let session = Session::spawn_stream(spec, size(), move |n| {
        if matches!(n, Notice::Exited) {
            e.store(true, Ordering::SeqCst);
        }
    })
    .expect("stream session");
    Mem {
        session,
        tx,
        exited,
    }
}

fn open() -> Mem {
    open_with(false)
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn shows(s: &Session, needle: &str) -> bool {
    s.snapshot(&Palette::default())
        .lines
        .iter()
        .any(|l| l.text.contains(needle))
}

impl Mem {
    fn send(&self, bytes: &[u8]) {
        // A session whose reader is gone has dropped its end: that is fine for the sender.
        let _ = self.tx.send(bytes.to_vec());
    }

    /// Output still reaches the screen and input is still accepted.
    fn assert_works(&self, token: &str) {
        self.send(format!("{token}\r\n").as_bytes());
        wait(token, || shows(&self.session, token));
        self.session.write(b"typed".to_vec());
        assert!(
            !self.exited.load(Ordering::SeqCst),
            "{token}: still running"
        );
        assert_eq!(self.session.exit_reason(), None);
    }

    /// The session said that it ended, with the engine-error reason, and its screen can still be read.
    fn assert_ended_with_engine_error(&self, before: &str) {
        wait("the Exited notice", || self.exited.load(Ordering::SeqCst));
        let reason = self.session.exit_reason().unwrap_or_default();
        assert!(reason.contains(ENGINE_ERROR), "reason: {reason:?}");
        assert!(shows(&self.session, before), "the screen stays readable");
        // Using the ended session does nothing and breaks nothing.
        self.session.write(b"ignored".to_vec());
        self.session.scroll(3);
        let _ = self.session.snapshot(&Palette::default());
    }
}

/// Runs `inject` on session A between two working sessions, then checks that A ended and B never noticed.
fn a_dies_b_lives(inject: impl FnOnce(&Mem)) {
    let a = open();
    let b = open();
    a.assert_works("a-before");
    b.assert_works("b-before");
    inject(&a);
    a.assert_ended_with_engine_error("a-before");
    b.assert_works("b-after");
    // A new session starts fine afterwards, too.
    open().assert_works("c-new");
}

#[test]
fn a_panic_in_one_sessions_output_tee_ends_that_session_only() {
    a_dies_b_lives(|a| {
        a.session
            .set_output_sink(Some(Box::new(|_| {
                panic!("injected: the output tee panics")
            })))
            .expect("stream sessions can be observed");
        a.send(b"trigger\r\n");
    });
}

#[test]
fn a_panic_in_one_sessions_backend_read_ends_that_session_only() {
    a_dies_b_lives(|a| a.send(b"PANIC-IN-READ"));
}

#[test]
fn a_panic_in_one_sessions_backend_write_ends_that_session_only() {
    a_dies_b_lives(|a| {
        a.session.write(b"PANIC-IN-WRITE".to_vec());
    });
}

#[test]
fn a_panic_while_connecting_ends_that_session_only() {
    let b = open();
    b.assert_works("b-before");
    let a = open_with(true);
    wait("the Exited notice", || a.exited.load(Ordering::SeqCst));
    let reason = a.session.exit_reason().unwrap_or_default();
    assert!(reason.contains(ENGINE_ERROR), "reason: {reason:?}");
    b.assert_works("b-after");
}

/// The output filter (in-band transfers) has its own, smaller boundary: a panic costs the transfer and the chunk it
/// was looking at, and the session itself goes on.
#[test]
fn a_panic_in_an_output_filter_costs_the_filter_not_the_session() {
    struct Bad;
    impl OutputFilter for Bad {
        fn filter(&mut self, _chunk: &mut [u8]) -> usize {
            panic!("injected: the output filter panics")
        }
    }
    let a = open();
    let b = open();
    a.assert_works("a-before");
    a.session
        .set_output_filter(Some(Box::new(Bad)))
        .expect("stream sessions can be filtered");
    a.send(b"lost-chunk\r\n");
    // The chunk the filter died on is discarded; the next one is parsed again.
    a.assert_works("a-after");
    assert!(!shows(&a.session, "lost-chunk"));
    b.assert_works("b-after");
}

/// Many sessions, every second one killed: the others all keep working.
#[test]
fn half_of_many_sessions_panicking_leaves_the_other_half_working() {
    let sessions: Vec<Mem> = (0..16).map(|_| open()).collect();
    for (i, s) in sessions.iter().enumerate() {
        s.assert_works(&format!("up-{i}"));
    }
    for s in sessions.iter().step_by(2) {
        s.send(b"PANIC-IN-READ");
    }
    for (i, s) in sessions.iter().enumerate() {
        if i % 2 == 0 {
            s.assert_ended_with_engine_error(&format!("up-{i}"));
        } else {
            s.assert_works(&format!("still-{i}"));
        }
    }
}

/// Local shells (Unix: the PTY tap runs the tee on the session's I/O thread).
#[cfg(unix)]
#[test]
fn a_panic_in_one_local_shells_output_tee_ends_that_session_only() {
    use myxterm_terminal::Command;
    let spawn = |exited: Arc<AtomicBool>| {
        let cmd = Command {
            // Echoes each line it reads back with a prefix, until its input closes.
            program: Some("/bin/sh".into()),
            args: vec![
                "-c".into(),
                "stty -echo; printf 'ready\\n'; while read l; do printf 'got-%s\\n' \"$l\"; done"
                    .into(),
            ],
            ..Default::default()
        };
        Session::spawn(&cmd, size(), move |n| {
            if matches!(n, Notice::Exited) {
                exited.store(true, Ordering::SeqCst);
            }
        })
        .expect("spawn")
    };
    let (a_exited, b_exited) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let a = spawn(a_exited.clone());
    let b = spawn(b_exited.clone());
    wait("a ready", || shows(&a, "ready"));
    wait("b ready", || shows(&b, "ready"));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let s = seen.clone();
    b.set_output_sink(Some(Box::new(move |bytes| {
        s.lock().unwrap().extend_from_slice(bytes);
    })))
    .expect("PTY sessions can be observed on Unix");
    a.set_output_sink(Some(Box::new(|_| {
        panic!("injected: the output tee panics")
    })))
    .expect("PTY sessions can be observed on Unix");
    a.write(b"one\n".to_vec());
    wait("a's Exited notice", || a_exited.load(Ordering::SeqCst));
    let reason = a.exit_reason().unwrap_or_default();
    assert!(reason.contains(ENGINE_ERROR), "reason: {reason:?}");
    assert!(shows(&a, "ready"), "the screen stays readable");
    // B never noticed: its shell answers, its screen updates and its own tee still gets the output.
    b.write(b"two\n".to_vec());
    wait("b's answer", || shows(&b, "got-two"));
    assert!(!b_exited.load(Ordering::SeqCst));
    wait("b's tee", || {
        seen.lock().unwrap().windows(7).any(|w| w == b"got-two")
    });
}
