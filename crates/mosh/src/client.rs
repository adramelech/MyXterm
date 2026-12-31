//! One session, from the first packet to the last. The caller has the socket and the clock: it gives packets to
//! [`Client::receive`], sends what [`Client::send`] writes until that says `false`, sleeps until
//! [`Client::deadline`], and draws [`Client::screen`] when [`Client::needs_drawing`].

use crate::datagram::{HEAD, Head};
use crate::frames::Frames;
use crate::inflate::{Inflater, store};
use crate::input::{Input, STATE_KEYS};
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
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
pub const SILENT: u64 = 6_500;
/// Input waits, and the server has confirmed nothing for this long, or four round trips.
const NOT_CONFIRMED: u64 = 1_000;
/// Four round trips, but never more than this, whatever the server says about them.
pub(crate) const LONGEST_PATIENCE: u64 = 10_000;
/// Input confirmed after more than this is reported: it ran long after it was typed. And input that waits longer than this
/// doesn't go again until the host is heard, or, if the session wants that, until somebody says yes.
const LATE: u64 = 30_000;
/// What of a long paste is on its way at once: one instruction of several datagrams, which may overtake each other. The
/// next one waits for its confirmation, because a newer instruction ends an unfinished older one (W 3). It gets smaller
/// when it doesn't arrive.
const WINDOW: usize = 8 * STATE_KEYS;
/// After so many tries in vain the next ones come later and later, once the link is lost.
const QUICK_TRIES: u32 = 3;
const CLOSE_RESEND: u64 = 250;
/// Closing a tab ends its threads within a second.
const CLOSE_WAIT: u64 = 800;
/// A host that is silent for longer than this is asked less and less often, down to once in [`SLOWEST`]. It answers the
/// next packet whenever that comes (W 8), so waiting loses nothing.
const SLOWER: u64 = 20_000;
const SLOWEST: u64 = 60_000;
/// A key press or a change of network asks at once, but not more often than this.
const ASK: u64 = 1_000;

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
    /// Instructions with more to draw than [`draw_limit`] allows.
    pub too_much: u64,
}

/// What an instruction may cost, in cells written. Size alone doesn't bound it: `ESC [ 2 J` is 4 bytes, packs to
/// almost nothing and writes the whole screen. A repaint of everything costs one screen.
fn draw_limit(cells: usize, bytes: usize) -> usize {
    cells
        .saturating_mul(64)
        .saturating_add(bytes.saturating_mul(4))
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
    /// When the server confirmed input last.
    confirmed_at: u64,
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
    /// The link was lost when we looked last; how often that has happened, and the keys that were dropped then because no
    /// packet had had them.
    lost: bool,
    /// Late input isn't sent again without a yes.
    ask_first: bool,
    held: Hold,
    /// The hold ended here last.
    let_go: u64,
    outages: u64,
    dropped: usize,
    closing: Option<u64>,
    end: Option<End>,
}

/// Input that waits for more than [`LATE`] stays here; only empty packets ask the host for its state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hold {
    No,
    /// The host isn't heard yet.
    Gap,
    /// The host is there and doesn't have it: somebody has to say yes.
    Asks,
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
    /// When a new state went out last.
    new_at: Option<u64>,
    /// See [`WINDOW`].
    window: usize,
    /// Up to here the window doubles; above it, it grows by one state. As TCP does it (RFC 5681, 3.1).
    calm: usize,
    /// The packet that asks for a lost confirmation is out, and the input itself comes again right after it.
    probing: bool,
    /// The highest number that went out with everything before it.
    high: u64,
    /// The state the latest datagrams lead to.
    cursor: u64,
    /// When the oldest unconfirmed input was sent last, and how often in vain.
    whole_at: u64,
    tries: u32,
    reply: Option<u16>,
    /// A packet is wanted now, and when that was so last: the slow steps count from there.
    ask: bool,
    asked: u64,
}

