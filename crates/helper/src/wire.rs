//! The helper's side of a relayed connection (ADR-0014 point 13): the app carries the server's bytes, through an SSH
//! server for example, and passes them on as wire frames ([`myxterm_remote_display::relay`]). The helper never dials,
//! never sees an address and has no socket.
//!
//! - [`Ring`] is filled by the stdin thread straight from wire frames (never through the command queue, so the stall rule
//!   applies to control commands only) and holds at most the server → helper window ([`WireSpec::window_in`]): the app
//!   never sends more un-acked, and more is a violation that ends the helper.
//! - [`RelayIo`] is the connection the handshake and the session use (TLS wraps it like a socket): a read drains the
//!   ring and acks what was consumed; a write sends wire frames while there is credit and waits without it, so a server
//!   that stops reading is found by the same write deadline as with a socket.
//! - The end of the wire reads as the end of the stream: a closed relay is "closed before connected", never a network
//!   failure.

use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use myxterm_remote_display::relay::{Flow, Violation, WireSpec};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// No connect request seen yet.
    Unknown,
    /// The helper has a connection of its own.
    Own,
    Relayed,
}

struct State {
    mode: Mode,
    buf: VecDeque<u8>,
    /// Server bytes from the app (receiver, window in).
    rx: Flow,
    /// Client bytes to the app (sender, window out).
    tx: Flow,
    ended: bool,
    reader: Option<Waker>,
    writer: Option<Waker>,
    /// Who waits for [`Ring::room`].
    roomy: Option<Waker>,
}

/// Server bytes from the app, filled by the stdin thread.
///
/// A wire frame without a relay or before the request, past the window, an ack for more than was sent, or anything after
/// the end is a [`Violation`]: the helper ends.
pub struct Ring {
    spec: WireSpec,
    m: Mutex<State>,
}

const NOT_RELAYED: Violation = Violation("a wire message without a relay");

