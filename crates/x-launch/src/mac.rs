//! The X server without a screen on macOS (experimental, behind the feature `mac`): it draws into memory, and MyXterm shows
//! its windows in a tab.
//!
//! **The cage** is a sandbox profile that denies everything and allows only what a program needs to start (`mac.sb`). The
//! server gets one descriptor, its standard input: an unnamed pair of Unix sockets. Over it come the start block, our own
//! connection, the keymap and then every client. Unlike on Windows the server has no way to the screen, the keyboard or the
//! clipboard: what it draws is a picture that MyXterm fetches. Before it reads the start block the server itself makes sure
//! that it is in this cage and has the hardened runtime, and ends with [`EXIT_NO_CAGE`] when it isn't.
//!
//! **Memory** has no hard limit on macOS for small pieces. The server counts what it uses between the programs' turns and ends
//! itself. In case it no longer does as it should, it is also looked at from outside ([`MEMORY`]): when a program is let in,
//! while it draws, and when the system says that memory is short.
//! Sockets would hold memory of the system's that is nobody's (measured: 16 MB for a pair, also for one that is parked in
//! the queue of another), so the cage lets none be made, and few descriptors can be open.

mod memory;

use crate::{Cage, PROGRAM};
use myxterm_spawn_lock::SpawnAlone as _;
use myxterm_x_server::{
    Cookie, KEYMAP_MAX, Launch, Launched, LogText, Mark, Mode, Process, SERVER_BUILD, SOCKET_INFO,
    Socket, pairs, take,
};
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process, waitid};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, IoSlice, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use zeroize::Zeroizing;

const MAGIC: u32 = 0x3258_484d; // "MHX2"
/// Seven numbers and two cookies.
const START: usize = 7 * 4 + 2 * 16;
/// The start block and every answer.
const TIME: Duration = Duration::from_secs(3);
const PROFILE: &str = include_str!("mac.sb");
/// The server's word that it isn't caged as it should be.
const EXIT_NO_CAGE: i32 = 4;
/// Its word that the programs used more than [`MEMORY`], or all that macOS still gives it.
const EXIT_TOO_LARGE: i32 = 5;
const NO_CAGE: &str = "MyXterm's X server found that macOS doesn't keep it away from your files, so it ended itself. This can be so on other versions of macOS than 15 and 26, where it was tried. Remote windows can't open; the terminal goes on.";
/// Translated programs need what the cage refuses.
pub(crate) const TRANSLATED: &str = "MyXterm's X server doesn't run in the Intel version of MyXterm on a Mac with Apple silicon, so remote windows can't open. Use MyXterm for Apple silicon.";
const TOO_LARGE: &str = "MyXterm's X server used up the memory it may have (512 MB) and was ended. Its windows are closed; the terminal goes on. Reconnect the tab to use X11 again.";
/// A server that uses more is ended. A screen of 5120x2880 takes 60 MB, the pictures of large programs some hundred.
pub const MEMORY: u64 = 512 << 20;
/// Between two looks at it while the server draws.
const LOOK: Duration = Duration::from_millis(250);

/// Every running server, for the moment when memory gets short.
static RUNNING: Mutex<Vec<Weak<Server>>> = Mutex::new(Vec::new());

/// Our own connection to a server that has just been started. The windows are drawn from it, and nothing remote is let in
/// before [`Show`] is done with it.
pub struct Viewer {
    pub stream: UnixStream,
    pub cookie: Cookie,
    /// Makes a new connection that counts as one of the remote programs, for the text they have marked, and the cookie for it.
    pub door: Box<dyn Fn() -> io::Result<UnixStream> + Send + Sync>,
    pub programs: Cookie,
    /// To be called whenever the server has drawn. Looks at its memory now and then.
    pub look: Box<dyn Fn() + Send + Sync>,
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
    /// One question and its answer at a time.
    asking: Mutex<()>,
    /// Sockets on their way to the relay thread, in the order of their records.
    waiting: Mutex<VecDeque<Socket>>,
    looked: Mutex<Option<Instant>>,
    too_large: AtomicBool,
    /// Set when the process is gone: its reason, when there is one to say.
    ended: OnceLock<Option<&'static str>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Server {
    fn kill(&self) {
        let _ = self.control.shutdown(Shutdown::Both);
        let child = lock(&self.child);
        if let Some(pid) = child.as_ref().and_then(|c| Pid::from_raw(c.id() as i32)) {
            let _ = kill_process(pid, Signal::KILL);
        }
    }