/// Room for one instruction of ours: the keys, sizes between them and what stands around.
const OUT: usize = WINDOW + 1024;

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
                confirmed_at: 0,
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
                lost: false,
                ask_first: false,
                held: Hold::No,
                let_go: 0,
                outages: 0,
                dropped: 0,
                closing: None,
                end: None,
            },
            out: Outgoing {
                // Growing would leave copies of typed text behind.
                packed: Vec::with_capacity(OUT),
                diff: Vec::with_capacity(OUT),
                message: Vec::with_capacity(OUT),
                window: WINDOW,
                calm: WINDOW,
                ..Outgoing::default()
            },
        };
        c.size(cols, rows);
        c
    }

    /// A packet that came from the server's address. Its buffer is overwritten.
    pub fn receive(&mut self, now: Millis, packet: &mut [u8]) -> Received {
        // Before this packet makes everything look well again: an outage must not go unnoticed.
        self.look(now.0);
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
        if !self.look(now.0) || self.state.closing.is_some() {
            if !bytes.is_empty() && self.state.lost {
                self.ask(now);
            }
            return Taken::No;
        }
        match self.state.input.keys(bytes) {
            true => Taken::All,
            false => Taken::Full,
        }
    }

    /// Whether the link is confirmed. When it isn't, new keys are refused at once and a running paste waits. When that
    /// lasts, the link is lost: the keys that no packet has had are dropped, because they would run much later, into
    /// whatever the host shows then.
    fn look(&mut self, now: u64) -> bool {
        let live = matches!(self.health(Millis(now)), Health::Live { .. });
        let s = &mut self.state;
        let lost = s.lost_at().is_some_and(|t| now >= t);
        if lost && !s.lost {
            s.outages += 1;
            s.dropped += s.input.drop_unsent();
        }
        s.lost = lost;
        if s.held == Hold::No
            && s.input.waiting_keys() > 0
            && s.unconfirmed_since()
                .is_some_and(|t| now >= t.max(s.let_go) + LATE)
        {
            s.held = Hold::Gap;
            let o = &mut self.out;
            if o.at < o.packed.len() {
                // Half of an instruction with keys, from before a sleep.
                o.packed.zeroize();
                o.at = 0;
                o.id += 1;
            }
        }
        live
    }

    /// Input that was sent once and never confirmed goes again after a long gap only when [`Client::send_late`] is
    /// called. Without this it goes as soon as the host is heard.
    pub fn ask_before_late(&mut self, ask: bool) {
        self.state.ask_first = ask;
    }

    /// The host is back and doesn't have this input, which was typed so long ago: whoever uses the session says whether it
    /// still goes out, or ends the session.
    pub fn waits_for_yes(&self, now: Millis) -> Option<(usize, Duration)> {
        let s = &self.state;
        let since = s.input.waiting_since().filter(|_| s.held == Hold::Asks)?;
        let ago = Duration::from_millis(now.0.saturating_sub(since));
        Some((s.input.waiting_keys(), ago))
    }

    /// The yes to that. `false`: there was no question any more.
    pub fn send_late(&mut self, now: Millis) -> bool {
        let asked = self.state.held == Hold::Asks;
        if asked {
            self.state.let_go(now.0, &mut self.out);
        }
        asked
    }

    /// How often the link was lost. Whoever hands over a paste piece by piece gives up the rest when
    /// this changes.
    pub fn outages(&self) -> u64 {
        self.state.outages
    }

    /// Bytes of taken input that were dropped since the last call, because the link was lost before any
    /// packet had them.
    pub fn dropped(&mut self) -> usize {
        std::mem::take(&mut self.state.dropped)
    }

    /// Asks a silent host now instead of at the next slow step: somebody typed, or the network changed.
    pub fn ask(&mut self, now: Millis) {
        let (s, o) = (&self.state, &mut self.out);
        if s.end.is_none() && o.last.is_none_or(|t| now.0 >= t + ASK) {
            (o.asked, o.ask) = (now.0, true);
        }
    }

    /// Bytes of input that no packet has had yet.
    pub fn unsent(&self) -> usize {
        self.state.input.unsent_keys()
    }

    /// Forgets that input, to stop a paste. Returns how much it was.
    pub fn drop_unsent(&mut self) -> usize {
        self.state.input.drop_unsent()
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
        match s.unconfirmed_since() {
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
        let late = s.unconfirmed_since().map(|t| t + s.patience());
        let changes = [silent, late, s.lost_at()]
            .into_iter()
            .flatten()
            .filter(|t| *t > now.0 && s.end.is_none());
        changes.chain(self.send_at(now.0)).min().map(Millis)
    }

    /// How long after the last packet a host that was silent for long then gets the next one.
    fn slow_step(&self) -> Option<u64> {
        let since = self.state.heard?.max(self.out.asked);
        let quiet = self.out.last?.saturating_sub(since);
        (quiet >= SLOWER).then(|| (quiet / 4).clamp(BEAT, SLOWEST))
    }

    /// Whether what was typed may go out for the first time. Before the first answer that is only the size.
    fn may_begin(&self, now: u64) -> bool {
        let confirmed = matches!(
            self.health(Millis(now)),
            Health::Live { .. } | Health::Starting(_)
        );
        confirmed && self.state.input.unsent()
    }

    /// When a packet is due.
    fn send_at(&self, now: u64) -> Option<u64> {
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
        if o.ask {
            return Some(0);
        }
        let last = o.last.unwrap_or(s.began);
        if let Some(step) = self.slow_step() {
            return Some(last + step);
        }
        let again = s
            .input
            .waiting_since()
            .map(|_| o.whole_at + self.resend_after(now));
        let confirmed = s.input.confirmed();
        if s.held != Hold::No {
            // Once the question stands, the host's own beats say what it has.
            let ask = again.filter(|_| s.held == Hold::Gap);
            return [Some(last + BEAT), ask, s.ack_due]
                .into_iter()
                .flatten()
                .min();
        }
        if s.input.cost(confirmed, o.cursor) > STATE_KEYS {
            // Several datagrams are on their way: anything newer would end them.
            return again;
        }
        let beat = last + BEAT;
        let to = s.input.reach(confirmed, o.window);
        let room = o.window.saturating_sub(s.input.cost(confirmed, to));
        let further = to > o.cursor
            || to == s.input.newest() && self.may_begin(now) && s.input.can_make(room);
        let new = further.then(|| o.new_at.map_or(0, |t| t + s.rtt.pace()));
        [Some(beat), new, again, s.ack_due]
            .into_iter()
            .flatten()
            .min()
    }

    /// Until the link is lost this stays the same, always more than a round trip: on a line that loses packets the next
    /// try is what brings a paste through before that.
    fn resend_after(&self, now: u64) -> u64 {
        let first = self.state.rtt.late() + SERVER_WAIT;
        if self.state.lost_at().is_some_and(|t| now < t) {
            return first.min(LONGEST_RESEND);
        }
        let later = self.out.tries.saturating_sub(QUICK_TRIES).min(6);
        (first << later).min(LONGEST_RESEND)
    }

    /// Writes the next packet that is due; `false`: nothing is. Call it until then.
    pub fn send(&mut self, now: Millis, to: &mut Datagram) -> bool {
        let now = now.0;
        self.look(now);
        if self.send_at(now).is_none_or(|t| t > now) {
            return false;
        }
        if self.out.at >= self.out.packed.len() {
            if let Some(t) = self.state.closing
                && now >= t + CLOSE_WAIT
            {
                self.state.end = Some(End::ByUs(false));
                return false;
            }
            self.pack(now, true);
        }
        self.seal(now, to)
    }

    /// Writes one packet that ends the session, whatever state it is in, for when nobody waits for an answer any more.
    /// Without one the shell on the host would stay until mosh-server gives up. `false`: the host has ended it already.
    pub fn last_word(&mut self, now: Millis, to: &mut Datagram) -> bool {
        let end = self.state.end;
        if matches!(end, Some(End::ByHost | End::ByUs(true) | End::UsedUp)) {
            return false;
        }
        self.state.end = None;
        self.state.closing.get_or_insert(now.0);
        if self.out.at > 0 {
            // The rest of a larger one stays here, and its number isn't used again.
            self.out.id += 1;
        }
        self.pack(now.0, false);
        let sealed = self.seal(now.0, to);
        self.state.end = Some(end.unwrap_or(End::ByUs(false)));
        sealed
    }

    fn seal(&mut self, now: u64, to: &mut Datagram) -> bool {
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

    /// Builds the next instruction: new input or old input again, always with our newest ack. `input`: whether an end
    /// still takes the last keys along.
    fn pack(&mut self, now: u64, input: bool) {
        let resend_after = self.resend_after(now);
        let may_begin = self.may_begin(now);
        let (s, o) = (&mut self.state, &mut self.out);
        let closing = s.closing.is_some();
        o.ask = false;
        if o.last.is_some_and(|l| now >= l + SLOWEST + BEAT) {
            // Nothing waits that long: the computer slept, and its network may need some tries.
            o.asked = now;
        }
        let waiting = s.input.waiting_since();
        let again = waiting.is_some_and(|t| t < now) && now >= o.whole_at + resend_after;
        // Always from the last confirmed state: then no lost packet holds anything up.
        let confirmed = s.input.confirmed();
        // Where the packet begins and, when input goes again, ends.
        let (mut from, mut again_to) = (confirmed, None);
        let held = s.held != Hold::No && !closing;
        if held {
            // No input: does the host have all that was sent, or if not, is it there at all? In turn, because it ignores
            // the first question when the answer is no.
            again_to = Some(confirmed);
            if again && !o.probing && o.high > confirmed {
                (from, again_to) = (o.high, Some(s.input.renumber(o.high)));
            }
            if again {
                (o.whole_at, o.tries) = (now, o.tries + 1);
            }
        } else if again && !closing {
            // Was the input lost, or only its confirmation? The server confirms a number once (W 4), so each try has one it
            // can't have yet.
            if !o.probing {
                // Every packet more is one more that can be lost, so it goes on with one.
                o.calm = (o.window / 2).max(STATE_KEYS);
                o.window = STATE_KEYS;
            }
            let step = s.input.reach(confirmed, STATE_KEYS);
            if !o.probing && s.input.cost(step, o.high) > 0 {
                // More than that went out. If the server has all of it, this brings the confirmation, and if it doesn't, it
                // doesn't know where this begins and ignores it.
                (from, again_to) = (o.high, Some(s.input.renumber(o.high)));
            } else {
                again_to = Some(s.input.renumber(step));
            }
        }
        o.probing = from != confirmed;
        // A state goes out in the instruction it is made for, never later: what no packet had can still be dropped.
        // A closed tab takes along what was typed just now, not a paste.
        let too_late = closing && (o.tries > 0 || s.input.unsent_keys() > STATE_KEYS);
        if s.end.is_none() && may_begin && !again && !too_late {
            while s.input.reach(confirmed, o.window) == s.input.newest() {
                let room = o.window - s.input.cost(confirmed, s.input.newest()).min(o.window);
                if !s.input.make_state(now, room) {
                    break;
                }
            }
        }
        let newest = s.input.newest();
        let mut to = again_to.unwrap_or_else(|| s.input.reach(confirmed, o.window));
        o.diff.zeroize();
        if closing {
            // Keys that are late stay here (see `close`).
            let late = s
                .unconfirmed_since()
                .is_some_and(|t| now >= t + s.patience());
            if input && !late && s.input.reach(confirmed, STATE_KEYS) == newest {
                s.input.diff(confirmed, newest, &mut o.diff);
            }
            to = END;
            o.tries += 1;
            o.whole_at = now;
        } else if from != confirmed {
            s.input.diff(from, to, &mut o.diff);
        } else {
            s.input.diff(confirmed, to, &mut o.diff);
            if to > confirmed {
                if again {
                    o.tries += 1;
                    s.counters.resent += 1;
                }
                o.whole_at = now;
            }
            if to > o.cursor {
                o.new_at = Some(now);
            }
            o.cursor = to;
            o.high = o.high.max(to);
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
    /// When the link is lost unless something comes: nothing was heard, or nothing confirmed, for the time in which two
    /// beats of the server would have come.
    fn lost_at(&self) -> Option<u64> {
        let unconfirmed = self
            .unconfirmed_since()
            .map(|t| t + SILENT.max(self.patience()));
        let silent = self.heard? + SILENT;
        Some(unconfirmed.map_or(silent, |t| t.min(silent)))
    }

    fn patience(&self) -> u64 {
        (4 * self.rtt.mean().unwrap_or(0)).clamp(NOT_CONFIRMED, LONGEST_PATIENCE)
    }

    /// What was held goes out again, at once.
    fn let_go(&mut self, now: u64, out: &mut Outgoing) {
        (self.held, self.let_go) = (Hold::No, now);
        (out.whole_at, out.tries, out.probing) = (0, 0, false);
    }

    /// Since when input waits and the server confirms nothing. While it confirms one part of a paste after the other, the
    /// link is well, however long the last part waits.
    fn unconfirmed_since(&self) -> Option<u64> {
        Some(self.input.waiting_since()?.max(self.confirmed_at))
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
                self.confirmed_at = now;
                if out.tries == 0 {
                    let more = if out.window < out.calm {
                        out.window.min(out.calm - out.window)
                    } else {
                        STATE_KEYS
                    };
                    out.window = (out.window + more).min(WINDOW);
                }
                out.tries = 0;
                // The oldest one left was sent after what was just confirmed.
                out.whole_at = self.input.waiting_since().unwrap_or(now).max(out.whole_at);
            }
            let held = self.held != Hold::No;
            if held && self.input.waiting_keys() == 0 {
                self.held = Hold::No;
            } else if held && self.ask_first {
                self.held = Hold::Asks;
            } else if held {
                self.let_go(now, out);
            }
            // Held input wasn't sent again, so what the host has of it came in time.
            if done.bytes > 0 && done.age > LATE && !held {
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
        // The whole diff is checked before anything is drawn, all but what drawing it costs.
        let too_large = |p: Part<'_>| matches!(p, Part::Size(c, r) if c > MAX_COLS || r > MAX_ROWS);
        let Some(parts) = Parts::check(i.diff)
            .ok()
            .filter(|p| !p.iter().any(too_large))
        else {
            return self.broken();
        };
        let cells = parts
            .iter()
            .map(|p| match p {
                Part::Size(c, r) => usize::from(c) * usize::from(r),
                _ => 0,
            })
            .fold(self.screen.cols() * self.screen.rows().len(), usize::max);
        self.screen.allow(draw_limit(cells, i.diff.len()));
        let before = (self.events.len(), self.bell_at, self.clipboard_at);
        if back > 0 {
            self.screen.put_back(base);
        }
        for part in parts.iter() {
            match part {
                Part::Size(c, r) => self.screen.size(c, r),
                Part::Bytes(b) => self.draw(i.from, i.to, b),
                // For local echo, which the first version doesn't have.
                Part::EchoAck(_) => {}
            }
        }
        if self.screen.over() {
            // Nothing of it stays: the screen is the newest one again.
            if let Some((f, _)) = self.frames.get(newest) {
                self.screen.put_back(f);
            }
            self.events.truncate(before.0);
            (self.bell_at, self.clipboard_at) = (before.1, before.2);
            self.counters.too_much += 1;
            return self.broken();
        }
        self.broken_in_a_row = 0;
        if back > 0 {
            self.counters.restored += 1;
            self.counters.furthest = self.counters.furthest.max(back);
        }
        self.screen.end_step();
        self.counters.steps += 1;
        self.draw |= back > 0 || !i.diff.is_empty();
        if i.to == END {
            self.end = Some(End::ByHost);
            return self.answer(fresh, now);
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
