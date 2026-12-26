//! Requests in, answers out. The session's reader thread hands messages over and never waits; every shared folder has one
//! worker thread, started by its first request, so a slow folder holds up nothing but itself; answers go to the session's
//! writer, which takes them only when no key or mouse input waits.
//!
//! What the server was told is over doesn't happen afterwards (review R1 M2): a request carries a deadline and the
//! connection's generation, and a worker drops it before it starts when either is over. Stopping, a new server, an error or
//! the end of the session close the files and delete nothing; a file marked for deletion goes only when the server closes it.

use crate::fs::{Folder, Fs, Kind, Make, Want};
use crate::names;
use crate::places::{self, Env, Os, Place};
use myxterm_rdp::folders::{
    Answer, Asked, Assembler, How, LockKind, MAX_PIECE, Meta, Op, Open, Reply, Request, Status,
};
use myxterm_rdp::proto::Command;
use myxterm_remote_display::side::{Nudge, Side};
use myxterm_remote_display::supervisor::Frame;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Open files and folders of one session.
pub const MAX_OPEN: usize = 64;
/// Requests waiting for one folder.
const MAX_QUEUE: usize = 64;
/// Bytes of writes waiting in one session.
const MAX_WAITING: usize = 16 << 20;
/// Bytes of answers waiting for the pipe; a worker with more to say waits.
const MAX_ANSWERS: usize = 8 << 20;
/// Answers waiting for the pipe. The helper never has this many questions open.
const MAX_ANSWER_FRAMES: usize = 4096;
/// Locks one folder remembers.
const MAX_LOCKS: usize = 1024;
/// How long a request may wait or run before it no longer happens. Shorter than the helper's own 30 s.
pub const DEADLINE: Duration = Duration::from_secs(25);
/// Worker threads of the whole app, the ones stuck in a dead network folder included. Folders in use at one time, not
/// folders shared: a worker without work leaves ([`IDLE`]).
const MAX_WORKERS: usize = 256;
/// A folder where nothing is open and nothing was asked for this long gives its worker back.
const IDLE: Duration = Duration::from_secs(30);
static WORKERS: AtomicUsize = AtomicUsize::new(0);

/// A folder to share, as the session says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub path: PathBuf,
    pub changes: bool,
}

/// Why a folder isn't shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenFailure {
    NotFound,
    /// Rights, or macOS' privacy settings.
    Denied,
    NotFolder,
    NoAnswer,
    /// MyXterm's own folder.
    Own,
}

/// An open folder, ready to share.
pub struct Opened {
    /// The drive's name on the remote computer.
    pub name: String,
    /// The path it was opened by ([`Spec::path`]).
    pub written: String,
    /// The real path of the open handle.
    pub real: String,
    pub place: Place,
    /// Whether it can be changed: asked for, and the place allows it.
    pub changes: bool,
    folder: Folder,
}

impl Opened {
    /// The open folder itself, for the TFTP and HTTP servers (SRV-001).
    pub fn into_folder(self) -> Folder {
        self.folder
    }
}

impl std::fmt::Debug for Opened {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Opened({:?}, changes: {})", self.place, self.changes)
    }
}

/// Opens every folder, waiting at most `limit` in all; call it off the UI thread. A thread stuck in a dead network folder
/// is left behind and ends with its system call; until then that path isn't tried again, so that a tab that keeps
/// reconnecting doesn't leave one more each time.
pub fn open_all(specs: &[Spec], env: &Env, limit: Duration) -> Vec<Result<Opened, OpenFailure>> {
    open_with(crate::SUPPORTED, specs, env, limit, open_root)
}

type Root = Result<(Folder, String, bool), OpenFailure>;

/// Opens that didn't come back in time.
static STUCK: Mutex<Vec<(u64, PathBuf)>> = Mutex::new(Vec::new());

fn stuck() -> MutexGuard<'static, Vec<(u64, PathBuf)>> {
    STUCK.lock().unwrap_or_else(|p| p.into_inner())
}

fn open_with(
    supported: bool,
    specs: &[Spec],
    env: &Env,
    limit: Duration,
    open: fn(&std::path::Path) -> Root,
) -> Vec<Result<Opened, OpenFailure>> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if !supported {
        return specs.iter().map(|_| Err(OpenFailure::Denied)).collect();
    }
    let until = Instant::now() + limit;
    let waiting: Vec<_> = specs
        .iter()
        .take(myxterm_rdp::folders::MAX_SHARES)
        .map(|s| {
            if stuck().iter().any(|(_, p)| *p == s.path) {
                return Err(OpenFailure::NoAnswer);
            }
            let (tx, rx) = std::sync::mpsc::channel();
            let path = s.path.clone();
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let back = Arc::new(AtomicBool::new(false));
            let is_back = Arc::clone(&back);
            let started = std::thread::Builder::new()
                .name("rdp-folder-open".into())
                .spawn(move || {
                    let r = open(&path);
                    let mut g = stuck();
                    is_back.store(true, Ordering::Release);
                    g.retain(|(i, _)| *i != id);
                    drop(g);
                    let _ = tx.send(r);
                });
            started
                .map(|_| (rx, id, back))
                .map_err(|_| OpenFailure::NoAnswer)
        })
        .collect();
    let mut taken: Vec<String> = Vec::new();
    specs
        .iter()
        .zip(waiting)
        .map(|(spec, started)| {
            let left = until.saturating_duration_since(Instant::now());
            let (rx, id, back) = started?;
            let (folder, real, mount) = rx.recv_timeout(left).map_err(|_| {
                let mut g = stuck();
                if !back.load(Ordering::Acquire) {
                    g.push((id, spec.path.clone()));
                }
                OpenFailure::NoAnswer
            })??;
            let place = places::classify(&real, mount, Os::HERE, env);
            if place == Place::Own {
                return Err(OpenFailure::Own);
            }
            let leaf = real.rsplit(['/', '\\']).find(|s| !s.is_empty());
            let name = names::drive_name(leaf.unwrap_or("Disk"), &taken);
            taken.push(name.clone());
            Ok(Opened {
                name,
                written: spec.path.to_string_lossy().into_owned(),
                real,
                place,
                changes: spec.changes && place.may_change(),
                folder,
            })
        })
        .collect()
}

