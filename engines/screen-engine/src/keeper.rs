//! The one thread that decides: it hears the app, the guests, the screen and the clock, owns the gate, and is the only
//! one that speaks to the app. So what the app hears is in the order in which it happened.
//!
//! While nobody is in there is no clock: the thread sleeps until something is said.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use myxterm_net_servers::{self as servers, Clients, StartError};
use myxterm_screen::input::Held as Down;
use myxterm_screen::keys::{MODIFIERS, Vk};
use myxterm_screen::{Away as Gone, Hand, Monitor};
use myxterm_screen_share::pipe::{Away, Command, End, Event, Held, Program, VERSION};
use myxterm_screen_share::plan::{LONGEST, Plan, Way};
use myxterm_screen_share::state::GUESTS;
use tokio::sync::oneshot;

use crate::capture::Capture;
use crate::door::{Common, Vnc};
use crate::gate::Gate;
use crate::shown::{Shown, lock};
use crate::system::Sys;

/// So much may wait for the keeper. Whoever has more waits itself.
pub const WORDS: usize = 256;
/// Events that the app didn't read yet. More: it hangs, and the run ends.
pub const EVENTS: usize = 256;

/// Let in: it ends when this is dropped.
type Leave = oneshot::Receiver<()>;

/// What the keeper hears.
pub enum Word {
    App(Command),
    /// Knows the password. `reply`: may it look?
    Knock {
        id: u64,
        ip: IpAddr,
        /// The far end of its connection, and when it was there.
        from: Option<(SocketAddr, SystemTime)>,
        reply: oneshot::Sender<Option<Leave>>,
    },
    Gone(u64),
    Key {
        id: u64,
        sym: u32,
        down: bool,
    },
    Pointer {
        id: u64,
        at: (u16, u16),
        buttons: u8,
    },
    /// The screen can't be seen, or can again.
    Away(Option<Gone>),
    /// The monitor has another place or size.
    Moved(Monitor),
    NoScreen,
    /// The password is worth nothing any more.
    Used,
    /// The person at the computer did something: the gate asks the hand.
    Person,
    Door(servers::Event),
    /// The app closed the pipe, wrote nonsense, or is gone.
    AppGone,
}

/// How often the app took control back, or ended the run, since the keeper last heard of it. Counted before the word
/// waits behind what a guest still sent: nothing of that is carried out any more (code review S8).
#[derive(Clone, Default)]
pub struct Back(Arc<AtomicU32>);

impl Back {
    /// To be told of each command of the app's, once, before it goes to the keeper.
    pub fn read(&self, c: &Command) {
        if matches!(c, Command::Control(None) | Command::End) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn heard(&self) {
        let less = |n: u32| n.checked_sub(1);
        let _ = (self.0).try_update(Ordering::SeqCst, Ordering::SeqCst, less);
    }

    fn on_its_way(&self) -> bool {
        self.0.load(Ordering::SeqCst) != 0
    }
}

/// The app's way to the keeper. When it is dropped the keeper hears that the app is gone; the closed channel alone
/// would say nothing, as the guests and the screen use it, too.
pub struct App(pub SyncSender<Word>);

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.send(Word::AppGone);
    }
}

/// A guest from its knock on.
struct Known {
    ip: IpAddr,
    reply: Option<oneshot::Sender<Option<Leave>>>,
    /// Dropped: its connection ends.
    stay: Option<oneshot::Sender<()>>,
}

struct Keeper {
    system: Sys,
    events: SyncSender<Event>,
    /// Its own ear, for the hand.
    to: SyncSender<Word>,
    common: Arc<Common>,
    gate: Gate<Box<dyn Hand>>,
    capture: Capture,
    door: servers::Run,
    monitor: Monitor,
    known: HashMap<u64, Known>,
    back: Back,
    /// Why the screen can't be seen, by the system; and by the app's word.
    away: Option<Gone>,
    secret: bool,
    told: Option<Away>,
    had: Option<u64>,
    /// What is left of [`LONGEST`] for more time.
    more: Duration,
}

/// What the app reads, or it hangs.
fn say(to: &SyncSender<Event>, e: Event) -> Result<(), End> {
    match to.try_send(e) {
        Ok(()) => Ok(()),
        Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => Err(End::NoApp),
    }
}

