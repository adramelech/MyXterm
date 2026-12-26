//! What one pane prints, on its way from the connection to the pane's terminal: a bounded queue, with the pane's size
//! changes at their place between the bytes.

use myxterm_tmux::control::TitleFilter;
use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::End;

/// Most bytes that wait for a pane's terminal. Beyond it the whole connection waits, and tmux with it.
pub(crate) const ROOM: usize = 128 * 1024;
const MAX_MARKS: usize = 64;

#[derive(Default)]
struct State {
    bytes: VecDeque<u8>,
    /// Bytes ever taken out, and put in.
    out: u64,
    into: u64,
    /// New sizes, each before the byte with this number.
    sizes: VecDeque<(u64, (u16, u16))>,
    end: Option<End>,
    /// The terminal is gone: nothing is kept any more.
    gone: bool,
    wait: Option<Duration>,
}

pub(crate) struct Pipe {
    state: Mutex<State>,
    filled: Condvar,
    emptied: Condvar,
    /// The first picture of the pane was asked for and came: output counts from here on.
    pub(crate) live: AtomicBool,
    /// The normal screen behind a full-screen program may be laid out for another size.
    pub(crate) behind: AtomicBool,
    title: Mutex<TitleFilter>,
}

pub(crate) enum Got {
    Bytes(usize),
    Size(u16, u16),
}

impl Pipe {
    pub(crate) fn new() -> Pipe {
        Pipe {
            state: Mutex::default(),
            filled: Condvar::new(),
            emptied: Condvar::new(),
            live: AtomicBool::new(false),
            behind: AtomicBool::new(false),
            title: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Hands over what the pane's program printed, without the titles only tmux understands.
    pub(crate) fn output(&self, bytes: &[u8]) {
        if self.live.load(Ordering::Acquire) {
            let mut t = self.title.lock().unwrap_or_else(|e| e.into_inner());
            t.feed(bytes, &mut |b| self.put(b));
        }
    }

    /// Waits while there is no room.
    pub(crate) fn put(&self, mut bytes: &[u8]) {
        let mut s = self.lock();
        while !bytes.is_empty() && !s.gone && s.end.is_none() {
            let n = bytes.len().min(ROOM - s.bytes.len());
            if n == 0 {
                s = self.emptied.wait(s).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            s.bytes.extend(&bytes[..n]);
            s.into += n as u64;
            bytes = &bytes[n..];
            self.filled.notify_one();
        }
    }

    pub(crate) fn size(&self, cols: u16, rows: u16) {
        let mut s = self.lock();
        let at = s.into;
        match s.sizes.back_mut() {
            Some(last) if last.0 == at => last.1 = (cols, rows),
            _ => {
                while s.sizes.len() >= MAX_MARKS && !s.gone && s.end.is_none() {
                    s = self.emptied.wait(s).unwrap_or_else(|e| e.into_inner());
                }
                s.sizes.push_back((at, (cols, rows)));
            }
        }
        self.filled.notify_one();
    }

    /// Nothing more comes; what is there is still read.
    pub(crate) fn end(&self, end: End) {
        let mut s = self.lock();
        s.end.get_or_insert(end);
        self.filled.notify_all();
        self.emptied.notify_all();
    }

    pub(crate) fn close(&self) {
        let mut s = self.lock();
        s.gone = true;
        s.bytes = VecDeque::new();
        self.filled.notify_all();
        self.emptied.notify_all();
    }

    pub(crate) fn set_wait(&self, wait: Option<Duration>) {
        self.lock().wait = wait;
    }

    pub(crate) fn read(&self, buf: &mut [u8]) -> io::Result<Got> {
        let mut s = self.lock();
        let until = s.wait.map(|w| Instant::now() + w);
        loop {
            if s.gone {
                return Ok(Got::Bytes(0));
            }
            if let Some((at, (w, h))) = s.sizes.front().copied()
                && at <= s.out
            {
                s.sizes.pop_front();
                self.emptied.notify_one();
                return Ok(Got::Size(w, h));
            }
            if !s.bytes.is_empty() {
                let next = s.sizes.front().map_or(u64::MAX, |m| m.0 - s.out);
                let n = buf
                    .len()
                    .min(s.bytes.len())
                    .min(usize::try_from(next).unwrap_or(usize::MAX));
                let (a, b) = s.bytes.as_slices();
                let first = n.min(a.len());
                buf[..first].copy_from_slice(&a[..first]);
                buf[first..n].copy_from_slice(&b[..n - first]);
                s.bytes.drain(..n);
                s.out += n as u64;
                self.emptied.notify_one();
                return Ok(Got::Bytes(n));
            }
            if let Some(e) = &s.end {
                return Err(e.error());
            }
            s = match until {
                None => self.filled.wait(s).unwrap_or_else(|e| e.into_inner()),
                Some(t) => {
                    let left = t.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    self.filled
                        .wait_timeout(s, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_terminal::end::EndKind;
    use std::sync::Arc;

    #[test]
    fn a_new_size_arrives_between_the_right_bytes() {
        let p = Pipe::new();
        p.live.store(true, Ordering::Release);
        p.size(80, 24);
        p.output(b"ab\x1bktitle\x1b\\c");
        p.size(1, 1);
        p.size(40, 24);
        p.output(b"d");
        p.end(End::new(EndKind::Exited, "over"));
        let mut buf = [0; 16];
        let mut got = String::new();
        let e = loop {
            match p.read(&mut buf) {
                Ok(Got::Bytes(n)) => got += std::str::from_utf8(&buf[..n]).unwrap(),
                Ok(Got::Size(w, h)) => got += &format!("[{w}x{h}]"),
                Err(e) => break e,
            }
        };
        assert_eq!(
            (got.as_str(), e.to_string().as_str()),
            ("[80x24]abc[40x24]d", "over")
        );
    }

    #[test]
    fn a_full_pipe_waits_and_a_closed_one_lets_go() {
        let p = Arc::new(Pipe::new());
        let q = p.clone();
        let t = std::thread::spawn(move || q.put(&vec![b'x'; 5 * ROOM]));
        let (mut buf, mut sum) = (vec![0; 1000], 0);
        while sum < 2 * ROOM {
            let Got::Bytes(n) = p.read(&mut buf).unwrap() else {
                panic!()
            };
            sum += n;
            assert!(p.lock().bytes.len() <= ROOM);
        }
        p.close();
        t.join().unwrap();
        assert!(matches!(p.read(&mut buf), Ok(Got::Bytes(0))));
        p.set_wait(Some(Duration::from_millis(5)));
        let p = Pipe::new();
        p.set_wait(Some(Duration::from_millis(5)));
        assert!(matches!(p.read(&mut buf), Err(e) if e.kind() == io::ErrorKind::TimedOut));
    }
}
