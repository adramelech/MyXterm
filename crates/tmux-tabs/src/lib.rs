//! The windows and panes of a tmux session as terminals of their own (TERM-113, docs/design/TMUX_TABS.md).
//!
//! One connection runs `tmux -CC`. [`Client::gateway`] wraps its stream: the pane that opened it shows what comes before
//! control mode (the host's greeting, "can't find session") and then one of tmux's panes. Every other pane gets a stream
//! of its own ([`Client::pane`]), which an ordinary [`myxterm_terminal::Session`] reads.
//!
//! Threads: one reads the connection and hands every pane its bytes through a bounded pipe; one writes commands. The UI
//! never waits for either: it reads [`Client::model`] after a notice and queues commands.
//!
//! Flow control: a pane's terminal that is behind fills its pipe, then the connection isn't read, then the SSH window
//! closes, then tmux stops the pane's output and says so (3.2 and later); the pane is drawn anew when it goes on.
//!
//! Nothing here ends a tmux window without being asked to: letting go of a [`Client`] detaches it.

#![forbid(unsafe_code)]

mod pipe;

use myxterm_terminal::end::{EndKind, ended, kind_of};
use myxterm_terminal::{Grid, Size, Stream, StreamControl, StreamSpec};
use myxterm_tmux::command::{self, Part};
use myxterm_tmux::control::{Event, Note, Opening, Parser};
use myxterm_tmux::layout::{self, Axis};
use myxterm_tmux::paint::{self, MAX_PART};
use pipe::{Got, Pipe};
use std::collections::{HashMap, VecDeque};
use std::io::{self, ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

/// Most windows of a session that are known.
pub const MAX_WINDOWS: usize = 200;
/// Longest paste that goes through tmux.
pub const MAX_PASTE: usize = 1024 * 1024;
const READ: usize = 64 * 1024;
/// Commands waiting beyond this make a typing pane's own thread wait.
const OUT_SOFT: usize = 64 * 1024;
/// Beyond this the host doesn't listen any more.
const OUT_HARD: usize = 8 * 1024 * 1024;
const MAX_NEWS: usize = 16;
/// After this much output [`QUIET`] of nothing is looked at: tmux only holds something back when much was on its way.
const BURST: usize = 32 * 1024;
const QUIET: Duration = Duration::from_secs(1);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// How the connection to tmux ended. The windows go on on the host unless tmux itself ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct End {
    pub kind: EndKind,
    pub text: String,
}

impl End {
    pub(crate) fn new(kind: EndKind, text: impl Into<String>) -> End {
        End {
            kind,
            text: text.into(),
        }
    }

    fn error(&self) -> io::Error {
        ended(self.kind, self.text.clone())
    }
}

/// One tmux window.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub id: u32,
    /// Its place in tmux's list, as tmux shows it.
    pub index: u32,
    pub name: String,
    /// The one tmux shows in a normal terminal, when we asked.
    pub active: bool,
    /// Its active pane, when we asked.
    pub pane: u32,
    /// All panes.
    pub all: Arc<layout::Node>,
    /// What is on screen: one pane while it is zoomed.
    pub shown: Arc<layout::Node>,
}

/// What is known of the session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    /// tmux answered and the windows are known.
    pub ready: bool,
    pub session: u32,
    pub name: String,
    pub version: String,
    /// The tmux server's process and start: numbers of windows and panes are good as long as it is the same.
    pub server: (u32, u64),
    pub windows: Vec<Window>,
    /// The pane that the connection's own terminal shows.
    pub first: Option<u32>,
    pub end: Option<End>,
}

impl Model {
    pub fn window(&self, id: u32) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }
}

/// The outcome of something the user did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    /// A new window or pane is there.
    Opened { window: u32, pane: u32 },
    /// tmux refused, in its words.
    Refused(String),
}

/// What a command's answer is for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum What {
    Nothing,
    Hello,
    Windows,
    WindowSize,
    Opened,
    /// A refusal is told.
    Act,
    Paint {
        pane: u32,
        parts: &'static [Part],
        at: usize,
    },
}

/// `left`: commands after this one on its line; an error drops them.
struct Expect {
    what: What,
    left: usize,
}

