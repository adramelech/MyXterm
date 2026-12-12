//! Server bytes relayed through the app (ADR-0014 point 13, review VNC-TUNNEL-R1 M1): for a tunnelled session the
//! app runs `ssh -W` itself and relays its stdio to the helper as counted pipe frames, so the helper never gets an
//! address, a socket or `SSH_AUTH_SOCK`.
//!
//! - [`Flow`] is the credit accounting of one direction, the same on both sides of the pipe: a sender never has more
//!   than the window un-acked; a receiver acks once a quarter of the window was consumed or its buffer ran empty.
//!   Anything else (past the window, an ack for more than was sent) is a [`Violation`] and ends the session.
//! - [`Wire`] is what the supervisor's reader and writer threads and the two relay threads share. The reader hands
//!   the helper's wire frames to it (they never reach the UI's event queue); the writer takes its frames only when no
//!   control frame is waiting, one at a time, and drops them after a disconnect.
//! - [`Relay`] is the app's handle: [`Relay::pump_out`] (ssh's stdout → helper) and [`Relay::pump_in`] (helper →
//!   ssh's stdin) are the bodies of the two relay threads, over any `Read`/`Write` (tests use pipes and buffers).
//!
//! Only std: this crate is also built under the RDP helper's own lockfile.

use crate::supervisor::Frame;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// A broken credit or size rule: the session ends (the helper is killed, the tunnel closed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Violation(pub &'static str);

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// Credit accounting of one direction. One value per direction and side; the same type sends and receives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flow {
    window: u32,
    /// Sender: sent and not yet acked. Receiver: received and not yet acked (held + consumed-unacked).
    outstanding: u32,
    /// Receiver: received and not yet consumed.
    held: u32,
    /// Receiver: consumed and not yet acked.
    unacked: u32,
}

impl Flow {
    pub const fn new(window: u32) -> Flow {
        Flow {
            window,
            outstanding: 0,
            held: 0,
            unacked: 0,
        }
    }

    pub fn window(&self) -> u32 {
        self.window
    }

    /// Sender: how many more bytes may go out now.
    pub fn credit(&self) -> u32 {
        self.window.saturating_sub(self.outstanding)
    }

    /// Sender: `n` bytes went out.
    pub fn sent(&mut self, n: u32) -> Result<(), Violation> {
        if n > self.credit() {
            return Err(Violation("more than the window sent"));
        }
        self.outstanding += n;
        Ok(())
    }

    /// Sender: the peer acked `n` bytes.
    pub fn acked(&mut self, n: u32) -> Result<(), Violation> {
        if n == 0 || n > self.outstanding {
            return Err(Violation("an ack for more than was sent"));
        }
        self.outstanding -= n;
        Ok(())
    }

    /// Receiver: `n` bytes arrived.
    pub fn received(&mut self, n: u32) -> Result<(), Violation> {
        if n > self.credit() {
            return Err(Violation("more than the window received"));
        }
        self.outstanding += n;
        self.held += n;
        Ok(())
    }

    /// Receiver: `n` of the held bytes were consumed; `empty` = nothing is held any more. Returns the ack to send,
    /// if one is due (a quarter of the window consumed, or the buffer ran empty).
    pub fn consumed(&mut self, n: u32, empty: bool) -> Option<u32> {
        let n = n.min(self.held);
        self.held -= n;
        self.unacked += n;
        if self.unacked > 0 && (self.unacked >= self.window / 4 || empty) {
            let ack = self.unacked;
            self.unacked = 0;
            self.outstanding -= ack;
            return Some(ack);
        }
        None
    }

    /// Receiver: bytes received and not yet consumed.
    pub fn held(&self) -> u32 {
        self.held
    }
}

/// The wire messages of one protocol and their limits (for VNC: `myxterm_vnc::proto::WIRE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WireSpec {
    /// App → helper: 1..=`max` server bytes.
    pub data_cmd: u8,
    /// App → helper: `u32` helper bytes written to the server side.
    pub ack_cmd: u8,
    /// App → helper: the server side ended cleanly.
    pub end_cmd: u8,
    /// Helper → app: 1..=`max` client bytes.
    pub data_event: u8,
    /// Helper → app: `u32` server bytes consumed.
    pub ack_event: u8,
    /// Most bytes in one wire frame.
    pub max: u32,
    /// Server → helper window.
    pub window_in: u32,
    /// Helper → server window.
    pub window_out: u32,
}

