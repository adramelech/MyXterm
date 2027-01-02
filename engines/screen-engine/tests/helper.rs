//! The whole helper on a real port of this computer, with a screen and a desk that exist only in the test.

#[path = "../../../crates/rfb-server/tests/fake/mod.rs"]
mod fake;

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use fake::Fake;
use myxterm_keysym::named;
use myxterm_picture::View;
use myxterm_rfb::messages::{encoding, key_event, pointer_event};
use myxterm_rfb::vncauth;
use myxterm_screen::fake::{Did, FakeDesk, Stage};
use myxterm_screen::input::{Button, Held as Down, Rules};
use myxterm_screen::keys::Stroke;
use myxterm_screen::{Away as Gone, Hand, Monitor, Source};
use myxterm_screen_engine::door::WRONG;
use myxterm_screen_engine::keeper::{self, App, Back, EVENTS, WORDS, Word};
use myxterm_screen_engine::system::{Sys, System, Wake};
use myxterm_screen_share::pipe::{Away, Command, End, Event, Held, Ours, Password, VERSION};
use myxterm_screen_share::plan::{Plan, USUAL, Way};

const SECRET: &str = "k3xq9vma";
const GREY: [u8; 4] = [0x60, 0x60, 0x60, 0];

struct Fakes {
    stage: Stage,
    desk: FakeDesk,
    monitors: Mutex<Vec<Monitor>>,
    /// The monitors that were looked at.
    looked: Mutex<Vec<isize>>,
    hands: AtomicU32,
    sources: AtomicU32,
    released: Mutex<Vec<Down>>,
    /// Whose program was asked for.
    asked: Mutex<Vec<SocketAddr>>,
    lock_unknown: AtomicBool,
    wake: Mutex<Option<Wake>>,
}

impl System for Fakes {
    fn monitors(&self) -> Vec<Monitor> {
        self.monitors.lock().unwrap().clone()
    }
    fn source(&self, m: &Monitor) -> Box<dyn Source> {
        self.looked.lock().unwrap().push(m.id);
        self.sources.fetch_add(1, Ordering::SeqCst);
        Box::new(self.stage.source())
    }
    fn hand(&self, m: &Monitor, wake: Wake) -> Option<Box<dyn Hand>> {
        self.hands.fetch_add(1, Ordering::SeqCst);
        *self.wake.lock().unwrap() = Some(wake);
        Some(Box::new(Rules::new(self.desk.clone(), m.clone())))
    }
    fn ours(&self, _: Ours) {}
    fn knows_lock(&self) -> bool {
        !self.lock_unknown.load(Ordering::SeqCst)
    }
    fn program(&self, at: SocketAddr, then: SystemTime) -> Option<String> {
        assert!(then.elapsed().unwrap() < Duration::from_secs(20));
        self.asked.lock().unwrap().push(at);
        Some("ssh\u{202e}.exe".into())
    }
    fn release(&self, held: &Down) {
        self.released.lock().unwrap().push(held.clone());
    }
}

/// The app, played by the test.
struct Helper {
    fakes: Arc<Fakes>,
    app: Option<Arc<App>>,
    back: Back,
    events: Receiver<Event>,
    thread: Option<JoinHandle<End>>,
    /// The app's UI thread says that its bar is there.
    beats: Arc<AtomicBool>,
    port: u16,
}

fn password() -> Password {
    Password::new(SECRET).unwrap()
}

fn painted((w, h): (u16, u16), seed: u32) -> Vec<u8> {
    let mut state = seed | 1;
    (0..usize::from(w) * usize::from(h))
        .flat_map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            [
                (state >> 24) as u8,
                (state >> 16) as u8,
                (state >> 8) as u8,
                0,
            ]
        })
        .collect()
}

fn monitor(id: isize, (width, height): (u16, u16)) -> Monitor {
    Monitor {
        id,
        device: format!("screen {id}"),
        x: if id == 1 { 0 } else { width.into() },
        y: 0,
        width,
        height,
        first: id == 1,
    }
}

