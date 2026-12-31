use super::*;
use crate::fake::{Server, Typed};
use crate::inside;
use std::collections::BTreeMap;

const KEY: &[u8] = b"AAECAwQFBgcICQoLDA0ODw";

fn key() -> SessionKey {
    SessionKey::from_text(KEY).unwrap()
}

/// A network with a clock of its own: it loses, delays, repeats and overtakes.
struct Net {
    now: u64,
    random: u64,
    /// Percent, each way.
    loss: u64,
    repeat: u64,
    /// One way: at least this long, at most half as long again.
    delay: u64,
    cut: bool,
    up: BTreeMap<(u64, u64), Vec<u8>>,
    down: BTreeMap<(u64, u64), Vec<u8>>,
    n: u64,
    client: Client,
    server: Server,
    /// Everything the client sent: when, and the packet.
    sent: Vec<(u64, Vec<u8>)>,
    received: Vec<Vec<u8>>,
    events: Vec<Event>,
}

impl Net {
    fn new(loss: u64, delay: u64, seed: u64) -> Net {
        Net {
            now: 1_000_000,
            random: seed * 7919 + 1,
            loss,
            repeat: 0,
            delay,
            cut: false,
            up: BTreeMap::new(),
            down: BTreeMap::new(),
            n: 0,
            client: Client::new(key(), 80, 24, Millis(1_000_000)),
            server: Server::new(&key()),
            sent: Vec::new(),
            received: Vec::new(),
            events: Vec::new(),
        }
    }

    fn at(&self) -> Millis {
        Millis(self.now)
    }

    fn random(&mut self, below: u64) -> u64 {
        self.random = self
            .random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.random >> 33) % below.max(1)
    }

    fn put(&mut self, up: bool, packet: Vec<u8>) {
        let copies = 1 + u64::from(self.random(100) < self.repeat);
        for _ in 0..copies {
            if self.cut || self.random(100) < self.loss {
                continue;
            }
            let when = self.now + self.delay + self.random(self.delay / 2 + 1);
            self.n += 1;
            let way = if up { &mut self.up } else { &mut self.down };
            way.insert((when, self.n), packet.clone());
        }
    }

    fn step(&mut self) {
        let now = self.at();
        while self
            .up
            .first_key_value()
            .is_some_and(|(k, _)| k.0 <= self.now)
        {
            let (_, mut p) = self.up.pop_first().unwrap();
            self.server.receive(now, &mut p);
        }
        while self
            .down
            .first_key_value()
            .is_some_and(|(k, _)| k.0 <= self.now)
        {
            let (_, mut p) = self.down.pop_first().unwrap();
            self.received.push(p.clone());
            self.client.receive(now, &mut p);
        }
        let mut d = Datagram::default();
        while self.client.send(now, &mut d) {
            self.sent.push((self.now, d.bytes().to_vec()));
            self.put(true, d.bytes().to_vec());
        }
        while self.server.send(now, &mut d) {
            self.put(false, d.bytes().to_vec());
        }
        if self.client.needs_drawing() {
            self.client.drawn();
        }
        self.events.extend(self.client.events());
        // What the caller relies on: after `send` nothing is due any more, so it can sleep.
        assert!(
            self.client.deadline(now).is_none_or(|t| t.0 > self.now),
            "a busy loop at {}",
            self.now
        );
        self.now += 1;
    }

    fn run(&mut self, ms: u64) {
        for _ in 0..ms {
            self.step();
        }
    }

    fn same(&self) -> bool {
        let (a, b) = (self.client.screen(), &self.server.truth);
        a.rows().iter().eq(b.rows())
            && (a.cursor(), a.pen(), a.modes(), a.title())
                == (b.cursor(), b.pen(), b.modes(), b.title())
    }

    fn health(&self) -> Health {
        self.client.health(self.at())
    }

    /// Random output of the kind a server sends, and a little typing. Returns what was typed.
    fn traffic(&mut self, ms: u64) -> Vec<u8> {
        let mut typed = Vec::new();
        let end = self.now + ms;
        while self.now < end {
            let (row, col, n, c) = (
                self.random(30) + 1,
                self.random(90) + 1,
                self.random(40),
                self.random(256),
            );
            let what = match self.random(12) {
                0 => format!("\x1b[{row};{col}H"),
                1 => format!("\x1b[0;1;38;5;{c}m"),
                2 => "\x1b[0;44m\x1b[K".into(),
                3 => "\r\n".repeat(n as usize / 8),
                4 => "漢字e\u{301}".repeat(n as usize / 4),
                5 => format!("\x1b[{n}X\x08\x08"),
                6 => format!("\x1b[?1000{}", if c < 128 { 'h' } else { 'l' }),
                7 if n > 30 => format!("\x1b]0;title {c}\x07"),
                _ => "x".repeat(n as usize),
            };
            self.server.output(what.as_bytes());
            if self.random(4) == 0 {
                let k = [b'a' + self.random(26) as u8; 3];
                let k = &k[..1 + self.random(3) as usize];
                if self.client.keys(self.at(), k) == Taken::All {
                    typed.extend_from_slice(k);
                }
            }
            if self.random(40) == 0 {
                let (c, r) = (40 + self.random(60) as u16, 10 + self.random(20) as u16);
                self.client.size(c, r);
            }
            let pause = self.random(50) + 1;
            self.run(pause);
        }
        typed
    }
}

