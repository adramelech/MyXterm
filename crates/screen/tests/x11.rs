//! The X11 screen and desk against a real server. CI runs them on Xvfb, one process for each test; on a desktop they would
//! type into it, so they are ignored.
#![cfg(target_os = "linux")]

use std::time::{Duration, Instant};

use myxterm_keysym::from_char;
use myxterm_picture::Rect;
use myxterm_screen::input::Rules;
use myxterm_screen::x11::{Screen, Seat, XDesk, check, monitors};
use myxterm_screen::{Away, Hand, Hit, Monitor, Picture, Source};
use x11rb::CURRENT_TIME;
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, GrabMode, InputFocus, PropMode,
    Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const RED: u32 = 0xff_0000;
/// A process that has no window here.
const NOBODY: u32 = 1;

struct Client {
    conn: RustConnection,
    root: Window,
}

impl Client {
    fn new() -> Client {
        let (conn, screen) = x11rb::connect(None).expect("an X server");
        let root = conn.setup().roots[screen].root;
        Client { conn, root }
    }

    /// A red window.
    fn window(&self, inside: Window, r: Rect) -> Window {
        let w = self.conn.generate_id().unwrap();
        let look = CreateWindowAux::new()
            .background_pixel(RED)
            .override_redirect(1)
            .event_mask(EventMask::KEY_PRESS | EventMask::BUTTON_PRESS);
        let (x, y) = (r.x as i16, r.y as i16);
        let class = WindowClass::INPUT_OUTPUT;
        self.conn
            .create_window(0, w, inside, x, y, r.width, r.height, 0, class, 0, &look)
            .unwrap()
            .check()
            .unwrap();
        self.conn.map_window(w).unwrap().check().unwrap();
        self.conn.sync().unwrap();
        w
    }
}

fn first() -> Monitor {
    assert_eq!(check(), Ok(()));
    let all = monitors();
    all.into_iter().find(|m| m.first).expect("a monitor")
}

/// Looks until the pixel at a place is this one (blue, green, red).
fn shows(screen: &mut Screen, p: &mut Picture, (x, y): (u16, u16), colour: [u8; 3]) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        let _ = screen.next(Duration::from_millis(50), p);
        if p.board.view().row(Rect::new(x, y, 1, 1), y)[..3] == colour {
            return true;
        }
    }
    false
}

fn looks(m: &Monitor, app: u32) -> (Screen, Picture) {
    let picture = Picture::new(m.width, m.height).expect("size");
    (Screen::new(m.clone(), Seat::new(app)), picture)
}

const RED_BYTES: [u8; 3] = [0, 0, 255];
const GREY: [u8; 3] = [0x60; 3];

#[test]
#[ignore = "needs an X server of its own (Xvfb)"]
fn xvfb_our_windows_are_grey() {
    let (c, m) = (Client::new(), first());
    let (mut all, mut seen) = looks(&m, NOBODY);
    let (mut ours, mut kept) = looks(&m, std::process::id());
    // Two levels down, as in the frames of a window manager.
    let frame = c.window(c.root, Rect::new(40, 40, 120, 100));
    let w = c.window(frame, Rect::new(10, 20, 100, 60));
    assert!(shows(&mut all, &mut seen, (60, 70), RED_BYTES));
    assert!(shows(&mut ours, &mut kept, (60, 70), GREY));
    // It moves: grey goes with it, and what was there before comes back.
    let to = x11rb::protocol::xproto::ConfigureWindowAux::new()
        .x(200)
        .y(200);
    c.conn.configure_window(frame, &to).unwrap();
    c.conn.sync().unwrap();
    assert!(shows(&mut all, &mut seen, (220, 230), RED_BYTES));
    assert!(shows(&mut ours, &mut kept, (220, 230), GREY));
    assert!(!shows(&mut ours, &mut kept, (60, 70), GREY));
    // Never for a moment: a hundred new windows, and each picture looked at.
    for i in 0..100u16 {
        let n = c.window(c.root, Rect::new(i * 2, 300, 20, 20));
        let _ = ours.next(Duration::ZERO, &mut kept);
        let row = kept.board.view().row(Rect::new(0, 310, 300, 1), 310);
        assert!(
            !row.as_chunks::<4>().0.iter().any(|p| p[..3] == RED_BYTES),
            "{i}"
        );
        c.conn.destroy_window(n).unwrap();
    }
    c.conn.destroy_window(w).unwrap();
}

