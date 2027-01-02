//! What a guest who looks costs on X11: the helper's processor time and the X server's, with the real helper, a guest who
//! asks for the next picture at once, and a desk that does what people do. A measurement: nothing here fails for a slow
//! answer. It needs an X server of its own, as big as the screen that is meant, and no other program on it:
//!
//! `Xvfb :98 -screen 0 3840x2160x24 &`
//! `DISPLAY=:98 cargo test --release -p myxterm-screen-engine --test cost -- --ignored --exact measures_a_look --nocapture`
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use myxterm_remote_display::supervisor::Update;
use myxterm_rfb::vncauth;
use myxterm_screen_share::link::{self, First, Helper};
use myxterm_screen_share::pipe::{Command as Say, Event, Ours, Password};
use myxterm_screen_share::plan::{PORT, Plan, USUAL, Way};
use x11rb::CURRENT_TIME;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux, GX, Gcontext,
    ImageFormat, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

const ROLE: &str = "MYXTERM_TEST_ROLE";
const SECRET: &str = "k3xq9vma";
const LONG: Duration = Duration::from_secs(10);

/// What happens on the screen, and its name.
type Load<'a> = (&'a str, &'a dyn Fn(&Desk));

struct Desk {
    conn: RustConnection,
    root: Window,
    gc: Gcontext,
}

impl Desk {
    fn new() -> Desk {
        let (conn, screen) = x11rb::connect(None).expect("an X server");
        let root = conn.setup().roots[screen].root;
        let gc = conn.generate_id().unwrap();
        conn.create_gc(gc, root, &CreateGCAux::new().foreground(0x20_2020))
            .unwrap();
        Desk { conn, root, gc }
    }

    fn window(&self, (x, y): (i16, i16), (w, h): (u16, u16), colour: u32) -> Window {
        let id = self.conn.generate_id().unwrap();
        let look = CreateWindowAux::new().background_pixel(colour);
        let class = WindowClass::INPUT_OUTPUT;
        (self.conn)
            .create_window(
                0,
                id,
                self.root,
                x,
                y,
                w,
                h,
                0,
                class,
                0,
                &look.override_redirect(1),
            )
            .unwrap();
        self.conn.map_window(id).unwrap();
        self.conn.sync().unwrap();
        id
    }

    /// `times` a second, for [`LONG`].
    fn paced(&self, times: u32, mut f: impl FnMut(&Desk, u32)) {
        let (began, mut i) = (Instant::now(), 0);
        while began.elapsed() < LONG {
            f(self, i);
            self.conn.flush().unwrap();
            i += 1;
            let next = Duration::from_secs(1) * i / times;
            std::thread::sleep(next.saturating_sub(began.elapsed()));
        }
    }

    fn drags(&self, w: Window) {
        self.paced(60, |d, i| {
            let x = (i * 13 % 2400).cast_signed();
            let to = ConfigureWindowAux::new().x((x - 1200).abs() + 100).y(300);
            d.conn.configure_window(w, &to).unwrap();
        });
    }
}

/// Clock ticks of a process, a hundredth of a second each.
fn ticks(process: u32) -> u64 {
    let stat = std::fs::read_to_string(format!("/proc/{process}/stat")).unwrap();
    let rest = stat.rsplit_once(") ").unwrap().1;
    let n = |i: usize| rest.split(' ').nth(i).unwrap().parse::<u64>().unwrap();
    n(11) + n(12)
}

fn server() -> u32 {
    let all = std::fs::read_dir("/proc").unwrap().flatten();
    let display = std::env::var("DISPLAY").unwrap();
    all.filter_map(|d| d.file_name().to_str()?.parse().ok())
        .find(|p: &u32| {
            let line = std::fs::read(format!("/proc/{p}/cmdline")).unwrap_or_default();
            let mut words = line.split(|b| *b == 0);
            words.next().is_some_and(|w| w.ends_with(b"Xvfb"))
                && words.any(|w| w == display.as_bytes())
        })
        .expect("Xvfb with this display")
}

/// MyXterm with its helper and a guest, in a process of its own.
struct App {
    child: Child,
    to: ChildStdin,
    from: BufReader<ChildStdout>,
    helper: u32,
    dir: PathBuf,
}

