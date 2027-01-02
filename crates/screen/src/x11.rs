//! Linux with an X server of its own (Xorg): pictures with `GetImage` where DAMAGE says that something changed, and XTEST.
//! No unsafe code.
//!
//! What X11 doesn't do for us, this file does:
//!
//! - **MyXterm's windows are painted grey**, each with its frame, whatever lies above it. Which windows are ours the server
//!   says (X-Resource: the process of each client), not the windows. Places and picture belong together: if a window was
//!   made, moved or shown while the picture was taken, the picture is thrown away and taken again. A compositor draws
//!   later than the server moves, and without one the pixels of a window stay when it goes, until the program below draws
//!   there: what was ours stays grey until then (`linger`).
//! - **The lock screen is an ordinary window.** logind says that the session is locked ([`Session`]); a locker that
//!   doesn't tell logind is known by a window over the whole monitor while somebody holds the keyboard.
//! - **Small copies of windows** (Alt+Tab, overviews) are drawn by the compositor. While it has the keyboard for itself the
//!   picture is grey. Copies that it draws without that, over a taskbar, can't be known.
//! - Nothing of this works on Wayland or for a server on another computer: [`check`] says so, and nothing is shared.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use myxterm_keysym::from_char;
use myxterm_picture::{Pointer, Rect, View, size_ok};
use x11rb::CURRENT_TIME;
use x11rb::connection::{Connection as _, RequestConnection as _};
use x11rb::errors::{ConnectionError, ReplyError, ReplyOrIdError};
use x11rb::protocol::Event;
use x11rb::protocol::damage::{ConnectionExt as _, ReportLevel};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::res::{ClientIdMask, ClientIdSpec, ConnectionExt as _};
use x11rb::protocol::xfixes::{ConnectionExt as _, CursorNotifyMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt as _,
    CreateWindowAux, EventMask, GrabMode, GrabStatus, ImageFormat, ImageOrder, KeyButMask,
    MapState, StackMode, Window, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

use crate::evdev::{Keymap, Press, Spare};
use crate::input::{Button, Desk, Meets};
use crate::keys::{Layout, Stroke};
use crate::linger::{Area, Linger, apart};
use crate::session::{self, Session};
use crate::{Away, Monitor, Picture, Source, linux};

/// How long keys rest after another window came to the front.
const REST: Duration = Duration::from_millis(200);
/// Between two looks: while something changes, and after a while without.
const QUICK: Duration = Duration::from_millis(15);
const SLOW: Duration = Duration::from_millis(100);
/// The longest while a desktop could show small copies of our windows: a quick Alt+Tab holds the keyboard for about 100 ms.
const BRIEF: Duration = Duration::from_millis(40);
/// The most windows that are looked through, and how deep: a frame, one window in it, the program's.
const MAX_WINDOWS: usize = 8192;
const DEEP: usize = 4;
/// With more changed areas one around them all is fetched.
const MAX_AREAS: usize = 64;
/// So often the picture is taken again without stopping the other programs; then once with.
const TRIES: usize = 3;
/// Between two questions whether a window over the whole monitor is a lock screen.
const ASK_AGAIN: Duration = Duration::from_secs(1);
/// Keys lent at once to symbols that the layout doesn't have.
const SPARES: usize = 16;
const GREY: [u8; 3] = [0x60, 0x60, 0x60];

/// The server went away, or said no.
#[derive(Debug)]
struct Lost;

impl From<ConnectionError> for Lost {
    fn from(_: ConnectionError) -> Lost {
        Lost
    }
}

impl From<ReplyError> for Lost {
    fn from(_: ReplyError) -> Lost {
        Lost
    }
}

impl From<ReplyOrIdError> for Lost {
    fn from(_: ReplyOrIdError) -> Lost {
        Lost
    }
}

/// `None` for an answer about a window that is gone by now.
fn there<T>(r: Result<T, ReplyError>) -> Result<Option<T>, Lost> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(ReplyError::X11Error(_)) => Ok(None),
        Err(_) => Err(Lost),
    }
}

/// Why this screen can't be shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum No {
    /// No X server, or one that doesn't answer.
    Server,
    Wayland,
    /// Of another computer.
    Far,
    /// The server lacks a part: DAMAGE, XFIXES, RANDR 1.5, XTEST or X-Resource 1.2.
    Part,
    /// It can't tell which windows are ours (another namespace of processes, as in a sandbox).
    Blind,
    /// The pixels aren't 4 bytes: blue, green, red.
    Pixels,
}

fn connect() -> Result<(RustConnection, Window), Lost> {
    let (conn, screen) = x11rb::connect(None).map_err(|_| Lost)?;
    let root = conn.setup().roots.get(screen).ok_or(Lost)?.root;
    Ok((conn, root))
}

/// Whether a display with this name is of this computer: `:0`, `unix:0`, a path.
fn is_here(display: &str) -> bool {
    display.starts_with(':') || display.starts_with("unix:") || display.starts_with('/')
}

/// Whether this screen can be shared and MyXterm's windows kept out of it. To be asked before anything else here.
pub fn check() -> Result<(), No> {
    let env = |name| std::env::var(name).unwrap_or_default();
    if !env("WAYLAND_DISPLAY").is_empty() || env("XDG_SESSION_TYPE") == "wayland" {
        return Err(No::Wayland);
    }
    if !is_here(&env("DISPLAY")) {
        return Err(No::Far);
    }
    let (conn, root) = connect().map_err(|_| No::Server)?;
    let has = |name| conn.extension_information(name).is_ok_and(|e| e.is_some());
    // An X server that draws into a Wayland desktop: it has only the windows of old programs.
    if has("XWAYLAND") {
        return Err(No::Wayland);
    }
    let parts = || -> Result<bool, Lost> {
        conn.damage_query_version(1, 1)?.reply()?;
        conn.xfixes_query_version(5, 0)?.reply()?;
        conn.xtest_get_version(2, 2)?.reply()?;
        let r = conn.randr_query_version(1, 5)?.reply()?;
        let x = conn.res_query_version(1, 2)?.reply()?;
        Ok((r.major_version, r.minor_version) >= (1, 5)
            && (x.server_major, x.server_minor) >= (1, 2))
    };
    if !parts().unwrap_or(false) {
        return Err(No::Part);
    }
    let own = conn.generate_id().map_err(|_| No::Server)?;
    if process_of(&conn, own) != Some(std::process::id()) {
        return Err(No::Blind);
    }
    if !plain(&conn, root) {
        return Err(No::Pixels);
    }
    // An older one doesn't say that it is one of Wayland.
    if session::find(&env("DISPLAY"), terminal(&conn, root)).1 {
        return Err(No::Wayland);
    }
    Ok(())
}

