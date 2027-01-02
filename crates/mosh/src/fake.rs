//! A server for tests (feature `fake-server`): it seals with the server's direction bit and follows the rules seen in
//! `MOSH_WIRE_OBSERVED.md`, W 4 to W 8. It has no shell: the test gives the output. Never in a shipped build, see
//! [`crate::FAKE_SERVER`].

use crate::Millis;
use crate::datagram::{HEAD, Head};
use crate::inflate::Inflater;
use crate::key::SessionKey;
use crate::pieces::{Added, Pieces};
use crate::screen::Screen;
use crate::seal::{Channel, Datagram, MAX_PLAIN};
use crate::wire::{END, Instruction, Part, VERSION, server};
use miniz_oxide::deflate::compress_to_vec_zlib;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typed {
    Key(u8),
    Size(u16, u16),
}

pub struct Server {
    channel: Channel,
    pieces: Pieces,
    inflater: Inflater,
    /// Everything the client typed, once each and in order, and how much of it each state holds.
    pub typed: Vec<Typed>,
    states: BTreeMap<u64, usize>,
    /// Item n leads from screen n to n + 1, already written as parts.
    log: Vec<Vec<u8>>,
    /// The screen as it is.
    pub truth: Screen,
    confirmed: u64,
    sent: Vec<(u64, u64)>,
    /// A screen sent less than this ago is taken as received.
    pub trust: u64,
    heard: Option<u64>,
    last: u64,
    ack_due: Option<u64>,
    their_time: Option<(u16, u64)>,
    id: u64,
    waiting: Vec<Vec<u8>>,
    ended: bool,
    /// The client ended the session, or confirmed that we did.
    pub over: bool,
    pub packets: u64,
}

impl Server {
    pub fn new(key: &SessionKey) -> Server {
        Server {
            channel: Channel::server(key),
            pieces: Pieces::default(),
            inflater: Inflater::default(),
            typed: Vec::new(),
            states: BTreeMap::from([(0, 0)]),
            log: Vec::new(),
            truth: Screen::blank(80, 24),
            confirmed: 0,
            sent: Vec::new(),
            trust: 100,
            heard: None,
            last: 0,
            ack_due: None,
            their_time: None,
            id: 1,
            waiting: Vec::new(),
            ended: false,
            over: false,
            packets: 0,
        }
    }

    fn newest(&self) -> u64 {
        self.log.len() as u64
    }

    /// The program printed something: a new screen. Only sequences a real server sends make sense here.
    pub fn output(&mut self, bytes: &[u8]) {
        self.truth.feed(bytes, &mut |_| {});
        self.new_state(&[Part::Bytes(bytes)]);
    }

