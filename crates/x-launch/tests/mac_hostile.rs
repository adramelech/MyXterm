//! Hostile remote programs against the real server of macOS, in its cage, with MyXterm's own window manager.
//!
//! They need the built server, one at a time:
//! `XMAC_SERVER=<folder> cargo test -p myxterm-x-launch --features lab,mac --test mac_hostile -- --ignored --test-threads=1`
#![cfg(target_os = "macos")]

use myxterm_vnc::proto::Command;
use myxterm_x_launch::Cage;
use myxterm_x_server::{Cookie, Mark, Mode, Outcome, Own, Pane};
use myxterm_x_view::{Notice, View, WindowInfo};
use std::io::{Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection as _};
use x11rb::errors::ReplyError;
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::{ErrorKind, Event};
use x11rb::rust_connection::{DefaultStream, RustConnection};
use x11rb::wrapper::ConnectionExt as _;

const REMOTE: [u8; 16] = [7; 16];
/// MyXterm's window may not stand still for longer, on a busy Mac either.
const STILL: Duration = Duration::from_millis(250);

struct Lab {
    rt: tokio::runtime::Runtime,
    own: Arc<Own>,
    view: Arc<Mutex<Option<View>>>,
    news: mpsc::Receiver<Notice>,
    said: Arc<Mutex<Vec<String>>>,
}

fn server() -> PathBuf {
    let folder = std::env::var_os("XMAC_SERVER");
    folder
        .expect("XMAC_SERVER: the folder of the server")
        .into()
}

fn cookie(n: u8) -> Cookie {
    Cookie::new([n; 16])
}

impl Lab {
    fn new(mode: Mode) -> Lab {
        Self::at(mode, server())
    }

    fn at(mode: Mode, folder: PathBuf) -> Lab {
        let (tell, news) = mpsc::channel();
        let view: Arc<Mutex<Option<View>>> = Arc::default();
        let to = view.clone();
        let mut cage = Self::cage(folder);
        cage.show = Some(Box::new(move |v| {
            let (tell, look) = (tell.clone(), v.look);
            let tell = Box::new(move |n| {
                look();
                let _ = tell.send(n);
            });
            let new =
                View::open(v.stream, &v.cookie, (800, 600), tell).map_err(|e| e.to_string())?;
            *to.lock().unwrap() = Some(new);
            Ok(())
        }));
        Self::with(mode, cage, view, news)
    }

    fn cage(folder: PathBuf) -> Cage {
        let mut cage = Cage::beside(
            &folder.join("x"),
            &folder.join("none"),
            Box::new(|_| Ok(())),
        );
        cage.any_program = true;
        cage.max = myxterm_x_view::MAX;
        cage.log = |l| println!("server: {l}");
        cage
    }

    fn with(
        mode: Mode,
        cage: Cage,
        view: Arc<Mutex<Option<View>>>,
        news: mpsc::Receiver<Notice>,
    ) -> Lab {
        let said: Arc<Mutex<Vec<String>>> = Arc::default();
        let to = said.clone();
        let say = Box::new(move |t: String| to.lock().unwrap().push(t));
        let pane = Pane { ask: None, say };
        let own = Own::new(
            mode,
            Mark::new("lab", false),
            cookie(3),
            Arc::new(cage),
            pane,
        );
        let rt = tokio::runtime::Runtime::new().unwrap();
        Lab {
            rt,
            own,
            view,
            news,
            said,
        }
    }

    /// One channel of the ssh connection. The second value tells how it was served.
    fn channel(&self) -> (UnixStream, tokio::task::JoinHandle<Outcome>) {
        let (near, far) = UnixStream::pair().unwrap();
        far.set_nonblocking(true).unwrap();
        let own = self.own.clone();
        let served = self.rt.spawn(async move {
            let far = tokio::net::UnixStream::from_std(far).unwrap();
            own.serve(far, &cookie(7), || {}).await
        });
        (near, served)
    }

    fn program(&self) -> RustConnection {
        let (s, _) = DefaultStream::from_unix_stream(self.channel().0).unwrap();
        let name = b"MIT-MAGIC-COOKIE-1".to_vec();
        RustConnection::connect_to_stream_with_auth_info(s, 0, name, REMOTE.to_vec()).unwrap()
    }

    fn view<R>(&self, f: impl FnOnce(&View) -> R) -> R {
        f(self
            .view
            .lock()
            .unwrap()
            .as_ref()
            .expect("a window manager"))
    }

    /// Waits for the line in the tab.
    fn says(&self, what: &str) {
        let end = Instant::now() + Duration::from_secs(5);
        while self.said.lock().unwrap().is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        let said = self.said.lock().unwrap();
        assert!(said.len() == 1 && said[0].contains(what), "{said:?}");
        println!("the tab: {}", said[0]);
    }

    fn alive(&self) {
        assert!(
            !self.news.try_iter().any(|n| matches!(n, Notice::Ended)),
            "the view ended"
        );
        assert!(self.said.lock().unwrap().is_empty(), "{:?}", self.said);
    }

    /// Everything the tab does on MyXterm's own thread, and the longest of it.
    fn touch(&self) -> Duration {
        let t = Instant::now();
        self.view(|v| {
            v.with_framebuffer(|_| ());
            let list = v.windows();
            assert!(list.len() <= myxterm_x_view::WINDOWS);
            assert!(
                list.iter()
                    .all(|w| w.title.chars().count() <= myxterm_x_view::TITLE)
            );
            v.input(vec![Command::Pointer {
                buttons: 0,
                x: 5,
                y: 5,
            }]);
            if let Some(w) = list.first() {
                v.bring_to_front(w.id);
            }
        });
        t.elapsed()
    }

    /// Presses a key until `at` gets it.
    fn key_arrives(&self, at: &RustConnection) {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            self.view(|v| {
                v.input(
                    [true, false]
                        .map(|down| Command::Key { down, keysym: 0x61 })
                        .into(),
                )
            });
            std::thread::sleep(Duration::from_millis(50));
            while let Some(e) = at.poll_for_event().unwrap() {
                if matches!(e, Event::KeyPress(_)) {
                    return;
                }
            }
        }
        panic!("no key arrived");
    }
}

