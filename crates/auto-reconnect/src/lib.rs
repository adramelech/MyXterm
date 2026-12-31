//! Automatic reconnect of dropped SSH sessions (issue #327, a follow-up to the reconnect bar SSH-012).
//!
//! Design: `docs/design/AUTO_RECONNECT.md`, narrowed by Fable's review (M1–M13) and code review (1–8). This crate
//! holds the decisions only: who may reconnect by itself, when the next try is, and when automatic mode stops. It
//! arms no timer and connects nothing, and reads no clock except [`awake`] (a clock that stops in sleep). The app passes in the time, keeps **one** one-shot timer for
//! [`Scheduler::next_deadline`] (Fable S1), and does the connecting.
//!
//! What the app owns, not this crate: holding input after an automatic reconnect until the user acknowledges (M1),
//! keeping the pane out of multi-input (M2), never starting a sign-in that needs a person (M4) or a secret release
//! that needs a press (M5), and the bar (M13).

#![deny(unsafe_code)]

mod awake;
pub use awake::{SleepWatch, WAKE_WINDOW, awake, wake_window};

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant, SystemTime};

/// A pane, as the app numbers it.
pub type PaneId = u64;

/// How a session ended (Fable M8). Only [`End::Lost`] can start an automatic reconnect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// The remote shell exited with a status or a signal.
    Exited,
    /// The server said no: an SSH disconnect message, or the shell channel closed with no status while the
    /// transport was still up. Never retried.
    ClosedByPeer,
    /// Local evidence only: our keepalive timed out, or the socket returned an error or EOF with no disconnect
    /// message.
    Lost,
    /// The user's own Disconnect.
    ByUser,
    /// The engine failed (an I/O-thread panic, an internal error).
    Failed,
    /// The engine could not tell (a transport reason did not arrive in time). Unknown is not lost.
    Unknown,
}

impl End {
    /// Whether this end may start an automatic reconnect.
    pub fn may_retry(self) -> bool {
        self == End::Lost
    }
}

/// How one automatic attempt ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attempt {
    /// Signed in and the shell channel is open: the engine's event, not the spawn (Fable M7).
    Up,
    /// Never reached the server: name lookup, no route, refused, a timeout before the server's banner.
    Unreachable,
    /// Reached the server; sign-in was refused.
    AuthFailed,
    /// The host key is unknown or changed. The card is shown only when the user asks (R).
    HostKey,
    /// Sign-in would need a person: keyboard-interactive, a one-time code, a password with nothing stored, a locked
    /// key, a touch or a confirmation. The attempt stopped before it asked (Fable M4).
    NeedsUser,
    /// Refused here before connecting: a locked vault, an external password manager, a credential marked rejected
    /// (Fable M5).
    Refused,
    /// Reached the server, which then ended it another way (closed by the server during sign-in).
    ServerEnded,
    /// The SSH agent held a signature longer than a machine would: it is asking someone (a confirmation, a touch).
    /// Every automatic reconnect stops, and stays off for agent sign-ins until the user signs in (Fable recheck R2).
    AgentWaiting,
}

impl Attempt {
    /// Whether the try reached the server, so it counts against the destination's budget (Fable M6).
    pub fn reached_server(self) -> bool {
        matches!(
            self,
            Attempt::Up
                | Attempt::AuthFailed
                | Attempt::HostKey
                | Attempt::NeedsUser
                | Attempt::ServerEnded
                | Attempt::AgentWaiting
        )
    }
}

/// Why a pane is not reconnected automatically at all (Fable M3, M9, M10, S2). The bar says it in a few words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotAuto {
    /// The setting is off (the default).
    Off,
    /// An administrator's policy keeps it off.
    Locked,
    /// This session (or its folder) says never.
    SessionNever,
    /// PROD, by the saved session now or by the pane's bound flag.
    Prod,
    /// Quick connect or paste-to-connect: nothing ever classified the destination.
    Unsaved,
    /// The session runs a command on connect: a reconnect would run it again unasked.
    StartupCommand,
    /// LEGACY: old ciphers or key exchange.
    Legacy,
    /// It connects through a proxy command: a local program that may ask for something or act on its own, so it
    /// never runs with nobody there (Fable code review 5).
    ProxyCommand,
    /// Not the built-in SSH engine (system ssh, mosh, Telnet, serial, local).
    Engine,
    /// It signs in with a stored password and passwords are not allowed for automatic sign-in (Fable M5).
    Password,
    /// It never signed in in this pane, so a host that never worked is not looped on (Fable Q5).
    NeverUp,
}

/// What the app knows about a pane, read fresh each time (at the drop and again when the timer fires, Fable M11).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub setting_on: bool,
    pub locked_off: bool,
    pub session_never: bool,
    pub saved: bool,
    pub prod: bool,
    pub remote_command: bool,
    pub legacy: bool,
    /// It connects through a local proxy command (`ProxyCommand`).
    pub proxy_command: bool,
    pub builtin_engine: bool,
    /// The session signs in with a stored password (rather than a key or the agent).
    pub stored_password: bool,
    /// The user also allowed stored passwords for automatic sign-in (a second setting, off by default).
    pub passwords_allowed: bool,
    /// The pane signed in at least once (the engine's "shell open" event).
    pub was_up: bool,
    /// Each try sends packets to a row of ports first (port knocking).
    pub knocks: bool,
}