/// The virtual terminal the server is on, if it says so.
fn terminal(conn: &RustConnection, root: Window) -> Option<u32> {
    let name = conn.intern_atom(true, b"XFree86_VT").ok()?.reply().ok()?;
    let said = conn.get_property(false, root, name.atom, AtomEnum::INTEGER, 0, 1);
    said.ok()?.reply().ok()?.value32()?.next()
}

fn session() -> Option<Session> {
    let (conn, root) = connect().ok()?;
    let display = std::env::var("DISPLAY").unwrap_or_default();
    session::find(&display, terminal(&conn, root)).0
}

/// Whether a picture of the root window is 4 bytes for each pixel: blue, green, red, nothing.
fn plain(conn: &RustConnection, root: Window) -> bool {
    let setup = conn.setup();
    let Some(screen) = setup.roots.iter().find(|s| s.root == root) else {
        return false;
    };
    let visual = (screen.allowed_depths.iter().flat_map(|d| &d.visuals))
        .find(|v| v.visual_id == screen.root_visual);
    let wide = (setup.pixmap_formats.iter())
        .any(|f| f.depth == screen.root_depth && f.bits_per_pixel == 32);
    wide && setup.image_byte_order == ImageOrder::LSB_FIRST
        && visual
            .is_some_and(|v| (v.red_mask, v.green_mask, v.blue_mask) == (0xff_0000, 0xff00, 0xff))
}

/// The process of the program that a window belongs to.
fn process_of(conn: &RustConnection, window: u32) -> Option<u32> {
    let ask = [ClientIdSpec {
        client: window,
        mask: ClientIdMask::LOCAL_CLIENT_PID,
    }];
    let r = conn.res_query_client_ids(&ask).ok()?.reply().ok()?;
    r.ids.first()?.value.first().copied()
}

// ---- monitors ----

/// The monitors, with the first one marked. Empty when they can't be told.
pub fn monitors() -> Vec<Monitor> {
    connect()
        .and_then(|(conn, root)| monitors_of(&conn, root))
        .unwrap_or_default()
}

fn monitors_of(conn: &RustConnection, root: Window) -> Result<Vec<Monitor>, Lost> {
    let reply = conn.randr_get_monitors(root, true)?.reply()?;
    let edid = conn.intern_atom(false, b"EDID")?.reply()?.atom;
    let mut all = Vec::new();
    for m in reply.monitors.iter().take(64) {
        let name = conn.get_atom_name(m.name)?.reply()?.name;
        let mut device = String::from_utf8_lossy(&name).into_owned();
        // What the monitor says about itself, its number among it: at a dock two can change places.
        for output in m.outputs.iter().take(8) {
            let said =
                conn.randr_get_output_property(*output, edid, AtomEnum::ANY, 0, 32, false, false)?;
            if let Some(p) = there(said.reply())? {
                device.push('\n');
                device.extend(p.data.iter().map(|b| format!("{b:02x}")));
            }
        }
        if size_ok(m.width, m.height) {
            all.push(Monitor {
                id: m.outputs.first().map_or(m.name, |o| *o) as isize,
                device,
                x: m.x.into(),
                y: m.y.into(),
                width: m.width,
                height: m.height,
                first: m.primary,
            });
        }
    }
    if !all.iter().any(|m| m.first)
        && let Some(m) = all.first_mut()
    {
        m.first = true;
    }
    Ok(all)
}

// ---- is anybody there ----

/// MyXterm's processes, as the app tells them, and whether the person is there. One for the process.
#[derive(Clone)]
pub struct Seat(Arc<Shared>);

struct Shared {
    session: Option<Session>,
    ours: Mutex<HashSet<u32>>,
    /// A lock screen that logind doesn't know of.
    covered: AtomicBool,
    /// What the last [`Screen`] kept grey when it lost the server or nobody looked, and where its monitor was.
    left: Mutex<Option<(i32, i32, Linger)>>,
}

impl Seat {
    /// `app`: the process that is MyXterm in any case.
    pub fn new(app: u32) -> Seat {
        Seat(Arc::new(Shared {
            session: session(),
            ours: Mutex::new(HashSet::from([app])),
            covered: AtomicBool::new(false),
            left: Mutex::new(None),
        }))
    }

    pub fn ours(&self, processes: &[u32]) {
        let mut ours = self.0.ours.lock().unwrap_or_else(PoisonError::into_inner);
        ours.extend(processes);
    }

    /// Whether the system tells when the session is locked. Else only a window over the whole monitor is a sign.
    pub fn knows_lock(&self) -> bool {
        self.0.session.is_some()
    }

    fn is_ours(&self, process: u32) -> bool {
        let ours = self.0.ours.lock().unwrap_or_else(PoisonError::into_inner);
        // Another MyXterm, from its first window on: nobody has to tell of it first.
        ours.contains(&process) || linux::is_myxterm(process)
    }

    fn away(&self) -> Option<Away> {
        self.0.session.as_ref().and_then(Session::away)
    }

    fn keep(&self, m: &Monitor, ours: Linger) {
        *self.0.left.lock().unwrap_or_else(PoisonError::into_inner) = Some((m.x, m.y, ours));
    }

    fn kept(&self, m: &Monitor) -> Linger {
        let left = (self.0.left.lock().unwrap_or_else(PoisonError::into_inner)).take();
        let Some((x, y, mut ours)) = left else {
            return Linger::default();
        };
        let at = |own: u16, from: i32| from.saturating_add(own.into());
        let place = |r: Rect| {
            let size = (r.width.into(), r.height.into());
            in_picture((at(r.x, x), at(r.y, y)), size, m)
        };
        ours.again(place, Instant::now());
        ours
    }
}

// ---- the picture ----

/// One monitor's picture. Belongs to the thread that made it.
pub struct Screen {
    monitor: Monitor,
    seat: Seat,
    open: Option<Open>,
    was_away: bool,
}

struct Open {
    conn: RustConnection,
    root: Window,
    damage: u32,
    region: u32,
    /// The monitor as the server has it. Ours are painted over before it is published, not before.
    seen: Vec<u8>,
    /// What is painted over in `seen`.
    hidden: Vec<Rect>,
    ours: Linger,
    /// Without a compositor: tells of each stroke, in one row with what happens to windows.
    strokes: Option<u32>,
    /// Windows at the top level that weren't shown when they were looked at, or are newer: one of them can come and go
    /// between two looks.
    unseen: HashMap<Window, Rect>,
    /// Owned by a compositor, if one runs.
    compositor: Atom,
    /// One runs, and a window of ours exists, perhaps minimized.
    copies: bool,
    /// Never shown, for [`Open::keyboard_is_held`].
    probe: Window,
    /// Shows nothing, for [`Open::ask_to_draw`].
    sheet: Window,
    /// `_NET_WM_WINDOW_TYPE`, and its values for menus.
    kind: Atom,
    menus: [Atom; 3],
    /// To be fetched: kept when a try is thrown away.
    due: Vec<Rect>,
    news: News,
    rest: Duration,
    /// A window over the whole monitor is there; when it was asked about last.
    over: Option<Instant>,
}

