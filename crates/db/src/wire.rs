//! Frames of the PostgreSQL protocol, read by this side: which message may come in which state, and how long it may be, is
//! decided from the five bytes of its head, before memory is taken for the rest.

use crate::fail::Fail;
use bytes::{Buf, Bytes, BytesMut};
use std::sync::{Arc, Mutex, PoisonError};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;

/// Any stream: a channel of an SSH connection, TLS over it, or a test's.
pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// One row, the largest message there is.
pub const ROW: usize = 64 * 1024 * 1024;
const TEXT: usize = 1024 * 1024;
const SMALL: usize = 64 * 1024;
/// PostgreSQL's own limit of columns in a result.
pub const COLUMNS: usize = 1664;
/// Notices, settings and notifications during one step: more than this isn't an answer any more.
const ASIDE_COUNT: u32 = 100_000;
const ASIDE_BYTES: usize = 16 * 1024 * 1024;

pub struct Frame {
    pub tag: u8,
    pub body: Bytes,
}

/// What this side waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// An answer to the first message or to a part of the sign-in.
    SignIn,
    /// Signed in; the server tells its settings until it is ready.
    Settling,
    /// Nothing: only what a server may say by itself.
    Idle,
    /// The answer to our own statements in one message.
    Simple,
    Parsed,
    Bound,
    Described,
    Rows,
    /// Everything sent; only "ready" is left.
    Ready,
}

impl Step {
    /// The longest body of this message in this state, `None` if it doesn't belong here.
    fn longest(self, tag: u8) -> Option<usize> {
        let aside = !matches!(self, Step::SignIn);
        match tag {
            b'E' => Some(TEXT),
            b'N' if aside => Some(TEXT),
            b'S' | b'A' if aside => Some(SMALL),
            b'R' if self == Step::SignIn => Some(SMALL),
            b'K' if self == Step::Settling => Some(264),
            b'Z' if matches!(self, Step::Settling | Step::Simple | Step::Ready) => Some(1),
            b'1' if self == Step::Parsed => Some(0),
            b'2' if self == Step::Bound => Some(0),
            b'n' if self == Step::Described => Some(0),
            b'T' if matches!(self, Step::Described | Step::Simple) => Some(4 * TEXT),
            b'D' if self == Step::Rows => Some(ROW),
            b'D' if self == Step::Simple => Some(TEXT),
            b'C' if matches!(self, Step::Rows | Step::Simple) => Some(SMALL),
            b'I' if matches!(self, Step::Rows | Step::Simple) => Some(0),
            b's' if self == Step::Rows => Some(0),
            _ => None,
        }
    }
}

/// What came beside the answers.
#[derive(Default)]
pub struct Aside {
    count: u32,
    bytes: usize,
}

impl Aside {
    pub fn add(&mut self, f: &Frame) -> Result<(), Fail> {
        self.count += 1;
        self.bytes += f.body.len();
        if self.count > ASIDE_COUNT || self.bytes > ASIDE_BYTES {
            return Err(Fail::TooBig);
        }
        Ok(())
    }
}

/// When the other side last sent something. A slow answer isn't silence.
#[derive(Clone)]
pub struct Heard(Arc<Mutex<Instant>>);

impl Heard {
    pub fn at(&self) -> Instant {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn now(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }
}

pub struct Wire {
    s: Box<dyn Stream>,
    buf: BytesMut,
    pub heard: Heard,
}

impl Wire {
    pub fn new(s: Box<dyn Stream>) -> Wire {
        Wire {
            s,
            buf: BytesMut::new(),
            heard: Heard(Arc::new(Mutex::new(Instant::now()))),
        }
    }

    /// The next message. May be dropped while it waits: what was read stays.
    pub async fn frame(&mut self, step: Step) -> Result<Frame, Fail> {
        loop {
            let mut want = 5usize.saturating_sub(self.buf.len());
            if want == 0 {
                let tag = self.buf[0];
                let len = u32::from_be_bytes([self.buf[1], self.buf[2], self.buf[3], self.buf[4]]);
                let max = step.longest(tag).ok_or(match tag {
                    b'G' | b'H' | b'W' => Fail::Protocol("copy"),
                    _ => Fail::Protocol("a message out of place"),
                })?;
                let body = (len as usize)
                    .checked_sub(4)
                    .ok_or(Fail::Protocol("a length below four"))?;
                if body > max {
                    return Err(Fail::TooBig);
                }
                if self.buf.len() >= 5 + body {
                    self.buf.advance(5);
                    let body = self.buf.split_to(body).freeze();
                    return Ok(Frame { tag, body });
                }
                want = 5 + body - self.buf.len();
            }
            // Not the announced length at once: memory grows with what really comes.
            self.buf.reserve(want.clamp(4096, SMALL));
            if self.s.read_buf(&mut self.buf).await? == 0 {
                return Err(Fail::Lost(std::io::ErrorKind::UnexpectedEof));
            }
            self.heard.now();
        }
    }