/// The main promise: whatever the network does, the screen ends as the server's, and what was typed arrives once and
/// in order.
#[test]
fn loss_delay_repeats_and_overtaking() {
    let mut restored = 0;
    for (loss, delay) in [(0, 0), (0, 50), (10, 20), (30, 50), (30, 200), (50, 100)] {
        for seed in 1..=8 {
            let mut n = Net::new(loss, delay, seed);
            n.repeat = 10;
            n.run(2_000 + 20 * delay);
            let typed = n.traffic(8_000);
            // The network gets better, and everything is made up for.
            n.loss = 0;
            n.run(6 * delay + 4_000);
            let c = n.client.counters();
            let what = format!("loss {loss} %, {delay} ms, seed {seed}: {c:?}");
            assert!(n.same(), "{what}");
            assert_eq!(n.server.keys(), typed, "{what}");
            assert!(
                matches!(n.health(), Health::Live { .. }),
                "{what}: {:?}",
                n.health()
            );
            assert_eq!((c.broken, c.unknown), (0, 0), "{what}");
            if loss > 0 {
                assert!(!typed.is_empty(), "{what}");
                restored += c.restored;
            }
        }
    }
    assert!(
        restored > 50,
        "{restored}: this has to be about older screens"
    );
}

/// No two packets of ours ever have the same number, and none is above what the cipher may take.
#[test]
fn every_packet_has_its_own_number() {
    let mut n = Net::new(30, 40, 5);
    n.run(1_000);
    n.traffic(5_000);
    n.cut = true;
    n.run(60_000);
    let numbers: Vec<u64> = n
        .sent
        .iter()
        .map(|(_, p)| u64::from_be_bytes(p[..8].try_into().unwrap()))
        .collect();
    assert_eq!(numbers, (0..numbers.len() as u64).collect::<Vec<_>>());
    assert!(
        n.sent
            .iter()
            .all(|(_, p)| p.len() <= crate::limits::MAX_SENT)
    );
}

#[test]
fn a_long_paste_arrives_whole() {
    for (loss, delay) in [(0, 0), (0, 200), (20, 50), (40, 30)] {
        let mut n = Net::new(loss, delay, 3);
        n.run(3_000);
        let paste: Vec<u8> = (0..60_000u32).map(|i| (i * 31 / 7) as u8).collect();
        let mut left = &paste[..];
        let began = n.now;
        while !left.is_empty() {
            let now = n.at();
            let k = left.len().min(5_000);
            if n.client.keys(now, &left[..k]) == Taken::All {
                left = &left[k..];
            }
            n.step();
            assert!(
                n.now < began + 600_000,
                "{} left at {loss} % {delay} ms",
                left.len()
            );
        }
        n.loss = 0;
        // Packets that overtake each other cost a round trip per state, so this can take a while on a slow line.
        for _ in 0..120 {
            if n.server.keys().len() < paste.len() {
                n.run(1_000);
            }
        }
        let c = n.client.counters();
        assert!(
            n.server.keys() == paste,
            "{loss} % {delay} ms: {} bytes, {c:?}",
            n.server.keys().len()
        );
    }
}

