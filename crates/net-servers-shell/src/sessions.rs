//! The sessions of the guests' shells (Unix), from the start of a shell until it was collected.
//!
//! There is one list for the whole program, because the end of the program ends them all: a thread that would do it later
//! is gone by then (code review R2, M1). A shell that isn't collected yet keeps its number, so a signal never goes to a
//! stranger who got the same one.

use crate::members;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process, waitid};
use std::io::{self, ErrorKind};
use std::process::Child;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::sleep;
use std::time::{Duration, Instant};

struct All {
    /// MyXterm quits: no shell starts any more.
    over: bool,
    open: Vec<Arc<Session>>,
}

static ALL: Mutex<All> = Mutex::new(All {
    over: false,
    open: Vec::new(),
});

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Session {
    pub pid: Pid,
    /// `None`: collected, and the number may be somebody else's.
    shell: Mutex<Option<Child>>,
}

impl Session {
    /// `f` starts the shell. Not after [`end_all`].
    pub fn start(f: impl FnOnce() -> io::Result<Child>) -> io::Result<Arc<Session>> {
        let mut all = lock(&ALL);
        if all.over {
            return Err(io::Error::other("MyXterm ends"));
        }
        let mut child = f()?;
        let pid = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
        let Some(pid) = pid else {
            let _ = child.kill();
            return Err(ErrorKind::InvalidData.into());
        };
        let s = Arc::new(Session {
            pid,
            shell: Mutex::new(Some(child)),
        });
        all.open.push(Arc::clone(&s));
        Ok(s)
    }

    /// Sends `signals` to everybody in the session. How many there are.
    fn signal(&self, signals: &[Signal]) -> usize {
        let shell = lock(&self.shell);
        if shell.is_none() {
            return 0;
        }
        let mut there = members::of(self.pid);
        let how = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        if matches!(waitid(WaitId::Pid(self.pid), how), Ok(None)) {
            there.push(self.pid);
        }
        for p in &there {
            for s in signals {
                let _ = kill_process(*p, *s);
            }
        }
        there.len()
    }

    /// Those that were stopped have to hear it, too.
    pub fn hang_up(&self) {
        self.signal(&[Signal::HUP, Signal::CONT]);
    }

    /// Whether the shell is over and was collected. Only for a session in which nobody is left.
    fn collected(&self) -> bool {
        let mut shell = lock(&self.shell);
        if shell
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
        {
            return false;
        }
        *shell = None;
        drop(shell);
        lock(&ALL).open.retain(|s| !std::ptr::eq(&**s, self));
        true
    }

    /// Waits for them, kills who is still there after `grace`, and collects the shell.
    pub fn finish(&self, grace: Duration) {
        let began = Instant::now();
        let mut pause = Duration::from_millis(10);
        while began.elapsed() < grace && self.signal(&[]) > 0 {
            sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(200));
        }
        // More than once: a program may start another one meanwhile.
        for _ in 0..50 {
            if self.signal(&[Signal::KILL]) == 0 {
                break;
            }
            sleep(Duration::from_millis(20));
        }
        let mut pause = Duration::from_millis(10);
        while !self.collected() {
            sleep(pause);
            pause = (pause * 2).min(Duration::from_secs(1));
        }
    }
}

/// See [`crate::end_all`].
pub fn end_all(grace: Duration) -> bool {
    let open = {
        let mut all = lock(&ALL);
        all.over = true;
        all.open.clone()
    };
    let each = |signals: &[Signal]| -> usize { open.iter().map(|s| s.signal(signals)).sum() };
    each(&[Signal::HUP, Signal::CONT]);
    let began = Instant::now();
    while began.elapsed() < grace && each(&[]) > 0 {
        sleep(Duration::from_millis(20));
    }
    for _ in 0..25 {
        if each(&[Signal::KILL]) == 0 {
            return true;
        }
        sleep(Duration::from_millis(20));
    }
    false
}
