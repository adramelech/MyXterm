//! The one trusted connection to the server: window manager, picture and input.

use crate::keys::{Keymap, Step};
use crate::{Hints, WINDOWS, WindowInfo, fits, place, title};
use myxterm_remote_display::{Framebuffer, Rect};
use myxterm_vnc::proto::Command;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::errors::ReplyOrIdError;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::Event;
use x11rb::protocol::damage::{self, ConnectionExt as _, ReportLevel};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::{DefaultStream, RustConnection};
use x11rb::wrapper::ConnectionExt as _;

/// From the first byte to our being the window manager.
const OPEN_TIME: Duration = Duration::from_secs(10);
/// Between two copies of the picture (120 a second at most). A single change is copied at once.
const PACE: Duration = Duration::from_millis(8);
/// Pixels of one answer of the server: 4 MB.
const BAND: u32 = 1 << 20;
/// More damaged pieces than this are taken as one.
const PIECES: usize = 32;
/// The line around a dialog, which would otherwise run into the window behind it. Grey, for light and dark programs.
const EDGE: u32 = 0x80_80_80;
/// Batches of input that wait at most.
const WAITING: usize = 256;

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
    /// The size in [`Shared::wanted`].
    Size,
    Front(u32),
    Close(u32),
    Shown,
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

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_PROTOCOLS, WM_DELETE_WINDOW, WM_TAKE_FOCUS, WM_STATE, _NET_WM_NAME, UTF8_STRING,
    }
}