#[derive(Default)]
struct Out {
    bytes: Vec<u8>,
    expect: VecDeque<Expect>,
    closed: bool,
    /// Much came lately: when it stops, tmux is asked for a sign of life once ([`command::ANSWER`]).
    busy: bool,
}

struct Pane {
    pipe: Arc<Pipe>,
    size: (u16, u16),
    /// A picture is on its way; `again`: and another one is needed after it.
    asked: bool,
    again: Option<&'static [Part]>,
    mode: Arc<AtomicBool>,
}

#[derive(Default)]
struct Sizes {
    sent: HashMap<u32, (u16, u16)>,
    whole: Option<(u16, u16)>,
    wanted: Vec<(u32, (u16, u16))>,
    /// This tmux knows a size per window; `None`: not tried yet.
    each: Option<bool>,
}

struct Inner {
    out: Mutex<Out>,
    /// Bytes ever received.
    seen: AtomicU64,
    more: Condvar,
    room: Condvar,
    panes: Mutex<HashMap<u32, Pane>>,
    model: Mutex<Arc<Model>>,
    news: Mutex<Vec<News>>,
    sizes: Mutex<Sizes>,
    /// The connection's own terminal, until it is given a pane.
    first: Mutex<Option<Arc<Seat>>>,
    control: Mutex<Option<Arc<dyn StreamControl>>>,
    told: AtomicBool,
    notify: Box<dyn Fn() + Send + Sync>,
    /// The pane the connection's own terminal showed before, on that server.
    before: Option<((u32, u64), u32)>,
}

/// A connection to a tmux in control mode. Clones are the same one; the last one gone detaches.
#[derive(Clone)]
pub struct Client(Arc<Guard>);

struct Guard(Arc<Inner>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.finish(by_user());
    }
}

fn by_user() -> End {
    End::new(EndKind::ByUser, "detached from tmux")
}

impl Client {
    /// `notify` is called on another thread when [`Client::take`] has something new, once until it is taken.
    pub fn new(notify: impl Fn() + Send + Sync + 'static) -> Client {
        Client::again(None, notify)
    }

