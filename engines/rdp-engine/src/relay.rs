//! The wire messages of this engine's relayed connection (PROTO-113: RDP through a saved SSH session) and where they go.
//! The connection itself is [`myxterm_helper::wire`], shared with the VNC engine: the app carries the bytes, this process
//! never dials and never learns an address. TLS, the certificate check against the real computer's name and the sign-in
//! are the same as over a socket.

use std::io::{self, BufWriter, Write};
use std::sync::{Arc, Mutex, MutexGuard};

use myxterm_helper::Offer;
use myxterm_helper::wire::{self, Ring};
use myxterm_rdp::proto::Command;
use myxterm_remote_display::relay::Violation;

type Pipe = BufWriter<Box<dyn Write + Send>>;

/// The helper's stdout, shared by the session's events and the relay's frames. Every frame is written whole within one
/// call, with no await in between, so frames never interleave.
#[derive(Clone)]
pub struct Shared(Arc<Mutex<Pipe>>);

impl Shared {
    pub fn new(capacity: usize, w: Box<dyn Write + Send>) -> Shared {
        Shared(Arc::new(Mutex::new(BufWriter::with_capacity(capacity, w))))
    }

    /// For many writes in a row. Nothing else of this process waits for it: there is one thread that writes.
    pub fn lock(&self) -> MutexGuard<'_, Pipe> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl wire::Sink for Shared {
    fn frame(&self, tag: u8, payload: &[u8]) -> io::Result<()> {
        wire::write_frame(&mut *self.lock(), tag, payload)
    }
}

/// The relayed connection of this engine.
pub type RelayIo = wire::RelayIo<Shared>;

/// The stdin thread's routing: wire frames go into the ring (`Ok(None)`), everything else on to the session.
fn route(ring: &Ring, c: Command) -> Result<Option<Command>, Violation> {
    match c {
        Command::Connect(ref r) => {
            ring.requested(r.relayed);
            return Ok(Some(c));
        }
        Command::Wire(b) => ring.data(&b)?,
        Command::WireAck { bytes } => ring.acked(bytes)?,
        Command::WireEnd => ring.end()?,
        c => return Ok(Some(c)),
    }
    Ok(None)
}

/// Wire frames never wait in the command queue; a broken wire rule ends the helper.
pub fn with_wire(
    ring: Arc<Ring>,
    mut offer: impl FnMut(Command) -> Offer<Command>,
) -> impl FnMut(Command) -> Offer<Command> {
    move |c| match route(&ring, c) {
        Ok(Some(c)) => offer(c),
        Ok(None) => Offer::Sent,
        Err(_) => Offer::Closed,
    }
}