#[cfg(unix)]
fn open_root(path: &std::path::Path) -> Root {
    use rustix::fs::{AtFlags, Mode, OFlags};
    use rustix::io::Errno;
    let why = |e: Errno| match e {
        Errno::NOENT => OpenFailure::NotFound,
        Errno::NOTDIR => OpenFailure::NotFolder,
        Errno::TIMEDOUT | Errno::STALE | Errno::IO => OpenFailure::NoAnswer,
        _ => OpenFailure::Denied,
    };
    if !path.is_absolute() {
        return Err(OpenFailure::NotFound);
    }
    let root = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(why)?;
    #[cfg(target_os = "macos")]
    let real = rustix::fs::getpath(&root)
        .map_err(why)?
        .into_string()
        .map_err(|_| OpenFailure::Denied)?;
    #[cfg(not(target_os = "macos"))]
    let real = {
        use std::os::fd::AsRawFd as _;
        rustix::fs::readlink(format!("/proc/self/fd/{}", root.as_raw_fd()), Vec::new())
            .map_err(why)?
            .into_string()
            .map_err(|_| OpenFailure::Denied)?
    };
    let here = rustix::fs::fstat(&root).map_err(why)?;
    let above = rustix::fs::statat(&root, "..", AtFlags::SYMLINK_NOFOLLOW);
    let mount = above.is_ok_and(|a| a.st_dev != here.st_dev);
    let folder = Folder::new(root).map_err(|_| OpenFailure::Denied)?;
    Ok((folder, real, mount))
}

#[cfg(windows)]
fn open_root(path: &std::path::Path) -> Root {
    let why = |e: std::io::Error| match e.raw_os_error() {
        Some(2 | 3 | 15 | 53 | 67 | 123) => OpenFailure::NotFound,
        Some(267) => OpenFailure::NotFolder,
        Some(21 | 55 | 59 | 64 | 121 | 1231) => OpenFailure::NoAnswer,
        _ => OpenFailure::Denied,
    };
    if !path.is_absolute() {
        return Err(OpenFailure::NotFound);
    }
    let root = myxterm_dir_handle::open_root(path).map_err(why)?;
    let i = myxterm_dir_handle::info(&root).map_err(|_| OpenFailure::Denied)?;
    if !i.directory {
        return Err(OpenFailure::NotFolder);
    }
    let real = myxterm_dir_handle::final_path(&root).map_err(why)?;
    // A disk mounted into a folder is a whole disk. If the folder above can't be asked, it is an ordinary one.
    let mount = std::path::Path::new(&real)
        .parent()
        .and_then(|up| myxterm_dir_handle::open_root(up).ok())
        .and_then(|up| myxterm_dir_handle::serial(&up).ok())
        .zip(myxterm_dir_handle::serial(&root).ok())
        .is_some_and(|(up, here)| up != here);
    let folder = Folder::new(root).map_err(|_| OpenFailure::Denied)?;
    Ok((folder, real, mount))
}

/// What the remote computer did in the shared folders, counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    pub created: u32,
    pub changed: u32,
    pub deleted: u32,
    pub renamed: u32,
    /// Files that were only in the cloud and were downloaded because the remote computer opened them.
    pub fetched: u32,
}

type Clock = Box<dyn Fn() -> Duration + Send + Sync>;

/// The shared folders of one connection attempt and everything after it, reconnects of the helper's own included.
pub struct Folders {
    inner: Arc<Inner>,
}

struct Inner {
    nudge: Nudge,
    clock: Clock,
    state: Mutex<State>,
    /// A worker waits here for room among the answers.
    room: Condvar,
    shares: Vec<Share>,
    next_file: AtomicU32,
    open: AtomicUsize,
    /// Open files the server has written to.
    unsaved: AtomicUsize,
    /// Changing operations running now.
    changing: AtomicUsize,
    /// Requests that reached the file system (tests).
    done: AtomicU64,
    created: AtomicU32,
    changed: AtomicU32,
    deleted: AtomicU32,
    renamed: AtomicU32,
    fetched: AtomicU32,
    /// [`IDLE`].
    idle: Duration,
}

/// Runs a share's worker until the end or until it has been idle; then there is a new one of these.
type Start = Box<dyn FnOnce(Arc<Inner>, usize) + Send>;

fn starter<F: Fs>(fs: F) -> Start {
    Box::new(move |inner, share| Worker::new(inner, share, fs).run())
}

struct Share {
    wake: Condvar,
    changes: bool,
    /// Full while no worker runs. Taken alone or with the state's lock held, never the other way round.
    start: Mutex<Option<Start>>,
}

