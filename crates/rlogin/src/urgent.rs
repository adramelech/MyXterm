//! A socket whose reader also sees urgent bytes, without a timer.
//!
//! The urgent byte stays out of the data (no `SO_OOBINLINE`), so an ordinary byte 80 in the output is never taken for the
//! server's question.

use crate::Line;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::net::{RecvFlags, recv};
use std::io::{self, Read};
use std::net::{Shutdown, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// `WSAPoll` refuses `POLLPRI`; there urgent data is the priority band.
const URGENT: PollFlags = if cfg!(windows) {
    PollFlags::RDBAND
} else {
    PollFlags::PRI
};
const DATA: PollFlags = if cfg!(windows) {
    PollFlags::RDNORM
} else {
    PollFlags::IN
};

pub(crate) struct Socket {
    sock: socket2::Socket,
    /// Milliseconds; 0: no limit.
    wait: AtomicU64,
    /// Whether to look out for urgent bytes. After one was read, macOS goes on reporting it until more data is read; to
    /// look on would spin.
    look: AtomicBool,
    closed: AtomicBool,
}

impl Socket {
    pub(crate) fn new(sock: TcpStream) -> Socket {
        Socket {
            sock: sock.into(),
            wait: AtomicU64::new(0),
            look: AtomicBool::new(true),
            closed: AtomicBool::new(false),
        }
    }

    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.closed.load(Ordering::Acquire) {
                return Ok(0);
            }
            let mut want = DATA;
            if self.look.load(Ordering::Relaxed) {
                want |= URGENT;
            }
            let ms = self.wait.load(Ordering::Relaxed);
            let limit = (ms > 0).then(|| Duration::from_millis(ms));
            let limit = limit.and_then(|d| Timespec::try_from(d).ok());
            let mut fds = [PollFd::new(&self.sock, want)];
            match poll(&mut fds, limit.as_ref()) {
                Ok(0) => return Err(io::ErrorKind::TimedOut.into()),
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
            }
            let got = fds[0].revents();
            if got.contains(URGENT) {
                let mut b = [0u8; 1];
                match recv(&self.sock, &mut b[..], RecvFlags::OOB) {
                    Ok((1.., _)) => return Err(crate::urgent(b[0])),
                    // Reported again, though it was read, or it isn't here yet: with the next data.
                    _ => self.look.store(false, Ordering::Relaxed),
                }
                if !got.intersects(DATA | PollFlags::HUP | PollFlags::ERR) {
                    continue;
                }
            }
            let n = (&self.sock).read(buf)?;
            self.look.store(true, Ordering::Relaxed);
            return Ok(n);
        }
    }
}

/// The reading half.
pub(crate) struct Bytes(pub(crate) Arc<Socket>);

impl Read for Bytes {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

pub(crate) struct End(pub(crate) Arc<Socket>);

impl Line for End {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        let ms = timeout.map_or(0, |d| {
            u64::try_from(d.as_millis()).unwrap_or(u64::MAX).max(1)
        });
        self.0.wait.store(ms, Ordering::Relaxed);
        Ok(())
    }
    fn end_input(&self) {
        let _ = self.0.sock.shutdown(Shutdown::Write);
    }
    fn close(&self) {
        self.0.closed.store(true, Ordering::Release);
        // Wakes the wait of the reader: the end of the data is something to read.
        let _ = self.0.sock.shutdown(Shutdown::Both);
    }
}
