//! `ssh -W` as a plain byte stream for a client that runs inside the app (Telnet through an SSH server, TUN-101).
//!
//! ssh starts exactly as for a remote-desktop tab ([`super::stdio_args`], [`super::spawn_stdio`]): keys or agent only,
//! never a prompt, host keys checked and never written, no listener on this computer. This part gives its output pipe
//! what a socket has: a time limit for reads and an end that never blocks the caller. When ssh ends before the server
//! said anything, or loses the connection, the read fails with the words of `explain`.

use super::{
    Lost, SshFailure, StderrTail, StdioChild, TERM_GRACE, TunnelGuard, lock, lost_how, read_tail,
    ssh_failure,
};
use std::io::{self, ErrorKind, Read, Write};
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const CHUNK: usize = 16 * 1024;
/// Chunks waiting for the reader; with none taken, ssh's own window fills and the server waits.
const WAITING: usize = 4;
/// How long the end waits for ssh's status and its last words.
const LAST_WORDS: Duration = Duration::from_secs(2);

/// Why the stream failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// ssh ended before a byte came from the server.
    Never {
        why: SshFailure,
        status: Option<i32>,
        /// ssh's last lines, from the network: shown as text only.
        lines: Vec<String>,
    },
    /// The connection had carried bytes.
    Lost(Lost),
}

pub type Explain = Box<dyn Fn(&Failure) -> String + Send>;

enum Got {
    Data(Vec<u8>),
    End,
}

/// What came first from ssh's output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum First {
    Bytes,
    /// ssh ended without any: the next read says why.
    End,
}

struct Shared {
    closed: AtomicBool,
    first: Mutex<Option<First>>,
    came: Condvar,
    timeout: Mutex<Option<Duration>>,
    guard: Arc<TunnelGuard>,
    wake: SyncSender<Got>,
}

impl Shared {
    fn first_is(&self, what: First) {
        *lock(&self.first) = Some(what);
        self.came.notify_all();
    }
}

/// ssh's stream, split like a socket.
pub struct Carried {
    pub reader: CarriedReader,
    pub writer: CarriedWriter,
    pub line: CarriedLine,
}