    /// [`Client::new`] after a lost connection: its terminal gets the same pane once more if this is still the server
    /// (`Model::server`) that has it.
    pub fn again(
        before: Option<((u32, u64), u32)>,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Client {
        Client(Arc::new(Guard(Arc::new(Inner {
            out: Mutex::default(),
            seen: AtomicU64::new(0),
            more: Condvar::new(),
            room: Condvar::new(),
            panes: Mutex::default(),
            model: Mutex::default(),
            news: Mutex::default(),
            sizes: Mutex::default(),
            first: Mutex::default(),
            control: Mutex::default(),
            told: AtomicBool::new(false),
            notify: Box::new(notify),
            before,
        }))))
    }

    fn inner(&self) -> &Arc<Inner> {
        &self.0.0
    }

    /// Whether both are the same connection.
    pub fn same(&self, other: &Client) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// The stream of the terminal that opens the connection: `spec` runs [`myxterm_tmux::control`]'s command.
    pub fn gateway(&self, spec: StreamSpec) -> StreamSpec {
        let inner = self.inner().clone();
        StreamSpec {
            connecting: spec.connecting,
            connect: Box::new(move || {
                let s = (spec.connect)()?;
                let seat = Arc::new(Seat::new(inner.clone()));
                *lock(&seat.engine) = Some(s.control.clone());
                if inner.over() {
                    s.control.close();
                    return Err(by_user().error());
                }
                *lock(&inner.control) = Some(s.control);
                *lock(&inner.first) = Some(seat.clone());
                Ok(Stream {
                    reader: Box::new(FirstReader {
                        seat: seat.clone(),
                        before: Some((s.reader, s.writer)),
                        opening: Opening::default(),
                        screen: Vec::new(),
                        rest: Vec::new(),
                    }),
                    writer: Box::new(SeatWriter(seat.clone())),
                    control: Arc::new(SeatControl(seat)),
                    banner: s.banner,
                })
            }),
        }
    }

    /// The stream of tmux's pane `id`.
    pub fn pane(&self, id: u32) -> StreamSpec {
        let inner = self.inner().clone();
        StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                let seat = Arc::new(Seat::new(inner.clone()));
                inner.sit(&seat, id)?;
                Ok(Stream {
                    reader: Box::new(SeatReader(seat.clone())),
                    writer: Box::new(SeatWriter(seat.clone())),
                    control: Arc::new(SeatControl(seat)),
                    banner: None,
                })
            }),
        }
    }

    pub fn model(&self) -> Arc<Model> {
        lock(&self.inner().model).clone()
    }

    /// What is new since the last call.
    pub fn take(&self) -> (Arc<Model>, Vec<News>) {
        self.inner().told.store(false, Ordering::Release);
        (self.model(), std::mem::take(&mut lock(&self.inner().news)))
    }

    /// The room each shown window has, in cells. Where tmux knows only one size for all, the smallest counts.
    pub fn set_sizes(&self, wanted: Vec<(u32, (u16, u16))>) {
        let i = self.inner();
        lock(&i.sizes).wanted = wanted;
        i.send_sizes();
    }

    pub fn split(&self, pane: u32, below: bool) {
        (self.inner()).say(&command::split(pane, below), What::Opened);
    }

    pub fn new_window(&self, after: u32) {
        (self.inner()).say(&command::new_window(after), What::Opened);
    }

    /// Ends the pane's program. Ask first.
    pub fn kill_pane(&self, pane: u32) {
        self.inner().say(&command::kill_pane(pane), What::Act);
    }

    /// Ends the window with everything in it. Ask first.
    pub fn kill_window(&self, window: u32) {
        self.inner().say(&command::kill_window(window), What::Act);
    }

    pub fn rename(&self, window: u32, name: &str) {
        if let Some(c) = command::rename(window, name) {
            self.inner().say(&c, What::Act);
        }
    }

    pub fn resize_pane(&self, pane: u32, axis: Axis, cells: u16) {
        (self.inner()).say(&command::resize_pane(pane, axis, cells), What::Act);
    }

    /// Moves the line beside `pane`; `right`: right or down.
    pub fn nudge(&self, pane: u32, axis: Axis, right: bool, cells: u16) {
        (self.inner()).say(&command::nudge(pane, axis, right, cells), What::Act);
    }

    pub fn zoom(&self, pane: u32) {
        self.inner().say(&command::zoom(pane), What::Act);
    }

    pub fn equal(&self, window: u32) {
        self.inner().say(&command::equal(window), What::Act);
    }

    pub fn next_layout(&self, window: u32) {
        self.inner().say(&command::next_layout(window), What::Act);
    }

    /// Pastes `text`; tmux marks it as a paste for a program that asked for that. `false`: too long, or it is over.
    #[must_use]
    pub fn paste(&self, pane: u32, text: &str) -> bool {
        static COUNT: AtomicU32 = AtomicU32::new(1);
        if text.len() > MAX_PASTE || self.inner().over() {
            return false;
        }
        let buffer = format!("myxterm-{}", COUNT.fetch_add(1, Ordering::Relaxed));
        if let Some(p) = lock(&self.inner().panes).get(&pane)
            && p.mode.swap(false, Ordering::AcqRel)
        {
            self.inner().say(&command::leave_mode(pane), What::Nothing);
        }
        let text = myxterm_terminal::paced::clean(text);
        for line in command::paste(pane, &buffer, &text) {
            self.inner().say(&line, What::Act);
        }
        true
    }

    /// Leaves tmux; its windows go on.
    pub fn detach(&self) {
        self.inner().finish(by_user());
    }
}

impl Inner {
    fn over(&self) -> bool {
        lock(&self.model).end.is_some()
    }

    fn change(&self, f: impl FnOnce(&mut Model)) {
        f(Arc::make_mut(&mut lock(&self.model)));
        self.tell();
    }

    fn tell(&self) {
        if !self.told.swap(true, Ordering::AcqRel) {
            (self.notify)();
        }
    }

    fn news(&self, n: News) {
        {
            let mut v = lock(&self.news);
            if v.len() == MAX_NEWS {
                v.remove(0);
            }
            v.push(n);
        }
        self.tell();
    }

    /// The writer looks after the output from now on, until it has been quiet.
    fn busy(&self) {
        let mut o = lock(&self.out);
        if !o.busy {
            o.busy = true;
            self.more.notify_one();
        }
    }

    /// Queues one command; never waits.
    fn say(&self, line: &str, what: What) {
        self.queue(
            |out| {
                out.extend_from_slice(line.as_bytes());
                out.push(b'\n');
            },
            [Expect { what, left: 0 }],
        );
    }

