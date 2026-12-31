//! Shares the screen of a lab computer for some seconds, plays MyXterm and the guest, and writes down what the guest saw.
//! For people who test, never shipped: it lets the guest in by itself. The helper serves only a program named
//! `myxterm.exe` in its own folder, so this file must be copied there under that name.
//!
//! ```text
//! myxterm SECONDS PICTURE.bmp                 only looks
//! myxterm SECONDS PICTURE.bmp X Y TEXT        gets control, clicks at X, Y of the monitor and types
//! myxterm SECONDS PICTURE.bmp X Y hold        the same, and holds Shift and the left button until the end
//! ```

#[path = "../../../crates/rfb-server/tests/fake/mod.rs"]
mod fake;

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use fake::Fake;
use myxterm_keysym::{from_char, named};
use myxterm_remote_display::supervisor::Update;
use myxterm_rfb::messages::{encoding, key_event, pointer_event};
use myxterm_rfb::vncauth;
use myxterm_screen_share::link::{self, First, Helper};
use myxterm_screen_share::pipe::{Command, Event, Ours, Password};
use myxterm_screen_share::plan::{PORT, Plan, USUAL, Way};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (secs, picture, control) = match args[..] {
        [secs, picture] => (secs, picture, None),
        [secs, picture, x, y, text] => {
            let at = (x.parse().expect("x"), y.parse().expect("y"));
            (secs, picture, Some((at, text.to_owned())))
        }
        _ => return println!("SECONDS PICTURE.bmp [X Y TEXT|hold]"),
    };
    let end = Instant::now() + Duration::from_secs(secs.parse().expect("seconds"));
    let me = std::env::current_exe().expect("a name");
    let file = link::file(&me).expect("the helper is beside this program");
    let password = Password::made().expect("random numbers");
    let plan = Plan {
        way: Way::ThisComputer,
        port: PORT,
        monitor: None,
        stop_after: USUAL,
    };
    let ours = Ours {
        processes: vec![std::process::id()],
        windows: Vec::new(),
    };
    let first = First::Share(ours, plan, password.clone());
    let helper = Helper::spawn(&file, first, Box::new(|| {})).expect("it starts");
    println!("helper {}", helper.pid());
    let (mut beat, mut guest) = (Instant::now(), None);
    let mut plays = control.clone();
    while Instant::now() < end {
        let mut news = Vec::new();
        helper.poll(&mut news);
        for u in news {
            println!("{:?} {u:?}", end.saturating_duration_since(Instant::now()));
            match u {
                Update::Event(Event::Listening(port)) => {
                    let (password, picture) = (password.clone(), picture.to_owned());
                    let plays = plays.take();
                    guest = Some(std::thread::spawn(move || {
                        Guest::plays(port, &password, plays, end, &picture);
                    }));
                }
                Update::Event(Event::Knock { guest, .. }) => {
                    helper.send(&Command::Answer { guest, look: true });
                }
                Update::Event(Event::In(id)) => {
                    helper.send(&Command::Beat);
                    if control.is_some() {
                        helper.send(&Command::Control(Some(id)));
                    }
                }
                Update::Exited(_) => return,
                _ => {}
            }
        }
        if beat.elapsed() > Duration::from_secs(2) {
            beat = Instant::now();
            helper.send(&Command::Beat);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if let Some(g) = guest {
        let _ = g.join();
    }
    helper.disconnect();
    std::thread::sleep(Duration::from_secs(1));
}

struct Guest {
    tcp: TcpStream,
    end: Instant,
    bytes: usize,
}

impl Guest {
    fn plays(
        port: u16,
        password: &Password,
        control: Option<((u16, u16), String)>,
        end: Instant,
        picture: &str,
    ) {
        let tcp = TcpStream::connect(("127.0.0.1", port)).expect("the door is open");
        tcp.set_read_timeout(Some(Duration::from_millis(200)))
            .expect("a time");
        let mut g = Guest { tcp, end, bytes: 0 };
        let Some((mut fake, name)) = g.enters(password) else {
            return println!("the guest didn't get in");
        };
        println!("guest: {} x {}, {name}", fake.width, fake.height);
        let list = [encoding::ZRLE, encoding::COPY_RECT];
        g.says(&Fake::says_encodings(&list));
        let writer = g.tcp.try_clone().expect("a second handle");
        if let Some((at, text)) = control {
            std::thread::spawn(move || hands(writer, at, &text));
        }
        let (mut news, mut second, mut before) = (0u32, Instant::now(), (0, 0));
        loop {
            g.says(&fake.asks(true));
            let Some(all) = g.update() else { break };
            fake.reads(&all);
            news += 1;
            if second.elapsed() > Duration::from_secs(5) {
                second = Instant::now();
                let (n, kb) = (news - before.0, (g.bytes - before.1) / 1024);
                println!("in 5 s: {n} pictures, {kb} KB");
                before = (news, g.bytes);
            }
        }
        println!("{news} pictures, {} KB", g.bytes / 1024);
        println!("{picture}: {:?}", std::fs::write(picture, bmp(&fake)));
    }

    fn enters(&mut self, password: &Password) -> Option<(Fake, String)> {
        self.takes(12)?;
        self.says(b"RFB 003.008\n");
        self.takes(2)?;
        self.says(&[2]);
        let challenge: [u8; 16] = self.takes(16)?.try_into().ok()?;
        self.says(&vncauth::response(password.bytes(), &challenge));
        if self.takes(4)? != [0; 4] {
            return None;
        }
        self.says(&[1]);
        let init = self.takes(24)?;
        let name = self.takes(number(&init[20..]))?;
        let fake = Fake::new(number(&init[..2]) as u16, number(&init[2..4]) as u16);
        Some((fake, String::from_utf8_lossy(&name).into()))
    }

    fn says(&mut self, b: &[u8]) {
        // An end is seen by the next read.
        let _ = self.tcp.write_all(b);
    }

    /// `None`: the time is up, or the connection is over.
    fn takes(&mut self, n: usize) -> Option<Vec<u8>> {
        let (mut b, mut at) = (vec![0; n], 0);
        while at < n {
            match self.tcp.read(&mut b[at..]) {
                Ok(0) => return None,
                Ok(more) => at += more,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if Instant::now() > self.end {
                        return None;
                    }
                }
                Err(_) => return None,
            }
        }
        self.bytes += n;
        Some(b)
    }

    fn update(&mut self) -> Option<Vec<u8>> {
        let mut all = self.takes(4)?;
        for _ in 0..number(&all[2..4]) {
            let head = self.takes(12)?;
            let n = |at: usize| number(&head[at..at + 2]);
            let (w, h, kind) = (n(4), n(6), number(&head[8..]));
            all.extend_from_slice(&head);
            let len = match kind {
                0 => w * h * 4,
                1 => 4,
                _ => {
                    let len = self.takes(4)?;
                    all.extend_from_slice(&len);
                    number(&len)
                }
            };
            all.extend(self.takes(len)?);
        }
        Some(all)
    }
}

