//! A copy of a session's received bytes for observers outside the terminal (session logging, TERM-014; the words the
//! user watches for, AUTO-101; a recording, REC-001), and the
//! input lock that goes with it.
//!
//! The UI installs or removes the observer through a mailbox ([`Tee`]); the I/O thread owns the active observer
//! ([`TeeReader`]) and picks up a change at its next chunk. The UI therefore never waits for the I/O thread, and the
//! I/O thread never takes a lock the UI could hold for long (one uncontended mutex only when the flag says a change
//! is waiting). Per chunk and observer the cost is one relaxed atomic load plus the call: no allocation, no copy here.
//! The observer gets exactly the chunk the VT parser gets next, in order. Locally drawn status lines (connecting,
//! disconnected, a reconnect prelude) are not received bytes and are never passed on.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// Gets every chunk of received output. Runs on the session's I/O thread, possibly while the VT engine holds the
/// terminal: it must not block and must not allocate per byte.
pub type OutputSink = Box<dyn FnMut(&[u8]) + Send>;

/// Which observer.
#[derive(Clone, Copy)]
pub(crate) enum For {
    /// The session log.
    Log = 0,
    /// "Tell me when it appears" (AUTO-101).
    Watch = 1,
    /// The recording (REC-001).
    Record = 2,
}

/// A mailbox for the next observer.
#[derive(Default)]
struct Mailbox {
    changed: AtomicBool,
    pending: Mutex<Option<Option<OutputSink>>>,
}

/// The UI side: a mailbox for each observer.
#[derive(Default)]
pub(crate) struct Tee {
    boxes: [Mailbox; 3],
    /// Bytes received so far.
    seen: AtomicU64,
    guarding: AtomicBool,
    guard: Mutex<Guard>,
}

/// What goes to the observers where a secret was echoed.
pub(crate) const NOT_LOGGED: &[u8] = b"[not logged]";
/// Most output held back while a secret may be echoed. A program that says more than this has read it already.
const HELD_MAX: usize = 64 * 1024;
/// A shorter secret is a common word or number: it counts as echoed only right at the start.
pub(crate) const SHORT: usize = 6;

/// AUTO-107: a secret was just written to the remote side. What comes back is held back from the observers for a moment,
/// so an echo of it never gets into a log. The terminal itself isn't delayed.
///
/// An observer that begins with the screen as it is (a recording does) could still draw the echo from there. So the I/O
/// thread lets every observer begin before the first byte that is held back, and takes on no new one until the UI says
/// that the screen is clean, too ([`Tee::open`]).
#[derive(Default)]
struct Guard {
    /// The secret and when the time is over.
    secret: Option<(Zeroizing<Vec<u8>>, Instant)>,
    held: Zeroizing<Vec<u8>>,
    echoed: bool,
    /// The time is over or it was too much: the observers get what comes.
    flows: bool,
    /// The UI is done with the screen.
    open: bool,
}

impl Guard {
    /// Takes the secret out of what is held back.
    fn clean(&mut self) {
        if let Some((secret, _)) = &self.secret
            && let Some(clean) = without(&self.held, secret)
        {
            self.held = clean;
            self.echoed = true;
        }
    }
}

/// `text` with [`NOT_LOGGED`] for each `secret` in it; `None`: it isn't in there. Escape sequences between its letters
/// don't hide it.
fn without(text: &[u8], secret: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let shown = Zeroizing::new(printed(text));
    let hit = |at: usize| {
        !secret.is_empty()
            && (shown.get(at..at + secret.len()))
                .is_some_and(|w| w.iter().map(|(_, b)| b).eq(secret.iter()))
    };
    let mut out: Option<Zeroizing<Vec<u8>>> = None;
    let (mut at, mut done) = (0, 0);
    while at < shown.len() {
        if !hit(at) || (secret.len() < SHORT && at > 0) {
            at += 1;
            continue;
        }
        let out =
            out.get_or_insert_with(|| Zeroizing::new(Vec::with_capacity(text.len() * 2 + 16)));
        out.extend_from_slice(&text[done..shown[at].0]);
        out.extend_from_slice(NOT_LOGGED);
        at += secret.len();
        done = shown[at - 1].0 + 1;
    }
    let mut out = out?;
    out.extend_from_slice(&text[done..]);
    Some(out)
}