#[derive(Default)]
struct State {
    asm: Assembler,
    /// Goes up when the server starts over; older requests and open files are void.
    generation: u64,
    /// Nothing more is done or answered.
    over: bool,
    queues: Vec<VecDeque<Job>>,
    /// Goes up when the helper has answered everything of a folder with an error ([`Asked::GiveUp`]).
    given_up: Vec<u64>,
    /// Bytes of write data in `queues`.
    waiting: usize,
    answers: VecDeque<Frame>,
    answer_bytes: usize,
}

struct Job {
    request: Request,
    arrived: Duration,
    /// The server was told that it failed.
    void: bool,
}

fn data_len(r: &Request) -> usize {
    match &r.op {
        Op::Write { data, .. } => data.len(),
        _ => 0,
    }
}

impl Folders {
    pub fn new(opened: Vec<Opened>) -> Folders {
        let start = Instant::now();
        Folders::with(
            opened.into_iter().map(|o| (o.folder, o.changes)).collect(),
            Box::new(move || start.elapsed()),
            IDLE,
        )
    }

    fn with<F: Fs>(folders: Vec<(F, bool)>, clock: Clock, idle: Duration) -> Folders {
        let shares: Vec<Share> = folders
            .into_iter()
            .map(|(fs, changes)| Share {
                wake: Condvar::new(),
                changes,
                start: Mutex::new(Some(starter(fs))),
            })
            .collect();
        let state = State {
            queues: shares.iter().map(|_| VecDeque::new()).collect(),
            given_up: vec![0; shares.len()],
            ..State::default()
        };
        Folders {
            inner: Arc::new(Inner {
                nudge: Nudge::default(),
                clock,
                state: Mutex::new(state),
                room: Condvar::new(),
                shares,
                next_file: AtomicU32::new(1),
                open: AtomicUsize::new(0),
                unsaved: AtomicUsize::new(0),
                changing: AtomicUsize::new(0),
                done: AtomicU64::new(0),
                created: AtomicU32::new(0),
                changed: AtomicU32::new(0),
                deleted: AtomicU32::new(0),
                renamed: AtomicU32::new(0),
                fetched: AtomicU32::new(0),
                idle,
            }),
        }
    }

    /// Ends the sharing at once: nothing waiting is done, every file is closed, nothing is deleted. `true`: a change was
    /// running in this moment and may still be completed.
    pub fn stop(&self) -> bool {
        self.inner.end();
        self.inner.changing.load(Ordering::Acquire) > 0
    }

    /// Whether the server is in the middle of writing a file (it wrote to one and hasn't closed it).
    pub fn writing(&self) -> bool {
        self.inner.unsaved.load(Ordering::Acquire) > 0
    }

    pub fn changes(&self) -> Changes {
        let n = |a: &AtomicU32| a.load(Ordering::Relaxed);
        let i = &self.inner;
        Changes {
            created: n(&i.created),
            changed: n(&i.changed),
            deleted: n(&i.deleted),
            renamed: n(&i.renamed),
            fetched: n(&i.fetched),
        }
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        self.inner.end();
    }
}

impl Side for Folders {
    fn event(&self, tag: u8, payload: &[u8]) -> Result<(), &'static str> {
        let now = (self.inner.clock)();
        let mut g = self.inner.lock();
        let asked = g.asm.push(tag, payload).map_err(|e| e.0)?;
        if g.over {
            return Ok(());
        }
        match asked {
            None => {}
            Some(Asked::Reset) => {
                g.generation += 1;
                g.drop_waiting();
                self.inner.wake_all();
            }
            Some(Asked::GiveUp(share)) => {
                let share = usize::from(share);
                if share >= self.inner.shares.len() {
                    return Err("a request for a folder that isn't shared");
                }
                g.given_up[share] += 1;
                for j in &mut g.queues[share] {
                    j.void = true;
                }
            }
            Some(Asked::Request(request)) => {
                let share = usize::from(request.share);
                if share >= self.inner.shares.len() {
                    return Err("a request for a folder that isn't shared");
                }
                let len = data_len(&request);
                if g.queues[share].len() >= MAX_QUEUE || g.waiting + len > MAX_WAITING {
                    if g.answers.len() >= MAX_ANSWER_FRAMES {
                        return Err("too many folder requests");
                    }
                    let id = request.id;
                    g.answer(Reply {
                        id,
                        result: Err(Status::INSUFFICIENT_RESOURCES),
                    });
                    drop(g);
                    self.inner.nudge.wake();
                    return Ok(());
                }
                g.waiting += len;
                g.queues[share].push_back(Job {
                    request,
                    arrived: now,
                    void: false,
                });
                self.inner.shares[share].wake.notify_all();
                drop(g);
                self.inner.start(share);
            }
        }
        Ok(())
    }

    fn take(&self) -> Option<Frame> {
        let mut g = self.inner.lock();
        let f = g.answers.pop_front()?;
        g.answer_bytes -= f.len();
        self.inner.room.notify_all();
        Some(f)
    }

    fn nudge(&self) -> &Nudge {
        &self.inner.nudge
    }

    fn writer_gone(&self) {
        self.inner.end();
    }

    fn helper_gone(&self) {
        self.inner.end();
    }
}

impl State {
    fn drop_waiting(&mut self) {
        for q in &mut self.queues {
            q.clear();
        }
        self.waiting = 0;
        self.answers.clear();
        self.answer_bytes = 0;
    }

