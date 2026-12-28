//! The one trusted connection to the server: window manager, picture and input, all on one thread.
//!
//! The tab never waits for the server: it reads finished copies ([`View::windows`], [`View::with_framebuffer`]) and leaves
//! notes for the thread. No lock is held while an answer of the server is awaited.

use crate::guard::Guard;
use crate::keys::{Keymap, Step};
use crate::{BAND, CLIP, Hints, WINDOWS, WindowInfo, fits, place, title};
use myxterm_remote_display::{Framebuffer, Rect};
use myxterm_vnc::proto::Command;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection as _};
use x11rb::errors::{ConnectionError, ReplyOrIdError};
use x11rb::properties::WmSizeHints;
use x11rb::protocol::Event;
use x11rb::protocol::damage::{self, ConnectionExt as _, ReportLevel};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// The login, and every later round of work. A server that needs longer is not coming back: programs can't stop it for us
/// (we are exempt from their grabs), so the connection ends and the tab says so.
const ROUND: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
/// Between two copies of the picture (120 a second at most). A single change is copied at once.
const PACE: Duration = Duration::from_millis(8);
/// Between two looks at the windows' titles.
const TITLES: Duration = Duration::from_millis(100);
/// More damaged pieces than this are taken as one.
const PIECES: usize = 32;
/// The line around a dialog, which would otherwise run into the window behind it. Grey, for light and dark programs.
const EDGE: u32 = 0x80_80_80;
/// Batches of input that wait at most.
const WAITING: usize = 256;
/// Events, and windows they are about, that are taken together before anything is done.
const TOGETHER: usize = 10_000;
const ABOUT: usize = 256;
/// Windows that wait for room in the list. The programs of a server are peers, so one that opens thousands can take all of it.
const LATER: usize = 1024;
/// The text of a paste is there for the program in front, for this long at most.
const OFFER: Duration = Duration::from_secs(2);
/// The largest piece of it in one request.
const PART: usize = 60_000;
/// The Insert key.
const INSERT: u32 = 0xff63;

type Done = Result<(), ReplyOrIdError>;

/// What the tab has to look at. Never two of one kind before it looked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// [`View::with_framebuffer`] has something new.
    Frame,
    /// [`View::windows`] changed.
    Windows,
    /// The server is gone. The last one.
    Ended,
}

enum Do {
    Input(Vec<Command>),
    Front(u32),
    Close(u32),
    Paste(String),
}

struct Window {
    id: u32,
    title: String,
    hints: Hints,
    delete: bool,
    take_focus: bool,
    /// Where it stands now.
    at: (i16, i16, u16, u16),
}

/// What the events of one round say about one window, taken together.
#[derive(Default)]
struct News {
    gone: bool,
    map: bool,
    wants: Option<ConfigureRequestEvent>,
}

fn about(news: &mut Vec<(u32, News)>, id: u32) -> &mut News {
    let at = news.iter().rposition(|n| n.0 == id);
    let at = at.unwrap_or_else(|| {
        news.push((id, News::default()));
        news.len() - 1
    });
    &mut news[at].1
}

/// The text of a paste while the program in front may ask for it.
struct Offer {
    text: String,
    /// The program: the part of a resource number that is its own.
    to: u32,
    /// The window that has it already. Many programs read a paste more than once, Qt for one; no other window gets it then.
    by: Option<u32>,
    end: Instant,
}

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_PROTOCOLS, WM_DELETE_WINDOW, WM_TAKE_FOCUS, WM_STATE, _NET_WM_NAME, UTF8_STRING, CLIPBOARD, TARGETS,
    }
}

/// What the tab and the thread share. Every lock is held for a copy in memory only.
struct Shared {
    frame: Mutex<Framebuffer>,
    list: Mutex<Vec<WindowInfo>>,
    wanted: Mutex<(u16, u16)>,
    shown: AtomicBool,
    frame_told: AtomicBool,
    windows_told: AtomicBool,
    /// A program has had a window on the screen.
    used: AtomicBool,
    /// A byte is on its way through `wake`.
    woken: AtomicBool,
    wake: UnixStream,
    tell: Box<dyn Fn(Notice) + Send + Sync>,
}

/// One server's windows. Dropping it ends the connection and with it the server.
pub struct View {
    shared: Arc<Shared>,
    todo: SyncSender<Do>,
    stream: UnixStream,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn say(&self, told: &AtomicBool, n: Notice) {
        if !told.swap(true, Ordering::SeqCst) {
            (self.tell)(n);
        }
    }

