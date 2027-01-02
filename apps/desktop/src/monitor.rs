//! Host monitoring (MON-001): asks the host of one built-in SSH connection for its figures, over a channel of its own.
//!
//! One command is started once ([`myxterm_monitor::COMMAND`]) and answers questions; nothing on the host runs on a
//! clock, so without questions it does nothing, and it ends with its input. Questions are asked only while the figures
//! are on screen: [`Look::seen`] says so for each answer, and an answer nobody drew is the last one until somebody looks
//! again. The channel goes after a minute without that. Nothing here decides whether a host may be asked: that is
//! `sidebar_monitor`, and [`Monitor::new`] sends nothing. Disks, cards and processes that can't be read are left
//! out; the rest goes on.

use futures::StreamExt;
use gpui::{BackgroundExecutor, Context, Task};
use myxterm_files::Channels;
use myxterm_monitor::cards::{Card, cards};
use myxterm_monitor::proc::{self, Mount};
use myxterm_monitor::{
    Ask, Brief, COMMAND, Client, Figures, Limits, Model, Point, Processes, Stop,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// Between two samples. On a slow link longer: at most a tenth of the time goes into answers.
const EVERY: Duration = Duration::from_secs(2);
const SLOWEST: Duration = Duration::from_secs(60);
const DISKS_EVERY: Duration = Duration::from_secs(30);
const PROCESSES_EVERY: Duration = Duration::from_secs(5);
/// `nvidia-smi` wakes the cards and can take a second. At the slower pace of many hosts it is asked less often still.
const CARDS_EVERY: Duration = Duration::from_secs(10);
const CARDS_SLOWLY: Duration = Duration::from_secs(60);
/// The host has this long for one answer.
const ANSWER: Duration = Duration::from_secs(10);
/// The channel is closed when nobody has looked for this long.
const AWAY: Duration = Duration::from_secs(60);
const BUSIEST: usize = 15;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Nothing was sent.
    Off,
    Starting,
    Running,
    /// Nobody was looking.
    Away,
    /// One answer didn't come; asking once more on a new channel.
    NoAnswer,
    Stopped(Stopped),
}

/// Why it won't go on by itself. Texts are the host's own: cleaned, for the screen only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stopped {
    /// What answers isn't a shell with our command in it: a menu, a network device, a forced command.
    NotAShell(String),
    NotLinux(String),
    /// The server opened no channel for it.
    Refused(String),
    /// Twice no answer in time, or an answer that isn't one.
    Silent,
    /// The connection ended.
    Disconnected,
}