    fn answer(&mut self, r: Reply) {
        let f = Command::Folder(r).encode();
        self.answer_bytes += f.len();
        self.answers.push_back(f);
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn wake_all(&self) {
        for s in &self.shares {
            s.wake.notify_all();
        }
        self.room.notify_all();
    }

    fn end(&self) {
        let mut g = self.lock();
        g.over = true;
        g.generation += 1;
        g.drop_waiting();
        self.wake_all();
    }

    /// The folder's worker while none runs.
    fn starter(&self, share: usize) -> MutexGuard<'_, Option<Start>> {
        self.shares[share]
            .start
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// Starts the folder's worker if none runs.
    fn start(self: &Arc<Self>, share: usize) {
        let Some(run) = self.starter(share).take() else {
            return;
        };
        let room = WORKERS
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_WORKERS).then_some(n + 1)
            })
            .is_ok();
        if room {
            struct Leave;
            impl Drop for Leave {
                fn drop(&mut self) {
                    WORKERS.fetch_sub(1, Ordering::AcqRel);
                }
            }
            let leave = Leave;
            let inner = Arc::clone(self);
            let r = std::thread::Builder::new()
                .name("rdp-folder".into())
                .spawn(move || {
                    let _leave = leave;
                    run(inner, share);
                });
            if r.is_ok() {
                return;
            }
        } else {
            // Before the queue is emptied: who finds none here has its request answered below.
            *self.starter(share) = Some(run);
        }
        // No worker: say so for everything that waits. (After a failed spawn the folder stays closed.)
        let mut g = self.lock();
        let jobs: Vec<Job> = g.queues[share].drain(..).collect();
        for j in jobs {
            g.waiting -= data_len(&j.request);
            g.answer(Reply {
                id: j.request.id,
                result: Err(Status::INSUFFICIENT_RESOURCES),
            });
        }
        drop(g);
        self.nudge.wake();
    }
}

struct Lock {
    file: u32,
    id: (u64, u64),
    start: u64,
    end: u64,
    exclusive: bool,
}

struct OpenFile<F: Fs> {
    node: F::Node,
    names: Vec<String>,
    folder: bool,
    write: bool,
    delete: bool,
    times: bool,
    /// Goes when the server closes it.
    doomed: bool,
    /// The server changed its contents.
    dirty: bool,
    /// Whether its bytes are here was looked at.
    here: bool,
    listing: Option<(names::Pattern, Option<F::Listing>)>,
}

struct Worker<F: Fs> {
    inner: Arc<Inner>,
    share: usize,
    changes: bool,
    fs: F,
    generation: u64,
    files: HashMap<u32, OpenFile<F>>,
    locks: Vec<Lock>,
    /// The request in hand: its arrival, and [`State::given_up`] when it was taken.
    arrived: Duration,
    given_up: u64,
}

/// Counts a running change, for [`Folders::stop`].
struct Changing(Arc<Inner>);
impl Drop for Changing {
    fn drop(&mut self) {
        self.0.changing.fetch_sub(1, Ordering::AcqRel);
    }
}

// Access bits of an open.
const READ_ONLY_BITS: u32 = 0x8000_0000 // GENERIC_READ
    | 0x2000_0000 // GENERIC_EXECUTE
    | 0x0200_0000 // MAXIMUM_ALLOWED
    | 0x0100_0000 // ACCESS_SYSTEM_SECURITY: never given, harmless to hear
    | 0x0010_0000 // SYNCHRONIZE
    | 0x0002_0000 // READ_CONTROL
    | 0x1 // read data, list
    | 0x8 // read extended attributes
    | 0x20 // execute, traverse
    | 0x80; // read attributes
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const MAXIMUM: u32 = 0x0200_0000;
const DELETE: u32 = 0x0001_0000;
const WRITE_DATA: u32 = 0x2 | 0x4;
const WRITE_ATTRIBUTES: u32 = 0x100;
// Options of an open; every other one is ignored.
const FOLDER_FILE: u32 = 0x1;
const NON_FOLDER_FILE: u32 = 0x40;
const DELETE_ON_CLOSE: u32 = 0x1000;
const OPEN_BY_ID: u32 = 0x2000;