/// What the server told since the last look.
#[derive(Clone, Copy)]
struct News {
    damaged: bool,
    /// A window was made, moved, shown, or went.
    windows: bool,
    monitors: bool,
    cursor: bool,
}

impl Screen {
    pub fn new(monitor: Monitor, seat: Seat) -> Screen {
        Screen {
            monitor,
            seat,
            open: None,
            was_away: false,
        }
    }

    pub fn size(&self) -> (u16, u16) {
        (self.monitor.width, self.monitor.height)
    }

    fn look(&mut self, wait: Duration, into: &mut Picture) -> Result<(), Away> {
        let open = match &mut self.open {
            Some(o) => o,
            none => {
                let mut new = Open::new(&self.monitor).map_err(|Lost| Away::Failed(0))?;
                new.ours = self.seat.kept(&self.monitor);
                none.insert(new)
            }
        };
        let r = open.next(wait, into, &self.monitor, &self.seat);
        match r {
            Ok(None) => Ok(()),
            Ok(Some(away)) => {
                // Kept while a lock screen is there: it says when that one goes.
                if away != Away::Locked {
                    self.close();
                }
                Err(away)
            }
            Err(Lost) => {
                self.close();
                Err(Away::Failed(1))
            }
        }
    }

    fn close(&mut self) {
        if let Some(o) = self.open.take() {
            self.seat.keep(&self.monitor, o.ours);
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        self.close();
    }
}

impl Source for Screen {
    fn next(&mut self, wait: Duration, into: &mut Picture) -> Result<bool, Away> {
        into.nothing_new();
        if std::mem::take(&mut self.was_away) {
            std::thread::sleep(wait.min(Duration::from_millis(500)));
        }
        let r = if into.board.size() != self.size() {
            Err(Away::Changed)
        } else if let Some(away) = self.seat.away() {
            self.close();
            Err(away)
        } else {
            self.look(wait, into)
        };
        self.was_away = r.is_err();
        r.map(|()| into.is_new())
    }
}

impl Open {
    fn new(m: &Monitor) -> Result<Open, Lost> {
        let (conn, root) = connect()?;
        conn.damage_query_version(1, 1)?.reply()?;
        conn.xfixes_query_version(5, 0)?.reply()?;
        conn.randr_query_version(1, 5)?.reply()?;
        conn.res_query_version(1, 2)?.reply()?;
        let events = EventMask::SUBSTRUCTURE_NOTIFY;
        conn.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(events))?
            .check()?;
        let changes = randr::NotifyMask::SCREEN_CHANGE
            | randr::NotifyMask::CRTC_CHANGE
            | randr::NotifyMask::OUTPUT_CHANGE;
        conn.randr_select_input(root, changes)?.check()?;
        conn.xfixes_select_cursor_input(root, CursorNotifyMask::DISPLAY_CURSOR)?
            .check()?;
        let screen = conn.setup().roots.iter().position(|s| s.root == root);
        let name = format!("_NET_WM_CM_S{}", screen.unwrap_or(0));
        let compositor = conn.intern_atom(false, name.as_bytes())?.reply()?.atom;
        let atom = |name: &str| -> Result<Atom, Lost> {
            Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
        };
        let kind = atom("_NET_WM_WINDOW_TYPE")?;
        let menus = [
            atom("_NET_WM_WINDOW_TYPE_POPUP_MENU")?,
            atom("_NET_WM_WINDOW_TYPE_DROPDOWN_MENU")?,
            atom("_NET_WM_WINDOW_TYPE_COMBO")?,
        ];
        let probe = conn.generate_id()?;
        let (class, look) = (WindowClass::INPUT_ONLY, CreateWindowAux::new());
        conn.create_window(0, probe, root, -1, -1, 1, 1, 0, class, 0, &look)?
            .check()?;
        let sheet = conn.generate_id()?;
        let (class, look) = (WindowClass::INPUT_OUTPUT, look.override_redirect(1));
        conn.create_window(0, sheet, root, -1, -1, 1, 1, 0, class, 0, &look)?
            .check()?;
        let (damage, region) = (conn.generate_id()?, conn.generate_id()?);
        conn.xfixes_create_region(region, &[])?.check()?;
        conn.damage_create(damage, root, ReportLevel::NON_EMPTY)?
            .check()?;
        Ok(Open {
            conn,
            root,
            damage,
            region,
            seen: vec![0; usize::from(m.width) * usize::from(m.height) * 4],
            hidden: Vec::new(),
            ours: Linger::default(),
            strokes: None,
            unseen: HashMap::new(),
            compositor,
            copies: false,
            probe,
            sheet,
            kind,
            menus,
            due: vec![Rect::new(0, 0, m.width, m.height)],
            news: News {
                damaged: true,
                windows: true,
                monitors: true,
                cursor: true,
            },
            rest: Duration::ZERO,
            over: None,
        })
    }

    /// Takes what the server has told so far. Everything that happened before the last answer is there, in its order.
    fn listen(&mut self, m: &Monitor) -> Result<(), Lost> {
        while let Some(e) = self.conn.poll_for_event()? {
            match e {
                Event::DamageNotify(e) if Some(e.damage) == self.strokes => {
                    let (at, size) = ((e.area.x, e.area.y), (e.area.width, e.area.height));
                    let place = (at.0.into(), at.1.into());
                    (self.ours).drawn(in_picture(place, (size.0.into(), size.1.into()), m));
                    continue;
                }
                Event::DamageNotify(_) => self.news.damaged = true,
                Event::XfixesCursorNotify(_) => self.news.cursor = true,
                Event::RandrScreenChangeNotify(_) | Event::RandrNotify(_) => {
                    self.news.monitors = true;
                }
                Event::MapNotify(e) if e.window == self.sheet => continue,
                Event::UnmapNotify(e) if e.window == self.sheet => continue,
                Event::ConfigureNotify(e) if e.window == self.sheet => continue,
                Event::CreateNotify(_)
                | Event::DestroyNotify(_)
                | Event::MapNotify(_)
                | Event::UnmapNotify(_)
                | Event::ReparentNotify(_)
                | Event::ConfigureNotify(_)
                | Event::GravityNotify(_)
                | Event::CirculateNotify(_) => self.news.windows = true,
                _ => {}
            }
            self.follow(&e, m);
        }
        Ok(())
    }

