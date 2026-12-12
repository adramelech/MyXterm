//! One tab tunnel's lifetime: the relay threads, the first-byte timer and how the tunnel ended (reviews
//! VNC-TUNNEL-R2 S1, S2, S5 and VNC-TUNNEL-R1 M6).
//!
//! The app decides a tunnel's end from two facts, never from ssh's status alone: whether a server byte has arrived
//! (`first_byte`) and whether the tab is already ending (`ending`: we signalled ssh, accepted the helper's terminal
//! event, or the user disconnected):
//!
//! | ending | status | first byte | outcome |
//! |---|---|---|---|
//! | yes | any | any | nothing (the tab already decided) |
//! | no | 0 | yes | [`Outcome::Clean`]: `WireEnd` goes to the helper, whose card stands |
//! | no | 0 | no | [`Outcome::NoServerByte`]: the helper is killed, its report ignored |
//! | no | ≠ 0 | no | [`Outcome::Failed`]: ssh's stderr classified |
//! | no | ≠ 0 | yes | [`Outcome::Died`] |
//!
//! ssh's stdout ending with no exit within 2 s: ssh is killed and the row for status 0 applies (the status after our
//! own kill is never read). 30 s from the spawn without a server byte: [`Outcome::NoAnswer`] (TERM, 2 s, KILL).
//! There is no `WireEnd` without a server byte and no automatic reconnect.

use super::{
    Lost, SshFailure, StderrTail, StdioChild, TunnelGuard, lost_how, read_tail, ssh_failure,
};
use myxterm_remote_display::relay::{OutEnd, Relay};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The tunnel's timing (tests shorten it; the defaults are the reviewed values).
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// From the spawn to the first server byte (S2).
    pub first_byte: Duration,
    /// From ssh's stdout ending to its exit before it is killed (S1).
    pub eof_exit: Duration,
    /// At a disconnect: how long the helper's goodbye is relayed before ssh's stdin closes (M6).
    pub goodbye: Duration,
    /// From ssh's stdin closing to TERM (M6).
    pub stdin_grace: Duration,
    /// From TERM to KILL.
    pub term_grace: Duration,
}

impl Limits {
    pub const DEFAULT: Limits = Limits {
        first_byte: Duration::from_secs(30),
        eof_exit: Duration::from_secs(2),
        goodbye: Duration::from_secs(2),
        stdin_grace: Duration::from_millis(500),
        term_grace: Duration::from_secs(2),
    };
}

/// How the tunnel ended, when the tab had not decided first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// ssh exited 0 after server bytes: the helper got `WireEnd` and reports the end itself.
    Clean,
    /// ssh's stream ended before any server byte: nothing answered at the target.
    NoServerByte,
    /// ssh failed before any server byte. `status` is its exit code (`None`: no code, e.g. a signal).
    Failed {
        failure: SshFailure,
        status: Option<i32>,
        lines: Vec<String>,
    },
    /// ssh failed after server bytes.
    Died { how: Lost, lines: Vec<String> },
    /// No server byte within [`Limits::first_byte`].
    NoAnswer,
}

struct Shared {
    guard: TunnelGuard,
    relay: Relay,
    tail: Mutex<StderrTail>,
    ending: AtomicBool,
    outcome: Mutex<Option<Outcome>>,
    notify: Box<dyn Fn() + Send + Sync>,
    /// `pump_in` returned: ssh's stdin is closed.
    in_done: (Mutex<bool>, Condvar),
    /// The stdout thread finished (decided or ignored).
    out_done: (Mutex<bool>, Condvar),
}

