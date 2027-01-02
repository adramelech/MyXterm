//! "Lock MyXterm" (APP-110): every window shows one card instead of its content until the operating system says that the
//! person is the one who is signed in. Connections and what runs in them go on.
//!
//! - The card isn't laid over the content: while it is locked nothing of a window's content is drawn at all, so there is
//!   no text of it in the frame, for a screen reader or under the pointer. Window titles are "MyXterm", notifications say
//!   only that something wants the user.
//! - No key gets past the interceptor below: it runs before every key binding and every text field, in every window.
//!   The few things that can be done without the content (Quit, a window's close button) refuse.
//! - When it may open again is decided in `myxterm-app-lock`; the system is asked in `myxterm-os-unlock`, on a thread of
//!   its own because it waits for a person. MyXterm has no password of its own for this.
//! - What a start after a lock does is in `myxterm_app_lock::marker`: the card is there before the first tab, and what the
//!   start was asked for waits until it is unlocked.
//! - Everything that reaches the windows from outside them passes [`Workspace::way_in`].
//! - Idle: one timer up to the moment the time is over, armed again with what is left. Nothing polls, and a key or a
//!   move of the mouse only notes the time.
//!
//! It keeps out somebody who passes by. It is no protection from somebody who can use the account (docs/user/APP_LOCK.md).

use super::*;
use gpui::{AnyWindowHandle, Bounds, FocusHandle, Pixels, Role, Task, canvas};
use myxterm_app_lock::marker::{Held, Marker, On};
use myxterm_app_lock::{Answer, AppLock, CHOICES, Idle, Said, Why, minutes};
use myxterm_os_unlock::{NoWay, Way};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// The setting's id (settings_page.rs): a policy that locks it turns it on, with a short time.
pub(super) const SETTING: &str = "app_lock";

/// The workspace, whose card also covers the windows that have another root (an RDP desktop on several monitors).
struct Hub {
    ws: gpui::WeakEntity<Workspace>,
    last_input: Rc<Input>,
}
impl gpui::Global for Hub {}

/// When something was typed or moved last, by two clocks: the first stands still while the computer sleeps (macOS and
/// Linux), the second can be set.
struct Input {
    at: Cell<Instant>,
    wall: Cell<SystemTime>,
    /// The time without input after which it locks.
    limit: Cell<Option<Duration>>,
    /// There was one: until then `at` is the start.
    used: Cell<bool>,
}

impl Input {
    fn new(now: Instant) -> Input {
        Input {
            at: Cell::new(now),
            wall: Cell::new(SystemTime::now()),
            limit: Cell::new(None),
            used: Cell::new(false),
        }
    }

    fn set(&self, now: Instant) {
        self.at.set(now);
        self.wall.set(SystemTime::now());
    }

    /// An input. `false`: the time was over before it, by the clock on the wall. The timer couldn't tell yet (the computer
    /// slept, and nobody said so); the input isn't noted and MyXterm locks.
    fn note(&self, now: Instant, wall: SystemTime) -> bool {
        let gone = wall.duration_since(self.wall.get()).unwrap_or_default();
        if self.limit.get().is_some_and(|l| gone >= l) {
            return false;
        }
        self.at.set(now);
        self.wall.set(wall);
        self.used.set(true);
        true
    }
}

/// Notes the time of a click, the wheel or a move of the mouse anywhere in the window. Keys: `lock_start`.
pub(crate) fn input_watch(cx: &App) -> Option<impl IntoElement + use<>> {
    cx.try_global::<Hub>().map(|h| watch(h.last_input.clone()))
}

/// An input anywhere, whether or not it still counts as one.
fn noted(last: &Input, cx: &mut App) {
    if locked() || last.note(cx.background_executor().now(), SystemTime::now()) {
        return;
    }
    // It doesn't reach what the card is about to replace.
    cx.stop_propagation();
    if let Some(ws) = cx.try_global::<Hub>().and_then(|h| h.ws.upgrade()) {
        ws.update(cx, |ws, cx| ws.lock_auto(Why::Sleep, cx));
    }
}

fn watch(last: Rc<Input>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_: Bounds<Pixels>, (), window, _| {
            let l = last.clone();
            window.on_mouse_event(move |_: &gpui::MouseDownEvent, _, _, cx| noted(&l, cx));
            let l = last.clone();
            window.on_mouse_event(move |_: &gpui::MouseMoveEvent, _, _, cx| noted(&l, cx));
            window.on_mouse_event(move |_: &gpui::ScrollEvent, _, _, cx| noted(&last, cx));
        },
    )
    .absolute()
    .size_0()
}

/// While it is locked: what a window with a root of its own draws instead of its content.
pub(crate) fn cover(cx: &App) -> Option<gpui::AnyElement> {
    locked().then(|| {
        let card = cx.try_global::<Hub>().and_then(|h| h.ws.upgrade());
        div()
            .size_full()
            .bg(c(color::APP))
            .children(card)
            .into_any_element()
    })
}

thread_local! {
    /// For the few places without the workspace at hand. The interface has one thread.
    static LOCKED: Cell<bool> = const { Cell::new(false) };
    /// How often it locked in this run.
    static LOCKS: Cell<u64> = const { Cell::new(0) };
}

/// For a question that is asked outside our windows (`system_dialog`): whether MyXterm is and was unlocked since.
#[derive(Clone, Copy)]
pub(crate) struct Since(u64);

pub(crate) fn since() -> Since {
    Since(LOCKS.get())
}

impl Since {
    pub(crate) fn unlocked(self) -> bool {
        !locked() && self.0 == LOCKS.get()
    }
}