fn typed(c: &Client, until: usize) -> Vec<u32> {
    let end = Instant::now() + Duration::from_secs(5);
    let mut all = Vec::new();
    while all.len() < until && Instant::now() < end {
        match c.conn.poll_for_event().unwrap() {
            Some(Event::KeyPress(k)) => {
                let map = c.conn.get_keyboard_mapping(k.detail, 1).unwrap();
                let shift = usize::from(u16::from(k.state) & 1);
                all.push(map.reply().unwrap().keysyms[shift]);
            }
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    all
}

#[test]
#[ignore = "needs an X server of its own (Xvfb)"]
fn xvfb_keys_go_to_others_and_never_to_us() {
    let (c, m) = (Client::new(), first());
    let w = c.window(c.root, Rect::new(0, 0, 200, 200));
    (c.conn.set_input_focus(InputFocus::PARENT, w, CURRENT_TIME)).unwrap();
    c.conn.sync().unwrap();
    let me = std::process::id();
    let mut hand = Rules::new(XDesk::only_into(me, Seat::new(NOBODY)), m.clone());
    std::thread::sleep(Duration::from_millis(300));
    let text = ['a', 'é', '€', 'ж', '5'];
    for ch in text {
        let sym = from_char(ch).unwrap();
        assert_eq!(hand.key(sym, true), Hit::Done, "{ch}");
        assert_eq!(hand.key(sym, false), Hit::Done, "{ch}");
    }
    assert_eq!(typed(&c, text.len()), text.map(|ch| from_char(ch).unwrap()));
    assert_eq!(hand.pointer(50, 60, 0), Hit::Done);
    let at = c.conn.query_pointer(c.root).unwrap().reply().unwrap();
    let at = (i32::from(at.root_x) - m.x, i32::from(at.root_y) - m.y);
    assert_eq!(at, (50, 60));
    assert_eq!(hand.pointer(50, 60, 1), Hit::Done);
    drop(hand);
    // Nothing stays down.
    let state = c.conn.query_pointer(c.root).unwrap().reply().unwrap().mask;
    assert_eq!(u16::from(state) & 0x1f00, 0);

    let mut hand = Rules::new(XDesk::new(Seat::new(me)), m);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(hand.key(from_char('a').unwrap(), true), Hit::Ours);
    assert_eq!(hand.pointer(50, 60, 1), Hit::Ours);
}

#[test]
#[ignore = "needs an X server of its own (Xvfb)"]
fn xvfb_a_lock_screen_is_no_picture() {
    let (c, m) = (Client::new(), first());
    let (mut screen, mut p) = looks(&m, NOBODY);
    assert!(screen.next(Duration::ZERO, &mut p).is_ok());
    let whole = Rect::new(m.x as u16, m.y as u16, m.width, m.height);
    let w = c.window(c.root, whole);
    let mode = GrabMode::ASYNC;
    let held = c.conn.grab_keyboard(false, w, CURRENT_TIME, mode, mode);
    held.unwrap().reply().unwrap();
    for _ in 0..3 {
        let now = screen.next(Duration::ZERO, &mut p).err();
        assert_eq!(now, Some(Away::Locked));
    }
    c.conn.ungrab_keyboard(CURRENT_TIME).unwrap();
    c.conn.destroy_window(w).unwrap();
    c.conn.sync().unwrap();
    assert!(screen.next(Duration::ZERO, &mut p).is_ok());
}

/// A desktop with a compositor holds the keyboard while it shows small copies of windows, ours among them.
#[test]
#[ignore = "needs an X server of its own (Xvfb)"]
fn xvfb_no_picture_while_the_desktop_shows_copies() {
    let (c, m) = (Client::new(), first());
    let atom = |n: &str| {
        (c.conn
            .intern_atom(false, n.as_bytes())
            .unwrap()
            .reply()
            .unwrap())
        .atom
    };
    let w = c.window(c.root, Rect::new(40, 40, 100, 100));
    let compositor = atom("_NET_WM_CM_S0");
    (c.conn.set_selection_owner(w, compositor, CURRENT_TIME)).unwrap();
    c.conn.sync().unwrap();
    let (mut ours, mut p) = looks(&m, std::process::id());
    let free = (600, 500);
    assert!(shows(&mut ours, &mut p, free, [0; 3]));
    let hold = || {
        let mode = GrabMode::ASYNC;
        let held = c
            .conn
            .grab_keyboard(false, c.root, CURRENT_TIME, mode, mode);
        held.unwrap().reply().unwrap();
    };
    hold();
    c.window(c.root, Rect::new(300, 300, 10, 10));
    assert!(shows(&mut ours, &mut p, free, GREY));
    // And it stays so.
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end {
        let _ = ours.next(Duration::from_millis(20), &mut p);
        assert_eq!(
            p.board.view().row(Rect::new(600, 500, 1, 1), 500)[..3],
            GREY
        );
    }
    // A menu of a program has the keyboard as well.
    let menu = c.window(c.root, Rect::new(400, 40, 50, 50));
    let (kind, is) = (
        atom("_NET_WM_WINDOW_TYPE"),
        atom("_NET_WM_WINDOW_TYPE_POPUP_MENU"),
    );
    let replace = PropMode::REPLACE;
    (c.conn
        .change_property32(replace, menu, kind, AtomEnum::ATOM, &[is]))
    .unwrap();
    c.conn.sync().unwrap();
    assert!(shows(&mut ours, &mut p, free, [0; 3]));
    // Nobody looks at copies without a window of ours.
    let (mut all, mut seen) = looks(&m, NOBODY);
    c.conn.destroy_window(menu).unwrap();
    c.conn.sync().unwrap();
    assert!(shows(&mut all, &mut seen, free, [0; 3]));
    c.conn.ungrab_keyboard(CURRENT_TIME).unwrap();
    c.conn.sync().unwrap();
}