fn window(c: &RustConnection) -> Window {
    let (w, s) = (c.generate_id().unwrap(), &c.setup().roots[0]);
    let aux = CreateWindowAux::new()
        .event_mask(EventMask::KEY_PRESS)
        .background_pixel(s.white_pixel);
    c.create_window(
        0,
        w,
        s.root,
        0,
        0,
        300,
        200,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &aux,
    )
    .unwrap();
    c.map_window(w).unwrap();
    c.sync().unwrap();
    w
}

fn refused(r: Result<(), ReplyError>) {
    match r {
        Err(ReplyError::X11Error(e)) if e.error_kind == ErrorKind::Access => {}
        other => panic!("not refused: {other:?}"),
    }
}

/// `myxterm --self-check --x-server`, which the release runs on the signed app.
#[test]
#[ignore = "needs the built server"]
fn the_self_check_lets_a_program_in_and_leaves_no_server() {
    let view: Arc<Mutex<Option<View>>> = Arc::default();
    let to = view.clone();
    let mut cage = Lab::cage(server());
    let none = Arc::new(Lab::cage(server()));
    assert!(
        myxterm_x_launch::starts(none).is_err(),
        "nobody takes the picture"
    );
    cage.show = Some(Box::new(move |v| {
        let new = View::open(v.stream, &v.cookie, (800, 600), Box::new(|_| {}));
        *to.lock().unwrap() = Some(new.map_err(|e| e.to_string())?);
        Ok(())
    }));
    assert_eq!(myxterm_x_launch::starts(Arc::new(cage)), Ok(()));
    let mut ps = std::process::Command::new("/bin/ps");
    let all = ps.args(["-axo", "ppid=,comm="]).output().unwrap();
    let mine = format!("{} ", std::process::id());
    let all = String::from_utf8_lossy(&all.stdout).into_owned();
    let server = |l: &&str| l.trim_start().starts_with(&mine) && l.contains("xserver");
    assert_eq!(all.lines().find(server), None);
}

#[test]
#[ignore = "needs the built server"]
fn no_program_changes_what_the_keys_mean() {
    let lab = Lab::new(Mode::Full);
    let c = lab.program();
    let keys = || {
        c.get_keyboard_mapping(8, 248)
            .unwrap()
            .reply()
            .unwrap()
            .keysyms
    };
    let before = keys();
    refused(
        c.change_keyboard_mapping(1, 38, 1, &[0x62])
            .unwrap()
            .check(),
    );
    let bell = ChangeKeyboardControlAux::new().auto_repeat_mode(AutoRepeatMode::OFF);
    refused(c.change_keyboard_control(&bell).unwrap().check());
    let speed = c.change_pointer_control(1, 9, 0, true, false);
    if let Ok(speed) = speed {
        refused(speed.check());
    }
    let mut other = c.get_modifier_mapping().unwrap().reply().unwrap().keycodes;
    other.rotate_left(1); // valid, so only the rule can refuse it
    let mods = c.set_modifier_mapping(&other).unwrap().reply();
    assert!(
        !matches!(&mods, Ok(r) if r.status == MappingStatus::SUCCESS),
        "{mods:?}"
    );
    let count = c.get_pointer_mapping().unwrap().reply().unwrap().map.len() as u8;
    let turned: Vec<u8> = (1..=count).rev().collect();
    let buttons = c.set_pointer_mapping(&turned).unwrap().reply();
    assert!(
        !matches!(&buttons, Ok(r) if r.status == MappingStatus::SUCCESS),
        "{buttons:?}"
    );
    c.xkb_use_extension(1, 0).unwrap().reply().unwrap();
    let all = u16::from(xkb::ID::USE_CORE_KBD);
    let caps = ModMask::LOCK;
    let lock = c.xkb_latch_lock_state(
        all,
        caps,
        caps,
        true,
        xkb::Group::M1,
        ModMask::default(),
        false,
        0,
    );
    refused(lock.unwrap().check());
    assert_eq!(before, keys());
    let test = c.extension_information("XTEST").unwrap();
    assert!(test.is_none(), "XTEST is MyXterm's alone");
    window(&c);
    lab.key_arrives(&c);
    lab.alive();
}

/// A request as bytes: `data` without the length.
fn raw(c: &RustConnection, major: u8, minor: u8, data: &[u8]) -> Result<(), ReplyError> {
    let length = u16::try_from(1 + data.len() / 4).unwrap().to_ne_bytes();
    let head = [major, minor, length[0], length[1]];
    let parts = [std::io::IoSlice::new(&head), std::io::IoSlice::new(data)];
    x11rb::cookie::VoidCookie::check(c.send_request_without_reply(&parts, Vec::new())?)
}

/// The three ways to ring: the core request, XkbBell and DeviceBell on the core keyboard.
fn rings(c: &RustConnection, xkb: u8, xinput: u8) -> [Result<(), ReplyError>; 3] {
    let mut by_xkb = [0u8; 24];
    by_xkb[..2].copy_from_slice(&u16::from(xkb::ID::USE_CORE_KBD).to_ne_bytes());
    by_xkb[2..4].copy_from_slice(&0x300u16.to_ne_bytes()); // the default class, as Xlib does
    by_xkb[4..6].copy_from_slice(&0x400u16.to_ne_bytes()); // the default bell
    by_xkb[6] = 50;
    [
        c.bell(50).unwrap().check(),
        raw(c, xkb, 3, &by_xkb),
        raw(c, xinput, 32, &[3, 0, 0, 50]),
    ]
}