    fn wake(&self) {
        if !self.woken.swap(true, Ordering::SeqCst) {
            let _ = (&self.wake).write(b"w");
        }
    }
}

/// However the thread ends, a panic included, the server ends with it and the tab hears it.
struct End(UnixStream, Arc<Shared>);

impl Drop for End {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
        (self.1.tell)(Notice::Ended);
    }
}

impl View {
    /// Logs in over `stream` with our own cookie and becomes the window manager, so call it before a remote program is let
    /// in. Blocks, for ten seconds at most. `tell` is called from another thread and must not block.
    pub fn open(
        stream: UnixStream,
        cookie: &[u8; 16],
        size: (u16, u16),
        tell: Box<dyn Fn(Notice) + Send + Sync>,
    ) -> io::Result<View> {
        let ends = (stream.try_clone()?, stream.try_clone()?);
        let (wake, sleeper) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        sleeper.set_nonblocking(true)?;
        let shared = Arc::new(Shared {
            frame: Mutex::default(),
            list: Mutex::default(),
            wanted: Mutex::new(fits(size.0, size.1)),
            shown: AtomicBool::new(true),
            frame_told: AtomicBool::new(false),
            windows_told: AtomicBool::new(false),
            used: AtomicBool::new(false),
            woken: AtomicBool::new(false),
            wake,
            tell,
        });
        let (todo, list) = sync_channel(WAITING);
        let mut work = Work::open(stream, cookie, shared.clone()).map_err(io::Error::other)?;
        let end = End(ends.0, shared.clone());
        std::thread::Builder::new()
            .name("x-view".into())
            .spawn(move || {
                let _end = end;
                let _ = work.run(&list, &sleeper);
            })?;
        Ok(View {
            shared,
            todo,
            stream: ends.1,
        })
    }

    /// The picture. What changed since the last call is its damage.
    pub fn with_framebuffer<R>(&self, f: impl FnOnce(&mut Framebuffer) -> R) -> R {
        self.shared.frame_told.store(false, Ordering::SeqCst);
        f(&mut lock(&self.shared.frame))
    }

    /// The windows, oldest first.
    pub fn windows(&self) -> Vec<WindowInfo> {
        self.shared.windows_told.store(false, Ordering::SeqCst);
        lock(&self.shared.list).clone()
    }

    /// Whether a program has had a window on the screen: one of [`View::windows`], or one that no window manager is asked
    /// about, as a splash screen. [`Notice::Windows`] tells of the first. Many programs only connect, and never have one.
    pub fn used(&self) -> bool {
        self.shared.windows_told.store(false, Ordering::SeqCst);
        self.shared.used.load(Ordering::SeqCst)
    }

    fn send(&self, d: Do) -> bool {
        let sent = self.todo.try_send(d).is_ok();
        self.shared.wake();
        sent
    }

    /// Keys and mouse from [`myxterm_vnc::input`]. False: too much waits already and this was not sent.
    pub fn input(&self, c: Vec<Command>) -> bool {
        c.is_empty() || self.send(Do::Input(c))
    }

    /// The tab's size in pixels of the picture. Only the last of many is used.
    pub fn resize(&self, w: u16, h: u16) {
        *lock(&self.shared.wanted) = fits(w, h);
        self.shared.wake();
    }

    pub fn bring_to_front(&self, id: u32) {
        self.send(Do::Front(id));
    }

    /// Asks the program to close the window, or ends its connection when it does not listen to that.
    pub fn close(&self, id: u32) {
        self.send(Do::Close(id));
    }

    /// Offers `text` to the program of the front window for a moment, and presses Shift+Insert, which X programs
    /// take as "paste". False: nothing was offered (no text, more than [`CLIP`] bytes, or too much waits).
    pub fn paste(&self, text: String) -> bool {
        (1..=CLIP).contains(&text.len()) && self.send(Do::Paste(text))
    }