impl WireSpec {
    pub fn is_event(&self, tag: u8) -> bool {
        tag == self.data_event || tag == self.ack_event
    }
}

fn frame(tag: u8, payload: &[u8]) -> Frame {
    let mut v = Zeroizing::new(Vec::with_capacity(5 + payload.len()));
    v.extend_from_slice(
        &u32::try_from(1 + payload.len())
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    v.push(tag);
    v.extend_from_slice(payload);
    v
}

struct State {
    /// Server bytes sent to the helper (sender, `window_in`).
    to_helper: Flow,
    /// Helper bytes for the server (receiver, `window_out`).
    from_helper: Flow,
    /// The one data frame waiting for the writer.
    slot: Option<Frame>,
    /// Bytes to ack to the helper, coalesced.
    ack: u32,
    /// WireEnd asked for and not yet taken by the writer.
    end: bool,
    /// Helper bytes waiting for ssh's stdin (at most `window_out`, by the credit rule).
    queue: VecDeque<u8>,
    first_byte: bool,
    /// The reader ended: nothing more comes from the helper.
    helper_gone: bool,
    /// The writer ended: nothing more reaches the helper.
    writer_gone: bool,
    /// Both pumps stop now (what is queued for ssh is dropped).
    stopped: bool,
    /// `pump_in` finishes what is queued and returns (ssh's stdin closes).
    close_in: bool,
}

/// What the supervisor's threads and the relay threads share for one tunnelled session.
pub struct Wire {
    spec: WireSpec,
    m: Mutex<State>,
    cv: Condvar,
    /// The writer's input queue, to wake it (an empty frame) when a wire frame is ready; at most one in the queue.
    nudge: Mutex<Option<SyncSender<Frame>>>,
    nudged: AtomicBool,
}

impl Wire {
    pub fn new(spec: WireSpec) -> Wire {
        Wire {
            spec,
            m: Mutex::new(State {
                to_helper: Flow::new(spec.window_in),
                from_helper: Flow::new(spec.window_out),
                slot: None,
                ack: 0,
                end: false,
                queue: VecDeque::new(),
                first_byte: false,
                helper_gone: false,
                writer_gone: false,
                stopped: false,
                close_in: false,
            }),
            cv: Condvar::new(),
            nudge: Mutex::new(None),
            nudged: AtomicBool::new(false),
        }
    }

    pub fn spec(&self) -> &WireSpec {
        &self.spec
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.m.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn wait<'a>(&self, g: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        self.cv.wait(g).unwrap_or_else(|p| p.into_inner())
    }

    /// The writer's queue, woken with an empty frame (never written) when a wire frame is ready.
    pub(crate) fn set_nudge(&self, tx: Option<SyncSender<Frame>>) {
        *self.nudge.lock().unwrap_or_else(|p| p.into_inner()) = tx;
    }

    fn wake_writer(&self) {
        if self.nudged.swap(true, Ordering::AcqRel) {
            return;
        }
        let g = self.nudge.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(tx) = g.as_ref()
            && tx.try_send(Zeroizing::new(Vec::new())).is_err()
        {
            // Full: the writer is awake and checks the wire before it sleeps. No nudge is queued, so the next
            // wake-up must try again (a flag left set would let the writer sleep with a wire frame waiting).
            self.nudged.store(false, Ordering::Release);
        }
    }

    /// Writer: the nudge was taken.
    pub(crate) fn nudge_taken(&self) {
        self.nudged.store(false, Ordering::Release);
    }

    /// Writer: the next wire frame, if any: an ack first, then the data frame, then the end (after all data).
    #[doc(hidden)]
    pub fn take(&self) -> Option<Frame> {
        let mut g = self.lock();
        if g.ack > 0 {
            let n = std::mem::take(&mut g.ack);
            return Some(frame(self.spec.ack_cmd, &n.to_le_bytes()));
        }
        if let Some(f) = g.slot.take() {
            self.cv.notify_all();
            return Some(f);
        }
        if g.end {
            g.end = false;
            return Some(frame(self.spec.end_cmd, &[]));
        }
        None
    }

    /// Writer: it ended (stdin closed); nothing more reaches the helper.
    #[doc(hidden)]
    pub fn writer_gone(&self) {
        self.lock().writer_gone = true;
        self.set_nudge(None);
        self.cv.notify_all();
    }

    /// Reader: the helper's output ended.
    #[doc(hidden)]
    pub fn helper_gone(&self) {
        self.lock().helper_gone = true;
        self.set_nudge(None);
        self.cv.notify_all();
    }

    /// Reader: one wire frame from the helper.
    #[doc(hidden)]
    pub fn event(&self, tag: u8, payload: &[u8]) -> Result<(), Violation> {
        let mut g = self.lock();
        if tag == self.spec.data_event {
            let n = u32::try_from(payload.len()).unwrap_or(u32::MAX);
            if n == 0 || n > self.spec.max {
                return Err(Violation("a wire frame of a bad size"));
            }
            g.from_helper.received(n)?;
            if !g.stopped {
                g.queue.extend(payload);
            }
        } else {
            let b: [u8; 4] = payload
                .try_into()
                .map_err(|_| Violation("a wire ack of a bad size"))?;
            g.to_helper.acked(u32::from_le_bytes(b))?;
        }
        self.cv.notify_all();
        Ok(())
    }
}

/// How [`Relay::pump_out`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutEnd {
    /// ssh's stdout ended (EOF).
    Eof,
    /// Reading ssh's stdout failed.
    Error,
    /// The helper side went away or the relay was stopped first.
    Stopped,
}

