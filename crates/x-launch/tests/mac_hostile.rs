//! Hostile remote programs against the real server of macOS, in its cage, with MyXterm's own window manager.
//!
//! They need the built server, one at a time:
//! `XMAC_SERVER=<folder> cargo test -p myxterm-x-launch --features lab,mac --test mac_hostile -- --ignored --test-threads=1`
#![cfg(target_os = "macos")]

use myxterm_vnc::proto::Command;
use myxterm_x_launch::Cage;
use myxterm_x_server::{Cookie, Mark, Mode, Outcome, Own, Pane};
use myxterm_x_view::{Notice, View};
use std::io::{Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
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
    let mods = c.set_modifier_mapping(&[38; 8]).unwrap().reply();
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
    while !lab.view(|v| v.windows().iter().any(|w| w.id == front && w.front)) {
        assert!(Instant::now() < end, "the new window isn't in front");
        std::thread::sleep(Duration::from_millis(20));
    }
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
    let (mut sent, t) = (0u64, Instant::now());
    // It draws nothing, so nobody outside hears of it.
    for n in 0..100_000u32 {
        let atom = c.intern_atom(false, format!("A{n}").as_bytes()).unwrap();
        let Ok(atom) = atom.reply() else { break };
        let set = c.change_property8(
            PropMode::REPLACE,
            w,
            atom.atom,
            AtomEnum::STRING,
            &[n as u8; 60_000],
        );
        if set.map(|s| s.check()).is_err() {
            break;
        }
        sent += 60_000;
    }
    println!("ended after {} MB, {:?}", sent >> 20, t.elapsed());
    assert!(sent < 700 << 20);
    lab.says("more than 512 MB");
}

/// A server that somebody took over wouldn't count its own memory.
#[test]
#[ignore = "uses 600 MB for a moment"]
fn a_server_that_does_not_count_its_memory_is_ended_from_outside() {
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
            // What the tab does with every picture.
            (v.look)();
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
    lab.says("more than 512 MB");
}

fn run(p: &str, a: &[&str]) -> String {
    let out = std::process::Command::new(p).args(a).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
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