/// Whether a pane may reconnect by itself. PROD is named before anything else except the setting being off, so the
/// bar never gives a lesser reason for a PROD pane.
pub fn eligible(f: &Facts) -> Result<(), NotAuto> {
    if f.locked_off {
        return Err(NotAuto::Locked);
    }
    if !f.setting_on {
        return Err(NotAuto::Off);
    }
    if f.prod {
        return Err(NotAuto::Prod);
    }
    if f.session_never {
        return Err(NotAuto::SessionNever);
    }
    if !f.saved {
        return Err(NotAuto::Unsaved);
    }
    if f.remote_command {
        return Err(NotAuto::StartupCommand);
    }
    if f.legacy {
        return Err(NotAuto::Legacy);
    }
    if f.proxy_command {
        return Err(NotAuto::ProxyCommand);
    }
    if !f.builtin_engine {
        return Err(NotAuto::Engine);
    }
    if f.stored_password && !f.passwords_allowed {
        return Err(NotAuto::Password);
    }
    if !f.was_up {
        return Err(NotAuto::NeverUp);
    }
    Ok(())
}

/// Why automatic mode stopped for a pane. Manual R works afterwards in every case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The computer slept past the deadline: the network may be another one now (Fable M12).
    Slept,
    /// The server could not be reached for [`GIVE_UP_AFTER`].
    GaveUp,
    /// [`KNOCK_TRIES`] tries in a row, each with its knocks, didn't reach the server.
    KnockedEnough,
    /// [`SERVER_TRIES`] tries reached this destination in [`SERVER_WINDOW`] (Fable M6).
    Budget,
    /// [`HOURLY_CAP`] automatic reconnects of this pane came up in an hour (Fable M7).
    HourlyCap,
    /// This pane's try reached the server and ended this way, or was refused here.
    SignIn(Attempt),
    /// Another pane to the same destination stopped for this reason (Fable M5, M6).
    Sibling(Attempt),
    /// The saved session changed since the drop (Fable M11).
    Edited,
    /// The pane is no longer eligible when the timer fired.
    Not(NotAuto),
    /// A try ran longer than [`IN_FLIGHT_LIMIT`] without an end (Fable code review 7).
    TookTooLong,
    /// Another pane's try found the SSH agent asking someone (Fable recheck R2): no pane prompts by itself.
    AgentWaiting,
}

/// The first try, and the waits after each try that never reached the server (each "after the previous try
/// ended"). The first wait is 5 s so a screen-reader user can hear the notice and stop it (Fable M13, WCAG 2.2.1).
pub const BACKOFF: [Duration; 4] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(30),
    Duration::from_secs(60),
];
/// Unreachable for this long after the drop: stop.
pub const GIVE_UP_AFTER: Duration = Duration::from_secs(10 * 60);
/// At most this many tries in a row when each one knocks on ports first: more looks like a port scan from the user's
/// address, which a server may then shut out.
pub const KNOCK_TRIES: usize = 4;
/// At most this many tries that reach a destination's server...
pub const SERVER_TRIES: usize = 3;
/// ...in this window.
pub const SERVER_WINDOW: Duration = Duration::from_secs(10 * 60);
/// At most this many tries signing in at once, app-wide (as the bulk-connect queue).
pub const MAX_IN_FLIGHT: usize = 4;
/// At most this many automatic reconnects per pane that came up, per hour.
pub const HOURLY_CAP: usize = 10;
/// At most this many tries that reach a jump host (the first hop the app connects to), for all the targets behind
/// it, in [`SERVER_WINDOW`] (Fable code review 8b).
pub const HOP_TRIES: usize = 10;
/// A try with no end after this long is treated as ended and stops automatic mode for its pane (Fable code review 7:
/// a pane closed during a try must not hold a slot for ever).
pub const IN_FLIGHT_LIMIT: Duration = Duration::from_secs(3 * 60);
const HOUR: Duration = Duration::from_secs(3600);
/// A timer that fires this much later by the wall clock than it was due means the computer slept.
pub const WAKE_SLACK: Duration = Duration::from_secs(30);

/// A pane waiting for, or in, an automatic try.
#[derive(Clone, Debug)]
struct Wait {
    token: u64,
    dest: String,
    /// The first hop the app connects to (the jump host, or the target itself).
    hop: String,
    revision: u64,
    lost_at: Instant,
    due: Instant,
    due_wall: SystemTime,
    tries: usize,
    knocks: bool,
    in_flight: bool,
    /// When the running try started, by both clocks.
    started: Option<(Instant, SystemTime)>,
}

/// What the app does when the timer fires.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Due {
    /// Re-check the pane ([`Scheduler::fire_check`]), then start a try with this token.
    Try { pane: PaneId, token: u64 },
    /// Stop automatic mode for this pane and say why.
    Stop { pane: PaneId, why: Stop },
}

/// After a try ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The token is old: a manual R, a close or a Stop came first. Ignore the result.
    Stale,
    /// Up again. The app holds input until the user acknowledges (M1) and keeps the pane out of multi-input (M2).
    Up,
    /// Not reached; the next try is at this time.
    Again(Instant),
    /// Automatic mode stopped for these panes (this one first).
    Stopped(Vec<(PaneId, Stop)>),
}

/// The automatic reconnect state of every dropped pane, app-wide.
#[derive(Debug, Default)]
pub struct Scheduler {
    waits: HashMap<PaneId, Wait>,
    /// Tries that reached each destination's server, and each first hop, in the last [`SERVER_WINDOW`].
    server: HashMap<String, VecDeque<Instant>>,
    /// When a try to each destination (and each first hop) last came up: until then, one try at a time goes there
    /// (a probe; Fable code review 8).
    last_up: HashMap<String, Instant>,
    /// Automatic reconnects per pane that came up, in the last hour.
    ups: HashMap<PaneId, VecDeque<Instant>>,
    next_token: u64,
    /// A try found the agent asking someone, and the user hasn't signed in since (Fable recheck R2).
    agent_waits: bool,
}

impl Scheduler {
    pub fn new() -> Self {
        Self::default()
    }

    /// A pane's session was lost and the pane is eligible: arm its first try. `dest` is the destination as the
    /// budget counts it (`user@host:port`, through the first jump host); `revision` fingerprints the session's
    /// connection settings, compared again when the timer fires.
    pub fn lost(
        &mut self,
        pane: PaneId,
        dest: &str,
        revision: u64,
        now: Instant,
        wall: SystemTime,
    ) -> Result<(u64, Instant), Stop> {
        self.lost_via(pane, dest, dest, revision, now, wall)
    }