/// The app's handle on one tunnelled session's relay.
#[derive(Clone)]
pub struct Relay(pub(crate) std::sync::Arc<Wire>);

impl Relay {
    /// A relay without a helper (tests: the wire is driven by hand through [`Relay::wire`]).
    pub fn new(spec: WireSpec) -> Relay {
        Relay(std::sync::Arc::new(Wire::new(spec)))
    }

    #[doc(hidden)]
    pub fn wire(&self) -> &Wire {
        &self.0
    }

    /// Body of the `vnc-ssh-out` thread: ssh's stdout → wire frames for the helper, within the credit. Waits for
    /// credit before each read, so a helper that stops acking stops the reading (ssh then stops reading its server).
    pub fn pump_out(&self, mut r: impl Read) -> OutEnd {
        let w = &*self.0;
        let mut buf = vec![0u8; w.spec.max as usize];
        loop {
            let room = {
                let mut g = w.lock();
                loop {
                    if g.stopped || g.helper_gone || g.writer_gone {
                        return OutEnd::Stopped;
                    }
                    if g.to_helper.credit() > 0 {
                        break g.to_helper.credit().min(w.spec.max) as usize;
                    }
                    g = w.wait(g);
                }
            };
            let n = match r.read(&mut buf[..room]) {
                Ok(0) => return OutEnd::Eof,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return OutEnd::Error,
            };
            let f = frame(w.spec.data_cmd, &buf[..n]);
            let mut g = w.lock();
            while g.slot.is_some() && !(g.stopped || g.helper_gone || g.writer_gone) {
                g = w.wait(g);
            }
            if g.stopped || g.helper_gone || g.writer_gone {
                return OutEnd::Stopped;
            }
            // Credit only grows between the check and here (acks), so this never fails.
            if g.to_helper.sent(n as u32).is_err() {
                return OutEnd::Stopped;
            }
            g.first_byte = true;
            g.slot = Some(f);
            drop(g);
            w.wake_writer();
        }
    }