    /// Without a compositor: what a window of ours leaves behind, at the moment when it leaves. The strokes told after
    /// that are not its own. With one: a window that was shown so shortly that nobody has looked whose it was can still
    /// be drawn, fading.
    fn follow(&mut self, e: &Event, m: &Monitor) {
        let at = Instant::now();
        let late = self.strokes.is_none();
        let place = |(x, y): (i16, i16), (w, h): (u16, u16), border: u16| {
            let wide = |side: u16| i32::from(side) + 2 * i32::from(border);
            in_picture((x.into(), y.into()), (wide(w), wide(h)), m)
        };
        match e {
            Event::CreateNotify(e) if self.unseen.len() < MAX_WINDOWS => {
                let r = place((e.x, e.y), (e.width, e.height), e.border_width);
                self.unseen.insert(e.window, r);
            }
            Event::ConfigureNotify(e) => {
                let r = place((e.x, e.y), (e.width, e.height), e.border_width);
                if (late || !self.ours.moved(e.window, r, at))
                    && let Some(one) = self.unseen.get_mut(&e.window)
                {
                    *one = r;
                }
            }
            Event::UnmapNotify(e) => {
                // Nobody has looked whose it was.
                let unseen = self.unseen.get(&e.window);
                if late {
                    if unseen.is_some() {
                        self.ours.cover(at);
                    }
                } else if !self.ours.gone(e.window, at)
                    && let Some(r) = unseen
                {
                    self.ours.leave(*r, false, at);
                }
            }
            Event::DestroyNotify(e) => {
                self.unseen.remove(&e.window);
            }
            // Into a frame of the window manager: the server hides it for that.
            Event::ReparentNotify(e) if e.parent != self.root => {
                self.unseen.remove(&e.window);
            }
            _ => {}
        }
    }

    /// A window without a background comes and goes: every program below draws that place again.
    fn ask_to_draw(&mut self, m: &Monitor) -> Result<(), Lost> {
        for r in self.ours.ask() {
            let at = |own: u16, from: i32| from.saturating_add(own.into());
            let look = ConfigureWindowAux::new()
                .x(at(r.x, m.x))
                .y(at(r.y, m.y))
                .width(u32::from(r.width))
                .height(u32::from(r.height))
                .stack_mode(StackMode::ABOVE);
            self.conn.configure_window(self.sheet, &look)?;
            self.conn.map_window(self.sheet)?;
            self.conn.unmap_window(self.sheet)?;
        }
        Ok(())
    }

    /// Without a compositor each stroke is told.
    fn tell_strokes(&mut self, on: bool, m: &Monitor) -> Result<(), Lost> {
        match self.strokes {
            Some(id) if !on => {
                self.strokes = None;
                self.conn.damage_destroy(id)?.check()?;
            }
            None if on => {
                let id = self.conn.generate_id()?;
                (self
                    .conn
                    .damage_create(id, self.root, ReportLevel::RAW_RECTANGLES)?)
                .check()?;
                // It begins with a word about the whole screen. Nobody drew there: heard before it counts.
                self.listen(m)?;
                self.strokes = Some(id);
                // A window of ours may have gone just before anybody looked.
                self.ours.cover(Instant::now());
            }
            _ => {}
        }
        Ok(())
    }

    fn next(
        &mut self,
        wait: Duration,
        into: &mut Picture,
        m: &Monitor,
        seat: &Seat,
    ) -> Result<Option<Away>, Lost> {
        std::thread::sleep(wait.min(self.rest));
        let pointer = self.conn.query_pointer(self.root)?.reply()?;
        self.listen(m)?;
        if let Some(since) = self.over
            && since.elapsed() >= ASK_AGAIN
        {
            self.news.windows = true;
        }
        // Asked at every look, not only when something is drawn: it can be over before the next picture.
        let copies = self.copies && self.keyboard_is_held()? && !self.menu_is_open()?;
        if copies {
            self.ours.cover(Instant::now());
        }
        let over = copies || self.ours.over(Instant::now());
        if over || self.news.damaged || self.news.windows || self.news.monitors {
            for left in (0..=TRIES).rev() {
                let held = left == 0;
                if held {
                    self.conn.grab_server()?;
                    // What happened before comes first.
                    self.conn.get_input_focus()?.reply()?;
                    self.listen(m)?;
                }
                let taken = self.take(m, seat);
                if held {
                    self.conn.ungrab_server()?;
                    self.conn.flush()?;
                }
                match taken? {
                    Taken::Away(why) => {
                        seat.0.covered.store(why == Away::Locked, Ordering::SeqCst);
                        return Ok(Some(why));
                    }
                    Taken::Good => break,
                    Taken::Stale if held => return Err(Lost),
                    Taken::Stale => {}
                }
            }
            seat.0.covered.store(false, Ordering::SeqCst);
            for r in &self.hidden {
                paint(&mut self.seen, m.width, *r, GREY);
            }
            let stride = usize::from(m.width) * 4;
            let view = View::new(m.width, m.height, stride, &self.seen).ok_or(Lost)?;
            into.board.take(&view, &self.due, &mut into.damage);
            self.due.clear();
        }
        let at = (
            i32::from(pointer.root_x).saturating_sub(m.x),
            i32::from(pointer.root_y).saturating_sub(m.y),
        );
        let on = pointer.same_screen
            && (0..m.width.into()).contains(&at.0)
            && (0..m.height.into()).contains(&at.1);
        self.pointer(on.then_some(at), into)?;
        self.rest = if into.is_new() {
            QUICK
        } else {
            let most = if self.copies { BRIEF } else { SLOW };
            (self.rest.max(QUICK) * 5 / 4).min(most)
        };
        Ok(None)
    }

    fn pointer(&mut self, at: Option<(i32, i32)>, into: &mut Picture) -> Result<(), Lost> {
        if at.is_some() && std::mem::take(&mut self.news.cursor) {
            let i = self.conn.xfixes_get_cursor_image()?.reply()?;
            into.pointer = cursor((i.width, i.height), (i.xhot, i.yhot), &i.cursor_image);
            into.pointed = true;
        }
        if at != into.at {
            into.at = at;
            into.pointed = true;
        }
        Ok(())
    }