    fn new_state(&mut self, parts: &[Part<'_>]) {
        let mut b = Vec::new();
        for p in parts {
            server::put_part(&mut b, p);
        }
        self.log.push(b);
    }

    /// The program ended.
    pub fn end(&mut self) {
        self.ended = true;
        self.sent.clear();
        self.last = 0;
    }

    /// What was typed, without the sizes.
    pub fn keys(&self) -> Vec<u8> {
        let key = |t: &Typed| {
            if let Typed::Key(b) = t {
                Some(*b)
            } else {
                None
            }
        };
        self.typed.iter().filter_map(key).collect()
    }

    pub fn receive(&mut self, now: Millis, packet: &mut [u8]) {
        let Ok(opened) = self.channel.open(packet) else {
            return;
        };
        self.packets += 1;
        let fresh = opened.fresh;
        let Some((head, body)) = Head::read(opened.plain) else {
            return;
        };
        if fresh {
            self.heard = Some(now.0);
            self.their_time = head.time.map(|t| (t, now.0)).or(self.their_time);
        }
        if self.pieces.add(&head, body) != Added::Complete {
            return;
        }
        let message = self
            .inflater
            .run(self.pieces.whole())
            .expect("the client packs well")
            .to_vec();
        let i = Instruction::read(&message).expect("the client writes well");
        assert_eq!(i.version, VERSION);
        let input = server::input(i.diff).expect("the client's diffs are well formed");
        if fresh {
            if i.ack == END {
                assert!(self.ended);
                self.over = true;
                return;
            }
            assert!(
                i.ack <= self.newest(),
                "a screen that never was is confirmed"
            );
            self.confirmed = self.confirmed.max(i.ack);
        }
        let Some(&base) = self.states.get(&i.from) else {
            return;
        };
        if !self.states.contains_key(&i.to) {
            let mut all: Vec<Typed> = self.typed[..base].to_vec();
            let mut size = None;
            for p in input {
                match p {
                    Part::Bytes(b) => all.extend(b.iter().map(|b| Typed::Key(*b))),
                    Part::Size(c, r) => {
                        all.push(Typed::Size(c, r));
                        size = Some((c, r));
                    }
                    Part::EchoAck(_) => panic!("only a server says that"),
                }
            }
            let newest = self.states.last_key_value().map_or(0, |(n, _)| *n);
            if i.to > newest {
                assert!(
                    all.starts_with(&self.typed),
                    "input changed after it was sent"
                );
                // A bare ack repeats our newest number: a server says nothing to that.
                self.ack_due.get_or_insert(now.0 + 10);
                self.states.insert(i.to, all.len());
                self.typed = all;
                if let Some((c, r)) = size {
                    self.truth.size(c, r);
                    self.new_state(&[Part::EchoAck(i.to), Part::Size(c, r)]);
                }
            }
        }
        self.states.retain(|n, _| *n >= i.drop_before);
        self.over |= i.to == END;
    }

    pub fn deadline(&self) -> Option<Millis> {
        self.heard?;
        if !self.waiting.is_empty() {
            return Some(Millis(0));
        }
        if self.over && !self.states.contains_key(&END) {
            return None;
        }
        let unconfirmed = self.ended || self.confirmed < self.newest();
        let newest_sent = self.sent.last().map_or(0, |s| s.0);
        let new = (self.newest() > newest_sent).then_some(self.last + 20);
        let again = unconfirmed.then_some(self.last + 250);
        [Some(self.last + 3_000), new, again, self.ack_due]
            .into_iter()
            .flatten()
            .min()
            .map(Millis)
    }

    pub fn send(&mut self, now: Millis, to: &mut Datagram) -> bool {
        if self.waiting.is_empty() {
            if self.deadline().is_none_or(|t| t > now) {
                return false;
            }
            self.pack(now.0);
        }
        let part = self.waiting.remove(0);
        let time = self
            .their_time
            .take()
            .map(|(t, at)| t.wrapping_add(now.0.saturating_sub(at) as u16));
        let mut head = Head::read(&part).expect("written below").0;
        (head.time, head.reply) = (Some(now.0 as u16), time);
        let sealed = self.channel.seal(to, |b| {
            b[..part.len()].copy_from_slice(&part);
            b[..HEAD].copy_from_slice(&head.write());
            part.len()
        });
        sealed.is_ok()
    }

    fn pack(&mut self, now: u64) {
        let quiet = !self.ended && self.confirmed == self.newest() && self.ack_due.is_none();
        if quiet && now >= self.last + 3_000 {
            // The beat is a new state with an empty diff.
            self.log.push(Vec::new());
        }
        self.ack_due = None;
        self.last = now;
        let trusted = self
            .sent
            .iter()
            .rev()
            .find(|(_, at)| now < at + self.trust)
            .map(|s| s.0);
        let newest = self.newest();
        let from = match trusted {
            Some(n) if n < newest => n.max(self.confirmed),
            _ => self.confirmed,
        };
        self.sent.retain(|(_, at)| now < at + 1_000);
        self.sent.push((newest, now));
        let i = Instruction {
            version: VERSION,
            from,
            to: if self.ended { END } else { newest },
            ack: self.states.last_key_value().map_or(0, |(n, _)| *n),
            drop_before: self.confirmed,
            diff: &self.log[from as usize..].concat(),
        };
        self.queue(&i);
    }

    fn queue(&mut self, i: &Instruction<'_>) {
        let mut message = Vec::new();
        i.write(&mut message);
        self.raw(&compress_to_vec_zlib(&message, 6));
    }

    /// Sends anything at all as one instruction's bytes, authentic but perhaps hostile.
    pub fn raw(&mut self, packed: &[u8]) {
        let parts: Vec<&[u8]> = packed.chunks(MAX_PLAIN - HEAD).collect();
        for (n, part) in parts.iter().enumerate() {
            let head = Head {
                time: None,
                reply: None,
                id: self.id,
                piece: n as u16,
                last: n + 1 == parts.len(),
            };
            self.waiting.push([&head.write(), *part].concat());
        }
        self.id += 1;
    }

    /// An instruction with numbers and a diff of the test's choice.
    pub fn instruction(&mut self, from: u64, to: u64, ack: u64, drop_before: u64, diff: &[u8]) {
        let i = Instruction {
            version: VERSION,
            from,
            to,
            ack,
            drop_before,
            diff,
        };
        self.queue(&i);
    }

    /// A next screen that the client can start from, made of `bytes`. It isn't kept: only a client that refuses it goes on.
    pub fn hostile(&mut self, bytes: &[u8]) {
        let diff = Server::screen_diff(bytes);
        self.instruction(self.confirmed, self.newest() + 1, 0, self.confirmed, &diff);
    }

    /// A diff made of terminal bytes, for [`Server::instruction`].
    pub fn screen_diff(bytes: &[u8]) -> Vec<u8> {
        let mut b = Vec::new();
        server::put_part(&mut b, &Part::Bytes(bytes));
        b
    }

    /// A packet out of nothing but `plain`, sealed with the right key.
    pub fn sealed(&mut self, plain: &[u8]) -> Vec<u8> {
        let mut d = Datagram::default();
        let plain = &plain[..plain.len().min(MAX_PLAIN)];
        let _ = self.channel.seal(&mut d, |b| {
            b[..plain.len()].copy_from_slice(plain);
            plain.len()
        });
        d.bytes().to_vec()
    }
}