/// The bytes that aren't control characters or part of an escape sequence, with their places.
fn printed(text: &[u8]) -> Vec<(usize, u8)> {
    enum At {
        Text,
        Esc,
        /// `ESC [`: up to a letter.
        Csi,
        /// `ESC ]` and the like: up to BEL or ST.
        Osc,
    }
    let mut out = Vec::with_capacity(text.len());
    let mut state = At::Text;
    for (i, &b) in text.iter().enumerate() {
        state = match (state, b) {
            (_, 0x1b) => At::Esc,
            (At::Esc, b'[') => At::Csi,
            (At::Esc, b']' | b'P' | b'_' | b'^' | b'X') => At::Osc,
            (At::Csi, 0x40..=0x7e) | (At::Osc, 0x07) => At::Text,
            // `ESC (` and the like have one more character.
            (At::Esc, 0x20..=0x2f) => At::Esc,
            (At::Esc, _) => At::Text,
            (s @ (At::Csi | At::Osc), _) => s,
            (At::Text, b) => {
                if b >= 0x20 && b != 0x7f {
                    out.push((i, b));
                }
                At::Text
            }
        };
    }
    out
}

impl Tee {
    /// Bytes received so far.
    pub(crate) fn seen(&self) -> u64 {
        self.seen.load(Ordering::Acquire)
    }

    fn guard(&self) -> MutexGuard<'_, Guard> {
        self.guard.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Holds back what comes from now on, for at most `time`. Called before `secret` is written.
    pub(crate) fn hold(&self, secret: Zeroizing<Vec<u8>>, time: Duration) {
        let mut g = self.guard();
        g.clean();
        g.secret = Some((secret, Instant::now() + time));
        (g.echoed, g.flows, g.open) = (false, false, false);
        self.guarding.store(true, Ordering::Release);
    }

    /// The end of [`Self::hold`]: whether the secret came back, and the secret for a look at the screen. After that look
    /// comes [`Self::open`].
    pub(crate) fn judge(&self) -> (bool, Option<Zeroizing<Vec<u8>>>) {
        let mut g = self.guard();
        if !g.flows {
            g.clean();
        }
        (g.echoed, g.secret.take().map(|(s, _)| s))
    }

    /// The secret stood on the screen, and [`Self::judge`] didn't find it in what is held back: a program that draws its line
    /// again, say. Then none of that goes out. `false`: some of it has gone already.
    pub(crate) fn hide(&self) -> bool {
        let mut g = self.guard();
        if !g.flows {
            g.held = Zeroizing::new(NOT_LOGGED.to_vec());
            g.echoed = true;
        }
        !g.flows
    }

    /// The secret isn't on the screen any more. The bytes go to the observers with the next output, or when the session
    /// ends.
    pub(crate) fn open(&self) {
        let mut g = self.guard();
        g.secret = None;
        g.open = true;
    }

    /// The I/O thread, while something is held back: what the observers get now, and whether it is over.
    fn next(&self, bytes: &[u8]) -> (Zeroizing<Vec<u8>>, bool) {
        let mut g = self.guard();
        g.held.extend_from_slice(bytes);
        let over = (g.secret.as_ref()).is_some_and(|(_, until)| Instant::now() >= *until);
        if !g.flows && (over || g.held.len() > HELD_MAX) {
            g.clean();
            g.flows = true;
        }
        if g.open {
            self.guarding.store(false, Ordering::Release);
        } else if !g.flows {
            return (Zeroizing::default(), false);
        }
        (std::mem::take(&mut g.held), g.open)
    }

    pub(crate) fn set(&self, which: For, sink: Option<OutputSink>) {
        let b = &self.boxes[which as usize];
        *b.pending.lock().unwrap_or_else(|e| e.into_inner()) = Some(sink);
        b.changed.store(true, Ordering::Release);
    }
}

/// The I/O thread's side.
pub(crate) struct TeeReader {
    tee: Arc<Tee>,
    sinks: [Option<OutputSink>; 3],
    /// Something is held back, and every observer has begun.
    guarded: bool,
}

impl TeeReader {
    pub(crate) fn new(tee: Arc<Tee>) -> TeeReader {
        let sinks = [None, None, None];
        TeeReader {
            tee,
            sinks,
            guarded: false,
        }
    }