    /// Brings `seen` up to date. [`Taken::Stale`]: windows moved meanwhile, so nothing of it may be shown.
    fn take(&mut self, m: &Monitor, seat: &Seat) -> Result<Taken, Lost> {
        let whole = Rect::new(0, 0, m.width, m.height);
        if std::mem::take(&mut self.news.monitors)
            && !monitors_of(&self.conn, self.root)?.contains(m)
        {
            return Ok(Taken::Away(Away::Changed));
        }
        if std::mem::take(&mut self.news.windows) {
            let owner = self.conn.get_selection_owner(self.compositor)?.reply()?;
            let late = owner.owner != x11rb::NONE;
            self.tell_strokes(!late, m)?;
            self.unseen.clear();
            let found = self.windows(m, seat)?;
            self.unseen.extend(&found.unseen);
            // What happened until now, in its order, before the list takes the place of it.
            self.listen(m)?;
            if found.over {
                self.over = Some(Instant::now());
                if self.keyboard_is_held()? {
                    // Looked at again by the next call.
                    self.news.windows = true;
                    self.due = vec![whole];
                    return Ok(Taken::Away(Away::Locked));
                }
            } else {
                self.over = None;
            }
            self.copies = late && found.any;
            self.ours.set(found.ours, late, Instant::now());
        }
        self.hide(whole);
        if self.strokes.is_some() {
            self.ask_to_draw(m)?;
        }
        if std::mem::take(&mut self.news.damaged) {
            self.conn
                .damage_subtract(self.damage, x11rb::NONE, self.region)?;
            let r = self.conn.xfixes_fetch_region(self.region)?.reply()?;
            let all = if r.rectangles.len() > MAX_AREAS {
                vec![r.extents]
            } else {
                r.rectangles
            };
            let inside = |r: &x11rb::protocol::xproto::Rectangle| {
                let place = (r.x.into(), r.y.into());
                in_picture(place, (r.width.into(), r.height.into()), m)
            };
            self.due.extend(all.iter().map(inside));
        }
        self.due.retain(|r| !r.is_empty());
        if self.due.len() > 2 * MAX_AREAS {
            self.due = vec![whole];
        }
        self.due = apart(&self.due, &[], 2 * MAX_AREAS);
        // What is painted over isn't asked for.
        let fetch = apart(&self.due, &self.hidden, 2 * MAX_AREAS);
        let root = self.root;
        let mut asked = Vec::with_capacity(fetch.len());
        for r in &fetch {
            let place =
                |own: u16, from: i32| i16::try_from(from + i32::from(own)).map_err(|_| Lost);
            let (x, y) = (place(r.x, m.x)?, place(r.y, m.y)?);
            let format = ImageFormat::Z_PIXMAP;
            asked.push((
                *r,
                self.conn
                    .get_image(format, root, x, y, r.width, r.height, u32::MAX)?,
            ));
        }
        let mut lost = false;
        for (r, asked) in asked {
            // The screen got smaller: the server says so besides.
            match there(asked.reply())? {
                Some(i) if put(&mut self.seen, m.width, r, &i.data) => {}
                _ => lost = true,
            }
        }
        // An answer that comes after everything that happened until now.
        self.conn.get_input_focus()?.reply()?;
        self.listen(m)?;
        // Asked after the picture was taken: whoever draws such copies has taken the keyboard before.
        if self.copies && self.keyboard_is_held()? && !self.menu_is_open()? {
            self.ours.cover(Instant::now());
            self.hide(whole);
        }
        if lost {
            self.news.monitors = true;
            self.due = vec![whole];
        }
        Ok(if self.news.windows || self.news.monitors {
            Taken::Stale
        } else {
            Taken::Good
        })
    }

    /// Brings `hidden` up to date, and fetches what was and what is.
    fn hide(&mut self, whole: Rect) {
        let hidden = self.ours.hidden(Instant::now(), whole);
        let hidden = apart(&hidden, &[], 2 * MAX_AREAS);
        if hidden != self.hidden {
            // Only what is different now: a window that is dragged leaves a long way.
            self.due.extend(apart(&self.hidden, &hidden, MAX_AREAS));
            self.due.extend(apart(&hidden, &self.hidden, MAX_AREAS));
            self.hidden = hidden;
        }
    }

    /// A menu of an ordinary program has the keyboard, too, and is no reason to hide anything.
    fn menu_is_open(&self) -> Result<bool, Lost> {
        let conn = &self.conn;
        let tops = conn.query_tree(self.root)?.reply()?.children;
        let mut asked = Vec::new();
        for w in tops.into_iter().rev().take(MAX_WINDOWS) {
            let kinds = conn.get_property(false, w, self.kind, AtomEnum::ATOM, 0, 8)?;
            asked.push((conn.get_window_attributes(w)?, kinds));
        }
        let mut open = false;
        for (attributes, kinds) in asked {
            let (a, kinds) = (there(attributes.reply())?, there(kinds.reply())?);
            let shown = a.is_some_and(|a| a.override_redirect && a.map_state == MapState::VIEWABLE);
            let mut kinds = kinds.iter().filter_map(|k| k.value32()).flatten();
            open |= shown && kinds.any(|k| self.menus.contains(&k));
        }
        Ok(open)
    }

    /// The windows at the top level that hold one of ours, and whether one lies over the whole monitor as a lock screen
    /// does.
    fn windows(&self, m: &Monitor, seat: &Seat) -> Result<Found, Lost> {
        let conn = &self.conn;
        let mask = !conn.setup().resource_id_mask;
        let ask = [ClientIdSpec {
            client: 0,
            mask: ClientIdMask::LOCAL_CLIENT_PID,
        }];
        let clients = conn.res_query_client_ids(&ask)?.reply()?.ids;
        let ours: HashSet<u32> = (clients.iter())
            .filter(|c| c.value.first().is_some_and(|p| seat.is_ours(*p)))
            .map(|c| c.spec.client & mask)
            .collect();
        let tops = conn.query_tree(self.root)?.reply()?.children;
        if tops.len() > MAX_WINDOWS {
            return Err(Lost);
        }
        let mut asked = Vec::with_capacity(tops.len());
        for w in &tops {
            asked.push((*w, conn.get_window_attributes(*w)?, conn.get_geometry(*w)?));
        }
        let mut found = Found {
            any: !ours.is_empty(),
            ..Found::default()
        };
        let mut shown: Vec<Area> = Vec::new();
        for (w, attributes, place) in asked {
            if w == self.sheet {
                continue;
            }
            let (Some(a), Some(g)) = (there(attributes.reply())?, there(place.reply())?) else {
                continue;
            };
            if a.class == WindowClass::INPUT_ONLY {
                continue;
            }
            let wide = |side: u16| i32::from(side) + 2 * i32::from(g.border_width);
            let size = (wide(g.width), wide(g.height));
            let r = in_picture((g.x.into(), g.y.into()), size, m);
            if a.map_state != MapState::VIEWABLE {
                found.unseen.insert(w, r);
                continue;
            }
            if r.is_empty() {
                continue;
            }
            shown.push(Area {
                window: w,
                place: r,
                // Not a frame: those are the window manager's.
                popup: a.override_redirect && ours.contains(&(w & mask)),
            });
            // From below to above: what a program put over everything, and nothing but such windows above it. A window
            // of the server itself (number 0) is a compositor's, with everybody's windows in it.
            let all = r == Rect::new(0, 0, m.width, m.height);
            if w & mask != 0 && a.override_redirect && all && !ours.contains(&(w & mask)) {
                found.over |= !self.is_guard(w)?;
            } else if !a.override_redirect {
                found.over = false;
            }
        }
        // Down into the frames, one level after the other.
        let mut level: Vec<(Window, usize)> = shown
            .iter()
            .enumerate()
            .map(|(i, a)| (a.window, i))
            .collect();
        let mut has = vec![false; shown.len()];
        let mut seen = 0usize;
        for deep in 0..=DEEP {
            for (w, top) in &level {
                has[*top] |= ours.contains(&(w & mask));
            }
            level.retain(|(_, top)| !has[*top]);
            seen = seen.saturating_add(level.len());
            if seen > MAX_WINDOWS {
                return Err(Lost);
            }
            if deep == DEEP {
                break;
            }
            let mut asked = Vec::with_capacity(level.len());
            for (w, top) in level {
                asked.push((conn.query_tree(w)?, top));
            }
            level = Vec::new();
            for (tree, top) in asked {
                let below = there(tree.reply())?.map(|t| t.children).unwrap_or_default();
                level.extend(below.into_iter().map(|w| (w, top)));
            }
        }
        let held = shown.iter().zip(has).filter(|(_, has)| *has);
        found.ours = held.map(|(a, _)| *a).collect();
        Ok(found)
    }