impl Helper {
    fn silent(size: (u16, u16)) -> Helper {
        let fakes = Arc::new(Fakes {
            stage: Stage::new(size.0, size.1),
            desk: FakeDesk::new(),
            // The main one is the second.
            monitors: Mutex::new(vec![monitor(2, size), monitor(1, size)]),
            looked: Mutex::default(),
            hands: AtomicU32::new(0),
            sources: AtomicU32::new(0),
            released: Mutex::default(),
            asked: Mutex::default(),
            lock_unknown: AtomicBool::new(false),
            wake: Mutex::default(),
        });
        let (to, words) = sync_channel(WORDS);
        let (say, events) = sync_channel(EVENTS);
        let (system, here): (Sys, SyncSender<Word>) = (Arc::clone(&fakes) as Sys, to.clone());
        let back = Back::default();
        let read = back.clone();
        let thread = std::thread::spawn(move || keeper::run(&words, &here, &say, &system, &read));
        let app = Arc::new(App(to));
        // Nothing may come before the first words.
        let beats = Arc::new(AtomicBool::new(false));
        let (weak, on) = (Arc::downgrade(&app), Arc::clone(&beats));
        std::thread::spawn(move || {
            while let Some(app) = weak.upgrade() {
                if on.load(Ordering::SeqCst) {
                    let _ = app.0.send(Word::App(Command::Beat));
                }
                drop(app);
                std::thread::sleep(Duration::from_millis(500));
            }
        });
        let h = Helper {
            fakes,
            app: Some(app),
            back,
            events,
            thread: Some(thread),
            beats,
            port: 0,
        };
        h.say(Command::Hello(VERSION));
        assert_eq!(h.hears(), Event::Hello(VERSION));
        h
    }

    fn new(size: (u16, u16)) -> Helper {
        Helper::on(size, None)
    }

    fn on(size: (u16, u16), monitor: Option<i64>) -> Helper {
        let mut h = Helper::silent(size);
        // The system chooses a free port: only the pipe refuses 0.
        let plan = Plan {
            way: Way::ThisComputer,
            port: 0,
            monitor,
            stop_after: USUAL,
        };
        h.say(Command::Start(plan, password()));
        let Event::Listening(port) = h.hears() else {
            panic!("no door");
        };
        h.port = port;
        h.beats.store(true, Ordering::SeqCst);
        h
    }

    fn say(&self, c: Command) {
        let app = self.app.as_ref().unwrap();
        self.back.read(&c);
        assert!(app.0.send(Word::App(c)).is_ok(), "the helper ended");
    }

    fn hears(&self) -> Event {
        self.hears_within(20)
    }

    fn hears_within(&self, secs: u64) -> Event {
        self.events
            .recv_timeout(Duration::from_secs(secs))
            .expect("the helper says something")
    }

    fn quiet(&self, so_long: f64) {
        let e = self.events.recv_timeout(Duration::from_secs_f64(so_long));
        assert!(e.is_err(), "unexpected: {e:?}");
    }

    /// Every right use ends the password.
    fn knock(&self) -> u64 {
        assert_eq!(self.hears(), Event::Used);
        match self.hears() {
            Event::Knock { guest, ip, program } => {
                assert_eq!(program.unwrap().name(), "ssh?.exe");
                assert_eq!(ip, Ipv4Addr::LOCALHOST);
                guest
            }
            other => panic!("{other:?} instead of a knock"),
        }
    }

    fn let_in(&self) -> (u64, Client) {
        self.say(Command::NewPassword(password()));
        // The commands and the guest come by different ways.
        std::thread::sleep(Duration::from_millis(100));
        let mut c = Client::knocks(self.port, SECRET);
        let id = self.knock();
        let asked = self.fakes.asked.lock().unwrap().last().copied();
        assert_eq!(asked, c.tcp.local_addr().ok());
        self.say(Command::Answer {
            guest: id,
            look: true,
        });
        assert_eq!(self.hears(), Event::In(id));
        if self.beats.load(Ordering::SeqCst) {
            // Until the first word of the app everything is grey, and nobody gets control.
            self.say(Command::Beat);
        }
        c.enters();
        (id, c)
    }