fn next(words: &Receiver<Word>) -> Option<Command> {
    loop {
        match words.recv() {
            Ok(Word::App(c)) => return Some(c),
            Ok(Word::AppGone) | Err(_) => return None,
            Ok(_) => {}
        }
    }
}

/// Runs until the end, and says why it ended (also to the app). `words` closes when the app is gone.
pub fn run(
    words: &Receiver<Word>,
    to: &SyncSender<Word>,
    events: &SyncSender<Event>,
    system: &Sys,
    back: &Back,
) -> End {
    let end = match start(words, to, events, system, back) {
        Ok(Some(mut keeper)) => {
            let end = keeper.keep(words);
            keeper.close();
            end
        }
        Ok(None) => End::Asked,
        Err(end) => end,
    };
    let _ = say(events, Event::Ended(end));
    end
}

/// `None`: this helper only let go of keys.
fn start(
    words: &Receiver<Word>,
    to: &SyncSender<Word>,
    events: &SyncSender<Event>,
    system: &Sys,
    back: &Back,
) -> Result<Option<Keeper>, End> {
    match next(words) {
        Some(Command::Hello(VERSION)) => say(events, Event::Hello(VERSION))?,
        _ => return Err(End::Failed),
    }
    let mut ours = None;
    let (plan, password) = loop {
        match next(words) {
            Some(Command::Start(plan, password)) => break (plan, password),
            Some(Command::Ours(o)) => ours = Some(o),
            Some(Command::Release(held)) => {
                // No door and no picture in this kind of run.
                let mut all = down(&held);
                // The list is what the app heard last. The helper that died may have pressed one more: the keys that
                // would change everything the person types are let go in any case (code review S2).
                all.keys.extend(MODIFIERS);
                system.release(&all);
                return Ok(None);
            }
            Some(Command::End) | None => return Err(End::Asked),
            Some(_) => return Err(End::Failed),
        }
    };
    if let Some(o) = ours {
        system.ours(o);
    }
    if !system.knows_lock() {
        say(events, Event::LockUnknown)?;
    }
    let monitor = choose(&system.monitors(), &plan).ok_or(End::NoScreen)?;
    let shown = Shown::new(monitor.width, monitor.height).ok_or(End::NoScreen)?;
    let shown = Arc::new(Mutex::new(shown));
    let common = Arc::new(Common::new(password, Arc::clone(&shown), to.clone()));
    let capture = Capture::start(Arc::clone(system), monitor.clone(), shown, to.clone())
        .map_err(|_| End::Failed)?;
    let here = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let (service, news) = (Arc::clone(&common), to.clone());
    let door = servers::start(
        servers::Common {
            ip: here,
            card: String::new(),
            clients: Clients::Only(vec![servers::clients::Net {
                addr: here,
                prefix: 32,
            }]),
            stop_after: Some(plan.stop_after),
        },
        move || {
            Ok(vec![Box::new(Vnc {
                port: plan.port,
                common: service,
            })])
        },
        move |e| {
            let _ = news.send(Word::Door(e));
        },
    )
    .map_err(|_| End::Failed)?;
    Ok(Some(Keeper {
        system: Arc::clone(system),
        events: events.clone(),
        to: to.clone(),
        common,
        gate: Gate::new(Instant::now()),
        capture,
        door,
        monitor,
        known: HashMap::new(),
        back: back.clone(),
        away: None,
        secret: false,
        told: None,
        had: None,
        more: LONGEST.saturating_sub(plan.stop_after),
    }))
}

fn choose(all: &[Monitor], plan: &Plan) -> Option<Monitor> {
    // Both ways lead to the same door on this computer.
    let (Way::ThisComputer | Way::ThroughServer) = plan.way;
    let meant = |m: &&Monitor| match plan.monitor {
        Some(id) => i64::try_from(m.id) == Ok(id),
        None => m.first,
    };
    all.iter().find(meant).cloned()
}

fn down(held: &Held) -> Down {
    Down {
        keys: held
            .keys
            .iter()
            .map(|(code, extended)| Vk {
                code: *code,
                extended: *extended,
            })
            .collect(),
        buttons: held.buttons,
    }
}

