//! Sharing this computer's screen (SRV-102): what holds the helper process, the wall around our own windows and the
//! bars together. Who is in and who has control is `myxterm_screen_share::state`; what a guest sees or does is only in
//! the helper.
//!
//! The order that protects:
//!
//! - nothing is started before our windows are out of the picture ([`Walls`]), and nobody is let in before the bar with
//!   the question is on the screen;
//! - every 2 s while somebody is in, the system is asked whether each bar is really seen and each window of ours hidden.
//!   Only then the helper hears that the app is alive; without that word it covers the picture and ends;
//! - control: first every monitor has a bar, then our windows are switched off, then the helper is told. Back: first the
//!   helper says that all keys are let go, then our windows are switched on.
//!
//! The system's calls about windows call our windows back before they return, so they are made between the handlers of
//! the UI library, never in one: that is why so much here is a task.

use crate::servers_stand::ServeChanged;
use crate::share_bar::{ShareBar, WIDTH};
use crate::share_lock;
use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, AsyncApp, Bounds, Context, DisplayId, EventEmitter, Task, WeakEntity, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, prelude::*, px,
};
use myxterm_l10n::tr;
use myxterm_remote_display::supervisor::Update;
use myxterm_screen_share::link::{self, First, Helper};
use myxterm_screen_share::pipe::{Command, End, Event, Ours, Password};
use myxterm_screen_share::plan::{LONGEST, PORT, PORTS, Plan, USUAL, Way};
use myxterm_screen_share::state::{Do, LOOK, Sharing};
use myxterm_window_guard::{Bar, Guard, Look};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// After a page with a secret has gone, until its last frame has gone from the screen, too.
const GONE: Duration = Duration::from_millis(500);
/// While control is on its way back.
const SOON: Duration = Duration::from_millis(100);
/// A new bar is looked for so often before control is given up.
const TRIES: usize = 20;
/// So long after a look that should have come after [`LOOK`].
const SLEPT: Duration = Duration::from_secs(5);
/// "More time", each press.
const MORE: Duration = Duration::from_secs(30 * 60);

type Notify = Box<dyn Fn() + Send + Sync>;

/// The helper process.
pub(crate) trait Link {
    fn send(&self, c: &Command) -> bool;
    fn poll(&self, out: &mut Vec<Update<Event>>);
    fn end(&self);
    fn kill(&self);
}

impl Link for Helper {
    fn send(&self, c: &Command) -> bool {
        Helper::send(self, c)
    }
    fn poll(&self, out: &mut Vec<Update<Event>>) {
        Helper::poll(self, out);
    }
    fn end(&self) {
        self.disconnect();
    }
    fn kill(&self) {
        Helper::kill(self);
    }
}

/// What the system does with our own windows.
pub(crate) trait Walls {
    fn bars(&self, bars: &[Bar]);
    fn lock(&self, on: bool);
    fn look(&self) -> Look;
}

impl Walls for Guard {
    fn bars(&self, bars: &[Bar]) {
        Guard::bars(self, bars);
    }
    fn lock(&self, on: bool) {
        Guard::lock(self, on);
    }
    fn look(&self) -> Look {
        Guard::look(self)
    }
}

/// Where the two come from. Tests have their own.
pub(crate) trait Here {
    fn helper(&self, first: First, notify: Notify) -> Result<Rc<dyn Link>, String>;
    fn walls(&self) -> Result<Rc<dyn Walls>, String>;
    /// Our own X servers that run now.
    fn x_servers(&self) -> usize {
        0
    }
    /// For [`on_the_way`].
    fn on_the_way(&self, _: bool) {}
}

struct System;

impl Here for System {
    fn helper(&self, first: First, notify: Notify) -> Result<Rc<dyn Link>, String> {
        let program = std::env::current_exe().map_err(|e| e.to_string())?;
        let file = link::file(&program).ok_or_else(|| {
            tr!("The part of MyXterm that shares the screen is missing. Install MyXterm again.")
                .to_string()
        })?;
        let helper = Helper::spawn(&file, first, notify).map_err(|e| e.to_string())?;
        Ok(Rc::new(helper))
    }