    fn in_control(&self) -> (u64, Client) {
        let (id, c) = self.let_in();
        self.say(Command::Control(Some(id)));
        // The guest's events are passed on from here on.
        until(|| self.fakes.hands.load(Ordering::SeqCst) == 1);
        std::thread::sleep(Duration::from_millis(100));
        (id, c)
    }

    fn end(&mut self) -> End {
        self.thread.take().unwrap().join().expect("no panic")
    }
}

fn until(mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "never happened");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A VNC program.
struct Client {
    tcp: TcpStream,
    fake: Fake,
    /// Every byte since the challenge.
    after: Vec<u8>,
}

impl Client {
    /// Up to the answer to the challenge.
    fn knocks(port: u16, password: &str) -> Client {
        let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).expect("the door is open");
        tcp.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut c = Client {
            tcp,
            fake: Fake::new(1, 1),
            after: Vec::new(),
        };
        assert_eq!(c.takes(12), b"RFB 003.008\n");
        c.says(b"RFB 003.008\n");
        assert_eq!(c.takes(2), [1, 2]);
        c.says(&[2]);
        let challenge: [u8; 16] = c.takes(16).try_into().unwrap();
        c.after.clear();
        c.says(&vncauth::response(password.as_bytes(), &challenge));
        c
    }

    fn says(&mut self, b: &[u8]) {
        self.tcp.write_all(b).expect("the helper reads");
    }

    fn takes(&mut self, n: usize) -> Vec<u8> {
        let mut b = vec![0; n];
        self.tcp.read_exact(&mut b).expect("the helper writes");
        self.after.extend_from_slice(&b);
        b
    }

    fn number(b: &[u8]) -> usize {
        b.iter().fold(0, |a, v| a << 8 | usize::from(*v))
    }

    /// After the person's yes.
    fn enters(&mut self) {
        assert_eq!(self.takes(4), [0; 4]);
        self.says(&[1]);
        let init = self.takes(24);
        let name = Self::number(&init[20..]);
        assert_eq!(self.takes(name), b"MyXterm");
        self.fake = Fake::new(
            Self::number(&init[..2]) as u16,
            Self::number(&init[2..4]) as u16,
        );
    }

    /// The reason for a no.
    fn refused(&mut self) -> String {
        assert_eq!(self.takes(4), [0, 0, 0, 1]);
        let n = Self::number(&self.takes(4));
        let why = String::from_utf8(self.takes(n)).unwrap();
        assert!(self.over());
        why
    }

    /// Nothing more comes, and the connection is closed.
    fn over(&mut self) -> bool {
        match self.tcp.read(&mut [0; 1]) {
            Ok(n) => n == 0,
            Err(e) => e.kind() == ErrorKind::ConnectionReset,
        }
    }

    fn nothing_comes(&mut self, so_long: f64) {
        let t = Duration::from_secs_f64(so_long);
        self.tcp.set_read_timeout(Some(t)).unwrap();
        let r = self.tcp.read(&mut [0; 1]);
        let kind = r.expect_err("a byte came").kind();
        assert!(matches!(kind, ErrorKind::WouldBlock | ErrorKind::TimedOut));
        let t = Duration::from_secs(20);
        self.tcp.set_read_timeout(Some(t)).unwrap();
    }

    fn asks(&mut self, incremental: bool) {
        let b = self.fake.asks(incremental);
        self.says(&b);
    }

    fn zrle(&mut self) {
        self.says(&Fake::says_encodings(&[
            encoding::ZRLE,
            encoding::COPY_RECT,
        ]));
    }

    /// One whole update, in Raw or ZRLE.
    fn update(&mut self) {
        let mut all = self.takes(4);
        assert_eq!(all[0], 0);
        for _ in 0..Self::number(&all[2..4]) {
            let head = self.takes(12);
            let n = |at: usize| Self::number(&head[at..at + 2]);
            let (w, h, kind) = (n(4), n(6), Self::number(&head[8..]));
            all.extend(head.clone());
            let len = match kind {
                0 => w * h * 4,
                1 => 4,
                16 => {
                    let len = self.takes(4);
                    all.extend_from_slice(&len);
                    Self::number(&len)
                }
                other => panic!("encoding {other}"),
            };
            all.extend(self.takes(len));
        }
        self.after.clear();
        self.fake.reads(&all);
    }

    fn sees(&self, pixel: [u8; 4]) -> bool {
        self.fake
            .pixels
            .iter()
            .all(|p| *p == self.fake.expect(&pixel))
    }

    /// Asks and reads until this is what it has.
    fn comes_to_see(&mut self, size: (u16, u16), pixels: &[u8]) {
        let view = View::new(size.0, size.1, usize::from(size.0) * 4, pixels).unwrap();
        for _ in 0..20 {
            self.asks(true);
            self.update();
            let same = (0..size.1).all(|y| {
                let whole = myxterm_picture::Rect::new(0, 0, size.0, size.1);
                let from = usize::from(y) * usize::from(size.0);
                view.row(whole, y)
                    .chunks(4)
                    .zip(&self.fake.pixels[from..])
                    .all(|(a, b)| self.fake.expect(a) == *b)
            });
            if same {
                return;
            }
        }
        panic!("the picture never came");
    }
}