    /// [`Scheduler::lost`] for a destination behind a jump host: `hop` is the first hop the app connects to. Its own
    /// budget and probe cover every target behind it, and a sign-in that stops at one target stops the others.
    pub fn lost_via(
        &mut self,
        pane: PaneId,
        dest: &str,
        hop: &str,
        revision: u64,
        now: Instant,
        wall: SystemTime,
    ) -> Result<(u64, Instant), Stop> {
        let ups = self.ups.entry(pane).or_default();
        prune(ups, now, HOUR);
        if ups.len() >= HOURLY_CAP {
            self.waits.remove(&pane);
            return Err(Stop::HourlyCap);
        }
        self.next_token += 1;
        let token = self.next_token;
        let wait = jitter(BACKOFF[0], pane, token);
        self.waits.insert(
            pane,
            Wait {
                token,
                dest: dest.to_owned(),
                hop: hop.to_owned(),
                revision,
                lost_at: now,
                due: now + wait,
                due_wall: wall + wait,
                tries: 0,
                knocks: false,
                in_flight: false,
                started: None,
            },
        );
        Ok((token, now + wait))
    }

    /// The earliest moment anything is due, for the app's single one-shot timer. `None` with nothing waiting, and
    /// while [`MAX_IN_FLIGHT`] tries run (the end of one of them calls [`Scheduler::attempt_ended`], which is the
    /// next moment anything can change).
    pub fn next_deadline(&self) -> Option<Instant> {
        // A running try's own limit (Fable code review 7), so a lost end never stops the timer for good.
        let stuck = self
            .waits
            .values()
            .filter_map(|w| w.started.map(|(t, _)| t + IN_FLIGHT_LIMIT))
            .min();
        let next = if self.in_flight() >= MAX_IN_FLIGHT {
            None
        } else {
            self.waits
                .values()
                .filter(|w| !w.in_flight && !self.probing(w))
                .map(|w| w.due)
                .min()
        };
        match (next, stuck) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// A probe is out to this wait's destination or first hop, and neither has come up since this pane dropped: it
    /// waits for that result instead of trying too (Fable code review 8). The probe's end re-arms the timer.
    fn probing(&self, w: &Wait) -> bool {
        let unproven = |key: &str| self.last_up.get(key).is_none_or(|t| *t < w.lost_at);
        let busy = |key: &str, of: fn(&Wait) -> &str| {
            self.waits.values().any(|o| o.in_flight && of(o) == key)
        };
        (unproven(&w.dest) && busy(&w.dest, |o| &o.dest))
            || (unproven(&w.hop) && busy(&w.hop, |o| &o.hop))
    }

    /// Tries to `key` that count against its budget now: those that reached it in the window, and those running.
    fn counted(&mut self, key: &str, now: Instant, of: fn(&Wait) -> &str) -> usize {
        let ended = self.server.entry(key.to_owned()).or_default();
        prune(ended, now, SERVER_WINDOW);
        let ended = ended.len();
        ended
            + self
                .waits
                .values()
                .filter(|w| w.in_flight && of(w) == key)
                .count()
    }

    /// Whether this pane is in automatic mode (waiting or trying).
    pub fn is_waiting(&self, pane: PaneId) -> bool {
        self.waits.contains_key(&pane)
    }

    /// When this pane's next try is, if it is waiting for one (for the bar's countdown).
    pub fn due_at(&self, pane: PaneId) -> Option<Instant> {
        self.waits
            .get(&pane)
            .filter(|w| !w.in_flight)
            .map(|w| w.due)
    }

    /// The token of this pane's current wait, if it is in automatic mode.
    pub fn token_of(&self, pane: PaneId) -> Option<u64> {
        self.waits.get(&pane).map(|w| w.token)
    }

    fn in_flight(&self) -> usize {
        self.waits.values().filter(|w| w.in_flight).count()
    }

    /// The timer fired: what is due now, in deadline order, within the app-wide limit of tries at once.
    pub fn due(&mut self, now: Instant, wall: SystemTime) -> Vec<Due> {
        let mut out = vec![];
        // Fable code review 7: a try that never reported an end (its pane went away, or the end was lost).
        let stuck: Vec<PaneId> = self
            .waits
            .iter()
            .filter(|(_, w)| w.started.is_some_and(|(t, _)| now >= t + IN_FLIGHT_LIMIT))
            .map(|(p, _)| *p)
            .collect();
        for pane in stuck {
            self.waits.remove(&pane);
            out.push(Due::Stop {
                pane,
                why: Stop::TookTooLong,
            });
        }
        let mut ready: Vec<(Instant, PaneId)> = self
            .waits
            .iter()
            .filter(|(_, w)| !w.in_flight && w.due <= now)
            .map(|(p, w)| (w.due, *p))
            .collect();
        ready.sort();
        let mut running = self.in_flight();
        for (_, pane) in ready {
            let Some(w) = self.waits.get(&pane) else {
                continue;
            };
            // Fable M12: the monotonic clock stops in sleep; the wall clock doesn't. Late by the wall clock beyond
            // what it is late by the monotonic one (a wait held back by a probe is late by both) means a sleep.
            let late_mono = now.saturating_duration_since(w.due);
            if wall
                .duration_since(w.due_wall)
                .is_ok_and(|late| late.saturating_sub(late_mono) > WAKE_SLACK)
            {
                self.waits.remove(&pane);
                out.push(Due::Stop {
                    pane,
                    why: Stop::Slept,
                });
                continue;
            }
            let (dest, hop) = (w.dest.clone(), w.hop.clone());
            if self.probing(w) {
                continue;
            }
            // Fable code review 8a: running tries count too, so four at once can't pass a budget of three.
            let over = self.counted(&dest, now, |w| &w.dest) >= SERVER_TRIES
                || (hop != dest && self.counted(&hop, now, |w| &w.hop) >= HOP_TRIES);
            if over {
                self.waits.remove(&pane);
                out.push(Due::Stop {
                    pane,
                    why: Stop::Budget,
                });
                continue;
            }
            if running >= MAX_IN_FLIGHT {
                continue;
            }
            running += 1;
            if let Some(w) = self.waits.get_mut(&pane) {
                w.in_flight = true;
                w.started = Some((now, wall));
                out.push(Due::Try {
                    pane,
                    token: w.token,
                });
            }
        }
        out
    }

    /// The re-check when a try is about to start (Fable M11): the token is current, the pane is still eligible by
    /// facts read fresh from the store, and the session is unchanged since the drop. On an error the pane leaves
    /// automatic mode.
    pub fn fire_check(
        &mut self,
        pane: PaneId,
        token: u64,
        facts: &Facts,
        revision_now: u64,
    ) -> Result<(), Option<Stop>> {
        let Some(w) = self.waits.get_mut(&pane).filter(|w| w.token == token) else {
            return Err(None);
        };
        w.knocks = facts.knocks;
        let why = match eligible(facts) {
            Err(n) => Stop::Not(n),
            Ok(()) if w.revision != revision_now => Stop::Edited,
            Ok(()) => return Ok(()),
        };
        self.waits.remove(&pane);
        Err(Some(why))
    }

    /// A try ended. A result that reached the server counts against the destination's budget; one that failed
    /// there (or was refused here) stops every pane to the same destination.
    pub fn attempt_ended(
        &mut self,
        pane: PaneId,
        token: u64,
        result: Attempt,
        now: Instant,
        wall: SystemTime,
    ) -> Outcome {
        let Some(w) = self.waits.get(&pane).filter(|w| w.token == token).cloned() else {
            return Outcome::Stale;
        };
        if result.reached_server() {
            for key in [&w.dest, &w.hop] {
                self.server.entry(key.clone()).or_default().push_back(now);
            }
            if w.hop == w.dest {
                // One server, counted once.
                if let Some(q) = self.server.get_mut(&w.hop) {
                    q.pop_back();
                }
            }
        }
        // Fable code review 3: a try that spanned a sleep failed on whatever network is there now; don't try again.
        let slept = w.started.is_some_and(|(t, t_wall)| {
            wall.duration_since(t_wall).is_ok_and(|by_wall| {
                by_wall.saturating_sub(now.saturating_duration_since(t)) > WAKE_SLACK
            })
        });
        match result {
            Attempt::Up => {
                self.waits.remove(&pane);
                self.ups.entry(pane).or_default().push_back(now);
                self.last_up.insert(w.dest.clone(), now);
                self.last_up.insert(w.hop.clone(), now);
                Outcome::Up
            }
            Attempt::Unreachable if slept => {
                self.waits.remove(&pane);
                Outcome::Stopped(vec![(pane, Stop::Slept)])
            }
            Attempt::Unreachable => {
                if w.knocks && w.tries + 1 >= KNOCK_TRIES {
                    self.waits.remove(&pane);
                    return Outcome::Stopped(vec![(pane, Stop::KnockedEnough)]);
                }
                if now.saturating_duration_since(w.lost_at) >= GIVE_UP_AFTER {
                    self.waits.remove(&pane);
                    return Outcome::Stopped(vec![(pane, Stop::GaveUp)]);
                }
                let tries = w.tries + 1;
                let wait = jitter(
                    BACKOFF[tries.min(BACKOFF.len() - 1)],
                    pane,
                    w.token + tries as u64,
                );
                if let Some(w) = self.waits.get_mut(&pane) {
                    w.tries = tries;
                    w.in_flight = false;
                    w.started = None;
                    w.due = now + wait;
                    w.due_wall = wall + wait;
                }
                // Fable code review S17: the others waiting for the same destination follow this result instead of
                // each finding out by itself.
                // (The app reads their new times with `due_at`.)
                for (p, o) in self.waits.iter_mut() {
                    if *p != pane && !o.in_flight && o.dest == w.dest && o.due < now + wait {
                        let later = jitter(wait, *p, o.token + tries as u64);
                        o.due = now + later;
                        o.due_wall = wall + later;
                    }
                }
                Outcome::Again(now + wait)
            }
            // Fable recheck R2: one agent prompt is the last. Every other pane stops too, wherever it goes: they
            // would all ask the same agent.
            Attempt::AgentWaiting => {
                self.waits.remove(&pane);
                self.agent_waits = true;
                let mut out = vec![(pane, Stop::SignIn(Attempt::AgentWaiting))];
                out.extend(self.stop_all(Stop::AgentWaiting));
                Outcome::Stopped(out)
            }
            stop => {
                self.waits.remove(&pane);
                let mut out = vec![(pane, Stop::SignIn(stop))];
                // Same target, or the same first hop (thirty targets behind one bastion that refuses the key: one
                // failed sign-in, not thirty; Fable code review 8b). Running tries included: the app ends them.
                let siblings: Vec<PaneId> = self
                    .waits
                    .iter()
                    .filter(|(_, o)| o.dest == w.dest || o.hop == w.hop)
                    .map(|(p, _)| *p)
                    .collect();
                for p in siblings {
                    self.waits.remove(&p);
                    out.push((p, Stop::Sibling(stop)));
                }
                Outcome::Stopped(out)
            }
        }
    }

    /// The user acted (Stop, Esc, R, N, close, their own Disconnect, a move): the pane leaves automatic mode, and
    /// the result of a try already running is ignored ([`Outcome::Stale`]).
    pub fn stop(&mut self, pane: PaneId) {
        self.waits.remove(&pane);
    }

    /// The pane closed: forget it entirely.
    pub fn forget(&mut self, pane: PaneId) {
        self.waits.remove(&pane);
        self.ups.remove(&pane);
    }

    /// Whether this pane has a try running.
    pub fn is_trying(&self, pane: PaneId) -> bool {
        self.waits.get(&pane).is_some_and(|w| w.in_flight)
    }

    /// The computer woke (Fable code review 3): every pane leaves automatic mode, running tries included.
    pub fn stop_all(&mut self, why: Stop) -> Vec<(PaneId, Stop)> {
        self.waits.drain().map(|(p, _)| (p, why)).collect()
    }

    /// A try found the SSH agent asking someone since the user last signed in: sessions that may sign in with the
    /// agent don't reconnect by themselves (Fable recheck R2).
    pub fn agent_waits(&self) -> bool {
        self.agent_waits
    }

    /// The user signed in themselves: the agent may be used unattended again.
    pub fn agent_answered(&mut self) {
        self.agent_waits = false;
    }

    /// Panes waiting or trying, for the app's checks.
    pub fn panes(&self) -> Vec<PaneId> {
        self.waits.keys().copied().collect()
    }
}

fn prune(q: &mut VecDeque<Instant>, now: Instant, window: Duration) {
    while q
        .front()
        .is_some_and(|t| now.saturating_duration_since(*t) >= window)
    {
        q.pop_front();
    }
}

/// ±20 %, the same for the same pane and try, so 30 panes that dropped together don't fire in the same frame.
fn jitter(d: Duration, pane: PaneId, salt: u64) -> Duration {
    let mut z = pane
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add(salt.wrapping_mul(0xBF58_476D_1CE4_E5B9));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    // 0..=400 per mille, then -200..=+200.
    let per_mille = (z % 401) as i64 - 200;
    let ms = d.as_millis() as i64;
    Duration::from_millis((ms + ms * per_mille / 1000).max(1) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok_facts() -> Facts {
        Facts {
            setting_on: true,
            saved: true,
            builtin_engine: true,
            was_up: true,
            ..Facts::default()
        }
    }

    fn t0() -> (Instant, SystemTime) {
        (Instant::now(), SystemTime::now())
    }

    #[test]
    fn only_a_lost_connection_may_retry() {
        for e in [
            End::Exited,
            End::ClosedByPeer,
            End::ByUser,
            End::Failed,
            End::Unknown,
        ] {
            assert!(!e.may_retry(), "{e:?}");
        }
        assert!(End::Lost.may_retry());
    }

    /// Fable M3, M9, M10, Q5, S2: who never reconnects by itself, and the reason the bar gives.
    #[test]
    fn who_is_never_reconnected_automatically() {
        assert_eq!(eligible(&ok_facts()), Ok(()));
        type Change = fn(&mut Facts);
        let cases: [(Change, NotAuto); 10] = [
            (|f| f.setting_on = false, NotAuto::Off),
            (|f| f.locked_off = true, NotAuto::Locked),
            (|f| f.session_never = true, NotAuto::SessionNever),
            (|f| f.prod = true, NotAuto::Prod),
            (|f| f.saved = false, NotAuto::Unsaved),
            (|f| f.remote_command = true, NotAuto::StartupCommand),
            (|f| f.legacy = true, NotAuto::Legacy),
            (|f| f.builtin_engine = false, NotAuto::Engine),
            (|f| f.stored_password = true, NotAuto::Password),
            (|f| f.was_up = false, NotAuto::NeverUp),
        ];
        for (change, why) in cases {
            let mut f = ok_facts();
            change(&mut f);
            assert_eq!(eligible(&f), Err(why));
        }
        let mut f = ok_facts();
        f.stored_password = true;
        f.passwords_allowed = true;
        assert_eq!(
            eligible(&f),
            Ok(()),
            "passwords allowed by the second setting"
        );
        // A PROD pane is reported as PROD, whatever else is also true.
        let mut f = ok_facts();
        f.prod = true;
        f.saved = false;
        f.remote_command = true;
        f.builtin_engine = false;
        assert_eq!(eligible(&f), Err(NotAuto::Prod));
    }

    #[test]
    fn the_first_try_waits_at_least_four_seconds_and_is_jittered() {
        let (now, wall) = t0();
        let mut s = Scheduler::new();
        let mut ats = vec![];
        for pane in 0..30 {
            let (_, at) = s.lost(pane, "u@h:22", 1, now, wall).expect("armed");
            let wait = at - now;
            assert!(
                wait >= Duration::from_secs(4) && wait <= Duration::from_secs(6),
                "{wait:?}"
            );
            ats.push(at);
        }
        ats.sort();
        ats.dedup();
        assert!(ats.len() > 20, "30 panes don't fire in the same instant");
        assert_eq!(s.next_deadline(), ats.first().copied());
    }

    #[test]
    fn an_unreachable_host_backs_off_then_gives_up_after_ten_minutes() {
        let (mut now, mut wall) = t0();
        let lost = now;
        let mut s = Scheduler::new();
        let (token, mut at) = s.lost(1, "u@h:22", 1, now, wall).unwrap();
        let mut waits = vec![];
        loop {
            let step = at - now;
            now = at;
            wall += step;
            let due = s.due(now, wall);
            assert_eq!(due, [Due::Try { pane: 1, token }]);
            assert_eq!(
                s.next_deadline(),
                Some(now + IN_FLIGHT_LIMIT),
                "nothing else waits while it tries, but the try has a limit"
            );
            now += Duration::from_secs(3);
            wall += Duration::from_secs(3);
            match s.attempt_ended(1, token, Attempt::Unreachable, now, wall) {
                Outcome::Again(next) => {
                    waits.push((next - now).as_secs());
                    at = next;
                }
                Outcome::Stopped(v) => {
                    assert_eq!(v, [(1, Stop::GaveUp)]);
                    break;
                }
                o => panic!("{o:?}"),
            }
        }
        assert!(now - lost >= GIVE_UP_AFTER);
        assert!((12..=18).contains(&waits[0]), "{waits:?}");
        assert!((24..=36).contains(&waits[1]), "{waits:?}");
        assert!(
            waits[2..].iter().all(|w| (48..=72).contains(w)),
            "{waits:?}"
        );
        assert!(!s.is_waiting(1));
    }

    /// Port knocking: a long row of knocks looks like a port scan, so there are few of them.
    #[test]
    fn knocking_tries_are_few() {
        let (mut now, mut wall) = t0();
        let mut s = Scheduler::new();
        let (token, mut at) = s.lost(1, "u@h:22", 1, now, wall).unwrap();
        let facts = Facts {
            knocks: true,
            ..ok_facts()
        };
        let mut tries = 0;
        loop {
            wall += at - now;
            now = at;
            assert_eq!(s.due(now, wall), [Due::Try { pane: 1, token }]);
            s.fire_check(1, token, &facts, 1).unwrap();
            tries += 1;
            match s.attempt_ended(1, token, Attempt::Unreachable, now, wall) {
                Outcome::Again(next) => at = next,
                Outcome::Stopped(v) => {
                    assert_eq!(v, [(1, Stop::KnockedEnough)]);
                    break;
                }
                o => panic!("{o:?}"),
            }
        }
        assert_eq!(tries, KNOCK_TRIES);
    }

    /// Fable M6 and code review 8: 30 panes to one host drop together: one try goes first (a probe) and the others
    /// wait for its result; the first sign-in failure stops all of them, so the server sees one failure, not four.
    #[test]
    fn thirty_panes_to_one_host_are_one_budget() {
        let (now, wall) = t0();
        let mut s = Scheduler::new();
        let mut tokens = HashMap::new();
        for pane in 0..30 {
            tokens.insert(pane, s.lost(pane, "u@h:22", 1, now, wall).unwrap().0);
        }
        let later = now + Duration::from_secs(7);
        let w2 = wall + Duration::from_secs(7);
        let due = s.due(later, w2);
        let tries: Vec<PaneId> = due
            .iter()
            .filter_map(|d| match d {
                Due::Try { pane, .. } => Some(*pane),
                _ => None,
            })
            .collect();
        assert_eq!(tries.len(), 1, "one probe before anything came up");
        assert_eq!(
            s.next_deadline(),
            Some(later + IN_FLIGHT_LIMIT),
            "the others wait for the probe's end, not for a time"
        );
        assert!(
            s.due(
                later + Duration::from_secs(60),
                w2 + Duration::from_secs(60)
            )
            .is_empty()
        );
        // The first one reaches the server and the server refuses the key.
        let first = tries[0];
        match s.attempt_ended(first, tokens[&first], Attempt::AuthFailed, later, w2) {
            Outcome::Stopped(v) => {
                assert_eq!(v.len(), 30, "every pane to that destination stops");
                assert_eq!(v[0], (first, Stop::SignIn(Attempt::AuthFailed)));
                assert!(
                    v[1..]
                        .iter()
                        .all(|(_, why)| *why == Stop::Sibling(Attempt::AuthFailed))
                );
            }
            o => panic!("{o:?}"),
        }
        assert_eq!(s.next_deadline(), None);
    }

    /// Fable code review 8: once one try to a destination came up, the others go, at most 4 at once, and running
    /// tries count against the budget of 3.
    #[test]
    fn after_the_probe_comes_up_the_budget_counts_running_tries() {
        let (now, wall) = t0();
        let mut s = Scheduler::new();
        let mut tokens = HashMap::new();
        for pane in 0..6 {
            tokens.insert(pane, s.lost(pane, "u@h:22", 1, now, wall).unwrap().0);
        }
        let t1 = now + Duration::from_secs(7);
        let w1 = wall + Duration::from_secs(7);
        let probe = match s.due(t1, w1).as_slice() {
            [Due::Try { pane, .. }] => *pane,
            d => panic!("{d:?}"),
        };
        assert_eq!(
            s.attempt_ended(probe, tokens[&probe], Attempt::Up, t1, w1),
            Outcome::Up
        );
        let due = s.due(t1, w1);
        let tries = due.iter().filter(|d| matches!(d, Due::Try { .. })).count();
        let budget = due
            .iter()
            .filter(|d| {
                matches!(
                    d,
                    Due::Stop {
                        why: Stop::Budget,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(tries, 2, "1 reached + 2 running = the budget of 3: {due:?}");
        assert_eq!(budget, 3, "{due:?}");
    }

    /// Fable code review 8b: thirty targets behind one bastion that refuses the key: one failed sign-in there, and
    /// every target behind it stops.
    #[test]
    fn thirty_targets_behind_one_bastion_are_one_probe() {
        let (now, wall) = t0();
        let mut s = Scheduler::new();
        let mut tokens = HashMap::new();
        for pane in 0..30u64 {
            let dest = format!("u@db{pane}:22 via bastion");
            tokens.insert(
                pane,
                s.lost_via(pane, &dest, "bastion", 1, now, wall).unwrap().0,
            );
        }
        let t1 = now + Duration::from_secs(7);
        let w1 = wall + Duration::from_secs(7);
        let due = s.due(t1, w1);
        let [Due::Try { pane: probe, .. }] = due.as_slice() else {
            panic!("one probe through the bastion: {due:?}");
        };
        match s.attempt_ended(*probe, tokens[probe], Attempt::AuthFailed, t1, w1) {
            Outcome::Stopped(v) => assert_eq!(v.len(), 30),
            o => panic!("{o:?}"),
        }
        assert_eq!(s.next_deadline(), None);
    }

    /// Fable recheck R2: twenty panes to twenty hosts, one agent that asks for a confirmation. The first try that
    /// finds it waiting stops every pane, and the scheduler remembers it until the user signs in.
    #[test]
    fn an_agent_that_asks_someone_stops_every_pane() {
        let (now, wall) = t0();
        let mut s = Scheduler::new();
        let mut tokens = HashMap::new();
        for pane in 0..20u64 {
            let dest = format!("u@h{pane}:22");
            tokens.insert(
                pane,
                s.lost_via(pane, &dest, &dest, 1, now, wall).unwrap().0,
            );
        }
        let t1 = now + Duration::from_secs(7);
        let w1 = wall + Duration::from_secs(7);
        let due = s.due(t1, w1);
        let Some(Due::Try { pane: first, .. }) = due.first() else {
            panic!("{due:?}");
        };
        assert!(!s.agent_waits());
        match s.attempt_ended(*first, tokens[first], Attempt::AgentWaiting, t1, w1) {
            Outcome::Stopped(v) => {
                assert_eq!(v.len(), 20, "every pane, running tries included");
                assert_eq!(v[0], (*first, Stop::SignIn(Attempt::AgentWaiting)));
                assert!(v[1..].iter().all(|(_, why)| *why == Stop::AgentWaiting));
            }
            o => panic!("{o:?}"),
        }
        assert!(s.agent_waits());
        assert_eq!(s.next_deadline(), None);
        assert!(s.panes().is_empty());
        s.agent_answered();
        assert!(!s.agent_waits());
    }

    /// Fable code review 7: a try whose end never arrives (its pane went away) stops after the limit and frees the
    /// slot; the next pane still fires.
    #[test]
    fn a_try_that_never_ends_frees_its_slot() {
        let (now, wall) = t0();
        let mut s = Scheduler::new();
        let (_, at) = s.lost(1, "u@a:22", 1, now, wall).unwrap();
        let w_at = wall + (at - now);
        assert!(matches!(
            s.due(at, w_at).as_slice(),
            [Due::Try { pane: 1, .. }]
        ));
        let late = at + IN_FLIGHT_LIMIT;
        let w_late = w_at + IN_FLIGHT_LIMIT;
        let six = Duration::from_secs(6);
        let (t2, _) = s.lost(2, "u@b:22", 1, late - six, w_late - six).unwrap();
        let due = s.due(late, w_late);
        assert!(
            due.contains(&Due::Stop {
                pane: 1,
                why: Stop::TookTooLong
            }),
            "{due:?}"
        );
        assert!(due.contains(&Due::Try { pane: 2, token: t2 }), "{due:?}");
    }

    /// Fable code review 3: a try that spanned a sleep and failed is not tried again on the new network.
    #[test]
    fn an_unreachable_try_across_a_sleep_stops() {
        let (now, wall) = t0();
        let mut s = Scheduler::new();
        let (token, at) = s.lost(1, "u@h:22", 1, now, wall).unwrap();
        let w_at = wall + (at - now);
        s.due(at, w_at);
        // 5 s awake, an hour by the wall clock.
        let end = at + Duration::from_secs(5);
        let w_end = w_at + Duration::from_secs(3605);
        assert_eq!(
            s.attempt_ended(1, token, Attempt::Unreachable, end, w_end),
            Outcome::Stopped(vec![(1, Stop::Slept)])
        );
    }

    /// Fable code review S17: the others to an unreachable destination follow the probe's backoff.
    #[test]
    fn panes_to_an_unreachable_destination_follow_the_probe() {
        let (now, wall) = t0();
        let mut s = Scheduler::new();
        let (t1, _) = s.lost(1, "u@h:22", 1, now, wall).unwrap();
        s.lost(2, "u@h:22", 1, now, wall).unwrap();
        let at = now + Duration::from_secs(7);
        let w_at = wall + Duration::from_secs(7);
        let probe = match s.due(at, w_at).as_slice() {
            [Due::Try { pane, token }] => (*pane, *token),
            d => panic!("{d:?}"),
        };
        let other = if probe.0 == 1 { 2 } else { 1 };
        let _ = t1;
        let Outcome::Again(next) =
            s.attempt_ended(probe.0, probe.1, Attempt::Unreachable, at, w_at)
        else {
            panic!("again");
        };
        let follower = s.due_at(other).expect("still waiting");
        assert!(
            follower >= at + Duration::from_secs(12),
            "the follower waits a backoff too, not its old 5 s: {:?} vs probe {:?}",
            follower - at,
            next - at
        );
    }

    #[test]
    fn three_tries_that_reach_a_server_in_ten_minutes_is_the_most() {
        let (mut now, mut wall) = t0();
        let mut s = Scheduler::new();
        // Panes 0..3 come back up one after another; the fourth drop to the same host is over budget.
        for pane in 0..4u64 {
            let (token, at) = s.lost(pane, "u@h:22", 1, now, wall).unwrap();
            wall += at - now;
            now = at;
            let due = s.due(now, wall);
            if pane < 3 {
                assert_eq!(due, [Due::Try { pane, token }]);
                assert_eq!(
                    s.attempt_ended(pane, token, Attempt::Up, now, wall),
                    Outcome::Up
                );
            } else {
                assert_eq!(
                    due,
                    [Due::Stop {
                        pane,
                        why: Stop::Budget
                    }]
                );
            }
        }
        // Another destination has its own budget.
        let (token, at) = s.lost(9, "u@other:22", 1, now, wall).unwrap();
        assert_eq!(s.due(at, wall + (at - now)), [Due::Try { pane: 9, token }]);
    }

    /// Fable M7: a server that drops every session after 61 s does not get a login a minute forever.
    #[test]
    fn a_server_that_drops_every_minute_hits_the_hourly_cap() {
        let (mut now, mut wall) = t0();
        let mut s = Scheduler::new();
        let mut ups = 0;
        loop {
            match s.lost(1, &format!("u@h{ups}:22"), 1, now, wall) {
                Err(why) => {
                    assert_eq!(why, Stop::HourlyCap);
                    break;
                }
                Ok((token, at)) => {
                    wall += at - now;
                    now = at;
                    assert_eq!(s.due(now, wall), [Due::Try { pane: 1, token }]);
                    assert_eq!(
                        s.attempt_ended(1, token, Attempt::Up, now, wall),
                        Outcome::Up
                    );
                    ups += 1;
                    now += Duration::from_secs(61);
                    wall += Duration::from_secs(61);
                }
            }
        }
        assert_eq!(ups, HOURLY_CAP);
        assert!(!s.is_waiting(1));
        // An hour after the first, one more is allowed again.
        now += HOUR;
        wall += HOUR;
        assert!(s.lost(1, "u@h:22", 1, now, wall).is_ok());
    }

    /// Fable M12: the monotonic clock stood still in sleep; on wake the wall clock is far past the deadline.
    #[test]
    fn a_wake_from_sleep_stops_instead_of_connecting() {
        let (now, wall) = t0();
        let mut s = Scheduler::new();
        let (_, at) = s.lost(1, "u@h:22", 1, now, wall).unwrap();
        let slept = wall + Duration::from_secs(3 * 3600);
        assert_eq!(
            s.due(at, slept),
            [Due::Stop {
                pane: 1,
                why: Stop::Slept
            }]
        );
        assert!(!s.is_waiting(1));
        // A wall clock set back (or a small delay) is not sleep.
        let (_, at) = s.lost(2, "u@h:22", 1, now, wall).unwrap();
        let token = s.waits[&2].token;
        assert_eq!(s.due(at, wall), [Due::Try { pane: 2, token }]);
    }

    /// Fable M11: re-checked when the timer fires, with facts read fresh.
    #[test]
    fn the_fire_time_check_refuses_an_edited_or_ineligible_session_and_old_tokens() {
        let (now, wall) = t0();
        let mut s = Scheduler::new();
        let (token, _) = s.lost(1, "u@h:22", 7, now, wall).unwrap();
        assert_eq!(
            s.fire_check(1, token + 1, &ok_facts(), 7),
            Err(None),
            "an old token"
        );
        assert_eq!(
            s.fire_check(1, token, &ok_facts(), 8),
            Err(Some(Stop::Edited))
        );
        assert!(!s.is_waiting(1));

        let (token, _) = s.lost(2, "u@h:22", 7, now, wall).unwrap();
        let mut prod = ok_facts();
        prod.prod = true;
        assert_eq!(
            s.fire_check(2, token, &prod, 7),
            Err(Some(Stop::Not(NotAuto::Prod)))
        );
        let (token, _) = s.lost(3, "u@h:22", 7, now, wall).unwrap();
        let mut off = ok_facts();
        off.setting_on = false;
        assert_eq!(
            s.fire_check(3, token, &off, 7),
            Err(Some(Stop::Not(NotAuto::Off)))
        );
        let (token, _) = s.lost(4, "u@h:22", 7, now, wall).unwrap();
        assert_eq!(s.fire_check(4, token, &ok_facts(), 7), Ok(()));
    }

    #[test]
    fn a_user_action_makes_a_running_try_stale() {
        let (now, wall) = t0();
        let mut s = Scheduler::new();
        let (token, at) = s.lost(1, "u@h:22", 1, now, wall).unwrap();
        assert_eq!(s.due(at, wall + (at - now)), [Due::Try { pane: 1, token }]);
        s.stop(1);
        assert_eq!(
            s.attempt_ended(1, token, Attempt::Up, at, wall),
            Outcome::Stale
        );
        // A new drop after a manual reconnect gets a new token; the old one stays stale.
        let (gen2, _) = s.lost(1, "u@h:22", 1, now, wall).unwrap();
        assert_ne!(token, gen2);
        assert_eq!(
            s.attempt_ended(1, token, Attempt::Up, at, wall),
            Outcome::Stale
        );
        assert!(s.is_waiting(1));
    }

    #[test]
    fn sign_in_that_needs_a_person_or_is_refused_here_stops_the_destination() {
        for stop in [
            Attempt::NeedsUser,
            Attempt::HostKey,
            Attempt::Refused,
            Attempt::ServerEnded,
        ] {
            let (now, wall) = t0();
            let mut s = Scheduler::new();
            let (token, at) = s.lost(1, "u@h:22", 1, now, wall).unwrap();
            s.lost(2, "u@h:22", 1, now, wall).unwrap();
            s.lost(3, "u@elsewhere:22", 1, now, wall).unwrap();
            let w = wall + (at - now);
            assert!(s.due(at, w).contains(&Due::Try { pane: 1, token }));
            match s.attempt_ended(1, token, stop, at, w) {
                Outcome::Stopped(v) => {
                    assert_eq!(v[0], (1, Stop::SignIn(stop)));
                    assert!(v.contains(&(2, Stop::Sibling(stop))));
                    assert!(
                        !v.iter().any(|(p, _)| *p == 3),
                        "another destination goes on"
                    );
                }
                o => panic!("{o:?}"),
            }
            assert!(s.is_waiting(3));
        }
        // Refused here never reached the server: it doesn't spend the destination's budget.
        assert!(!Attempt::Refused.reached_server());
        assert!(!Attempt::Unreachable.reached_server());
    }

    #[test]
    fn idle_is_one_deadline_or_none() {
        let (now, wall) = t0();
        let mut s = Scheduler::new();
        assert_eq!(s.next_deadline(), None);
        for pane in 0..100 {
            s.lost(pane, &format!("u@h{pane}:22"), 1, now, wall)
                .unwrap();
        }
        let first = s.next_deadline().expect("one deadline");
        assert!(
            s.due(first - Duration::from_millis(1), wall).is_empty(),
            "nothing before it"
        );
        for pane in 0..100 {
            s.forget(pane);
        }
        assert_eq!(s.next_deadline(), None);
    }
}
