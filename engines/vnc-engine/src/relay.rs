//! The wire messages of this engine's relayed connection ([`Transport::Relay`], ADR-0014 point 13) and where they go: the
//! connection itself is [`myxterm_helper::wire`], shared with the RDP engine.

use std::cell::RefCell;
use std::io::{self, Write};
use std::rc::Rc;

use myxterm_helper::wire::{self, Ring};
use myxterm_remote_display::relay::Violation;
use myxterm_vnc::proto::{Command, Transport};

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

impl wire::Sink for Shared {
    fn frame(&self, tag: u8, payload: &[u8]) -> io::Result<()> {
        wire::write_frame(&mut *self.0.borrow_mut(), tag, payload)
    }
}

/// The relayed connection of this engine.
pub type RelayIo = wire::RelayIo<Shared>;

/// The stdin thread's routing: wire frames go into the ring (`Ok(None)`), everything else on to the loop.
pub fn route(ring: &Ring, c: Command) -> Result<Option<Command>, Violation> {
    match c {
        Command::Connect(ref r) => {
            ring.requested(matches!(r.transport, Transport::Relay));
            return Ok(Some(c));
        }
        Command::Wire(b) => ring.data(&b)?,
        Command::WireAck { bytes } => ring.acked(bytes)?,
        Command::WireEnd => ring.end()?,
        c => return Ok(Some(c)),
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_vnc::proto::{self, Event, Request, allowed};
    use std::sync::Arc;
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
            fast: false,
            clipboard: false,
            account_first: false,
        }))
    }

    fn new_ring() -> Arc<Ring> {
        Ring::new(proto::WIRE)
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
        let ring = new_ring();
        assert!(
            route(&ring, Command::Wire(vec![1])).is_err(),
            "before Connect"
        );
        let ring = new_ring();
        assert!(route(&ring, connect(Transport::Tcp)).unwrap().is_some());
        assert!(route(&ring, Command::Wire(vec![1])).is_err());
        assert!(route(&ring, Command::WireEnd).is_err());
        assert!(route(&ring, Command::WireAck { bytes: 1 }).is_err());
        assert!(matches!(
            route(&ring, Command::Refresh),
            Ok(Some(Command::Refresh))
        ));
    }

    #[test]
    fn the_app_breaking_the_window_or_the_end_is_a_violation() {
        let ring = new_ring();
        route(&ring, connect(Transport::Relay)).unwrap();
        let full = vec![0u8; proto::MAX_WIRE as usize];
        for _ in 0..(proto::WIRE_WINDOW_IN / proto::MAX_WIRE) {
            assert!(route(&ring, Command::Wire(full.clone())).unwrap().is_none());
        }
        assert!(route(&ring, Command::Wire(vec![1])).is_err(), "past 1 MiB");
        assert!(route(&ring, Command::Wire(Vec::new())).is_err(), "empty");
        assert!(
            route(&ring, Command::WireAck { bytes: 1 }).is_err(),
            "nothing was sent"
        );
        route(&ring, Command::WireEnd).unwrap();
        assert!(route(&ring, Command::WireEnd).is_err(), "twice");
    }

    /// Reads see the bytes in order whatever the split, acks follow the quarter/empty rule, and the end of the wire
    /// is the end of the stream.
    #[test]
    fn reads_drain_the_ring_in_order_and_ack_what_was_consumed() {
        let ring = new_ring();
        route(&ring, connect(Transport::Relay)).unwrap();
        let data: Vec<u8> = (0..40_000u32).map(|i| (i % 251) as u8).collect();
        for c in data.chunks(7_000) {
            route(&ring, Command::Wire(c.to_vec())).unwrap();
        }
        route(&ring, Command::WireEnd).unwrap();
        let out = Rc::new(RefCell::new(Vec::new()));
        let mut io = RelayIo {
            ring: ring.clone(),
            sink: Shared(out.clone()),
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
        let ring = new_ring();
        route(&ring, connect(Transport::Relay)).unwrap();
        let out = Rc::new(RefCell::new(Vec::new()));
        let mut io = RelayIo {
            ring: ring.clone(),
            sink: Shared(out.clone()),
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
        route(&ring, Command::WireAck { bytes: 1000 }).unwrap();
        rt().block_on(async { io.write_all(&[1; 100]).await.unwrap() });
        assert!(matches!(events(&out).last(), Some(Event::Wire(b)) if b.len() == 100));
    }
}
