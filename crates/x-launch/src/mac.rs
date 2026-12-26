//! The X server without a screen on macOS (experimental, behind the feature `mac`): it draws into memory, and MyXterm shows
//! its windows in a tab.
//!
//! **The cage** is a sandbox profile that denies everything and allows only what a program needs to start (`mac.sb`). The
//! server gets one descriptor, its standard input: an unnamed pair of Unix sockets. Over it come the start block, our own
//! connection, the keymap and then every client. Unlike on Windows the server has no way to the screen, the keyboard or the
//! clipboard: what it draws is a picture that MyXterm fetches.

use crate::{Cage, PROGRAM};
use myxterm_x_server::{
    Cookie, KEYMAP_MAX, Launch, Launched, LogText, Mark, Mode, Process, SERVER_BUILD, SOCKET_INFO,
};
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process, waitid};
use std::collections::VecDeque;
use std::io::{self, IoSlice, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

const MAGIC: u32 = 0x3258_484d; // "MHX2"
/// Seven numbers and two cookies.
const START: usize = 7 * 4 + 2 * 16;
/// The start block and every answer.
const TIME: Duration = Duration::from_secs(3);
const PROFILE: &str = include_str!("mac.sb");

/// Our own connection to a server that has just been started. The windows are drawn from it, and nothing remote is let in
/// before [`Show`] is done with it.
pub struct Viewer {
    pub stream: UnixStream,
    pub cookie: Cookie,
    /// Whose windows they are.
    pub mark: Mark,
    pub mode: Mode,
}

/// Becomes the server's window manager. Called on a thread that may block. `Err`: the line for the tab.
pub type Show = Box<dyn Fn(Viewer) -> Result<(), String> + Send + Sync>;

/// The largest screen; the server is started with it.
pub type Size = (u16, u16);

fn start_block(l: &Launch, viewer: &Cookie, keymap: &[u8], max: Size) -> Zeroizing<Vec<u8>> {
    let mode = match l.mode {
        Mode::Limited => 1u32,
        Mode::Full => 2,
    };
    let mut b = Zeroizing::new(Vec::with_capacity(START));
    for n in [
        MAGIC,
        START as u32,
        mode,
        keymap.len() as u32,
        SERVER_BUILD,
        max.0.into(),
        max.1.into(),
    ] {
        b.extend_from_slice(&n.to_ne_bytes());
    }
    b.extend_from_slice(&viewer[..]);
    b.extend_from_slice(&l.cookie[..]);
    b
}

/// Sends `bytes` (all of them, or it fails) with one descriptor.
fn hand(to: &UnixStream, bytes: &[u8], what: impl AsFd) -> io::Result<()> {
    let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut with = SendAncillaryBuffer::new(&mut space);
    let fds = [what.as_fd()];
    if !with.push(SendAncillaryMessage::ScmRights(&fds)) {
        return Err(io::ErrorKind::OutOfMemory.into());
    }
    let sent = sendmsg(to, &[IoSlice::new(bytes)], &mut with, SendFlags::empty())?;
    match sent == bytes.len() {
        true => Ok(()),
        false => Err(io::ErrorKind::WriteZero.into()),
    }
}

struct Server {
    /// `None`: it is gone and reaped, so its number may belong to another program.
    child: Mutex<Option<Child>>,
    control: UnixStream,
    /// Sockets on their way to the relay thread, in the order of their records.
    waiting: Mutex<VecDeque<TcpStream>>,
}

impl Server {
    fn kill(&self) {
        let _ = self.control.shutdown(Shutdown::Both);
        let child = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(pid) = child.as_ref().and_then(|c| Pid::from_raw(c.id() as i32)) {
            let _ = kill_process(pid, Signal::KILL);
        }
    }

    /// The shared part writes one record for each socket and waits for one byte. Here the record is only a sign: the socket
    /// itself goes over the server's own connection, and its answer comes back.
    fn relay(&self, mut records: TcpStream) -> io::Result<()> {
        loop {
            let mut record = [0u8; SOCKET_INFO];
            records.read_exact(&mut record)?;
            let next = self
                .waiting
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front();
            let socket = next.ok_or(io::ErrorKind::InvalidData)?;
            hand(&self.control, b"c", &socket)?;
            let mut answer = [0u8];
            (&self.control).read_exact(&mut answer)?;
            records.write_all(&answer)?;
        }
    }
}

impl Process for Server {
    fn duplicate(&self, socket: &TcpStream) -> io::Result<[u8; SOCKET_INFO]> {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        if waiting.len() > 8 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        waiting.push_back(socket.try_clone()?);
        Ok([0; SOCKET_INFO])
    }

    fn end(&self) {
        self.kill();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.kill();
    }
}

pub(crate) fn launch(
    cage: &Cage,
    folder: &std::path::Path,
    l: &Launch,
) -> Result<Launched, String> {
    let show = cage
        .show
        .as_ref()
        .ok_or("MyXterm's X server has no tab to draw in.")?;
    run(cage, folder, l, show).map_err(|e| match e {
        Failed::Line(s) => s,
        Failed::Io(e) => format!("MyXterm's X server can't be started: {e}."),
    })
}

enum Failed {
    Line(String),
    Io(io::Error),
}

impl From<io::Error> for Failed {
    fn from(e: io::Error) -> Failed {
        Failed::Io(e)
    }
}

fn run(cage: &Cage, folder: &std::path::Path, l: &Launch, show: &Show) -> Result<Launched, Failed> {
    let keymap = match &cage.keymap {
        Some(k) => &k[..],
        // The tab sends characters and puts missing ones on free keys, so one layout is enough.
        None => crate::keymap::compiled(0),
    };
    if keymap.is_empty() || keymap.len() > KEYMAP_MAX {
        return Err(io::Error::from(io::ErrorKind::InvalidData).into());
    }
    // The profile compares real paths.
    let program = folder.join(PROGRAM).canonicalize()?;
    let mut viewer = Cookie::new([0; 16]);
    getrandom::fill(&mut viewer[..]).map_err(|e| Failed::Line(e.to_string()))?;
    let (control, theirs) = UnixStream::pair()?;
    let (ours, its) = UnixStream::pair()?;
    control.set_read_timeout(Some(TIME))?;
    control.set_write_timeout(Some(TIME))?;
    let mut name = std::ffi::OsString::from("SERVER=");
    name.push(&program);
    let mut start = Command::new("/usr/bin/sandbox-exec");
    start.arg("-D").arg(name).args(["-p", PROFILE]);
    #[cfg(any(test, feature = "lab"))]
    if let Some(s) = &cage.starter {
        start = Command::new(s);
    }
    let mut child = start
        .arg(&program)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let err = child.stderr.take();
    let server = Arc::new(Server {
        child: Mutex::new(Some(child)),
        control,
        waiting: Mutex::default(),
    });
    // From here on every way out ends the process.
    let guard = End(&server);
    let (tell, gone) = oneshot::channel();
    watch(server.clone(), tell)?;
    if let Some(err) = err {
        let log = cage.log;
        std::thread::Builder::new()
            .name("x-log".into())
            .spawn(move || read_log(err, log))?;
    }
    hand(
        &server.control,
        &start_block(l, &viewer, keymap, cage.max),
        &its,
    )?;
    (&server.control).write_all(keymap)?;
    let records = l.sockets.control.try_clone()?;
    records.set_nonblocking(false)?;
    let relay = server.clone();
    std::thread::Builder::new()
        .name("x-hand-in".into())
        .spawn(move || {
            // Any end of it leaves the shared part without an answer, and that ends the server.
            let _ = relay.relay(records);
        })?;
    show(Viewer {
        stream: ours,
        cookie: viewer,
        mark: l.mark.clone(),
        mode: l.mode,
    })
    .map_err(Failed::Line)?;
    // Not before: macOS throws a Unix socket away that is on its way while nobody else has it open.
    drop(its);
    std::mem::forget(guard);
    Ok(Launched {
        process: server,
        gone,
    })
}

struct End<'a>(&'a Server);

