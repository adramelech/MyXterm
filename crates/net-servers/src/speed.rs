//! A speed test that speaks with iperf3 (TOOL-107, SRV-104), as server and as client: TCP and UDP, both directions, up to
//! 16 streams. The code is our own; the protocol was read from iperf3's sources (BSD licence).
//!
//! The server reads no file and tells nothing but numbers. It can be made to fill the line, so a test has an end, only
//! one runs at a time, and UDP goes to the computer that has the control connection, never to an address that a packet
//! claims (review R1, S17).

pub mod client;
mod flow;
mod server;
mod wire;

pub use server::Speed;
pub use wire::{MAX_LEN, MAX_STREAMS, MAX_TIME, Plan, UDP_LEN};

use std::collections::VecDeque;
use std::net::IpAddr;
use std::sync::{Mutex, MutexGuard};

pub const PORT: u16 = 5201;
/// Finished tests that stay on the page.
const KEPT: usize = 20;

/// What one second brought, all streams together.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Second {
    pub bytes: u64,
    pub packets: u64,
    pub lost: u64,
}

/// One side of a finished test.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sum {
    pub bytes: u64,
    pub seconds: f64,
    /// UDP only.
    pub packets: u64,
    pub lost: u64,
    pub jitter_ms: f64,
}

impl Sum {
    /// Bits in a second.
    pub fn rate(&self) -> f64 {
        match self.seconds > 0.0 {
            true => self.bytes as f64 * 8.0 / self.seconds,
            false => 0.0,
        }
    }
}

/// Why there is no result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// Something that this server doesn't do, such as both directions at once.
    NotHere,
    /// Longer than allowed here, in seconds.
    TooLong(u32),
    TooManyStreams,
    BlockSize,
    /// It didn't speak iperf3's language.
    Protocol,
    /// The other side ended it, or the line broke.
    Gone,
    Silent,
    /// No UDP packet came through.
    NoUdp,
    /// The other server has a test already.
    Busy,
    /// The other server says no, with its own number.
    Refused(i32),
    NoName,
    /// No connection to it.
    NoConnection,
    /// A person ended it.
    Stopped,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Now {
    Running,
    /// What the sender says and what the receiver says.
    Done {
        sent: Sum,
        received: Sum,
    },
    Failed(Why),
}

#[derive(Clone, Debug)]
pub struct Test {
    pub number: u64,
    pub peer: Option<IpAddr>,
    pub plan: Plan,
    pub seconds: Vec<Second>,
    pub now: Now,
}

/// The tests of a page, the newest first. It outlives the run.
#[derive(Default)]
pub struct Board(Mutex<(u64, VecDeque<Test>)>);

impl Board {
    fn all(&self) -> MutexGuard<'_, (u64, VecDeque<Test>)> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn look<T>(&self, f: impl FnOnce(&VecDeque<Test>) -> T) -> T {
        f(&self.all().1)
    }

    pub fn clear(&self) {
        self.all().1.retain(|t| t.now == Now::Running);
    }

    /// Made up, for the pictures of a page.
    #[doc(hidden)]
    pub fn put_for_test(&self, t: Test) {
        self.all().1.push_front(t);
    }

    fn begin(&self, peer: Option<IpAddr>, plan: Plan) -> u64 {
        let mut a = self.all();
        a.0 += 1;
        let number = a.0;
        a.1.push_front(Test {
            number,
            peer,
            plan,
            seconds: Vec::new(),
            now: Now::Running,
        });
        a.1.truncate(KEPT);
        number
    }

    fn change(&self, number: u64, f: impl FnOnce(&mut Test)) {
        if let Some(t) = self.all().1.iter_mut().find(|t| t.number == number) {
            f(t);
        }
    }

    fn second(&self, number: u64, s: Second) {
        self.change(number, |t| {
            if t.seconds.len() < MAX_TIME as usize {
                t.seconds.push(s);
            }
        });
    }

    fn end(&self, number: u64, now: Now) {
        self.change(number, |t| {
            if t.now == Now::Running {
                t.now = now;
            }
        });
    }
}

/// On the board until it is told how it went; dropped before that, it was stopped.
struct Entry<'a> {
    board: &'a Board,
    number: u64,
}

impl Drop for Entry<'_> {
    fn drop(&mut self) {
        self.board.end(self.number, Now::Failed(Why::Stopped));
    }
}

#[cfg(test)]
mod tests;