    pub(crate) fn observe(&mut self, bytes: &[u8]) {
        // Before the parser gets them: a look at the screen in between finds the count changed.
        self.tee
            .seen
            .fetch_add(bytes.len() as u64, Ordering::AcqRel);
        if !self.tee.guarding.load(Ordering::Acquire) {
            self.take_on();
            return self.give(bytes);
        }
        if !self.guarded {
            self.guarded = true;
            self.take_on();
            // One that begins with the screen draws it now, before the parser gets `bytes`.
            self.give(&[]);
        }
        let (now, over) = self.tee.next(bytes);
        self.guarded = !over;
        if !now.is_empty() {
            self.give(&now);
        }
    }

    /// The observers that the UI installed or removed since.
    fn take_on(&mut self) {
        for (b, sink) in self.tee.boxes.iter().zip(&mut self.sinks) {
            if b.changed.load(Ordering::Relaxed) && b.changed.swap(false, Ordering::AcqRel) {
                let next = b.pending.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(next) = next {
                    *sink = next;
                }
            }
        }
    }

    /// The only place that calls an observer.
    fn give(&mut self, bytes: &[u8]) {
        for s in self.sinks.iter_mut().flatten() {
            s(bytes);
        }
    }
}

impl Drop for TeeReader {
    fn drop(&mut self) {
        // The session is over; what was held back still belongs into the log.
        if self.tee.guarding.load(Ordering::Acquire) {
            self.tee.judge();
            self.tee.open();
            let (rest, _) = self.tee.next(&[]);
            if !rest.is_empty() {
                self.give(&rest);
            }
        }
    }
}

/// While set, nothing is written to the child or stream: user input, pastes and the terminal's own replies are
/// dropped. Shared with whoever decides (the session log's "lock input on failure").
pub type InputLock = Arc<AtomicBool>;

