//! What stands between the server's bytes and `x11rb`. The server may be taken over by a remote program, and `x11rb` believes
//! it: it makes room for whatever length a packet names, keeps every answer nobody asked for, every event and every
//! descriptor. So everything is counted here first, and a server that breaks one rule loses the connection:
//!
//! - a packet has at most [`PACKET`] bytes; events with a length of their own don't exist here (we ask for none);
//! - a request gets one answer at most, in order, and nothing answers a request that was not sent;
//! - at most [`EVENTS`] events wait for us;
//! - every wait ends at the moment set with [`Guard::until`];
//! - descriptors that come along are closed (`myxterm_x_server::take`).

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::cell::{Cell, RefCell};
use std::io::{Error, ErrorKind, Result, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};
use x11rb::rust_connection::{PollMode, Stream};
use x11rb::utils::RawFdContainer;

/// The largest answer: one piece of the picture (4 MB) and its header.
pub(crate) const PACKET: usize = 4 * (crate::BAND as usize) + 4096;
/// Events that came and were not taken yet: about 10 MB in `x11rb`.
pub(crate) const EVENTS: u32 = 100_000;

const REPLY: u8 = 1;
const KEYMAP_NOTIFY: u8 = 11;
const GENERIC_EVENT: u8 = 35;

/// Finds where messages begin in a stream of bytes: their first `HEAD` bytes, then so many to skip.
#[derive(Default)]
struct Cut {
    head: Vec<u8>,
    skip: usize,
}

