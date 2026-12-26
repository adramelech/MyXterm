//! Linux: a passive grab of the key on an X11 connection of its own, with a thread that waits for it. No `unsafe`. Not
//! verified by hand. Under Wayland nothing here runs ([`Support::Wayland`]).

use crate::{Chord, Fault, Held, OnPress, Rect, Support, codes, screen_at};
use raw_window_handle::RawWindowHandle;
use std::error::Error;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux,
    EventMask, GrabMode, MapState, ModMask, WindowClass,
};
use x11rb::protocol::{ErrorKind, Event};
use x11rb::rust_connection::RustConnection;

pub(crate) struct HotKey {
    conn: Arc<RustConnection>,
    /// A window nobody sees, of `conn`: a message to it ends the thread.
    bell: u32,
    join: Option<JoinHandle<()>>,
}

impl Drop for HotKey {
    fn drop(&mut self) {
        let end = ClientMessageEvent::new(32, self.bell, AtomEnum::ANY, [0u32; 5]);
        // An empty event mask: to the client that made the window, us.
        let sent = (self.conn)
            .send_event(false, self.bell, EventMask::NO_EVENT, end)
            .is_ok();
        // On an error the connection is gone, and the grab with it.
        if sent
            && self.conn.flush().is_ok()
            && let Some(j) = self.join.take()
        {
            let _ = j.join();
        }
    }
}

pub(crate) fn support() -> Support {
    let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    session(set("WAYLAND_DISPLAY"), set("DISPLAY"))
}

/// As GPUI chooses its backend: Wayland first.
fn session(wayland: bool, x11: bool) -> Support {
    match (wayland, x11) {
        (true, _) => Support::Wayland,
        (false, true) => Support::Key,
        (false, false) => Support::Nothing,
    }
}

fn other(e: impl Error) -> Fault {
    Fault::Other(e.to_string())
}

/// The modifiers of `chord`, and with them every state of Caps Lock and Num Lock (Mod2 by convention).
fn masks(chord: &Chord) -> [ModMask; 4] {
    let mut m = ModMask::default();
    for (on, bit) in [
        (chord.ctrl, ModMask::CONTROL),
        (chord.alt, ModMask::M1),
        (chord.shift, ModMask::SHIFT),
        (chord.cmd, ModMask::M4),
    ] {
        if on {
            m |= bit;
        }
    }
    [
        m,
        m | ModMask::LOCK,
        m | ModMask::M2,
        m | ModMask::LOCK | ModMask::M2,
    ]
}

fn code_of(conn: &RustConnection, key: &str) -> Result<u8, Fault> {
    let sym = codes::keysym(key).ok_or(Fault::NoKey)?;
    let s = conn.setup();
    let map = conn
        .get_keyboard_mapping(s.min_keycode, s.max_keycode - s.min_keycode + 1)
        .map_err(other)?
        .reply()
        .map_err(other)?;
    let per = usize::from(map.keysyms_per_keycode);
    codes::keycode(sym, s.min_keycode, per, &map.keysyms).ok_or(Fault::NoKey)
}

/// Grabs the key on the root window; on an error nothing of it is left.
fn grab(conn: &RustConnection, root: u32, chord: &Chord) -> Result<u8, Fault> {
    let code = code_of(conn, &chord.key)?;
    for (i, m) in masks(chord).into_iter().enumerate() {
        let r = conn
            .grab_key(false, root, m, code, GrabMode::ASYNC, GrabMode::ASYNC)
            .map_err(other)?
            .check();
        if let Err(e) = r {
            for m in &masks(chord)[..i] {
                let _ = conn.ungrab_key(code, root, *m);
            }
            return Err(match e {
                ReplyError::X11Error(e) if e.error_kind == ErrorKind::Access => Fault::Taken,
                e => other(e),
            });
        }
    }
    Ok(code)
}

fn ungrab(conn: &RustConnection, root: u32, chord: &Chord, code: u8) {
    for m in masks(chord) {
        let _ = conn.ungrab_key(code, root, m);
    }
}

pub(crate) fn register(chord: &Chord, on_press: OnPress) -> Result<HotKey, Fault> {
    if support() != Support::Key {
        return Err(Fault::NoKey);
    }
    let (conn, screen) = x11rb::connect(None).map_err(other)?;
    let root = conn.setup().roots[screen].root;
    let code = grab(&conn, root, chord)?;
    let bell = conn.generate_id().map_err(other)?;
    let aux = CreateWindowAux::new();
    let kind = WindowClass::INPUT_ONLY;
    conn.create_window(0, bell, root, 0, 0, 1, 1, 0, kind, 0, &aux)
        .map_err(other)?
        .check()
        .map_err(other)?;
    let conn = Arc::new(conn);
    let (c, chord) = (conn.clone(), chord.clone());
    let join = std::thread::Builder::new()
        .name("hot-key".into())
        .spawn(move || listen(&c, root, bell, &chord, code, &on_press))
        .map_err(other)?;
    Ok(HotKey {
        conn,
        bell,
        join: Some(join),
    })
}