    /// A hidden tab copies nothing.
    pub fn set_shown(&self, shown: bool) {
        if self.shared.shown.swap(shown, Ordering::SeqCst) != shown {
            self.shared.wake();
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// The thread's side.
struct Work {
    x: RustConnection<Guard>,
    root: u32,
    damage: u32,
    region: u32,
    /// A window that nobody sees: the owner of the text of a paste.
    clip: u32,
    atoms: Atoms,
    shared: Arc<Shared>,
    /// The last one is in front.
    windows: Vec<Window>,
    /// Windows that came when there were [`WINDOWS`] already, the oldest first.
    later: VecDeque<u32>,
    keys: Keymap,
    held: u8,
    /// The screen has a change that was not copied yet; when the last one was.
    changed: bool,
    copied: Option<Instant>,
    /// Windows whose title may have changed; when they were looked at last.
    renamed: Vec<u32>,
    looked: Option<Instant>,
    offer: Option<Offer>,
}

/// How much of `pace` is left since `last`.
fn left(last: Option<Instant>, pace: Duration) -> Option<Duration> {
    pace.checked_sub(last?.elapsed()).filter(|d| !d.is_zero())
}

impl Work {
    fn open(
        stream: UnixStream,
        cookie: &[u8; 16],
        shared: Arc<Shared>,
    ) -> Result<Work, Box<dyn std::error::Error + Send + Sync>> {
        let x = RustConnection::connect_to_stream_with_auth_info(
            Guard::new(stream, ROUND)?,
            0,
            b"MIT-MAGIC-COOKIE-1".to_vec(),
            cookie.to_vec(),
        )?;
        let root = x.setup().roots.first().ok_or("no screen")?.root;
        let atoms = Atoms::new(&x)?.reply()?;
        damage::query_version(&x, 1, 1)?.reply()?;
        xfixes::query_version(&x, 5, 0)?.reply()?;
        randr::query_version(&x, 1, 3)?.reply()?;
        // A program that stops the server for itself must not stop us with it.
        x.xtest_grab_control(true)?.check()?;
        let events = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        x.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(events))?
            .check()?;
        let (damage, region, clip) = (x.generate_id()?, x.generate_id()?, x.generate_id()?);
        x.damage_create(damage, root, ReportLevel::NON_EMPTY)?
            .check()?;
        x.xfixes_create_region(region, &[])?.check()?;
        let hidden = CreateWindowAux::new().override_redirect(1);
        x.create_window(
            0,
            clip,
            root,
            -10,
            -10,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &hidden,
        )?
        .check()?;
        let s = x.setup();
        let (first, last) = (s.min_keycode, s.max_keycode);
        let count = last.checked_sub(first).ok_or("no keys")?.saturating_add(1);
        let m = x.get_keyboard_mapping(first, count)?.reply()?;
        let keys = Keymap::new(first, m.keysyms_per_keycode, &m.keysyms);
        let mut work = Work {
            x,
            root,
            damage,
            region,
            clip,
            atoms,
            shared,
            windows: Vec::new(),
            later: VecDeque::new(),
            keys,
            held: 0,
            changed: false,
            copied: None,
            renamed: Vec::new(),
            looked: None,
            offer: None,
        };
        work.resize()?;
        work.x.flush()?;
        Ok(work)
    }

    // ---- the thread ----

    fn run(&mut self, list: &Receiver<Do>, sleeper: &UnixStream) -> Done {
        let mut first = None;
        loop {
            self.x.stream().until(Instant::now() + ROUND);
            self.events(first.take())?;
            for _ in 0..WAITING {
                match list.try_recv() {
                    Ok(d) => self.one(d)?,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }
            if self.screen() != *lock(&self.shared.wanted) {
                self.resize()?;
            }
            let wait = self.later()?;
            self.x.flush()?;
            first = self.x.poll_for_raw_event()?;
            if first.is_none()
                && self
                    .x
                    .stream()
                    .sleep(sleeper, wait)
                    .map_err(ConnectionError::from)?
            {
                let _ = (&mut &*sleeper).read(&mut [0; 8]);
                // Before the notes are read: who leaves one after this wakes us again.
                self.shared.woken.store(false, Ordering::SeqCst);
            }
        }
    }

    /// The work that has a pace. Returns when to come back for the rest of it.
    fn later(&mut self) -> Result<Option<Duration>, ReplyOrIdError> {
        let mut wait = None;
        // The damage of a hidden tab stays in the server, which says nothing more until it is taken.
        if self.changed && self.shared.shown.load(Ordering::SeqCst) {
            wait = left(self.copied, PACE);
            if wait.is_none() {
                self.copy_changes()?;
            }
        }
        if !self.renamed.is_empty() {
            let rest = left(self.looked, TITLES);
            match rest {
                Some(rest) => wait = Some(wait.map_or(rest, |w| w.min(rest))),
                None => self.read_titles()?,
            }
        }
        if let Some(o) = &self.offer {
            let rest = o.end.saturating_duration_since(Instant::now());
            match rest.is_zero() {
                true => self.offer_over()?,
                false => wait = Some(wait.map_or(rest, |w| w.min(rest))),
            }
        }
        Ok(wait)
    }

    /// Takes the events that are there together, so that a thousand of a kind cost one answer to them.
    fn events(&mut self, mut next: Option<Vec<u8>>) -> Done {
        let mut news: Vec<(u32, News)> = Vec::new();
        for _ in 0..TOGETHER {
            let Some(raw) = (match next.take() {
                None => self.x.poll_for_raw_event()?,
                raw => raw,
            }) else {
                break;
            };
            // Errors of requests that nobody waited for come this way too. Everything a program sent with SendEvent carries
            // the high bit and is not to be believed; nothing we do needs one.
            if raw[0] == 0 {
                continue;
            }
            self.x.stream().taken();
            if raw[0] & 0x80 != 0 {
                continue;
            }
            let root = self.root;
            match self.x.parse_event(&raw) {
                Ok(Event::DamageNotify(_)) => self.changed = true,
                Ok(Event::MapRequest(e)) if e.parent == root && e.window != root => {
                    about(&mut news, e.window).map = true;
                }
                Ok(Event::MapNotify(e)) if e.event == root && e.override_redirect => self.used(),
                Ok(Event::ConfigureRequest(e)) if e.parent == root && e.window != root => {
                    let n = about(&mut news, e.window);
                    n.wants = Some(match n.wants.take() {
                        Some(old) => both(old, e),
                        None => e,
                    });
                }
                Ok(
                    Event::UnmapNotify(UnmapNotifyEvent { event, window, .. })
                    | Event::DestroyNotify(DestroyNotifyEvent { event, window, .. }),
                ) if event == root => {
                    // What was asked for before is over with it.
                    if news.iter().any(|n| n.0 == window)
                        || self.windows.iter().any(|w| w.id == window)
                        || self.later.contains(&window)
                    {
                        *about(&mut news, window) = News {
                            gone: true,
                            ..News::default()
                        };
                    }
                }
                Ok(Event::PropertyNotify(e))
                    if (e.atom == self.atoms._NET_WM_NAME
                        || e.atom == u32::from(AtomEnum::WM_NAME))
                        && self.windows.iter().any(|w| w.id == e.window)
                        && !self.renamed.contains(&e.window) =>
                {
                    self.renamed.push(e.window);
                }
                Ok(Event::SelectionRequest(e)) => self.give(&e)?,
                Ok(Event::SelectionClear(_)) => self.offer = None,
                _ => {}
            }
            if news.len() >= ABOUT {
                break;
            }
        }
        for (id, n) in news {
            if n.gone {
                self.gone(id)?;
            }
            if let Some(e) = &n.wants {
                self.wants(e)?;
            }
            if n.map {
                self.show(id)?;
            }
        }
        while self.windows.len() < WINDOWS
            && let Some(id) = self.later.pop_front()
        {
            self.show(id)?;
        }
        Ok(())
    }

    fn used(&self) {
        if !self.shared.used.swap(true, Ordering::SeqCst) {
            self.shared.say(&self.shared.windows_told, Notice::Windows);
        }
    }

    /// The tab's copy of the list.
    fn publish(&self) {
        if !self.windows.is_empty() {
            self.shared.used.store(true, Ordering::SeqCst);
        }
        let front = self.windows.last().map(|w| w.id);
        let mut out: Vec<_> = self
            .windows
            .iter()
            .map(|w| WindowInfo {
                id: w.id,
                title: w.title.clone(),
                front: Some(w.id) == front,
            })
            .collect();
        out.sort_by_key(|w| w.id);
        *lock(&self.shared.list) = out;
        self.shared.say(&self.shared.windows_told, Notice::Windows);
    }

    // ---- the picture ----

    /// Copies what changed since the last time.
    fn copy_changes(&mut self) -> Done {
        self.changed = false;
        self.x
            .damage_subtract(self.damage, x11rb::NONE, self.region)?
            .ignore_error();
        let r = self.x.xfixes_fetch_region(self.region)?.reply()?;
        let all = [r.extents];
        let pieces: &[Rectangle] = match r.rectangles.len() {
            0..=PIECES => &r.rectangles,
            _ => &all,
        };
        self.copy(pieces)?;
        self.copied = Some(Instant::now());
        Ok(())
    }

    fn copy(&self, pieces: &[Rectangle]) -> Done {
        let size = self.screen();
        let size = (i32::from(size.0), i32::from(size.1));
        let mut parts = Vec::new();
        for p in pieces {
            let x0 = i32::from(p.x).clamp(0, size.0);
            let x1 = (i32::from(p.x) + i32::from(p.width)).clamp(x0, size.0);
            let y0 = i32::from(p.y).clamp(0, size.1);
            let y1 = (i32::from(p.y) + i32::from(p.height)).clamp(y0, size.1);
            if x0 == x1 {
                continue;
            }
            let rows = (BAND / (x1 - x0) as u32).max(1) as i32;
            let mut y = y0;
            while y < y1 {
                let h = rows.min(y1 - y);
                parts.push(Rect {
                    x: x0 as u16,
                    y: y as u16,
                    w: (x1 - x0) as u16,
                    h: h as u16,
                });
                y += h;
            }
        }
        // Two full pieces are under way at most: 8 MB.
        let (mut any, mut parts) = (false, parts.into_iter().peekable());
        while parts.peek().is_some() {
            let (mut asked, mut pixels) = (Vec::new(), 0);
            while let Some(r) =
                parts.next_if(|r| pixels + u32::from(r.w) * u32::from(r.h) <= 2 * BAND)
            {
                pixels += u32::from(r.w) * u32::from(r.h);
                let c = self.x.get_image(
                    ImageFormat::Z_PIXMAP,
                    self.root,
                    r.x as i16,
                    r.y as i16,
                    r.w,
                    r.h,
                    !0,
                )?;
                asked.push((r, c));
            }
            for (r, c) in asked {
                let i = c.reply()?;
                any |= lock(&self.shared.frame).write_rect(r, &i.data).is_ok();
            }
        }
        if any {
            self.shared.say(&self.shared.frame_told, Notice::Frame);
        }
        Ok(())
    }

    // ---- the size ----

    /// Makes the screen as large as the tab wants it. The order matters: a screen can't be made smaller than what it shows.
    fn resize(&mut self) -> Done {
        let (w, h) = *lock(&self.shared.wanted);
        if self.screen() == (w, h) {
            return Ok(());
        }
        let x = &self.x;
        let res = x.randr_get_screen_resources_current(self.root)?.reply()?;
        let (Some(&crtc), Some(&output)) = (res.crtcs.first(), res.outputs.first()) else {
            return Err(ReplyOrIdError::IdsExhausted);
        };
        let old = x
            .randr_get_crtc_info(crtc, res.config_timestamp)?
            .reply()?
            .mode;
        x.grab_server()?;
        let changed = (|| -> Done {
            let set = |mode: u32, outputs: &[u32]| {
                x.randr_set_crtc_config(
                    crtc,
                    x11rb::CURRENT_TIME,
                    res.config_timestamp,
                    0,
                    0,
                    mode,
                    randr::Rotation::ROTATE0,
                    outputs,
                )
            };
            set(x11rb::NONE, &[])?.reply()?;
            let name = format!("{w}x{h}");
            let mode = randr::ModeInfo {
                width: w,
                height: h,
                name_len: name.len() as u16,
                ..Default::default()
            };
            let mode = x
                .randr_create_mode(self.root, mode, name.as_bytes())?
                .reply()?
                .mode;
            x.randr_add_output_mode(output, mode)?.check()?;
            // 96 points per inch, whatever the size.
            let mm = |px: u16| u32::from(px) * 254 / 960;
            x.randr_set_screen_size(self.root, w, h, mm(w), mm(h))?
                .check()?;
            set(mode, &[output])?.reply()?;
            if old != x11rb::NONE {
                x.randr_delete_output_mode(output, old)?.ignore_error();
                x.randr_destroy_mode(old)?.ignore_error();
            }
            Ok(())
        })();
        x.ungrab_server()?;
        changed?;
        let _ = lock(&self.shared.frame).resize_keeping(w, h);
        let mut windows = std::mem::take(&mut self.windows);
        for win in windows.iter_mut() {
            self.put(win, (w, h))?;
        }
        self.windows = windows;
        self.copy(&[Rectangle {
            x: 0,
            y: 0,
            width: w,
            height: h,
        }])
    }

    // ---- the windows ----

    fn put(&self, w: &mut Window, screen: (u16, u16)) -> Done {
        w.at = place(screen, w.hints);
        let (x, y, width, height) = w.at;
        let c = ConfigureWindowAux::new()
            .x(i32::from(x))
            .y(i32::from(y))
            .width(u32::from(width))
            .height(u32::from(height))
            .border_width(u32::from(w.hints.dialog));
        self.x.configure_window(w.id, &c)?.ignore_error();
        Ok(())
    }

    fn screen(&self) -> (u16, u16) {
        let f = lock(&self.shared.frame);
        (f.width(), f.height())
    }

    fn read_title(&self, id: u32) -> Result<String, ReplyOrIdError> {
        let long = (crate::TITLE * 4) as u32 / 4;
        let ask = |p: u32| self.x.get_property(false, id, p, AtomEnum::ANY, 0, long);
        let (new, old) = (
            ask(self.atoms._NET_WM_NAME)?,
            ask(AtomEnum::WM_NAME.into())?,
        );
        if let Ok(p) = new.reply()
            && !p.value.is_empty()
        {
            return Ok(title(&p.value));
        }
        let Ok(p) = old.reply() else {
            return Ok(String::new());
        };
        if p.type_ == u32::from(AtomEnum::STRING) {
            let latin: String = p.value.iter().map(|b| char::from(*b)).collect();
            return Ok(title(latin.as_bytes()));
        }
        Ok(title(&p.value))
    }

    /// A program wants to show a window.
    fn show(&mut self, id: u32) -> Done {
        if self.windows.iter().any(|w| w.id == id) {
            self.x.map_window(id)?.ignore_error();
            return Ok(());
        }
        if self.windows.len() >= WINDOWS {
            if self.later.len() < LATER && !self.later.contains(&id) {
                self.later.push_back(id);
            }
            return Ok(());
        }
        let x = &self.x;
        let size = x.get_geometry(id)?;
        let owner = x.get_property(false, id, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::ANY, 0, 1)?;
        let hints = WmSizeHints::get_normal_hints(x, id)?;
        let does = x.get_property(false, id, self.atoms.WM_PROTOCOLS, AtomEnum::ATOM, 0, 32)?;
        let Ok(size) = size.reply() else {
            return Ok(()); // gone already
        };
        let does: Vec<u32> = does
            .reply()
            .ok()
            .and_then(|p| Some(p.value32()?.collect()))
            .unwrap_or_default();
        let side = |n: i32| u16::try_from(n).ok().filter(|n| *n > 0).unwrap_or(0);
        let max = hints.reply().ok().flatten().and_then(|h| h.max_size);
        let mut w = Window {
            id,
            title: self.read_title(id)?,
            hints: Hints {
                size: (size.width, size.height),
                dialog: owner.reply().is_ok_and(|p| !p.value.is_empty()),
                max: max.map(|(w, h)| (side(w), side(h))),
            },
            delete: does.contains(&self.atoms.WM_DELETE_WINDOW),
            take_focus: does.contains(&self.atoms.WM_TAKE_FOCUS),
            at: (0, 0, 1, 1),
        };
        self.put(&mut w, self.screen())?;
        let see = ChangeWindowAttributesAux::new()
            .event_mask(EventMask::PROPERTY_CHANGE)
            .border_pixel(EDGE);
        x.change_window_attributes(id, &see)?.ignore_error();
        x.change_property32(
            PropMode::REPLACE,
            id,
            self.atoms.WM_STATE,
            self.atoms.WM_STATE,
            &[1, 0],
        )?
        .ignore_error();
        x.map_window(id)?.ignore_error();
        self.windows.push(w);
        self.front()?;
        self.publish();
        Ok(())
    }

    /// Raises the last window of the list and gives it the keyboard.
    fn front(&self) -> Done {
        let x = &self.x;
        let Some(w) = self.windows.last() else {
            x.set_input_focus(InputFocus::POINTER_ROOT, x11rb::NONE, x11rb::CURRENT_TIME)?
                .ignore_error();
            return Ok(());
        };
        let up = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
        x.configure_window(w.id, &up)?.ignore_error();
        x.set_input_focus(InputFocus::POINTER_ROOT, w.id, x11rb::CURRENT_TIME)?
            .ignore_error();
        if w.take_focus {
            self.ask(w.id, self.atoms.WM_TAKE_FOCUS)?;
        }
        Ok(())
    }

    fn ask(&self, id: u32, what: u32) -> Done {
        let m = ClientMessageEvent::new(
            32,
            id,
            self.atoms.WM_PROTOCOLS,
            [what, x11rb::CURRENT_TIME, 0, 0, 0],
        );
        self.x
            .send_event(false, id, EventMask::NO_EVENT, m)?
            .ignore_error();
        Ok(())
    }

    fn raise(&mut self, id: u32) -> Done {
        let Some(i) = self.windows.iter().position(|w| w.id == id) else {
            return Ok(());
        };
        if i + 1 == self.windows.len() {
            return Ok(());
        }
        let w = self.windows.remove(i);
        self.windows.push(w);
        self.front()?;
        self.publish();
        Ok(())
    }

    fn gone(&mut self, id: u32) -> Done {
        self.later.retain(|w| *w != id);
        let Some(i) = self.windows.iter().position(|w| w.id == id) else {
            return Ok(());
        };
        let front = i + 1 == self.windows.len();
        self.windows.remove(i);
        if front {
            self.front()?;
        }
        self.publish();
        Ok(())
    }

    /// A program wants another size or place. Its own windows get the size they ask for only when they are dialogs.
    fn wants(&mut self, e: &ConfigureRequestEvent) -> Done {
        let Some(i) = self.windows.iter().position(|w| w.id == e.window) else {
            let c = ConfigureWindowAux::from_configure_request(e);
            self.x.configure_window(e.window, &c)?.ignore_error();
            return Ok(());
        };
        let mut w = self.windows.remove(i);
        if e.value_mask.contains(ConfigWindow::WIDTH) {
            w.hints.size.0 = e.width;
        }
        if e.value_mask.contains(ConfigWindow::HEIGHT) {
            w.hints.size.1 = e.height;
        }
        self.put(&mut w, self.screen())?;
        // Nothing may have changed, and the program still has to hear where it is (ICCCM 4.1.5).
        let (x, y, width, height) = w.at;
        let said = ConfigureNotifyEvent {
            response_type: CONFIGURE_NOTIFY_EVENT,
            sequence: 0,
            event: w.id,
            window: w.id,
            above_sibling: x11rb::NONE,
            x,
            y,
            width,
            height,
            border_width: u16::from(w.hints.dialog),
            override_redirect: false,
        };
        self.x
            .send_event(false, w.id, EventMask::STRUCTURE_NOTIFY, said)?
            .ignore_error();
        self.windows.insert(i, w);
        Ok(())
    }

    fn read_titles(&mut self) -> Done {
        let mut new = false;
        for id in std::mem::take(&mut self.renamed) {
            let text = self.read_title(id)?;
            if let Some(w) = self.windows.iter_mut().find(|w| w.id == id)
                && w.title != text
            {
                w.title = text;
                new = true;
            }
        }
        self.looked = Some(Instant::now());
        if new {
            self.publish();
        }
        Ok(())
    }

    // ---- the clipboard: only for a key press in the tab ----

    /// Both selections, because programs differ in which one Shift+Insert means.
    fn paste(&mut self, text: String) -> Done {
        let Some(w) = self.windows.last() else {
            return Ok(());
        };
        let own = !self.x.setup().resource_id_mask;
        self.offer = Some(Offer {
            text,
            to: w.id & own,
            by: None,
            end: Instant::now() + OFFER,
        });
        for s in [AtomEnum::PRIMARY.into(), self.atoms.CLIPBOARD] {
            self.x
                .set_selection_owner(self.clip, s, x11rb::CURRENT_TIME)?
                .ignore_error();
        }
        // Cmd or anything else that is still down would make another key of it.
        for s in self.keys.release_all() {
            self.step(s)?;
        }
        for (key, down) in [
            (crate::keys::SHIFT_L, true),
            (INSERT, true),
            (INSERT, false),
            (crate::keys::SHIFT_L, false),
        ] {
            for s in self.keys.key(key, down) {
                self.step(s)?;
            }
        }
        Ok(())
    }

    /// A program asks for the text. Only one window of the one it was meant for gets it, and only for a moment.
    fn give(&mut self, e: &SelectionRequestEvent) -> Done {
        let x = &self.x;
        let own = !x.setup().resource_id_mask;
        let place = if e.property == x11rb::NONE {
            e.target
        } else {
            e.property
        };
        let mine = self
            .offer
            .as_ref()
            .filter(|o| o.to == e.requestor & own && o.by.is_none_or(|w| w == e.requestor));
        let (mut given, mut property) = (false, x11rb::NONE);
        if let Some(o) = mine {
            let string = u32::from(AtomEnum::STRING);
            if e.target == self.atoms.TARGETS {
                let can = [self.atoms.TARGETS, self.atoms.UTF8_STRING, string];
                x.change_property32(PropMode::REPLACE, e.requestor, place, AtomEnum::ATOM, &can)?
                    .ignore_error();
                property = place;
            } else if [self.atoms.UTF8_STRING, string].contains(&e.target) {
                // STRING is Latin-1 by the book; what doesn't fit becomes a question mark.
                let latin: Vec<u8>;
                let bytes = match e.target == string {
                    true => {
                        latin = o
                            .text
                            .chars()
                            .map(|c| u8::try_from(c).unwrap_or(b'?'))
                            .collect();
                        &latin[..]
                    }
                    false => o.text.as_bytes(),
                };
                let mut mode = PropMode::REPLACE;
                for part in bytes.chunks(PART) {
                    x.change_property8(mode, e.requestor, place, e.target, part)?
                        .ignore_error();
                    mode = PropMode::APPEND;
                }
                (given, property) = (true, place);
            }
        }
        let said = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: e.time,
            requestor: e.requestor,
            selection: e.selection,
            target: e.target,
            property,
        };
        x.send_event(false, e.requestor, EventMask::NO_EVENT, said)?
            .ignore_error();
        if let Some(o) = self.offer.as_mut().filter(|_| given) {
            o.by = Some(e.requestor);
        }
        Ok(())
    }

    fn offer_over(&mut self) -> Done {
        if self.offer.take().is_some() {
            for s in [AtomEnum::PRIMARY.into(), self.atoms.CLIPBOARD] {
                // With a time, a later owner would be put out as well: only our own window's selections go.
                if self.x.get_selection_owner(s)?.reply()?.owner == self.clip {
                    self.x
                        .set_selection_owner(x11rb::NONE, s, x11rb::CURRENT_TIME)?
                        .ignore_error();
                }
            }
        }
        Ok(())
    }

    // ---- keys and mouse ----

    fn one(&mut self, d: Do) -> Done {
        match d {
            Do::Input(c) => c.iter().try_for_each(|c| self.command(c)),
            Do::Front(id) => self.raise(id),
            Do::Paste(text) => self.paste(text),
            Do::Close(id) => match self.windows.iter().find(|w| w.id == id).map(|w| w.delete) {
                Some(true) => self.ask(id, self.atoms.WM_DELETE_WINDOW),
                Some(false) => {
                    self.x.kill_client(id)?.ignore_error();
                    Ok(())
                }
                None => Ok(()),
            },
        }
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Done {
        self.x
            .xtest_fake_input(kind, detail, 0, self.root, x, y, 0)?
            .ignore_error();
        Ok(())
    }

    fn step(&self, s: Step) -> Done {
        match s {
            Step::Put(key, sym) => {
                self.x
                    .change_keyboard_mapping(1, key, 2, &[sym, sym])?
                    .ignore_error();
                Ok(())
            }
            Step::Press(key) => self.fake(KEY_PRESS_EVENT, key, 0, 0),
            Step::Release(key) => self.fake(KEY_RELEASE_EVENT, key, 0, 0),
        }
    }

    fn buttons(&mut self, now: u8) -> Done {
        for bit in 0..7 {
            let (was, is) = (self.held >> bit & 1, now >> bit & 1);
            match (was, is) {
                (0, 1) => self.fake(BUTTON_PRESS_EVENT, bit + 1, 0, 0)?,
                (1, 0) => self.fake(BUTTON_RELEASE_EVENT, bit + 1, 0, 0)?,
                _ => {}
            }
        }
        self.held = now;
        Ok(())
    }

    fn command(&mut self, c: &Command) -> Done {
        match *c {
            Command::Key { keysym, down } => {
                for s in self.keys.key(keysym, down) {
                    self.step(s)?;
                }
            }
            Command::Pointer { buttons, x, y } => {
                let at = |n: u16| i16::try_from(n).unwrap_or(i16::MAX);
                self.fake(MOTION_NOTIFY_EVENT, 0, at(x), at(y))?;
                // A press on another window brings it to the front before it gets the click.
                if buttons & !self.held & 0b111 != 0 {
                    let under = self.x.query_pointer(self.root)?.reply()?.child;
                    if under != x11rb::NONE {
                        self.raise(under)?;
                    }
                }
                self.buttons(buttons)?;
            }
            Command::ReleaseAll => {
                for s in self.keys.release_all() {
                    self.step(s)?;
                }
                self.buttons(0)?;
            }
            _ => {}
        }
        Ok(())
    }
}

/// Two requests of one window as one: the later number for everything either of them names.
fn both(old: ConfigureRequestEvent, new: ConfigureRequestEvent) -> ConfigureRequestEvent {
    let mut e = new;
    let kept = |m: ConfigWindow| old.value_mask.contains(m) && !new.value_mask.contains(m);
    if kept(ConfigWindow::X) {
        e.x = old.x;
    }
    if kept(ConfigWindow::Y) {
        e.y = old.y;
    }
    if kept(ConfigWindow::WIDTH) {
        e.width = old.width;
    }
    if kept(ConfigWindow::HEIGHT) {
        e.height = old.height;
    }
    if kept(ConfigWindow::BORDER_WIDTH) {
        e.border_width = old.border_width;
    }
    if kept(ConfigWindow::STACK_MODE) {
        (e.sibling, e.stack_mode) = (old.sibling, old.stack_mode);
    }
    e.value_mask = old.value_mask | new.value_mask;
    e
}
