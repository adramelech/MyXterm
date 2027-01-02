//! Linux with an X server. No unsafe code.
//!
//! Less is done here than on Windows, because X11 has no means for it, and somebody else does it:
//!
//! - **Out of the picture:** the helper paints every window of this process grey (`myxterm_screen::x11`), or shows nothing.
//! - **No input:** the helper sends nothing into a window of this process, and the app takes no keys and no clicks.
//!
//! One MyXterm is told by a selection: the server gives it to one program, and takes it back when that one is gone.

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use x11rb::COPY_DEPTH_FROM_PARENT;
use x11rb::connection::Connection;
use x11rb::errors::{ConnectionError, ReplyError, ReplyOrIdError};
use x11rb::protocol::Event;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::res::{ClientIdMask, ClientIdSpec, ConnectionExt as _};
use x11rb::protocol::xproto::{
    Atom, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _,
    CreateWindowAux, EventMask, MapState, StackMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use super::{Another, Bar, Look, Told, places};

/// Owned while the screen of this display is shared. The same in every edition and version.
const SHARED: &[u8] = b"MYXTERM_SCREEN_SHARED";
/// Sent to its owner by a MyXterm that didn't start because of it.
const STARTED: &[u8] = b"MYXTERM_SCREEN_SHARED_ANOTHER";
/// Sent to a window of this file by itself: its thread ends.
const OVER: &[u8] = b"MYXTERM_SCREEN_GUARD_OVER";
/// The program's file, whatever its folder.
const PROGRAM: &str = "myxterm";

struct Bad(String);

impl From<ConnectionError> for Bad {
    fn from(e: ConnectionError) -> Bad {
        Bad(e.to_string())
    }
}

impl From<ReplyError> for Bad {
    fn from(e: ReplyError) -> Bad {
        Bad(e.to_string())
    }
}

impl From<ReplyOrIdError> for Bad {
    fn from(e: ReplyOrIdError) -> Bad {
        Bad(e.to_string())
    }
}

impl From<Bad> for io::Error {
    fn from(e: Bad) -> io::Error {
        io::Error::other(e.0)
    }
}

/// On Wayland nothing is shared, so nothing is asked there.
fn connect() -> io::Result<(RustConnection, Window)> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|w| !w.is_empty()) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let (conn, screen) = x11rb::connect(None).map_err(io::Error::other)?;
    let root = conn.setup().roots.get(screen).map(|s| s.root);
    Ok((conn, root.ok_or(io::ErrorKind::Unsupported)?))
}

fn atom(conn: &RustConnection, name: &[u8]) -> Result<Atom, Bad> {
    Ok(conn.intern_atom(false, name)?.reply()?.atom)
}

fn send(conn: &RustConnection, to: Window, what: Atom) -> Result<(), Bad> {
    let word = ClientMessageEvent::new(32, to, what, [0u32; 5]);
    conn.send_event(false, to, EventMask::NO_EVENT, word)?
        .check()?;
    Ok(())
}

/// A connection with a window nobody sees, and a thread that sleeps until the server says something.
struct Ear {
    conn: Arc<RustConnection>,
    window: Window,
    over: Atom,
    thread: Option<JoinHandle<()>>,
}

impl Ear {
    fn new(
        conn: RustConnection,
        root: Window,
        name: &str,
        hears: impl Fn(&RustConnection, &Event) + Send + 'static,
    ) -> io::Result<Ear> {
        let made = || -> Result<(Window, Atom), Bad> {
            let window = conn.generate_id()?;
            conn.create_window(
                COPY_DEPTH_FROM_PARENT,
                window,
                root,
                -1,
                -1,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().override_redirect(1),
            )?
            .check()?;
            Ok((window, atom(&conn, OVER)?))
        };
        let (window, over) = made()?;
        let conn = Arc::new(conn);
        let here = Arc::clone(&conn);
        let thread = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                while let Ok(e) = here.wait_for_event() {
                    match e {
                        Event::ClientMessage(m) if m.window == window && m.type_ == over => break,
                        e => hears(&here, &e),
                    }
                }
            })?;
        Ok(Ear {
            conn,
            window,
            over,
            thread: Some(thread),
        })
    }
}