/// The answer to such a question was thrown away: said when it is unlocked.
pub(crate) fn say_dropped(cx: &mut App) {
    if let Some(ws) = cx.try_global::<Hub>().and_then(|h| h.ws.upgrade()) {
        ws.update(cx, |ws, cx| {
            ws.lock.dropped = true;
            ws.lock_say_dropped(cx);
        });
    }
}

/// "Lock MyXterm" from anywhere: the menu and the key work in every window, also in one whose root isn't the
/// workspace's, and without a window in front.
pub(crate) fn lock_app(cx: &mut App) {
    // The action is dispatched while its window is being updated.
    cx.defer(|cx| {
        let Some(ws) = cx.try_global::<Hub>().and_then(|h| h.ws.upgrade()) else {
            return;
        };
        let main = ws.read(cx).main;
        let front = cx.active_window().unwrap_or(main);
        let lock = |w: AnyWindowHandle, cx: &mut App| {
            w.update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| ws.lock_now(window, cx))
            })
        };
        let _ = lock(front, cx).or_else(|_| lock(main, cx));
    });
}

/// Whether the windows are locked.
pub(crate) fn locked() -> bool {
    LOCKED.get()
}

/// For the tests of windows that aren't the workspace's.
#[cfg(test)]
pub(crate) fn set_locked_for_test(on: bool) {
    LOCKED.set(on);
    LOCKS.set(LOCKS.get() + u64::from(on));
}

/// The ways to what the windows show that don't begin in one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WayIn {
    /// What this start was asked for (`--session`, `--workspace`, a folder), or the tabs of the last run.
    Start,
    /// Another start of MyXterm hands something over (`handover`).
    HandedOver,
    /// An `ssh://` or `telnet://` link that another program opened (`link_card`).
    Link,
    /// The system-wide key of the drop-down terminal, or `--drop-terminal`.
    DropKey,
    /// A click on a notification.
    Notification,
    /// The icon in the menu bar or the tray. It has no name of a session: show, hide, lock, quit.
    Tray,
    /// Quit, from a menu, the Dock, the tray or a window's close button.
    Quit,
}

/// What such a way may do now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) enum Pass {
    Go,
    /// Kept until it is unlocked: `lock_later`.
    Later,
    /// Not done. For what the user pressed the card is brought in view.
    No,
}

impl WayIn {
    #[cfg(test)]
    pub(crate) const ALL: [WayIn; 7] = [
        WayIn::Start,
        WayIn::HandedOver,
        WayIn::Link,
        WayIn::DropKey,
        WayIn::Notification,
        WayIn::Tray,
        WayIn::Quit,
    ];

    fn while_locked(self) -> Pass {
        match self {
            WayIn::Start | WayIn::HandedOver | WayIn::Link => Pass::Later,
            WayIn::DropKey | WayIn::Notification | WayIn::Quit => Pass::No,
            // The windows it shows are the card.
            WayIn::Tray => Pass::Go,
        }
    }
}

/// How much from outside waits at most.
const LATER_MAX: usize = 32;
type Later = Box<dyn FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

/// What only the operating system can do. Tests have one of their own: none ever asks the person at the computer.
pub(super) trait System: Send + Sync {
    /// Waits for a service.
    fn way(&self) -> Result<Way, NoWay>;
    /// Waits for a person.
    fn ask(&self, way: Way, reason: &str, window: Option<isize>) -> Answer;
    fn idle(&self) -> Option<Duration>;
    /// Whether the system shows its own old pictures of our windows, or none (`myxterm-window-picture`).
    fn pictures(&self, hide: bool, cx: &mut gpui::AsyncApp);
    /// Whether a shell with administrator rights is open in its own program (Windows), which this lock can't reach. Looks
    /// through the processes.
    fn admin_window(&self) -> bool;
}

#[cfg(not(test))]
struct Here;

#[cfg(not(test))]
impl System for Here {
    fn way(&self) -> Result<Way, NoWay> {
        myxterm_os_unlock::way()
    }
    fn ask(&self, way: Way, reason: &str, window: Option<isize>) -> Answer {
        myxterm_os_unlock::ask(way, reason, window)
    }
    fn idle(&self) -> Option<Duration> {
        myxterm_os_unlock::idle()
    }
    fn pictures(&self, hide: bool, cx: &mut gpui::AsyncApp) {
        for w in cx.update(|cx| cx.windows()) {
            let of = w.update(cx, |_, window, _| myxterm_window_picture::of(window));
            // Between two updates: the window may draw in here.
            if let Ok(Some(of)) = of {
                myxterm_window_picture::conceal(of, hide);
            }
        }
    }
    fn admin_window(&self) -> bool {
        crate::admin_launch::program_path()
            .is_some_and(|p| myxterm_elevation::running::may_be_running(&p))
    }
}

/// Asks nobody; says that it could, or not.
#[cfg(test)]
struct Nobody(Result<Way, NoWay>);

#[cfg(test)]
impl System for Nobody {
    fn way(&self) -> Result<Way, NoWay> {
        self.0.clone()
    }
    fn ask(&self, _: Way, _: &str, _: Option<isize>) -> Answer {
        Answer::No
    }
    fn idle(&self) -> Option<Duration> {
        None
    }
    fn pictures(&self, _: bool, _: &mut gpui::AsyncApp) {}
    fn admin_window(&self) -> bool {
        false
    }
}

/// The card's button the keyboard is on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    Unlock,
    Quit,
}