    /// Body of the `vnc-ssh-in` thread: the helper's bytes → ssh's stdin, an ack after each write. Returns when the
    /// helper is gone and everything it sent was written, at [`Relay::close_in`] (after writing what is queued), at
    /// [`Relay::stop`], or when the write fails. The caller drops the writer then: ssh's stdin closes.
    pub fn pump_in(&self, mut out: impl Write) -> io::Result<()> {
        let w = &*self.0;
        let mut chunk = Vec::with_capacity(w.spec.max as usize);
        loop {
            {
                let mut g = w.lock();
                loop {
                    if g.stopped {
                        return Ok(());
                    }
                    if !g.queue.is_empty() {
                        break;
                    }
                    if g.helper_gone || g.close_in {
                        return Ok(());
                    }
                    g = w.wait(g);
                }
                let n = g.queue.len().min(w.spec.max as usize);
                chunk.clear();
                chunk.extend(g.queue.drain(..n));
            }
            out.write_all(&chunk)?;
            out.flush()?;
            let mut g = w.lock();
            let empty = g.queue.is_empty();
            let ack = g.from_helper.consumed(chunk.len() as u32, empty);
            if let Some(a) = ack
                && !g.writer_gone
            {
                g.ack = g.ack.saturating_add(a);
                drop(g);
                w.wake_writer();
            }
        }
    }

    /// Whether at least one byte from ssh's stdout was relayed.
    pub fn first_byte(&self) -> bool {
        self.0.lock().first_byte
    }

    /// Whether the helper's output ended (its reader is done).
    pub fn helper_gone(&self) -> bool {
        self.0.lock().helper_gone
    }

    /// Waits up to `limit` for the helper's output to end; whether it did.
    pub fn wait_helper_gone(&self, limit: Duration) -> bool {
        let w = &*self.0;
        let deadline = Instant::now() + limit;
        let mut g = w.lock();
        while !g.helper_gone {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            g =
                w.cv.wait_timeout(g, left)
                    .unwrap_or_else(|p| p.into_inner())
                    .0;
        }
        true
    }

    /// ssh's stdout ended and the app decided it was clean: the helper gets `WireEnd` after the last data frame.
    /// Never without a server byte (review VNC-TUNNEL-R2 S1): `false` and nothing is sent then.
    pub fn end(&self) -> bool {
        let mut g = self.0.lock();
        if !g.first_byte || g.writer_gone || g.stopped {
            return false;
        }
        g.end = true;
        drop(g);
        self.0.wake_writer();
        true
    }

    /// `pump_in` writes what is queued and returns (ssh's stdin closes).
    pub fn close_in(&self) {
        self.0.lock().close_in = true;
        self.0.cv.notify_all();
    }