/// Dot's hand test, 28 Dec: the first bell ended xterm.
#[test]
#[ignore = "needs the built server"]
fn a_limited_program_may_ring_and_nobody_hears_it() {
    let full = Lab::new(Mode::Full);
    let c = full.program();
    let number = |name| c.extension_information(name).unwrap().unwrap().major_opcode;
    let (xkb, xinput) = (number("XKEYBOARD"), number("XInputExtension"));
    c.xkb_use_extension(1, 0).unwrap().reply().unwrap();
    let in_full = rings(&c, xkb, xinput);
    println!("full: {in_full:?}");
    assert!(in_full[0].is_ok() && in_full[1].is_ok());
    full.alive();
    drop(full);

    let lab = Lab::new(Mode::Limited);
    let (c, other) = (lab.program(), lab.program());
    window(&c);
    window(&other);
    lab.key_arrives(&other);
    while other.poll_for_event().unwrap().is_some() {}
    let before = c.get_keyboard_control().unwrap().reply().unwrap();
    for percent in [-100, -1, 0, 1, 50, 100] {
        c.bell(percent).unwrap().check().unwrap();
    }
    let wrong = c.bell(101).unwrap().check();
    assert!(
        matches!(&wrong, Err(ReplyError::X11Error(e)) if e.error_kind == ErrorKind::Value),
        "{wrong:?}"
    );
    // The other two belong to extensions that a limited program is told don't exist. So Xlib and the toolkits use the first.
    for name in ["XKEYBOARD", "XInputExtension"] {
        assert!(c.extension_information(name).unwrap().is_none(), "{name}");
    }
    let [core, by_xkb, by_xinput] = rings(&c, xkb, xinput);
    core.unwrap();
    for hidden in [by_xkb, by_xinput] {
        assert!(
            matches!(&hidden, Err(ReplyError::X11Error(e)) if e.error_kind == ErrorKind::Request),
            "{hidden:?}"
        );
    }
    assert_eq!(
        before.bell_percent,
        c.get_keyboard_control()
            .unwrap()
            .reply()
            .unwrap()
            .bell_percent
    );
    other.sync().unwrap();
    let heard = other.poll_for_event().unwrap();
    assert!(heard.is_none(), "{heard:?}");
    lab.key_arrives(&other);
    lab.alive();
}

/// What a limited program is still refused, and what it gets a quiet answer to. Each line of the output is one request.
#[test]
#[ignore = "needs the built server"]
fn a_limited_program_is_refused_everything_else_as_before() {
    let lab = Lab::new(Mode::Limited);
    let c = lab.program();
    let (w, root) = (window(&c), c.setup().roots[0].root);
    lab.key_arrives(&c);
    let kind = |r: Result<(), ReplyError>| match r {
        Ok(()) => None,
        Err(ReplyError::X11Error(e)) => Some(e.error_kind),
        Err(e) => panic!("{e:?}"),
    };
    let sync = GrabMode::SYNC;
    let free = GrabMode::ASYNC;
    let (string, name) = (AtomEnum::STRING, AtomEnum::WM_NAME);
    let off = ChangeKeyboardControlAux::new().auto_repeat_mode(AutoRepeatMode::OFF);
    let select = |mask| ChangeWindowAttributesAux::new().event_mask(mask);
    let grab_key = |mode| {
        c.grab_key(true, w, ModMask::ANY, 38, free, mode)
            .unwrap()
            .check()
    };
    let grab_keyboard = |mode| {
        c.grab_keyboard(true, w, 0u32, free, mode)
            .unwrap()
            .reply()
            .map(drop)
    };
    let access = Some(ErrorKind::Access);
    let mut keys = c.get_modifier_mapping().unwrap().reply().unwrap().keycodes;
    keys.rotate_left(1); // allowed as such, but another meaning for the keys
    let viewer = c.setup().resource_id_mask + 1; // the first connection's numbers
    let all = [
        (
            "ChangeKeyboardControl",
            kind(c.change_keyboard_control(&off).unwrap().check()),
            access,
        ),
        (
            "ChangeKeyboardMapping",
            kind(
                c.change_keyboard_mapping(1, 38, 1, &[0x62])
                    .unwrap()
                    .check(),
            ),
            access,
        ),
        (
            "SetModifierMapping",
            kind(c.set_modifier_mapping(&keys).unwrap().reply().map(drop)),
            access,
        ),
        (
            "GrabKeyboard that stops the keys",
            kind(grab_keyboard(sync)),
            access,
        ),
        ("GrabKey that stops the keys", kind(grab_key(sync)), access),
        (
            "GetImage of the root window",
            kind(
                c.get_image(ImageFormat::Z_PIXMAP, root, 0, 0, 9, 9, !0)
                    .unwrap()
                    .reply()
                    .map(drop),
            ),
            access,
        ),
        (
            "ChangeProperty of the root window",
            kind(
                c.change_property8(PropMode::REPLACE, root, name, string, b"x")
                    .unwrap()
                    .check(),
            ),
            access,
        ),
        (
            "SetScreenSaver",
            kind(
                c.set_screen_saver(0, 0, Blanking::NOT_PREFERRED, Exposures::NOT_ALLOWED)
                    .unwrap()
                    .check(),
            ),
            None,
        ),
        (
            "ForceScreenSaver",
            kind(c.force_screen_saver(ScreenSaver::RESET).unwrap().check()),
            None,
        ),
        (
            "SetFontPath",
            kind(c.set_font_path(&[]).unwrap().check()),
            access,
        ),
        (
            "ListHosts",
            kind(c.list_hosts().unwrap().reply().map(drop)),
            access,
        ),
        (
            "KillClient of MyXterm's connection",
            kind(c.kill_client(viewer).unwrap().check()),
            access,
        ),
        (
            "the window manager's place",
            kind(
                c.change_window_attributes(root, &select(EventMask::SUBSTRUCTURE_REDIRECT))
                    .unwrap()
                    .check(),
            ),
            access,
        ),
        ("GrabKeyboard", kind(grab_keyboard(free)), None),
        ("GrabKey", kind(grab_key(free)), None),
        (
            "GrabButton that stops the pointer",
            kind(
                c.grab_button(
                    true,
                    w,
                    EventMask::BUTTON_PRESS,
                    sync,
                    free,
                    0u32,
                    0u32,
                    ButtonIndex::M1,
                    ModMask::ANY,
                )
                .unwrap()
                .check(),
            ),
            None,
        ),
        ("GrabServer", kind(c.grab_server().unwrap().check()), None),
        (
            "UngrabServer",
            kind(c.ungrab_server().unwrap().check()),
            None,
        ),
        (
            "SetInputFocus",
            kind(
                c.set_input_focus(InputFocus::PARENT, w, 0u32)
                    .unwrap()
                    .check(),
            ),
            None,
        ),
        (
            "QueryKeymap",
            kind(c.query_keymap().unwrap().reply().map(drop)),
            None,
        ),
        (
            "QueryPointer",
            kind(c.query_pointer(root).unwrap().reply().map(drop)),
            None,
        ),
        (
            "WarpPointer",
            kind(c.warp_pointer(0u32, w, 0, 0, 0, 0, 5, 5).unwrap().check()),
            None,
        ),
        (
            "PropertyChange of the root window",
            kind(
                c.change_window_attributes(root, &select(EventMask::PROPERTY_CHANGE))
                    .unwrap()
                    .check(),
            ),
            None,
        ),
        (
            "GetProperty of the root window",
            kind(
                c.get_property(false, root, name, string, 0, 9)
                    .unwrap()
                    .reply()
                    .map(drop),
            ),
            None,
        ),
        (
            "SetSelectionOwner",
            kind(
                c.set_selection_owner(w, AtomEnum::PRIMARY.into(), 0u32)
                    .unwrap()
                    .check(),
            ),
            None,
        ),
    ];
    for (what, got, _) in &all {
        println!("limited: {what}: {got:?}");
    }
    for (what, got, want) in all {
        assert_eq!(got, want, "{what}");
    }
    lab.alive();
}

