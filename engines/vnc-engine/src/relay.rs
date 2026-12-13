//! The helper's side of a relayed connection ([`Transport::Relay`], ADR-0014 point 13): the app runs `ssh -W` and
//! relays the server's bytes as wire frames; the helper never dials, never sees an address and has no socket.
//!
//! - [`Ring`] is filled by the stdin thread straight from `Wire` frames (never through the command queue, so the
//!   stall rule applies to control commands only) and holds at most the server → helper window
//!   ([`proto::WIRE_WINDOW_IN`]): the app never sends more un-acked, and more is a violation that ends the helper.
//! - [`RelayIo`] is the connection the handshake and the session use (TLS wraps it like a socket): a read drains the
//!   ring and acks what was consumed; a write sends `Wire` events while there is credit and waits without it, so a
//!   server that stops reading ends as `Stalled` by the same write deadline as a socket.
//! - The end of the wire (`WireEnd`) reads as the end of the stream: a closed relay is "closed before connected",
//!   never a network failure.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{self, Write};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use myxterm_remote_display::relay::{Flow, Violation};
use myxterm_vnc::proto::{self, Command, Transport, tag};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The helper's stdout, shared by the loop's events and the relay's wire events. Every frame is written whole within
/// one call chain with no await in between, so frames never interleave.
pub type Sink = Rc<RefCell<dyn Write>>;

/// [`Sink`] as a writer (each call borrows it for the call only).
#[derive(Clone)]
pub struct Shared(pub Sink);

impl Write for Shared {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().write(buf)
    }
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.0.borrow_mut().write_all(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.borrow_mut().flush()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// No Connect seen yet.
    Unknown,
    Tcp,
    Relay,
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
}

/// Server bytes from the app, filled by the stdin thread.
pub struct Ring {
    m: Mutex<State>,
}