/// Takes over a started ssh.
pub fn carry(child: StdioChild, explain: Explain) -> io::Result<Carried> {
    let StdioChild {
        stdin,
        mut stdout,
        stderr,
        guard,
    } = child;
    let (tx, rx) = sync_channel(WAITING);
    let (back, empty) = sync_channel::<Vec<u8>>(WAITING + 1);
    let shared = Arc::new(Shared {
        closed: AtomicBool::new(false),
        first: Mutex::new(None),
        came: Condvar::new(),
        timeout: Mutex::new(None),
        guard: Arc::new(guard),
        wake: tx.clone(),
    });
    let tail = Arc::new(Mutex::new(StderrTail::default()));
    let words = {
        let tail = tail.clone();
        std::thread::Builder::new()
            .name("myxterm-ssh-words".into())
            .spawn(move || read_tail(stderr, &tail))?
    };
    let state = shared.clone();
    std::thread::Builder::new()
        .name("myxterm-ssh-carry".into())
        .spawn(move || {
            let mut none_yet = true;
            loop {
                let mut buf = empty.try_recv().unwrap_or_default();
                buf.resize(CHUNK, 0);
                match stdout.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.truncate(n);
                        if std::mem::take(&mut none_yet) {
                            state.first_is(First::Bytes);
                        }
                        if tx.send(Got::Data(buf)).is_err() {
                            return;
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            if none_yet {
                state.first_is(First::End);
            }
            let _ = tx.send(Got::End);
        })?;
    Ok(Carried {
        reader: CarriedReader {
            rx,
            back,
            cur: Vec::new(),
            at: 0,
            any: false,
            ended: false,
            shared: shared.clone(),
            tail,
            words: Some(words),
            explain,
        },
        writer: CarriedWriter(stdin),
        line: CarriedLine(shared),
    })
}

pub struct CarriedReader {
    rx: Receiver<Got>,
    /// Used buffers, back to the reading thread.
    back: SyncSender<Vec<u8>>,
    cur: Vec<u8>,
    at: usize,
    any: bool,
    ended: bool,
    shared: Arc<Shared>,
    tail: Arc<Mutex<StderrTail>>,
    words: Option<JoinHandle<()>>,
    explain: Explain,
}

impl CarriedReader {
    /// The next chunk into `cur`; `false` at the end.
    fn fill(&mut self, limit: Option<Duration>) -> io::Result<bool> {
        if self.ended || self.shared.closed.load(Ordering::Acquire) {
            return Ok(false);
        }
        let got = match limit {
            None => self.rx.recv().unwrap_or(Got::End),
            Some(t) => match self.rx.recv_timeout(t) {
                Ok(g) => g,
                Err(RecvTimeoutError::Timeout) => return Err(ErrorKind::TimedOut.into()),
                Err(RecvTimeoutError::Disconnected) => Got::End,
            },
        };
        match got {
            Got::Data(next) => {
                let used = std::mem::replace(&mut self.cur, next);
                if used.capacity() >= CHUNK {
                    let _ = self.back.try_send(used);
                }
                self.at = 0;
                self.any = true;
                Ok(true)
            }
            Got::End => {
                self.ended = true;
                self.end()
            }
        }
    }

    /// ssh closed its output: a plain end, or why it failed.
    fn end(&mut self) -> io::Result<bool> {
        if self.shared.closed.load(Ordering::Acquire) {
            return Ok(false);
        }
        let status = self.shared.guard.wait_exit(LAST_WORDS);
        // A ProxyJump child can hold stderr open: only a moment for it.
        let until = Instant::now() + Duration::from_millis(300);
        while self.words.as_ref().is_some_and(|w| !w.is_finished()) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let lines = lock(&self.tail).lines();
        let code = status.and_then(|s| s.code());
        let failure = if !self.any {
            Failure::Never {
                why: ssh_failure(&lines, code),
                status: code,
                lines,
            }
        } else if code == Some(0) {
            return Ok(false);
        } else {
            match lost_how(&lines) {
                Lost::ClosedByServer => return Ok(false),
                how => Failure::Lost(how),
            }
        };
        Err(io::Error::other((self.explain)(&failure)))
    }
}

impl Read for CarriedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.cur.len() {
            let limit = *lock(&self.shared.timeout);
            if !self.fill(limit)? {
                return Ok(0);
            }
        }
        let n = buf.len().min(self.cur.len() - self.at);
        buf[..n].copy_from_slice(&self.cur[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

pub struct CarriedWriter(ChildStdin);

impl Write for CarriedWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[derive(Clone)]
pub struct CarriedLine(Arc<Shared>);

impl CarriedLine {
    /// Waits up to `limit` for the server's first bytes. `None`: nothing yet, e.g. a console that says nothing until a
    /// key is pressed.
    pub fn wait_first(&self, limit: Duration) -> Option<First> {
        let first = lock(&self.0.first);
        let (first, _) = (self.0.came)
            .wait_timeout_while(first, limit, |f| f.is_none())
            .unwrap_or_else(|e| e.into_inner());
        *first
    }

    /// Bounds the next reads; `None`: they block.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) {
        *lock(&self.0.timeout) = timeout;
    }

    /// Ends ssh; a blocked read returns. Never blocks: ssh gets its grace time on a thread of its own.
    pub fn close(&self) {
        if self.0.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        // With a full queue the reader isn't blocked, and sees `closed` at its next read.
        let _ = self.0.wake.try_send(Got::End);
        let guard = self.0.guard.clone();
        // Without a thread the guard ends ssh when the session goes.
        let _ = std::thread::Builder::new()
            .name("myxterm-ssh-end".into())
            .spawn(move || guard.terminate(TERM_GRACE));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::stdio::spawn_stdio;
    use std::path::Path;

    /// A stand-in for ssh.
    fn sh(script: &str) -> Carried {
        let args = ["-c".to_string(), script.to_string()];
        let child = spawn_stdio(Path::new("/bin/sh"), &args).expect("sh");
        carry(child, Box::new(|f| format!("{f:?}"))).expect("carry")
    }

    #[test]
    fn bytes_go_both_ways_and_a_plain_end_is_an_end() {
        let mut c = sh("printf hello; read x; printf \"got $x\"; exit 0");
        assert_eq!(
            c.line.wait_first(Duration::from_secs(10)),
            Some(First::Bytes)
        );
        let mut b = [0u8; 3];
        assert_eq!(c.reader.read(&mut b).expect("read"), 3);
        assert_eq!(&b, b"hel");
        c.writer.write_all(b"you\n").expect("write");
        let mut rest = String::new();
        c.reader.read_to_string(&mut rest).expect("rest");
        assert_eq!(rest, "logot you");
    }

    #[test]
    fn more_than_the_queue_holds_arrives_whole() {
        let mut c = sh("head -c 1000000 /dev/zero");
        let mut all = Vec::new();
        c.reader.read_to_end(&mut all).expect("all");
        assert_eq!(all.len(), 1_000_000);
    }

    #[test]
    fn an_end_before_any_byte_says_why() {
        let mut c = sh("echo 'Host key verification failed.' >&2; exit 255");
        assert_eq!(c.line.wait_first(Duration::from_secs(10)), Some(First::End));
        let e = c.reader.read(&mut [0; 8]).expect_err("why");
        assert!(e.to_string().contains("HostKeyUnknown"), "{e}");
        assert_eq!(c.reader.read(&mut [0; 8]).expect("after"), 0, "said once");

        let mut c =
            sh("echo 'channel 0: open failed' >&2; echo 'stdio forwarding failed' >&2; exit 255");
        let e = c.reader.read(&mut [0; 8]).expect_err("why");
        assert!(e.to_string().contains("ForwardClosed"), "{e}");
    }

    #[test]
    fn a_lost_connection_is_not_a_plain_end() {
        let mut c = sh("printf x; echo 'Timeout, server 192.0.2.1 not responding.' >&2; exit 255");
        let mut all = Vec::new();
        let e = c.reader.read_to_end(&mut all).expect_err("lost");
        assert_eq!(all, b"x");
        assert!(e.to_string().contains("StoppedAnswering"), "{e}");
    }

    #[test]
    fn a_quiet_server_times_out_and_close_ends_a_blocked_read() {
        let mut c = sh("sleep 60");
        assert_eq!(c.line.wait_first(Duration::from_millis(50)), None);
        c.line.set_read_timeout(Some(Duration::from_millis(20)));
        let e = c.reader.read(&mut [0; 8]).expect_err("no data yet");
        assert_eq!(e.kind(), ErrorKind::TimedOut);
        c.line.set_read_timeout(None);
        let started = Instant::now();
        let reader = std::thread::spawn(move || c.reader.read(&mut [0; 8]));
        std::thread::sleep(Duration::from_millis(50));
        c.line.close();
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "close returns at once"
        );
        assert_eq!(reader.join().expect("thread").expect("end"), 0);
        let guard = c.line.0.guard.clone();
        let until = Instant::now() + Duration::from_secs(10);
        while guard.id().is_some() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(guard.id().is_none(), "ssh is gone");
    }
}