    /// Both pumps stop at once; what is queued for ssh is dropped.
    pub fn stop(&self) {
        let mut g = self.0.lock();
        g.stopped = true;
        g.queue.clear();
        g.slot = None;
        drop(g);
        self.0.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: WireSpec = WireSpec {
        data_cmd: 0x40,
        ack_cmd: 0x41,
        end_cmd: 0x42,
        data_event: 0xA0,
        ack_event: 0xA1,
        max: 16,
        window_in: 64,
        window_out: 32,
    };

    #[test]
    fn a_sender_never_has_more_than_the_window_out() {
        let mut f = Flow::new(64);
        assert_eq!(f.credit(), 64);
        f.sent(60).unwrap();
        assert_eq!(f.credit(), 4);
        assert!(f.sent(5).is_err(), "past the window");
        f.sent(4).unwrap();
        assert_eq!(f.credit(), 0);
        f.acked(16).unwrap();
        assert_eq!(f.credit(), 16);
        assert!(f.acked(49).is_err(), "an ack for more than was sent");
        assert!(f.acked(0).is_err(), "an empty ack");
        f.acked(48).unwrap();
        assert_eq!(f.credit(), 64);
    }

    #[test]
    fn a_receiver_acks_at_a_quarter_or_when_its_buffer_runs_empty() {
        let mut f = Flow::new(64);
        f.received(40).unwrap();
        assert!(f.received(25).is_err(), "past the window");
        assert_eq!(f.consumed(8, false), None, "under a quarter, not empty");
        assert_eq!(f.consumed(8, false), Some(16), "a quarter");
        assert_eq!(f.consumed(4, true), Some(4), "empty");
        assert_eq!(f.held(), 20);
        assert_eq!(f.credit(), 64 - 20);
    }

    /// Property: whatever the split of sends and consumes, both sides stay within the window and every byte is
    /// acked exactly once.
    #[test]
    fn sender_and_receiver_agree_under_any_schedule() {
        let mut seed = 0x2545_F491_4F6C_DD1Du64;
        let mut rnd = |m: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % u64::from(m)) as u32
        };
        for window in [4u32, 7, 64, 1 << 20] {
            let (mut tx, mut rx) = (Flow::new(window), Flow::new(window));
            let (mut sent, mut acked) = (0u64, 0u64);
            for _ in 0..5000 {
                if rnd(2) == 0 && tx.credit() > 0 {
                    let n = 1 + rnd(tx.credit());
                    tx.sent(n).unwrap();
                    rx.received(n).unwrap();
                    sent += u64::from(n);
                } else if rx.held() > 0 {
                    let n = 1 + rnd(rx.held());
                    let empty = n == rx.held();
                    if let Some(a) = rx.consumed(n, empty) {
                        tx.acked(a).unwrap();
                        acked += u64::from(a);
                    }
                }
                assert!(window - tx.credit() <= window);
                assert_eq!(tx.credit(), rx.credit());
            }
            let rest = rx.held();
            if rest > 0 {
                let a = rx.consumed(rest, true).unwrap();
                tx.acked(a).unwrap();
                acked += u64::from(a);
            }
            assert_eq!(sent, acked, "window {window}");
            assert_eq!(tx.credit(), window);
        }
    }

    fn data(w: &Wire, n: usize, b: u8) -> Result<(), Violation> {
        w.event(SPEC.data_event, &vec![b; n])
    }

    #[test]
    fn the_helper_breaking_the_rules_is_a_violation() {
        let r = Relay::new(SPEC);
        let w = r.wire();
        assert!(data(w, 0, 1).is_err(), "empty");
        assert!(data(w, 17, 1).is_err(), "over max");
        data(w, 16, 1).unwrap();
        data(w, 16, 1).unwrap();
        assert!(data(w, 1, 1).is_err(), "past the window");
        assert!(
            w.event(SPEC.ack_event, &1u32.to_le_bytes()).is_err(),
            "nothing was sent"
        );
        assert!(w.event(SPEC.ack_event, &[1, 0]).is_err(), "short ack");
    }

    #[test]
    fn pump_in_writes_the_helpers_bytes_and_acks_them() {
        let r = Relay::new(SPEC);
        let w = r.wire();
        data(w, 5, b'a').unwrap();
        data(w, 3, b'b').unwrap();
        w.helper_gone();
        let mut out = Vec::new();
        r.pump_in(&mut out).unwrap();
        assert_eq!(out, b"aaaaabbb");
        let ack = w.take().expect("an ack");
        assert_eq!(&ack[..], &[5, 0, 0, 0, SPEC.ack_cmd, 8, 0, 0, 0]);
        assert!(w.take().is_none());
    }

    #[test]
    fn pump_out_stops_at_the_window_and_resumes_on_acks() {
        let r = Relay::new(SPEC);
        let input: Vec<u8> = (0..100u8).collect();
        let pump = {
            let r = r.clone();
            let input = input.clone();
            std::thread::spawn(move || r.pump_out(&input[..]))
        };
        let w = r.wire();
        let mut got = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while got.len() < 100 {
            assert!(Instant::now() < deadline, "stuck at {}", got.len());
            match w.take() {
                Some(f) => {
                    assert_eq!(f[4], SPEC.data_cmd);
                    let n = f.len() - 5;
                    assert!((1..=16).contains(&n));
                    got.extend_from_slice(&f[5..]);
                    let unacked = got.len() as u32 - acked_total(w);
                    assert!(unacked <= SPEC.window_in, "{unacked}");
                }
                None => {
                    // The helper consumes everything delivered so far.
                    let unacked = got.len() as u32 - acked_total(w);
                    if unacked > 0 {
                        w.event(SPEC.ack_event, &unacked.to_le_bytes()).unwrap();
                        ACKED.with(|a| a.set(a.get() + unacked));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        assert_eq!(pump.join().unwrap(), OutEnd::Eof);
        assert_eq!(got, input);
        assert!(r.first_byte());
        assert!(r.end());
        assert_eq!(&w.take().unwrap()[..], &[1, 0, 0, 0, SPEC.end_cmd]);
    }

    thread_local! {
        static ACKED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }
    fn acked_total(_: &Wire) -> u32 {
        ACKED.with(|a| a.get())
    }

    #[test]
    fn no_wire_end_without_a_server_byte() {
        let r = Relay::new(SPEC);
        assert_eq!(r.pump_out(&b""[..]), OutEnd::Eof);
        assert!(!r.first_byte());
        assert!(!r.end());
        assert!(r.wire().take().is_none());
    }

    #[test]
    fn a_gone_helper_stops_pump_out_and_stop_drops_what_is_queued() {
        let r = Relay::new(SPEC);
        r.wire().helper_gone();
        assert_eq!(r.pump_out(&b"abc"[..]), OutEnd::Stopped);
        let r = Relay::new(SPEC);
        data(r.wire(), 4, 1).unwrap();
        r.stop();
        let mut out = Vec::new();
        r.pump_in(&mut out).unwrap();
        assert!(out.is_empty());
    }

    /// Review VNC-TUNNEL-GATE B1: a wire frame that becomes ready while the writer's queue is full still gets written,
    /// and so does the next one, with no control input to wake the writer: the wake-up flag never sticks.
    #[test]
    fn a_wake_up_on_a_full_queue_never_leaves_the_writer_asleep() {
        use crate::supervisor::{Hangup, writer_wired};
        use std::sync::Arc;

        /// The helper's stdin: the first write waits at the gate, everything is collected.
        struct Gated {
            gate: Arc<(Mutex<bool>, Condvar)>,
            entered: Arc<AtomicBool>,
            out: Arc<Mutex<Vec<u8>>>,
        }
        impl Write for Gated {
            fn write(&mut self, b: &[u8]) -> io::Result<usize> {
                self.entered.store(true, Ordering::Release);
                let mut open = self.gate.0.lock().unwrap();
                while !*open {
                    open = self.gate.1.wait(open).unwrap();
                }
                self.out.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let has = |out: &Mutex<Vec<u8>>, what: &[u8]| {
            out.lock().unwrap().windows(what.len()).any(|w| w == what)
        };
        let within = |what: &str, f: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(1);
            while !f() {
                assert!(Instant::now() < deadline, "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        let relay = Relay::new(SPEC);
        let (tx, rx) = std::sync::mpsc::sync_channel::<Frame>(2);
        relay.0.set_nudge(Some(tx.clone()));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let entered = Arc::new(AtomicBool::new(false));
        let out = Arc::new(Mutex::new(Vec::new()));
        let pipe = Gated {
            gate: gate.clone(),
            entered: entered.clone(),
            out: out.clone(),
        };
        let r = relay.clone();
        let writer = std::thread::spawn(move || {
            let hangup = Hangup::default();
            writer_wired(
                pipe,
                rx,
                &hangup,
                || Zeroizing::new(vec![0xEE]),
                Some(r.wire()),
            );
        });
        // The writer takes one control frame and waits at the gate; two more fill its queue.
        tx.send(Zeroizing::new(b"ctl-a".to_vec())).unwrap();
        within("the writer took the first frame", &|| {
            entered.load(Ordering::Acquire)
        });
        tx.send(Zeroizing::new(b"ctl-b".to_vec())).unwrap();
        tx.send(Zeroizing::new(b"ctl-c".to_vec())).unwrap();
        // A wire frame is ready now: its wake-up finds the queue full.
        assert_eq!(relay.pump_out(&b"first"[..]), OutEnd::Eof);
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        within("the first wire frame", &|| has(&out, b"first"));
        // Idle now, no control input: the next wire frame must still wake the writer.
        assert_eq!(relay.pump_out(&b"second"[..]), OutEnd::Eof);
        within("the second wire frame", &|| has(&out, b"second"));
        relay.0.set_nudge(None);
        drop(tx);
        writer.join().unwrap();
    }
}
