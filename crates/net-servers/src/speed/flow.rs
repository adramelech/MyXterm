//! The data itself: sending as fast as it goes or at a rate, and counting what comes.

use super::wire::{Head, Plan};
use super::{Second, Sum};
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::UdpSocket;
use tokio::time::{Instant, sleep, sleep_until};

/// The counters of one stream.
#[derive(Default)]
pub struct Count {
    bytes: AtomicU64,
    packets: AtomicU64,
    came: Mutex<Came>,
}

/// What a receiver knows of a UDP stream.
#[derive(Clone, Copy, Default)]
struct Came {
    lost: u64,
    /// Seconds.
    jitter: f64,
    transit: Option<f64>,
}

impl Count {
    pub fn add(&self, bytes: usize) {
        self.bytes.fetch_add(bytes as u64, Relaxed);
    }

    /// A packet with this number was sent.
    pub fn sent(&self, bytes: usize, number: u64) {
        self.add(bytes);
        self.packets.store(number, Relaxed);
    }

    /// A packet came. `now`: seconds by our own clock; only differences count, so the clocks needn't agree (RFC 1889).
    pub fn came(&self, bytes: usize, head: Head, now: f64) {
        self.add(bytes);
        let mut c = self.came.lock().unwrap_or_else(|p| p.into_inner());
        let seen = self.packets.load(Relaxed);
        if head.number > seen {
            // A wild number would make all that follows late.
            if head.number - seen > 1 << 32 {
                return;
            }
            c.lost += head.number - seen - 1;
            self.packets.store(head.number, Relaxed);
        } else {
            // It was counted as lost, and is only late.
            c.lost = c.lost.saturating_sub(1);
        }
        let transit = now - head.sent;
        if let Some(last) = c.transit {
            c.jitter += ((transit - last).abs() - c.jitter) / 16.0;
        }
        c.transit = Some(transit);
    }

    fn now(&self) -> Sum {
        let c = *self.came.lock().unwrap_or_else(|p| p.into_inner());
        Sum {
            bytes: self.bytes.load(Relaxed),
            seconds: 0.0,
            packets: self.packets.load(Relaxed),
            lost: c.lost,
            jitter_ms: c.jitter * 1000.0,
        }
    }
}

/// All streams of a test, second by second.
pub struct Meter {
    pub counts: Vec<Arc<Count>>,
    began: Instant,
    /// What came in the seconds that don't count.
    before: Vec<Sum>,
    last: Second,
}

impl Meter {
    pub fn new(streams: usize) -> Meter {
        Meter {
            counts: (0..streams).map(|_| Arc::default()).collect(),
            began: Instant::now(),
            before: vec![Sum::default(); streams],
            last: Second::default(),
        }
    }

    fn all(&self) -> Second {
        let mut all = Second::default();
        for c in &self.counts {
            let n = c.now();
            all.bytes += n.bytes;
            all.packets += n.packets;
            all.lost += n.lost;
        }
        all
    }

    /// What came since the last call.
    pub fn second(&mut self) -> Second {
        let (now, last) = (self.all(), self.last);
        self.last = now;
        Second {
            bytes: now.bytes - last.bytes,
            packets: now.packets - last.packets,
            // A late packet is taken back from an earlier second.
            lost: now.lost.saturating_sub(last.lost),
        }
    }

    /// The seconds that don't count are over.
    pub fn begin(&mut self) {
        self.began = Instant::now();
        self.before = self.counts.iter().map(|c| c.now()).collect();
    }

    /// One for each stream.
    pub fn sums(&self) -> Vec<Sum> {
        let seconds = self.began.elapsed().as_secs_f64();
        let one = |(c, b): (&Arc<Count>, &Sum)| {
            let n = c.now();
            Sum {
                bytes: n.bytes - b.bytes,
                seconds,
                packets: n.packets - b.packets,
                lost: n.lost.saturating_sub(b.lost),
                jitter_ms: n.jitter_ms,
            }
        };
        self.counts.iter().zip(&self.before).map(one).collect()
    }
}