    /// GNOME and Cinnamon keep a window of the size of the screen below all others.
    fn is_guard(&self, w: Window) -> Result<bool, Lost> {
        let mut names = Vec::new();
        for (name, kind) in [
            (AtomEnum::WM_NAME, AtomEnum::ANY),
            (AtomEnum::WM_CLASS, AtomEnum::ANY),
        ] {
            let p = self.conn.get_property(false, w, name, kind, 0, 64)?;
            names.extend(there(p.reply())?.map(|p| p.value).unwrap_or_default());
        }
        let text = String::from_utf8_lossy(&names).to_lowercase();
        Ok(text.contains("guard window"))
    }

    /// Whether some program has the keyboard for itself, as a lock screen must. Asked for with a window that isn't shown,
    /// so that this never takes it: the server looks at other owners first.
    fn keyboard_is_held(&self) -> Result<bool, Lost> {
        let mode = GrabMode::ASYNC;
        let r = (self.conn)
            .grab_keyboard(false, self.probe, CURRENT_TIME, mode, mode)?
            .reply()?;
        if r.status == GrabStatus::SUCCESS {
            self.conn.ungrab_keyboard(CURRENT_TIME)?;
            self.conn.flush()?;
        }
        Ok(r.status == GrabStatus::ALREADY_GRABBED)
    }
}

enum Taken {
    Good,
    Stale,
    Away(Away),
}

#[derive(Default)]
struct Found {
    ours: Vec<Area>,
    /// Not shown now, and not looked at whose they are.
    unseen: HashMap<Window, Rect>,
    /// A program of ours talks to the server.
    any: bool,
    over: bool,
}

/// A place of the desktop as a part of the picture of `m`. Empty when it lies elsewhere.
fn in_picture((x, y): (i32, i32), (width, height): (i32, i32), m: &Monitor) -> Rect {
    let (left, top) = (x.saturating_sub(m.x), y.saturating_sub(m.y));
    let corners = (
        left,
        top,
        left.saturating_add(width),
        top.saturating_add(height),
    );
    Rect::from_corners(corners, m.width, m.height)
}

/// Copies the pixels of `r`, which came without gaps, into the picture. `false`: not as many as they should be.
fn put(seen: &mut [u8], width: u16, r: Rect, data: &[u8]) -> bool {
    let (row, line) = (usize::from(r.width) * 4, usize::from(width) * 4);
    let (x, y) = r.ends();
    if row == 0
        || data.len() < row * usize::from(r.height)
        || x > u32::from(width)
        || y as usize * line > seen.len()
    {
        return false;
    }
    let from = usize::from(r.y) * line + usize::from(r.x) * 4;
    for (to, new) in
        (seen[from..].chunks_mut(line)).zip(data.chunks_exact(row).take(r.height.into()))
    {
        for (to, new) in to
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(new.as_chunks::<4>().0)
        {
            // The fourth byte is anything.
            *to = [new[0], new[1], new[2], 255];
        }
    }
    true
}

fn paint(seen: &mut [u8], width: u16, r: Rect, [b, g, red]: [u8; 3]) {
    let line = usize::from(width) * 4;
    let from = usize::from(r.y) * line + usize::from(r.x) * 4;
    let Some(rows) = seen.get_mut(from..) else {
        return;
    };
    for row in rows.chunks_mut(line).take(r.height.into()) {
        let (row, _) = row.as_chunks_mut::<4>();
        for p in row.iter_mut().take(r.width.into()) {
            *p = [b, g, red, 255];
        }
    }
}

/// The server's pointer: each pixel a number, how opaque in the highest byte, and the colour multiplied by it.
fn cursor(
    (width, height): (u16, u16),
    (hot_x, hot_y): (u16, u16),
    pixels: &[u32],
) -> Option<Pointer> {
    let mut out = Vec::with_capacity(pixels.len().saturating_mul(4));
    for p in pixels {
        let [b, g, r, a] = p.to_le_bytes();
        out.extend(match a {
            // Nothing there. A colour would turn the screen over.
            0 => [0; 4],
            255 => [b, g, r, a],
            _ => {
                let whole = |c: u8| (u32::from(c) * 255 / u32::from(a)).min(255) as u8;
                [whole(b), whole(g), whole(r), a]
            }
        });
    }
    let hot = (
        hot_x.min(width.saturating_sub(1)),
        hot_y.min(height.saturating_sub(1)),
    );
    Pointer::new(width, height, hot, out.into())
}

// ---- keys and mouse ----

/// [`Desk`] through XTEST.
pub struct XDesk {
    seat: Seat,
    at: Option<Connected>,
    /// Tests: every other process counts as ours.
    only: Option<u32>,
}

struct Connected {
    conn: RustConnection,
    root: Window,
    map: Keymap,
    spare: Spare,
    /// Keys that are down here.
    down: Vec<u8>,
    /// Which window had the keyboard, and since when.
    front: (Window, Instant),
}

/// F1 to F12, by their Windows numbers.
const F_KEYS: std::ops::RangeInclusive<u8> = 0x70..=0x7b;
const KEY_DOWN: u8 = 2;
const KEY_UP: u8 = 3;
const BUTTON_DOWN: u8 = 4;
const BUTTON_UP: u8 = 5;
const MOTION: u8 = 6;

impl Connected {
    fn new() -> Result<Connected, Lost> {
        let (conn, root) = connect()?;
        conn.res_query_version(1, 2)?.reply()?;
        conn.xtest_get_version(2, 2)?.reply()?;
        let map = table(&conn)?;
        let front = conn.get_input_focus()?.reply()?.focus;
        Ok(Connected {
            spare: Spare::new(map.unused(SPARES)),
            conn,
            root,
            map,
            down: Vec::new(),
            front: (front, Instant::now()),
        })
    }