impl Keeper {
    fn keep(&mut self, words: &Receiver<Word>) -> End {
        loop {
            let now = Instant::now();
            let word = match self.somebody() {
                // Asleep until something is said.
                false => words.recv().map_err(|_| RecvTimeoutError::Disconnected),
                true => words.recv_timeout(self.gate.next(now).saturating_duration_since(now)),
            };
            let heard = match word {
                Ok(w) => self.hear(w),
                Err(RecvTimeoutError::Timeout) => Ok(()),
                Err(RecvTimeoutError::Disconnected) => Err(End::NoApp),
            };
            if let Err(end) = heard.and_then(|()| self.settle()) {
                return end;
            }
        }
    }

    /// Whether a guest is in. Only then the app must show its bar and say so.
    fn somebody(&self) -> bool {
        self.known.values().any(|k| k.stay.is_some())
    }

    fn hear(&mut self, w: Word) -> Result<(), End> {
        let now = Instant::now();
        match w {
            Word::App(c) => return self.told(c, now),
            // Full: a no that isn't the person's, so it doesn't count as one.
            Word::Knock { reply, .. } if self.known.len() >= GUESTS => {
                let _ = reply.send(None);
            }
            Word::Knock {
                id,
                ip,
                from,
                reply,
            } => {
                let program = (from.and_then(|(at, then)| self.system.program(at, then)))
                    .and_then(|name| Program::new(&name));
                self.known.insert(
                    id,
                    Known {
                        ip,
                        reply: Some(reply),
                        stay: None,
                    },
                );
                return say(
                    &self.events,
                    Event::Knock {
                        guest: id,
                        ip,
                        program,
                    },
                );
            }
            Word::Gone(id) => {
                self.gate.left(id);
                if self.known.remove(&id).is_some() {
                    self.settle()?;
                    return say(&self.events, Event::Left(id));
                }
            }
            // What waits before "Take back".
            Word::Key { .. } | Word::Pointer { .. } if self.back.on_its_way() => {}
            Word::Key { id, sym, down } => {
                let _ = self.gate.key(id, sym, down, now);
            }
            Word::Pointer { id, at, buttons } => {
                let _ = self.gate.pointer(id, at, buttons, now);
            }
            Word::Away(away) => {
                self.away = away;
                // Whoever comes back to the computer decides anew. A question of the system comes and goes: 10 s.
                if matches!(away, Some(Gone::Locked | Gone::OtherSession)) {
                    self.gate.take_back();
                }
            }
            Word::Moved(m) => {
                // The hand knows the old place.
                self.gate.take_back();
                self.monitor = m;
            }
            Word::NoScreen => return Err(End::NoScreen),
            Word::AppGone => return Err(End::NoApp),
            Word::Used => return say(&self.events, Event::Used),
            // `settle` asks.
            Word::Person => {}
            Word::Door(e) => return self.door(e),
        }
        Ok(())
    }

    fn told(&mut self, c: Command, now: Instant) -> Result<(), End> {
        match c {
            Command::Answer { guest, look } => self.answer(guest, look, now)?,
            Command::Control(None) => {
                self.back.heard();
                self.gate.take_back();
                if self.had.is_none() {
                    // It is over already, or never began. The app waits for this word in every case.
                    say(&self.events, Event::Closed)?;
                }
            }
            Command::Control(Some(guest)) => {
                let there = self.known.get(&guest).is_some_and(|k| k.stay.is_some());
                let (system, monitor, to) = (&self.system, &self.monitor, self.to.clone());
                // Full: there are words enough, and each of them asks the hand.
                let wake = Box::new(move || drop(to.try_send(Word::Person)));
                if !there || !self.gate.give(guest, now, || system.hand(monitor, wake)) {
                    // The app believes that this guest has control now. If another one had it, `settle` says so.
                    self.gate.take_back();
                    if self.had.is_none() {
                        say(&self.events, Event::Closed)?;
                    }
                }
            }
            Command::Beat => self.gate.beat(now),
            Command::Ours(ours) => self.system.ours(ours),
            Command::Secret(on) => {
                self.secret = on;
                if on {
                    self.settle()?;
                    say(&self.events, Event::Covered)?;
                }
            }
            Command::Drop(guest) => {
                self.gate.left(guest);
                if let Some(k) = self.known.get_mut(&guest) {
                    (k.reply, k.stay) = (None, None);
                }
            }
            Command::NewPassword(p) => self.common.new_password(p),
            Command::Longer(by) => {
                let by = by.min(self.more);
                self.more -= by;
                self.door.longer(by);
            }
            Command::End => return Err(End::Asked),
            Command::Hello(_) | Command::Start(..) | Command::Release(_) => {
                return Err(End::Failed);
            }
        }
        Ok(())
    }