    /// Ends it when it uses too much memory.
    fn look(&self) {
        *lock(&self.looked) = Some(Instant::now());
        let used = {
            let child = lock(&self.child);
            child.as_ref().and_then(|c| memory::used(c.id() as i32))
        };
        if used.is_some_and(|n| n > MEMORY) {
            self.too_large.store(true, Ordering::SeqCst);
            self.kill();
        }
    }

    fn look_now_and_then(&self) {
        let due = lock(&self.looked).is_none_or(|t| t.elapsed() >= LOOK);
        if due {
            self.look();
        }
    }

    /// Gives one connection to the server. Returns its answer: 1 taken, 0 refused.
    fn give(&self, socket: &Socket) -> io::Result<u8> {
        let _one = lock(&self.asking);
        self.look();
        hand(&self.control, b"c", socket)?;
        let mut answer = [0u8];
        match take(&self.control, &mut answer)? {
            0 => Err(io::ErrorKind::UnexpectedEof.into()),
            _ => Ok(answer[0]),
        }
    }

    /// The shared part writes one record for each socket and waits for one byte. Here the record is only a sign: the socket
    /// itself goes over the server's own connection, and its answer comes back.
    fn relay(&self, mut records: Socket) -> io::Result<()> {
        loop {
            let mut record = [0u8; SOCKET_INFO];
            records.read_exact(&mut record)?;
            let next = lock(&self.waiting).pop_front();
            let socket = next.ok_or(io::ErrorKind::InvalidData)?;
            records.write_all(&[self.give(&socket)?])?;
        }
    }
}

