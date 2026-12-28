//! A stand-in for a server that a remote program has taken over, or that a program floods.

use crate::view::{Notice, View};
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use std::io::{ErrorKind, IoSlice, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const ROOT: u32 = 0x100;
const DAMAGE: u8 = 129;
const XFIXES: u8 = 130;
const RANDR: u8 = 131;

struct Fake {
    s: UnixStream,
    seq: u16,
    atoms: u32,
    /// GetProperty requests.
    properties: Arc<AtomicUsize>,
    /// Requests with this number (major, minor) get an error.
    fail: Arc<Mutex<Option<(u8, u8)>>>,
}

fn put(b: &mut [u8], at: usize, n: u32, bytes: usize) {
    b[at..at + bytes].copy_from_slice(&n.to_le_bytes()[..bytes]);
}

impl Fake {
    fn reply(&mut self, one: u8, fields: &[(usize, u32, usize)], more: &[u8]) {
        let mut b = vec![0; 32];
        (b[0], b[1]) = (1, one);
        put(&mut b, 2, self.seq.into(), 2);
        put(&mut b, 4, more.len() as u32 / 4, 4);
        fields
            .iter()
            .for_each(|(at, n, len)| put(&mut b, *at, *n, *len));
        b.extend(more);
        let _ = self.s.write_all(&b);
    }

    fn login(&mut self) {
        let mut head = [0; 12];
        self.s.read_exact(&mut head).unwrap();
        self.s.read_exact(&mut [0; 20 + 16]).unwrap();
        // One screen, no formats, no depths; keys 8 to 255.
        let mut b = vec![0u8; 8 + 32 + 40];
        (b[0], b[2]) = (1, 11);
        put(&mut b, 6, 18, 2);
        put(&mut b, 12, 0x20_0000, 4);
        put(&mut b, 16, 0x1f_ffff, 4);
        put(&mut b, 26, 65535, 2);
        b[28] = 1;
        (b[34], b[35]) = (8, 255);
        put(&mut b, 40, ROOT, 4);
        self.s.write_all(&b).unwrap();
    }

    /// Works off one request. False: the other side is gone.
    fn one(&mut self) -> bool {
        let mut h = [0; 4];
        if self.s.read_exact(&mut h).is_err() {
            return false;
        }
        let mut words = usize::from(u16::from_le_bytes([h[2], h[3]]));
        if words == 0 {
            let mut l = [0; 4];
            self.s.read_exact(&mut l).unwrap();
            words = u32::from_le_bytes(l) as usize - 1;
        }
        let mut b = vec![0; words * 4 - 4];
        self.s.read_exact(&mut b).unwrap();
        self.seq = self.seq.wrapping_add(1);
        let what = (h[0], h[1]);
        if *self.fail.lock().unwrap() == Some(what) {
            let mut e = [0; 32];
            e[1] = 8;
            put(&mut e, 2, self.seq.into(), 2);
            let _ = self.s.write_all(&e);
            return true;
        }
        let at16 = |at: usize| u32::from(u16::from_le_bytes([b[at], b[at + 1]]));
        match what {
            (14, _) => self.reply(24, &[(16, 300, 2), (18, 200, 2)], &[]),
            (16, _) => {
                self.atoms += 1;
                self.reply(0, &[(8, self.atoms, 4)], &[]);
            }
            (20, _) => {
                self.properties.fetch_add(1, SeqCst);
                self.reply(8, &[(8, 31, 4), (16, 4, 4)], b"name");
            }
            (23 | 38 | 43, _) => self.reply(0, &[], &[]),
            (73, _) => {
                let more = vec![0x55; (at16(8) * at16(10) * 4) as usize];
                self.reply(24, &[], &more);
            }
            (98, _) => {
                let name = &b[4..4 + at16(0) as usize];
                let n = [
                    &b"BIG-REQUESTS"[..],
                    b"DAMAGE",
                    b"XFIXES",
                    b"RANDR",
                    b"XTEST",
                ]
                .iter()
                .position(|e| *e == name)
                .unwrap() as u32;
                self.reply(
                    0,
                    &[
                        (8, 1, 1),
                        (9, 128 + n, 1),
                        (10, 90 + 2 * n, 1),
                        (11, 150, 1),
                    ],
                    &[],
                );
            }
            (101, _) => {
                let more = vec![0; usize::from(b[1]) * 4];
                self.reply(1, &[], &more);
            }
            (128, 0) => self.reply(0, &[(8, 1 << 20, 4)], &[]),
            (DAMAGE | XFIXES | RANDR, 0) => self.reply(0, &[(8, 5, 4)], &[]),
            (XFIXES, 19) => self.reply(0, &[(12, 10, 2), (14, 10, 2)], &[]),
            (RANDR, 16) => self.reply(0, &[(8, 77, 4)], &[]),
            (RANDR, 20 | 21) => self.reply(0, &[], &[]),
            (RANDR, 25) => self.reply(0, &[(16, 1, 2), (18, 1, 2)], &[1, 0, 0, 0, 2, 0, 0, 0]),
            _ => {}
        }
        true
    }

    /// Goes on until nothing has come for a moment.
    fn settle(&mut self) {
        self.s
            .set_read_timeout(Some(Duration::from_millis(60)))
            .unwrap();
        while match self.s.peek_one() {
            Ok(n) => n > 0 && self.one(),
            Err(e) => !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
        } {}
        self.s.set_read_timeout(None).unwrap();
    }

    fn event(&self, kind: u8, fields: &[(usize, u32)]) -> [u8; 32] {
        let mut b = [0; 32];
        b[0] = kind;
        put(&mut b, 2, self.seq.into(), 2);
        fields.iter().for_each(|(at, n)| put(&mut b, *at, *n, 4));
        b
    }

    fn map(&mut self, window: u32, bit: u8) {
        let e = self.event(20 | bit, &[(4, ROOT), (8, window)]);
        self.s.write_all(&e).unwrap();
    }
}

trait Peek {
    fn peek_one(&self) -> std::io::Result<usize>;
}

impl Peek for UnixStream {
    fn peek_one(&self) -> std::io::Result<usize> {
        let mut b = [0u8];
        let (n, _) = rustix::net::recv(self, &mut b[..], rustix::net::RecvFlags::PEEK)?;
        Ok(n)
    }
}

/// A view on a server that does right so far; `then` gets the server.
fn with(then: impl FnOnce(Fake) + Send + 'static) -> (View, Receiver<Notice>) {
    let (ours, s) = UnixStream::pair().unwrap();
    let mut f = Fake {
        s,
        seq: 0,
        atoms: 100,
        properties: Arc::default(),
        fail: Arc::default(),
    };
    std::thread::spawn(move || {
        f.login();
        f.settle();
        then(f);
    });
    let (tell, notices) = channel();
    let tell = Mutex::new(tell);
    let tell = Box::new(move |n| {
        let _ = tell.lock().unwrap().send(n);
    });
    let v = View::open(ours, &[7; 16], (400, 300), tell).unwrap();
    (v, notices)
}

fn wait_for(notices: &Receiver<Notice>, what: Notice, time: Duration) {
    let end = Instant::now() + time;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match notices.recv_timeout(left) {
            Ok(n) if n == what => return,
            Ok(_) => {}
            Err(e) => panic!("no {what:?}: {e}"),
        }
    }
}

