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
//! - there is one MyXterm: a run doesn't start beside another process of it, and one that appears covers the picture and
//!   ends control until it is closed (code review C1);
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
use myxterm_window_guard::{Bar, Guard, Look, Only};
use std::any::Any;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// After a page with a secret has gone, until its last frame has gone from the screen, too.
const GONE: Duration = Duration::from_millis(500);
/// While control is on its way back.
const SOON: Duration = Duration::from_millis(100);
/// A new bar is looked for so often before control is given up.
const TRIES: usize = 20;
/// A releaser gets so many times [`SOON`].
const LETS_GO: usize = 20;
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
    /// `another`: a window of another MyXterm appeared; `seen`: one of ours that can't be hidden.
    fn walls(&self, another: Notify, seen: Notify) -> Result<Rc<dyn Walls>, String>;
    /// From the press on Start until everything is let go: no other MyXterm and no X server of ours starts while what it
    /// returns lives. An error when one is there already. `started`: a MyXterm didn't start because of it.
    fn alone(&self, started: Notify) -> Result<Box<dyn Any>, String>;
    /// The file of "Earlier sharing". `None`: it isn't kept.
    fn history(&self) -> Option<std::path::PathBuf> {
        None
    }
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

    fn walls(&self, another: Notify, seen: Notify) -> Result<Rc<dyn Walls>, String> {
        let guard = Guard::start(another, seen).map_err(|e| e.to_string())?;
        Ok(Rc::new(guard))
    }

    fn alone(&self, started: Notify) -> Result<Box<dyn Any>, String> {
        // First the word, then the look: who starts at the same moment sees the one or is seen by the other.
        let only = Only::take(started).map_err(|e| e.to_string())?;
        let Some(only) = only else {
            return Err(tr!("Another MyXterm shares this screen already.").into());
        };
        let way = OnTheWay::new(only);
        if myxterm_x_server::running() > 0 {
            return Err(tr!("Windows of a program on a server (X11) are open on this screen. Close those tabs first: a guest would see and reach these windows, too.").into());
        }
        let others = myxterm_window_guard::others().map_err(|e| e.to_string())?;
        if let Some(o) = others.first() {
            let file =
                (o.file.as_ref()).map_or_else(|| "myxterm.exe".into(), |f| f.display().to_string());
            return Err(tr!(
                "Another MyXterm is open: {file}. Close it first: a guest would see and reach it, too.",
                file = file
            ));
        }
        Ok(Box::new(way))
    }

    fn history(&self) -> Option<std::path::PathBuf> {
        crate::share_history::file()
    }
}

/// Windows 10 2004 or later, or Linux with an X server of this computer. The helper looks closer.
pub(crate) fn screen_here() -> bool {
    let env = |name| std::env::var(name).unwrap_or_default();
    (cfg!(windows) && myxterm_window_guard::can_hide())
        || (cfg!(target_os = "linux")
            && env("WAYLAND_DISPLAY").is_empty()
            && env("XDG_SESSION_TYPE") != "wayland"
            && env("DISPLAY").starts_with(':'))
}

/// Whether this build can share the screen here: the page is shown only then.
pub(crate) fn offered() -> bool {
    static THERE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    !crate::edition::STORE
        && *THERE.get_or_init(|| {
            screen_here()
                && std::env::current_exe().is_ok_and(|program| link::file(&program).is_some())
        })
}

/// The port of our door, if one is open: tunnels of our own SSH sessions don't lead there ([`leads_to`]).
static DOOR: Mutex<Option<u16>> = Mutex::new(None);

/// See [`Here::alone`]. MyXterm's own X server asks (`own_x`).
static ON_THE_WAY: AtomicBool = AtomicBool::new(false);