#[test]
fn nothing_of_the_screen_before_the_yes() {
    let size = (200, 130);
    let h = Helper::new(size);
    let picture = painted(size, 7);
    h.fakes.stage.show(&picture);
    let mut c = Client::knocks(h.port, SECRET);
    let guest = h.knock();
    c.nothing_comes(0.5);
    assert!(c.after.is_empty());
    assert_eq!(h.fakes.sources.load(Ordering::SeqCst), 0);
    h.say(Command::Answer { guest, look: true });
    assert_eq!(h.hears(), Event::In(guest));
    c.enters();
    c.zrle();
    c.comes_to_see(size, &picture);
    let next = painted(size, 8);
    h.fakes.stage.show(&next);
    c.comes_to_see(size, &next);
    // No change, no answer; and still no hand.
    c.asks(true);
    c.nothing_comes(0.7);
    assert_eq!(h.fakes.hands.load(Ordering::SeqCst), 0);
}

#[test]
fn a_no_is_asked_once() {
    let h = Helper::new((64, 64));
    let mut c = Client::knocks(h.port, SECRET);
    let guest = h.knock();
    h.say(Command::Answer { guest, look: false });
    assert!(c.refused().contains("didn't let you in"));
    assert_eq!(h.hears(), Event::Left(guest));
    // The password is used up, and only the person makes a new one.
    assert!(Client::knocks(h.port, SECRET).refused().contains("Wrong"));
    h.quiet(0.3);
    h.say(Command::NewPassword(Password::new("another1").unwrap()));
    std::thread::sleep(Duration::from_millis(100));
    let _c = Client::knocks(h.port, "another1");
    h.knock();
}

#[test]
fn a_full_house() {
    let h = Helper::new((64, 64));
    let three = [h.let_in(), h.let_in(), h.let_in()];
    h.say(Command::NewPassword(password()));
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        Client::knocks(h.port, SECRET)
            .refused()
            .contains("didn't let you in")
    );
    // Nobody is asked, and the password isn't used up: when somebody goes it is good (code review S10).
    h.quiet(0.2);
    let [(first, c), ..] = three;
    drop(c);
    assert_eq!(h.hears(), Event::Left(first));
    std::thread::sleep(Duration::from_millis(100));
    let _c = Client::knocks(h.port, SECRET);
    h.knock();
}

/// Code review S8: a full queue of a guest's keys, and "Take back" behind them.
#[test]
fn nothing_is_pressed_after_take_back() {
    let h = Helper::new((64, 64));
    let (guest, _c) = h.in_control();
    let app = h.app.as_ref().unwrap();
    h.fakes.desk.did();
    // The word is counted when it is read, not when its turn comes.
    h.back.read(&Command::Control(None));
    for _ in 0..100 {
        let key = Word::Key {
            id: guest,
            sym: b'a'.into(),
            down: true,
        };
        assert!(app.0.send(key).is_ok());
    }
    assert!(app.0.send(Word::App(Command::Control(None))).is_ok());
    assert_eq!(h.hears(), Event::Closed);
    assert!(!a_key(&h.fakes.desk.did(), true));
    // And it can be given again.
    h.say(Command::Control(Some(guest)));
    until(|| h.fakes.hands.load(Ordering::SeqCst) == 2);
}

