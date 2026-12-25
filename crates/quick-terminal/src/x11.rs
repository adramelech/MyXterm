//! Linux: a passive grab of the key on an X11 connection of its own, with a thread that waits for it. No `unsafe`. Not
//! verified by hand. Under Wayland nothing here runs ([`Support::Wayland`]).

use crate::{Chord, Fault, Held, OnPress, Rect, Support, codes, screen_at};
use raw_window_handle::RawWindowHandle;
use std::error::Error;
use std::sync::Arc;
use std::thread::JoinHandle;
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, GrabMode,
    ModMask, WindowClass,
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

/// No [`crate::show`] and [`crate::hide`] here ([`crate::HIDES`]).
pub(crate) fn handle(_: RawWindowHandle) -> Option<isize> {
    None
}

pub(crate) fn show(_: isize, _: Rect) {}

pub(crate) fn hide(_: isize) {}

pub(crate) fn visible(_: isize) -> bool {
    false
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