    fn walls(&self) -> Result<Rc<dyn Walls>, String> {
        let guard = Guard::start().map_err(|e| e.to_string())?;
        Ok(Rc::new(guard))
    }

    fn x_servers(&self) -> usize {
        myxterm_x_server::running()
    }

    fn on_the_way(&self, on: bool) {
        ON_THE_WAY.store(on, Ordering::SeqCst);
    }
}

/// Whether this build can share the screen here: the page is shown only then.
pub(crate) fn offered() -> bool {
    static THERE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(windows)
        && !crate::edition::STORE
        && *THERE.get_or_init(|| {
            std::env::current_exe().is_ok_and(|program| link::file(&program).is_some())
        })
}

/// The port of our door, if one is open: tunnels of our own SSH sessions don't lead there ([`leads_to`]).
static DOOR: Mutex<Option<u16>> = Mutex::new(None);

/// From the press on Start until everything is let go. MyXterm's own X server doesn't start meanwhile (`own_x`).
static ON_THE_WAY: AtomicBool = AtomicBool::new(false);

pub(crate) fn on_the_way() -> bool {
    ON_THE_WAY.load(Ordering::SeqCst)
}

fn door(port: Option<u16>) {
    *DOOR.lock().unwrap_or_else(|p| p.into_inner()) = port;
}

/// Whether a connection to `to` would reach the door of the shared screen. A far host whose tunnel ends there would look
/// like a program on this computer, so it isn't let through.
pub(crate) fn leads_to(to: std::net::SocketAddr) -> bool {
    leads(to, *DOOR.lock().unwrap_or_else(|p| p.into_inner()))
}

fn leads(to: std::net::SocketAddr, door: Option<u16>) -> bool {
    let here = to.ip().to_canonical();
    (here.is_loopback() || here.is_unspecified()) && door == Some(to.port())
}

/// One run, from Start to the end of the helper.
struct Run {
    link: Rc<dyn Link>,
    walls: Rc<dyn Walls>,
    port: u16,
    sharing: Sharing,
    /// `None`: used up.
    password: Option<Password>,
    ended: Option<End>,
    soon: bool,
    /// What is left for "more time".
    more: Duration,
    /// A window of ours that the system couldn't take out of the picture.
    uncovered: bool,
    looked: Option<Instant>,
}

pub(crate) struct Share {
    here: Rc<dyn Here>,
    /// Chosen before Start.
    pub after: Duration,
    pub monitor: Option<DisplayId>,
    run: Option<Run>,
    /// Kept for [`Share::sharing`] when nothing runs.
    nobody: Sharing,
    starting: bool,
    /// The helper is gone; keys are let go and our windows come back. No new start before that is done.
    closing: bool,
    /// Nothing more is started for this run: the person pressed End, or the page is gone.
    stopped: Cell<bool>,
    pub error: Option<String>,
    /// Said after an end that nobody asked for.
    pub note: Option<String>,
    /// The page shows the password.
    pub show: bool,
    /// A page with a secret is in view in some window.
    secret: bool,
    bars: Vec<(WindowHandle<ShareBar>, DisplayId)>,
    /// Production sessions that were open when the person asked to give control.
    prod: usize,
    _news: Option<Task<()>>,
    _clock: Option<Task<()>>,
    _uncover: Option<Task<()>>,
    _giving: Option<Task<()>>,
}

impl EventEmitter<ServeChanged> for Share {}

impl Share {
    pub fn new(_: &mut Context<Self>) -> Share {
        Share::with(Rc::new(System))
    }

    pub(crate) fn with(here: Rc<dyn Here>) -> Share {
        Share {
            here,
            after: USUAL,
            monitor: None,
            run: None,
            nobody: Sharing::default(),
            starting: false,
            closing: false,
            stopped: Cell::new(false),
            error: None,
            note: None,
            show: false,
            secret: false,
            bars: Vec::new(),
            prod: 0,
            _news: None,
            _clock: None,
            _uncover: None,
            _giving: None,
        }
    }

    pub fn running(&self) -> bool {
        self.starting || self.closing || self.run.is_some()
    }

    pub fn sharing(&self) -> &Sharing {
        self.run.as_ref().map_or(&self.nobody, |r| &r.sharing)
    }