/// M4: a key typed into a dead link must not be followed by others.
#[test]
fn unconfirmed_input_stops_the_keys() {
    let mut n = Net::new(0, 20, 1);
    n.run(2_000);
    assert!(
        matches!(n.health(), Health::Live { round_trip: Some(r) } if r < Duration::from_millis(80))
    );
    n.cut = true;
    assert_eq!(n.client.keys(n.at(), b"r"), Taken::All);
    n.run(900);
    assert!(matches!(n.health(), Health::Live { .. }));
    n.run(200);
    assert!(matches!(n.health(), Health::NotConfirmed(_)));
    assert_eq!(n.client.keys(n.at(), b"eboot\r"), Taken::No);
    n.run(6_000);
    assert!(matches!(n.health(), Health::Silent(_)));
    assert_eq!(n.client.keys(n.at(), b"eboot\r"), Taken::No);
    n.run(40_000);
    n.cut = false;
    n.run(5_000);
    assert_eq!(n.server.keys(), b"r");
    assert!(matches!(n.health(), Health::Live { .. }));
    assert_eq!(n.client.keys(n.at(), b"x"), Taken::All);
    let [Event::Late { bytes: 1, ago }] = n.events[..] else {
        panic!("{:?}", n.events)
    };
    assert!(ago > Duration::from_secs(40), "{ago:?}");
}

/// A silence without typing: seen after two beats, over with the next packet.
#[test]
fn silence() {
    let mut n = Net::new(0, 20, 1);
    n.run(5_000);
    n.cut = true;
    n.run(10_100);
    let Health::Silent(d) = n.health() else {
        panic!("{:?}", n.health())
    };
    assert!(
        (Duration::from_secs(10)..Duration::from_secs(14)).contains(&d),
        "{d:?}"
    );
    // The computer slept for a night: the clock counts it.
    n.now += 8 * 3_600_000;
    assert!(matches!(n.health(), Health::Silent(d) if d > Duration::from_secs(8 * 3600)));
    n.cut = false;
    n.server.output(b"new");
    n.run(500);
    assert!(
        n.same()
            && matches!(n.health(), Health::Live { round_trip: Some(r) } if r < Duration::from_secs(1))
    );
    assert!(n.events.is_empty(), "nothing was typed: {:?}", n.events);
}

#[test]
fn nobody_answers() {
    let mut n = Net::new(100, 0, 1);
    n.run(60_000);
    assert_eq!(n.health(), Health::Starting(Duration::from_secs(60)));
    assert_eq!(n.client.keys(n.at(), b"x"), Taken::No);
    assert!(
        (20..30).contains(&n.sent.len()),
        "{} packets in a minute",
        n.sent.len()
    );
}

/// 19.5: an idle session is one packet each way in 3 s, and one wakeup.
#[test]
fn idle() {
    let mut n = Net::new(0, 10, 1);
    n.run(10_000);
    let (sent, received) = (n.sent.len(), n.received.len());
    n.run(60_000);
    assert!(
        (19..=21).contains(&(n.sent.len() - sent)),
        "{}",
        n.sent.len() - sent
    );
    assert!((19..=21).contains(&(n.received.len() - received)));
    // The answer leaves in the same millisecond, so nothing else has to wake up for it.
    let gaps = n.sent[sent..]
        .windows(2)
        .filter(|w| w[1].0 - w[0].0 < 2_900)
        .count();
    assert_eq!(gaps, 0);
}

/// M6: a recording played at us draws nothing, moves nothing and causes no packet.
#[test]
fn replays_do_nothing() {
    let mut n = Net::new(0, 10, 2);
    n.run(1_000);
    n.traffic(3_000);
    n.run(500);
    let before = n.client.counters();
    let send = n.client.send_at();
    let health = n.client.deadline(n.at());
    let screen: Vec<_> = n.client.screen().rows().to_vec();
    let now = n.at();
    for p in n.received.clone() {
        assert_eq!(n.client.receive(now, &mut p.clone()), Received::Refused);
    }
    assert!(!n.client.send(now, &mut Datagram::default()) && !n.client.needs_drawing());
    assert_eq!((n.client.send_at(), n.client.deadline(now)), (send, health));
    assert_eq!(n.client.screen().rows(), screen);
    let after = n.client.counters();
    assert_eq!(
        after,
        Counters {
            refused: before.refused + n.received.len() as u64,
            ..before
        }
    );
}

/// The session for tests that write the server's instructions themselves: past its start, everything confirmed.
fn quiet() -> Net {
    let mut n = Net::new(0, 0, 1);
    n.run(1_000);
    assert!(n.same());
    n
}

