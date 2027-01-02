//! The X11 screen and desk against a real server. CI runs them on Xvfb, one process for each test; on a desktop they would
//! type into it, so they are ignored.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use myxterm_keysym::{from_char, named};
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
const GREEN_BYTES: [u8; 3] = [0, 255, 0];
const GREY: [u8; 3] = [0x60; 3];

/// Whether any pixel of the picture is red.
fn any_red(p: &Picture) -> bool {
    let (w, h) = p.board.size();
    let all = Rect::new(0, 0, w, h);
    (0..h).any(|y| {
        let row = p.board.view().row(all, y).as_chunks::<4>().0;
        row.iter().any(|p| p[..3] == RED_BYTES)
    })
}

const ROLE: &str = "MYXTERM_TEST_ROLE";

/// Another program with one window, which has no background: what was over it stays on the screen until it draws.
struct Other {
    child: Child,
    to: ChildStdin,
    from: BufReader<std::process::ChildStdout>,
}

impl Other {
    fn start(program: &Path) -> Other {
        let mut child = Command::new(program)
            .args([
                "--exact",
                "plays_another_program",
                "--ignored",
                "--nocapture",
            ])
            .env(ROLE, "another")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let to = child.stdin.take().unwrap();
        let from = BufReader::new(child.stdout.take().unwrap());
        let mut o = Other { child, to, from };
        o.answer();
        o
    }

    fn answer(&mut self) {
        let mut line = String::new();
        while !line.contains("DONE") {
            line.clear();
            assert_ne!(self.from.read_line(&mut line).unwrap(), 0, "it ended");
        }
    }