struct OnTheWay(#[allow(dead_code)] Only);

impl OnTheWay {
    fn new(only: Only) -> OnTheWay {
        ON_THE_WAY.store(true, Ordering::SeqCst);
        OnTheWay(only)
    }
}

impl Drop for OnTheWay {
    fn drop(&mut self) {
        ON_THE_WAY.store(false, Ordering::SeqCst);
    }
}

/// So long a start waits for a MyXterm that shares the screen: at a restart the old one is still on its way out.
const LEAVES: Duration = Duration::from_secs(5);

/// Whether this start of MyXterm must end without a window, because another one shares the screen (code review C1). In
/// every edition, also in one that can't share. Before anything is opened, read or counted.
pub(crate) fn shared_elsewhere() -> bool {
    myxterm_window_guard::shared_elsewhere(LEAVES)
}

/// Why this start ends. `read`: somebody sees a line on stderr. Else, as from the Start menu, the system says it in a box
/// of its own: a window of this process would lie outside of the walls of the one that shares.
pub(crate) fn say_refused(read: bool, say: impl FnOnce(&str)) {
    eprintln!("myxterm: another MyXterm shares this screen. End that first."); // l10n: not-ui command line output
    if !read {
        #[cfg(not(test))]
        crate::lang::install_at_start();
        say(tr!(
            "MyXterm didn't start, because another MyXterm shares this screen. End the sharing there first. If you see no other MyXterm, end myxterm.exe in Task Manager, or sign out of Windows and in again."
        ));
    }
}

pub(crate) fn on_the_way() -> bool {
    ON_THE_WAY.load(Ordering::SeqCst)
}

/// MyXterm's own lock (APP-110): nobody lets a guest in or gives control, and control goes back.
fn locked() -> bool {
    crate::workspace::app_lock::locked()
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

/// What the helper and the walls say on threads of theirs.
#[derive(Default)]
struct Wake {
    to: Mutex<Option<mpsc::Sender<()>>>,
    /// Another MyXterm appeared.
    another: AtomicBool,
    /// A window of ours can't be hidden.
    seen: AtomicBool,
    /// One didn't start, because of this one.
    started: AtomicBool,
}

impl Wake {
    fn to(&self, to: Option<mpsc::Sender<()>>) {
        *self.to.lock().unwrap_or_else(|p| p.into_inner()) = to;
    }

    fn wake(&self) {
        if let Some(to) = &mut *self.to.lock().unwrap_or_else(|p| p.into_inner()) {
            // Full: there is a word already that there is news.
            let _ = to.try_send(());
        }
    }

    fn tells(self: &Arc<Self>, what: fn(&Wake) -> &AtomicBool) -> Notify {
        let me = Arc::clone(self);
        Box::new(move || {
            what(&me).store(true, Ordering::SeqCst);
            me.wake();
        })
    }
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
    /// Another MyXterm is open: nothing of the screen is shown until it is closed.
    another: bool,
    looked: Option<Instant>,
}

pub(crate) struct Share {
    pub(crate) here: Rc<dyn Here>,
    pub(crate) kept: crate::share_history::Kept,
    /// Chosen before Start.
    pub after: Duration,
    pub monitor: Option<DisplayId>,
    run: Option<Run>,
    /// See [`Here::alone`].
    alone: Option<Box<dyn Any>>,
    wake: Arc<Wake>,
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
    /// Whether the copied password came onto the clipboard, for the words beside it.
    pub copied: Option<bool>,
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
            kept: Default::default(),
            after: USUAL,
            monitor: None,
            run: None,
            alone: None,
            wake: Arc::default(),
            nobody: Sharing::default(),
            starting: false,
            closing: false,
            stopped: Cell::new(false),
            error: None,
            note: None,
            show: false,
            copied: None,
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
        !s.present().is_empty() && s.away().is_none() && !share_lock::on() && !locked()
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
        // One monitor for the whole run, also when it was the main one that nobody chose: what is shared never moves to
        // another one (code review C2).
        let there = |id: DisplayId| cx.displays().iter().any(|d| d.id() == id);
        match self.monitor {
            Some(id) if !there(id) => {
                self.monitor = None;
                return self.failed(
                    tr!("That monitor isn't there any more. Choose what to share again.").into(),
                    cx,
                );
            }
            Some(_) => {}
            None => self.monitor = cx.primary_display().map(|d| d.id()),
        }
        self.wake = Arc::default();
        match self.here.alone(self.wake.tells(|w| &w.started)) {
            Ok(alone) => {
                self.alone = Some(alone);
                self.read_again();
            }
            Err(e) => return self.failed(e, cx),
        }
        self.starting = true;
        self.stopped.set(false);
        self.show = true;
        self.copied = None;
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
            // On X11 GPUI knows no monitors, only the whole desktop: the first one is shared.
            monitor: (self.monitor.filter(|_| cfg!(windows))).map(|m| u64::from(m).cast_signed()),
            stop_after: self.after.min(LONGEST),
        };
        let ours = Ours {
            processes: vec![std::process::id()],
            windows: Vec::new(),
        };
        let (tx, mut rx) = mpsc::channel::<()>(1);
        self.wake.to(Some(tx));
        let wake = Arc::clone(&self.wake);
        let notify: Notify = Box::new(move || wake.wake());
        let another = self.wake.tells(|w| &w.another);
        let seen = self.wake.tells(|w| &w.seen);
        let here = Rc::clone(&self.here);
        self._news = Some(cx.spawn(async move |this, cx| {
            // First our windows go out of the picture, then something may look at the screen.
            let made = here.walls(another, seen).and_then(|walls| {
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
        self.alone = None;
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
            another: false,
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
        let this = cx.weak_entity();
        let back = move |cx: &mut App| {
            let _ = this.update(cx, |s: &mut Share, cx| s.take_back(cx));
        };
        cx.defer(move |cx| {
            share_lock::tell(Some(Rc::new(told)), cx);
            share_lock::when_locked(Rc::new(back));
        });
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
        if self.wake.another.swap(false, Ordering::SeqCst) {
            self.another(true, cx);
        }
        if self.wake.seen.swap(false, Ordering::SeqCst)
            && let Some(r) = &mut self.run
        {
            // Until the next look finds everything hidden.
            r.uncovered = true;
            self.cover(cx);
        }
        if self.wake.started.swap(false, Ordering::SeqCst) {
            let text = tr!(
                safety,
                "Another MyXterm didn't start: there is only one while this screen is shared."
            );
            self.note = Some(text.into());
            notify(text, cx);
        }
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

    /// Its windows are neither hidden nor switched off by us.
    fn another(&mut self, there: bool, cx: &mut Context<Self>) {
        let Some(r) = &mut self.run else { return };
        if r.another == there {
            return;
        }
        r.another = there;
        if there {
            // Control first: a guest's key may be on its way there.
            self.take_back(cx);
            let text = tr!(
                safety,
                "Another MyXterm is open. Guests see nothing until you close it."
            );
            self.note = Some(text.into());
            notify(text, cx);
        } else {
            self.note = None;
        }
        self.cover(cx);
        self.clock(cx);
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
        self.wake.to(None);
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
            (Some(End::NoScreen), _) if r.sharing.port().is_some() => {
                // To be chosen anew, never put in its place by another one.
                self.monitor = None;
                (
                    Some(tr!(safety, "Sharing ended: the shared monitor isn't there any more, or the monitors were arranged anew. Choose what to share again.").into()),
                    None,
                )
            }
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
            // It ends when it has let go. Our windows take input again after that: a key that is still down would reach
            // them.
            let releaser = held.map(|h| here.helper(First::Release(h), Box::new(|| {})));
            let mut let_go = !matches!(releaser, Some(Err(_)));
            if let Some(Ok(r)) = &releaser {
                let_go = false;
                for _ in 0..LETS_GO {
                    let mut said = Vec::new();
                    r.poll(&mut said);
                    let_go = said.iter().any(|u| matches!(u, Update::Exited(None)));
                    if said.iter().any(|u| matches!(u, Update::Exited(_))) {
                        break;
                    }
                    cx.background_executor().timer(SOON).await;
                }
                r.end();
            }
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
                if !let_go {
                    s.note = Some(tr!(safety, "A key of the guest may still be held down. Press Shift, Ctrl, Alt and the Windows key once.").into());
                }
                match next {
                    Some(port) if !s.stopped.get() => s.open(port, cx),
                    _ => {
                        s.starting = false;
                        s.alone = None;
                    }
                }
                cx.emit(ServeChanged);
                cx.notify();
            });
        }));
        self.write_down(cx);
        if next.is_none() {
            (self.error, self.note) = (error, note.map(String::from).or(self.note.take()));
        }
        cx.emit(ServeChanged);
        cx.notify();
    }

    // ---- what the person gives and takes ----

    /// The person's answer in the bar.
    pub fn answer(&mut self, guest: u64, look: bool, cx: &mut Context<Self>) {
        // Behind the app lock nobody is there to say yes. No and End always work.
        if look && locked() {
            return;
        }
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
                seen = all && look.bars && look.hidden && look.alone;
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
                    // The look is the word the helper waits for, before it gives control to anybody.
                    s.send(&Command::Beat);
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
                self.copied = None;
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
        self.secret || (self.run.as_ref()).is_some_and(|r| r.uncovered || r.another)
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
        self.write_down(cx);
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
        // Another MyXterm: until it is closed, also when nobody is in.
        if r.sharing.looks() || r.another {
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
                let due = this.update(cx, |s, cx| {
                    // A monitor may have come: it needs a bar as the others do.
                    s.sync_bars(cx);
                    let r = s.run.as_ref()?;
                    let due = r.looked.is_none_or(|t| t.elapsed() >= LOOK) || cfg!(test);
                    ((r.sharing.looks() || r.another) && due).then(|| Rc::clone(&r.walls))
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
            self.another(!look.alone, cx);
            let r = self.run.as_mut()?;
            if r.uncovered == look.hidden {
                r.uncovered = !look.hidden;
                self.cover(cx);
            }
            // Last: after the first of these the helper shows a new guest the picture, if nothing covers it.
            if look.bars {
                self.send(&Command::Beat);
            }
        }
        let (mut act, mut send) = (Vec::new(), Vec::new());
        let r = self.run.as_mut()?;
        r.sharing.pass(now, &mut act, &mut send);
        if !act.is_empty() || !send.is_empty() {
            self.follow(act, send, cx);
            self.sync_bars(cx);
        }
        self.write_down(cx);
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
        let number = bar.update(cx, |_, w, _| crate::platform::window_number(w));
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
    notify(tr!(safety, "A guest sees this screen now."), cx);
}

pub(crate) fn notify(text: &'static str, cx: &App) {
    crate::workspace::pane_alerts::name_the_app(cx);
    cx.show_system_notification(gpui::SystemNotification {
        tag: "share-guest".into(),
        title: crate::about::NAME.into(),
        body: text.into(),
        actions: Vec::new(),
    });
}

#[cfg(test)]
#[path = "share_screen_tests.rs"]
mod tests;