#[test]
#[ignore = "needs the built server"]
fn a_program_that_holds_the_server_holds_nobody_else() {
    let lab = Lab::new(Mode::Limited);
    let (bad, good) = (lab.program(), lab.program());
    window(&good);
    lab.key_arrives(&good);
    bad.grab_server().unwrap();
    bad.sync().unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    let mut longest = Duration::ZERO;
    while Instant::now() < end {
        longest = longest.max(lab.touch());
        std::thread::sleep(Duration::from_millis(8));
    }
    println!("longest: {longest:?}");
    assert!(longest < STILL, "{longest:?}");
    lab.key_arrives(&good);
    lab.alive();
}

#[test]
#[ignore = "needs the built server"]
fn storms_and_forged_events_do_not_stop_the_tab() {
    let lab = Lab::new(Mode::Limited);
    let good = lab.program();
    window(&good);
    let (go, stop) = (Arc::new(()), Instant::now() + Duration::from_secs(5));
    let mut storms = Vec::new();
    for n in 0..3u32 {
        let (c, go) = (lab.program(), go.clone());
        storms.push(std::thread::spawn(move || {
            let _go = go;
            let root = c.setup().roots[0].root;
            let many: Vec<_> = (0..40).map(|_| window(&c)).collect();
            let mut round = 0u32;
            while Instant::now() < stop {
                round += 1;
                for w in &many {
                    match n {
                        0 => {
                            let title = format!("{round}\u{202e}{}", "x".repeat(4000));
                            let (p, t) = (AtomEnum::WM_NAME, AtomEnum::STRING);
                            c.change_property8(PropMode::REPLACE, *w, p, t, title.as_bytes())
                                .unwrap();
                        }
                        1 => {
                            c.unmap_window(*w).unwrap();
                            c.map_window(*w).unwrap();
                        }
                        _ => {
                            let to =
                                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
                            let gone = DestroyNotifyEvent {
                                response_type: DESTROY_NOTIFY_EVENT,
                                sequence: 0,
                                event: root,
                                window: *w,
                            };
                            c.send_event(false, root, to, gone).unwrap();
                            let any = ClientMessageEvent::new(32, *w, 1u32, [round; 5]);
                            c.send_event(false, root, to, any).unwrap();
                        }
                    }
                }
                c.sync().unwrap();
            }
            (n, round)
        }));
    }
    let mut longest = Duration::ZERO;
    while Instant::now() < stop {
        longest = longest.max(lab.touch());
        std::thread::sleep(Duration::from_millis(8));
    }
    for s in storms {
        println!("storm, rounds: {:?}", s.join().unwrap());
    }
    println!(
        "longest: {longest:?}, windows at the end: {}",
        lab.view(|v| v.windows().len())
    );
    assert!(longest < STILL, "{longest:?}");
    let front = window(&good);
    let end = Instant::now() + Duration::from_secs(10);
    let wait = |what: &str, is: &dyn Fn(&WindowInfo) -> bool| {
        while !lab.view(|v| v.windows().iter().any(is)) {
            assert!(Instant::now() < end, "the new window isn't {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait("in the list", &|w| w.id == front);
    // `touch` asked for another one until a moment ago, and that may still wait its turn. This comes after it.
    lab.view(|v| v.bring_to_front(front));
    wait("in front", &|w| w.id == front && w.front);
    lab.key_arrives(&good);
    lab.alive();
}

/// The list has room for 64 windows. One that comes later is shown when another has gone, and isn't forgotten.
#[test]
#[ignore = "needs the built server"]
fn a_window_that_found_no_room_comes_when_another_goes() {
    let lab = Lab::new(Mode::Limited);
    let (many, good) = (lab.program(), lab.program());
    let first: Vec<_> = (0..70).map(|_| window(&many)).collect();
    let (gone, late) = (window(&good), window(&good));
    good.destroy_window(gone).unwrap();
    good.sync().unwrap();
    let there = |id| lab.view(|v| v.windows().iter().any(|w| w.id == id && w.front));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(lab.view(|v| v.windows().len()), myxterm_x_view::WINDOWS);
    assert!(!there(late));
    for w in &first[..7] {
        many.destroy_window(*w).unwrap();
    }
    many.sync().unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while !there(late) {
        assert!(Instant::now() < end, "the window never came");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(lab.view(|v| v.windows().iter().all(|w| w.id != gone)));
    lab.key_arrives(&good);
    lab.alive();
}

/// Menus and tooltips are windows without a title, so one may cover the whole picture. It covers nothing else, and the other
/// windows stay in the list, where they can be brought to the front and closed.
#[test]
#[ignore = "needs the built server"]
fn a_window_without_a_title_covers_only_the_picture() {
    let lab = Lab::new(Mode::Limited);
    let (good, bad) = (lab.program(), lab.program());
    let below = window(&good);
    let (w, root) = (bad.generate_id().unwrap(), bad.setup().roots[0].root);
    let aux = CreateWindowAux::new()
        .override_redirect(1)
        .background_pixel(0);
    let kind = WindowClass::INPUT_OUTPUT;
    bad.create_window(0, w, root, -50, -50, 5000, 5000, 0, kind, 0, &aux)
        .unwrap();
    bad.map_window(w).unwrap();
    bad.sync().unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        lab.view(|v| v.windows().iter().map(|w| w.id).collect::<Vec<_>>()),
        [below]
    );
    assert!(lab.touch() < STILL);
    lab.key_arrives(&good);
    // The person closes the window under it: the program is asked, or cut off when it can't be asked.
    lab.view(|v| v.close(below));
    let end = Instant::now() + Duration::from_secs(5);
    while !lab.view(|v| v.windows().is_empty()) {
        assert!(Instant::now() < end, "it can't be closed");
        std::thread::sleep(Duration::from_millis(20));
    }
    lab.alive();
}

#[test]
#[ignore = "needs the built server"]
fn a_program_with_swapped_bytes_is_refused() {
    let lab = Lab::new(Mode::Limited);
    let good = lab.program();
    let (mut s, served) = lab.channel();
    let mut hello = vec![b'B', 0, 0, 11, 0, 0, 0, 18, 0, 16, 0, 0];
    hello.extend_from_slice(b"MIT-MAGIC-COOKIE-1\0\0");
    hello.extend_from_slice(&REMOTE);
    s.write_all(&hello).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut answer = Vec::new();
    s.read_to_end(&mut answer).unwrap();
    assert_ne!(answer.first(), Some(&1), "it was let in");
    let how = lab.rt.block_on(served).unwrap();
    println!("{how:?}, answer of {} bytes", answer.len());
    window(&good);
    lab.key_arrives(&good);
    lab.alive();
}

#[test]
#[ignore = "needs the built server"]
fn large_pictures_get_an_error_and_the_server_lives() {
    let lab = Lab::new(Mode::Limited);
    let c = lab.program();
    let root = c.setup().roots[0].root;
    let watched = Watched::new();
    let mut made = 0;
    let failed = loop {
        let p = c.generate_id().unwrap();
        match c.create_pixmap(24, p, root, 4000, 4000).unwrap().check() {
            Ok(()) if made < 100 => made += 1,
            other => break other,
        }
    };
    println!("{made} pictures of 64 MB, then {failed:?}");
    assert!(made < 10);
    watched.print("full of pictures");
    window(&c);
    lab.key_arrives(&c);
    lab.alive();
}

#[test]
#[ignore = "needs the built server"]
fn a_program_that_fills_memory_in_small_pieces_ends_the_server_with_a_reason() {
    let lab = Lab::new(Mode::Limited);
    let c = lab.program();
    let w = window(&c);
    let watched = Watched::new();
    let (mut sent, mut refused, t) = (0u64, 0, Instant::now());
    // It draws nothing, so nobody outside hears of it. An error isn't the end: before that a full server refuses some.
    let mut n = 0u32;
    let last = loop {
        n += 1;
        let one = || -> Result<(), ReplyError> {
            let atom = c.intern_atom(false, format!("A{n}").as_bytes())?.reply()?;
            let bytes = [n as u8; 60_000];
            c.change_property8(PropMode::REPLACE, w, atom.atom, AtomEnum::STRING, &bytes)?
                .check()
        };
        match one() {
            Ok(()) => sent += 60_000,
            Err(ReplyError::X11Error(e)) if refused < 20_000 => {
                if refused == 0 {
                    println!("first refused after {} MB: {e:?}", sent >> 20);
                }
                refused += 1;
            }
            Err(e) => break e,
        }
        assert!(sent < 700 << 20, "no limit");
    };
    println!(
        "its connection ended after {} MB, {refused} refused, {:?}: {last:?}",
        sent >> 20,
        t.elapsed(),
    );
    watched.ends();
    // The server's own count is checked with every piece, so it can't get far above it between two looks.
    assert!(watched.most.load(Ordering::Relaxed) < 600 << 20);
    lab.says("512 MB");
}

/// Pieces of one size, most of them given back, and then the next larger size: the gaps can't be used again, so the server
/// holds more than it counts. How much more is what a program can win between two looks.
#[test]
#[ignore = "uses 600 MB for a moment"]
fn a_program_that_leaves_gaps_in_memory_is_ended_too() {
    let lab = Lab::new(Mode::Limited);
    let c = lab.program();
    let watched = Watched::new();
    // A window's properties are a list that is searched from its start, so many windows with few each.
    let atoms: Vec<_> = (0..100)
        .map(|n| c.intern_atom(false, format!("G{n}").as_bytes()).unwrap())
        .collect();
    let atoms: Vec<_> = atoms.into_iter().map(|a| a.reply().unwrap().atom).collect();
    let windows: Vec<_> = (0..2_000).map(|_| window(&c)).collect();
    let places: Vec<_> = windows
        .iter()
        .flat_map(|&w| atoms.iter().map(move |&a| (w, a)))
        .collect();
    let t = Instant::now();
    let fill = || -> Result<(), ReplyError> {
        for size in [
            500usize, 1_100, 2_300, 5_000, 11_000, 24_000, 50_000, 110_000, 230_000,
        ] {
            let bytes = vec![size as u8; size];
            let these = &places[..places.len().min((400 << 20) / size)];
            for &(w, a) in these {
                c.change_property8(PropMode::REPLACE, w, a, AtomEnum::STRING, &bytes)?;
            }
            c.get_input_focus()?.reply()?;
            watched.print(&format!("with {} pieces of {size}", these.len()));
            for (n, &(w, a)) in these.iter().enumerate() {
                if n % 16 != 0 {
                    c.delete_property(w, a)?;
                }
            }
            c.get_input_focus()?.reply()?;
        }
        Ok(())
    };
    let end = fill();
    println!("{:?}: {end:?}", t.elapsed());
    if end.is_err() {
        watched.ends();
        lab.says("512 MB");
    } else {
        lab.alive();
    }
    assert!(watched.most.load(Ordering::Relaxed) < 600 << 20);
}

/// A server that somebody took over wouldn't count its own memory.
#[test]
#[ignore = "uses 600 MB for a moment"]
fn a_server_that_does_not_count_its_memory_is_ended_from_outside() {
    // What the tab does with every picture.
    ended_when(|v| (v.look)());
}

/// The same when it draws nothing and nobody else comes in: then only the system's word is left.
#[test]
#[ignore = "uses 600 MB for a moment"]
fn when_memory_is_short_a_large_server_is_ended() {
    ended_when(|_| myxterm_x_launch::mac::memory_is_short());
}

fn ended_when(look: impl Fn(&myxterm_x_launch::mac::Viewer) + Send + Sync + 'static) {
    let d = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| {
        let at = d.path().join(name);
        std::fs::write(&at, text).unwrap();
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o700)).unwrap();
        at
    };
    write("myxterm-xserver", "");
    let mut cage = Lab::cage(d.path().into());
    let eats =
        "#!/usr/bin/perl\nsysread(STDIN, my $k, 8192) for 1..9;\nmy $x = 'x' x 6e8;\nsleep 60;\n";
    cage.starter = Some(write("eats", eats));
    let (gone, wait) = mpsc::channel();
    cage.show = Some(Box::new(move |v| {
        let t = Instant::now();
        let me = std::process::id().to_string();
        while t.elapsed() < Duration::from_secs(20)
            && !run("/usr/bin/pgrep", &["-P", &me, "perl"]).is_empty()
        {
            look(&v);
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = gone.send(t.elapsed());
        Err("over".into())
    }));
    let lab = Lab::with(Mode::Limited, cage, Arc::default(), mpsc::channel().1);
    let _program = lab.channel();
    (&_program.0).write_all(&hello()).unwrap();
    let after = wait.recv_timeout(Duration::from_secs(30)).unwrap();
    println!("ended after {after:?}");
    assert!(after < Duration::from_secs(20), "the loop's own end");
    lab.says("512 MB");
}

fn run(p: &str, a: &[&str]) -> String {
    let out = std::process::Command::new(p).args(a).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

/// What the server uses now, and the most it used while this lives, seen from outside every millisecond.
struct Watched {
    pid: String,
    most: Arc<AtomicU64>,
    _over: mpsc::Sender<()>,
}

impl Watched {
    fn new() -> Self {
        let (pid, most) = (running(), Arc::new(AtomicU64::new(0)));
        let (over, wait) = mpsc::channel();
        let (n, to) = (pid.parse().unwrap(), most.clone());
        std::thread::spawn(move || {
            while wait.recv_timeout(Duration::from_millis(1))
                == Err(mpsc::RecvTimeoutError::Timeout)
            {
                to.fetch_max(
                    myxterm_x_launch::mac::memory_of(n).unwrap_or(0),
                    Ordering::Relaxed,
                );
            }
        });
        let me = Self {
            pid,
            most,
            _over: over,
        };
        println!(
            "macOS {}",
            run("/usr/bin/sw_vers", &["-productVersion"]).trim()
        );
        me.print("at the start");
        me
    }

    fn process(&self) -> String {
        run("/bin/ps", &["-o", "stat=,vsz=,rss=", "-p", &self.pid])
    }

    fn print(&self, when: &str) {
        let used = myxterm_x_launch::mac::memory_of(self.pid.parse().unwrap()).map(|n| n >> 10);
        let most = self.most.load(Ordering::Relaxed) >> 20;
        println!(
            "the server {when}: footprint {used:?} KB, most {most} MB, state, virtual and resident KB: {:?}",
            self.process().trim()
        );
    }

    /// Waits until the process is gone.
    fn ends(&self) {
        let t = Instant::now();
        while !self.process().is_empty() && t.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.print(&format!("{:?} after its connection", t.elapsed()));
    }
}

/// The number of the only server.
fn running() -> String {
    let me = std::process::id().to_string();
    let servers = run("/usr/bin/pgrep", &["-P", &me, "myxterm-xserver"]);
    let pid = servers.trim();
    assert!(!pid.is_empty() && !pid.contains('\n'), "{servers:?}");
    pid.into()
}

/// A virus scanner takes the file away, and later ends the program too.
#[test]
#[ignore = "needs the built server"]
fn a_server_file_that_is_taken_away_is_one_plain_line() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("myxterm-xserver");
    std::fs::copy(server().join("myxterm-xserver"), &file).unwrap();
    let lab = Lab::at(Mode::Limited, d.path().into());
    let first = lab.program();
    window(&first);
    lab.key_arrives(&first);

    std::fs::remove_file(&file).unwrap();
    let second = lab.program();
    window(&second);
    lab.key_arrives(&second);
    lab.alive();

    run("/bin/kill", &["-9", &running()]);
    lab.says("X server stopped and its windows are closed; the terminal goes on");
    assert!(first.wait_for_event().is_err());

    // The next connection.
    let lab = Lab::at(Mode::Limited, d.path().into());
    let (mut s, served) = lab.channel();
    s.write_all(&hello()).unwrap();
    println!("{:?}", lab.rt.block_on(served).unwrap());
    lab.says("its program file isn't beside MyXterm");
}

/// Patch 34: the request is answered as if it had worked, and nothing else changes.
#[test]
#[ignore = "needs the built server"]
fn a_limited_program_gains_nothing_from_the_old_cut_buffers() {
    let lab = Lab::new(Mode::Limited);
    let (c, other) = (lab.program(), lab.program());
    let root = c.setup().roots[0].root;
    window(&other);
    let write = |w: Window, p: AtomEnum| {
        let r = c.change_property8(PropMode::REPLACE, w, p, AtomEnum::STRING, b"text");
        r.unwrap().check()
    };
    let read = |p: AtomEnum| {
        let r = c.get_property(false, root, p, AtomEnum::ANY, 0, 100);
        r.unwrap().reply().map(|r| r.value)
    };
    let before = read(AtomEnum::CUT_BUFFE_R0).ok();
    write(root, AtomEnum::CUT_BUFFE_R0).unwrap();
    write(root, AtomEnum::CUT_BUFFE_R7).unwrap();
    assert_eq!(read(AtomEnum::CUT_BUFFE_R0).ok(), before);
    assert!(!before.is_some_and(|b| b == b"text"), "nothing is written");
    // The neighbours of these eight names, and the same names anywhere else, are refused as before.
    refused(write(root, AtomEnum::CURSOR));
    refused(write(root, AtomEnum::RESOURCE_MANAGER));
    assert!(
        write(0x7f, AtomEnum::CUT_BUFFE_R0).is_err(),
        "no such window"
    );
    lab.alive();
}

fn hello() -> Vec<u8> {
    let mut hello = vec![b'l', 0, 11, 0, 0, 0, 18, 0, 16, 0, 0, 0];
    hello.extend_from_slice(b"MIT-MAGIC-COOKIE-1\0\0");
    hello.extend_from_slice(&REMOTE);
    hello
}

#[test]
#[ignore = "needs the built server"]
fn the_server_keeps_nothing_that_myxterm_had_open() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let old = getrlimit(Resource::Nofile);
    let new = Rlimit {
        current: Some(5000),
        maximum: old.maximum,
    };
    setrlimit(Resource::Nofile, new).unwrap();
    let secret = tempfile::NamedTempFile::new().unwrap();
    let kept: Vec<_> = [100, 1500, 4000]
        .map(|at| {
            let fd = rustix::io::fcntl_dupfd_cloexec(secret.as_file(), at).unwrap();
            rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::empty()).unwrap();
            fd
        })
        .into();
    assert!(kept[2].as_raw_fd() >= 4000);
    let lab = Lab::new(Mode::Limited);
    let _c = lab.program();
    let open = run("/usr/sbin/lsof", &["-a", "-p", &running(), "-d", "0-9999"]);
    println!("{open}");
    let name = secret.path().file_name().unwrap().to_str().unwrap();
    assert!(!open.contains(name));
    assert!(
        !open.contains("IPv4") && !open.contains("IPv6"),
        "no network"
    );
    assert!(
        open.lines().count() < 9,
        "stdin, stderr, two programs and what the server made itself"
    );
    drop(kept);
    setrlimit(Resource::Nofile, old).unwrap();
}