pub(super) struct Locking {
    core: AppLock,
    /// As chosen; what counts with a policy is [`Workspace::lock_minutes`].
    pub(super) minutes: u16,
    system: Arc<dyn System>,
    /// How the system can be asked, once it was looked up.
    way: Option<Result<Way, NoWay>>,
    /// The person unlocked something this way on this computer, now or in an earlier run ([`kept`]).
    proven: Option<Way>,
    /// The system refused in a way that never worked here: perhaps it can't. A question that was only closed says nothing.
    doubtful: bool,
    /// What the next start reads. `None`: no data folder (a demo).
    marker: Option<Marker>,
    held: Option<Held>,
    /// What waits until it is unlocked.
    later: Vec<Later>,
    /// The tabs this start is to open are among it: the file of the last tabs stays as it is until then.
    pub(super) start_waits: bool,
    /// A file dialog's answer was thrown away.
    dropped: bool,
    /// The administrator shell's program runs.
    admin_open: bool,
    /// The system is being asked or looked at for the setting or before the first lock.
    busy: bool,
    /// Under the row in Settings: why it can't be turned on.
    trouble: Option<String>,
    last_input: Rc<Input>,
    timer: Option<Task<()>>,
    focus: FocusHandle,
    /// What had the keyboard in each window.
    before: Vec<(AnyWindowHandle, FocusHandle)>,
    stop: Stop,
    /// Quit was pressed once: what the second press ends, as the card says it.
    quit_armed: Option<String>,
    /// When Enter or Space came last, and whether a key was let go since.
    pressed: Option<(Instant, crate::held_key::Again)>,
}

impl Locking {
    /// `data`: the data folder; `None` for a demo.
    pub(super) fn new(saved: u16, proven: &str, data: Option<PathBuf>, cx: &App) -> Locking {
        use myxterm_paths::places::{APP_LOCK, APP_LOCK_HELD};
        let now = cx.background_executor().now();
        #[cfg(not(test))]
        let system: Arc<dyn System> = Arc::new(Here);
        #[cfg(test)]
        let system: Arc<dyn System> = Arc::new(Nobody(Err(NoWay::NotHere)));
        Locking {
            // The time starts when it is known that the system can be asked (`lock_start`).
            core: AppLock::new(0, now),
            minutes: saved,
            system,
            way: None,
            proven: Way::ALL.into_iter().find(|w| kept(*w) == proven),
            doubtful: false,
            marker: data.map(|d| Marker::new(d, APP_LOCK, APP_LOCK_HELD)),
            held: None,
            later: Vec::new(),
            start_waits: false,
            dropped: false,
            admin_open: false,
            busy: false,
            trouble: None,
            last_input: Rc::new(Input::new(now)),
            timer: None,
            focus: cx.focus_handle(),
            before: Vec::new(),
            stop: Stop::Unlock,
            quit_armed: None,
            pressed: None,
        }
    }

    pub(super) fn proven_word(&self) -> String {
        self.proven.map(kept).unwrap_or_default()
    }

    /// The person can unlock it, as far as anybody can know.
    fn sure(&self) -> bool {
        matches!(&self.way, Some(Ok(w)) if w.sure() || self.proven == Some(*w))
    }
}

/// A way that worked, as the settings keep it: with the computer, because the data folder may be carried to another one.
fn kept(way: Way) -> String {
    let computer = gethostname::gethostname();
    format!("{} {}", way.word(), computer.to_string_lossy())
}

/// Runs `work`, which may wait for a person, off the interface's thread and off the pool of the background tasks.
fn apart<T: Send + 'static, W: FnOnce() -> T + Send + 'static>(
    cx: &App,
    work: W,
) -> impl Future<Output = Option<T>> + use<T, W> {
    let (tx, rx) = futures::channel::oneshot::channel();
    let run = move || {
        let _ = tx.send(work());
    };
    if cfg!(test) {
        cx.background_spawn(async move { run() }).detach();
    } else {
        let _ = std::thread::Builder::new()
            .name("app-lock".into()) // l10n: not-ui a thread
            .spawn(run);
    }
    async move { rx.await.ok() }
}

/// The window's native handle, for the system's window to belong to.
fn native(window: &Window) -> Option<isize> {
    #[cfg(windows)]
    if let Ok(h) = raw_window_handle::HasWindowHandle::window_handle(window)
        && let raw_window_handle::RawWindowHandle::Win32(h) = h.as_raw()
    {
        return Some(h.hwnd.get());
    }
    let _ = window;
    None
}

fn no_way_text(e: &NoWay) -> String {
    match e {
        NoWay::NoPassword => tr!("Your account on this computer has no password, so there would be no way to unlock.").into(),
        NoWay::NoPolkit => tr!("This system has no polkit, so MyXterm can't ask who you are.").into(),
        NoWay::NoAction => tr!("This copy of MyXterm wasn't installed from a .deb or .rpm package, so the system doesn't know how to ask for your password for it.").into(),
        NoWay::NoQuestion => tr!("This system would unlock MyXterm without asking for a password: MyXterm runs as root, or an administrator set it so. Then the lock would keep nobody out.").into(),
        NoWay::NotHere => tr!("This system offers no way to ask who you are.").into(),
        NoWay::Failed(e) => tr!("The system can't ask who you are: {e}.", e = e),
    }
}

fn cant_lock(e: &NoWay) -> String {
    tr!(
        "MyXterm can't lock its windows after a time without input. {why}",
        why = no_way_text(e)
    )
}

/// It was switched on, and now this system can't ask.
fn way_lost(e: &NoWay) -> String {
    tr!(
        "MyXterm locks after a time without input, but could not be unlocked any more: only quitting would be left. {why} Turn the lock off in Settings, or repair that.",
        why = no_way_text(e)
    )
}