const SOON: Duration = Duration::from_secs(5);

#[test]
fn a_right_server_shows_its_window_and_its_picture() {
    let (v, n) = with(|mut f| {
        f.map(0x40_0001, 0);
        while f.one() {}
    });
    wait_for(&n, Notice::Windows, SOON);
    let w = v.windows();
    assert_eq!(
        (w.len(), w[0].title.as_str(), w[0].front),
        (1, "name", true)
    );
    assert_eq!(
        v.with_framebuffer(|f| (f.width(), f.height(), f.data()[5])),
        (400, 300, 0x55)
    );
    v.resize(500, 350);
    wait_for(&n, Notice::Frame, SOON);
    assert_eq!(v.with_framebuffer(|f| (f.width(), f.height())), (500, 350));
}

/// `dbus-launch` in a login script connects and has no window; a splash screen asks no window manager.
#[test]
fn only_a_window_on_the_screen_counts_as_use() {
    let map_notify = |f: &mut Fake, forged: u8, own: u32| {
        let window = 0x40_0001;
        let e = f.event(19 | forged, &[(4, ROOT), (8, window), (12, own)]);
        f.s.write_all(&e).unwrap();
        f.settle();
    };
    let (go, gone) = channel();
    let (v, n) = with(move |mut f| {
        f.settle();
        map_notify(&mut f, 0x80, 1);
        map_notify(&mut f, 0, 0);
        let _ = gone.recv();
        map_notify(&mut f, 0, 1);
        while f.one() {}
    });
    let first = n.recv_timeout(Duration::from_millis(500));
    assert!(!matches!(first, Ok(Notice::Windows)), "a forged event");
    assert!(!v.used());
    go.send(()).unwrap();
    wait_for(&n, Notice::Windows, SOON);
    assert!(v.used());
    assert!(v.windows().is_empty(), "it is in no list");

    let (v, n) = with(|mut f| {
        f.map(0x40_0001, 0);
        while f.one() {}
    });
    wait_for(&n, Notice::Windows, SOON);
    assert!(v.used());
}

#[test]
fn a_server_that_stops_answering_holds_nobody_up() {
    let (v, n) = with(|mut f| {
        f.map(0x40_0001, 0);
        std::thread::sleep(Duration::from_secs(4)); // open, but silent
    });
    let begin = Instant::now();
    while begin.elapsed() < Duration::from_millis(800) {
        let t = Instant::now();
        v.windows();
        v.with_framebuffer(|_| ());
        v.resize(600, 400);
        v.input(vec![myxterm_vnc::proto::Command::ReleaseAll]);
        assert!(t.elapsed() < Duration::from_millis(50), "{:?}", t.elapsed());
        std::thread::sleep(Duration::from_millis(5));
    }
    wait_for(&n, Notice::Ended, Duration::from_millis(2500));
    assert!(
        begin.elapsed() < Duration::from_secs(3),
        "the limit, not the server's end"
    );
}

