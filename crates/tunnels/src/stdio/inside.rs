//! A tunnel's stream made inside this process instead of by `ssh -W`. The user of the stream gets a [`StdioChild`] as
//! from [`super::spawn_stdio`], with three pipes and a guard, so the relay, the Telnet client and their cards stay one
//! piece of code for both ways. Whatever carries the bytes (the built-in SSH engine, `myxterm_sshterm::inside`) brings the
//! pipes and reports the end ([`Done`]).

use super::{SshFailure, StdioChild, TunnelGuard, Unreachable, lock};
use std::io::{Read, Write};
use std::process::ExitStatus;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

type Stop = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct End {
    status: Mutex<Option<i32>>,
    came: Condvar,
}

/// The app's ends of the three pipes, as [`StdioChild`] has them.
pub struct Pipes {
    /// What the app sends to the server.
    pub stdin: Box<dyn Write + Send>,
    /// What the server sends.
    pub stdout: Box<dyn Read + Send>,
    /// The words about a failure ([`words`]).
    pub stderr: Box<dyn Read + Send>,
}

/// Tells the guard that the carrier ended; dropping it without a status counts as a failure.
pub struct Done(Arc<End>);

impl Done {
    /// The end, after the pipes were closed: 0 or, as ssh does for its own failures, 255.
    pub fn with(self, status: i32) {
        self.set(status);
    }

    fn set(&self, status: i32) {
        let mut s = lock(&self.0.status);
        if s.is_none() {
            *s = Some(status);
            self.0.came.notify_all();
        }
    }
}

impl Drop for Done {
    fn drop(&mut self) {
        self.set(255);
    }
}

/// What [`TunnelGuard`] holds instead of a process.
pub(super) struct Held {
    stop: Mutex<Option<Stop>>,
    end: Arc<End>,
}

impl Held {
    pub(super) fn wait(&self, limit: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + limit;
        let mut s = lock(&self.end.status);
        loop {
            if let Some(code) = *s {
                return Some(exit_status(code));
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            s = (self.end.came.wait_timeout(s, left))
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    pub(super) fn terminate(&self, grace: Duration) {
        if let Some(stop) = lock(&self.stop).take() {
            stop();
        }
        self.wait(grace);
    }
}

#[cfg(unix)]
fn exit_status(code: i32) -> ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    ExitStatus::from_raw(code << 8)
}

#[cfg(windows)]
fn exit_status(code: i32) -> ExitStatus {
    use std::os::windows::process::ExitStatusExt;
    ExitStatus::from_raw(code.unsigned_abs())
}

/// The stream over `pipes`. `stop` asks the carrier to end at once; it must not block. The carrier closes its ends of
/// the pipes, then says how it ended.
pub fn pair(pipes: Pipes, stop: impl FnOnce() + Send + 'static) -> (StdioChild, Done) {
    let end = Arc::new(End::default());
    let child = StdioChild {
        stdin: pipes.stdin,
        stdout: pipes.stdout,
        stderr: pipes.stderr,
        guard: TunnelGuard {
            child: Mutex::new(None),
            status: Mutex::new(None),
            inside: Some(Held {
                stop: Mutex::new(Some(Box::new(stop))),
                end: end.clone(),
            }),
            #[cfg(windows)]
            job: Mutex::new(None),
        },
    };
    (child, Done(end))
}

/// The lines [`super::ssh_failure`] reads as `why`, for the SSH server `host`. [`SshFailure::Other`] has no fixed line: the
/// carrier writes its own reason.
pub fn words(why: SshFailure, host: &str) -> String {
    let unreachable = |reason: &str| format!("ssh: connect to host {host} port 22: {reason}\n");
    match why {
        SshFailure::HostKeyUnknown => format!("{}\n", super::HOST_KEY_FAILED),
        SshFailure::HostKeyChanged => {
            format!("{}\n{}\n", super::CHANGED_BANNER, super::HOST_KEY_FAILED)
        }
        SshFailure::AuthFailed => format!("{host}: Permission denied (publickey).\n"),
        SshFailure::ForwardClosed => "stdio forwarding failed\n".into(),
        SshFailure::Unreachable(Unreachable::NotFound) => {
            format!("ssh: Could not resolve hostname {host}: not found\n")
        }
        SshFailure::Unreachable(Unreachable::Refused) => unreachable("Connection refused"),
        SshFailure::Unreachable(Unreachable::TimedOut) => unreachable("Operation timed out"),
        SshFailure::Unreachable(Unreachable::NoRoute) => unreachable("No route to host"),
        SshFailure::Unreachable(Unreachable::NoReason)
        | SshFailure::RefusedOptions
        | SshFailure::Other => String::new(),
    }
}

/// The line [`super::lost_how`] reads as "the server stopped answering".
pub fn stopped_answering(host: &str) -> String {
    format!("Timeout, server {host} not responding.\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stdio::{Lost, lost_how, ssh_failure};
    use std::io::{Read, Write};

    #[test]
    fn the_words_of_every_failure_are_read_back_as_that_failure() {
        let read = |text: &str| {
            let lines: Vec<String> = text.lines().map(str::to_string).collect();
            ssh_failure(&lines, Some(255))
        };
        for why in [
            SshFailure::HostKeyUnknown,
            SshFailure::HostKeyChanged,
            SshFailure::AuthFailed,
            SshFailure::ForwardClosed,
            SshFailure::Unreachable(Unreachable::NotFound),
            SshFailure::Unreachable(Unreachable::Refused),
            SshFailure::Unreachable(Unreachable::TimedOut),
            SshFailure::Unreachable(Unreachable::NoRoute),
        ] {
            assert_eq!(read(&words(why, "gate.example")), why);
        }
        let l = [stopped_answering("gate.example").trim_end().to_string()];
        assert_eq!(lost_how(&l), Lost::StoppedAnswering);
    }

    #[test]
    fn the_guard_waits_for_the_carrier_and_stops_it() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (mut input, stdin) = std::io::pipe().expect("pipe");
        let (stdout, mut output) = std::io::pipe().expect("pipe");
        let pipes = Pipes {
            stdin: Box::new(stdin),
            stdout: Box::new(stdout),
            stderr: Box::new(std::io::empty()),
        };
        let (mut child, done) = pair(pipes, move || {
            let _ = tx.send(());
        });
        child.stdin.write_all(b"up").expect("write");
        let mut b = [0; 2];
        input.read_exact(&mut b).expect("read");
        assert_eq!(&b, b"up");
        output.write_all(b"down").expect("write");
        drop(output);
        let mut s = String::new();
        child.stdout.read_to_string(&mut s).expect("read");
        assert_eq!(s, "down");
        assert_eq!(child.guard.id(), None);
        assert!(child.guard.wait_exit(Duration::from_millis(20)).is_none());
        assert!(rx.try_recv().is_err(), "nobody asked it to stop yet");
        let t = std::thread::spawn(move || {
            rx.recv().expect("asked to stop");
            done.with(0);
        });
        child.guard.terminate(Duration::from_secs(10));
        t.join().expect("thread");
        assert_eq!(
            child.guard.wait_exit(Duration::ZERO).and_then(|s| s.code()),
            Some(0)
        );
        // A carrier that dies without a word is a failure, not a wait for ever.
        let none = Pipes {
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::empty()),
            stderr: Box::new(std::io::empty()),
        };
        let (child, done) = pair(none, || {});
        drop(done);
        let end = child.guard.wait_exit(Duration::from_secs(5));
        assert_eq!(end.and_then(|s| s.code()), Some(255));
    }
}