fn number(b: &[u8]) -> usize {
    b.iter().fold(0, |a, v| a << 8 | usize::from(*v))
}

/// Not before the helper has the word that this guest has control.
fn hands(mut to: TcpStream, (x, y): (u16, u16), text: &str) {
    std::thread::sleep(Duration::from_secs(2));
    let mut says = |b: &[u8]| {
        let _ = to.write_all(b);
        std::thread::sleep(Duration::from_millis(30));
    };
    says(&pointer_event(0, x, y));
    says(&pointer_event(1, x, y));
    if text == "hold" {
        return says(&key_event(true, named::SHIFT_L));
    }
    says(&pointer_event(0, x, y));
    std::thread::sleep(Duration::from_millis(400));
    for ch in text.chars() {
        let sym = if ch == '|' {
            Some(named::RETURN)
        } else {
            from_char(ch)
        };
        if let Some(sym) = sym {
            says(&key_event(true, sym));
            says(&key_event(false, sym));
        }
    }
}

fn bmp(f: &Fake) -> Vec<u8> {
    let mut out = b"BM".to_vec();
    let size = (f.width * f.height * 4) as i32;
    for v in [54 + size, 0, 54, 40, f.width as i32, -(f.height as i32)] {
        out.extend(v.to_le_bytes());
    }
    for v in [0x0020_0001, 0, 0, 0, 0, 0, 0] {
        out.extend(i32::to_le_bytes(v));
    }
    let shift = |s: u8, max: u16, p: u32| (p >> s & u32::from(max)) as u8;
    for p in &f.pixels {
        let pf = &f.pf;
        out.extend([
            shift(pf.blue_shift, pf.blue_max, *p),
            shift(pf.green_shift, pf.green_max, *p),
            shift(pf.red_shift, pf.red_max, *p),
            0,
        ]);
    }
    out
}