    /// The layout can change at any time; the server tells everybody.
    fn listen(&mut self) -> Result<(), Lost> {
        let mut new = false;
        while let Some(e) = self.conn.poll_for_event()? {
            new |= matches!(e, Event::MappingNotify(_));
        }
        if new {
            self.map = table(&self.conn)?;
        }
        Ok(())
    }

    fn state(&self) -> Result<KeyButMask, Lost> {
        Ok(self.conn.query_pointer(self.root)?.reply()?.mask)
    }

    fn fake(&self, kind: u8, detail: u8, (x, y): (i16, i16)) -> Result<(), Lost> {
        self.conn
            .xtest_fake_input(kind, detail, CURRENT_TIME, self.root, x, y, 0)?;
        Ok(())
    }

    /// The end of a row of events: whether the server took them.
    fn done(&self) -> Result<(), Lost> {
        self.conn.get_input_focus()?.reply()?;
        Ok(())
    }

    /// A key that makes `symbol`, whatever else is held.
    fn lend(&mut self, symbol: u32) -> Result<u8, Lost> {
        let (key, new) = self.spare.lend(symbol, &self.down).ok_or(Lost)?;
        if new {
            self.name(key, symbol)?;
        }
        Ok(key)
    }

    fn name(&self, key: u8, symbol: u32) -> Result<(), Lost> {
        let each = self.map.each();
        let count = u8::try_from(each).map_err(|_| Lost)?;
        self.conn
            .change_keyboard_mapping(1, key, count, &vec![symbol; each])?
            .check()?;
        Ok(())
    }

    fn strokes(&mut self, strokes: &[Stroke]) -> Result<(), Lost> {
        self.listen()?;
        for s in strokes {
            match *s {
                Stroke::Key(k, down) => {
                    if down && F_KEYS.contains(&k.code) && !k.extended && self.would_switch()? {
                        continue;
                    }
                    let key = match self.map.press(k).ok_or(Lost)? {
                        Press::Key(key) => key,
                        Press::Lend(symbol) => self.lend(symbol)?,
                    };
                    self.down.retain(|d| *d != key);
                    if down {
                        self.down.push(key);
                    }
                    self.fake(if down { KEY_DOWN } else { KEY_UP }, key, (0, 0))?;
                }
                Stroke::Text(ch) => {
                    let key = self.lend(from_char(ch).ok_or(Lost)?)?;
                    self.fake(KEY_DOWN, key, (0, 0))?;
                    self.fake(KEY_UP, key, (0, 0))?;
                }
            }
        }
        self.done()
    }

    /// Ctrl, Alt and F1 to F12 go to a text console. The person would sit there and not see what a guest does here.
    fn would_switch(&self) -> Result<bool, Lost> {
        let both = KeyButMask::CONTROL | KeyButMask::MOD1;
        Ok(self.state()? & both == both)
    }

    fn click(&self, button: u8) -> Result<(), Lost> {
        self.fake(BUTTON_DOWN, button, (0, 0))?;
        self.fake(BUTTON_UP, button, (0, 0))
    }

    /// The windows at a place, from the outermost to the one that gets the button.
    fn under(&self, x: i32, y: i32) -> Result<Vec<Window>, Lost> {
        let place = |v: i32| i16::try_from(v).map_err(|_| Lost);
        let (x, y) = (place(x)?, place(y)?);
        let mut all = vec![self.root];
        while let Some(last) = all.last().copied() {
            let Some(next) = there(
                self.conn
                    .translate_coordinates(self.root, last, x, y)?
                    .reply(),
            )?
            else {
                break;
            };
            if next.child == x11rb::NONE || all.len() > 32 {
                break;
            }
            all.push(next.child);
        }
        Ok(all)
    }
}

impl Drop for Connected {
    fn drop(&mut self) {
        // Lent keys make nothing again. Whoever held one has let it go before.
        for key in self.spare.lent() {
            let _ = self.name(key, 0);
        }
        let _ = self.conn.get_input_focus().map(|c| c.reply());
    }
}

fn table(conn: &RustConnection) -> Result<Keymap, Lost> {
    let (first, last) = (conn.setup().min_keycode, conn.setup().max_keycode);
    let count = last.saturating_sub(first).saturating_add(1);
    let r = conn.get_keyboard_mapping(first, count)?.reply()?;
    Keymap::new(first, r.keysyms_per_keycode, r.keysyms).ok_or(Lost)
}

impl XDesk {
    pub fn new(seat: Seat) -> XDesk {
        XDesk {
            seat,
            at: Connected::new().ok(),
            only: None,
        }
    }

    /// For tests on a display that others use: no event reaches a window of another process than `process`.
    pub fn only_into(process: u32, seat: Seat) -> XDesk {
        XDesk {
            only: Some(process),
            ..XDesk::new(seat)
        }
    }

    fn away(&self) -> bool {
        self.seat.away().is_some() || self.seat.0.covered.load(Ordering::SeqCst)
    }

    fn of(&self, c: &Connected, windows: &[Window]) -> Meets {
        for w in windows.iter().filter(|w| **w != c.root) {
            let process = process_of(&c.conn, *w);
            // Of a program on another computer, or one that is gone.
            let Some(process) = process else {
                continue;
            };
            if self.seat.is_ours(process) {
                return Meets::Ours;
            }
        }
        let last = windows.last().and_then(|w| process_of(&c.conn, *w));
        match self.only {
            Some(only) if last != Some(only) => Meets::Ours,
            _ => Meets::Free,
        }
    }

    /// One thing to do with the server. If it is gone, the connection is made anew by the next event.
    fn with<T>(&mut self, f: impl FnOnce(&mut Connected) -> Result<T, Lost>) -> Option<T> {
        if self.at.is_none() {
            self.at = Connected::new().ok();
        }
        let c = self.at.as_mut()?;
        let done = f(c).ok();
        if done.is_none() && c.done().is_err() {
            self.at = None;
        }
        done
    }
}

impl Layout for XDesk {
    fn place(&self, ch: char) -> Option<(u8, u8)> {
        let c = self.at.as_ref()?;
        // Which layout is on: two bits beside those of Shift and the buttons.
        let group = (u16::from(c.state().ok()?) >> 13) & 3;
        c.map.place(ch, group as u8)
    }

    fn caps_lock(&self) -> bool {
        let state = self.at.as_ref().and_then(|c| c.state().ok());
        state.is_some_and(|s| s.contains(KeyButMask::LOCK))
    }
}

impl XDesk {
    /// What is down at the server, whoever pressed it: the buttons, by the first bits of VNC's mask.
    pub fn buttons_down(&mut self) -> u8 {
        let state = self.with(|c| c.state()).map_or(0, u16::from);
        let held = |mask: KeyButMask, bit: u8| if state & u16::from(mask) != 0 { bit } else { 0 };
        held(KeyButMask::BUTTON1, 1) | held(KeyButMask::BUTTON2, 2) | held(KeyButMask::BUTTON3, 4)
    }