impl Process for Server {
    fn duplicate(&self, socket: &Socket) -> io::Result<[u8; SOCKET_INFO]> {
        let mut waiting = lock(&self.waiting);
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

pub(crate) fn launch(
    cage: &Cage,
    folder: &std::path::Path,
    checked: &File,
    l: &Launch,
) -> Result<Launched, String> {
    let show = cage
        .show
        .as_ref()
        .ok_or("MyXterm's X server has no tab to draw in.")?;
    run(cage, folder, checked, l, show).map_err(|e| match e {
        Failed::Line(s) => s,
        Failed::Io(e) => format!("MyXterm's X server can't be started: {e}."),
    })
}

/// Whether a server of this MyXterm runs, or has ended and is not reaped yet.
pub(crate) fn one_runs() -> bool {
    let all = lock(&RUNNING);
    let mut all = all.iter().filter_map(Weak::upgrade);
    all.any(|s| s.ended.get().is_none())
}

/// What happens when the system says that memory is short.
fn look_at_all() {
    let all: Vec<_> = lock(&RUNNING).iter().filter_map(Weak::upgrade).collect();
    all.iter().for_each(|s| s.look());
}

pub(crate) fn translated() -> bool {
    memory::translated()
}

/// What a process of ours uses, as `look` sees it, for tests.
#[cfg(feature = "lab")]
pub fn memory_of(pid: i32) -> Option<u64> {
    memory::used(pid)
}

/// The system's word, for a test: only an administrator can make it say so.
#[cfg(feature = "lab")]
pub fn memory_is_short() {
    memory::say_short();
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

fn run(
    cage: &Cage,
    folder: &std::path::Path,
    checked: &File,
    l: &Launch,
    show: &Show,
) -> Result<Launched, Failed> {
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
    let [(control, theirs), (ours, its)] = pairs()?;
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
    memory::few_descriptors(&mut start);
    let mut child = start
        .arg(&program)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_alone()?;
    let err = child.stderr.take();
    let server = Arc::new(Server {
        child: Mutex::new(Some(child)),
        control,
        asking: Mutex::default(),
        waiting: Mutex::default(),
        looked: Mutex::default(),
        too_large: AtomicBool::new(false),
        ended: OnceLock::new(),
    });
    // From here on every way out ends the process.
    let guard = End(&server);
    let (tell, gone) = oneshot::channel();
    watch(server.clone(), tell, cage.log)?;
    // The file is started by its name, and macOS lets it be replaced while it is open. This finds a replacement that was
    // there at the start, before the server gets anything; a program of the user's own could also change MyXterm itself.
    let what = |m: std::fs::Metadata| (m.dev(), m.ino(), m.size(), m.mtime(), m.mtime_nsec());
    if what(program.metadata()?) != what(checked.metadata()?) {
        return Err(Failed::Line(crate::OTHER_BUILD.into()));
    }
    memory::when_short(look_at_all);
    {
        let mut all = lock(&RUNNING);
        all.retain(|s| s.strong_count() > 0);
        all.push(Arc::downgrade(&server));
    }
    if let Err(e) = begin(&server, err, l, viewer, keymap, cage, (ours, its), show) {
        // When the server ended itself, its reason is the thing to say.
        server.kill();
        let its_own = (0..100).find_map(|_| {
            std::thread::sleep(Duration::from_millis(10));
            server.ended.get()
        });
        return Err(match its_own.copied().flatten() {
            Some(line) => Failed::Line(line.into()),
            None => e,
        });
    }
    std::mem::forget(guard);
    Ok(Launched {
        process: server,
        gone,
    })
}

/// Everything the server gets before the first remote program.
#[allow(clippy::too_many_arguments)]
fn begin(
    server: &Arc<Server>,
    err: Option<std::process::ChildStderr>,
    l: &Launch,
    viewer: Cookie,
    keymap: &[u8],
    cage: &Cage,
    (ours, its): (UnixStream, UnixStream),
    show: &Show,
) -> Result<(), Failed> {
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
    let (door, look) = (Arc::downgrade(server), Arc::downgrade(server));
    show(Viewer {
        stream: ours,
        cookie: viewer,
        door: Box::new(move || {
            let server = door.upgrade().ok_or(io::ErrorKind::NotConnected)?;
            let [(near, far)] = pairs()?;
            match server.give(&far)? {
                1 => Ok(near),
                _ => Err(io::ErrorKind::ConnectionRefused.into()),
            }
        }),
        programs: l.cookie.clone(),
        look: Box::new(move || {
            if let Some(s) = look.upgrade() {
                s.look_now_and_then();
            }
        }),
        mark: l.mark.clone(),
        mode: l.mode,
    })
    .map_err(Failed::Line)?;
    // Not before: macOS throws a Unix socket away that is on its way while nobody else has it open.
    drop(its);
    Ok(())
}

struct End<'a>(&'a Server);

impl Drop for End<'_> {
    fn drop(&mut self) {
        self.0.kill();
    }
}

/// Waits for the end of the process and reaps it under the lock, so that nobody signals a number that is free again.
fn watch(
    server: Arc<Server>,
    tell: oneshot::Sender<Option<String>>,
    log: fn(&str),
) -> io::Result<()> {
    let pid = lock(&server.child)
        .as_ref()
        .and_then(|c| Pid::from_raw(c.id() as i32));
    std::thread::Builder::new()
        .name("x-wait".into())
        .spawn(move || {
            if let Some(pid) = pid {
                let how = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
                while let Err(rustix::io::Errno::INTR) = waitid(WaitId::Pid(pid), how) {}
            }
            let child = lock(&server.child).take();
            let end = child.and_then(|mut c| c.wait().ok());
            log(&end.map_or("no end seen".into(), |s| format!("the process ended: {s}")));
            let code = end.and_then(|s| s.code());
            let _ = server.control.shutdown(Shutdown::Both);
            let why = match code {
                Some(EXIT_NO_CAGE) => Some(NO_CAGE),
                Some(EXIT_TOO_LARGE) => Some(TOO_LARGE),
                Some(c) if c == myxterm_x_server::EXIT_OTHER_BUILD as i32 => {
                    Some(crate::OTHER_BUILD)
                }
                _ => server.too_large.load(Ordering::SeqCst).then_some(TOO_LARGE),
            };
            let _ = server.ended.set(why);
            let _ = tell.send(why.map(Into::into));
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