/// The helper doesn't wait for the app here (code review S7).
#[test]
fn a_locked_screen_ends_control_at_once() {
    for why in [Gone::Locked, Gone::OtherSession] {
        let h = Helper::new((64, 64));
        let (_, mut c) = h.in_control();
        hold(&h, &mut c);
        h.fakes.stage.away(Some(why));
        until(|| {
            h.events
                .recv_timeout(Duration::from_secs(5))
                .is_ok_and(|e| e == Event::Closed)
        });
        everything_let_go(&h);
    }
}

#[test]
fn who_goes_while_the_person_thinks() {
    let h = Helper::new((64, 64));
    let c = Client::knocks(h.port, SECRET);
    let guest = h.knock();
    drop(c);
    assert_eq!(h.hears(), Event::Left(guest));
    // Too late.
    h.say(Command::Answer { guest, look: true });
    h.quiet(0.3);
    assert_eq!(h.fakes.sources.load(Ordering::SeqCst), 0);
}

#[test]
fn wrong_passwords() {
    let h = Helper::new((64, 64));
    let port = h.port;
    for _ in 0..WRONG / 5 {
        let five: Vec<_> = (0..5)
            .map(|_| std::thread::spawn(move || Client::knocks(port, "wrong").refused()))
            .collect();
        for one in five {
            assert!(one.join().unwrap().contains("Wrong"));
        }
    }
    assert_eq!(h.hears(), Event::Used);
    // Now the right one is as wrong as the others, and nobody is asked.
    assert!(Client::knocks(port, SECRET).refused().contains("Wrong"));
    h.quiet(0.1);
    h.say(Command::NewPassword(password()));
    std::thread::sleep(Duration::from_millis(100));
    let _c = Client::knocks(port, SECRET);
    h.knock();
}

#[test]
fn who_looks_moves_nothing() {
    let h = Helper::new((64, 64));
    let (_, mut c) = h.let_in();
    c.says(&key_event(true, u32::from('a')));
    c.says(&pointer_event(1, 5, 5));
    h.quiet(0.4);
    assert!(h.fakes.desk.did().is_empty());
    assert_eq!(h.fakes.hands.load(Ordering::SeqCst), 0);
}

fn a_key(d: &[Did], down: bool) -> bool {
    d.iter()
        .any(|d| matches!(d, Did::Stroke(Stroke::Key(k, x)) if k.code == b'A' && *x == down))
}

/// Whatever ends it, the letter and the button are let go, and the app hears it.
fn everything_let_go(h: &Helper) {
    let mut did = Vec::new();
    until(|| {
        did.extend(h.fakes.desk.did());
        a_key(&did, false) && did.contains(&Did::Button(Button::Left, false))
    });
}

fn hold(h: &Helper, c: &mut Client) {
    c.says(&key_event(true, u32::from('a')));
    c.says(&pointer_event(1, 5, 5));
    until(|| {
        h.fakes
            .desk
            .desktop()
            .did
            .contains(&Did::Button(Button::Left, true))
    });
    let held = Held {
        keys: vec![(b'A', false)],
        buttons: 0,
    };
    assert_eq!(h.hears(), Event::Held(held.clone()));
    assert_eq!(h.hears(), Event::Held(Held { buttons: 1, ..held }));
    assert!(a_key(&h.fakes.desk.did(), true));
}

#[test]
fn control_is_taken_back() {
    let h = Helper::new((64, 64));
    let (_, mut c) = h.in_control();
    hold(&h, &mut c);
    h.say(Command::Control(None));
    everything_let_go(&h);
    assert_eq!(h.hears(), Event::Held(Held::default()));
    assert_eq!(h.hears(), Event::Closed);
    c.says(&key_event(true, named::RETURN));
    h.quiet(0.3);
    assert!(h.fakes.desk.did().is_empty());
}