    /// Lets go of every key that is down, whoever pressed it.
    pub fn keys_up(&mut self) -> bool {
        self.with(|c| {
            let keys = c.conn.query_keymap()?.reply()?.keys;
            for key in 8..=u8::MAX {
                if keys[usize::from(key / 8)] & (1 << (key % 8)) != 0 {
                    c.fake(KEY_UP, key, (0, 0))?;
                }
            }
            c.done()
        })
        .is_some()
    }
}

impl Desk for XDesk {
    fn front(&mut self) -> Meets {
        if self.away() {
            return Meets::Away;
        }
        let Some((focus, since, chain)) = self.with(|c| {
            c.listen()?;
            let focus = c.conn.get_input_focus()?.reply()?.focus;
            if focus != c.front.0 {
                c.front = (focus, Instant::now());
            }
            // 1: whatever lies under the pointer has the keyboard. So it is, too, when that lies inside of the window
            // that has it: always when this is the root window, as on an empty workspace.
            let p = c.conn.query_pointer(c.root)?.reply()?;
            let mut chain = c.under(p.root_x.into(), p.root_y.into())?;
            if focus > 1 && !chain.contains(&focus) {
                chain = up(c, focus)?;
            }
            Ok((focus, c.front.1, chain))
        }) else {
            return Meets::Away;
        };
        // 0: nobody has it.
        if focus == 0 || since.elapsed() < REST {
            return Meets::Resting;
        }
        let Some(c) = &self.at else {
            return Meets::Away;
        };
        self.of(c, &chain)
    }

    fn under_pointer(&mut self) -> Meets {
        let at = self.with(|c| Ok(c.conn.query_pointer(c.root)?.reply()?));
        match at {
            Some(p) => self.at(p.root_x.into(), p.root_y.into()),
            None => Meets::Away,
        }
    }

    fn at(&mut self, x: i32, y: i32) -> Meets {
        if self.away() {
            return Meets::Away;
        }
        let chain = self.with(|c| c.under(x, y));
        match (&self.at, chain) {
            (Some(c), Some(chain)) => self.of(c, &chain),
            _ => Meets::Away,
        }
    }

    fn strokes(&mut self, strokes: &[Stroke]) -> bool {
        self.with(|c| c.strokes(strokes)).is_some()
    }

    fn move_to(&mut self, x: i32, y: i32) -> bool {
        let place = |v: i32| i16::try_from(v).map_err(|_| Lost);
        self.with(|c| {
            c.fake(MOTION, 0, (place(x)?, place(y)?))?;
            c.done()
        })
        .is_some()
    }

    fn button(&mut self, button: Button, down: bool) -> bool {
        let number = match button {
            Button::Left => 1,
            Button::Middle => 2,
            Button::Right => 3,
        };
        let kind = if down { BUTTON_DOWN } else { BUTTON_UP };
        self.with(|c| {
            c.fake(kind, number, (0, 0))?;
            c.done()
        })
        .is_some()
    }

    fn wheel(&mut self, right: i8, down: i8) -> bool {
        self.with(|c| {
            match down.signum() {
                -1 => c.click(4)?,
                1 => c.click(5)?,
                _ => {}
            }
            match right.signum() {
                -1 => c.click(6)?,
                1 => c.click(7)?,
                _ => {}
            }
            c.done()
        })
        .is_some()
    }
}

/// A window and the ones it lies in, the outermost first.
fn up(c: &Connected, window: Window) -> Result<Vec<Window>, Lost> {
    let mut all = vec![window];
    while let Some(t) = there(c.conn.query_tree(*all.last().unwrap_or(&window))?.reply())? {
        if t.parent == c.root || t.parent == x11rb::NONE || all.len() > 32 {
            break;
        }
        all.push(t.parent);
    }
    all.reverse();
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> Monitor {
        Monitor {
            id: 1,
            device: "HDMI-1".into(),
            x: 100,
            y: -50,
            width: 8,
            height: 4,
            first: true,
        }
    }

    #[test]
    fn only_a_display_of_this_computer() {
        for (name, here) in [
            (":0", true),
            (":1.0", true),
            ("unix:0", true),
            ("/tmp/.X11-unix/X0", true),
            ("localhost:10.0", false),
            ("192.0.2.1:0", false),
            ("", false),
        ] {
            assert_eq!(is_here(name), here, "{name}");
        }
    }

    #[test]
    fn a_place_of_the_desktop_in_the_picture() {
        let m = monitor();
        let all = Rect::new(0, 0, 8, 4);
        assert_eq!(in_picture((0, -100), (1000, 1000), &m), all);
        assert_eq!(in_picture((102, -49), (3, 1), &m), Rect::new(2, 1, 3, 1));
        assert!(in_picture((0, -50), (100, 4), &m).is_empty());
        assert!(in_picture((i32::MAX, i32::MIN), (i32::MAX, 1), &m).is_empty());
    }

    #[test]
    fn pixels_go_to_their_place_and_ours_are_grey() {
        let mut seen = vec![0; 8 * 4 * 4];
        let r = Rect::new(6, 2, 2, 2);
        assert!(put(&mut seen, 8, r, &[[1, 2, 3, 0]; 4].concat()));
        let at = |seen: &[u8], x: usize, y: usize| seen[(y * 8 + x) * 4..][..4].to_vec();
        assert_eq!(at(&seen, 6, 2), [1, 2, 3, 255]);
        assert_eq!(at(&seen, 7, 3), [1, 2, 3, 255]);
        assert_eq!(at(&seen, 5, 3), [0; 4]);
        paint(&mut seen, 8, Rect::new(7, 0, 1, 4), [9, 8, 7]);
        assert_eq!(at(&seen, 7, 3), [9, 8, 7, 255]);
        assert_eq!(at(&seen, 6, 3), [1, 2, 3, 255]);
        // Too little, or beside the picture.
        assert!(!put(&mut seen, 8, r, &[0; 15]));
        assert!(!put(&mut seen, 8, Rect::new(7, 0, 2, 1), &[0; 8]));
        assert!(!put(&mut seen, 8, Rect::new(0, 4, 1, 1), &[0; 4]));
        assert!(!put(&mut seen, 8, Rect::default(), &[]));
    }

    #[test]
    fn a_pointer_of_the_server() {
        let p = cursor((2, 1), (5, 0), &[0x8040_2010, 0x00ff_ffff]).unwrap();
        // Half opaque: the colour as it was before it was multiplied. Nothing there: nothing is turned over.
        assert_eq!(p.pixels(), [31, 63, 127, 128, 0, 0, 0, 0]);
        assert_eq!(p.hot(), (1, 0));
        assert!(cursor((2, 2), (0, 0), &[0; 3]).is_none());
        assert!(cursor((0, 0), (0, 0), &[]).is_none());
    }
}