/// The server's bits turned into what this crate knows. The only place that reads them.
fn want(o: &Open, changes: bool, leaf: Option<&str>) -> Result<(Want, bool), Status> {
    if o.options & OPEN_BY_ID != 0 {
        return Err(Status::NOT_SUPPORTED);
    }
    let kind = match (
        o.options & FOLDER_FILE != 0,
        o.options & NON_FOLDER_FILE != 0,
    ) {
        (true, true) => return Err(Status::INVALID_PARAMETER),
        (true, false) => Kind::Folder,
        (false, true) => Kind::File,
        (false, false) => Kind::Any,
    };
    // SUPERSEDE 0, OPEN 1, CREATE 2, OPEN_IF 3, OVERWRITE 4, OVERWRITE_IF 5
    let (make, empty) = match o.disposition {
        0 | 5 => (Make::OpenOrNew, true),
        1 => (Make::Open, false),
        2 => (Make::New, false),
        3 => (Make::OpenOrNew, false),
        4 => (Make::Open, true),
        _ => return Err(Status::INVALID_PARAMETER),
    };
    if empty && kind == Kind::Folder {
        return Err(Status::INVALID_PARAMETER);
    }
    let doom = o.options & DELETE_ON_CLOSE != 0;
    if !changes {
        if make == Make::New || empty {
            return Err(Status::MEDIA_WRITE_PROTECTED);
        }
        if doom || o.access & !READ_ONLY_BITS != 0 {
            return Err(Status::ACCESS_DENIED);
        }
        return Ok((
            Want {
                kind,
                make: Make::Open,
                write: false,
                delete: false,
                times: false,
                empty: false,
            },
            false,
        ));
    }
    let all = o.access & GENERIC_ALL != 0;
    let write = all || empty || o.access & (GENERIC_WRITE | WRITE_DATA) != 0;
    let mut make = make;
    if leaf.is_some_and(|l| !names::creatable(l)) {
        if write || make == Make::New {
            return Err(Status::ACCESS_DENIED);
        }
        make = Make::Open;
    }
    Ok((
        Want {
            kind,
            make,
            write,
            delete: all || doom || o.access & (DELETE | MAXIMUM) != 0,
            times: all || o.access & (GENERIC_WRITE | WRITE_ATTRIBUTES | MAXIMUM) != 0,
            empty,
        },
        doom,
    ))
}

impl<F: Fs> Worker<F> {
    fn new(inner: Arc<Inner>, share: usize, fs: F) -> Worker<F> {
        let changes = inner.shares[share].changes;
        Worker {
            inner,
            share,
            changes,
            fs,
            generation: 0,
            files: HashMap::new(),
            locks: Vec::new(),
            arrived: Duration::ZERO,
            given_up: 0,
        }
    }

    fn run(mut self) {
        let inner = Arc::clone(&self.inner);
        // Everything that arrived before this moment is void: the server was told so.
        let mut void_before = Duration::ZERO;
        loop {
            let mut g = inner.lock();
            while g.generation == self.generation && g.queues[self.share].is_empty() {
                let wake = &inner.shares[self.share].wake;
                if !self.files.is_empty() {
                    g = wake.wait(g).unwrap_or_else(|p| p.into_inner());
                    continue;
                }
                let (back, time) = wake
                    .wait_timeout(g, inner.idle)
                    .unwrap_or_else(|p| p.into_inner());
                g = back;
                if time.timed_out()
                    && g.generation == self.generation
                    && g.queues[self.share].is_empty()
                {
                    // Under the state's lock: the next request finds this, or this found the request.
                    *inner.starter(self.share) = Some(starter(self.fs));
                    return;
                }
            }
            if g.generation != self.generation {
                self.generation = g.generation;
                let over = g.over;
                drop(g);
                self.close_all();
                if over {
                    return;
                }
                continue;
            }
            let Some(job) = g.queues[self.share].pop_front() else {
                continue;
            };
            g.waiting -= data_len(&job.request);
            self.given_up = g.given_up[self.share];
            drop(g);
            let start = (self.inner.clock)();
            let id = job.request.id;
            if job.void || job.arrived < void_before || start.saturating_sub(job.arrived) > DEADLINE
            {
                // The server has forgotten this file; nothing is deleted.
                if let Op::Close { file } = job.request.op {
                    self.forget(file);
                }
                self.send(id, Err(Status::IO_TIMEOUT));
                continue;
            }
            self.arrived = job.arrived;
            let result = self.perform(id, job.request.op);
            self.inner.done.fetch_add(1, Ordering::AcqRel);
            let now = (self.inner.clock)();
            if now.saturating_sub(start) > DEADLINE {
                void_before = now;
            }
            if let Some(r) = result {
                self.send(id, r);
            }
        }
    }

    /// Nothing marked for deletion is deleted here.
    fn close_all(&mut self) {
        for (_, f) in self.files.drain() {
            self.inner.open.fetch_sub(1, Ordering::AcqRel);
            if f.dirty {
                self.inner.unsaved.fetch_sub(1, Ordering::AcqRel);
            }
        }
        self.locks.clear();
    }

    /// Whether the request in hand still counts.
    fn still_wanted(&self) -> Result<(), Status> {
        if (self.inner.clock)().saturating_sub(self.arrived) > DEADLINE {
            return Err(Status::IO_TIMEOUT);
        }
        let g = self.inner.lock();
        if g.generation != self.generation {
            return Err(Status::CANCELLED);
        }
        if g.given_up[self.share] != self.given_up {
            return Err(Status::IO_TIMEOUT);
        }
        Ok(())
    }

    /// Waits for room; `false`: the server has started over or it is all over.
    fn send(&self, id: u32, result: Result<Answer, Status>) -> bool {
        let mut g = self.inner.lock();
        while g.generation == self.generation
            && (g.answer_bytes >= MAX_ANSWERS || g.answers.len() >= MAX_ANSWER_FRAMES / 2)
        {
            g = self.inner.room.wait(g).unwrap_or_else(|p| p.into_inner());
        }
        if g.generation != self.generation {
            return false;
        }
        g.answer(Reply { id, result });
        drop(g);
        self.inner.nudge.wake();
        true
    }

    /// Every operation that changes something on this computer begins here.
    fn change(&self) -> Result<Changing, Status> {
        if !self.changes {
            return Err(Status::MEDIA_WRITE_PROTECTED);
        }
        self.inner.changing.fetch_add(1, Ordering::AcqRel);
        let c = Changing(Arc::clone(&self.inner));
        // After counting: a stop from here on either sees this change or stops it.
        self.still_wanted()?;
        Ok(c)
    }

