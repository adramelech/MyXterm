//! A shell in a pseudo terminal, in a session of its own.

use crate::{GRACE, Program, environment, members};
use myxterm_net_servers::shell::{Running, Size};
use myxterm_spawn_lock::SpawnAlone as _;
use rustix::fs::{Mode, OFlags};
use rustix::io::{FdFlags, fcntl_setfd, ioctl_fionbio};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process, waitid};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{InputModes, OptionalActions, Winsize};
use rustix::termios::{tcgetattr, tcsetattr, tcsetwinsize};
use std::io::{self, ErrorKind};
use std::os::fd::OwnedFd;
use std::pin::Pin;
use std::process::{Child, Command};
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::{Duration, Instant};
use tokio::io::unix::AsyncFd;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::oneshot;

/// The master side.
struct Master(Arc<AsyncFd<OwnedFd>>);

impl AsyncRead for Master {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            let mut ready = ready!(self.0.poll_read_ready(cx))?;
            let r = ready.try_io(|fd| Ok(rustix::io::read(fd, buf.initialize_unfilled())?));
            match r {
                // Linux says so when the last program closed the terminal.
                Ok(Err(e)) if e.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => {
                    return Poll::Ready(Ok(()));
                }
                Ok(Err(e)) if e.kind() == ErrorKind::Interrupted => {}
                Ok(r) => return Poll::Ready(r.map(|n| buf.advance(n))),
                Err(_not_yet) => {}
            }
        }
    }
}

impl AsyncWrite for Master {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            let mut ready = ready!(self.0.poll_write_ready(cx))?;
            match ready.try_io(|fd| Ok(rustix::io::write(fd, buf)?)) {
                Ok(Err(e)) if e.kind() == ErrorKind::Interrupted => {}
                Ok(r) => return Poll::Ready(r),
                Err(_not_yet) => {}
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

fn winsize(s: Size) -> Winsize {
    Winsize {
        ws_row: s.rows,
        ws_col: s.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// Inside the servers' runtime.
pub fn start(p: &Program, term: &str, size: Size) -> io::Result<Running> {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    // macOS can't open it so at once.
    fcntl_setfd(&master, FdFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC;
    let slave = rustix::fs::open(&name, flags, Mode::empty())?;
    tcsetwinsize(&slave, winsize(size))?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Ok(mut t) = tcgetattr(&slave) {
        t.input_modes.insert(InputModes::IUTF8);
        let _ = tcsetattr(&slave, OptionalActions::Now, &t);
    }
    let mut c = Command::new(&p.path);
    let home = match p.home.is_dir() {
        true => p.home.as_path(),
        false => std::path::Path::new("/"),
    };
    c.args(&p.args)
        .current_dir(home)
        .env_clear()
        .envs(environment(term))
        .stdin(slave.try_clone()?)
        .stdout(slave.try_clone()?)
        .stderr(slave);
    own_session(&mut c);
    ioctl_fionbio(&master, true)?;
    // SAFETY: it owns the open descriptor, which always is the same one and is closed only with it.
    #[allow(unsafe_code)]
    let master = Arc::new(unsafe { AsyncFd::register(master) }?);
    let child = c.spawn_alone()?;
    // It holds the slave side as long as it lives: here it would keep the terminal open for ever.
    drop(c);
    let end = End::new(child)?;
    let (tell, told) = oneshot::channel();
    let pid = end.pid;
    std::thread::Builder::new()
        .name("shell-end".into())
        .spawn(move || {
            // Not collected here: until `End` does it, the number belongs to nobody else.
            let how = waitid(
                WaitId::Pid(pid),
                WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
            );
            let how = how.ok().flatten();
            let code =
                how.and_then(|s| s.exit_status().or(s.terminating_signal().map(|n| 128 + n)));
            let _ = tell.send(code.and_then(|c| u32::try_from(c).ok()).unwrap_or(0));
        })?;
    let same = Arc::clone(&master);
    Ok(Running {
        io: Box::new(Master(master)),
        resize: Box::new(move |s| {
            let _ = tcsetwinsize(same.get_ref(), winsize(s));
        }),
        over: Box::pin(async { told.await.unwrap_or(0) }),
        end: Box::new(end),
    })
}

/// The shell leads a session, and the terminal on its standard input is its own.
#[allow(unsafe_code)]
fn own_session(c: &mut Command) {
    use std::os::unix::process::CommandExt as _;
    let begin = || {
        rustix::process::setsid()?;
        rustix::process::ioctl_tiocsctty(rustix::stdio::stdin())?;
        Ok(())
    };
    // SAFETY: between fork and exec only two system calls run, without memory, locks or anything of other threads.
    unsafe { c.pre_exec(begin) };
}

/// Ends the shell's session when it is dropped.
struct End {
    child: Option<Child>,
    pid: Pid,
}

impl End {
    fn new(mut child: Child) -> io::Result<End> {
        let pid = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
        match pid {
            Some(pid) => Ok(End {
                child: Some(child),
                pid,
            }),
            None => {
                let _ = child.kill();
                Err(ErrorKind::InvalidData.into())
            }
        }
    }
}

impl Drop for End {
    fn drop(&mut self) {
        let Some(child) = self.child.take() else {
            return;
        };
        let sid = self.pid;
        // At once: MyXterm itself may be about to end.
        signal(sid, &[Signal::HUP, Signal::CONT]);
        let left = Arc::new(std::sync::Mutex::new(Some(child)));
        let there = Arc::clone(&left);
        let work = move |grace| {
            let child = there.lock().unwrap_or_else(|p| p.into_inner()).take();
            if let Some(c) = child {
                finish(sid, c, grace);
            }
        };
        let own = work.clone();
        let thread = std::thread::Builder::new().name("shell-end".into());
        if thread.spawn(move || own(GRACE)).is_err() {
            work(Duration::ZERO);
        }
    }
}

/// Whether the shell itself still runs. It wasn't collected, so its number is its own.
fn runs(pid: Pid) -> bool {
    let how = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    matches!(waitid(WaitId::Pid(pid), how), Ok(None))
}

fn signal(sid: Pid, signals: &[Signal]) -> usize {
    let mut all = members::of(sid);
    if runs(sid) {
        all.push(sid);
    }
    for p in &all {
        for s in signals {
            let _ = kill_process(*p, *s);
        }
    }
    all.len()
}

/// Waits for them, kills who is still there after `grace`, and collects the shell.
fn finish(sid: Pid, mut child: Child, grace: Duration) {
    let began = Instant::now();
    let mut pause = Duration::from_millis(10);
    while began.elapsed() < grace {
        if signal(sid, &[]) == 0 {
            break;
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(200));
    }
    // More than once: a program may start another one meanwhile.
    for _ in 0..50 {
        if signal(sid, &[Signal::KILL]) == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.wait();
}