impl Stopped {
    /// It would be the same the next time, so it isn't tried by itself again.
    pub(crate) fn for_good(&self) -> bool {
        matches!(self, Stopped::NotAShell(_) | Stopped::NotLinux(_))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Disks {
    pub list: Vec<Mount>,
    /// The host has mounts that `df` could hang on, so only its own disks were asked for.
    pub local_only: bool,
}

/// What the panel draws.
#[derive(Debug, Clone, Default)]
pub(crate) struct Shot {
    pub figures: Figures,
    pub limits: Limits,
    /// `None` = nothing is known there.
    pub points: Vec<Option<Point>>,
    pub disks: Option<Disks>,
    /// The question about mounts or disks failed; it isn't asked again until Retry.
    pub no_disks: bool,
    /// Its graphics cards, by the only command that is asked, which many hosts don't have.
    pub cards: Vec<Card>,
    /// The command is there but told of no card.
    pub no_cards: bool,
    pub processes: Option<Processes>,
    /// The same for processes, until the list is closed and opened again.
    pub no_processes: bool,
    /// Bytes per memory page, when the host said.
    pub page: Option<u64>,
}

enum Update {
    Phase(Phase),
    Shot(Arc<Shot>),
}

#[derive(Default)]
struct Shared {
    /// The last answer was drawn.
    seen: AtomicBool,
    /// Somebody looks at the process list.
    processes: AtomicBool,
    /// Seconds between two samples; 0: the usual pace.
    every: AtomicU64,
    wake: tokio::sync::Notify,
}

impl Shared {
    fn every(&self) -> Duration {
        match self.every.load(Ordering::Acquire) {
            0 => EVERY,
            n => Duration::from_secs(n),
        }
    }

    async fn seen(&self) {
        while !self.seen.load(Ordering::Acquire) {
            self.wake.notified().await;
        }
    }
}

/// Commands that never came back. They may still be there on the host, so there is no second one on this connection,
/// whichever monitor asks: the caller keeps this with the connection.
#[derive(Default)]
pub(crate) struct Hangs {
    df: AtomicBool,
    cards: AtomicBool,
}

/// Says to a monitor whether its figures are on screen. Apart from [`Monitor`], because a draw that reads that entity
/// is repeated at each of its answers, whether anything on screen changed or not.
#[derive(Clone, Default)]
pub(crate) struct Look(Arc<Shared>);

impl Look {
    /// Each draw of the figures calls this; it keeps the questions coming.
    pub(crate) fn seen(&self) {
        if !self.0.seen.swap(true, Ordering::AcqRel) {
            self.0.wake.notify_one();
        }
    }

    /// The figures aren't on screen any more: no further question.
    pub(crate) fn unseen(&self) {
        self.0.seen.store(false, Ordering::Release);
    }

    /// The time between two samples from the next one on.
    pub(crate) fn every(&self, every: Duration) {
        self.0.every.store(every.as_secs(), Ordering::Release);
    }

    pub(crate) fn want_processes(&self, on: bool) {
        self.0.processes.store(on, Ordering::Release);
    }
}

/// The figures of one connection. Dropping it closes its channel.
pub(crate) struct Monitor {
    link: Arc<dyn Channels>,
    pub(crate) look: Look,
    hangs: Arc<Hangs>,
    pub(crate) phase: Phase,
    pub(crate) shot: Option<Arc<Shot>>,
    /// `shot` came since the monitor last began to run.
    fresh: bool,
    _tasks: Option<(Task<()>, Task<()>)>,
}

impl Monitor {
    pub(crate) fn new(link: Arc<dyn Channels>, hangs: Arc<Hangs>) -> Monitor {
        Monitor {
            link,
            hangs,
            look: Look::default(),
            phase: Phase::Off,
            shot: None,
            fresh: false,
            _tasks: None,
        }
    }

    /// Sends the command. Also Retry. A sign-in that ends while MyXterm is locked waits here for the first draw after it: behind
    /// the lock no host is asked (APP-110).
    pub(crate) fn start(&mut self, cx: &mut Context<Self>) {
        // At most a round's few updates are ever in it: without a draw there is no next round.
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        self.phase = Phase::Starting;
        (self.shot, self.fresh) = (None, false);
        let seen = !crate::workspace::app_lock::locked();
        self.look.0.seen.store(seen, Ordering::Release);
        let (exec, link, shared, hangs) = (
            cx.background_executor().clone(),
            self.link.clone(),
            self.look.0.clone(),
            self.hangs.clone(),
        );
        let asking = cx.background_executor().spawn(async move {
            let say = |u| {
                let _ = tx.unbounded_send(u);
            };
            shared.seen().await;
            let why = watch(&exec, &*link, &shared, &hangs, &say).await;
            say(Update::Phase(Phase::Stopped(why)));
        });
        let drawing = cx.spawn(async move |this, cx| {
            while let Some(u) = rx.next().await {
                let gone = this.update(cx, |m, cx| {
                    match u {
                        Update::Phase(p) => (m.phase, m.fresh) = (p, false),
                        Update::Shot(s) => (m.shot, m.fresh) = (Some(s), true),
                    }
                    cx.notify();
                });
                if gone.is_err() {
                    return;
                }
            }
        });
        self._tasks = Some((asking, drawing));
        cx.notify();
    }

    /// The newest answer in one line; `None` when there is none since it last began to run.
    pub(crate) fn answer(&self) -> Option<Brief> {
        let s = self.shot.as_ref().filter(|_| self.fresh)?;
        let disks = s.disks.as_ref().map(|d| d.list.as_slice());
        Some(Brief::of(&s.figures, disks))
    }

    pub(crate) fn df_hangs(&self) -> bool {
        self.hangs.df.load(Ordering::Acquire)
    }
}

/// Whether a server with this SSH identification may be asked at all. Only ever says no: OpenSSH also runs on network
/// gear and on Windows.
pub(crate) fn may_ask(software: Option<&str>) -> bool {
    let s = software.unwrap_or_default().to_ascii_lowercase();
    (s.contains("openssh") || s.contains("dropbear")) && !s.contains("for_windows")
}

/// `None` when it takes too long.
async fn in_time<T>(exec: &BackgroundExecutor, f: impl Future<Output = T>) -> Option<T> {
    futures::pin_mut!(f);
    match futures::future::select(f, exec.timer(ANSWER)).await {
        futures::future::Either::Left((r, _)) => Some(r),
        futures::future::Either::Right(_) => None,
    }
}

/// Why one channel ended.
enum End {
    /// Nobody looked for a minute, or the server closed it meanwhile.
    Away,
    /// No answer; worth one more try.
    NoAnswer,
    /// Disks, cards or processes couldn't be read and are left out from now on. What comes on this channel is out of step.
    Without,
    Stopped(Stopped),
}

async fn watch(
    exec: &BackgroundExecutor,
    link: &dyn Channels,
    shared: &Shared,
    hangs: &Hangs,
    say: &(impl Fn(Update) + Send + Sync),
) -> Stopped {
    let mut w = Watch {
        exec,
        shared,
        hangs,
        say,
        model: Model::default(),
        shot: Shot::default(),
        greeted: false,
    };
    let mut missed = false;
    loop {
        let from = exec.now();
        let end = w.channel(link).await;
        w.model.pause();
        if !link.is_ready() {
            return Stopped::Disconnected;
        }
        // One missed answer an hour is a slow moment, not a second failure in a row.
        missed &= exec.now().duration_since(from) < AWAY;
        match end {
            End::Away => shared.seen().await,
            // Each at most once: a list is asked for again only when somebody opens it again.
            End::Without => {}
            End::NoAnswer if !missed => {
                missed = true;
                say(Update::Phase(Phase::NoAnswer));
            }
            End::NoAnswer => return Stopped::Silent,
            End::Stopped(s) => return s,
        }
    }
}

struct Watch<'a, S> {
    exec: &'a BackgroundExecutor,
    shared: &'a Shared,
    hangs: &'a Hangs,
    say: &'a S,
    model: Model,
    shot: Shot,
    /// This connection has answered before, so a silent channel is no reason to call the host unsuitable.
    greeted: bool,
}

type Io = Client<Box<dyn myxterm_files::SftpIo>>;

impl<S: Fn(Update) + Send + Sync> Watch<'_, S> {
    fn phase(&self, p: Phase) {
        (self.say)(Update::Phase(p));
    }