impl Shared {
    /// Takes the decision for the tunnel, once: `false` when the tab is already ending.
    fn claim(&self) -> bool {
        self.ending
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn report(&self, o: Outcome) {
        *self.outcome.lock().unwrap_or_else(|p| p.into_inner()) = Some(o);
        (self.notify)();
    }
}

fn set(flag: &(Mutex<bool>, Condvar)) {
    *flag.0.lock().unwrap_or_else(|p| p.into_inner()) = true;
    flag.1.notify_all();
}

/// Waits up to `limit` for `flag`; whether it was set.
fn wait(flag: &(Mutex<bool>, Condvar), limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    let mut g = flag.0.lock().unwrap_or_else(|p| p.into_inner());
    while !*g {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        g = flag
            .1
            .wait_timeout(g, left)
            .unwrap_or_else(|p| p.into_inner())
            .0;
    }
    true
}

/// A running tab tunnel. Dropping it without [`RelayTunnel::close`] stops ssh at once (on a background thread).
pub struct RelayTunnel {
    shared: Arc<Shared>,
    closed: bool,
}

impl RelayTunnel {
    /// Starts the relay threads (`vnc-ssh-out`, `vnc-ssh-in`, `vnc-ssh-err`) and the first-byte timer over a
    /// spawned ssh. `notify` is called (from a background thread) when an [`Outcome`] is ready.
    pub fn start(
        child: StdioChild,
        relay: Relay,
        limits: Limits,
        notify: Box<dyn Fn() + Send + Sync>,
    ) -> std::io::Result<RelayTunnel> {
        let StdioChild {
            stdin,
            stdout,
            stderr,
            guard,
        } = child;
        let shared = Arc::new(Shared {
            guard,
            relay,
            tail: Mutex::new(StderrTail::default()),
            ending: AtomicBool::new(false),
            outcome: Mutex::new(None),
            notify,
            in_done: (Mutex::new(false), Condvar::new()),
            out_done: (Mutex::new(false), Condvar::new()),
        });
        let spawned = (|| -> std::io::Result<()> {
            {
                let s = shared.clone();
                std::thread::Builder::new()
                    .name("vnc-ssh-err".into())
                    .spawn(move || read_tail(stderr, &s.tail))?;
            }
            {
                let s = shared.clone();
                std::thread::Builder::new()
                    .name("vnc-ssh-in".into())
                    .spawn(move || {
                        let _ = s.relay.pump_in(&stdin);
                        drop(stdin);
                        set(&s.in_done);
                    })?;
            }
            {
                let s = shared.clone();
                std::thread::Builder::new()
                    .name("vnc-ssh-out".into())
                    .spawn(move || {
                        let end = s.relay.pump_out(stdout);
                        decide(&s, end, limits);
                        set(&s.out_done);
                    })?;
            }
            {
                let s = shared.clone();
                std::thread::Builder::new()
                    .name("vnc-ssh-timer".into())
                    .spawn(move || first_byte_timer(&s, limits))?;
            }
            Ok(())
        })();
        let t = RelayTunnel {
            shared,
            closed: false,
        };
        spawned.map(|()| t)
    }