/// The key of the person at the computer: nothing of the app has to work for it.
#[test]
fn the_person_takes_back_without_the_app() {
    let h = Helper::new((64, 64));
    let (_, mut c) = h.in_control();
    hold(&h, &mut c);
    h.fakes.desk.desktop().person.back = true;
    (h.fakes.wake.lock().unwrap().as_ref().unwrap())();
    assert_eq!(h.hears(), Event::Held(Held::default()));
    assert_eq!(h.hears(), Event::Closed);
    c.says(&key_event(true, named::RETURN));
    h.quiet(0.3);
    assert!(h.fakes.desk.did().is_empty());
}

/// At once, and not with the next word of an app that hangs.
#[test]
fn the_hand_wakes_the_helper() {
    let h = Helper::new((64, 64));
    let _guest = h.in_control();
    h.beats.store(false, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(600));
    h.fakes.desk.desktop().person.back = true;
    (h.fakes.wake.lock().unwrap().as_ref().unwrap())();
    assert_eq!(h.hears_within(2), Event::Closed);
}

#[test]
fn a_guest_goes_with_keys_down() {
    let h = Helper::new((64, 64));
    let (id, mut c) = h.in_control();
    hold(&h, &mut c);
    drop(c);
    everything_let_go(&h);
    assert_eq!(h.hears(), Event::Held(Held::default()));
    assert_eq!(h.hears(), Event::Closed);
    assert_eq!(h.hears(), Event::Left(id));
}

#[test]
fn the_app_goes_with_keys_down() {
    let mut h = Helper::new((64, 64));
    let (_, mut c) = h.in_control();
    hold(&h, &mut c);
    h.app = None;
    everything_let_go(&h);
    assert_eq!(h.end(), End::NoApp);
    until(|| c.over());
}

#[test]
fn the_end() {
    let mut h = Helper::new((64, 64));
    let (_, mut c) = h.in_control();
    hold(&h, &mut c);
    h.say(Command::End);
    everything_let_go(&h);
    assert_eq!(h.hears(), Event::Held(Held::default()));
    assert_eq!(h.hears(), Event::Closed);
    assert_eq!(h.hears(), Event::Ended(End::Asked));
    assert_eq!(h.end(), End::Asked);
    until(|| c.over());
    until(|| TcpStream::connect((Ipv4Addr::LOCALHOST, h.port)).is_err());
}

#[test]
fn an_app_that_hangs() {
    let size = (64, 64);
    let mut h = Helper::new(size);
    let picture = painted(size, 3);
    h.fakes.stage.show(&picture);
    let (_, mut c) = h.in_control();
    c.comes_to_see(size, &picture);
    hold(&h, &mut c);
    h.beats.store(false, Ordering::SeqCst);
    let began = Instant::now();
    // 3 s of silence come first; then 5 s without a word from the app.
    assert_eq!(h.hears(), Event::Held(Held::default()));
    everything_let_go(&h);
    assert_eq!(h.hears(), Event::Away(Some(Away::App)));
    assert!(began.elapsed() < Duration::from_secs(6));
    c.asks(true);
    c.update();
    assert!(c.sees(GREY));
    // The screen changes; nobody hears of it.
    h.fakes.stage.show(&painted(size, 4));
    c.asks(true);
    c.nothing_comes(1.0);
    assert_eq!(h.hears(), Event::Closed);
    assert_eq!(h.hears(), Event::Ended(End::NoApp));
    assert!(began.elapsed() < Duration::from_secs(17));
    assert_eq!(h.end(), End::NoApp);
}