    fn file(&self, n: u32) -> Result<&OpenFile<F>, Status> {
        self.files.get(&n).ok_or(Status::INVALID_HANDLE)
    }

    /// `None`: the answer has been sent already.
    fn perform(&mut self, id: u32, op: Op) -> Option<Result<Answer, Status>> {
        Some(match op {
            Op::Open(o) => self.open(&o),
            Op::Close { file } => self.close(file),
            Op::Read { file, offset, len } => return self.read(id, file, offset, len),
            Op::Write { file, offset, data } => self.write(file, offset, &data),
            Op::List { file, pattern } => self.list(file, pattern),
            Op::Info { file } => self.info(file).map(Answer::Info),
            Op::Volume => self.fs.volume().map(|(total, free)| Answer::Volume {
                total,
                free: if self.changes {
                    free.saturating_sub(crate::fs::RESERVE)
                } else {
                    0
                },
                read_only: !self.changes,
            }),
            Op::SetTimes {
                file,
                created,
                accessed,
                written,
            } => self.set_times(file, created, accessed, written),
            Op::SetEnd { file, size } => self.set_end(file, size, false),
            Op::SetAllocation { file, size } => self.set_end(file, size, true),
            Op::SetDelete { file, on } => self.set_delete(file, on),
            Op::Rename {
                file,
                path,
                replace,
            } => self.rename(file, &path, replace),
            Op::Flush { file } => self.flush(file),
            Op::Lock { file, kind, ranges } => self.lock(file, kind, &ranges),
        })
    }

