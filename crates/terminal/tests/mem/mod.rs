//! A real stream [`Session`] fed from memory: `write` returns once the bytes are parsed.
#![allow(dead_code)]

use myxterm_terminal::{NoControl, Session, Size, Stream, StreamSpec};
use std::io::{self, Read};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Progress {
    /// (bytes handed to the parser, bytes certainly parsed)
    state: Mutex<(u64, u64)>,
    cond: Condvar,
}

/// The stream reader parses a chunk completely, and lets go of the terminal lock, before it reads again: when
/// `read` is called with nothing left, everything handed out so far has been parsed.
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

pub struct Mem {
    pub session: Session,
    tx: Sender<Vec<u8>>,
    sent: u64,
    progress: Arc<Progress>,
}

pub fn size(cols: u16, rows: u16) -> Size {
    Size {
        cols,
        rows,
        cell_width: 8,
        cell_height: 16,
    }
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
        let session =
            Session::spawn_stream(spec, size(cols, rows), |_| {}).expect("stream session");
        Mem {
            session,
            tx,
            sent: 0,
            progress,
        }
    }

    /// Sends `bytes` and waits until they are parsed.
    pub fn write(&mut self, bytes: impl AsRef<[u8]>) {
        let bytes = bytes.as_ref();
        if bytes.is_empty() {
            return; // a read of nothing is the end of a stream
        }
        self.sent += bytes.len() as u64;
        self.tx.send(bytes.to_vec()).expect("reader alive");
        let deadline = Instant::now() + Duration::from_secs(60);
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