impl Net {
    /// Gives what the fake server queued by hand straight to the client.
    fn deliver(&mut self) -> Vec<Received> {
        let (now, mut d, mut got) = (self.at(), Datagram::default(), Vec::new());
        while self.server.send(Millis(0), &mut d) {
            got.push(self.client.receive(now, &mut d.bytes().to_vec()));
        }
        got
    }

    fn newest(&self) -> u64 {
        self.client.state.frames.newest()
    }

    fn confirmed(&self) -> u64 {
        self.client.state.input.confirmed()
    }
}

/// M5: a diff from a screen we don't have is not drawn and not confirmed, but our newest number goes out again soon.
#[test]
fn an_unknown_base_is_answered() {
    let mut n = quiet();
    let (newest, ack) = (n.newest(), n.confirmed());
    n.server.instruction(
        newest + 5,
        newest + 6,
        ack,
        newest,
        &Server::screen_diff(b"wrong"),
    );
    n.deliver();
    assert_eq!(
        (
            n.newest(),
            n.client.counters().no_base,
            n.client.needs_drawing()
        ),
        (newest, 1, false)
    );
    let due = n.client.send_at().unwrap();
    assert!(due <= n.now + ACK_WAIT, "{due} {}", n.now);
    assert!(n.client.send(Millis(due), &mut Datagram::default()));
}

#[test]
fn unusable_instructions() {
    // (from, to, ack, drop before) beside the newest screen; ack is relative to what is confirmed.
    for (from, to, ack, drop) in [(0, 1, 9, 0), (0, 1, 0, 1), (1, 1, 0, 1), (2, 1, 0, 0)] {
        let mut n = quiet();
        let (s, c) = (n.newest(), n.confirmed());
        n.server.instruction(
            s + from,
            s + to,
            c + ack,
            s + drop,
            &Server::screen_diff(b"x"),
        );
        n.deliver();
        assert_eq!(
            (n.client.counters().broken, n.newest()),
            (1, s),
            "{from} {to} {ack} {drop}"
        );
    }
    let mut n = quiet();
    let s = n.newest();
    let mut diffs = vec![vec![0x0a], b"\x0a\x06\x1a\x04\x28\x00\x30\x0c".to_vec()];
    // 501 columns: more than we ever ask for. The bytes before it aren't drawn either.
    let mut wide = Server::screen_diff(b"x");
    wide.extend(b"\x0a\x07\x1a\x05\x28\xf5\x03\x30\x0c");
    diffs.push(wide);
    for d in &diffs {
        n.server.instruction(s, s + 1, 1, s, d);
        n.deliver();
    }
    n.server.raw(b"not zlib");
    n.deliver();
    let mut old = Vec::new();
    Instruction {
        version: 3,
        from: s,
        to: s + 1,
        ack: 1,
        drop_before: s,
        diff: b"",
    }
    .write(&mut old);
    let mut packed = Vec::new();
    store(&old, &mut packed);
    n.server.raw(&packed);
    n.deliver();
    assert_eq!((n.client.counters().broken, n.newest()), (5, s));
    assert!(n.same() && !n.client.needs_drawing());
    // A good one in between starts the count again.
    n.server
        .instruction(s, s + 1, 1, s, &Server::screen_diff(b"y"));
    n.deliver();
    assert_eq!(n.newest(), s + 1);
    for i in 1..=MAX_BROKEN {
        assert!(!matches!(n.health(), Health::Ended(_)), "{i}");
        n.server.raw(b"not zlib");
        n.deliver();
    }
    assert_eq!(n.health(), Health::Ended(End::Broken));
    assert!(
        !n.client
            .send(Millis(n.now + 60_000), &mut Datagram::default())
    );
    assert_eq!(n.client.deadline(n.at()), None);
}

/// W 6.3: bell and clipboard come again in every diff from the same screen.
#[test]
fn heard_once() {
    let mut n = quiet();
    let (s, c) = (n.newest(), n.confirmed());
    let ring = Server::screen_diff(b"\x07\x1b]52;c;YQ==\x07x");
    n.server.instruction(s, s + 1, c, s, &ring);
    n.server.instruction(s, s + 2, c, s, &ring);
    n.deliver();
    let clip = |t: &str| Event::Clipboard(t.into());
    let events = |n: &mut Net| n.client.events().collect::<Vec<_>>();
    assert_eq!(events(&mut n), [Event::Bell, clip("YQ==")]);
    // Another text from the same screen is new; so is everything after the state that rang.
    n.server.instruction(
        s,
        s + 3,
        c,
        s,
        &Server::screen_diff(b"\x07\x1b]52;c;Yg==\x07x"),
    );
    n.server.instruction(s + 3, s + 4, c, s, &ring);
    n.deliver();
    assert_eq!(events(&mut n), [clip("Yg=="), Event::Bell, clip("YQ==")]);
    // The host can't fill our memory with them.
    for i in 5..100u64 {
        let d = Server::screen_diff(format!("\x07\x1b]52;c;{i}\x07").as_bytes());
        n.server.instruction(s + i - 1, s + i, c, s, &d);
    }
    n.deliver();
    assert!(events(&mut n).len() <= 17);
}

