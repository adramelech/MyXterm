//! Host monitoring (MON-001): asks the host of one built-in SSH connection for its figures, over a channel of its own.
//!
//! One command is started once ([`myxterm_monitor::COMMAND`]) and answers questions; nothing on the host runs on a
//! clock, so without questions it does nothing, and it ends with its input. Questions are asked only while the figures
//! are drawn: [`Monitor::seen`] is called by each draw, and an answer nobody drew is the last one until somebody looks
//! again. The channel goes after a minute without that. Nothing here decides whether a host may be asked: that is
//! `sidebar_monitor`, and [`Monitor::new`] sends nothing.

use futures::StreamExt;
use gpui::{BackgroundExecutor, Context, Task};
use myxterm_files::Channels;
use myxterm_monitor::proc::{self, Mount};
use myxterm_monitor::{Ask, COMMAND, Client, Figures, Limits, Model, Point, Processes, Stop};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Between two samples. On a slow link longer: at most a tenth of the time goes into answers.
const EVERY: Duration = Duration::from_secs(2);
const SLOWEST: Duration = Duration::from_secs(60);
const DISKS_EVERY: Duration = Duration::from_secs(30);
const PROCESSES_EVERY: Duration = Duration::from_secs(5);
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
    pub processes: Option<Processes>,
    /// Bytes per memory page, when the host said.
    pub page: Option<u64>,
}

enum Update {
    Phase(Phase),
    Shot(Box<Shot>),
}

#[derive(Default)]
struct Shared {
    /// The last answer was drawn.
    seen: AtomicBool,
    /// Somebody looks at the process list.
    processes: AtomicBool,
    /// A `df` never came back. It may still be there on the host, so there is no second one on this connection.
    disks_hang: AtomicBool,
    wake: tokio::sync::Notify,
}

impl Shared {
    async fn seen(&self) {
        while !self.seen.load(Ordering::Acquire) {
            self.wake.notified().await;
        }
    }
}

/// The figures of one connection. Dropping it closes its channel.
pub(crate) struct Monitor {
    link: Arc<dyn Channels>,
    shared: Arc<Shared>,
    pub(crate) phase: Phase,
    pub(crate) shot: Option<Box<Shot>>,
    _tasks: Option<(Task<()>, Task<()>)>,
}

impl Monitor {
    pub(crate) fn new(link: Arc<dyn Channels>) -> Monitor {
        Monitor {
            link,
            shared: Arc::default(),
            phase: Phase::Off,
            shot: None,
            _tasks: None,
        }
    }

    /// Sends the command. Also Retry.
    pub(crate) fn start(&mut self, cx: &mut Context<Self>) {
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        self.phase = Phase::Starting;
        self.shot = None;
        self.shared.seen.store(true, Ordering::Release);
        let (exec, link, shared) = (
            cx.background_executor().clone(),
            self.link.clone(),
            self.shared.clone(),
        );
        let asking = cx.background_executor().spawn(async move {
            let say = |u| {
                let _ = tx.unbounded_send(u);
            };
            let why = watch(&exec, &*link, &shared, &say).await;
            say(Update::Phase(Phase::Stopped(why)));
        });
        let drawing = cx.spawn(async move |this, cx| {
            while let Some(u) = rx.next().await {
                let gone = this.update(cx, |m, cx| {
                    match u {
                        Update::Phase(p) => m.phase = p,
                        Update::Shot(s) => m.shot = Some(s),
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

    /// Each draw of the figures calls this; it keeps the questions coming.
    pub(crate) fn seen(&self) {
        if !self.shared.seen.swap(true, Ordering::AcqRel) {
            self.shared.wake.notify_one();
        }
    }

    pub(crate) fn want_processes(&self, on: bool) {
        self.shared.processes.store(on, Ordering::Release);
    }

    pub(crate) fn disks_hang(&self) -> bool {
        self.shared.disks_hang.load(Ordering::Acquire)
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
    Stopped(Stopped),
}

async fn watch(
    exec: &BackgroundExecutor,
    link: &dyn Channels,
    shared: &Shared,
    say: &(impl Fn(Update) + Send + Sync),
) -> Stopped {
    let mut w = Watch {
        exec,
        shared,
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
        (self.say)(Update::Shot(Box::new(self.shot.clone())));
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
        let (mut c, hello) = match in_time(self.exec, Client::greet(io)).await {
            Some(Ok(ok)) => ok,
            Some(Err(Stop::NotLinux(s))) => return End::Stopped(Stopped::NotLinux(s)),
            _ if self.greeted => return End::NoAnswer,
            Some(Err(Stop::NoGreeting(s))) => return End::Stopped(Stopped::NotAShell(s)),
            _ => return End::Stopped(Stopped::NotAShell(String::new())),
        };
        if !self.greeted {
            self.greeted = true;
            self.shot.page = hello.page;
            match self.ask(&mut c, Ask::Limits).await {
                Ok(t) => self.model.limits(&t),
                Err(_) => return End::NoAnswer,
            }
        }
        self.phase(Phase::Running);
        let (mut disks_at, mut processes_at) = (self.exec.now(), self.exec.now());
        let mut back = false;
        loop {
            let from = self.exec.now();
            match self.ask(&mut c, Ask::Sample).await {
                Ok(t) if self.model.sample(&t) => self.show(),
                // The server may close a quiet channel (OpenSSH's ChannelTimeout): nothing went wrong.
                Err(Stop::Closed) if back => return End::Away,
                _ => return End::NoAnswer,
            }
            back = false;
            if self.exec.now() >= disks_at && !self.shared.disks_hang.load(Ordering::Acquire) {
                match self.disks(&mut c).await {
                    Ok(d) => self.shot.disks = Some(d),
                    Err(_) => return End::NoAnswer,
                }
                disks_at = self.exec.now() + DISKS_EVERY;
                self.show();
            }
            if !self.shared.processes.load(Ordering::Acquire) {
                self.shot.processes = None;
            } else if self.exec.now() >= processes_at || self.shot.processes.is_none() {
                match self.ask(&mut c, Ask::Processes).await {
                    Ok(t) => self.shot.processes = self.model.processes(&t, BUSIEST),
                    Err(_) => return End::NoAnswer,
                }
                processes_at = self.exec.now() + PROCESSES_EVERY;
                self.show();
            }
            let took = self.exec.now().duration_since(from);
            (self.exec).timer((took * 10).clamp(EVERY, SLOWEST)).await;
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
    async fn disks(&self, c: &mut Io) -> Result<Disks, Stop> {
        let kinds = proc::mounted(&self.ask(c, Ask::Mounts).await?);
        let local_only = kinds.iter().any(proc::may_hang);
        // Until the answer is here.
        self.shared.disks_hang.store(true, Ordering::Release);
        let what = if local_only {
            Ask::LocalDisks
        } else {
            Ask::Disks
        };
        let text = self.ask(c, what).await?;
        self.shared.disks_hang.store(false, Ordering::Release);
        Ok(Disks {
            list: proc::mounts(&text, &kinds),
            local_only,
        })
    }
}

#[cfg(test)]
#[path = "monitor_tests.rs"]
pub(crate) mod tests;