impl Cut {
    /// `whole(head)`: the length of the message, or `None` when more of its head is needed (12 bytes are always enough).
    fn feed(
        &mut self,
        mut b: &[u8],
        mut whole: impl FnMut(&[u8]) -> Result<Option<usize>>,
    ) -> Result<()> {
        while !b.is_empty() {
            let n = self.skip.min(b.len());
            self.skip -= n;
            b = &b[n..];
            while let Some((first, rest)) = b.split_first().filter(|_| self.skip == 0) {
                self.head.push(*first);
                b = rest;
                if let Some(len) = whole(&self.head)? {
                    self.skip = len.saturating_sub(self.head.len());
                    self.head.clear();
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Books {
    out: Cut,
    into: Cut,
    /// The first message of each side is the login.
    login_sent: bool,
    login_come: bool,
    /// Requests sent; the last one that something came for; the last one that was answered.
    sent: u64,
    seen: u64,
    answered: u64,
    events: u32,
}

fn broke(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, what)
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_ne_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_ne_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

impl Books {
    fn sent(&mut self, b: &[u8]) -> Result<()> {
        let Books {
            out,
            login_sent,
            sent,
            ..
        } = self;
        out.feed(b, |h| {
            if !*login_sent {
                let pad = |n: u16| usize::from(n).next_multiple_of(4);
                *login_sent = h.len() >= 12;
                return Ok(login_sent.then(|| 12 + pad(u16_at(h, 6)) + pad(u16_at(h, 8))));
            }
            if h.len() < 4 {
                return Ok(None);
            }
            let len = match (u16_at(h, 2), h.len()) {
                (0, 4..8) => return Ok(None),
                (0, _) => u32_at(h, 4) as usize,
                (n, _) => n.into(),
            };
            *sent += 1;
            Ok(Some(len * 4))
        })
    }

    fn come(&mut self, b: &[u8]) -> Result<()> {
        let Books {
            into,
            login_come,
            sent,
            seen,
            answered,
            events,
            ..
        } = self;
        into.feed(b, |h| {
            if h.len() < 8 {
                return Ok(None);
            }
            if !*login_come {
                *login_come = true;
                return Ok(Some(8 + 4 * usize::from(u16_at(h, 6))));
            }
            let kind = h[0];
            if kind & 0x7f == GENERIC_EVENT {
                return Err(broke("an event nobody asked for"));
            }
            if kind != KEYMAP_NOTIFY {
                *seen += u64::from(u16_at(h, 2).wrapping_sub(*seen as u16));
                if *seen > *sent {
                    return Err(broke("something for a request that was never sent"));
                }
            }
            if kind > REPLY {
                *events += 1;
                return match *events > EVENTS {
                    true => Err(broke("too many events")),
                    false => Ok(Some(32)),
                };
            }
            if *seen <= *answered {
                return Err(broke("a second answer"));
            }
            *answered = *seen;
            let more = if kind == REPLY {
                u32_at(h, 4) as usize * 4
            } else {
                0
            };
            match more <= PACKET - 32 {
                true => Ok(Some(32 + more)),
                false => Err(broke("an answer that is too large")),
            }
        })
    }
}

/// The connection under `x11rb`. For one thread.
pub(crate) struct Guard {
    stream: UnixStream,
    until: Cell<Instant>,
    books: RefCell<Books>,
    /// A rule was broken or a wait ended. Kept, because who asked may take the error for "that window is gone".
    failed: Cell<bool>,
}

impl Guard {
    /// Every wait ends after `time`, the login included, until [`Guard::until`] says something else.
    pub(crate) fn new(stream: UnixStream, time: Duration) -> Result<Guard> {
        stream.set_nonblocking(true)?;
        Ok(Guard {
            stream,
            until: Cell::new(Instant::now() + time),
            books: RefCell::default(),
            failed: Cell::new(false),
        })
    }

    pub(crate) fn until(&self, end: Instant) {
        self.until.set(end);
    }

    fn usable(&self) -> Result<()> {
        match self.failed.get() {
            true => Err(broke("the connection failed before")),
            false => Ok(()),
        }
    }

    fn fail<T>(&self, e: Error) -> Result<T> {
        self.failed.set(true);
        Err(e)
    }

    /// One event was taken out of `x11rb`.
    pub(crate) fn taken(&self) {
        let mut b = self.books.borrow_mut();
        b.events = b.events.saturating_sub(1);
    }

    /// Sleeps until the server says something, `wake` is readable or `time` is over. True: `wake`.
    pub(crate) fn sleep(&self, wake: &UnixStream, time: Option<Duration>) -> Result<bool> {
        self.usable()?;
        let mut fds = [
            PollFd::new(&self.stream, PollFlags::IN),
            PollFd::new(wake, PollFlags::IN),
        ];
        let time = time.and_then(|t| Timespec::try_from(t).ok());
        match poll(&mut fds, time.as_ref()) {
            Ok(_) | Err(rustix::io::Errno::INTR) => Ok(!fds[1].revents().is_empty()),
            Err(e) => Err(e.into()),
        }
    }
}

impl Stream for Guard {
    fn poll(&self, mode: PollMode) -> Result<()> {
        self.usable()?;
        let mut flags = PollFlags::empty();
        flags.set(PollFlags::IN, mode.readable());
        flags.set(PollFlags::OUT, mode.writable());
        let left = self.until.get().saturating_duration_since(Instant::now());
        let time = Timespec::try_from(left).map_err(|_| ErrorKind::InvalidInput)?;
        match poll(&mut [PollFd::new(&self.stream, flags)], Some(&time)) {
            Ok(0) => self.fail(ErrorKind::TimedOut.into()),
            Ok(_) | Err(rustix::io::Errno::INTR) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    fn read(&self, buf: &mut [u8], _: &mut Vec<RawFdContainer>) -> Result<usize> {
        self.usable()?;
        let n = myxterm_x_server::take(&self.stream, buf)?;
        let right = self.books.borrow_mut().come(&buf[..n]);
        right.map(|()| n).or_else(|e| self.fail(e))
    }

    fn write(&self, buf: &[u8], _: &mut Vec<RawFdContainer>) -> Result<usize> {
        let n = loop {
            match (&self.stream).write(buf) {
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                r => break r?,
            }
        };
        self.books.borrow_mut().sent(&buf[..n])?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A login with an 18-letter name and a 16-byte cookie, then its answer.
    fn begun() -> Books {
        let mut b = Books::default();
        let mut login = vec![0u8; 12];
        login[6..8].copy_from_slice(&18u16.to_ne_bytes());
        login[8..10].copy_from_slice(&16u16.to_ne_bytes());
        login.resize(12 + 20 + 16, 7);
        b.sent(&login).unwrap();
        assert_eq!(b.sent, 0);
        let mut yes = vec![1, 0, 11, 0, 0, 0];
        yes.extend(2u16.to_ne_bytes());
        yes.resize(16, 9);
        b.come(&yes).unwrap();
        b
    }

    fn request(words: u16) -> Vec<u8> {
        let mut r = vec![14, 0];
        r.extend(words.to_ne_bytes());
        r.resize(usize::from(words) * 4, 0);
        r
    }

    fn packet(kind: u8, seq: u16, words: u32) -> Vec<u8> {
        let mut p = vec![kind, 0];
        p.extend(seq.to_ne_bytes());
        p.extend(words.to_ne_bytes());
        p.resize(32, 0);
        p
    }

    #[test]
    fn requests_are_counted_however_they_are_cut() {
        let mut long = vec![73, 0, 0, 0];
        long.extend(5u32.to_ne_bytes());
        long.resize(20, 0);
        let all = [request(1), request(3), long, request(2)].concat();
        for step in 1..all.len() {
            let mut b = begun();
            all.chunks(step).for_each(|c| b.sent(c).unwrap());
            assert_eq!(b.sent, 4, "{step}");
        }
    }

    #[test]
    fn a_right_server_is_let_through() {
        let mut b = begun();
        b.sent(&[request(1), request(1), request(1)].concat())
            .unwrap();
        let mut reply = packet(REPLY, 1, 2);
        reply.resize(40, 5);
        let all = [
            reply,
            packet(12, 1, u32::MAX),
            packet(0, 2, u32::MAX),
            packet(12, 3, 0),
        ]
        .concat();
        for step in 1..all.len() {
            let mut b = begun();
            b.sent(&[request(1), request(1), request(1)].concat())
                .unwrap();
            all.chunks(step).for_each(|c| b.come(c).unwrap());
            assert_eq!((b.events, b.answered, b.seen), (2, 2, 3), "{step}");
        }
        b.come(&all).unwrap();
    }

    #[test]
    fn the_16_bit_numbers_go_round() {
        let mut b = begun();
        for n in 1..200_000u64 {
            b.sent(&request(1)).unwrap();
            if n % 1000 == 0 {
                b.come(&packet(REPLY, n as u16, 0)).unwrap();
                assert_eq!(b.seen, n);
            }
        }
    }

    #[test]
    fn a_server_that_breaks_a_rule_is_cut_off() {
        let bad = |p: &[Vec<u8>]| {
            let mut b = begun();
            b.sent(&[request(1), request(1)].concat()).unwrap();
            p.iter()
                .try_for_each(|p| b.come(p))
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            bad(&[packet(REPLY, 1, u32::MAX)]),
            "an answer that is too large"
        );
        assert_eq!(
            bad(&[packet(REPLY, 1, (PACKET / 4) as u32)]),
            "an answer that is too large"
        );
        assert_eq!(
            bad(&[packet(REPLY, 1, 0), packet(REPLY, 1, 0)]),
            "a second answer"
        );
        assert_eq!(
            bad(&[packet(REPLY, 2, 0), packet(0, 2, 0)]),
            "a second answer"
        );
        // One before the last is 65535 further on.
        for p in [packet(REPLY, 3, 0), packet(12, 3, 0), packet(0, 9, 0)] {
            assert_eq!(bad(&[p]), "something for a request that was never sent");
        }
        assert!(bad(&[packet(REPLY, 2, 0), packet(REPLY, 1, 0)]).contains("never sent"));
        for kind in [GENERIC_EVENT, GENERIC_EVENT | 0x80] {
            assert_eq!(bad(&[packet(kind, 1, 0)]), "an event nobody asked for");
        }
    }

    #[test]
    fn only_so_many_events_wait() {
        let mut b = begun();
        let some = packet(12, 0, 0).repeat(1000);
        for _ in 0..EVENTS / 1000 {
            b.come(&some).unwrap();
        }
        b.events -= 1; // one was taken
        b.come(&packet(12, 0, 0)).unwrap();
        assert!(b.come(&packet(12, 0, 0)).is_err());
    }
}