impl App {
    fn start() -> App {
        let dir = std::env::temp_dir().join(format!("myxterm-cost-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(std::env::current_exe().unwrap(), dir.join("myxterm")).unwrap();
        let helper = env!("CARGO_BIN_EXE_myxterm-screen-engine");
        std::fs::copy(helper, dir.join(link::FILE)).unwrap();
        let mut child = Command::new(dir.join("myxterm"))
            .args([
                "--exact",
                "plays_myxterm_with_a_guest",
                "--ignored",
                "--nocapture",
            ])
            .env(ROLE, "looked_at")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let to = child.stdin.take().unwrap();
        let from = BufReader::new(child.stdout.take().unwrap());
        let mut a = App {
            child,
            to,
            from,
            helper: 0,
            dir,
        };
        a.helper = a.hears()[0] as u32;
        a
    }

    fn hears(&mut self) -> Vec<u64> {
        let mut line = String::new();
        loop {
            line.clear();
            assert_ne!(self.from.read_line(&mut line).unwrap(), 0, "it ended");
            if let Some((_, rest)) = line.split_once("SAYS ") {
                return rest
                    .split_whitespace()
                    .map(|n| n.parse().unwrap())
                    .collect();
            }
        }
    }

    fn asks(&mut self, what: &str) -> Vec<u64> {
        writeln!(self.to, "{what}").unwrap();
        self.hears()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
#[ignore = "a measurement, for an X server of its own"]
fn measures_a_look() {
    let desk = Desk::new();
    let server = server();
    let g = desk.conn.get_geometry(desk.root).unwrap().reply().unwrap();
    println!("screen {}x{}", g.width, g.height);
    let screen = desk.window((0, 0), (g.width, g.height), 0x30_3a46);
    let doc = desk.window((60, 1200), (1600, 800), 0xf0_f0f0);
    let other = desk.window((100, 300), (1200, 800), 0xd0_e0d0);
    let film: Vec<Vec<u8>> = (0..4u32).map(|n| noise(1920 * 120 * 4, n + 1)).collect();
    // Each stroke changes what is there, however often it comes by.
    let turns = desk.conn.generate_id().unwrap();
    (desk
        .conn
        .create_gc(turns, desk.root, &CreateGCAux::new().function(GX::INVERT)))
    .unwrap();
    let types = |d: &Desk| {
        d.paced(10, |d, i| {
            let at = x11rb::protocol::xproto::Rectangle {
                x: 20 + (i % 100 * 12) as i16,
                y: 40,
                width: 10,
                height: 20,
            };
            d.conn.poly_fill_rectangle(doc, turns, &[at]).unwrap();
        });
    };
    let plays = |d: &Desk| {
        d.paced(30, |d, i| {
            for stripe in 0..9i16 {
                let data = &film[(i as usize + stripe as usize) % film.len()];
                let (x, y) = (1900, stripe * 120);
                let kind = ImageFormat::Z_PIXMAP;
                d.conn
                    .put_image(kind, screen, d.gc, 1920, 120, x, y, 0, 24, data)
                    .unwrap();
            }
        });
    };
    let still = |_: &Desk| std::thread::sleep(LONG);
    let drags = |d: &Desk| d.drags(other);
    let loads: [Load; 4] = [
        ("still", &still),
        ("typing", &types),
        ("dragging", &drags),
        ("film", &plays),
    ];
    let share = |before: u64, after: u64| (after - before) as f64 / LONG.as_secs_f64();
    for (name, load) in loads {
        let before = ticks(server);
        load(&desk);
        desk.conn.sync().unwrap();
        println!(
            "nobody looks, {name}: X server {:.1} %",
            share(before, ticks(server))
        );
    }
    let mut app = App::start();
    for compositor in [false, true] {
        if compositor {
            // Only its name: what it would draw costs extra, and isn't ours.
            let name = desk
                .conn
                .intern_atom(false, b"_NET_WM_CM_S0")
                .unwrap()
                .reply()
                .unwrap();
            desk.conn
                .set_selection_owner(doc, name.atom, CURRENT_TIME)
                .unwrap();
            desk.window((0, 0), (1, 1), 0);
        }
        std::thread::sleep(Duration::from_secs(4));
        let measure = |name: &str, app: &mut App, load: &mut dyn FnMut(&mut App)| {
            let (h, s, seen) = (ticks(app.helper), ticks(server), app.asks("count"));
            load(app);
            desk.conn.sync().unwrap();
            let (h, s) = (share(h, ticks(app.helper)), share(s, ticks(server)));
            let now = app.asks("count");
            println!(
                "compositor {compositor}, {name}: helper {h:.1} %, X server {s:.1} %, {:.1} pictures/s, {:.2} MB/s",
                share(seen[0], now[0]),
                share(seen[1], now[1]) / 1e6,
            );
        };
        for (name, load) in loads {
            measure(name, &mut app, &mut |_| load(&desk));
        }
        app.asks("window");
        std::thread::sleep(Duration::from_secs(2));
        measure("still, with a window of ours", &mut app, &mut |_| {
            still(&desk)
        });
        measure("typing, with a window of ours", &mut app, &mut |_| {
            types(&desk)
        });
        measure("dragging a window of ours", &mut app, &mut |a| {
            a.asks("drag");
        });
        app.asks("close");
    }
    let status = std::fs::read_to_string(format!("/proc/{}/status", app.helper)).unwrap();
    let most = status.lines().find(|l| l.starts_with("VmHWM")).unwrap();
    println!("looks done, the helper's memory at most: {most}");
}

fn noise(len: usize, seed: u32) -> Vec<u8> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u8
        })
        .collect()
}

#[test]
#[ignore = "a role, started by measures_a_look"]
fn plays_myxterm_with_a_guest() {
    if !std::env::var(ROLE).is_ok_and(|r| r == "looked_at") {
        return;
    }
    let file = link::file(&std::env::current_exe().unwrap()).expect("the helper is beside it");
    let ours = Ours {
        processes: vec![std::process::id()],
        windows: Vec::new(),
    };
    let plan = Plan {
        way: Way::ThisComputer,
        port: PORT + 1100,
        monitor: None,
        stop_after: USUAL,
    };
    let first = First::Share(ours, plan, Password::new(SECRET).unwrap());
    let helper = Arc::new(Helper::spawn(&file, first, Box::new(|| {})).expect("it starts"));
    let seen = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
    let (app, counts) = (Arc::clone(&helper), Arc::clone(&seen));
    std::thread::spawn(move || {
        loop {
            let mut news = Vec::new();
            app.poll(&mut news);
            for u in news {
                match u {
                    Update::Event(Event::Listening(port)) => {
                        let counts = Arc::clone(&counts);
                        std::thread::spawn(move || guest(port, &counts));
                    }
                    Update::Event(Event::Knock { guest, .. }) => {
                        app.send(&Say::Answer { guest, look: true });
                    }
                    Update::Event(Event::In(_)) => println!("\nSAYS {}", app.pid()),
                    Update::Exited(why) => panic!("the helper ended: {why:?}"),
                    _ => {}
                }
            }
            app.send(&Say::Beat);
            std::thread::sleep(Duration::from_millis(200));
        }
    });
    let desk = Desk::new();
    let mut window = None;
    for line in std::io::stdin().lines() {
        match line.unwrap().as_str() {
            "window" => window = Some(desk.window((100, 300), (1200, 800), 0xff_0000)),
            "drag" => desk.drags(window.unwrap()),
            "close" => {
                desk.conn.destroy_window(window.take().unwrap()).unwrap();
            }
            _ => {}
        }
        desk.conn.sync().unwrap();
        let n = |i: usize| seen[i].load(Ordering::SeqCst);
        println!("\nSAYS {} {}", n(0), n(1));
    }
}

/// Asks for the next picture as soon as one is there, and throws it away.
fn guest(port: u16, seen: &[AtomicU64; 2]) {
    let mut tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    tcp.set_nodelay(true).unwrap();
    let mut takes = {
        let mut tcp = BufReader::with_capacity(1 << 20, tcp.try_clone().unwrap());
        move |n: usize| {
            let mut b = vec![0; n];
            tcp.read_exact(&mut b).expect("the helper writes");
            b
        }
    };
    let number = |b: &[u8]| b.iter().fold(0, |a, v| a << 8 | usize::from(*v));
    takes(12);
    tcp.write_all(b"RFB 003.008\n").unwrap();
    takes(2);
    tcp.write_all(&[2]).unwrap();
    let challenge: [u8; 16] = takes(16).try_into().unwrap();
    tcp.write_all(&vncauth::response(SECRET.as_bytes(), &challenge))
        .unwrap();
    assert_eq!(takes(4), [0; 4]);
    tcp.write_all(&[1]).unwrap();
    let init = takes(24);
    takes(number(&init[20..]));
    // ZRLE, then CopyRect.
    tcp.write_all(&[2, 0, 0, 2, 0, 0, 0, 16, 0, 0, 0, 1])
        .unwrap();
    let mut ask = vec![3, 0, 0, 0, 0, 0];
    ask.extend_from_slice(&init[..4]);
    loop {
        tcp.write_all(&ask).unwrap();
        ask[1] = 1;
        let head = takes(4);
        assert_eq!(head[0], 0);
        for _ in 0..number(&head[2..]) {
            let r = takes(12);
            let len = match number(&r[8..]) {
                0 => number(&r[4..6]) * number(&r[6..8]) * 4,
                1 => 4,
                16 => number(&takes(4)),
                other => panic!("encoding {other}"),
            };
            takes(len);
            seen[1].fetch_add(len as u64, Ordering::SeqCst);
        }
        seen[0].fetch_add(1, Ordering::SeqCst);
    }
}