    fn draws(&mut self) {
        writeln!(self.to, "draw").unwrap();
        self.answer();
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[ignore = "a role, started by others"]
fn plays_another_program() {
    if !std::env::var(ROLE).is_ok_and(|r| r == "another") {
        return;
    }
    let c = Client::new();
    let (w, gc) = (c.conn.generate_id().unwrap(), c.conn.generate_id().unwrap());
    let look = CreateWindowAux::new().override_redirect(1);
    let class = WindowClass::INPUT_OUTPUT;
    (c.conn
        .create_window(0, w, c.root, 20, 20, 400, 300, 0, class, 0, &look))
    .unwrap();
    let green = x11rb::protocol::xproto::CreateGCAux::new().foreground(0xff00);
    c.conn.create_gc(gc, w, &green).unwrap();
    c.conn.map_window(w).unwrap();
    let mut lines = std::io::stdin().lines();
    loop {
        let all = x11rb::protocol::xproto::Rectangle {
            x: 0,
            y: 0,
            width: 400,
            height: 300,
        };
        c.conn.poly_fill_rectangle(w, gc, &[all]).unwrap();
        c.conn.sync().unwrap();
        println!("\nDONE");
        if !matches!(lines.next(), Some(Ok(_))) {
            return;
        }
    }
}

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
    assert!(shows(&mut ours, &mut kept, (60, 70), [0; 3]));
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

/// Code review of 2 January 2027, M1: no compositor, and a program that is busy. Our window goes, its pixels don't.
#[test]
#[ignore = "needs an X server of its own (Xvfb)"]
fn xvfb_what_we_leave_behind_is_grey_until_somebody_draws() {
    let (c, m) = (Client::new(), first());
    let mut other = Other::start(&std::env::current_exe().unwrap());
    let (_, mut kept) = looks(&m, NOBODY);
    let seat = Seat::new(std::process::id());
    let mut ours = Screen::new(m.clone(), seat.clone());
    let (here, there) = ((60, 70), (260, 70));
    assert!(shows(&mut ours, &mut kept, here, GREEN_BYTES));
    // For longer than any fixed time: nothing of ours, and grey at the end.
    let stays = |ours: &mut Screen, kept: &mut Picture, what: &str| {
        let end = Instant::now() + Duration::from_secs(2);
        while Instant::now() < end {
            let _ = ours.next(Duration::from_millis(20), kept);
            assert!(!any_red(kept), "{what}");
        }
        let now = &kept
            .board
            .view()
            .row(Rect::new(here.0, here.1, 1, 1), here.1)[..3];
        assert_eq!(now, GREY, "{what}");
    };
    let clean = |other: &mut Other, ours: &mut Screen, kept: &mut Picture| {
        other.draws();
        assert!(shows(ours, kept, here, GREEN_BYTES));
        assert!(!any_red(kept));
    };
    let place = Rect::new(40, 50, 80, 60);

    let w = c.window(c.root, place);
    assert!(shows(&mut ours, &mut kept, here, GREY));
    c.conn.unmap_window(w).unwrap();
    c.conn.sync().unwrap();
    stays(&mut ours, &mut kept, "closed");
    // It is really there, or this test says nothing.
    let (mut all, mut seen) = looks(&m, NOBODY);
    assert!(shows(&mut all, &mut seen, here, RED_BYTES));
    drop(all);
    // Release review S1: nobody looked for a moment, or the server was asked anew.
    drop(ours);
    let mut ours = Screen::new(m.clone(), seat.clone());
    stays(&mut ours, &mut kept, "closed, and looked at anew");
    clean(&mut other, &mut ours, &mut kept);
    // Closed while nobody looked.
    c.conn.map_window(w).unwrap();
    c.conn.sync().unwrap();
    assert!(shows(&mut ours, &mut kept, here, GREY));
    drop(ours);
    c.conn.unmap_window(w).unwrap();
    c.conn.sync().unwrap();
    let mut ours = Screen::new(m.clone(), seat.clone());
    stays(&mut ours, &mut kept, "closed while nobody looked");
    clean(&mut other, &mut ours, &mut kept);

    c.conn.map_window(w).unwrap();
    c.conn.sync().unwrap();
    assert!(shows(&mut ours, &mut kept, here, GREY));
    let to = x11rb::protocol::xproto::ConfigureWindowAux::new().x(240);
    c.conn.configure_window(w, &to).unwrap();
    c.conn.sync().unwrap();
    stays(&mut ours, &mut kept, "moved");
    assert!(shows(&mut ours, &mut kept, there, GREY));
    // Drawn by the other one before the next look.
    other.draws();
    c.conn.destroy_window(w).unwrap();
    c.conn.sync().unwrap();
    other.draws();
    assert!(shows(&mut ours, &mut kept, there, GREEN_BYTES));
    assert!(shows(&mut ours, &mut kept, here, GREEN_BYTES));

    // Came and went between two looks, as a tooltip does.
    let w = c.window(c.root, place);
    c.conn.destroy_window(w).unwrap();
    c.conn.sync().unwrap();
    stays(&mut ours, &mut kept, "between two looks");
    clean(&mut other, &mut ours, &mut kept);
}

/// The same code review, S6: another MyXterm is ours before anybody tells of it.
#[test]
#[ignore = "needs an X server of its own (Xvfb)"]
fn xvfb_another_myxterm_is_grey_at_once() {
    let m = first();
    let dir = std::env::temp_dir().join(format!("myxterm-second-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("myxterm");
    std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
    let (mut screen, mut p) = looks(&m, NOBODY);
    assert!(shows(&mut screen, &mut p, (60, 70), [0; 3]));
    let mut other = Other::start(&program);
    other.draws();
    let _ = screen.next(Duration::ZERO, &mut p);
    assert_eq!(p.board.view().row(Rect::new(60, 70, 1, 1), 70)[..3], GREY);
    let mut hand = Rules::new(XDesk::new(Seat::new(NOBODY)), m);
    assert_eq!(hand.pointer(60, 70, 1), Hit::Ours);
    drop(other);
    let _ = std::fs::remove_dir_all(dir);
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
    // The server keeps Ctrl, Alt and F1 to itself. As a key with nothing but its name it would come to the window.
    let all = (c.conn.get_keyboard_mapping(8, 248).unwrap().reply()).unwrap();
    let each = usize::from(all.keysyms_per_keycode);
    let at = (all.keysyms.chunks(each)).position(|k| k[0] == named::F1);
    let key = 8 + u8::try_from(at.expect("F1")).unwrap();
    (c.conn.change_keyboard_mapping(1, key, 1, &[named::F1])).unwrap();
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
    // Never to a text console, and the key alone as ever.
    let (ctrl, alt) = (named::CONTROL_L, named::ALT_L);
    let (f1, f2) = (named::F1, named::F1 + 1);
    for (sym, down) in [
        (ctrl, true),
        (alt, true),
        (f1, true),
        (f1, false),
        (alt, false),
        (ctrl, false),
        (f2, true),
        (f2, false),
    ] {
        assert_eq!(hand.key(sym, down), Hit::Done);
    }
    assert_eq!(typed(&c, 3), [ctrl, alt, f2]);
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

/// The same code review, M3: when the root window has the keyboard, the window under the pointer gets the keys.
#[test]
#[ignore = "needs an X server of its own (Xvfb)"]
fn xvfb_keys_for_the_window_under_the_pointer() {
    let (c, m) = (Client::new(), first());
    let w = c.window(c.root, Rect::new(0, 0, 200, 200));
    c.conn
        .set_input_focus(InputFocus::PARENT, c.root, CURRENT_TIME)
        .unwrap();
    let point = |x: i16| {
        (c.conn.warp_pointer(x11rb::NONE, c.root, 0, 0, 0, 0, x, 50)).unwrap();
        c.conn.sync().unwrap();
    };
    point(50);
    let a = from_char('a').unwrap();
    // The server does so, or this test says nothing.
    let me = std::process::id();
    let mut free = Rules::new(XDesk::new(Seat::new(NOBODY)), m.clone());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(free.key(a, true), Hit::Done);
    assert_eq!(free.key(a, false), Hit::Done);
    assert_eq!(typed(&c, 1), [a]);

    let mut hand = Rules::new(XDesk::new(Seat::new(me)), m);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(hand.key(a, true), Hit::Ours);
    // Beside it nothing of ours gets them.
    point(400);
    assert_eq!(hand.key(a, true), Hit::Done);
    assert_eq!(hand.key(a, false), Hit::Done);
    c.conn.destroy_window(w).unwrap();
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
    // Release review S2: shown and gone between two looks. The desktop may still let it fade.
    let short = c.window(c.root, Rect::new(300, 200, 10, 10));
    c.conn.destroy_window(short).unwrap();
    c.conn.sync().unwrap();
    let _ = ours.next(Duration::ZERO, &mut p);
    assert_eq!(
        p.board.view().row(Rect::new(600, 500, 1, 1), 500)[..3],
        GREY
    );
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