#[test]
fn the_host_ends_it() {
    let mut n = Net::new(0, 30, 1);
    n.run(1_000);
    n.server.output(b"logout");
    n.server.end();
    n.run(200);
    assert_eq!(n.health(), Health::Ended(End::ByHost));
    assert!(n.server.over, "we confirmed it");
    assert!(n.same(), "with the last output");
    assert_eq!(n.client.keys(n.at(), b"x"), Taken::No);
}

#[test]
fn we_end_it() {
    let mut n = Net::new(0, 30, 1);
    n.run(1_000);
    assert_eq!(n.client.keys(n.at(), b"exit\r"), Taken::All);
    n.client.close(n.at());
    n.run(300);
    assert_eq!(
        (n.health(), n.server.over),
        (Health::Ended(End::ByUs(true)), true)
    );
    assert_eq!(n.server.keys(), b"exit\r", "typed just before");

    // Nobody hears it: after a second it is over here. What was typed long ago isn't in it.
    let mut n = Net::new(0, 30, 1);
    n.run(1_000);
    n.cut = true;
    assert_eq!(n.client.keys(n.at(), b"reboot\r"), Taken::All);
    n.run(3_000);
    n.client.close(n.at());
    n.cut = false;
    let before = n.sent.len();
    n.run(50);
    assert_eq!((n.server.over, n.server.keys()), (true, vec![]));
    n.cut = true;
    n.down.clear();
    n.run(1_500);
    assert_eq!(n.health(), Health::Ended(End::ByUs(false)));
    assert!(
        (2..=6).contains(&(n.sent.len() - before)),
        "{}",
        n.sent.len() - before
    );
    assert_eq!(n.client.deadline(n.at()), None);
}

#[test]
fn sizes() {
    let mut n = quiet();
    let all = |n: &Net| n.server.typed.clone();
    assert_eq!(all(&n), [Typed::Size(80, 24)]);
    // While the window is dragged only the last size of a packet goes out, and never 0.
    for c in 0..90 {
        n.client.size(c, 0);
    }
    n.run(500);
    assert_eq!(all(&n)[1..], [Typed::Size(89, 1)]);
    n.client.size(u16::MAX, u16::MAX);
    n.run(500);
    assert_eq!(all(&n)[2..], [Typed::Size(MAX_COLS, MAX_ROWS)]);
    assert!(n.same());
}

/// The largest honest repaint goes through: 500 x 200, both colours of every cell in full.
#[test]
fn the_largest_repaint_fits() {
    let mut n = quiet();
    n.client.size(MAX_COLS, MAX_ROWS);
    n.run(500);
    let mut all = String::from("\x1b[H");
    for y in 0..u32::from(MAX_ROWS) {
        for x in 0..u32::from(MAX_COLS) {
            let v = 100 + (x * 7 + y) % 156;
            all += &format!("\x1b[0;1;4;38;2;{v};{v};255;48;2;255;{v};{v}mx");
        }
        all += if y + 1 < u32::from(MAX_ROWS) {
            "\r\n"
        } else {
            ""
        };
    }
    assert!(all.len() > 4_000_000, "{}", all.len());
    n.server.output(all.as_bytes());
    n.run(1_000);
    assert!(n.same(), "{:?}", n.client.counters());
    assert!(n.client.kept().1 <= crate::limits::MAX_FRAME_BYTES);
}

/// The parsers' fuzz entry points, with simple input.
#[test]
fn the_fuzz_targets_run() {
    let mut x = 9u64;
    for n in 0..2_000usize {
        let data: Vec<u8> = (0..n % 97)
            .map(|_| {
                x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                (x >> 40) as u8 & if n % 3 == 0 { 0x3f } else { 0xff }
            })
            .collect();
        inside::pieces(&data);
        inside::inflate(&data);
        inside::message(&data);
        inside::session(&data);
    }
}