/// How the person will unlock, for the row in Settings.
fn way_text(w: Way) -> &'static str {
    match w {
        Way::MacOwner => tr!("Unlock with Touch ID, Apple Watch or your account's password."),
        Way::WindowsHello => tr!("Unlock with Windows Hello."),
        Way::WindowsPassword => tr!("Unlock with the password of your Windows account."),
        Way::Polkit => tr!("Unlock with the password of your account."),
    }
}

/// The sentence in the system's window. macOS puts "MyXterm is trying to" before it.
fn reason() -> &'static str {
    if crate::platform::IS_MAC {
        tr!(
            ctx = "macOS shows it after: MyXterm is trying to",
            "unlock its windows"
        )
    } else {
        tr!("Unlock MyXterm")
    }
}

fn choice_label(minutes: u16) -> gpui::SharedString {
    match minutes {
        0 => tr!(ctx = "app lock", "Never").into(),
        60 => tr!(ctx = "app lock", "1 h").into(),
        m => tr!(ctx = "app lock", "{m} min", m = m).into(),
    }
}

impl Workspace {
    pub(super) fn is_locked(&self) -> bool {
        self.lock.core.locked()
    }

    fn lock_forced() -> bool {
        settings_page::Policy::current().lock_of(SETTING).is_some()
    }

    /// The minutes that count, a policy included.
    fn lock_minutes(&self) -> u16 {
        minutes(self.lock.minutes, Self::lock_forced())
    }

    /// The one check for what comes from outside the windows. A new way in belongs in [`WayIn`] and calls this first; the
    /// test `every_way_in_passes_the_lock` lists where the system calls us.
    pub(super) fn way_in(&mut self, way: WayIn, cx: &mut Context<Self>) -> Pass {
        if !self.is_locked() {
            return Pass::Go;
        }
        if matches!(way, WayIn::Link | WayIn::DropKey | WayIn::Notification) {
            self.lock_in_view(cx);
        }
        way.while_locked()
    }

    /// How long nobody has used MyXterm's keyboard or mouse; `None`: not in this run.
    pub(super) fn unused_for(&self, cx: &App) -> Option<Duration> {
        let last = &self.lock.last_input;
        let now = cx.background_executor().now();
        (last.used.get()).then(|| now.saturating_duration_since(last.at.get()))
    }

    /// The user pressed something of MyXterm's outside its windows: the main one comes to the front with the card.
    fn lock_in_view(&mut self, cx: &mut Context<Self>) {
        if self.tray_hidden() {
            self.tray_show(true, cx);
            return;
        }
        self.in_main(cx, |_, window, cx| {
            cx.activate(true);
            window.activate_window();
        });
    }

    /// For [`Pass::Later`].
    pub(super) fn lock_later(
        &mut self,
        work: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) {
        if self.lock.later.len() < LATER_MAX {
            self.lock.later.push(Box::new(work));
        } else {
            eprintln!("myxterm: too much waits for the lock; a request was dropped"); // l10n: not-ui stderr log
        }
    }

    fn lock_say_dropped(&mut self, cx: &mut Context<Self>) {
        if self.lock.dropped && !self.is_locked() {
            self.lock.dropped = false;
            self.info = Some(
                tr!("A file dialog was open when MyXterm locked. What was chosen there was not used.")
                    .into(),
            );
            cx.notify();
        }
    }