    fn open(&mut self, o: &Open) -> Result<Answer, Status> {
        let names = names::split(&o.path)?;
        let leaf = names.last().map(String::as_str);
        let (mut want, doom) = want(o, self.changes, leaf)?;
        if names.is_empty() {
            if want.make == Make::New || want.empty {
                return Err(Status::OBJECT_NAME_COLLISION);
            }
            if want.kind == Kind::File {
                return Err(Status::FILE_IS_A_DIRECTORY);
            }
            if doom {
                return Err(Status::ACCESS_DENIED);
            }
            // The shared folder itself: only to look into.
            want = Want {
                kind: Kind::Folder,
                make: Make::Open,
                write: false,
                delete: false,
                times: false,
                empty: false,
            };
        }
        if self
            .files
            .values()
            .any(|f| f.doomed && same_names::<F>(&f.names, &names))
        {
            return Err(Status::DELETE_PENDING);
        }
        let room = self
            .inner
            .open
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_OPEN).then_some(n + 1)
            })
            .is_ok();
        if !room {
            return Err(Status::TOO_MANY_OPENED_FILES);
        }
        let r = self.open_one(o, names, want, doom);
        if r.is_err() {
            self.inner.open.fetch_sub(1, Ordering::AcqRel);
        }
        r
    }

    fn open_one(
        &mut self,
        o: &Open,
        names: Vec<String>,
        want: Want,
        doom: bool,
    ) -> Result<Answer, Status> {
        let changing = if want.make != Make::Open || want.empty {
            Some(self.change()?)
        } else {
            None
        };
        let (node, new) = match self.fs.open(&names, want) {
            // On a read-only folder "open or make" is a plain open; nothing there means it would have been made.
            Err(Status::OBJECT_NAME_NOT_FOUND) if !self.changes && o.disposition == 3 => {
                return Err(Status::MEDIA_WRITE_PROTECTED);
            }
            r => r?,
        };
        drop(changing);
        let folder = self.fs.meta(&node)?.directory;
        if new {
            count(&self.inner.created);
            if !folder {
                self.fs.mark(&node);
            }
        }
        let how = match (new, o.disposition) {
            (true, _) => How::Created,
            (false, 0) => How::Superseded,
            (false, 4 | 5) => How::Overwritten,
            _ => How::Opened,
        };
        // Numbers start over some day: then the ones in use are left out.
        let number = loop {
            let n = self.inner.next_file.fetch_add(1, Ordering::Relaxed);
            if n != 0 && !self.files.contains_key(&n) {
                break n;
            }
        };
        self.files.insert(
            number,
            OpenFile {
                node,
                names,
                folder,
                write: want.write && !folder,
                delete: want.delete,
                times: want.times,
                doomed: doom,
                dirty: false,
                here: new,
                listing: None,
            },
        );
        if want.empty && !new {
            self.touched(number);
        }
        Ok(Answer::Opened { file: number, how })
    }

    /// The file's contents are now the server's: count it once, and mark it as coming from another computer.
    fn touched(&mut self, file: u32) {
        let Some(f) = self.files.get_mut(&file) else {
            return;
        };
        if !f.dirty {
            f.dirty = true;
            count(&self.inner.changed);
            self.inner.unsaved.fetch_add(1, Ordering::AcqRel);
            self.fs.mark(&f.node);
        }
    }

    /// Closes a file and deletes nothing.
    fn forget(&mut self, file: u32) -> Option<OpenFile<F>> {
        let f = self.files.remove(&file)?;
        self.inner.open.fetch_sub(1, Ordering::AcqRel);
        self.locks.retain(|l| l.file != file);
        if f.dirty {
            self.inner.unsaved.fetch_sub(1, Ordering::AcqRel);
        }
        Some(f)
    }

    /// Before a file's bytes are touched for the first time: one kept in the cloud is downloaded whole by that, so it needs
    /// the same room as if the server had written it.
    fn bring_here(&mut self, file: u32) -> Result<(), Status> {
        let f = self.file(file)?;
        if f.here || f.folder {
            return Ok(());
        }
        let m = self.fs.meta(&f.node)?;
        let away = m.attributes & crate::fs::CLOUD != 0;
        if away {
            crate::fs::room(0, m.size, self.fs.volume()?.1)?;
        }
        if let Some(f) = self.files.get_mut(&file) {
            f.here = true;
        }
        if away {
            count(&self.inner.fetched);
        }
        Ok(())
    }

    fn close(&mut self, file: u32) -> Result<Answer, Status> {
        let f = self.forget(file).ok_or(Status::INVALID_HANDLE)?;
        if f.doomed {
            let _changing = self.change()?;
            self.fs.delete(&f.node, &f.names)?;
            count(&self.inner.deleted);
        }
        Ok(Answer::Done)
    }

    fn read(
        &mut self,
        id: u32,
        file: u32,
        offset: u64,
        len: u32,
    ) -> Option<Result<Answer, Status>> {
        let r = self.read_pieces(id, file, offset, len);
        match r {
            Ok(()) => None,
            // Pieces that went before are thrown away with the request.
            Err(e) => Some(Err(e)),
        }
    }

    fn read_pieces(&mut self, id: u32, file: u32, offset: u64, len: u32) -> Result<(), Status> {
        let f = self.file(file)?;
        if f.folder || offset.checked_add(u64::from(len)).is_none() {
            return Err(Status::INVALID_PARAMETER);
        }
        self.bring_here(file)?;
        let f = self.file(file)?;
        self.free_of_locks(file, f, offset, u64::from(len), false)?;
        let mut done = 0u32;
        loop {
            let want = (len - done).min(MAX_PIECE as u32) as usize;
            let mut bytes = vec![0; want];
            let n = self
                .fs
                .read(&f.node, offset + u64::from(done), &mut bytes)?;
            bytes.truncate(n);
            done += n as u32;
            let more = n == want && done < len;
            if !self.send(id, Ok(Answer::Data { bytes, more })) || !more {
                return Ok(());
            }
            self.still_wanted()?;
        }
    }

    fn write(&mut self, file: u32, offset: u64, data: &[u8]) -> Result<Answer, Status> {
        let changing = self.change()?;
        let f = self.file(file)?;
        if !f.write {
            return Err(Status::ACCESS_DENIED);
        }
        // Windows' "append" is an offset of all ones; the server translates it, so here it is a mistake.
        if i64::try_from(offset)
            .ok()
            .and_then(|o| o.checked_add(data.len() as i64))
            .is_none()
        {
            return Err(Status::INVALID_PARAMETER);
        }
        self.bring_here(file)?;
        let f = self.file(file)?;
        self.free_of_locks(file, f, offset, data.len() as u64, true)?;
        if !data.is_empty() {
            self.fs.write(&f.node, offset, data)?;
            drop(changing);
            self.touched(file);
        }
        Ok(Answer::Written(data.len() as u32))
    }

    fn list(&mut self, file: u32, pattern: Option<String>) -> Result<Answer, Status> {
        let f = self.files.get_mut(&file).ok_or(Status::INVALID_HANDLE)?;
        if !f.folder {
            return Err(Status::INVALID_PARAMETER);
        }
        if let Some(p) = pattern {
            f.listing = None;
            let (dir, p) = names::split_query(&p)?;
            // The folder is the open one; the path only repeats it.
            if !same_names::<F>(&dir, &f.names) {
                return Err(Status::INVALID_PARAMETER);
            }
            let l = match p.exact {
                Some(_) => None,
                None => Some(self.fs.list(&f.node)?),
            };
            f.listing = Some((p, l));
        }
        let Some((p, l)) = &mut f.listing else {
            return Err(Status::INVALID_PARAMETER);
        };
        let Some(l) = l else {
            let Some(name) = p.exact.take() else {
                return Ok(Answer::Entry(None));
            };
            return Ok(Answer::Entry(self.fs.look_up(&f.node, &name)?));
        };
        let (inner, arrived, generation) = (&self.inner, self.arrived, self.generation);
        let (share, given_up) = (self.share, self.given_up);
        let go_on = || {
            if (inner.clock)().saturating_sub(arrived) > DEADLINE {
                return Err(Status::IO_TIMEOUT);
            }
            let g = inner.lock();
            if g.generation != generation {
                return Err(Status::CANCELLED);
            }
            if g.given_up[share] != given_up {
                return Err(Status::IO_TIMEOUT);
            }
            Ok(())
        };
        let mut seen = 0usize;
        loop {
            let e = self.fs.next(&f.node, l, &go_on)?;
            match e {
                Some(e) if !p.matches(&e.name) => {}
                e => return Ok(Answer::Entry(e)),
            }
            seen += 1;
            if seen.is_multiple_of(256) {
                go_on()?;
            }
        }
    }

    fn info(&self, file: u32) -> Result<Meta, Status> {
        let f = self.file(file)?;
        let mut m = self.fs.meta(&f.node)?;
        if f.names.last().is_some_and(|n| n.starts_with('.')) && cfg!(unix) {
            m.attributes |= crate::fs::HIDDEN;
        }
        m.delete_pending = f.doomed;
        Ok(m)
    }

    fn set_times(&mut self, file: u32, c: i64, a: i64, w: i64) -> Result<Answer, Status> {
        let _changing = self.change()?;
        let f = self.file(file)?;
        if f.names.is_empty() || !(f.times || f.write) {
            return Err(Status::ACCESS_DENIED);
        }
        // 0 and -1 both leave the time as it is.
        self.fs.set_times(&f.node, c.max(0), a.max(0), w.max(0))?;
        Ok(Answer::Done)
    }

    fn set_end(&mut self, file: u32, size: i64, allocation: bool) -> Result<Answer, Status> {
        let changing = self.change()?;
        let size = u64::try_from(size).map_err(|_| Status::INVALID_PARAMETER)?;
        let f = self.file(file)?;
        if !f.write {
            return Err(Status::ACCESS_DENIED);
        }
        // Allocating never grows a file here: nothing is reserved, so nothing is promised.
        if allocation && size >= self.fs.meta(&f.node)?.size {
            return Ok(Answer::Done);
        }
        self.fs.set_end(&f.node, size)?;
        drop(changing);
        self.touched(file);
        Ok(Answer::Done)
    }

    fn set_delete(&mut self, file: u32, on: bool) -> Result<Answer, Status> {
        let _changing = self.change()?;
        let f = self.file(file)?;
        if f.names.is_empty() || !f.delete {
            return Err(Status::ACCESS_DENIED);
        }
        // Everything in it counts, also what isn't listed. Never more than one thing goes.
        if on && f.folder && !self.fs.is_empty(&f.node)? {
            return Err(Status::DIRECTORY_NOT_EMPTY);
        }
        if let Some(f) = self.files.get_mut(&file) {
            f.doomed = on;
        }
        Ok(Answer::Done)
    }

    fn rename(&mut self, file: u32, path: &str, replace: bool) -> Result<Answer, Status> {
        let changing = self.change()?;
        let to = names::split(path)?;
        let f = self.file(file)?;
        if f.names.is_empty() || !f.delete || !to.last().is_some_and(|n| names::creatable(n)) {
            return Err(Status::ACCESS_DENIED);
        }
        self.fs.rename(&f.node, &f.names, &to, replace)?;
        drop(changing);
        count(&self.inner.renamed);
        // Other open files keep pointing at what they are.
        let from = f.names.clone();
        for f in self.files.values_mut() {
            if f.names.len() >= from.len() && same_names::<F>(&f.names[..from.len()], &from) {
                let rest = f.names.split_off(from.len());
                f.names = to.iter().cloned().chain(rest).collect();
            }
        }
        Ok(Answer::Done)
    }

    fn flush(&mut self, file: u32) -> Result<Answer, Status> {
        let f = self.file(file)?;
        if f.write {
            self.fs.flush(&f.node)?;
        }
        Ok(Answer::Done)
    }

    /// Locks hold between the open files of this session only; other programs here don't see them.
    fn lock(&mut self, file: u32, kind: LockKind, ranges: &[(u64, u64)]) -> Result<Answer, Status> {
        let f = self.file(file)?;
        if f.folder {
            return Err(Status::INVALID_PARAMETER);
        }
        if !self.changes {
            return Ok(Answer::Done);
        }
        let id = self.fs.id(&f.node)?;
        let end = |start: u64, len: u64| start.saturating_add(len);
        match kind {
            LockKind::Shared | LockKind::Exclusive => {
                let exclusive = kind == LockKind::Exclusive;
                if self.locks.len() + ranges.len() > MAX_LOCKS {
                    return Err(Status::INSUFFICIENT_RESOURCES);
                }
                let taken = ranges.iter().any(|&(start, len)| {
                    self.locks.iter().any(|l| {
                        l.id == id
                            && (exclusive || l.exclusive)
                            && start < l.end
                            && l.start < end(start, len)
                    })
                });
                if taken {
                    return Err(Status::FILE_LOCK_CONFLICT);
                }
                self.locks.extend(ranges.iter().map(|&(start, len)| Lock {
                    file,
                    id,
                    start,
                    end: end(start, len),
                    exclusive,
                }));
            }
            LockKind::Unlock => {
                for &(start, len) in ranges {
                    let at = self.locks.iter().position(|l| {
                        l.file == file && l.start == start && l.end == end(start, len)
                    });
                    match at {
                        Some(i) => drop(self.locks.swap_remove(i)),
                        None => return Err(Status::RANGE_NOT_LOCKED),
                    }
                }
            }
            LockKind::UnlockAll => self.locks.retain(|l| l.file != file),
        }
        Ok(Answer::Done)
    }

    fn free_of_locks(
        &self,
        file: u32,
        f: &OpenFile<F>,
        start: u64,
        len: u64,
        write: bool,
    ) -> Result<(), Status> {
        if self.locks.is_empty() {
            return Ok(());
        }
        let id = self.fs.id(&f.node)?;
        let end = start.saturating_add(len);
        let taken = self.locks.iter().any(|l| {
            l.id == id && l.file != file && (write || l.exclusive) && start < l.end && l.start < end
        });
        if taken {
            return Err(Status::FILE_LOCK_CONFLICT);
        }
        Ok(())
    }
}

fn count(n: &AtomicU32) {
    n.fetch_add(1, Ordering::Relaxed);
}

fn same_names<F: Fs>(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| F::same_name(a, b))
}

#[cfg(test)]
mod tests;