impl Drop for Ear {
    fn drop(&mut self) {
        // If the word can't be sent the server is gone, and the thread with it.
        let _ = send(&self.conn, self.window, self.over);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub struct Only(#[allow(dead_code)] Ear);

impl Only {
    pub fn take(another: Told) -> io::Result<Option<Only>> {
        let (conn, root) = connect()?;
        let started = atom(&conn, STARTED)?;
        let ear = Ear::new(conn, root, "another-start", move |_, e| {
            if matches!(e, Event::ClientMessage(m) if m.type_ == started) {
                another();
            }
        })?;
        let mine = || -> Result<bool, Bad> {
            let (conn, shared) = (&ear.conn, atom(&ear.conn, SHARED)?);
            // Nobody else does the same between the look and the taking.
            conn.grab_server()?;
            let free = conn.get_selection_owner(shared)?.reply();
            let free = free.map(|o| o.owner == x11rb::NONE);
            if matches!(free, Ok(true)) {
                conn.set_selection_owner(ear.window, shared, x11rb::CURRENT_TIME)?;
            }
            conn.ungrab_server()?;
            Ok(free? && conn.get_selection_owner(shared)?.reply()?.owner == ear.window)
        };
        Ok(mine()?.then_some(Only(ear)))
    }
}

fn owner(conn: &RustConnection) -> Result<Window, Bad> {
    let shared = atom(conn, SHARED)?;
    Ok(conn.get_selection_owner(shared)?.reply()?.owner)
}

pub fn taken() -> bool {
    connect().is_ok_and(|(conn, _)| owner(&conn).is_ok_and(|o| o != x11rb::NONE))
}

pub fn tell() {
    let told = |conn: &RustConnection| -> Result<(), Bad> {
        let to = owner(conn)?;
        if to != x11rb::NONE {
            send(conn, to, atom(conn, STARTED)?)?;
        }
        Ok(())
    };
    if let Ok((conn, _)) = connect() {
        let _ = told(&conn);
    }
}

/// The program file of a process, if the system says it.
fn file(process: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{process}/exe")).ok()
}

/// Whether this is our program's name. An update takes the file away under a program that runs.
fn is_program(file: &std::path::Path) -> bool {
    let name = file.file_name().and_then(|n| n.to_str());
    name.is_some_and(|n| n.strip_suffix(" (deleted)").unwrap_or(n) == PROGRAM)
}

/// The processes that have this window, or any at all (0).
fn processes(conn: &RustConnection, client: u32) -> Result<Vec<u32>, Bad> {
    let mask = ClientIdMask::LOCAL_CLIENT_PID;
    let r = conn.res_query_client_ids(&[ClientIdSpec { client, mask }])?;
    let ids = r.reply()?.ids;
    let mut all: Vec<u32> = (ids.iter())
        .filter_map(|i| i.value.first().copied())
        .collect();
    all.sort_unstable();
    all.dedup();
    Ok(all)
}

fn another(process: u32) -> Option<Another> {
    let file = file(process).filter(|f| is_program(f))?;
    (process != std::process::id()).then_some(Another {
        process,
        file: Some(file),
    })
}

fn others_of(conn: &RustConnection) -> Result<Vec<Another>, Bad> {
    Ok((processes(conn, 0)?.into_iter().filter_map(another)).collect())
}

/// Other processes of MyXterm that talk to this X server: only the program with windows does.
pub fn others() -> io::Result<Vec<Another>> {
    let (conn, _) = connect()?;
    conn.res_query_version(1, 2)
        .map_err(io::Error::other)?
        .reply()
        .map_err(io::Error::other)?;
    Ok(others_of(&conn)?)
}

pub struct Guard {
    conn: RustConnection,
    root: Window,
    bars: Mutex<Vec<Bar>>,
    _ear: Ear,
}

impl Guard {
    pub fn start(told: Told, _: Told) -> io::Result<Guard> {
        let (ear, root) = connect()?;
        let select = || -> Result<(), Bad> {
            ear.res_query_version(1, 2)?.reply()?;
            let events =
                ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
            ear.change_window_attributes(root, &events)?.check()?;
            Ok(())
        };
        select()?;
        let ear = Ear::new(ear, root, "other-windows", move |conn, e| {
            if let Event::CreateNotify(c) = e
                && processes(conn, c.window)
                    .is_ok_and(|all| all.into_iter().any(|p| another(p).is_some()))
            {
                told();
            }
        })?;
        let (conn, root) = connect()?;
        Ok(Guard {
            conn,
            root,
            bars: Mutex::default(),
            _ear: ear,
        })
    }

    pub fn bars(&self, bars: &[Bar]) {
        *self.bars.lock().unwrap_or_else(PoisonError::into_inner) = bars.to_vec();
    }

    /// See the head of this file.
    pub fn lock(&self, _: bool) {}

    pub fn look(&self) -> Look {
        let bars = self.bars.lock().unwrap_or_else(PoisonError::into_inner);
        Look {
            // The helper's work: where it can't, it shows nothing.
            hidden: true,
            bars: !bars.is_empty() && bars.iter().all(|b| self.bar(b).unwrap_or(false)),
            alone: others_of(&self.conn).is_ok_and(|o| o.is_empty()),
        }
    }

    /// Puts a bar to the top of the first monitor, above all windows. Whether it is really seen there.
    fn bar(&self, bar: &Bar) -> Result<bool, Bad> {
        let conn = &self.conn;
        let Ok(window) = Window::try_from(bar.window) else {
            return Ok(false);
        };
        let g = conn.get_geometry(window)?.reply()?;
        let there = conn
            .translate_coordinates(window, self.root, 0, 0)?
            .reply()?;
        let all = conn.randr_get_monitors(self.root, true)?.reply()?.monitors;
        let Some(m) = all.iter().find(|m| m.primary).or(all.first()) else {
            return Ok(false);
        };
        let room = i32::from(m.width) - i32::from(g.width);
        let want = (i32::from(m.x) + room.max(0) / 2, i32::from(m.y));
        let mut to = ConfigureWindowAux::new();
        let moved = want != (there.dst_x.into(), there.dst_y.into());
        if moved {
            to = to.x(want.0).y(want.1);
        }
        if !self.seen(window, want, (g.width, g.height))? || moved {
            conn.configure_window(window, &to.stack_mode(StackMode::ABOVE))?
                .check()?;
        }
        self.seen(window, want, (g.width, g.height))
    }

    /// Whether `window` is the uppermost one at three places of it.
    fn seen(
        &self,
        window: Window,
        (x, y): (i32, i32),
        (width, height): (u16, u16),
    ) -> Result<bool, Bad> {
        let conn = &self.conn;
        let mask = !conn.setup().resource_id_mask;
        // The one at the top level it lies in.
        let mut top = window;
        for _ in 0..8 {
            let t = conn.query_tree(top)?.reply()?;
            if t.parent == self.root || t.parent == x11rb::NONE {
                break;
            }
            top = t.parent;
        }
        let open = places(x, y, x + i32::from(width), y + i32::from(height)).to_vec();
        for w in conn
            .query_tree(self.root)?
            .reply()?
            .children
            .into_iter()
            .rev()
        {
            // A window of the server itself: a compositor draws everybody's windows into it.
            if w & mask == 0 {
                continue;
            }
            let (a, g) = (conn.get_window_attributes(w)?, conn.get_geometry(w)?);
            // Gone meanwhile.
            let (Ok(a), Ok(g)) = (a.reply(), g.reply()) else {
                continue;
            };
            if a.map_state != MapState::VIEWABLE || a.class == WindowClass::INPUT_ONLY {
                if w == top {
                    return Ok(false);
                }
                continue;
            }
            let (left, up) = (i32::from(g.x), i32::from(g.y));
            let border = 2 * i32::from(g.border_width);
            let (right, down) = (
                left + i32::from(g.width) + border,
                up + i32::from(g.height) + border,
            );
            let has = |(x, y): &(i32, i32)| (left..right).contains(x) && (up..down).contains(y);
            if w == top {
                return Ok(open.iter().all(has));
            }
            if open.iter().any(has) {
                return Ok(false);
            }
        }
        Ok(false)
    }
}

/// See [`super::stretch`].
pub fn stretch(window: isize, by: f32) {
    let Ok((conn, _)) = connect() else { return };
    let Ok(window) = Window::try_from(window) else {
        return;
    };
    let Some(g) = conn.get_geometry(window).ok().and_then(|g| g.reply().ok()) else {
        return;
    };
    let height = (f32::from(g.height) * by).round().clamp(1.0, 4096.0) as u32;
    let to = ConfigureWindowAux::new().height(height);
    if let Ok(done) = conn.configure_window(window, &to) {
        let _ = done.check();
    }
}

/// The helper looks for our windows each time before it shows a picture.
pub fn hide_new(_: isize) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn our_program_by_its_file() {
        for (file, ours) in [
            ("/usr/bin/myxterm", true),
            ("/opt/myxterm/myxterm (deleted)", true),
            ("/usr/bin/myxterm-screen-engine", false),
            ("/usr/bin/xterm", false),
            ("/", false),
        ] {
            assert_eq!(is_program(Path::new(file)), ours, "{file}");
        }
        assert_eq!(another(std::process::id()), None);
    }

    #[test]
    #[ignore = "needs an X server of its own (Xvfb)"]
    fn xvfb_one_shares_and_hears_of_the_other() {
        let (to, told) = std::sync::mpsc::channel();
        let word = move || {
            let _ = to.send(());
        };
        assert!(!taken());
        let only = Only::take(Box::new(word)).unwrap().expect("free");
        assert!(taken());
        assert!(Only::take(Box::new(|| {})).unwrap().is_none());
        tell();
        let wait = std::time::Duration::from_secs(5);
        assert!(told.recv_timeout(wait).is_ok());
        drop(only);
        assert!(!taken());
        assert_eq!(others().unwrap(), []);
    }

    #[test]
    #[ignore = "needs an X server of its own (Xvfb)"]
    fn xvfb_a_bar_is_seen_or_not() {
        let (conn, root) = connect().unwrap();
        let window = |x, y, side| {
            let (w, class) = (conn.generate_id().unwrap(), WindowClass::INPUT_OUTPUT);
            let look = CreateWindowAux::new().override_redirect(1);
            conn.create_window(0, w, root, x, y, side, side, 0, class, 0, &look)
                .unwrap()
                .check()
                .unwrap();
            conn.map_window(w).unwrap().check().unwrap();
            w
        };
        let guard = Guard::start(Box::new(|| {}), Box::new(|| {})).unwrap();
        assert!(!guard.look().bars, "none");
        let bar = window(500, 300, 40);
        guard.bars(&[Bar {
            window: bar as isize,
            monitor: 0,
        }]);
        // Brought to its place, and above a window that comes later.
        assert!(guard.look().bars);
        window(0, 0, 2000);
        assert!(guard.look().bars);
        conn.unmap_window(bar).unwrap().check().unwrap();
        assert!(!guard.look().bars);
    }
}