    /// The outcome, once there is one (the tab reads it after `notify`).
    pub fn outcome(&self) -> Option<Outcome> {
        self.shared
            .outcome
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Whether a server byte has been relayed.
    pub fn first_byte(&self) -> bool {
        self.shared.relay.first_byte()
    }

    /// The tab decided (the helper's terminal event was accepted): the tunnel's own end is ignored from now on.
    pub fn mark_ending(&self) {
        self.shared.ending.store(true, Ordering::Release);
    }

    /// ssh's last stderr lines (for the card's details only).
    pub fn lines(&self) -> Vec<String> {
        self.shared
            .tail
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .lines()
    }

    /// The clean end (M6), on a background thread; the caller has already asked the helper to disconnect. The
    /// helper's goodbye (key-ups) is relayed until its output ends or `goodbye` passes; then ssh's stdin closes,
    /// `stdin_grace` later TERM, `term_grace` later KILL. The handle ends when ssh is gone: a reconnect waits for
    /// it before it spawns a new ssh.
    pub fn close(mut self, limits: Limits) -> Option<JoinHandle<()>> {
        self.closed = true;
        let s = self.shared.clone();
        s.ending.store(true, Ordering::Release);
        std::thread::Builder::new()
            .name("vnc-ssh-close".into())
            .spawn(move || close_now(&s, limits))
            .map_err(|_| {
                // No thread: stop at once (this blocks for the grace time at most).
                self.shared.relay.stop();
                self.shared.guard.terminate(Duration::ZERO);
            })
            .ok()
    }

    /// Stops at once (a broken helper, a violation): nothing more is relayed; ssh is ended on a background thread.
    pub fn stop(mut self) -> Option<JoinHandle<()>> {
        self.closed = true;
        stop_now(&self.shared)
    }
}

impl Drop for RelayTunnel {
    fn drop(&mut self) {
        if !self.closed {
            let _ = stop_now(&self.shared);
        }
    }
}

fn stop_now(s: &Arc<Shared>) -> Option<JoinHandle<()>> {
    s.ending.store(true, Ordering::Release);
    s.relay.stop();
    let t = s.clone();
    std::thread::Builder::new()
        .name("vnc-ssh-stop".into())
        .spawn(move || t.guard.terminate(Duration::ZERO))
        .ok()
}

/// The M6 order: goodbye relayed, stdin closed, a grace, then TERM/KILL.
fn close_now(s: &Shared, limits: Limits) {
    s.relay.wait_helper_gone(limits.goodbye);
    s.relay.close_in();
    // pump_in writes what is queued; a stuck write (ssh not reading) is cut by the TERM below.
    wait(&s.in_done, limits.goodbye);
    if s.guard.wait_exit(limits.stdin_grace).is_none() {
        s.relay.stop();
        s.guard.terminate(limits.term_grace);
    } else {
        // ssh is gone; its group may still hold a ProxyJump child.
        s.relay.stop();
        s.guard.terminate(Duration::ZERO);
    }
}

/// S1: ssh's stdout ended (or the relay stopped).
fn decide(s: &Shared, end: OutEnd, limits: Limits) {
    if end == OutEnd::Stopped || s.ending.load(Ordering::Acquire) {
        return;
    }
    let status = s.guard.wait_exit(limits.eof_exit);
    let code = match status {
        Some(st) => st.code(),
        // No exit after its stream ended: killed, decided as status 0; the status after our kill is not read.
        None => {
            if !s.claim() {
                return;
            }
            s.guard.terminate(Duration::ZERO);
            return report_status_zero(s);
        }
    };
    if !s.claim() {
        return;
    }
    if code == Some(0) {
        return report_status_zero(s);
    }
    let lines = s.tail_lines();
    if s.relay.first_byte() {
        s.report(Outcome::Died {
            how: lost_how(&lines),
            lines,
        });
    } else {
        s.report(Outcome::Failed {
            failure: ssh_failure(&lines, code),
            status: code,
            lines,
        });
    }
}

fn report_status_zero(s: &Shared) {
    if s.relay.first_byte() && s.relay.end() {
        s.report(Outcome::Clean);
    } else {
        s.relay.stop();
        s.report(Outcome::NoServerByte);
    }
}

impl Shared {
    fn tail_lines(&self) -> Vec<String> {
        // stderr may still be draining right after the exit.
        std::thread::sleep(Duration::from_millis(20));
        self.tail.lock().unwrap_or_else(|p| p.into_inner()).lines()
    }
}

/// S2: no server byte within `limits.first_byte` from the spawn: NoAnswer, then TERM, `term_grace`, KILL. Checks a
/// few times a second only until the first byte (or the end); idle tunnels run no timer.
fn first_byte_timer(s: &Shared, limits: Limits) {
    let deadline = Instant::now() + limits.first_byte;
    loop {
        if s.relay.first_byte() || s.ending.load(Ordering::Acquire) {
            return;
        }
        if *s.out_done.0.lock().unwrap_or_else(|p| p.into_inner()) {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        std::thread::sleep(left.min(Duration::from_millis(100)));
    }
    if !s.claim() {
        return;
    }
    s.relay.stop();
    s.report(Outcome::NoAnswer);
    s.guard.terminate(limits.term_grace);
}

/// The driver against fake ssh programs (small shell scripts: no network, no real ssh) and a fake helper that takes
/// and acks the wire frames by hand.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::stdio::{Unreachable, spawn_stdio};
    use myxterm_remote_display::relay::WireSpec;
    use std::path::PathBuf;

    const SPEC: WireSpec = WireSpec {
        data_cmd: 0x40,
        ack_cmd: 0x41,
        end_cmd: 0x42,
        data_event: 0xA0,
        ack_event: 0xA1,
        max: 16 << 10,
        window_in: 1 << 20,
        window_out: 64 << 10,
    };

    const FAST: Limits = Limits {
        first_byte: Duration::from_secs(10),
        eof_exit: Duration::from_millis(300),
        goodbye: Duration::from_millis(500),
        stdin_grace: Duration::from_millis(300),
        term_grace: Duration::from_millis(500),
    };

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn dir(name: &str) -> Dir {
        let d =
            std::env::temp_dir().join(format!("myxterm-fake-ssh-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    /// A fake ssh: `body` run by /bin/sh (the ssh arguments are ignored).
    fn fake(d: &Dir, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = d.0.join("ssh");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// Starts the tunnel over the fake; `helper` acks every data frame (as the helper's reads would) and collects
    /// the wire frames it got.
    type Started = (
        RelayTunnel,
        Relay,
        Arc<Mutex<Vec<Vec<u8>>>>,
        Arc<AtomicBool>,
    );

    fn start(program: &std::path::Path, limits: Limits) -> Started {
        let child = spawn_stdio(program, &["-W".into(), "192.0.2.20:5900".into()]).unwrap();
        let relay = Relay::new(SPEC);
        let got = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        {
            let (relay, got, stop) = (relay.clone(), got.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    match relay.wire().take() {
                        Some(f) => {
                            if f[4] == SPEC.data_cmd {
                                let n = (f.len() - 5) as u32;
                                let _ = relay.wire().event(SPEC.ack_event, &n.to_le_bytes());
                            }
                            got.lock().unwrap().push(f.to_vec());
                        }
                        None => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            });
        }
        let t = RelayTunnel::start(child, relay.clone(), limits, Box::new(|| {})).unwrap();
        (t, relay, got, stop)
    }

    fn outcome(t: &RelayTunnel, within: Duration) -> Option<Outcome> {
        let deadline = Instant::now() + within;
        loop {
            if let Some(o) = t.outcome() {
                return Some(o);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// S1, status 0 after a server byte: WireEnd after the data; the helper's own card stands.
    #[test]
    fn status_0_after_a_byte_sends_wire_end_after_the_data() {
        let d = dir("clean");
        let (t, _relay, got, stop) = start(&fake(&d, "printf 'RFB 003.008\\n'; exit 0"), FAST);
        assert_eq!(outcome(&t, Duration::from_secs(5)), Some(Outcome::Clean));
        std::thread::sleep(Duration::from_millis(100));
        stop.store(true, Ordering::Release);
        let frames = got.lock().unwrap().clone();
        let data: Vec<u8> = frames
            .iter()
            .filter(|f| f[4] == SPEC.data_cmd)
            .flat_map(|f| f[5..].to_vec())
            .collect();
        assert_eq!(data, b"RFB 003.008\n");
        assert_eq!(frames.last().unwrap(), &vec![1, 0, 0, 0, SPEC.end_cmd]);
    }

    /// S1, status 0 before any byte (Windows: a refused or unreachable target): no WireEnd, "reached no VNC
    /// server".
    #[test]
    fn status_0_without_a_byte_is_no_server_byte_and_never_a_wire_end() {
        let d = dir("nobyte");
        let (t, _relay, got, stop) = start(&fake(&d, "exit 0"), FAST);
        assert_eq!(
            outcome(&t, Duration::from_secs(5)),
            Some(Outcome::NoServerByte)
        );
        stop.store(true, Ordering::Release);
        assert!(got.lock().unwrap().iter().all(|f| f[4] != SPEC.end_cmd));
    }

    /// S1/S3, a failure before any byte: classified from the whole stderr lines.
    #[test]
    fn a_failure_before_a_byte_is_classified() {
        let d = dir("refused");
        let (t, ..) = start(
            &fake(
                &d,
                "printf 'ssh: connect to host 192.0.2.1 port 22: Connection refused\\r\\n' >&2; exit 255",
            ),
            FAST,
        );
        match outcome(&t, Duration::from_secs(5)) {
            Some(Outcome::Failed {
                failure, status, ..
            }) => {
                assert_eq!(failure, SshFailure::Unreachable(Unreachable::Refused));
                assert_eq!(status, Some(255));
            }
            o => panic!("{o:?}"),
        }
        let d = dir("hostkey");
        let (t, ..) = start(
            &fake(
                &d,
                "printf 'No ED25519 host key is known for [127.0.0.1]:2222 and you have requested strict checking.\\r\\nHost key verification failed.\\r\\n' >&2; exit 255",
            ),
            FAST,
        );
        assert!(matches!(
            outcome(&t, Duration::from_secs(5)),
            Some(Outcome::Failed {
                failure: SshFailure::HostKeyUnknown,
                ..
            })
        ));
    }

    /// S1, a failure after server bytes: Died, with how.
    #[test]
    fn a_failure_after_a_byte_is_died() {
        let d = dir("died");
        let (t, ..) = start(
            &fake(
                &d,
                "printf x; sleep 0.2; printf 'Timeout, server 192.0.2.1 not responding.\\r\\n' >&2; exit 255",
            ),
            FAST,
        );
        match outcome(&t, Duration::from_secs(5)) {
            Some(Outcome::Died { how, .. }) => assert_eq!(how, Lost::StoppedAnswering),
            o => panic!("{o:?}"),
        }
    }

    /// S1: stdout ends but ssh does not exit: killed after the wait and decided as status 0.
    #[test]
    fn an_end_of_stream_without_an_exit_is_decided_as_status_0() {
        let d = dir("eof");
        let (t, ..) = start(&fake(&d, "exec 1>&-; sleep 30"), FAST);
        assert_eq!(
            outcome(&t, Duration::from_secs(5)),
            Some(Outcome::NoServerByte)
        );
    }

    /// S2: nothing within the first-byte time: NoAnswer, and ssh is gone (TERM, then KILL).
    #[test]
    fn no_byte_in_time_is_no_answer_and_ends_ssh() {
        let d = dir("silent");
        let limits = Limits {
            first_byte: Duration::from_millis(400),
            ..FAST
        };
        let (t, ..) = start(&fake(&d, "trap '' TERM; sleep 30"), limits);
        let pid = t.shared.guard.id().unwrap();
        assert_eq!(outcome(&t, Duration::from_secs(5)), Some(Outcome::NoAnswer));
        let deadline = Instant::now() + Duration::from_secs(3);
        while t.shared.guard.id().is_some() {
            assert!(Instant::now() < deadline, "ssh {pid} still there");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// S1: once the tab is ending, the tunnel's end is not reported.
    #[test]
    fn an_ending_tab_ignores_the_tunnels_end() {
        let d = dir("ending");
        let (t, ..) = start(&fake(&d, "sleep 0.3; exit 255"), FAST);
        t.mark_ending();
        assert_eq!(outcome(&t, Duration::from_secs(1)), None);
    }

    /// M6: at a disconnect the helper's last bytes reach ssh's stdin before it closes, then ssh exits by itself.
    #[test]
    fn close_relays_the_goodbye_before_stdin_closes() {
        let d = dir("goodbye");
        let file = d.0.join("stdin");
        let (t, relay, _got, stop) = start(
            &fake(&d, &format!("printf R; cat > '{}'; exit 0", file.display())),
            FAST,
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while !t.first_byte() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        // The helper's goodbye (key-ups), then its output ends.
        relay.wire().event(SPEC.data_event, b"key-up").unwrap();
        relay.wire().helper_gone();
        let h = t.close(FAST).unwrap();
        h.join().unwrap();
        stop.store(true, Ordering::Release);
        assert_eq!(std::fs::read(&file).unwrap(), b"key-up");
    }
}