    fn answer(&mut self, guest: u64, look: bool, now: Instant) -> Result<(), End> {
        let first = !self.somebody();
        let Some(k) = self.known.get_mut(&guest) else {
            return Ok(());
        };
        let Some(reply) = k.reply.take() else {
            return Ok(());
        };
        if !look {
            self.common.no(k.ip);
            let _ = reply.send(None);
            return Ok(());
        }
        let (stay, leave) = oneshot::channel();
        if reply.send(Some(leave)).is_err() {
            return Ok(());
        }
        k.stay = Some(stay);
        if first {
            // From now on the app must say that its bar is there.
            self.gate = Gate::new(now);
        }
        say(&self.events, Event::In(guest))
    }

    fn door(&mut self, e: servers::Event) -> Result<(), End> {
        match e {
            servers::Event::Listening(at) => match at.first() {
                Some(at) => say(&self.events, Event::Listening(at.addr.port())),
                None => Err(End::Failed),
            },
            servers::Event::EndsSoon => say(&self.events, Event::Soon),
            servers::Event::Ended(end) => Err(match end {
                servers::End::Stopped => End::Asked,
                servers::End::TimeUp => End::TimeUp,
                servers::End::Failed(StartError::PortTaken(..) | StartError::PortReserved(..)) => {
                    End::PortTaken
                }
                _ => End::Failed,
            }),
            _ => Ok(()),
        }
    }

    /// After every word: what follows from it for the gate, the picture and the app.
    fn settle(&mut self) -> Result<(), End> {
        let now = Instant::now();
        let somebody = self.somebody();
        self.gate.away(self.away.is_some() || self.secret, now);
        let passed = match somebody {
            true => self.gate.pass(now),
            false => Default::default(),
        };
        let grey = self.away.is_some() || self.secret || (somebody && self.gate.grey());
        // Nor does the next guest begin with a picture from before it came.
        lock(&self.common.shown).grey(grey || !somebody);
        // Away by the system: somebody must look when it comes back. Grey by the app's word: nobody looks.
        self.capture
            .look(somebody && (!grey || (self.away.is_some() && !self.secret)));

        if let Some(held) = self.gate.held_news() {
            let keys = held.keys.iter().map(|k| (k.code, k.extended)).collect();
            let buttons = held.buttons;
            say(&self.events, Event::Held(Held { keys, buttons }))?;
        }
        self.common.house(self.known.len());
        let has = self.gate.in_control();
        self.common
            .control
            .store(has.unwrap_or(0), Ordering::Release);
        if self.had.is_some() && has.is_none() {
            say(&self.events, Event::Closed)?;
        }
        self.had = has;
        let away = match self.away {
            Some(Gone::SecureDesktop) => Some(Away::Question),
            Some(Gone::Locked) => Some(Away::Locked),
            Some(Gone::OtherSession) => Some(Away::OtherSession),
            Some(Gone::Changed | Gone::Failed(_)) => Some(Away::Failed),
            None if self.gate.new_yet() && !self.secret => None,
            None => grey.then_some(Away::App),
        };
        if away != self.told {
            self.told = away;
            say(&self.events, Event::Away(away))?;
        }
        if passed.end {
            return Err(End::NoApp);
        }
        Ok(())
    }

    /// First the hand, then the guests, then the door.
    fn close(&mut self) {
        self.gate.take_back();
        self.common.control.store(0, Ordering::Release);
        if self.gate.held_news().is_some() {
            let _ = say(&self.events, Event::Held(Held::default()));
        }
        if self.had.take().is_some() {
            let _ = say(&self.events, Event::Closed);
        }
        self.known.clear();
        self.door.stop();
    }
}