impl Ring {
    pub fn new() -> Arc<Ring> {
        Arc::new(Ring {
            m: Mutex::new(State {
                mode: Mode::Unknown,
                buf: VecDeque::new(),
                rx: Flow::new(proto::WIRE_WINDOW_IN),
                tx: Flow::new(proto::WIRE_WINDOW_OUT),
                ended: false,
                reader: None,
                writer: None,
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.m.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The stdin thread's routing: wire frames go into the ring (`Ok(None)`), everything else on to the loop. A wire
    /// frame under [`Transport::Tcp`] or before `Connect`, past the window, an ack for more than was sent, or
    /// anything after `WireEnd` is a [`Violation`]: the helper ends.
    pub fn route(&self, c: Command) -> Result<Option<Command>, Violation> {
        let mut g = self.lock();
        let relay = g.mode == Mode::Relay;
        match c {
            Command::Connect(ref r) => {
                if g.mode == Mode::Unknown {
                    g.mode = match r.transport {
                        Transport::Tcp => Mode::Tcp,
                        Transport::Relay => Mode::Relay,
                    };
                }
                Ok(Some(c))
            }
            Command::Wire(_) | Command::WireAck { .. } | Command::WireEnd if !relay => {
                Err(Violation("a wire message without a relay"))
            }
            Command::Wire(b) => {
                if g.ended {
                    return Err(Violation("wire data after its end"));
                }
                let n = u32::try_from(b.len()).unwrap_or(u32::MAX);
                if n == 0 || n > proto::MAX_WIRE {
                    return Err(Violation("a wire frame of a bad size"));
                }
                g.rx.received(n)?;
                g.buf.extend(b.iter());
                if let Some(w) = g.reader.take() {
                    w.wake();
                }
                Ok(None)
            }
            Command::WireAck { bytes } => {
                g.tx.acked(bytes)?;
                if let Some(w) = g.writer.take() {
                    w.wake();
                }
                Ok(None)
            }
            Command::WireEnd => {
                if g.ended {
                    return Err(Violation("a second wire end"));
                }
                g.ended = true;
                if let Some(w) = g.reader.take() {
                    w.wake();
                }
                Ok(None)
            }
            c => Ok(Some(c)),
        }
    }

    /// Ready once the first server byte (or the end of the wire) is there: the version deadline starts then, not
    /// while ssh is still signing in (the app's own first-byte timer covers that).
    pub fn first_byte(&self) -> impl std::future::Future<Output = ()> + '_ {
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
}

fn frame(sink: &Sink, t: u8, payload: &[u8]) -> io::Result<()> {
    let mut w = sink.borrow_mut();
    let len = u32::try_from(payload.len().saturating_add(1)).unwrap_or(u32::MAX);
    w.write_all(&len.to_le_bytes())?;
    w.write_all(&[t])?;
    w.write_all(payload)?;
    w.flush()
}

/// The relayed connection (what a socket is for [`Transport::Tcp`]).
pub struct RelayIo {
    pub ring: Arc<Ring>,
    pub sink: Sink,
}

impl AsyncRead for RelayIo {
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
            let _ = frame(&this.sink, tag::WIRE_ACK_EVENT, &a.to_le_bytes());
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for RelayIo {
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
        let n = buf.len().min(proto::MAX_WIRE as usize).min(credit as usize);
        if g.tx.sent(n as u32).is_err() {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        drop(g);
        match frame(&this.sink, tag::WIRE_EVENT, buf.get(..n).unwrap_or(&[])) {
            Ok(()) => Poll::Ready(Ok(n)),
            Err(_) => Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
        }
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
    use myxterm_vnc::proto::{Event, Request, allowed};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn connect(transport: Transport) -> Command {
        Command::Connect(Box::new(Request {
            transport,
            host: String::new(),
            port: 0,
            tls_name: "vnc.example.test".into(),
            allowed: allowed::ALL,
            max_width: 100,
            max_height: 100,
            max_pixels: 10_000,
            pin: None,
            clipboard: myxterm_vnc::proto::ClipboardMode::Text,
        }))
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// What the helper wrote to stdout, as events.
    fn events(v: &RefCell<Vec<u8>>) -> Vec<Event> {
        let v = v.borrow();
        let mut out = Vec::new();
        let mut at = 0;
        while at < v.len() {
            let len = u32::from_le_bytes(v[at..at + 4].try_into().unwrap()) as usize;
            out.push(Event::decode(v[at + 4], &v[at + 5..at + 4 + len]).unwrap());
            at += 4 + len;
        }
        out
    }

    #[test]
    fn wire_frames_are_refused_without_a_relay() {
        let ring = Ring::new();
        assert!(
            ring.route(Command::Wire(vec![1])).is_err(),
            "before Connect"
        );
        let ring = Ring::new();
        assert!(ring.route(connect(Transport::Tcp)).unwrap().is_some());
        assert!(ring.route(Command::Wire(vec![1])).is_err());
        assert!(ring.route(Command::WireEnd).is_err());
        assert!(ring.route(Command::WireAck { bytes: 1 }).is_err());
        assert!(matches!(
            ring.route(Command::Refresh),
            Ok(Some(Command::Refresh))
        ));
    }

    #[test]
    fn the_app_breaking_the_window_or_the_end_is_a_violation() {
        let ring = Ring::new();
        ring.route(connect(Transport::Relay)).unwrap();
        let full = vec![0u8; proto::MAX_WIRE as usize];
        for _ in 0..(proto::WIRE_WINDOW_IN / proto::MAX_WIRE) {
            assert!(ring.route(Command::Wire(full.clone())).unwrap().is_none());
        }
        assert!(ring.route(Command::Wire(vec![1])).is_err(), "past 1 MiB");
        assert!(ring.route(Command::Wire(Vec::new())).is_err(), "empty");
        assert!(
            ring.route(Command::WireAck { bytes: 1 }).is_err(),
            "nothing was sent"
        );
        ring.route(Command::WireEnd).unwrap();
        assert!(ring.route(Command::WireEnd).is_err(), "twice");
    }

    /// Reads see the bytes in order whatever the split, acks follow the quarter/empty rule, and the end of the wire
    /// is the end of the stream.
    #[test]
    fn reads_drain_the_ring_in_order_and_ack_what_was_consumed() {
        let ring = Ring::new();
        ring.route(connect(Transport::Relay)).unwrap();
        let data: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();
        for c in data.chunks(7_000) {
            ring.route(Command::Wire(c.to_vec())).unwrap();
        }
        ring.route(Command::WireEnd).unwrap();
        let out = Rc::new(RefCell::new(Vec::new()));
        let mut io = RelayIo {
            ring: ring.clone(),
            sink: out.clone(),
        };
        let mut got = Vec::new();
        rt().block_on(async {
            let mut b = [0u8; 3_333];
            loop {
                let n = io.read(&mut b).await.unwrap();
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&b[..n]);
            }
        });
        assert_eq!(got, data);
        let acked: u32 = events(&out)
            .iter()
            .map(|e| match e {
                Event::WireAck { bytes } => *bytes,
                e => panic!("{e:?}"),
            })
            .sum();
        assert_eq!(acked, 40_000, "every consumed byte acked once");
    }

    /// Writes go out as wire events within the 64 KiB credit and wait for acks beyond it.
    #[test]
    fn writes_stop_at_the_credit_and_resume_on_acks() {
        let ring = Ring::new();
        ring.route(connect(Transport::Relay)).unwrap();
        let out = Rc::new(RefCell::new(Vec::new()));
        let mut io = RelayIo {
            ring: ring.clone(),
            sink: out.clone(),
        };
        let big = vec![7u8; proto::WIRE_WINDOW_OUT as usize + 100];
        rt().block_on(async {
            let stuck =
                tokio::time::timeout(std::time::Duration::from_millis(100), io.write_all(&big))
                    .await;
            assert!(stuck.is_err(), "no credit for the last 100 bytes");
        });
        let sent: usize = events(&out)
            .iter()
            .map(|e| match e {
                Event::Wire(b) => {
                    assert!(b.len() <= proto::MAX_WIRE as usize);
                    b.len()
                }
                e => panic!("{e:?}"),
            })
            .sum();
        assert_eq!(sent, proto::WIRE_WINDOW_OUT as usize);
        ring.route(Command::WireAck { bytes: 1000 }).unwrap();
        rt().block_on(async { io.write_all(&[1; 100]).await.unwrap() });
        assert!(matches!(events(&out).last(), Some(Event::Wire(b)) if b.len() == 100));
    }
}
