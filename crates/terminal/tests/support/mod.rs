//! Shared by the frame tests: a real stream [`Session`] fed from memory ([`Mem`]: `write` returns once the bytes are
//! parsed, because the stream reader parses a chunk completely, and lets go of the terminal lock, before it reads
//! again) and a per-thread counting allocator ([`alloc`]).

#![allow(dead_code)]

pub mod alloc;

use myxterm_terminal::{NoControl, Notice, Session, Size, Stream, StreamSpec};
use std::io::{self, Read};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Progress {
    /// (bytes handed to the parser, bytes certainly parsed)
    state: Mutex<(u64, u64)>,
    cond: Condvar,
}

struct MemReader {
    rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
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

/// A stream session whose remote end is this test.
pub struct Mem {
    pub session: Session,
    /// [`Notice::Damage`]s the session sent so far.
    pub damage_notices: Arc<AtomicUsize>,
    tx: Option<Sender<Vec<u8>>>,
    sent: u64,
    progress: Arc<Progress>,
}

impl Mem {
    pub fn open(cols: u16, rows: u16) -> Mem {
        let (tx, rx) = channel();
        let progress = Arc::new(Progress::default());
        let reader = MemReader {
            rx,
            buf: Vec::new(),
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
            cols,
            rows,
            cell_width: 8,
            cell_height: 16,
        };
        let damage_notices = Arc::new(AtomicUsize::new(0));
        let counter = damage_notices.clone();
        let session = Session::spawn_stream(spec, size, move |n| {
            if n == Notice::Damage {
                counter.fetch_add(1, Ordering::SeqCst);
            }
        })
        .expect("stream session");
        Mem {
            session,
            damage_notices,
            tx: Some(tx),
            sent: 0,
            progress,
        }
    }

    /// Sends `bytes` and waits until they are parsed.
    pub fn write(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.sent += bytes.len() as u64;
        self.tx
            .as_ref()
            .expect("open")
            .send(bytes.to_vec())
            .expect("reader alive");
        let deadline = Instant::now() + Duration::from_secs(20);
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
}

impl Drop for Mem {
    fn drop(&mut self) {
        self.tx.take();
    }
}