    /// Where a VNC program on this computer connects to, once it can.
    pub fn address(&self) -> Option<String> {
        let port = self.sharing().port()?;
        Some(format!("127.0.0.1:{port}"))
    }

    pub fn password(&self) -> Option<&Password> {
        self.run.as_ref()?.password.as_ref()
    }

    pub fn soon(&self) -> bool {
        self.run.as_ref().is_some_and(|r| r.soon)
    }

    /// Control can be offered: somebody is in, and nothing is in the way.
    pub fn may_give(&self) -> bool {
        let s = self.sharing();
        !s.present().is_empty() && s.away().is_none() && !share_lock::on()
    }

    pub fn prod_open(&self) -> usize {
        self.prod
    }

    /// Before the card that gives control: it says how many production sessions are open.
    pub fn count_prod(&mut self, cx: &App) {
        let main = |w: gpui::AnyWindowHandle| w.downcast::<crate::workspace::Workspace>();
        self.prod = (cx.windows().into_iter().filter_map(main))
            .find_map(|w| w.read(cx).ok().map(|ws| ws.prod_open(cx)))
            .unwrap_or(0);
    }

    // ---- start and end ----

    /// The person pressed Start on the page.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.running() {
            return;
        }
        (self.error, self.note) = (None, None);
        // First the word, then the look: a server that starts at the same moment sees the one or is seen by the other.
        self.here.on_the_way(true);
        if self.here.x_servers() > 0 {
            return self.failed(tr!("Windows of a program on a server (X11) are open on this screen. Close those tabs first: a guest would see and reach these windows, too.").into(), cx);
        }
        self.starting = true;
        self.stopped.set(false);
        self.show = true;
        cx.notify();
        self.open(PORT, cx);
    }

    fn open(&mut self, port: u16, cx: &mut Context<Self>) {
        let password = match Password::made() {
            Ok(p) => p,
            Err(e) => return self.failed(e.to_string(), cx),
        };
        let plan = Plan {
            way: Way::ThisComputer,
            port,
            // The same number, whatever its sign: another one would be another screen.
            monitor: self.monitor.map(|m| u64::from(m).cast_signed()),
            stop_after: self.after.min(LONGEST),
        };
        let ours = Ours {
            processes: vec![std::process::id()],
            windows: Vec::new(),
        };
        let (tx, mut rx) = mpsc::channel::<()>(1);
        let tx = Mutex::new(tx);
        let notify: Notify = Box::new(move || {
            // Full: there is a word already that there is news.
            let _ = (tx.lock().unwrap_or_else(|p| p.into_inner())).try_send(());
        });
        let here = Rc::clone(&self.here);
        self._news = Some(cx.spawn(async move |this, cx| {
            // First our windows go out of the picture, then something may look at the screen.
            let made = here.walls().and_then(|walls| {
                let first = First::Share(ours, plan, password.clone());
                Ok((walls, here.helper(first, notify)?))
            });
            let up = this.update(cx, |s, cx| match made {
                Ok((walls, link)) => {
                    s.began(walls, link, port, password, cx);
                    true
                }
                Err(e) => {
                    s.failed(e, cx);
                    false
                }
            });
            if !matches!(up, Ok(true)) {
                return;
            }
            while rx.next().await.is_some() {
                if this.update(cx, Share::news).is_err() {
                    break;
                }
            }
        }));
    }

    fn failed(&mut self, why: String, cx: &mut Context<Self>) {
        self.starting = false;
        self.here.on_the_way(false);
        self.error = Some(why);
        cx.emit(ServeChanged);
        cx.notify();
    }

    fn began(
        &mut self,
        walls: Rc<dyn Walls>,
        link: Rc<dyn Link>,
        port: u16,
        password: Password,
        cx: &mut Context<Self>,
    ) {
        self.starting = false;
        self.run = Some(Run {
            link,
            walls,
            port,
            sharing: Sharing::default(),
            password: Some(password),
            ended: None,
            soon: false,
            more: LONGEST.saturating_sub(self.after),
            uncovered: false,
            looked: None,
        });
        door(Some(port));
        let this = cx.weak_entity();
        let told = move |secret, cx: &mut App| {
            let _ = this.update(cx, |s: &mut Share, cx| {
                s.secret = secret;
                s.cover(cx);
            });
        };
        cx.defer(move |cx| share_lock::tell(Some(Rc::new(told)), cx));
        cx.emit(ServeChanged);
        cx.notify();
    }

    /// The person pressed End.
    pub fn end(&mut self, cx: &mut Context<Self>) {
        self.stop();
        cx.notify();
    }

    /// Also when the window goes: nothing is shared without a sign of it.
    pub fn stop(&self) {
        self.stopped.set(true);
        if let Some(r) = &self.run {
            r.link.end();
        }
    }

    fn send(&self, c: &Command) {
        // A helper that takes no more is gone or hangs; both are heard of soon.
        if let Some(r) = &self.run {
            r.link.send(c);
        }
    }

    fn news(&mut self, cx: &mut Context<Self>) {
        let mut all = Vec::new();
        if let Some(r) = &self.run {
            r.link.poll(&mut all);
        }
        let now = Instant::now();
        for u in all {
            let Some(r) = &mut self.run else { return };
            match u {
                Update::Event(e) => {
                    let (mut act, mut send) = (Vec::new(), Vec::new());
                    let listens = matches!(e, Event::Listening(_));
                    r.sharing.event(e, now, &mut act, &mut send);
                    if listens {
                        cx.emit(ServeChanged);
                    }
                    self.follow(act, send, cx);
                }
                Update::Exited(why) => return self.over(why, cx),
            }
        }
        self.changed(cx);
    }

    fn follow(&mut self, act: Vec<Do>, send: Vec<Command>, cx: &mut Context<Self>) {
        send.iter().for_each(|c| self.send(c));
        for a in act {
            let Some(r) = &mut self.run else { return };
            match a {
                Do::Ask(_) | Do::AskNoMore(_) => {}
                Do::ControlLost => {
                    self.note = Some(
                        tr!(safety, "The guest doesn't control this computer any more.").into(),
                    );
                }
                Do::Kill => r.link.kill(),
                Do::PasswordUsed => r.password = None,
                Do::Soon => r.soon = true,
                Do::Ended(end) => r.ended = Some(end),
            }
        }
        cx.notify();
    }

    /// The helper is gone, for whatever reason.
    fn over(&mut self, why: Option<String>, cx: &mut Context<Self>) {
        let Some(mut r) = self.run.take() else { return };
        door(None);
        (self._clock, self._giving, self._uncover) = (None, None, None);
        let held = r.sharing.gone(Instant::now());
        // Somebody else has the port: the next one, a few times.
        let next =
            (r.ended == Some(End::PortTaken) && r.port < PORT + PORTS - 1).then(|| r.port + 1);
        let (error, note) = match (r.ended, why) {
            (Some(End::Asked), _) | (None, None) => (None, None),
            (Some(End::TimeUp), _) => (None, Some(tr!("Sharing ended: the chosen time is over."))),
            (Some(End::PortTaken), _) => (
                Some(tr!("The ports 5901 to 5909 are in use by other programs.").to_string()),
                None,
            ),
            (Some(End::NoScreen), _) => (Some(tr!("This screen can't be shared.").into()), None),
            (Some(End::NoApp), _) => (
                None,
                Some(tr!(
                    safety,
                    "Sharing ended because the bar couldn't be shown."
                )),
            ),
            (Some(End::Failed), _) => (
                Some(tr!("Sharing ended because of a fault.").to_string()),
                None,
            ),
            (None, Some(why)) => (Some(why), None),
        };
        let was_on = share_lock::on();
        let (here, walls) = (Rc::clone(&self.here), r.walls);
        self.secret = false;
        let bars = std::mem::take(&mut self.bars);
        (self.starting, self.closing) = (next.is_some(), true);
        let this = cx.weak_entity();
        // Kept until the next start: it lets go of keys, and gives our windows back.
        self._giving = Some(cx.spawn(async move |_, cx| {
            let releaser = held.and_then(|h| here.helper(First::Release(h), Box::new(|| {})).ok());
            if was_on {
                // What was sent before is through by then.
                cx.background_executor()
                    .timer(myxterm_screen_share::state::REST)
                    .await;
            }
            walls.lock(false);
            drop(walls);
            cx.update(|cx| {
                share_lock::set(false, cx);
                share_lock::set_bars(Vec::new());
                share_lock::tell(None, cx);
            });
            for (bar, _) in bars {
                let _ = bar.update(cx, |_, w, _| w.remove_window());
            }
            let _ = this.update(cx, |s, cx| {
                s.closing = false;
                match next {
                    Some(port) if !s.stopped.get() => s.open(port, cx),
                    _ => {
                        s.starting = false;
                        s.here.on_the_way(false);
                    }
                }
                cx.emit(ServeChanged);
                cx.notify();
            });
            if let Some(r) = releaser {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                r.end();
            }
        }));
        if next.is_none() {
            (self.error, self.note) = (error, note.map(String::from).or(self.note.take()));
        }
        cx.emit(ServeChanged);
        cx.notify();
    }

    // ---- what the person gives and takes ----

    /// The person's answer in the bar.
    pub fn answer(&mut self, guest: u64, look: bool, cx: &mut Context<Self>) {
        let Some(r) = &mut self.run else { return };
        if let Some(c) = r.sharing.answer(guest, look) {
            let let_in = matches!(c, Command::Answer { look: true, .. });
            r.looked = None;
            r.link.send(&c);
            if let_in {
                self.note = None;
                notice(cx);
            }
        }
        self.changed(cx);
    }

    /// The person gives control in the bar, on the card that says what it means.
    pub fn give(&mut self, guest: u64, cx: &mut Context<Self>) {
        if !self.may_give() {
            return;
        }
        let Some(r) = &mut self.run else { return };
        let Some(give) = r.sharing.give(guest, Instant::now()) else {
            return;
        };
        let walls = Rc::clone(&r.walls);
        self.note = None;
        // From here on, before the helper knows of it.
        cx.defer(|cx| {
            share_lock::set(true, cx);
            crate::secret_copy::take_back(cx);
        });
        self.changed(cx);
        self._giving = Some(cx.spawn(async move |this, cx| {
            // The bars of the other monitors open meanwhile.
            let mut seen = false;
            for _ in 0..TRIES {
                cx.background_executor().timer(SOON).await;
                let still = this.read_with(cx, |s, _| s.sharing().in_control() == Some(guest));
                let Some((bars, all)) = numbers(&this, cx).filter(|_| matches!(still, Ok(true)))
                else {
                    // Taken back: who gives our windows free again must be the last to touch them.
                    return;
                };
                walls.bars(&bars);
                walls.lock(true);
                let look = walls.look();
                seen = all && look.bars && look.hidden;
                if seen {
                    break;
                }
            }
            let _ = this.update(cx, |s, cx| {
                // Taken back meanwhile: the helper never hears of it.
                if s.sharing().in_control() != Some(guest) {
                    return;
                }
                if seen {
                    s.send(&give);
                } else {
                    s.note = Some(
                        tr!(
                            safety,
                            "Control wasn't given: the bar can't be shown on every monitor."
                        )
                        .into(),
                    );
                    s.take_back(cx);
                }
            });
        }));
    }

    pub fn take_back(&mut self, cx: &mut Context<Self>) {
        let back = (self.run.as_mut()).and_then(|r| r.sharing.take_back(Instant::now()));
        if let Some(c) = back {
            self.send(&c);
        }
        self.changed(cx);
    }

    /// The person made a new password: it is for one more guest.
    pub fn new_password(&mut self, cx: &mut Context<Self>) {
        let Some(r) = &mut self.run else { return };
        match Password::made() {
            Ok(p) => {
                r.link.send(&Command::NewPassword(p.clone()));
                r.password = Some(p);
                self.show = true;
            }
            Err(e) => self.error = Some(e.to_string()),
        }
        cx.notify();
    }

    pub fn may_have_more(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|r| r.soon && !r.more.is_zero())
    }

    pub fn longer(&mut self, cx: &mut Context<Self>) {
        let Some(r) = &mut self.run else { return };
        let by = MORE.min(r.more);
        r.more -= by;
        r.soon = false;
        r.link.send(&Command::Longer(by));
        cx.notify();
    }

    // ---- what is covered ----

    /// The page with the password may show it: no guest sees anything of the screen now.
    pub fn covered(&self) -> bool {
        (self.run.as_ref()).is_some_and(|r| r.sharing.covered())
    }

    fn wants_cover(&self) -> bool {
        self.secret || self.run.as_ref().is_some_and(|r| r.uncovered)
    }

    fn cover(&mut self, cx: &mut Context<Self>) {
        if self.wants_cover() {
            self._uncover = None;
            self.say_cover(true);
        } else if self._uncover.is_none() {
            self._uncover = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(GONE).await;
                let _ = this.update(cx, |s, cx| {
                    s._uncover = None;
                    if !s.wants_cover() {
                        s.say_cover(false);
                    }
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    fn say_cover(&mut self, on: bool) {
        let c = self.run.as_mut().and_then(|r| r.sharing.secret(on));
        if let Some(c) = c {
            self.send(&c);
        }
    }

    // ---- the bars and the clock ----

    /// Something is different: the bars and the clock follow.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.sync_bars(cx);
        self.clock(cx);
        cx.emit(ServeChanged);
        cx.notify();
    }

    /// The monitors that need a bar now: the shared one while somebody asks or is in, all while a guest has control.
    fn wanted(&self, cx: &App) -> Vec<DisplayId> {
        let s = self.sharing();
        if s.present().is_empty() && s.knocking().is_empty() && !share_lock::on() {
            return Vec::new();
        }
        let shared = self
            .monitor
            .or_else(|| cx.primary_display().map(|d| d.id()));
        let mut all: Vec<_> = shared.into_iter().collect();
        if s.in_control().is_some() || share_lock::on() {
            for d in cx.displays() {
                if !all.contains(&d.id()) {
                    all.push(d.id());
                }
            }
        }
        all
    }

    fn sync_bars(&mut self, cx: &mut Context<Self>) {
        let wanted = self.wanted(cx);
        let (stay, go) = (self.bars.drain(..)).partition::<Vec<_>, _>(|(_, d)| wanted.contains(d));
        self.bars = stay;
        let there = |d: &DisplayId| self.bars.iter().any(|(_, o)| o == d);
        let missing: Vec<_> = wanted.iter().copied().filter(|d| !there(d)).collect();
        if go.is_empty() && missing.is_empty() {
            return;
        }
        let me = cx.entity();
        cx.defer(move |cx| {
            for (bar, _) in go {
                let _ = bar.update(cx, |_, w, _| w.remove_window());
            }
            for d in missing {
                if !me.read(cx).bars.iter().any(|(_, o)| *o == d) {
                    open_bar(&me, d, cx);
                }
            }
            me.update(cx, |s, _| {
                share_lock::set_bars(s.bars.iter().map(|(b, _)| (*b).into()).collect());
            });
        });
    }

    /// When the clock must look again. `None`: nobody is there, and nothing runs.
    fn next(&self, now: Instant) -> Option<Duration> {
        let r = self.run.as_ref()?;
        let on_the_way = share_lock::on() && r.sharing.in_control().is_none();
        if on_the_way {
            return Some(SOON);
        }
        if r.sharing.looks() {
            let since = r.looked.map(|t| now.saturating_duration_since(t));
            return Some(since.map_or(SOON, |s| LOOK.saturating_sub(s)));
        }
        (!r.sharing.knocking().is_empty()).then_some(Duration::from_secs(1))
    }

    fn clock(&mut self, cx: &mut Context<Self>) {
        self._clock = None;
        if self.next(Instant::now()).is_none() {
            return;
        }
        self._clock = Some(cx.spawn(async move |this, cx| {
            while let Ok(Some(wait)) = this.update(cx, |s, _| s.next(Instant::now())) {
                cx.background_executor().timer(wait).await;
                let due = this.update(cx, |s, _| {
                    let r = s.run.as_ref()?;
                    let due = r.looked.is_none_or(|t| t.elapsed() >= LOOK) || cfg!(test);
                    (r.sharing.looks() && due).then(|| Rc::clone(&r.walls))
                });
                let look = match due {
                    Ok(Some(walls)) => {
                        let Some((bars, all)) = numbers(&this, cx) else {
                            return;
                        };
                        walls.bars(&bars);
                        let look = walls.look();
                        Some(Look {
                            bars: look.bars && all,
                            ..look
                        })
                    }
                    Ok(None) => None,
                    Err(_) => return,
                };
                let free = this.update(cx, |s, cx| s.tick(look, cx));
                if let Ok(Some(walls)) = free {
                    // Everything is let go, and what was on its way is through.
                    walls.lock(false);
                    let _ = this.update(cx, |s, cx| {
                        cx.defer(|cx| share_lock::set(false, cx));
                        s.sync_bars(cx);
                        cx.notify();
                    });
                    cx.background_executor().timer(SOON).await;
                }
            }
        }));
    }

    /// Back: our windows may be switched on again.
    fn tick(&mut self, look: Option<Look>, cx: &mut Context<Self>) -> Option<Rc<dyn Walls>> {
        let now = Instant::now();
        let r = self.run.as_mut()?;
        if let Some(look) = look {
            let last = r.looked.replace(now);
            // The computer slept, or the app hung: whoever comes back to it decides anew.
            if last.is_some_and(|t| now.saturating_duration_since(t) >= SLEPT)
                && let Some(back) = r.sharing.take_back(now)
            {
                r.link.send(&back);
                self.note =
                    Some(tr!(safety, "The guest doesn't control this computer any more.").into());
            }
            if look.bars {
                r.link.send(&Command::Beat);
            }
            if r.uncovered == look.hidden {
                r.uncovered = !look.hidden;
                self.cover(cx);
            }
        }
        let (mut act, mut send) = (Vec::new(), Vec::new());
        let r = self.run.as_mut()?;
        r.sharing.pass(now, &mut act, &mut send);
        if !act.is_empty() || !send.is_empty() {
            self.follow(act, send, cx);
            self.sync_bars(cx);
        }
        let r = self.run.as_ref()?;
        (share_lock::on() && r.sharing.takes_input(now)).then(|| Rc::clone(&r.walls))
    }
}

/// The system's numbers of the bars, and whether every monitor that needs one has one.
fn numbers(this: &WeakEntity<Share>, cx: &mut AsyncApp) -> Option<(Vec<Bar>, bool)> {
    let (bars, wanted) = this
        .update(cx, |s, cx| (s.bars.clone(), s.wanted(cx).len()))
        .ok()?;
    let mut all = Vec::new();
    for (bar, display) in &bars {
        let number = bar.update(cx, |_, w, _| crate::platform::window_hwnd(w));
        if let Ok(window) = number {
            all.push(Bar {
                window,
                monitor: u64::from(*display) as isize,
            });
        }
    }
    let every = all.len() >= wanted;
    Some((all, every))
}

/// A bar on this monitor. It never takes the keyboard; the system's own call puts it in its place.
fn open_bar(share: &gpui::Entity<Share>, display: DisplayId, cx: &mut App) {
    let at = cx.find_display(display).map(|d| d.bounds());
    let size = gpui::size(px(WIDTH), px(48.0));
    let bounds = at.map(|b| {
        let left = b.origin.x + (b.size.width - size.width) / 2.0;
        WindowBounds::Windowed(Bounds::new(gpui::point(left, b.origin.y), size))
    });
    let options = WindowOptions {
        window_bounds: bounds,
        display_id: Some(display),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_minimizable: false,
        is_resizable: false,
        app_id: Some(crate::about::APP_ID.into()),
        ..Default::default()
    };
    let me = share.clone();
    match cx.open_window(options, move |_, cx| cx.new(|cx| ShareBar::new(me, cx))) {
        Ok(bar) => share.update(cx, |s, _| s.bars.push((bar, display))),
        // Without it nobody is let in: there is nothing to press.
        Err(e) => share.update(cx, |s, cx| {
            s.error = Some(e.to_string());
            s.end(cx);
        }),
    }
}

/// The second sign beside the bar: a program that fills the screen may lie over it.
fn notice(cx: &App) {
    crate::workspace::pane_alerts::name_the_app(cx);
    cx.show_system_notification(gpui::SystemNotification {
        tag: "share-guest".into(),
        title: crate::about::NAME.into(),
        body: tr!(safety, "A guest sees this screen now.").into(),
        actions: Vec::new(),
    });
}

#[cfg(test)]
#[path = "share_screen_tests.rs"]
mod tests;