    fn queue(&self, write: impl FnOnce(&mut Vec<u8>), expect: impl IntoIterator<Item = Expect>) {
        let mut o = lock(&self.out);
        if o.closed || o.bytes.len() > OUT_HARD {
            return;
        }
        write(&mut o.bytes);
        o.expect.extend(expect);
        self.more.notify_one();
    }

    /// Typing: waits on the pane's own thread while too much is queued.
    fn typed(&self, pane: u32, bytes: &[u8]) {
        for part in bytes.chunks(command::TYPED) {
            let mut o = lock(&self.out);
            while o.bytes.len() > OUT_SOFT && !o.closed {
                o = self.room.wait(o).unwrap_or_else(|e| e.into_inner());
            }
            if o.closed {
                return;
            }
            command::typed(&mut o.bytes, pane, part);
            o.expect.push_back(Expect {
                what: What::Nothing,
                left: 0,
            });
            self.more.notify_one();
        }
    }

    fn write_loop(&self, mut writer: Box<dyn Write + Send>) {
        let mut chunk = Vec::new();
        loop {
            {
                let mut o = lock(&self.out);
                while o.bytes.is_empty() && !o.closed {
                    if !o.busy {
                        o = self.more.wait(o).unwrap_or_else(|e| e.into_inner());
                        continue;
                    }
                    let seen = self.seen.load(Ordering::Relaxed);
                    let (back, t) =
                        (self.more.wait_timeout(o, QUIET)).unwrap_or_else(|e| e.into_inner());
                    o = back;
                    if t.timed_out()
                        && o.bytes.is_empty()
                        && seen == self.seen.load(Ordering::Relaxed)
                    {
                        o.busy = false;
                        o.bytes.extend_from_slice(command::ANSWER.as_bytes());
                        o.bytes.push(b'\n');
                        o.expect.push_back(Expect {
                            what: What::Nothing,
                            left: 0,
                        });
                    }
                }
                if o.closed {
                    return;
                }
                chunk.clear();
                std::mem::swap(&mut chunk, &mut o.bytes);
                self.room.notify_all();
            }
            if let Err(e) = writer.write_all(&chunk).and_then(|()| writer.flush()) {
                return self.finish(End::new(kind_of(&e), format!("write failed: {e}")));
            }
        }
    }

    /// The connection is over: every pane says so. The first reason counts.
    fn finish(&self, end: End) {
        {
            let mut m = lock(&self.model);
            if m.end.is_some() {
                return;
            }
            Arc::make_mut(&mut m).end = Some(end.clone());
        }
        {
            let mut o = lock(&self.out);
            (o.closed, o.bytes, o.expect) = (true, Vec::new(), VecDeque::new());
            self.more.notify_all();
            self.room.notify_all();
        }
        if let Some(c) = lock(&self.control).take() {
            c.close();
        }
        for (_, p) in lock(&self.panes).drain() {
            p.pipe.end(end.clone());
        }
        if let Some(s) = lock(&self.first).take() {
            s.pipe.end(end);
        }
        self.tell();
    }

    /// Gives `seat` the pane `id` and asks for its picture.
    fn sit(&self, seat: &Arc<Seat>, id: u32) -> io::Result<()> {
        let model = lock(&self.model).clone();
        if let Some(e) = &model.end {
            return Err(e.error());
        }
        let size = (model.windows.iter())
            .flat_map(|w| w.shown.panes().into_iter().chain(w.all.panes()))
            .find(|p| p.0 == id)
            .map(|p| (p.1, p.2))
            .ok_or_else(|| closed().error())?;
        let _ = seat.pane.set(id);
        seat.pipe.size(size.0, size.1);
        let old = lock(&self.panes).insert(
            id,
            Pane {
                pipe: seat.pipe.clone(),
                size,
                asked: false,
                again: None,
                mode: seat.mode.clone(),
            },
        );
        if let Some(o) = old {
            o.pipe.end(closed());
        }
        self.ask(id, command::PAINT);
        // It ended while this pane sat down: nobody else would tell it.
        if let Some(e) = &lock(&self.model).end {
            return Err(e.error());
        }
        Ok(())
    }