struct Shared {
    x: RustConnection,
    root: u32,
    damage: u32,
    region: u32,
    atoms: Atoms,
    frame: Mutex<Framebuffer>,
    /// The last one is in front. Also the lock for everything that moves windows.
    windows: Mutex<Vec<Window>>,
    wanted: Mutex<(u16, u16)>,
    /// One copy of the picture at a time; when the last one was.
    copied: Mutex<Option<Instant>>,
    shown: AtomicBool,
    frame_told: AtomicBool,
    windows_told: AtomicBool,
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

impl View {
    /// Logs in over `stream` with our own cookie and becomes the window manager, so call it before a remote program is let
    /// in. Blocks, for ten seconds at most. `tell` is called from other threads and must not block.
    pub fn open(
        stream: UnixStream,
        cookie: &[u8; 16],
        size: (u16, u16),
        tell: Box<dyn Fn(Notice) + Send + Sync>,
    ) -> io::Result<View> {
        let end = stream.try_clone()?;
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let watched = stream.try_clone()?;
        std::thread::Builder::new()
            .name("x-view-open".into())
            .spawn(move || {
                if wait.recv_timeout(OPEN_TIME) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                    let _ = watched.shutdown(Shutdown::Both);
                }
            })?;
        let shared = Shared::open(stream, cookie, tell).map_err(io::Error::other)?;
        let shared = Arc::new(shared);
        *lock(&shared.wanted) = size;
        shared.resize().map_err(io::Error::other)?;
        let _ = done.send(());
        let (todo, list) = sync_channel(WAITING);
        let events = shared.clone();
        std::thread::Builder::new()
            .name("x-view-events".into())
            .spawn(move || {
                let _ = events.events();
                (events.tell)(Notice::Ended);
            })?;
        let input = shared.clone();
        std::thread::Builder::new()
            .name("x-view-input".into())
            .spawn(move || {
                let _ = input.input(&list);
            })?;
        Ok(View {
            shared,
            todo,
            stream: end,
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
        let list = lock(&self.shared.windows);
        let front = list.last().map(|w| w.id);
        let mut out: Vec<_> = list
            .iter()
            .map(|w| WindowInfo {
                id: w.id,
                title: w.title.clone(),
                front: Some(w.id) == front,
            })
            .collect();
        out.sort_by_key(|w| w.id);
        out
    }

    /// Keys and mouse from [`myxterm_vnc::input`]. False: too much waits already and this was not sent.
    pub fn input(&self, c: Vec<Command>) -> bool {
        c.is_empty() || self.todo.try_send(Do::Input(c)).is_ok()
    }

    /// The tab's size in pixels of the picture. Only the last of many is used.
    pub fn resize(&self, w: u16, h: u16) {
        let size = fits(w, h);
        let mut wanted = lock(&self.shared.wanted);
        if *wanted != size {
            *wanted = size;
            drop(wanted);
            // Full queue: the next batch looks at the wanted size as well.
            let _ = self.todo.try_send(Do::Size);
        }
    }

    pub fn bring_to_front(&self, id: u32) {
        let _ = self.todo.try_send(Do::Front(id));
    }

    /// Asks the program to close the window, or ends its connection when it does not listen to that.
    pub fn close(&self, id: u32) {
        let _ = self.todo.try_send(Do::Close(id));
    }

    /// A hidden tab copies nothing.
    pub fn set_shown(&self, shown: bool) {
        if self.shared.shown.swap(shown, Ordering::SeqCst) != shown && shown {
            let _ = self.todo.try_send(Do::Shown);
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

impl Shared {
    fn open(
        stream: UnixStream,
        cookie: &[u8; 16],
        tell: Box<dyn Fn(Notice) + Send + Sync>,
    ) -> Result<Shared, Box<dyn std::error::Error + Send + Sync>> {
        let (stream, _) = DefaultStream::from_unix_stream(stream)?;
        let x = RustConnection::connect_to_stream_with_auth_info(
            stream,
            0,
            b"MIT-MAGIC-COOKIE-1".to_vec(),
            cookie.to_vec(),
        )?;
        let root = x.setup().roots.first().ok_or("no screen")?.root;
        let atoms = Atoms::new(&x)?.reply()?;
        damage::query_version(&x, 1, 1)?.reply()?;
        xfixes::query_version(&x, 5, 0)?.reply()?;
        randr::query_version(&x, 1, 3)?.reply()?;
        let events = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        x.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(events))?
            .check()?;
        let (damage, region) = (x.generate_id()?, x.generate_id()?);
        x.damage_create(damage, root, ReportLevel::NON_EMPTY)?
            .check()?;
        x.xfixes_create_region(region, &[])?.check()?;
        Ok(Shared {
            x,
            root,
            damage,
            region,
            atoms,
            frame: Mutex::default(),
            windows: Mutex::default(),
            wanted: Mutex::new(crate::MIN),
            copied: Mutex::default(),
            shown: AtomicBool::new(true),
            frame_told: AtomicBool::new(false),
            windows_told: AtomicBool::new(false),
            tell,
        })
    }

    fn say(&self, told: &AtomicBool, n: Notice) {
        if !told.swap(true, Ordering::SeqCst) {
            (self.tell)(n);
        }
    }

    // ---- the picture ----

    /// Copies what changed since the last time.
    fn copy_changes(&self) -> Done {
        if !self.shown.load(Ordering::SeqCst) {
            return Ok(()); // the damage stays in the server, which says nothing more until it is taken
        }
        let mut last = lock(&self.copied);
        if let Some(rest) = last.and_then(|t| PACE.checked_sub(t.elapsed())) {
            std::thread::sleep(rest);
        }
        self.x
            .damage_subtract(self.damage, x11rb::NONE, self.region)?;
        let r = self.x.xfixes_fetch_region(self.region)?.reply()?;
        let all = [r.extents];
        let pieces: &[Rectangle] = match r.rectangles.len() {
            0..=PIECES => &r.rectangles,
            _ => &all,
        };
        self.copy(pieces)?;
        *last = Some(Instant::now());
        Ok(())
    }

    fn copy_all(&self) -> Done {
        let (width, height) = *lock(&self.wanted);
        let _one = lock(&self.copied);
        self.copy(&[Rectangle {
            x: 0,
            y: 0,
            width,
            height,
        }])
    }

    fn copy(&self, pieces: &[Rectangle]) -> Done {
        let size = {
            let f = lock(&self.frame);
            (i32::from(f.width()), i32::from(f.height()))
        };
        let mut asked = Vec::new();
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
                let r = Rect {
                    x: x0 as u16,
                    y: y as u16,
                    w: (x1 - x0) as u16,
                    h: h as u16,
                };
                let c = self.x.get_image(
                    ImageFormat::Z_PIXMAP,
                    self.root,
                    x0 as i16,
                    y as i16,
                    r.w,
                    r.h,
                    !0,
                )?;
                asked.push((r, c));
                y += h;
            }
        }
        let mut any = false;
        for (r, c) in asked {
            // An error: the screen got smaller in between, and its new picture comes anyway.
            if let Ok(i) = c.reply() {
                any |= lock(&self.frame).write_rect(r, &i.data).is_ok();
            }
        }
        if any {
            self.say(&self.frame_told, Notice::Frame);
        }
        Ok(())
    }

    // ---- the size ----

    /// Makes the screen as large as the tab wants it. The order matters: a screen can't be made smaller than what it shows.
    fn resize(&self) -> Done {
        let mut windows = lock(&self.windows);
        let (w, h) = *lock(&self.wanted);
        let now = {
            let f = lock(&self.frame);
            (f.width(), f.height())
        };
        if now == (w, h) {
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
        let _ = lock(&self.frame).resize_keeping(w, h);
        for win in windows.iter_mut() {
            self.put(win, (w, h))?;
        }
        x.flush()?;
        drop(windows);
        self.copy_all()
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
        let f = lock(&self.frame);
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
    fn show(&self, id: u32) -> Done {
        let mut windows = lock(&self.windows);
        if windows.iter().any(|w| w.id == id) {
            self.x.map_window(id)?.ignore_error();
            return Ok(());
        }
        if windows.len() >= WINDOWS {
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
        windows.push(w);
        self.front(&windows)?;
        drop(windows);
        self.say(&self.windows_told, Notice::Windows);
        Ok(())
    }

    /// Raises the last window of the list and gives it the keyboard.
    fn front(&self, windows: &[Window]) -> Done {
        let x = &self.x;
        let Some(w) = windows.last() else {
            x.set_input_focus(InputFocus::POINTER_ROOT, x11rb::NONE, x11rb::CURRENT_TIME)?;
            return Ok(());
        };
        let up = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
        x.configure_window(w.id, &up)?.ignore_error();
        x.set_input_focus(InputFocus::POINTER_ROOT, w.id, x11rb::CURRENT_TIME)?
            .ignore_error();
        if w.take_focus {
            self.ask(w.id, self.atoms.WM_TAKE_FOCUS)?;
        }
        x.flush()?;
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

    fn raise(&self, id: u32) -> Done {
        let mut windows = lock(&self.windows);
        let Some(i) = windows.iter().position(|w| w.id == id) else {
            return Ok(());
        };
        if i + 1 == windows.len() {
            return Ok(());
        }
        let w = windows.remove(i);
        windows.push(w);
        self.front(&windows)?;
        drop(windows);
        self.say(&self.windows_told, Notice::Windows);
        Ok(())
    }

    fn gone(&self, id: u32) -> Done {
        let mut windows = lock(&self.windows);
        let Some(i) = windows.iter().position(|w| w.id == id) else {
            return Ok(());
        };
        let front = i + 1 == windows.len();
        windows.remove(i);
        if front {
            self.front(&windows)?;
        }
        drop(windows);
        self.say(&self.windows_told, Notice::Windows);
        Ok(())
    }

    /// A program wants another size or place. Its own windows get the size they ask for only when they are dialogs.
    fn wants(&self, e: &ConfigureRequestEvent) -> Done {
        let mut windows = lock(&self.windows);
        let Some(w) = windows.iter_mut().find(|w| w.id == e.window) else {
            let c = ConfigureWindowAux::from_configure_request(e);
            self.x.configure_window(e.window, &c)?.ignore_error();
            return Ok(());
        };
        if e.value_mask.contains(ConfigWindow::WIDTH) {
            w.hints.size.0 = e.width;
        }
        if e.value_mask.contains(ConfigWindow::HEIGHT) {
            w.hints.size.1 = e.height;
        }
        self.put(w, self.screen())?;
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
        Ok(())
    }

    fn renamed(&self, id: u32) -> Done {
        let new = self.read_title(id)?;
        let mut windows = lock(&self.windows);
        let Some(w) = windows.iter_mut().find(|w| w.id == id) else {
            return Ok(());
        };
        if w.title != new {
            w.title = new;
            drop(windows);
            self.say(&self.windows_told, Notice::Windows);
        }
        Ok(())
    }

    // ---- the two threads ----

    fn events(&self) -> Done {
        loop {
            let mut next = Some(self.x.wait_for_event()?);
            let mut changed = false;
            while let Some(e) = next {
                match e {
                    Event::DamageNotify(_) => changed = true,
                    Event::MapRequest(e) => self.show(e.window)?,
                    Event::ConfigureRequest(e) => self.wants(&e)?,
                    Event::UnmapNotify(e) => self.gone(e.window)?,
                    Event::DestroyNotify(e) => self.gone(e.window)?,
                    Event::PropertyNotify(e)
                        if e.atom == self.atoms._NET_WM_NAME
                            || e.atom == u32::from(AtomEnum::WM_NAME) =>
                    {
                        self.renamed(e.window)?;
                    }
                    _ => {}
                }
                next = self.x.poll_for_event()?;
            }
            self.x.flush()?;
            if changed {
                self.copy_changes()?;
            }
        }
    }

    fn input(&self, list: &Receiver<Do>) -> Done {
        let s = self.x.setup();
        let (first, last) = (s.min_keycode, s.max_keycode);
        let m = self
            .x
            .get_keyboard_mapping(first, last - first + 1)?
            .reply()?;
        let mut keys = Keymap::new(first, m.keysyms_per_keycode, &m.keysyms);
        let mut buttons = 0u8;
        while let Ok(mut now) = list.recv() {
            let mut size = false;
            loop {
                match now {
                    Do::Input(c) => {
                        for c in c {
                            self.one(&c, &mut keys, &mut buttons)?;
                        }
                    }
                    Do::Size => size = true,
                    Do::Front(id) => self.raise(id)?,
                    Do::Close(id) => {
                        let delete = lock(&self.windows)
                            .iter()
                            .find(|w| w.id == id)
                            .map(|w| w.delete);
                        match delete {
                            Some(true) => self.ask(id, self.atoms.WM_DELETE_WINDOW)?,
                            Some(false) => self.x.kill_client(id)?.ignore_error(),
                            None => {}
                        }
                    }
                    Do::Shown => {
                        // What happened while the tab was hidden is still in the damage.
                        self.copy_changes()?;
                    }
                }
                now = match list.try_recv() {
                    Ok(n) => n,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                };
            }
            self.x.flush()?;
            if size || self.screen() != *lock(&self.wanted) {
                self.resize()?;
            }
        }
        Ok(())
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

    fn buttons(&self, held: &mut u8, now: u8) -> Done {
        for bit in 0..7 {
            let (was, is) = (*held >> bit & 1, now >> bit & 1);
            match (was, is) {
                (0, 1) => self.fake(BUTTON_PRESS_EVENT, bit + 1, 0, 0)?,
                (1, 0) => self.fake(BUTTON_RELEASE_EVENT, bit + 1, 0, 0)?,
                _ => {}
            }
        }
        *held = now;
        Ok(())
    }

    fn one(&self, c: &Command, keys: &mut Keymap, held: &mut u8) -> Done {
        match *c {
            Command::Key { keysym, down } => {
                for s in keys.key(keysym, down) {
                    self.step(s)?;
                }
            }
            Command::Pointer { buttons, x, y } => {
                let at = |n: u16| i16::try_from(n).unwrap_or(i16::MAX);
                self.fake(MOTION_NOTIFY_EVENT, 0, at(x), at(y))?;
                // A press on another window brings it to the front before it gets the click.
                if buttons & !*held & 0b111 != 0
                    && let Ok(p) = self.x.query_pointer(self.root)?.reply()
                    && p.child != x11rb::NONE
                {
                    self.raise(p.child)?;
                }
                self.buttons(held, buttons)?;
            }
            Command::ReleaseAll => {
                for s in keys.release_all() {
                    self.step(s)?;
                }
                self.buttons(held, 0)?;
            }
            _ => {}
        }
        Ok(())
    }
}