    fn show(&mut self) {
        self.shot.figures = self.model.figures.clone();
        self.shot.limits = self.model.limits;
        self.shot.points = self.model.points.iter().copied().collect();
        // Before it is sent: the draw it causes sets this again.
        self.shared.seen.store(false, Ordering::Release);
        (self.say)(Update::Shot(Arc::new(self.shot.clone())));
    }

    async fn ask(&self, c: &mut Io, what: Ask) -> Result<String, Stop> {
        // Too late counts as closed: what comes then is no answer to the next question.
        (in_time(self.exec, c.ask(what)).await).unwrap_or(Err(Stop::Closed))
    }

    /// Opens a channel and asks until something ends it.
    async fn channel(&mut self, link: &dyn Channels) -> End {
        self.phase(Phase::Starting);
        let io = match in_time(self.exec, link.open_exec(COMMAND.to_owned())).await {
            Some(Ok(io)) => io,
            Some(Err(e)) => return End::Stopped(Stopped::Refused(proc::clean(&e))),
            None => return End::NoAnswer,
        };
        let mut c = Client::new(io);
        let hello = match in_time(self.exec, c.greet()).await {
            Some(Ok(hello)) => hello,
            Some(Err(Stop::NotLinux(s))) => return End::Stopped(Stopped::NotLinux(s)),
            // Silence is a slow host or a lost connection; only words that aren't ours are another kind of host.
            _ => {
                return match c.said() {
                    said if said.is_empty() || self.greeted => End::NoAnswer,
                    said => End::Stopped(Stopped::NotAShell(said)),
                };
            }
        };
        self.greeted = true;
        self.shot.page = hello.page;
        self.phase(Phase::Running);
        let (mut round_at, mut processes_at) = (self.exec.now(), self.exec.now());
        let mut cards_at = self.exec.now();
        let mut back = false;
        loop {
            let from = self.exec.now();
            let round = from >= round_at;
            // The server may close a quiet channel (OpenSSH's ChannelTimeout): nothing went wrong.
            let ended = |e| match e {
                Stop::Closed if back => End::Away,
                _ => End::NoAnswer,
            };
            if round {
                match self.ask(&mut c, Ask::Limits).await {
                    Ok(t) => self.model.limits(&t),
                    Err(e) => return ended(e),
                }
            }
            match self.ask(&mut c, Ask::Sample).await {
                Ok(t) if self.model.sample(&t) => {}
                Ok(_) => return End::NoAnswer,
                Err(e) => return ended(e),
            }
            back = false;
            // One draw per round of questions; the first figures don't wait for the disks.
            if self.shot.figures == Figures::default() {
                self.show();
            }
            if round {
                round_at = self.exec.now() + DISKS_EVERY;
                self.shot.no_disks |= self.hangs.df.load(Ordering::Acquire);
                if !self.shot.no_disks {
                    self.shot.disks = self.disks(&mut c).await;
                    if self.shot.disks.is_none() {
                        self.shot.no_disks = true;
                        self.show();
                        return End::Without;
                    }
                }
            }
            if !self.model.limits.cards {
                (self.shot.cards, self.shot.no_cards) = (Vec::new(), false);
            } else if !self.shot.no_cards && self.exec.now() >= cards_at {
                if self.hangs.cards.swap(true, Ordering::AcqRel) {
                    self.shot.no_cards = true;
                } else {
                    let answer = self.ask(&mut c, Ask::Cards).await;
                    // It ends by itself after a while, unless the driver holds it.
                    if !matches!(answer, Err(Stop::Closed)) {
                        self.hangs.cards.store(false, Ordering::Release);
                    }
                    self.shot.cards = cards(answer.as_deref().unwrap_or_default());
                    self.shot.no_cards = self.shot.cards.is_empty();
                    if answer.is_err() {
                        self.show();
                        return End::Without;
                    }
                    let every = match self.shared.every() > EVERY {
                        true => CARDS_SLOWLY,
                        false => CARDS_EVERY,
                    };
                    cards_at = self.exec.now() + every;
                }
            }
            if !self.shared.processes.load(Ordering::Acquire) {
                (self.shot.processes, self.shot.no_processes) = (None, false);
            } else if !self.shot.no_processes
                && (self.exec.now() >= processes_at || self.shot.processes.is_none())
            {
                let answer = self.ask(&mut c, Ask::Processes).await.ok();
                self.shot.processes = answer.and_then(|t| self.model.processes(&t, BUSIEST));
                if self.shot.processes.is_none() {
                    self.shot.no_processes = true;
                    self.show();
                    return End::Without;
                }
                processes_at = self.exec.now() + PROCESSES_EVERY;
            }
            self.show();
            let took = self.exec.now().duration_since(from);
            // The load of the CPUs needs two samples: the second one doesn't wait for a slower pace.
            let every = match self.shot.figures.cpu {
                None => EVERY,
                Some(_) => self.shared.every(),
            };
            (self.exec).timer((took * 10).clamp(every, SLOWEST)).await;
            if self.shared.seen.load(Ordering::Acquire) {
                continue;
            }
            self.phase(Phase::Away);
            {
                let seen = self.shared.seen();
                futures::pin_mut!(seen);
                let limit = self.exec.timer(AWAY);
                if let futures::future::Either::Right(_) =
                    futures::future::select(seen, limit).await
                {
                    return End::Away;
                }
            }
            self.model.pause();
            self.phase(Phase::Running);
            back = true;
        }
    }

    /// `df` hangs on a network share whose server is gone, and nothing here can end it: so the mounts are read first,
    /// and with such a share among them only the host's own disks are asked for.
    async fn disks(&self, c: &mut Io) -> Option<Disks> {
        let kinds = proc::mounted(&self.ask(c, Ask::Mounts).await.ok()?);
        let local_only = kinds.iter().any(proc::may_hang);
        // Until something is back from it.
        self.hangs.df.store(true, Ordering::Release);
        let what = if local_only {
            Ask::LocalDisks
        } else {
            Ask::Disks
        };
        let answer = self.ask(c, what).await;
        if !matches!(answer, Err(Stop::Closed)) {
            self.hangs.df.store(false, Ordering::Release);
        }
        Some(Disks {
            list: proc::mounts(&answer.ok()?, &kinds),
            local_only,
        })
    }
}

#[cfg(test)]
#[path = "monitor_tests.rs"]
pub(crate) mod tests;