impl Drop for End<'_> {
    fn drop(&mut self) {
        self.0.kill();
    }
}

/// Waits for the end of the process and reaps it under the lock, so that nobody signals a number that is free again.
fn watch(server: Arc<Server>, tell: oneshot::Sender<Option<String>>) -> io::Result<()> {
    let pid = server
        .child
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .and_then(|c| Pid::from_raw(c.id() as i32));
    std::thread::Builder::new()
        .name("x-wait".into())
        .spawn(move || {
            if let Some(pid) = pid {
                let how = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
                while let Err(rustix::io::Errno::INTR) = waitid(WaitId::Pid(pid), how) {}
            }
            let child = server
                .child
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let code = child.and_then(|mut c| c.wait().ok()).and_then(|s| s.code());
            let _ = server.control.shutdown(Shutdown::Both);
            let other = code == Some(myxterm_x_server::EXIT_OTHER_BUILD as i32);
            let _ = tell.send(other.then(|| crate::OTHER_BUILD.to_string()));
        })?;
    Ok(())
}

/// The server's log is hostile text: bounded, made harmless, and kept by nobody but the lab.
fn read_log(mut from: impl Read, log: fn(&str)) {
    let mut text = LogText::default();
    let mut part = [0u8; 4096];
    while let Ok(n) = from.read(&mut part) {
        let Some(lines) = (n > 0).then(|| text.feed(&part[..n])).flatten() else {
            break;
        };
        lines.iter().for_each(|l| log(l));
        std::thread::sleep(Duration::from_secs(n as u64) / 16384);
    }
}