    pub async fn send(&mut self, b: &[u8]) -> Result<(), Fail> {
        self.s.write_all(b).await?;
        Ok(self.s.flush().await?)
    }

    /// Says good-bye if the stream takes it at once.
    pub async fn close(&mut self) {
        let bye = async {
            let _ = self.s.write_all(&[b'X', 0, 0, 0, 4]).await;
            let _ = self.s.shutdown().await;
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), bye).await;
    }

    #[cfg(test)]
    pub fn held(&self) -> usize {
        self.buf.capacity()
    }
}

/// Reads the inside of a message; every read is checked.
pub struct Cut(pub Bytes);

const SHORT: Fail = Fail::Protocol("a message shorter than its content");

impl Cut {
    pub fn u8(&mut self) -> Result<u8, Fail> {
        (!self.0.is_empty()).then(|| self.0.get_u8()).ok_or(SHORT)
    }
    pub fn u16(&mut self) -> Result<u16, Fail> {
        (self.0.len() >= 2).then(|| self.0.get_u16()).ok_or(SHORT)
    }
    pub fn i32(&mut self) -> Result<i32, Fail> {
        (self.0.len() >= 4).then(|| self.0.get_i32()).ok_or(SHORT)
    }
    pub fn take(&mut self, n: usize) -> Result<Bytes, Fail> {
        (self.0.len() >= n).then(|| self.0.split_to(n)).ok_or(SHORT)
    }
    /// Up to the next NUL, which is taken, too.
    pub fn cstr(&mut self) -> Result<Bytes, Fail> {
        let n = self.0.iter().position(|b| *b == 0).ok_or(SHORT)?;
        let s = self.0.split_to(n);
        self.0.advance(1);
        Ok(s)
    }
    pub fn end(&self) -> Result<(), Fail> {
        (self.0.is_empty().then_some(())).ok_or(Fail::Protocol("a message longer than its content"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block<F: std::future::Future>(f: F) -> F::Output {
        (tokio::runtime::Builder::new_current_thread().enable_all())
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn a_huge_length_takes_no_memory() {
        block(async {
            // A row one byte over the limit is refused by its head alone.
            for len in [ROW as u32 + 5, u32::MAX] {
                let (here, mut there) = tokio::io::duplex(64);
                let mut w = Wire::new(Box::new(here));
                let mut head = vec![b'D'];
                head.extend(len.to_be_bytes());
                there.write_all(&head).await.unwrap();
                assert!(matches!(w.frame(Step::Rows).await, Err(Fail::TooBig)));
                assert!(w.held() <= SMALL);
            }
            // Within the limit, but announced and never sent.
            let (here, mut there) = tokio::io::duplex(64);
            let mut w = Wire::new(Box::new(here));
            let mut head = vec![b'D'];
            head.extend((ROW as u32).to_be_bytes());
            there.write_all(&head).await.unwrap();
            drop(there);
            assert!(matches!(w.frame(Step::Rows).await, Err(Fail::Lost(_))));
            assert!(w.held() <= 2 * SMALL, "{}", w.held());
        });
    }

    #[test]
    fn each_state_has_its_messages() {
        let steps = [
            Step::SignIn,
            Step::Settling,
            Step::Idle,
            Step::Simple,
            Step::Parsed,
            Step::Bound,
            Step::Described,
            Step::Rows,
            Step::Ready,
        ];
        for s in steps {
            // Never into copy mode, and no sign-in after the sign-in.
            for tag in *b"GHWdc" {
                assert_eq!(s.longest(tag), None, "{s:?}");
            }
            assert_eq!(s.longest(b'R').is_some(), s == Step::SignIn);
            assert!(s.longest(b'E').is_some());
        }
        assert_eq!(Step::SignIn.longest(b'N'), None);
        assert_eq!(Step::Idle.longest(b'D'), None);
        assert_eq!(Step::Idle.longest(b'Z'), None);
    }

    #[test]
    fn a_wait_that_is_given_up_loses_nothing() {
        block(async {
            let (here, mut there) = tokio::io::duplex(64);
            let mut w = Wire::new(Box::new(here));
            there.write_all(&[b'Z', 0, 0]).await.unwrap();
            let short = std::time::Duration::from_millis(20);
            assert!(
                tokio::time::timeout(short, w.frame(Step::Ready))
                    .await
                    .is_err()
            );
            there.write_all(&[0, 5, b'I']).await.unwrap();
            let f = w.frame(Step::Ready).await.ok().unwrap();
            assert_eq!((f.tag, &f.body[..]), (b'Z', &b"I"[..]));
        });
    }
}