    /// Asks for a picture of `id`; one at a time per pane.
    fn ask(&self, id: u32, parts: &'static [Part]) {
        {
            let mut panes = lock(&self.panes);
            let Some(p) = panes.get_mut(&id) else {
                return;
            };
            if p.asked {
                if p.again.is_none_or(|a| a.len() < parts.len()) {
                    p.again = Some(parts);
                }
                return;
            }
            p.asked = true;
        }
        let line = command::capture(id, parts);
        self.queue(
            |out| {
                out.extend_from_slice(line.as_bytes());
                out.push(b'\n');
            },
            (0..parts.len()).map(|at| Expect {
                what: What::Paint {
                    pane: id,
                    parts,
                    at,
                },
                left: parts.len() - 1 - at,
            }),
        );
    }

    fn send_sizes(&self) {
        let mut s = lock(&self.sizes);
        let wanted = s.wanted.clone();
        let Some(least) = wanted
            .iter()
            .map(|w| w.1)
            .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1)))
        else {
            return;
        };
        if s.whole != Some(least) {
            s.whole = Some(least);
            self.say(&command::size(least), What::Nothing);
        }
        if s.each == Some(false) {
            return;
        }
        for (w, size) in &wanted {
            if s.sent.insert(*w, *size) != Some(*size) {
                self.say(&command::window_size(*w, *size), What::WindowSize);
            }
        }
        s.sent.retain(|w, _| wanted.iter().any(|x| x.0 == *w));
    }
}

fn closed() -> End {
    End::new(EndKind::Exited, "closed in tmux")
}

/// A terminal's place at the connection.
struct Seat {
    inner: Arc<Inner>,
    pane: OnceLock<u32>,
    pipe: Arc<Pipe>,
    /// The pane may be in tmux's copy mode.
    mode: Arc<AtomicBool>,
    grid: OnceLock<Grid>,
    /// The connection itself, while its terminal shows what comes before control mode.
    engine: Mutex<Option<Arc<dyn StreamControl>>>,
}

impl Seat {
    fn new(inner: Arc<Inner>) -> Seat {
        Seat {
            inner,
            pane: OnceLock::new(),
            pipe: Arc::new(Pipe::new()),
            mode: Arc::new(AtomicBool::new(true)),
            grid: OnceLock::new(),
            engine: Mutex::default(),
        }
    }

    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.pipe.read(buf)? {
                Got::Bytes(n) => return Ok(n),
                Got::Size(w, h) => {
                    if let Some(g) = self.grid.get() {
                        g.resize(w, h);
                    }
                }
            }
        }
    }
}

struct SeatReader(Arc<Seat>);

impl Read for SeatReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

struct SeatWriter(Arc<Seat>);

impl Write for SeatWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Before there is a pane nothing may be typed: it would be commands.
        if let Some(pane) = self.0.pane.get() {
            if self.0.mode.swap(false, Ordering::AcqRel) {
                (self.0.inner).say(&command::leave_mode(*pane), What::Nothing);
            }
            self.0.inner.typed(*pane, buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct SeatControl(Arc<Seat>);

impl StreamControl for SeatControl {
    fn resize(&self, size: Size) {
        if let Some(e) = &*lock(&self.0.engine) {
            e.resize(size);
        }
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) {
        let engine = lock(&self.0.engine).clone();
        match engine {
            Some(e) => e.set_read_timeout(timeout),
            None => self.0.pipe.set_wait(timeout),
        }
    }

    fn grid(&self, grid: Grid) {
        // tmux answers its programs itself; and before that, an answer would be a command.
        grid.no_replies();
        let _ = self.0.grid.set(grid);
    }

    fn close(&self) {
        self.0.pipe.close();
        let i = &self.0.inner;
        if lock(&self.0.engine).take().is_some() {
            // Closed before tmux answered.
            return i.finish(by_user());
        }
        let mut panes = lock(&i.panes);
        if let Some(id) = self.0.pane.get()
            && (panes.get(id)).is_some_and(|p| Arc::ptr_eq(&p.pipe, &self.0.pipe))
        {
            panes.remove(id);
        }
    }
}

type Ends = (Box<dyn Read + Send>, Box<dyn Write + Send>);

/// Reads the connection itself until control mode begins, then the pane it is given.
struct FirstReader {
    seat: Arc<Seat>,
    before: Option<Ends>,
    opening: Opening,
    screen: Vec<u8>,
    rest: Vec<u8>,
}

impl Read for FirstReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if !self.screen.is_empty() {
                let n = self.screen.len().min(buf.len());
                buf[..n].copy_from_slice(&self.screen[..n]);
                self.screen.drain(..n);
                return Ok(n);
            }
            let Some((reader, _)) = &mut self.before else {
                return self.seat.read(buf);
            };
            let n = reader.read(buf)?;
            if n == 0 {
                return Ok(0);
            }
            if let Some(at) = self.opening.feed(&buf[..n], &mut self.screen) {
                self.rest = buf[at..n].to_vec();
                self.begin()?;
            }
        }
    }
}