#[test]
fn forged_events_are_nobodys_window() {
    let (v, n) = with(|mut f| {
        f.map(0x40_0001, 0x80);
        f.map(ROOT, 0);
        f.map(0x40_0002, 0);
        f.settle();
        // Another program says that this window is gone, and then the server does.
        let gone = [(4, ROOT), (8, 0x40_0002)];
        let forged = f.event(18 | 0x80, &gone);
        f.s.write_all(&forged).unwrap();
        f.settle();
        f.map(0x40_0003, 0);
        f.settle();
        let real = f.event(17, &gone);
        f.s.write_all(&real).unwrap();
        while f.one() {}
    });
    let ids = || v.windows().iter().map(|w| w.id).collect::<Vec<_>>();
    wait_for(&n, Notice::Windows, SOON);
    assert_eq!(ids(), [0x40_0002]);
    wait_for(&n, Notice::Windows, SOON);
    assert_eq!(ids(), [0x40_0002, 0x40_0003]);
    wait_for(&n, Notice::Windows, SOON);
    assert_eq!(ids(), [0x40_0003]);
}

/// Kilobytes this process had in memory at most.
fn most() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

#[test]
fn a_storm_of_titles_costs_little() {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let before = most();
    let (v, n) = with(move |mut f| {
        f.properties = count;
        f.map(0x40_0001, 0);
        f.settle();
        let one = f.event(28, &[(4, 0x40_0001), (8, 39)]);
        let mut to = f.s.try_clone().unwrap();
        let storm = std::thread::spawn(move || {
            let some = one.repeat(100);
            for _ in 0..5_000 {
                if to.write_all(&some).is_err() {
                    return;
                }
            }
        });
        // Answers would be written into the middle of the storm's events, so only the end is looked at.
        storm.join().unwrap();
        while f.one() {}
    });
    wait_for(&n, Notice::Windows, SOON);
    std::thread::sleep(Duration::from_millis(700));
    v.windows();
    assert!(asked.load(SeqCst) < 60, "{} looks", asked.load(SeqCst));
    assert!(most() < before + 100_000, "{} -> {} KB", before, most());
}

#[test]
fn events_without_end_end_the_connection() {
    let before = most();
    let (_v, n) = with(|mut f| {
        let some = f.event(28, &[(4, 0x40_0001), (8, 39)]).repeat(1000);
        // The answer to the MapRequest's questions never comes, so nothing takes them.
        f.map(0x40_0001, 0);
        while f.s.write_all(&some).is_ok() {}
    });
    wait_for(&n, Notice::Ended, SOON);
    assert!(most() < before + 100_000, "{} -> {} KB", before, most());
}

#[test]
fn answers_nobody_asked_for_end_the_connection() {
    for words in [0u32, 1 << 20, u32::MAX / 4] {
        let (_v, n) = with(move |mut f| {
            f.seq = f.seq.wrapping_add(9);
            f.reply(0, &[(4, words, 4)], &[]);
            while f.one() {}
        });
        wait_for(&n, Notice::Ended, Duration::from_millis(900));
    }
}

#[test]
fn descriptors_that_come_along_are_closed() {
    let (mut mine, sent) = UnixStream::pair().unwrap();
    mine.set_read_timeout(Some(SOON)).unwrap();
    let (_v, n) = with(move |mut f| {
        for _ in 0..100 {
            let e = f.event(20, &[(4, 1), (8, 0x40_0009)]);
            let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
            let mut with = SendAncillaryBuffer::new(&mut space);
            let fds = [sent.as_fd(); 4];
            assert!(with.push(SendAncillaryMessage::ScmRights(&fds)));
            sendmsg(&f.s, &[IoSlice::new(&e)], &mut with, SendFlags::empty()).unwrap();
        }
        f.settle();
        drop(sent);
        f.map(0x40_0001, 0);
        while f.one() {}
    });
    wait_for(&n, Notice::Windows, SOON);
    assert_eq!(
        mine.read(&mut [0]).unwrap(),
        0,
        "somebody still holds one of them"
    );
}

#[test]
fn a_failure_in_any_part_is_the_end_and_is_said() {
    let fail: Arc<Mutex<Option<(u8, u8)>>> = Arc::default();
    let set = fail.clone();
    let (ready, is_ready) = channel();
    let (v, n) = with(move |mut f| {
        f.fail = set;
        ready.send(()).unwrap();
        while f.one() {}
    });
    is_ready.recv().unwrap();
    *fail.lock().unwrap() = Some((RANDR, 16));
    v.resize(700, 500);
    wait_for(&n, Notice::Ended, SOON);
}