impl Ring {
    pub fn new(spec: WireSpec) -> Arc<Ring> {
        Arc::new(Ring {
            spec,
            m: Mutex::new(State {
                mode: Mode::Unknown,
                buf: VecDeque::new(),
                rx: Flow::new(spec.window_in),
                tx: Flow::new(spec.window_out),
                ended: false,
                reader: None,
                writer: None,
                roomy: None,
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.m.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn relayed(&self) -> Result<MutexGuard<'_, State>, Violation> {
        let g = self.lock();
        match g.mode {
            Mode::Relayed => Ok(g),
            Mode::Unknown | Mode::Own => Err(NOT_RELAYED),
        }
    }

    /// The connect request came; the first one counts.
    pub fn requested(&self, relayed: bool) {
        let mut g = self.lock();
        if g.mode == Mode::Unknown {
            g.mode = if relayed { Mode::Relayed } else { Mode::Own };
        }
    }

    /// Server bytes.
    pub fn data(&self, b: &[u8]) -> Result<(), Violation> {
        let mut g = self.relayed()?;
        if g.ended {
            return Err(Violation("wire data after its end"));
        }
        let n = u32::try_from(b.len()).unwrap_or(u32::MAX);
        if n == 0 || n > self.spec.max {
            return Err(Violation("a wire frame of a bad size"));
        }
        g.rx.received(n)?;
        g.buf.extend(b);
        if let Some(w) = g.reader.take() {
            w.wake();
        }
        Ok(())
    }

    /// The app wrote `n` client bytes to the server's side.
    pub fn acked(&self, n: u32) -> Result<(), Violation> {
        let mut g = self.relayed()?;
        g.tx.acked(n)?;
        if let Some(w) = g.writer.take() {
            w.wake();
        }
        if let Some(w) = g.roomy.take() {
            w.wake();
        }
        Ok(())
    }

    /// The server's side ended.
    pub fn end(&self) -> Result<(), Violation> {
        let mut g = self.relayed()?;
        if g.ended {
            return Err(Violation("a second wire end"));
        }
        g.ended = true;
        for w in [g.reader.take(), g.roomy.take()].into_iter().flatten() {
            w.wake();
        }
        Ok(())
    }

    /// Ready once the first server byte (or the end of the wire) is there: a server's deadline starts then, not while the
    /// way to it is still being opened (the app has a time limit of its own for that).
    pub fn first_byte(&self) -> impl Future<Output = ()> + '_ {
        std::future::poll_fn(move |cx| {
            let mut g = self.lock();
            if !g.buf.is_empty() || g.ended {
                Poll::Ready(())
            } else {
                g.reader = Some(cx.waker().clone());
                Poll::Pending
            }
        })
    }

    /// Ready when at most `waiting` client bytes haven't reached the server's side yet, or the wire has ended (the next
    /// write or read says so). For data that must not delay a key press.
    pub fn room(&self, waiting: u32) -> impl Future<Output = ()> + '_ {
        std::future::poll_fn(move |cx| {
            let mut g = self.lock();
            let on_the_way = self.spec.window_out.saturating_sub(g.tx.credit());
            if g.ended || on_the_way <= waiting {
                Poll::Ready(())
            } else {
                g.roomy = Some(cx.waker().clone());
                Poll::Pending
            }
        })
    }
}

/// Where the helper's frames go (its stdout), shared with the engine's own events. Every frame is written whole within one
/// call, so frames never interleave.
pub trait Sink {
    /// `[len u32][tag][payload]`, then a flush.
    fn frame(&self, tag: u8, payload: &[u8]) -> io::Result<()>;
}

/// [`Sink::frame`] on a writer.
pub fn write_frame(w: &mut (impl io::Write + ?Sized), tag: u8, payload: &[u8]) -> io::Result<()> {
    let len = u32::try_from(payload.len().saturating_add(1)).unwrap_or(u32::MAX);
    w.write_all(&len.to_le_bytes())?;
    w.write_all(&[tag])?;
    w.write_all(payload)?;
    w.flush()
}

/// The relayed connection (what a socket is for one of the helper's own).
pub struct RelayIo<S> {
    pub ring: Arc<Ring>,
    pub sink: S,
}

impl<S: Sink + Unpin> AsyncRead for RelayIo<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let mut g = this.ring.lock();
        if g.buf.is_empty() {
            if g.ended {
                return Poll::Ready(Ok(()));
            }
            g.reader = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let n = g.buf.len().min(buf.remaining());
        let (a, b) = g.buf.as_slices();
        let from_a = n.min(a.len());
        buf.put_slice(a.get(..from_a).unwrap_or(&[]));
        buf.put_slice(b.get(..n.saturating_sub(from_a)).unwrap_or(&[]));
        g.buf.drain(..n);
        let empty = g.buf.is_empty();
        let ack = g.rx.consumed(u32::try_from(n).unwrap_or(u32::MAX), empty);
        drop(g);
        if let Some(a) = ack {
            // The app is gone if this fails; the loop finds out from stdin.
            let tag = this.ring.spec.ack_event;
            let _ = this.sink.frame(tag, &a.to_le_bytes());
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: Sink + Unpin> AsyncWrite for RelayIo<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let mut g = this.ring.lock();
        let credit = g.tx.credit();
        if credit == 0 {
            g.writer = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let most = this.ring.spec.max.min(credit);
        let n = u32::try_from(buf.len()).map_or(most, |n| n.min(most));
        if g.tx.sent(n).is_err() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        drop(g);
        let n = n as usize;
        let data = buf.get(..n).unwrap_or(&[]);
        Poll::Ready(match this.sink.frame(this.ring.spec.data_event, data) {
            Ok(()) => Ok(n),
            Err(_) => Err(io::ErrorKind::BrokenPipe.into()),
        })
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: WireSpec = WireSpec {
        data_cmd: 1,
        ack_cmd: 2,
        end_cmd: 3,
        data_event: 4,
        ack_event: 5,
        max: 100,
        window_in: 1000,
        window_out: 400,
    };

    struct Nowhere;
    impl Sink for Nowhere {
        fn frame(&self, _: u8, _: &[u8]) -> io::Result<()> {
            Ok(())
        }
    }

    fn ready(f: impl Future<Output = ()>) -> bool {
        let mut f = std::pin::pin!(f);
        let mut cx = Context::from_waker(Waker::noop());
        f.as_mut().poll(&mut cx).is_ready()
    }

    /// Folder data waits until little is on its way, whatever the credit says; the end of the wire ends the wait.
    #[test]
    fn room_is_there_when_little_waits_and_at_the_end() {
        let ring = Ring::new(SPEC);
        ring.requested(true);
        assert!(ready(ring.room(0)));
        let mut io = RelayIo {
            ring: ring.clone(),
            sink: Nowhere,
        };
        let mut cx = Context::from_waker(Waker::noop());
        let Poll::Ready(Ok(n)) = Pin::new(&mut io).poll_write(&mut cx, &[0; 300]) else {
            panic!("there is credit");
        };
        assert_eq!(n, 100, "one frame at a time");
        assert!(!ready(ring.room(99)));
        assert!(ready(ring.room(100)));
        ring.acked(1).unwrap();
        assert!(ready(ring.room(99)));
        assert!(!ready(ring.room(98)));
        ring.end().unwrap();
        assert!(ready(ring.room(0)));
        assert!(ring.data(&[1]).is_err(), "after the end");
    }

    #[test]
    fn nothing_is_taken_before_the_request_or_beside_a_connection_of_its_own() {
        let ring = Ring::new(SPEC);
        assert!(ring.data(&[1]).is_err());
        ring.requested(false);
        ring.requested(true);
        assert!(ring.data(&[1]).is_err(), "the first request counts");
        assert!(ring.end().is_err() && ring.acked(0).is_err());
    }
}