    /// Before the first tab. From here on keys go through here, and the time without input counts if it is switched on.
    pub(super) fn lock_start(&mut self, cx: &mut Context<Self>) {
        let last = self.lock.last_input.clone();
        cx.set_global(Hub {
            ws: cx.weak_entity(),
            last_input: last.clone(),
        });
        let ws = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |ev, window, cx| {
            if !locked() {
                noted(&last, cx);
                return;
            }
            // Nothing else sees it: no command runs, nothing is typed or sent.
            cx.stop_propagation();
            let _ = ws.update(cx, |ws, cx| {
                ws.lock_key(ev.keystroke.key.as_str(), window, cx)
            });
        });
        // Both: a system may tell only one of them in time.
        let ws = cx.weak_entity();
        let slept = cx.on_system_sleep(move |cx| {
            let _ = ws.update(cx, |ws, cx| ws.lock_auto(Why::Sleep, cx));
        });
        let ws = cx.weak_entity();
        let woke = cx.on_system_wake(move |cx| {
            let _ = ws.update(cx, |ws, cx| ws.lock_auto(Why::Sleep, cx));
        });
        self._subs.extend([keys, slept, woke]);
        let on = match (self.lock.minutes, self.lock_minutes()) {
            (0, 0) => On::Off,
            (0, _) => On::Policy,
            _ => On::Chosen,
        };
        if (self.lock.marker.as_ref()).is_some_and(|m| m.begins_locked(on)) {
            self.lock_with(Why::Start, cx);
        }
        if on == On::Off {
            return;
        }
        self.lock_follow(cx);
        self.lock_look(
            |ws, _| {
                if let Some(Err(e)) = &ws.lock.way {
                    ws.banner = Some(match ws.lock_only_policy() {
                        true => cant_lock(e),
                        false => way_lost(e),
                    });
                }
            },
            cx,
        );
    }

    /// Nobody chose it here, and so nobody tried whether this system can ask.
    fn lock_only_policy(&self) -> bool {
        self.lock.minutes == 0
    }

    /// The time is over, or the computer slept: it locks, also if the system could not be asked any more. The card says so
    /// then and leaves Quit. Only where a policy alone wants the lock, on a computer that never could ask, it can't.
    fn lock_auto(&mut self, why: Why, cx: &mut Context<Self>) {
        if self.lock_minutes() == 0 {
            return;
        }
        if !self.lock_only_policy() || !matches!(self.lock.way, Some(Err(_))) {
            self.lock_with(why, cx);
            return;
        }
        self.lock_look(
            move |ws, cx| match &ws.lock.way {
                Some(Err(e)) => ws.banner = Some(cant_lock(e)),
                _ => ws.lock_with(why, cx),
            },
            cx,
        );
    }

    /// Looks up how the system can be asked, then `then`.
    fn lock_look(
        &mut self,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let system = self.lock.system.clone();
        let way = apart(cx, move || system.way());
        cx.spawn(async move |this, cx| {
            let way = way.await;
            let _ = this.update(cx, |ws, cx| {
                if way.is_some() {
                    ws.lock.way = way;
                }
                then(ws, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// For the row in Settings.
    pub(super) fn lock_page_init(&mut self, cx: &mut Context<Self>) {
        self.lock.trouble = None;
        self.lock_look(|_, _| {}, cx);
    }

    /// Lets the time without input count as chosen.
    fn lock_follow(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.lock.last_input.set(now);
        let m = self.lock_minutes();
        self.lock.core.set_minutes(m, now);
        let limit = (m > 0).then(|| Duration::from_secs(u64::from(m) * 60));
        self.lock.last_input.limit.set(limit);
        self.lock_arm(cx);
    }

    /// One timer up to the moment the time is over.
    fn lock_arm(&mut self, cx: &mut Context<Self>) {
        self.lock.core.input(self.lock.last_input.at.get());
        self.lock.timer = match self.lock.core.idle(cx.background_executor().now()) {
            Idle::Never => None,
            Idle::In(left) => Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(left).await;
                let _ = this.update(cx, |ws, cx| ws.lock_arm(cx));
            })),
            Idle::Over => {
                self.lock_idle(cx);
                None
            }
        };
    }

    /// The time without input is over.
    fn lock_idle(&mut self, cx: &mut Context<Self>) {
        let limit = Duration::from_secs(u64::from(self.lock_minutes()) * 60);
        // A web page has the keyboard for itself: what is typed there only the system knows.
        if self.web_page_in_front(cx)
            && let Some(idle) = self.lock.system.idle()
            && idle < limit
            && let Some(at) = cx.background_executor().now().checked_sub(idle)
        {
            self.lock.last_input.set(at);
            let ws = cx.weak_entity();
            App::defer(cx, move |cx| {
                let _ = ws.update(cx, |ws, cx| ws.lock_arm(cx));
            });
            return;
        }
        self.lock_auto(Why::Idle, cx);
    }

    fn web_page_in_front(&self, cx: &App) -> bool {
        cx.active_window().is_some()
            && (0..self.strips.len())
                .any(|s| matches!(self.tabs.get(self.active_of(s)), Some(Tab::Web(_))))
    }

    /// "Lock MyXterm". Never without a way to unlock; where only trying shows that there is one, it is tried first.
    pub(super) fn lock_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.lock_checked(
            window,
            |ws, checked, cx| match checked {
                Ok(()) => ws.lock_with(Why::Hand, cx),
                Err(why) => ws.banner = Some(tr!("MyXterm wasn't locked. {why}", why = why)),
            },
            cx,
        );
    }

    /// Whether the person will be able to unlock, then `then`.
    fn lock_checked(
        &mut self,
        window: &Window,
        then: impl FnOnce(&mut Self, Result<(), String>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.is_locked() || std::mem::replace(&mut self.lock.busy, true) {
            return;
        }
        let (system, proven, window) = (self.lock.system.clone(), self.lock.proven, native(window));
        let reason = reason();
        let asked = apart(cx, move || {
            let way = system.way();
            let answer = match &way {
                Ok(w) if !w.sure() && proven != Some(*w) => Some(system.ask(*w, reason, window)),
                _ => None,
            };
            (way, answer)
        });
        cx.spawn(async move |this, cx| {
            let got = asked.await;
            let _ = this.update(cx, |ws, cx| {
                ws.lock.busy = false;
                let checked = match got {
                    None => Err(String::new()),
                    Some((Err(e), _)) => {
                        let why = no_way_text(&e);
                        ws.lock.way = Some(Err(e));
                        Err(why)
                    }
                    Some((Ok(way), answer)) => {
                        ws.lock.way = Some(Ok(way));
                        match answer {
                            None => Ok(()),
                            Some(Answer::Yes) => {
                                ws.lock_proved(Some(way));
                                Ok(())
                            }
                            Some(Answer::No | Answer::Cancelled) => Err(tr!("The first time, the system has to say that it can unlock MyXterm for you.").into()),
                            Some(Answer::NoWay(_)) => Err(tr!("The system has no window to ask for your password.").into()),
                            Some(Answer::Failed(e)) => Err(tr!("The system couldn't ask: {e}.", e = e)),
                        }
                    }
                };
                then(ws, checked, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// What ends, or is let go, when MyXterm locks, also at a start that begins locked. A new poller, and whatever could use
    /// the person's keys or passwords without them, belongs here.
    fn ends_with_the_lock(&mut self, cx: &mut Context<Self>) {
        // SSH-017: a server gets nothing from the forwarded agent meanwhile.
        myxterm_sshterm::agent_use::set_locked(true);
        for t in &self.tabs {
            // Not from inside an update of the desktop itself.
            match t {
                Tab::Rdp(v) => {
                    let v = v.downgrade();
                    cx.defer(move |cx| {
                        let _ = v.update(cx, |v, cx| v.let_go_for_lock(cx));
                    });
                }
                Tab::Vnc(v) => {
                    let v = v.downgrade();
                    cx.defer(move |cx| {
                        let _ = v.update(cx, |v, cx| v.let_go_for_lock(cx));
                    });
                }
                _ => {}
            }
        }
        // Nobody sees figures now: no host is asked for them (MON-001, MON-002). The next picture after it goes on.
        self.hide_monitor(cx);
        self.hide_board(cx);
    }

    fn lock_with(&mut self, why: Why, cx: &mut Context<Self>) {
        if !self.lock.core.lock(why) {
            return;
        }
        LOCKED.set(true);
        LOCKS.set(LOCKS.get() + 1);
        self.lock.held = self.lock.marker.as_ref().and_then(Marker::lock);
        self.lock.timer = None;
        self.lock.doubtful = false;
        self.lock.stop = Stop::Unlock;
        self.lock.quit_armed = None;
        self.menu = None;
        // A row of Settings that waits for a key would take the next one, from behind the card.
        self.keys_stop(cx);
        self.drop_listen_stop(cx);
        self.ends_with_the_lock(cx);
        self.lock_look_admin(cx);
        self.forget_notifications(cx);
        self.sync_windows(cx);
        cx.notify();
        let ws = cx.weak_entity();
        // Every window at once, also one that isn't the one in use: after this update, which may run inside one's own.
        cx.defer(move |cx| {
            let mut before = Vec::new();
            let Ok(focus) = ws.read_with(cx, |ws, _| ws.lock.focus.clone()) else {
                return;
            };
            for h in cx.windows() {
                let _ = h.update(cx, |_, window, cx| {
                    before.extend(window.focused(cx).map(|f| (h, f)));
                    cx.stop_active_drag(window);
                    window.focus(&focus, cx);
                    window.refresh();
                });
            }
            crate::rdp_view::monitor_titles(cx);
            let _ = ws.update(cx, |ws, _| ws.lock.before = before);
        });
        self.lock_pictures(cx);
    }

    /// After this update, when the windows know what they show.
    fn lock_pictures(&self, cx: &mut Context<Self>) {
        let system = self.lock.system.clone();
        cx.spawn(async move |_, cx| system.pictures(locked(), cx))
            .detach();
    }

    /// Whether the card has to say that an administrator's window isn't covered.
    fn lock_look_admin(&mut self, cx: &mut Context<Self>) {
        self.lock.admin_open = false;
        if !cfg!(any(windows, test)) {
            return;
        }
        let system = self.lock.system.clone();
        let found = apart(cx, move || system.admin_window());
        cx.spawn(async move |this, cx| {
            let found = found.await.unwrap_or(false);
            let _ = this.update(cx, |ws, cx| {
                ws.lock.admin_open = found;
                cx.notify();
            });
        })
        .detach();
    }

    /// The person wants in: the system asks.
    fn lock_ask(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(asked) = self.lock.core.ask() else {
            return;
        };
        self.lock.quit_armed = None;
        let (system, window, reason) = (self.lock.system.clone(), native(window), reason());
        let answer = apart(cx, move || {
            let way = system.way();
            let answer = match &way {
                Ok(w) => system.ask(*w, reason, window),
                Err(e) => Answer::NoWay(format!("{e:?}")),
            };
            (way, answer)
        });
        cx.spawn(async move |this, cx| {
            let (way, answer) = match answer.await {
                Some((way, answer)) => (Some(way), answer),
                None => (None, Answer::Failed(String::new())),
            };
            let _ = this.update(cx, |ws, cx| {
                let now = cx.background_executor().now();
                let used = way.as_ref().and_then(|w| w.as_ref().ok().copied());
                // An account with a PIN only has no password that could be right, once Windows Hello is gone.
                // Closing the question is no proof of that: a passer-by would get to Quit with it.
                match answer {
                    Answer::Cancelled => {}
                    Answer::No => {
                        ws.lock.doubtful =
                            used.is_some_and(|w| !w.sure() && ws.lock.proven != Some(w));
                    }
                    _ => ws.lock.doubtful = false,
                }
                if way.is_some() {
                    ws.lock.way = way;
                }
                if ws.lock.core.answered(asked, answer, now) {
                    ws.lock_proved(used);
                    ws.lock_opened(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The system said yes. The next start knows it, too.
    fn lock_proved(&mut self, way: Option<Way>) {
        if way.is_some() && self.lock.proven != way {
            self.lock.proven = way;
            self.save_settings();
        }
    }

    fn lock_opened(&mut self, cx: &mut Context<Self>) {
        LOCKED.set(false);
        myxterm_sshterm::agent_use::set_locked(false);
        if let Some(m) = &self.lock.marker {
            m.open(self.lock.held.take());
        }
        self.lock_follow(cx);
        self.sync_windows(cx);
        self.lock_say_dropped(cx);
        let before = std::mem::take(&mut self.lock.before);
        cx.defer(move |cx| {
            for (h, focus) in before {
                let _ = h.update(cx, |_, window, cx| window.focus(&focus, cx));
            }
            crate::rdp_view::monitor_titles(cx);
            cx.refresh_windows();
        });
        self.lock_pictures(cx);
        for work in std::mem::take(&mut self.lock.later) {
            self.in_main(cx, work);
        }
    }

    /// The only keys there are while it is locked.
    fn lock_key(&mut self, key: &str, window: &Window, cx: &mut Context<Self>) {
        match key {
            "tab" if self.lock_can_quit() => {
                self.lock.stop = match self.lock.stop {
                    Stop::Unlock => Stop::Quit,
                    Stop::Quit => Stop::Unlock,
                };
                cx.notify();
            }
            "enter" | "space" => {
                let again = self.lock_key_again(cx);
                match self.lock.stop {
                    // The key that armed it and is still down doesn't answer.
                    Stop::Quit if again && self.lock.quit_armed.is_some() => {}
                    Stop::Quit if self.lock_can_quit() => self.lock_quit(cx),
                    _ => self.lock_ask(window, cx),
                }
            }
            _ => {}
        }
    }

    /// Whether Enter or Space may only be repeating. Nobody says so here, and X11 reports even the key-ups of a held key:
    /// a press of its own comes after a release and after a moment without one.
    fn lock_key_again(&mut self, cx: &mut Context<Self>) -> bool {
        let now = cx.background_executor().now();
        let Some((last, key)) = &mut self.lock.pressed else {
            self.lock.pressed = Some((now, crate::held_key::Again::new(now)));
            return false;
        };
        let soon = now.saturating_duration_since(*last) < crate::held_key::SAME_PRESS;
        *last = now;
        !key.pressed(now) || soon
    }

    /// Only without another way out: otherwise a passer-by could end the connections with a click. Locked since the start
    /// there are none.
    fn lock_can_quit(&self) -> bool {
        self.lock.doubtful
            || self.lock_since_start()
            || matches!(self.lock.core.said(), Some(Said::NoWay(_)))
    }

    /// Servers of MyXterm go on while it is locked, and the mark in the status bar is covered: how many and what kinds,
    /// no address and no name.
    pub(super) fn lock_servers(&self, cx: &App) -> Option<String> {
        let kinds = self.nettools_page()?.read(cx).serving_kinds(cx);
        let list = kinds.join(", ");
        (!kinds.is_empty()).then(|| {
            trn!(
                safety,
                n = kinds.len(),
                one = "{n} server of MyXterm is running: {kinds}.",
                other = "{n} servers of MyXterm are running: {kinds}.",
                kinds = list
            )
        })
    }

    fn lock_since_start(&self) -> bool {
        self.lock.core.why() == Some(Why::Start)
    }

    fn lock_quit(&mut self, cx: &mut Context<Self>) {
        if !self.lock_can_quit() {
            return;
        }
        if self.lock.quit_armed.is_some() || self.lock_since_start() {
            App::defer(cx, quit_app);
        } else {
            self.lock.quit_armed = Some(self.quit_loses(cx).phrase());
        }
        cx.notify();
    }

    /// A choice in Settings. It is kept only when the person can unlock.
    pub(super) fn lock_choose(&mut self, m: u16, window: &mut Window, cx: &mut Context<Self>) {
        self.lock.trouble = None;
        if m == 0 || self.lock_minutes() > 0 && self.lock.sure() {
            self.lock_choice(m, cx);
            return;
        }
        self.lock_checked(
            window,
            move |ws, checked, cx| match checked {
                Ok(()) => ws.lock_choice(m, cx),
                Err(why) => ws.lock.trouble = Some(why),
            },
            cx,
        );
    }

    fn lock_choice(&mut self, m: u16, cx: &mut Context<Self>) {
        self.lock.minutes = m;
        self.save_settings();
        self.lock_mark_open();
        self.lock_follow(cx);
        cx.notify();
    }

    /// The setting changed, by somebody who is in: the next start knows it.
    fn lock_mark_open(&self) {
        if let Some(m) = self.lock.marker.as_ref().filter(|_| !self.is_locked()) {
            m.open(None);
        }
    }

    pub(super) fn lock_reset(&mut self, m: u16, cx: &mut Context<Self>) {
        self.lock.minutes = m;
        self.lock.trouble = None;
        self.lock_mark_open();
        self.lock_follow(cx);
    }

    pub(super) fn lock_control(&self, enabled: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        let on = self.lock_minutes();
        // A time from a file, or a policy's, that is no choice of its own.
        let at = CHOICES.iter().position(|m| *m == on).unwrap_or(0);
        let can = !matches!(self.lock.way, Some(Err(_)));
        let labels = CHOICES.iter().map(|m| choice_label(*m)).collect();
        let note = |id: &'static str, text: String, tone: u32| {
            div()
                .debug_selector(move || id.into())
                .max_w(px(360.0))
                .px_1()
                .text_size(px(size::CAPTION))
                .text_color(c(tone))
                .child(text)
        };
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .child(self.segments_with(
                "set-app-lock",
                labels,
                at,
                enabled && can && !self.lock.busy,
                cx,
                |ws, i, window, cx| ws.lock_choose(CHOICES[i], window, cx),
            ))
            .children(match (&self.lock.trouble, &self.lock.way) {
                (Some(t), _) => Some(note("app-lock-trouble", t.clone(), color::ERROR)),
                (None, Some(Err(e))) => Some(note(
                    "app-lock-no-way",
                    no_way_text(e),
                    color::TEXT_SECONDARY,
                )),
                (None, Some(Ok(w))) => Some(note(
                    "app-lock-way",
                    way_text(*w).into(),
                    color::TEXT_SECONDARY,
                )),
                (None, None) => None,
            })
            .into_any_element()
    }

    /// [`input_watch`] for a window of the workspace.
    pub(super) fn input_watch(&self) -> impl IntoElement + use<> {
        watch(self.lock.last_input.clone())
    }

    /// All a window shows while it is locked. Nothing here says what is behind it.
    pub(super) fn lock_card(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if !self.lock.focus.is_focused(window) {
            window.focus(&self.lock.focus.clone(), cx);
        }
        let asking = self.lock.core.asking();
        let loses = self.lock.quit_armed.as_ref().filter(|l| !l.is_empty());
        let said: Option<(String, bool)> = match self.lock.core.said() {
            _ if let Some(l) = loses => {
                Some((tr!(safety, "Quitting ends or loses: {list}.", list = l), true))
            }
            _ if self.lock.doubtful && !asking => Some((
                tr!("Not unlocked. Try again. If this computer can't unlock MyXterm any more, quit: that ends every connection.").into(),
                false,
            )),
            Some(Said::Refused) => Some((tr!("Not unlocked. Try again.").into(), false)),
            Some(Said::NoWay(_)) => {
                let text = tr!("The system can't ask who you are any more, so MyXterm can't be unlocked. Try again, or quit: that ends every connection.");
                let why = match &self.lock.way {
                    Some(Err(e)) => no_way_text(e),
                    _ => String::new(),
                };
                Some((format!("{text} {why}").trim_end().to_owned(), true))
            }
            Some(Said::Failed(e)) if e.is_empty() => {
                Some((tr!("The system couldn't ask. Try again.").into(), true))
            }
            Some(Said::Failed(e)) => Some((tr!("The system couldn't ask: {e}.", e = e), true)),
            None if asking => Some((tr!("Waiting for the system\u{2026}").into(), false)),
            None => None,
        };
        let quit = self.lock_can_quit().then(|| {
            let label = match &self.lock.quit_armed {
                None => tr!(ctx = "app lock", "Quit MyXterm"),
                Some(_) => tr!("Quit and end every connection"),
            };
            Self::button_kind("app-lock-quit", "", label, ButtonKind::Danger)
                .debug_selector(|| "app-lock-quit".into())
                .when(self.lock.stop == Stop::Quit, |d| {
                    d.shadow(theme::focus_ring_inside())
                })
                .on_click(cx.listener(|ws, _, _, cx| ws.lock_quit(cx)))
        });
        #[cfg(feature = "agents")]
        if window.window_handle() == self.main {
            self.agents_observe(true, window, cx);
        }
        let edges = self.csd_resize_edges(self.strips[self.strip_in(window)].win, window);
        // Where the window has no title bar of the system: it can still be moved, made small or large. Its close button
        // refuses, as everywhere.
        let bar = Self::window_drag_area(
            div()
                .id("app-lock-bar")
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(size::COMMAND_BAR))
                .px_2()
                .flex()
                .items_center()
                .justify_end(),
            cx,
        )
        .when(Self::csd(window), |d| {
            d.child(self.caption_controls(window, cx))
        });
        div()
            .id("app-lock")
            .debug_selector(|| "app-lock".into())
            .track_focus(&self.lock.focus)
            .key_context("AppLock") // l10n: not-ui key context
            .capture_key_up(cx.listener(|ws, _, _, _| {
                if let Some((_, key)) = &mut ws.lock.pressed {
                    key.released();
                }
            }))
            .role(Role::Dialog)
            .aria_label(tr!("MyXterm is locked"))
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .p_4()
            .bg(c(color::APP))
            .font_family(theme::UI_FONT)
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .font_features(theme::no_ligatures())
            .child(bar)
            .child(crate::assets::icon("lock", 32.0, color::TEXT_SECONDARY))
            .child(
                div()
                    .text_size(px(18.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr!("MyXterm is locked")),
            )
            .child(
                div()
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(match self.lock_since_start() {
                        true => tr!("It was locked when it ended, or another window of MyXterm is locked."),
                        false => tr!("Connections go on in the background."),
                    }),
            )
            .children(self.lock_servers(cx).map(|text| {
                div()
                    .debug_selector(|| "app-lock-servers".into())
                    .max_w(px(420.0))
                    .text_center()
                    .text_color(c(color::WARN))
                    .child(text)
            }))
            .when(self.lock.admin_open, |d| {
                d.child(
                    div()
                        .debug_selector(|| "app-lock-admin".into())
                        .max_w(px(420.0))
                        .text_center()
                        .text_color(c(color::WARN))
                        .child(tr!("A window with administrator rights is still open. It isn't locked: close it, or lock the computer.")),
                )
            })
            .child(
                Self::button_kind("app-lock-open", "", tr!("Unlock"), ButtonKind::Primary)
                    .debug_selector(|| "app-lock-open".into())
                    .when(asking, |d| d.opacity(0.5))
                    .when(self.lock.stop == Stop::Unlock, |d| {
                        d.shadow(theme::focus_ring_inside())
                    })
                    .on_click(cx.listener(|ws, _, window, cx| ws.lock_ask(window, cx))),
            )
            .children(said.map(|(text, bad)| {
                div()
                    .debug_selector(|| "app-lock-said".into())
                    .max_w(px(420.0))
                    .text_center()
                    .text_color(c(if bad {
                        color::ERROR
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .child(text)
            }))
            .children(quit)
            .children(edges)
            .into_any_element()
    }

    #[cfg(test)]
    pub(super) fn lock_for_picture(&mut self, stuck: bool, cx: &mut Context<Self>) {
        self.lock_with(Why::Hand, cx);
        if stuck && let Some(asked) = self.lock.core.ask() {
            let now = cx.background_executor().now();
            (self.lock.core).answered(asked, Answer::NoWay(String::new()), now);
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn lock_setting_for_picture(&mut self) {
        self.lock.system = Arc::new(Nobody(Ok(Way::MacOwner)));
        self.lock.minutes = 10;
    }
}

#[cfg(test)]
#[path = "app_lock_tests.rs"]
pub(super) mod tests;