pub(crate) fn locked(lock: &AtomicBool) -> bool {
    lock.load(Ordering::Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;

    type Got = Arc<Mutex<Vec<u8>>>;

    /// An observer in mailbox `i`, and what it got. With a `screen` it begins with what stands there, as a recording does.
    fn observer(tee: &Tee, i: usize, screen: Option<Got>) -> Got {
        let got = Got::default();
        let (g, mut screen) = (got.clone(), screen);
        let sink: OutputSink = Box::new(move |b: &[u8]| {
            let mut g = g.lock().expect("log");
            if let Some(s) = screen.take() {
                g.extend_from_slice(&s.lock().expect("screen"));
            }
            g.extend_from_slice(b);
        });
        *tee.boxes[i].pending.lock().expect("mailbox") = Some(Some(sink));
        tee.boxes[i].changed.store(true, Ordering::Release);
        got
    }

    /// A log, and what it got.
    fn logged() -> (Arc<Tee>, TeeReader, Got) {
        let tee = Arc::new(Tee::default());
        let got = observer(&tee, For::Log as usize, None);
        (tee.clone(), TeeReader::new(tee), got)
    }

    fn end(tee: &Tee) -> (bool, Option<Zeroizing<Vec<u8>>>) {
        let said = tee.judge();
        tee.open();
        said
    }

    /// Every mailbox there is, so an observer that is added later is in this test, too: none gets an echoed secret, neither
    /// from the output nor from the screen it begins with, whenever it was installed.
    #[test]
    fn no_observer_ever_gets_an_echoed_secret() {
        const ECHO: &[u8] = b"hunter22\r\n";
        for i in 0..Tee::default().boxes.len() {
            for (installed, much) in [(0, false), (1, false), (2, false), (0, true), (1, true)] {
                let tee = Arc::new(Tee::default());
                let mut r = TeeReader::new(tee.clone());
                let screen = Got::default();
                let mut out = |b: &[u8]| {
                    r.observe(b);
                    // The parser comes after the observers.
                    screen.lock().expect("screen").extend_from_slice(b);
                };
                out(b"Password: ");
                let mut got = None;
                let add = |at, got: &mut Option<Got>| {
                    if installed == at {
                        *got = Some(observer(&tee, i, Some(screen.clone())));
                    }
                };
                add(0, &mut got);
                tee.hold(secret("hunter22"), LONG);
                out(ECHO);
                add(1, &mut got);
                if much {
                    out(&vec![b'x'; HELD_MAX]);
                }
                out(b"more\r\n");
                let (echoed, of) = tee.judge();
                assert!(echoed && of.is_some_and(|s| *s == b"hunter22"));
                add(2, &mut got);
                out(b"and more\r\n");
                // What the UI does with the terminal.
                let blank = |b: &mut Vec<u8>| {
                    let at = b.windows(8).position(|w| w == b"hunter22").expect("echo");
                    b[at..at + 8].fill(b'*');
                };
                blank(&mut screen.lock().expect("screen"));
                tee.open();
                out(b"the end");
                out(b".");
                let log = text(&got.expect("installed"));
                let what = format!("box {i}, installed {installed}, much {much}: {log:.200}");
                assert!(!log.contains("hunter22"), "{what}");
                assert_eq!(log.matches("Password: ").count(), 1, "{what}");
                assert_eq!(log.matches("and more").count(), 1, "{what}");
                assert!(log.ends_with("the end."), "{what}");
            }
        }
    }

    fn text(got: &Mutex<Vec<u8>>) -> String {
        String::from_utf8_lossy(&got.lock().expect("log")).into_owned()
    }

    fn secret(s: &str) -> Zeroizing<Vec<u8>> {
        Zeroizing::new(s.as_bytes().to_vec())
    }

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn an_echoed_secret_never_gets_into_the_log() {
        for echo in [
            "hunter22\r\n# ",
            "\x1b[1mhun\x1b[0mter\x1b]0;x\x0722\r\n# ",
            "bash: hunter22: not found\r\nhunter22\r\n",
        ] {
            let (tee, mut r, got) = logged();
            r.observe(b"Password: ");
            tee.hold(secret("hunter22"), LONG);
            for b in echo.as_bytes() {
                r.observe(&[*b]);
            }
            assert_eq!(text(&got), "Password: ", "held back");
            let (echoed, of) = end(&tee);
            assert!(echoed && of.is_some_and(|s| *s == b"hunter22"));
            r.observe(b"next");
            let log = text(&got);
            assert!(!log.contains("22") && log.contains("[not logged]"), "{log}");
            assert!(log.ends_with("next"), "{log}");
        }
    }

    #[test]
    fn without_an_echo_the_log_is_whole() {
        let (tee, mut r, got) = logged();
        tee.hold(secret("hunter22"), LONG);
        r.observe(b"\r\nroot@db1:~# ");
        assert_eq!(tee.seen(), 14);
        drop(r);
        assert_eq!(text(&got), "\r\nroot@db1:~# ", "at the session's end");
        assert!(!end(&tee).0);

        // Without anybody who ends it: with the first output after its time, or when there is too much.
        for (time, more) in [(Duration::ZERO, 1), (LONG, HELD_MAX + 1)] {
            let (tee, mut r, got) = logged();
            tee.hold(secret("hunter22"), time);
            r.observe(&vec![b'x'; more]);
            assert_eq!(text(&got).len(), more);
            r.observe(b"y");
            assert_eq!(text(&got).len(), more + 1);
        }
    }

    /// ROOT_PASSWORD_R2, B1: the letters aren't in one run, but the screen shows the password.
    #[test]
    fn what_only_the_screen_shows_stays_out_of_the_log_too() {
        for much in [false, true] {
            let (tee, mut r, got) = logged();
            r.observe(b"Password: ");
            tee.hold(secret("hunter22"), LONG);
            r.observe(b"hunter2\x08\x08r22\r\n");
            if much {
                r.observe(&vec![b'x'; HELD_MAX]);
            }
            assert!(!tee.judge().0, "not found in the bytes");
            assert_eq!(tee.hide(), !much, "what has gone out can't come back");
            tee.open();
            r.observe(b"next");
            if !much {
                assert_eq!(text(&got), "Password: [not logged]next");
            }
        }
    }

    /// "1234" may be in any output; as an echo it comes first.
    #[test]
    fn a_short_secret_counts_only_at_the_start() {
        for (out, echoed) in [("1234\r\n# ", true), ("\r\nuid 1234\r\n", false)] {
            let (tee, mut r, _) = logged();
            tee.hold(secret("1234"), LONG);
            r.observe(out.as_bytes());
            assert_eq!(end(&tee).0, echoed, "{out:?}");
        }
    }
}