/// A stand-in for a server that somebody took over: started by the launcher, in the real cage. It prints what it could do.
fn taken_over(code: &str) -> String {
    static HEARD: Mutex<String> = Mutex::new(String::new());
    HEARD.lock().unwrap().clear();
    let d = tempfile::tempdir().unwrap();
    let folder = d.path().canonicalize().unwrap();
    let program = folder.join("myxterm-xserver");
    std::fs::write(folder.join("p.c"), code).unwrap();
    let path = program.to_str().unwrap();
    let out = std::process::Command::new("/usr/bin/cc")
        .args(["-o", path, folder.join("p.c").to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    run(
        "/usr/bin/codesign",
        &["-f", "-s", "-", "-o", "runtime", path],
    );
    let mut cage = Lab::cage(folder.clone());
    cage.starter = Some(caged(&folder, ""));
    cage.log = |l| HEARD.lock().unwrap().push_str(&format!("{l}\n"));
    let (gone, wait) = mpsc::channel();
    cage.show = Some(Box::new(move |_| {
        let end = Instant::now() + Duration::from_secs(20);
        while !HEARD.lock().unwrap().contains("done") && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = gone.send(());
        Err("over".into())
    }));
    let lab = Lab::with(Mode::Limited, cage, Arc::default(), mpsc::channel().1);
    let _program = lab.channel();
    (&_program.0).write_all(&hello()).unwrap();
    wait.recv_timeout(Duration::from_secs(30)).unwrap();
    let heard = HEARD.lock().unwrap().clone();
    println!("{heard}");
    heard
}

/// A starter with the project's cage and one more rule.
fn caged(folder: &std::path::Path, more: &str) -> PathBuf {
    let (profile, starter) = (folder.join("cage.sb"), folder.join("start"));
    let text = format!("{}\n{more}", include_str!("../src/mac.sb"));
    std::fs::write(&profile, text).unwrap();
    let script = format!(
        "#!/bin/sh\nexec /usr/bin/sandbox-exec -D SERVER=\"$1\" -f '{}' \"$1\"\n",
        profile.display()
    );
    std::fs::write(&starter, script).unwrap();
    std::fs::set_permissions(&starter, std::fs::Permissions::from_mode(0o700)).unwrap();
    starter
}

/// Fable R2, M1, first half: the limit is there from the start and holds.
#[test]
#[ignore = "needs a compiler"]
fn a_server_gets_no_more_descriptors_than_it_needs() {
    let heard = taken_over(
        r#"#include <stdio.h>
#include <unistd.h>
#include <sys/resource.h>
int main(void) { struct rlimit r = { 4000, 4000 }; int n = 0, raised = setrlimit(RLIMIT_NOFILE, &r) == 0;
 while (n < 4000 && dup(2) >= 0) n++;
 for (int i = 3; i < 4000; i++) close(i);
 dprintf(2, "raised=%d open=%d done\n", raised, n); char rest[8192]; while (read(0, rest, sizeof rest) > 0); }"#,
    );
    assert!(heard.contains("raised=0"));
    let open = heard.split("open=").nth(1).unwrap();
    let open: u32 = open.split(' ').next().unwrap().parse().unwrap();
    assert!((60..=96).contains(&open), "{open}");
}

/// Fable R2, M1, second half, and more than was asked: sockets parked in another socket's queue need no descriptors, so the
/// limit alone doesn't hold them (measured: 304 MB with five). In the cage none can be made.
#[test]
#[ignore = "needs a compiler"]
fn a_server_can_make_no_sockets_to_hold_memory_with() {
    let heard = taken_over(
        r#"#include <stdio.h>
#include <errno.h>
#include <unistd.h>
#include <sys/socket.h>
int main(void) { int p[2]; int a = socketpair(AF_UNIX, SOCK_STREAM, 0, p) ? errno : 0, b = pipe(p) ? errno : 0;
 int c = socket(AF_UNIX, SOCK_STREAM, 0) < 0 ? errno : 0, d = socket(AF_INET, SOCK_DGRAM, 0) < 0 ? errno : 0;
 dprintf(2, "pair=%d pipe=%d unix=%d inet=%d done\n", a, b, c, d); char rest[8192]; while (read(0, rest, sizeof rest) > 0); }"#,
    );
    assert!(heard.contains("pair=1 pipe=1 unix=1 inet=1"), "{heard}");
}

/// Starts the server without a start block: 2 means that it was content with its cage.
fn content(program: &std::path::Path, more: &str) -> (Option<i32>, String) {
    let d = tempfile::tempdir().unwrap();
    let (ours, its) = UnixStream::pair().unwrap();
    ours.shutdown(std::net::Shutdown::Write).unwrap();
    let out = std::process::Command::new(caged(d.path(), more))
        .arg(program.canonicalize().unwrap())
        .env_clear()
        .current_dir("/")
        .stdin(std::os::fd::OwnedFd::from(its))
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
    (out.status.code(), said)
}

/// Fable R2, M2a: the table of the review, and what has been closed since.
#[test]
#[ignore = "needs the built server"]
fn a_weaker_cage_ends_the_server_with_code_4() {
    let program = server().join("myxterm-xserver");
    assert_eq!(content(&program, "").0, Some(2), "the right cage");
    let mut let_through = Vec::new();
    for more in [
        "(allow network*)",
        "(allow network-outbound)",
        "(allow network-outbound (remote tcp \"localhost:80\"))",
        "(allow file-write*)",
        "(allow file-write* (subpath \"/private/tmp\"))",
        "(allow file-read* (subpath \"/Users\"))",
        "(allow file-read*)(deny file-read* (subpath \"/private/etc\"))",
        "(allow mach-lookup (global-name \"com.apple.windowserver.active\"))",
        "(allow mach-lookup)(deny mach-lookup (global-name \"com.apple.pasteboard.1\"))",
        "(allow signal)",
        "(allow iokit-open)",
        "(allow process-exec)",
        "(allow process-fork)",
        "(allow ipc-posix-shm)",
        "(allow sysctl-read)",
        "(allow process-info*)",
        "(allow syscall-unix (syscall-number SYS_socketpair))",
        "(allow syscall-unix (syscall-number SYS_pipe))",
    ] {
        let (code, said) = content(&program, more);
        println!("{more}: {code:?} {said}");
        if code != Some(4) {
            let_through.push(more);
        }
    }
    // One path or one address at a time is more than can be asked for: `the_cage_allows_only_what_is_listed` keeps the
    // profile itself.
    assert_eq!(
        let_through,
        [
            "(allow network-outbound (remote tcp \"localhost:80\"))",
            "(allow file-write* (subpath \"/private/tmp\"))",
        ]
    );

    // And the tab says so.
    let d = tempfile::tempdir().unwrap();
    let mut cage = Lab::cage(server());
    cage.starter = Some(caged(d.path(), "(allow network-outbound)"));
    cage.show = Some(Box::new(|v| {
        View::open(v.stream, &v.cookie, (800, 600), Box::new(|_| ()))
            .map(drop)
            .map_err(|e| e.to_string())
    }));
    let lab = Lab::with(Mode::Limited, cage, Arc::default(), mpsc::channel().1);
    let program = lab.channel();
    (&program.0).write_all(&hello()).unwrap();
    lab.says("doesn't keep it away from your files");
}

/// Fable R2, M2b: the sum leaves the signature out, so only the server itself can notice this.
#[test]
#[ignore = "needs the built server"]
fn a_server_signed_with_entitlements_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let copy = d.path().join("myxterm-xserver");
    std::fs::copy(server().join("myxterm-xserver"), &copy).unwrap();
    let rights = d.path().join("rights.plist");
    let sign = |right: &str| {
        let list = format!(
            "<?xml version=\"1.0\"?><!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\"><plist version=\"1.0\"><dict><key>{right}</key><true/></dict></plist>"
        );
        std::fs::write(&rights, list).unwrap();
        let (at, copy) = (rights.to_str().unwrap(), copy.to_str().unwrap());
        let out = std::process::Command::new("/usr/bin/codesign")
            .args(["-f", "-s", "-", "-o", "runtime", "--entitlements", at, copy])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    for right in [
        "com.apple.security.cs.allow-unsigned-executable-memory",
        "com.apple.security.cs.disable-library-validation",
        "com.apple.security.cs.allow-dyld-environment-variables",
    ] {
        sign(right);
        let (code, said) = content(&copy, "");
        println!("{right}: {code:?} {said}");
        assert_eq!(code, Some(4), "{right}");
    }
    run(
        "/usr/bin/codesign",
        &["-f", "-s", "-", copy.to_str().unwrap()],
    );
    assert_eq!(
        content(&copy, "").0,
        Some(4),
        "without the hardened runtime"
    );
}

/// What a program gets that asks for the pasted text from this window.
fn ask(c: &RustConnection, w: Window) -> Option<String> {
    let atom = |n: &str| {
        let a = c.intern_atom(false, n.as_bytes()).unwrap();
        a.reply().unwrap().atom
    };
    let (clip, text, place) = (atom("CLIPBOARD"), atom("UTF8_STRING"), atom("HERE"));
    c.convert_selection(w, clip, text, place, x11rb::CURRENT_TIME)
        .unwrap();
    c.flush().unwrap();
    loop {
        if let Event::SelectionNotify(e) = c.wait_for_event().unwrap() {
            if e.property == x11rb::NONE {
                return None;
            }
            let got = c.get_property(true, w, place, AtomEnum::ANY, 0, 1000);
            return Some(String::from_utf8(got.unwrap().reply().unwrap().value).unwrap());
        }
    }
}

/// Qt reads a paste twice, and took nothing when the second time came back empty (SpeedCrunch, 2026-12-27).
#[test]
#[ignore = "needs the built server"]
fn pasted_text_can_be_read_again_by_the_same_window_only() {
    const TEXT: &str = "привет € grüße";
    let lab = Lab::new(Mode::Limited);
    let (other, front) = (lab.program(), lab.program());
    let elsewhere = window(&other);
    lab.key_arrives(&other);
    let (second, w) = (window(&front), window(&front));
    lab.key_arrives(&front);
    assert_eq!(ask(&front, w), None, "nothing without a key press");
    assert!(lab.view(|v| v.paste(TEXT.into())));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(ask(&other, elsewhere), None, "another program");
    for _ in 0..3 {
        assert_eq!(ask(&front, w).as_deref(), Some(TEXT));
    }
    assert_eq!(ask(&front, second), None, "another window of the program");
    std::thread::sleep(Duration::from_millis(2300));
    assert_eq!(ask(&front, w), None, "for a moment only");
    lab.alive();
}