#[test]
fn a_secret_on_the_screen() {
    let size = (130, 70);
    let h = Helper::new(size);
    let (before, secret, after) = (painted(size, 1), painted(size, 2), painted(size, 3));
    h.fakes.stage.show(&before);
    let (_, mut c) = h.let_in();
    c.zrle();
    c.comes_to_see(size, &before);
    h.say(Command::Secret(true));
    assert_eq!(h.hears(), Event::Away(Some(Away::App)));
    // The app shows it only after this answer, which always comes.
    assert_eq!(h.hears(), Event::Covered);
    h.fakes.stage.show(&secret);
    c.asks(true);
    c.update();
    assert!(c.sees(GREY));
    c.asks(true);
    c.nothing_comes(0.8);
    h.fakes.stage.show(&after);
    h.say(Command::Secret(false));
    assert_eq!(h.hears(), Event::Away(None));
    // That question is still open, and its answer is the first picture after the grey.
    c.update();
    c.comes_to_see(size, &{
        // One more change, so that there is an answer to wait for.
        let last = painted(size, 5);
        h.fakes.stage.show(&last);
        last
    });
}

#[test]
fn the_screen_goes_away_and_comes_back() {
    let size = (100, 100);
    let h = Helper::new(size);
    let picture = painted(size, 9);
    h.fakes.stage.show(&picture);
    let (_, mut c) = h.in_control();
    c.comes_to_see(size, &picture);
    hold(&h, &mut c);
    h.fakes.stage.away(Some(Gone::SecureDesktop));
    everything_let_go(&h);
    assert_eq!(h.hears(), Event::Held(Held::default()));
    assert_eq!(h.hears(), Event::Away(Some(Away::Question)));
    c.asks(true);
    c.update();
    assert!(c.sees(GREY));
    h.fakes.stage.away(None);
    assert_eq!(h.hears(), Event::Away(None));
    // Nothing changed on the screen meanwhile, but the guest gets it again.
    c.comes_to_see(size, &picture);
}

/// Code review C2: no other monitor takes the place of the one that was given, neither for the chosen one nor for the main
/// one that nobody chose.
#[test]
fn the_monitor_goes_away() {
    for (chosen, id, other) in [(Some(2), 2, 1), (None, 1, 2)] {
        let size = (64, 64);
        let mut h = Helper::on(size, chosen);
        let (guest, mut c) = h.in_control();
        c.zrle();
        let picture = painted(size, 7);
        h.fakes.stage.show(&picture);
        c.comes_to_see(size, &picture);
        // For a moment there is none at all: grey, not over.
        h.fakes.monitors.lock().unwrap().clear();
        h.fakes.stage.away(Some(Gone::Changed));
        assert_eq!(h.hears(), Event::Away(Some(Away::Failed)));
        let mut left = monitor(other, size);
        left.first = true;
        *h.fakes.monitors.lock().unwrap() = vec![left];
        let mut last = h.hears();
        // Control ends with it.
        while matches!(last, Event::Closed | Event::Held(_)) || last == Event::Left(guest) {
            last = h.hears();
        }
        assert_eq!(last, Event::Ended(End::NoScreen));
        assert_eq!(h.end(), End::NoScreen);
        assert!(c.over() || c.over());
        assert!(h.fakes.looked.lock().unwrap().iter().all(|m| *m == id));
    }
}

/// The system may give the number of a monitor to another one, after sleep or at a dock. That one was never given.
#[test]
fn another_monitor_with_the_same_number() {
    let size = (64, 64);
    let changed = |f: fn(&mut Monitor)| {
        let h = Helper::on(size, Some(1));
        let (_, mut c) = h.let_in();
        c.zrle();
        let picture = painted(size, 7);
        h.fakes.stage.show(&picture);
        c.comes_to_see(size, &picture);
        f(h.fakes
            .monitors
            .lock()
            .unwrap()
            .iter_mut()
            .find(|m| m.id == 1)
            .unwrap());
        h.fakes.stage.away(Some(Gone::Changed));
        (h, c)
    };
    let another: [fn(&mut Monitor); 2] = [|m| m.device = "screen 3".into(), |m| m.x += 64];
    for f in another {
        let (mut h, mut c) = changed(f);
        while h.hears() != Event::Ended(End::NoScreen) {}
        assert_eq!(h.end(), End::NoScreen);
        assert!(c.over() || c.over());
    }
    // Only its size: it is the same one, and goes on.
    let (h, _c) = changed(|m| m.width = 80);
    until(|| h.fakes.sources.load(Ordering::SeqCst) >= 3);
    h.quiet(0.3);
}