pub fn together(streams: &[Sum]) -> Sum {
    let mut all = Sum::default();
    for s in streams {
        all.bytes += s.bytes;
        all.packets += s.packets;
        all.lost += s.lost;
        all.jitter_ms = all.jitter_ms.max(s.jitter_ms);
        all.seconds = all.seconds.max(s.seconds);
    }
    all
}

/// Holds a rate over short pauses.
struct Pace {
    rate: u64,
    began: Instant,
    sent: u64,
}

impl Pace {
    fn new(rate: u64) -> Pace {
        Pace {
            rate,
            began: Instant::now(),
            sent: 0,
        }
    }

    /// Before the next `len` bytes.
    async fn wait(&mut self, len: usize) {
        if self.rate == 0 {
            return;
        }
        let due = self.sent as f64 * 8.0 / self.rate as f64;
        let at = self.began + Duration::from_secs_f64(due);
        let now = Instant::now();
        if at > now {
            // The timer knows milliseconds only: what is due before the next one goes at once.
            if at - now > Duration::from_millis(1) {
                sleep_until(at).await;
            }
        } else if now - at > Duration::from_millis(100) {
            // The line didn't keep up. What was missed isn't made up for in one burst.
            *self = Pace::new(self.rate);
        }
        self.sent += len as u64;
    }
}

/// Bytes that no device on the way can squeeze.
pub fn noise(len: usize) -> Arc<[u8]> {
    let mut x = 0x9e37_79b9_7f4a_7c15_u64;
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out.into()
}

/// Sends until it is dropped or the line breaks.
pub async fn pour(mut to: impl AsyncWrite + Unpin, block: Arc<[u8]>, rate: u64, count: Arc<Count>) {
    let mut pace = Pace::new(rate);
    loop {
        pace.wait(block.len()).await;
        let mut left = &block[..];
        while !left.is_empty() {
            match to.write(left).await {
                Ok(n @ 1..) => {
                    count.add(n);
                    left = &left[n..];
                }
                _ => return,
            }
        }
    }
}

/// Reads until it is dropped or the line ends.
pub async fn drain(mut from: impl AsyncRead + Unpin, len: usize, count: Arc<Count>) {
    let mut block = vec![0; len.clamp(4 << 10, 256 << 10)];
    while let Ok(n @ 1..) = from.read(&mut block).await {
        count.add(n);
    }
}

/// Where the packets of a stream go.
pub trait Out {
    fn send(&self, p: &[u8]) -> impl Future<Output = io::Result<usize>> + Send;
}

impl Out for Arc<UdpSocket> {
    fn send(&self, p: &[u8]) -> impl Future<Output = io::Result<usize>> + Send {
        UdpSocket::send(self, p)
    }
}

/// Packets until it is dropped, or until the system says that nobody is there.
pub async fn packets(to: impl Out, plan: Plan, long: bool, count: Arc<Count>) {
    let mut p = noise(plan.len as usize).to_vec();
    let mut pace = Pace::new(plan.rate);
    let mut number = 0;
    loop {
        pace.wait(p.len()).await;
        number += 1;
        let sent = clock();
        Head { sent, number }.write(&mut p, long);
        loop {
            match to.send(&p).await {
                Ok(n) => break count.sent(n, number),
                Err(e) if gone(&e) => return,
                // No room in the system's queue; macOS says so with an error.
                Err(_) => sleep(Duration::from_millis(1)).await,
            }
        }
    }
}

/// "Port unreachable", as the systems say it.
pub fn gone(e: &io::Error) -> bool {
    use ErrorKind::*;
    matches!(
        e.kind(),
        ConnectionRefused
            | ConnectionReset
            | HostUnreachable
            | NetworkUnreachable
            | AddrNotAvailable
            | PermissionDenied
            | Unsupported
            | InvalidInput
    )
}

/// Seconds of this computer's clock, for the head of a packet and for the way it took.
pub fn clock() -> f64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0.0, |d| d.as_secs_f64())
}