impl FirstReader {
    /// Control mode begins: the connection gets its own threads.
    fn begin(&mut self) -> io::Result<()> {
        let Some((reader, writer)) = self.before.take() else {
            return Ok(());
        };
        if let Some(e) = lock(&self.seat.engine).take() {
            e.set_read_timeout(None);
        }
        let inner = self.seat.inner.clone();
        inner.say(command::HELLO, What::Hello);
        let i = inner.clone();
        std::thread::Builder::new()
            .name("myxterm-tmux-write".into())
            .spawn(move || guarded(&i, || i.write_loop(writer)))?;
        let rest = std::mem::take(&mut self.rest);
        let i = inner.clone();
        std::thread::Builder::new()
            .name("myxterm-tmux-read".into())
            .spawn(move || {
                guarded(&i, || {
                    Reading {
                        inner: i.clone(),
                        reply: Vec::new(),
                        parts: Vec::new(),
                        last: None,
                        end: None,
                        listing: false,
                        list_again: false,
                    }
                    .run(reader, rest)
                });
            })?;
        Ok(())
    }
}

/// A bug here ends this connection with a reason, nothing else.
fn guarded(inner: &Inner, f: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
        inner.finish(End::new(
            EndKind::Failed,
            "terminal engine error (tmux connection)",
        ));
    }
}

/// The reading thread's side.
struct Reading {
    inner: Arc<Inner>,
    /// The open reply.
    reply: Vec<u8>,
    /// The picture being received.
    parts: Vec<Vec<u8>>,
    /// The pane that printed last.
    last: Option<(u32, Arc<Pipe>)>,
    end: Option<End>,
    /// The windows are asked for; and have to be once more.
    listing: bool,
    list_again: bool,
}