/// The grab's thread, until the message to `bell` or the end of the connection.
fn listen(
    conn: &RustConnection,
    root: u32,
    bell: u32,
    chord: &Chord,
    mut code: u8,
    on_press: &OnPress,
) {
    let mut held = Held::default();
    while let Ok(event) = conn.wait_for_event() {
        match event {
            Event::KeyPress(e) if e.detail == code && held.pressed(e.time) => on_press(),
            Event::KeyRelease(e) if e.detail == code => held.released(e.time),
            // Another layout may have the key somewhere else.
            Event::MappingNotify(_) => {
                if let Ok(now) = code_of(conn, &chord.key)
                    && now != code
                {
                    ungrab(conn, root, chord, code);
                    code = grab(conn, root, chord).unwrap_or(code);
                }
            }
            Event::ClientMessage(e) if e.window == bell => break,
            _ => {}
        }
    }
    ungrab(conn, root, chord, code);
    let _ = conn.flush();
}

pub(crate) fn handle(h: RawWindowHandle) -> Option<isize> {
    match h {
        RawWindowHandle::Xcb(h) => isize::try_from(h.window.get()).ok(),
        _ => None,
    }
}

/// Only moves the window: a window manager puts a new one where it likes, a corner or the bottom of the screen. It listens
/// once it has mapped the window, which is waited for on a thread, at most [`MAPPED_IN`]. The size stays.
pub(crate) fn show(window: isize, at: Rect) {
    let Ok(window) = u32::try_from(window) else {
        return;
    };
    // Without the thread the window stays where it is, no more.
    let _ = std::thread::Builder::new()
        .name("drop-place".into())
        .spawn(move || {
            let _ = place(window, at);
        });
}

const MAPPED_IN: Duration = Duration::from_secs(2);
const LOOK_EVERY: Duration = Duration::from_millis(20);

fn place(window: u32, at: Rect) -> Result<(), Box<dyn Error>> {
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let to = (at.x.round() as i32, at.y.round() as i32);
    let end = Instant::now() + MAPPED_IN;
    let mut asked = 0;
    while Instant::now() < end && asked < 3 {
        // An error: the window is closed already.
        if conn.get_window_attributes(window)?.reply()?.map_state == MapState::VIEWABLE {
            let is = conn.translate_coordinates(window, root, 0, 0)?.reply()?;
            if (i32::from(is.dst_x), i32::from(is.dst_y)) == to {
                return Ok(());
            }
            let aux = ConfigureWindowAux::new().x(to.0).y(to.1);
            conn.configure_window(window, &aux)?.check()?;
            asked += 1;
            std::thread::sleep(LOOK_EVERY * 4);
        }
        std::thread::sleep(LOOK_EVERY);
    }
    Ok(())
}

/// Windows can't be hidden here ([`crate::HIDES`]): the app closes them.
pub(crate) fn hide(_: isize) {}

pub(crate) fn visible(_: isize) -> bool {
    true
}

pub(crate) fn pointer_area() -> Option<Rect> {
    if support() != Support::Key {
        return None;
    }
    area().ok().flatten()
}

fn area() -> Result<Option<Rect>, Box<dyn Error>> {
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    let p = conn.query_pointer(root)?.reply()?;
    let monitors: Vec<Rect> = (conn.randr_get_monitors(root, true)?.reply()?.monitors)
        .iter()
        .map(|m| Rect {
            x: m.x.into(),
            y: m.y.into(),
            w: m.width.into(),
            h: m.height.into(),
        })
        .collect();
    let Some(i) = screen_at(p.root_x.into(), p.root_y.into(), &monitors) else {
        return Ok(None);
    };
    // The panels are cut off, where the window manager says so: one rectangle for all monitors, per desktop.
    let name = conn.intern_atom(true, b"_NET_WORKAREA")?.reply()?.atom;
    let work = conn
        .get_property(false, root, name, AtomEnum::CARDINAL, 0, 4)?
        .reply()
        .ok()
        .and_then(|r| r.value32().map(|v| v.map(f64::from).collect::<Vec<_>>()));
    let work = match work.as_deref() {
        Some([x, y, w, h]) => monitors[i].common(&Rect {
            x: *x,
            y: *y,
            w: *w,
            h: *h,
        }),
        _ => None,
    };
    Ok(Some(work.unwrap_or(monitors[i])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_is_told_from_x11() {
        assert_eq!(session(true, true), Support::Wayland);
        assert_eq!(session(true, false), Support::Wayland);
        assert_eq!(session(false, true), Support::Key);
        assert_eq!(session(false, false), Support::Nothing);
    }
}
