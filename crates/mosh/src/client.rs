//! One session, from the first packet to the last. The caller has the socket and the clock: it gives packets to
//! [`Client::receive`], sends what [`Client::send`] writes until that says `false`, sleeps until
//! [`Client::deadline`], and draws [`Client::screen`] when [`Client::needs_drawing`].

use crate::datagram::{HEAD, Head};
use crate::frames::Frames;
use crate::inflate::{Inflater, store};
use crate::input::Input;
use crate::key::SessionKey;
use crate::limits::{MAX_BROKEN, MAX_COLS, MAX_FRAMES, MAX_ROWS, MIN_COLS, MIN_ROWS};
use crate::pieces::{Added, Pieces};
use crate::rtt::Rtt;
use crate::screen::{Frame, Heard, Screen};
use crate::seal::{Channel, Datagram, MAX_PLAIN, Refused};
use crate::wire::{END, Instruction, Part, Parts, VERSION};
use std::hash::{BuildHasher, RandomState};
use std::time::Duration;
use zeroize::Zeroize;

/// The caller's clock in milliseconds. It never goes back and **counts the time the computer slept**, or an old screen
/// would look fresh after a sleep.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Millis(pub u64);

/// An answer to a new screen waits this long for company. An empty one (the server's beat) is answered at once: then
/// an idle session wakes up once in 3 s, not twice.
const ACK_WAIT: u64 = 50;
/// Our own beat. The server's comes every 3 s and our answer to it counts, so this one is for a server that is silent.
const BEAT: u64 = 3_500;
/// The server answers input without output after 58 ms (W 8): not late before that.
const SERVER_WAIT: u64 = 100;
const LONGEST_RESEND: u64 = 3_000;
/// No authentic packet for this long: two beats of the server are missing.
const SILENT: u64 = 6_500;
/// Input the server hasn't confirmed after this long, or four round trips.
const NOT_CONFIRMED: u64 = 1_000;
/// Input confirmed after more than this is reported: it ran long after it was typed.
const LATE: u64 = 30_000;
/// States sent at once when a paste is waiting.
const BURST: u32 = 4;
const CLOSE_RESEND: u64 = 250;
const CLOSE_WAIT: u64 = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Received {
    /// Authentic, and newer than everything before.
    Fresh,
    /// Authentic, but a newer one came first.
    Old,
    Refused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    All,
    /// The link isn't confirmed, or the session is over: what is typed now could run much later.
    No,
    /// Too much is on its way: try again when something was confirmed.
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The program on the host ended, like a shell.
    ByHost,
    /// We closed it. `true`: the server has confirmed it.
    ByUs(bool),
    /// The server sent several things in a row that can't be used.
    Broken,
    /// Every packet number is used up.
    UsedUp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    /// Nothing has come yet, for this long.
    Starting(Duration),
    Live {
        round_trip: Option<Duration>,
    },
    /// The server hasn't confirmed our input for this long. No keys are taken.
    NotConfirmed(Duration),
    /// Nothing authentic for this long. No keys are taken.
    Silent(Duration),
    Ended(End),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Bell,
    /// Base64, as the program on the host sent it.
    Clipboard(String),
    /// These bytes were typed `ago` and are confirmed only now.
    Late {
        bytes: usize,
        ago: Duration,
    },
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counters {
    pub refused: u64,
    /// Instructions that can't be used.
    pub broken: u64,
    /// Diffs from a screen we don't have.
    pub no_base: u64,
    /// Diffs drawn, and those of them that began from an older screen.
    pub steps: u64,
    pub restored: u64,
    /// How far back the furthest of them was, in screens we had.
    pub furthest: usize,
    pub resent: u64,
    /// Sequences that aren't on the list.
    pub unknown: u64,
}

pub struct Client {
    channel: Channel,
    pieces: Pieces,
    inflater: Inflater,
    state: State,
    out: Outgoing,
}

/// What isn't needed to unpack a packet: so a diff can lie in the inflater's buffer while this changes.
struct State {
    began: u64,
    /// The last fresh packet.
    heard: Option<u64>,
    rtt: Rtt,
    /// The server's clock and when we got it: goes back once.
    their_time: Option<(u16, u64)>,
    screen: Screen,
    frames: Frames,
    shown: Frame,
    draw: bool,
    input: Input,
    ack_due: Option<u64>,
    broken_in_a_row: u32,
    /// The state whose diff rang last, and the one that set the clipboard last, with a hash of the text.
    bell_at: u64,
    clipboard_at: (u64, u64),
    hasher: RandomState,
    events: Vec<Event>,
    counters: Counters,
    closing: Option<u64>,
    end: Option<End>,
}

#[derive(Default)]
struct Outgoing {
    /// The packed instruction being sent, and how much of it is.
    packed: Vec<u8>,
    at: usize,
    piece: u16,
    /// The next instruction's.
    id: u64,
    diff: Vec<u8>,
    message: Vec<u8>,
    last: Option<u64>,
    /// When a new state went out last, and how many at once.
    new_at: Option<u64>,
    burst: u32,
    /// The state the latest datagrams lead to.
    cursor: u64,
    /// When the oldest unconfirmed input was sent last, and how often in vain.
    whole_at: u64,
    tries: u32,
    reply: Option<u16>,
}

impl Client {
    /// Begins a session. The first packet, with the size, is due at once.
    pub fn new(key: SessionKey, cols: u16, rows: u16, now: Millis) -> Client {
        let mut screen = Screen::blank(80, 24);
        let frames = Frames::new(&mut screen);
        let mut c = Client {
            channel: Channel::client(key),
            pieces: Pieces::default(),
            inflater: Inflater::default(),
            state: State {
                began: now.0,
                heard: None,
                rtt: Rtt::default(),
                their_time: None,
                screen,
                frames,
                shown: Frame::default(),
                draw: false,
                input: Input::default(),
                ack_due: None,
                broken_in_a_row: 0,
                bell_at: 0,
                clipboard_at: (0, 0),
                hasher: RandomState::new(),
                events: Vec::new(),
                counters: Counters::default(),
                closing: None,
                end: None,
            },
            out: Outgoing::default(),
        };
        c.size(cols, rows);
        c
    }

    /// A packet that came from the server's address. Its buffer is overwritten.
    pub fn receive(&mut self, now: Millis, packet: &mut [u8]) -> Received {
        let s = &mut self.state;
        if s.end.is_some() {
            return Received::Refused;
        }
        let opened = match self.channel.open(packet) {
            Ok(o) => o,
            Err(Refused::Length | Refused::Direction | Refused::Tag | Refused::Again) => {
                s.counters.refused += 1;
                return Received::Refused;
            }
        };
        let fresh = opened.fresh;
        let Some((head, body)) = Head::read(opened.plain) else {
            s.broken();
            return Received::Refused;
        };
        // Only a fresh packet says anything about now, and only a fresh one causes a packet of ours: a recording
        // played at us moves nothing.
        if fresh {
            s.heard = Some(now.0);
            if let Some(t) = head.time {
                s.their_time = Some((t, now.0));
            }
            if let Some(r) = head.reply {
                s.rtt.sample(u64::from((now.0 as u16).wrapping_sub(r)));
            }
        }
        match self.pieces.add(&head, body) {
            Added::Not => {}
            Added::Broken => s.broken(),
            Added::Complete => {
                let message = self.inflater.run(self.pieces.whole());
                match message.ok().and_then(|m| Instruction::read(m).ok()) {
                    Some(i) => s.take(now.0, fresh, &i, &mut self.out),
                    None => s.broken(),
                }
            }
        }
        if fresh {
            Received::Fresh
        } else {
            Received::Old
        }
    }

    /// The screen as the server means it.
    pub fn screen(&self) -> &Screen {
        &self.state.screen
    }

    /// The screen at the last [`Client::drawn`]: [`Screen::changed`] gives the difference.
    pub fn shown(&self) -> &Frame {
        &self.state.shown
    }

    pub fn needs_drawing(&self) -> bool {
        self.state.draw
    }

    pub fn drawn(&mut self) {
        self.state.draw = false;
        self.state.screen.keep(&mut self.state.shown);
    }

    /// What happened since the last call, in order.
    pub fn events(&mut self) -> impl Iterator<Item = Event> {
        self.state.events.drain(..)
    }

    pub fn keys(&mut self, now: Millis, bytes: &[u8]) -> Taken {
        match self.health(now) {
            Health::Live { .. } if self.state.closing.is_none() => {}
            _ => return Taken::No,
        }
        match self.state.input.keys(bytes) {
            true => Taken::All,
            false => Taken::Full,
        }
    }

    /// How many bytes [`Client::keys`] would take now.
    pub fn room(&self) -> usize {
        self.state.input.room()
    }

    /// The window's size. The grid follows when the server's screen has it.
    pub fn size(&mut self, cols: u16, rows: u16) {
        self.state.input.size(
            cols.clamp(MIN_COLS, MAX_COLS),
            rows.clamp(MIN_ROWS, MAX_ROWS),
        );
    }

    /// Ends the session: the server gets a second to confirm it.
    pub fn close(&mut self, now: Millis) {
        // Input that is late already stays here: after a long silence it must not run because a tab was closed.
        if self.state.closing.is_none() && self.state.end.is_none() {
            self.state.closing = Some(now.0);
            self.out.tries = 0;
        }
    }

    pub fn health(&self, now: Millis) -> Health {
        let s = &self.state;
        let since = |t: u64| Duration::from_millis(now.0.saturating_sub(t));
        if let Some(e) = s.end {
            return Health::Ended(e);
        }
        let Some(heard) = s.heard else {
            return Health::Starting(since(s.began));
        };
        if now.0 >= heard + SILENT {
            return Health::Silent(since(heard));
        }
        match s.input.waiting_since() {
            Some(t) if now.0 >= t + s.patience() => Health::NotConfirmed(since(t)),
            _ => Health::Live {
                round_trip: s.rtt.mean().map(Duration::from_millis),
            },
        }
    }

    pub fn counters(&self) -> Counters {
        Counters {
            unknown: self.state.screen.unknown(),
            ..self.state.counters
        }
    }

    /// Memory of the kept screens, for tests and measuring.
    pub fn kept(&self) -> (usize, usize) {
        (self.state.frames.len(), self.state.frames.bytes())
    }

    /// When [`Client::send`] has something to do or [`Client::health`] changes, whichever is first; it may have passed
    /// for a packet. `None`: it is over.
    pub fn deadline(&self, now: Millis) -> Option<Millis> {
        let s = &self.state;
        let silent = s.heard.map(|t| t + SILENT);
        let late = s.input.waiting_since().map(|t| t + s.patience());
        let changes = [silent, late]
            .into_iter()
            .flatten()
            .filter(|t| *t > now.0 && s.end.is_none());
        changes.chain(self.send_at()).min().map(Millis)
    }

    /// When a packet is due.
    fn send_at(&self) -> Option<u64> {
        let (s, o) = (&self.state, &self.out);
        match s.end {
            None | Some(End::ByHost) if o.at < o.packed.len() => return Some(0),
            // The server repeats the end until we confirm it.
            Some(End::ByHost) => return s.ack_due,
            Some(_) => return None,
            None => {}
        }
        if s.closing.is_some() {
            return Some(if o.tries == 0 {
                0
            } else {
                o.whole_at + CLOSE_RESEND
            });
        }
        let beat = o.last.map_or(s.began, |l| l + BEAT);
        let new = (s.input.unsent() || o.cursor < s.input.newest()).then(|| match o.new_at {
            Some(t) if o.burst >= BURST => t + s.rtt.pace(),
            _ => 0,
        });
        let again = s
            .input
            .waiting_since()
            .map(|_| o.whole_at + self.resend_after());
        [Some(beat), new, again, s.ack_due]
            .into_iter()
            .flatten()
            .min()
    }

    fn resend_after(&self) -> u64 {
        let first = self.state.rtt.late() + SERVER_WAIT;
        (first << self.out.tries.min(6)).min(LONGEST_RESEND)
    }

    /// Writes the next packet that is due; `false`: nothing is. Call it until then.
    pub fn send(&mut self, now: Millis, to: &mut Datagram) -> bool {
        let now = now.0;
        if self.send_at().is_none_or(|t| t > now) {
            return false;
        }
        if self.out.at >= self.out.packed.len() {
            if let Some(t) = self.state.closing
                && now >= t + CLOSE_WAIT
            {
                self.state.end = Some(End::ByUs(false));
                return false;
            }
            self.pack(now);
        }
        let o = &mut self.out;
        let rest = &o.packed[o.at.min(o.packed.len())..];
        let part = &rest[..rest.len().min(MAX_PLAIN - HEAD)];
        let head = Head {
            time: Some(now as u16),
            reply: o.reply.take(),
            id: o.id,
            piece: o.piece,
            last: part.len() == rest.len(),
        };
        let sealed = self.channel.seal(to, |b| {
            b[..HEAD].copy_from_slice(&head.write());
            b[HEAD..HEAD + part.len()].copy_from_slice(part);
            HEAD + part.len()
        });
        o.at += part.len();
        o.piece += 1;
        o.last = Some(now);
        if o.at >= o.packed.len() {
            // It holds typed text.
            o.packed.zeroize();
            o.at = 0;
            o.id += 1;
        }
        if sealed.is_err() {
            self.state.end = Some(End::UsedUp);
            o.packed.clear();
            return false;
        }
        true
    }

    /// Builds the next instruction: new input or old input again, always with our newest ack.
    fn pack(&mut self, now: u64) {
        let resend_after = self.resend_after();
        let (s, o) = (&mut self.state, &mut self.out);
        let closing = s.closing.is_some();
        // A state goes out for the first time when it is made, so its age counts from there.
        if s.end.is_none() && s.input.unsent() && !(closing && o.tries > 0) {
            s.input.make_state(now);
        }
        let (confirmed, newest) = (s.input.confirmed(), s.input.newest());
        let waiting = s.input.waiting_since();
        let again = waiting.is_some_and(|t| t < now) && now >= o.whole_at + resend_after;
        // What is short enough always goes whole, from the last confirmed state: then a lost packet holds nothing up.
        let whole = s.input.reach(confirmed) == newest;
        let from = if whole || again || closing {
            confirmed
        } else {
            o.cursor.max(confirmed)
        };
        let mut to = s.input.reach(from);
        o.diff.zeroize();
        if closing {
            // Keys that are late stay here (see `close`).
            let late = waiting.is_some_and(|t| now >= t + s.patience());
            if whole && !late {
                s.input.diff(from, newest, &mut o.diff);
            }
            to = END;
            o.tries += 1;
            o.whole_at = now;
        } else {
            s.input.diff(from, to, &mut o.diff);
            if from == confirmed && to > confirmed {
                if again {
                    o.tries += 1;
                    s.counters.resent += 1;
                }
                o.whole_at = now;
            }
            if to > o.cursor || !whole {
                if o.new_at.is_none_or(|t| now >= t + s.rtt.pace()) {
                    (o.new_at, o.burst) = (Some(now), 0);
                }
                let more = to < newest || s.input.unsent();
                o.burst = if more { o.burst + 1 } else { BURST };
            }
            o.cursor = to;
        }
        let i = Instruction {
            version: VERSION,
            from,
            to,
            ack: match s.end {
                Some(_) => END,
                None => s.frames.newest(),
            },
            drop_before: confirmed,
            diff: &o.diff,
        };
        o.message.zeroize();
        i.write(&mut o.message);
        o.packed.zeroize();
        store(&o.message, &mut o.packed);
        o.message.zeroize();
        o.diff.zeroize();
        (o.at, o.piece) = (0, 0);
        s.ack_due = None;
        o.reply = s.their_time.take().and_then(|(t, at)| {
            let held = now.saturating_sub(at);
            (held < 1_000).then(|| t.wrapping_add(held as u16))
        });
    }
}

impl State {
    fn patience(&self) -> u64 {
        NOT_CONFIRMED.max(4 * self.rtt.mean().unwrap_or(0))
    }

    fn broken(&mut self) {
        self.counters.broken += 1;
        self.broken_in_a_row += 1;
        if self.broken_in_a_row >= MAX_BROKEN {
            self.end = Some(End::Broken);
        }
    }

    fn answer(&mut self, fresh: bool, at: u64) {
        if fresh {
            self.ack_due = Some(self.ack_due.map_or(at, |t| t.min(at)));
        }
    }

    fn take(&mut self, now: u64, fresh: bool, i: &Instruction<'_>, out: &mut Outgoing) {
        let newest = self.frames.newest();
        let known = i.to <= newest;
        let sound = i.version == VERSION && i.drop_before <= i.from && (known || i.from < i.to);
        if !sound {
            return self.broken();
        }
        if fresh {
            if i.ack == END && self.closing.is_some() {
                self.end = Some(End::ByUs(true));
                return;
            }
            let before = self.input.confirmed();
            let Some(done) = self.input.confirm(i.ack, now) else {
                return self.broken();
            };
            if i.ack > before {
                out.tries = 0;
                // The oldest one left was sent after what was just confirmed.
                out.whole_at = self.input.waiting_since().unwrap_or(now).max(out.whole_at);
            }
            if done.bytes > 0 && done.age > LATE {
                self.say(Event::Late {
                    bytes: done.bytes,
                    ago: Duration::from_millis(done.age),
                });
            }
        }
        if known {
            // Our answer was lost: say it again.
            return self.answer(fresh, now + ACK_WAIT);
        }
        let Some((base, back)) = self.frames.get(i.from) else {
            // Never confirmed, but our newest number goes out: the server then starts from that one (W 4).
            self.counters.no_base += 1;
            return self.answer(fresh, now + ACK_WAIT);
        };
        // The whole diff is checked before anything is drawn.
        let too_large = |p: Part<'_>| matches!(p, Part::Size(c, r) if c > MAX_COLS || r > MAX_ROWS);
        let Some(parts) = Parts::check(i.diff)
            .ok()
            .filter(|p| !p.iter().any(too_large))
        else {
            return self.broken();
        };
        self.broken_in_a_row = 0;
        if back > 0 {
            self.screen.put_back(base);
            self.counters.restored += 1;
            self.counters.furthest = self.counters.furthest.max(back);
        }
        for part in parts.iter() {
            match part {
                Part::Size(c, r) => self.screen.size(c, r),
                Part::Bytes(b) => self.draw(i.from, i.to, b),
                // For local echo, which the first version doesn't have.
                Part::EchoAck(_) => {}
            }
        }
        self.screen.end_step();
        self.counters.steps += 1;
        self.draw |= back > 0 || !i.diff.is_empty();
        if i.to == END {
            self.end = Some(End::ByHost);
            self.ack_due = Some(now);
            return;
        }
        self.frames.add(i.to, i.drop_before, &mut self.screen);
        debug_assert!(self.frames.len() <= MAX_FRAMES);
        let wait = if i.diff.is_empty() { 0 } else { ACK_WAIT };
        self.answer(fresh, now + wait);
    }

    /// A bell and a clipboard text belong to a difference, and the server says them again in every diff from the same
    /// screen until we confirm one (W 6.3). So what already came after `from` isn't new.
    fn draw(&mut self, from: u64, to: u64, bytes: &[u8]) {
        let (mut rang, mut copied) = (false, None);
        self.screen.feed(bytes, &mut |h| match h {
            Heard::Bell => rang = true,
            Heard::Clipboard(t) => copied = Some(t.to_owned()),
        });
        if rang && (self.bell_at <= from) {
            self.bell_at = to;
            self.say(Event::Bell);
        }
        if let Some(text) = copied {
            let hash = self.hasher.hash_one(&text);
            let (at, last) = self.clipboard_at;
            if at <= from || hash != last {
                self.clipboard_at = (to, hash);
                self.say(Event::Clipboard(text));
            }
        }
    }

    /// Bounded, should nobody ask: the latest of each kind.
    fn say(&mut self, event: Event) {
        let same = |e: &Event| std::mem::discriminant(e) == std::mem::discriminant(&event);
        if self.events.len() >= 16 || event == Event::Bell {
            self.events.retain(|e| !same(e));
        }
        self.events.push(event);
    }
}

#[cfg(test)]
mod tests;