impl Reading {
    fn run(mut self, mut reader: Box<dyn Read + Send>, mut rest: Vec<u8>) {
        let mut parser = Parser::default();
        parser.feed(&mut rest, &mut |e| self.event(e));
        drop(rest);
        let mut buf = vec![0u8; READ];
        let mut burst = 0;
        let end = loop {
            if let Some(e) = self.end.take() {
                break e;
            }
            match reader.read(&mut buf) {
                Ok(0) => break End::new(EndKind::Unknown, "closed by the remote end"),
                Ok(n) => {
                    // A pane that closed meanwhile isn't kept.
                    self.last = None;
                    self.inner.seen.fetch_add(n as u64, Ordering::Relaxed);
                    burst += n;
                    if burst >= BURST {
                        burst = 0;
                        self.inner.busy();
                    }
                    parser.feed(&mut buf[..n], &mut |e| self.event(e));
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted
                    ) => {}
                Err(e) => break End::new(kind_of(&e), e.to_string()),
            }
        };
        self.inner.finish(end);
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Output { pane, bytes } => {
                if self.last.as_ref().is_none_or(|l| l.0 != pane) {
                    self.last =
                        (lock(&self.inner.panes).get(&pane)).map(|p| (pane, p.pipe.clone()));
                }
                if let Some((_, pipe)) = &self.last {
                    pipe.output(bytes);
                    // tmux lays that screen out anew only now, and says nothing.
                    if pipe.behind.load(Ordering::Relaxed) && paint::leaves_alternate(bytes) {
                        pipe.behind.store(false, Ordering::Relaxed);
                        self.inner.ask(pane, command::REPAINT);
                    }
                }
            }
            Event::Reply(b) => {
                let room = MAX_PART - self.reply.len().min(MAX_PART);
                self.reply.extend_from_slice(&b[..b.len().min(room)]);
            }
            Event::Done { ours: false, .. } => self.reply.clear(),
            Event::Done { ours: true, ok } => {
                let reply = std::mem::take(&mut self.reply);
                self.answered(reply, ok);
            }
            Event::Note(n) => self.note(n),
            Event::Broken => self.broken(),
        }
    }

    fn broken(&mut self) {
        self.end.get_or_insert(End::new(
            EndKind::Failed,
            "tmux answered in a way MyXterm doesn't understand",
        ));
    }

    fn note(&mut self, n: Note) {
        match n {
            Note::Windows | Note::WindowClosed(_) => self.list(),
            Note::Layout { window, all, shown } => self.layout(window, all, shown),
            Note::Paused(id) => {
                self.inner.say(&command::go_on(id), What::Nothing);
                self.inner.ask(id, command::PAINT);
            }
            Note::Mode(id) => {
                if let Some(p) = lock(&self.inner.panes).get(&id) {
                    p.mode.store(true, Ordering::Release);
                }
            }
            Note::Exit(why) => {
                let why = myxterm_tmux::shown(why);
                let text = match why.trim() {
                    "" => "tmux has ended".to_string(),
                    w => format!("tmux: {w}"),
                };
                self.end.get_or_insert(End::new(EndKind::Exited, text));
            }
        }
    }

    fn list(&mut self) {
        if self.listing {
            self.list_again = true;
        } else {
            self.listing = true;
            self.inner.say(command::WINDOWS, What::Windows);
        }
    }

    fn answered(&mut self, reply: Vec<u8>, ok: bool) {
        let Some(e) = ({
            let mut o = lock(&self.inner.out);
            let e = o.expect.pop_front();
            if let Some(e) = &e
                && !ok
            {
                o.expect.drain(..e.left);
            }
            e
        }) else {
            // An answer to nothing.
            return self.broken();
        };
        match e.what {
            What::Nothing => {}
            What::Hello => self.hello(&reply, ok),
            What::Windows => {
                self.listing = false;
                if ok {
                    self.windows(&String::from_utf8_lossy(&reply));
                }
                if std::mem::take(&mut self.list_again) {
                    self.list();
                }
            }
            What::WindowSize => {
                lock(&self.inner.sizes).each = Some(ok);
            }
            What::Opened if ok => {
                if let Some((window, pane)) = command::opened(&String::from_utf8_lossy(&reply)) {
                    self.inner.news(News::Opened { window, pane });
                }
            }
            What::Act if ok => {}
            What::Opened | What::Act => {
                let text = String::from_utf8_lossy(&reply);
                let text = myxterm_tmux::shown(text.lines().next().unwrap_or_default());
                self.inner.news(News::Refused(text));
            }
            What::Paint { pane, parts, at } => {
                if at == 0 {
                    self.parts.clear();
                }
                self.parts.push(reply);
                if !ok || at + 1 == parts.len() {
                    let got = std::mem::take(&mut self.parts);
                    self.picture(pane, parts, if ok { got } else { Vec::new() });
                }
            }
        }
    }

    fn hello(&mut self, reply: &[u8], ok: bool) {
        let Some(h) = command::hello(&String::from_utf8_lossy(reply)).filter(|_| ok) else {
            return self.broken();
        };
        if h.version < command::OLDEST {
            self.end = Some(End::new(
                EndKind::Failed,
                format!(
                    "tabs need tmux 3.2 or newer on the host, it has {}; use Attach instead",
                    h.version_text
                ),
            ));
            return;
        }
        self.inner.say(command::PAUSE_AFTER, What::Nothing);
        {
            let mut m = lock(&self.inner.model);
            let m = Arc::make_mut(&mut m);
            (m.session, m.name, m.version, m.server) =
                (h.session, h.name, h.version_text, h.server);
        }
        self.list();
    }

    fn windows(&mut self, text: &str) {
        let mut list: Vec<Window> = Vec::new();
        let mut first = None;
        for w in text.lines().filter_map(command::window) {
            let (Some(all), Some(shown)) = (layout::parse(w.all), layout::parse(w.shown)) else {
                continue;
            };
            if list.len() == MAX_WINDOWS || list.iter().any(|o| o.id == w.id) {
                continue;
            }
            if w.active && first.is_none() {
                first = Some(w.pane);
            }
            list.push(Window {
                id: w.id,
                index: w.index,
                name: w.name,
                active: w.active,
                pane: w.pane,
                all: Arc::new(all),
                shown: Arc::new(shown),
            });
        }
        let first = first.or_else(|| list.first().map(|w| w.pane));
        let server = lock(&self.inner.model).server;
        let again = (self.inner.before)
            .filter(|(s, id)| *s == server && list.iter().any(|w| w.all.has(*id)))
            .map(|b| b.1);
        let first = again.or(first);
        self.inner.change(|m| {
            m.windows = list;
            m.ready = true;
        });
        self.settle();
        let seat = lock(&self.inner.first).take();
        if let Some(seat) = seat {
            let sat = first.map(|id| (id, self.inner.sit(&seat, id)));
            match sat {
                Some((id, Ok(()))) => self.inner.change(|m| m.first = Some(id)),
                _ => {
                    seat.pipe.end(closed());
                    self.end.get_or_insert(End::new(
                        EndKind::Failed,
                        "this tmux session has no window MyXterm can show",
                    ));
                }
            }
        }
    }

    fn layout(&mut self, window: u32, all: &str, shown: &str) {
        let known = lock(&self.inner.model).window(window).is_some();
        let (Some(all), Some(shown)) = (layout::parse(all), layout::parse(shown)) else {
            return self.list();
        };
        if !known {
            return self.list();
        }
        self.inner.change(|m| {
            if let Some(w) = m.windows.iter_mut().find(|w| w.id == window) {
                (w.all, w.shown) = (Arc::new(all), Arc::new(shown));
            }
        });
        self.settle();
    }

    /// The panes get their sizes, and those that are gone end.
    fn settle(&mut self) {
        let model = lock(&self.inner.model).clone();
        let mut sizes: HashMap<u32, (u16, u16)> = HashMap::new();
        for w in &model.windows {
            for (id, cols, rows) in w.shown.panes().into_iter().chain(w.all.panes()) {
                sizes.entry(id).or_insert((cols, rows));
            }
        }
        let (mut gone, mut changed) = (Vec::new(), Vec::new());
        lock(&self.inner.panes).retain(|id, p| match sizes.get(id) {
            None => {
                gone.push(p.pipe.clone());
                false
            }
            Some(s) => {
                if p.size != *s {
                    p.size = *s;
                    changed.push((*id, *s, p.pipe.clone()));
                }
                true
            }
        });
        for p in gone {
            p.end(closed());
        }
        for (id, s, pipe) in changed {
            pipe.size(s.0, s.1);
            self.inner.ask(id, command::REPAINT);
        }
    }

    /// A pane's picture has arrived (`got` empty: it couldn't be taken).
    fn picture(&mut self, id: u32, parts: &'static [Part], mut got: Vec<Vec<u8>>) {
        let Some((pipe, again)) = ({
            let mut panes = lock(&self.inner.panes);
            panes.get_mut(&id).map(|p| {
                p.asked = false;
                (p.pipe.clone(), p.again.take())
            })
        }) else {
            return;
        };
        let part = |p: Part, got: &mut Vec<Vec<u8>>| {
            (parts.iter().position(|q| *q == p))
                .and_then(|i| got.get_mut(i))
                .map(std::mem::take)
                .unwrap_or_default()
        };
        let state = part(Part::State, &mut got);
        if let Some(state) = paint::State::read(&state) {
            let (rows, lines) = (part(Part::Rows, &mut got), part(Part::Lines, &mut got));
            // The size it was taken at.
            pipe.size(state.cols, state.rows);
            pipe.behind.store(state.alternate, Ordering::Relaxed);
            if parts.contains(&Part::History) {
                let (history, saved) = (part(Part::History, &mut got), part(Part::Saved, &mut got));
                pipe.put(&paint::full(&state, &rows, &lines, &history, &saved));
                pipe.live.store(true, Ordering::Release);
            } else if pipe.live.load(Ordering::Acquire) {
                pipe.put(&paint::screen(&state, &rows, &lines));
            }
        } else {
            pipe.live.store(true, Ordering::Release);
        }
        if let Some(parts) = again {
            self.inner.ask(id, parts);
        }
    }
}