#[test]
fn nobody_looks_without_a_guest() {
    let h = Helper::new((64, 64));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(h.fakes.stage.looked(), 0);
    let (id, c) = h.let_in();
    until(|| h.fakes.stage.looked() > 0);
    drop(c);
    assert_eq!(h.hears(), Event::Left(id));
    std::thread::sleep(Duration::from_millis(700));
    let looked = h.fakes.stage.looked();
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(h.fakes.stage.looked(), looked);
}

#[test]
fn whole_pictures_without_end() {
    let h = Helper::new((64, 64));
    let (_, mut c) = h.let_in();
    let began = Instant::now();
    let mut came = 0;
    while began.elapsed() < Duration::from_millis(2500) {
        c.asks(false);
        c.update();
        came += 1;
    }
    // Two at once, then two a second.
    assert!((4..=7).contains(&came), "{came}");
}

#[test]
fn a_guest_who_never_reads() {
    let size = (2600, 1600);
    let h = Helper::new(size);
    h.fakes.stage.show(&painted(size, 1));
    let (id, mut c) = h.let_in();
    c.asks(false);
    let began = Instant::now();
    // 10 s after the last byte that found room; the system may make more room for a while.
    assert_eq!(h.hears_within(90), Event::Left(id));
    assert!(began.elapsed() >= Duration::from_secs(9));
}

#[test]
fn nonsense_after_the_sign_in() {
    let h = Helper::new((64, 64));
    let (id, mut c) = h.let_in();
    c.says(&[250; 20]);
    assert_eq!(h.hears(), Event::Left(id));
    assert!(c.over());
}

#[test]
fn a_helper_that_only_lets_go() {
    let mut h = Helper::silent((64, 64));
    let keys = vec![(0xa3, true), (b'A', false)];
    let app = Arc::clone(h.app.as_ref().unwrap());
    let held = Held { keys, buttons: 5 };
    let _ = app.0.send(Word::App(Command::Release(held)));
    assert_eq!(h.hears(), Event::Ended(End::Asked));
    assert_eq!(h.end(), End::Asked);
    let released = h.fakes.released.lock().unwrap();
    assert_eq!(released.len(), 1);
    assert_eq!((released[0].keys.len(), released[0].buttons), (2 + 8, 5));
    assert!(released[0].keys[0].extended);
    // Both Shift, Ctrl, Alt and Windows keys, whatever the list says.
    for code in [0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0x5b, 0x5c] {
        assert!(released[0].keys.iter().any(|k| k.code == code), "{code:x}");
    }
    assert_eq!(h.fakes.sources.load(Ordering::SeqCst), 0);
    assert_eq!(h.fakes.hands.load(Ordering::SeqCst), 0);
}

#[test]
fn only_the_app_beside_it_starts_it() {
    use myxterm_screen_engine::parent::{fits, is_the_app};
    // The test program isn't MyXterm.
    assert!(!is_the_app());
    let dir = std::env::temp_dir().join(format!("mx-parent-{}", std::process::id()));
    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let app = if cfg!(windows) {
        "myxterm.exe"
    } else {
        "myxterm"
    };
    let files = [
        dir.join(app),
        dir.join("engine"),
        dir.join("something"),
        other.join(app),
    ];
    for f in &files {
        std::fs::write(f, "").unwrap();
    }
    let [app, own, something, elsewhere] = &files;
    assert!(fits(app, own));
    assert!(!fits(something, own));
    assert!(!fits(elsewhere, own));
    assert!(!fits(&dir.join("gone"), own));
    std::fs::remove_dir_all(&dir).unwrap();

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_myxterm-screen-engine"))
        .arg("--engine")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
}

#[test]
fn a_lock_that_nobody_tells_of_is_said() {
    let h = Helper::silent((64, 64));
    h.fakes.lock_unknown.store(true, Ordering::SeqCst);
    let plan = Plan {
        way: Way::ThisComputer,
        port: 0,
        monitor: None,
        stop_after: USUAL,
    };
    h.say(Command::Start(plan, password()));
    assert_eq!(h.hears(), Event::LockUnknown);
    assert!(matches!(h.hears(), Event::Listening(_)));
}
