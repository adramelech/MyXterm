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
//! - Idle: one timer up to the moment the time is over, armed again with what is left. Nothing polls, and a key or a
//!   move of the mouse only notes the time.
//!
//! It keeps out somebody who passes by. It is no protection from somebody who can use the account (docs/user/APP_LOCK.md).

use super::*;
use gpui::{AnyWindowHandle, Bounds, FocusHandle, Pixels, Role, Task, canvas};
use myxterm_app_lock::{Answer, AppLock, CHOICES, Idle, Said, Why, minutes};
use myxterm_os_unlock::{NoWay, Way};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The setting's id (settings_page.rs): a policy that locks it turns it on, with a short time.
pub(super) const SETTING: &str = "app_lock";

/// The workspace, whose card also covers the windows that have another root (an RDP desktop on several monitors).
struct Hub {
    ws: gpui::WeakEntity<Workspace>,
    last_input: Rc<Cell<Instant>>,
}
impl gpui::Global for Hub {}

/// Notes the time of a click, the wheel or a move of the mouse anywhere in the window. Keys: `lock_start`.
pub(crate) fn input_watch(cx: &App) -> Option<impl IntoElement + use<>> {
    cx.try_global::<Hub>().map(|h| watch(h.last_input.clone()))
}

fn watch(last: Rc<Cell<Instant>>) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_: Bounds<Pixels>, (), window, _| {
            let l = last.clone();
            window.on_mouse_event(move |_: &gpui::MouseDownEvent, _, _, cx| {
                l.set(cx.background_executor().now())
            });
            let l = last.clone();
            window.on_mouse_event(move |_: &gpui::MouseMoveEvent, _, _, cx| {
                l.set(cx.background_executor().now())
            });
            window.on_mouse_event(move |_: &gpui::ScrollEvent, _, _, cx| {
                last.set(cx.background_executor().now())
            });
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
}

/// Whether the windows are locked.
pub(crate) fn locked() -> bool {
    LOCKED.get()
}

/// For the tests of windows that aren't the workspace's.
#[cfg(test)]
pub(crate) fn set_locked_for_test(on: bool) {
    LOCKED.set(on);
}

/// What only the operating system can do. Tests have one of their own: none ever asks the person at the computer.
pub(super) trait System: Send + Sync {
    /// Waits for a service.
    fn way(&self) -> Result<Way, NoWay>;
    /// Waits for a person.
    fn ask(&self, reason: &str, window: Option<isize>) -> Answer;
    fn idle(&self) -> Option<Duration>;
}

#[cfg(not(test))]
struct Here;

#[cfg(not(test))]
impl System for Here {
    fn way(&self) -> Result<Way, NoWay> {
        myxterm_os_unlock::way()
    }
    fn ask(&self, reason: &str, window: Option<isize>) -> Answer {
        myxterm_os_unlock::ask(reason, window)
    }
    fn idle(&self) -> Option<Duration> {
        myxterm_os_unlock::idle()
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
    fn ask(&self, _: &str, _: Option<isize>) -> Answer {
        Answer::No
    }
    fn idle(&self) -> Option<Duration> {
        None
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
    /// The person unlocked something with it in this run.
    proven: bool,
    /// The system is being asked or looked at for the setting or before the first lock.
    busy: bool,
    /// Under the row in Settings: why it can't be turned on.
    trouble: Option<String>,
    last_input: Rc<Cell<Instant>>,
    timer: Option<Task<()>>,
    focus: FocusHandle,
    /// What had the keyboard in each window.
    before: Vec<(AnyWindowHandle, FocusHandle)>,
    stop: Stop,
    /// Quit was pressed once.
    quit_armed: bool,
}

impl Locking {
    pub(super) fn new(saved: u16, cx: &App) -> Locking {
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
            proven: false,
            busy: false,
            trouble: None,
            last_input: Rc::new(Cell::new(now)),
            timer: None,
            focus: cx.focus_handle(),
            before: Vec::new(),
            stop: Stop::Unlock,
            quit_armed: false,
        }
    }

    /// The person can unlock it, as far as anybody can know.
    fn sure(&self) -> bool {
        matches!(&self.way, Some(Ok(w)) if w.sure() || self.proven)
    }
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

    /// From the first window on: keys go through here, and the time without input counts if it is switched on.
    pub(super) fn lock_start(&mut self, cx: &mut Context<Self>) {
        let last = self.lock.last_input.clone();
        cx.set_global(Hub {
            ws: cx.weak_entity(),
            last_input: last.clone(),
        });
        let ws = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |ev, window, cx| {
            last.set(cx.background_executor().now());
            if !locked() {
                return;
            }
            // Nothing else sees it: no command runs, nothing is typed or sent.
            cx.stop_propagation();
            let _ = ws.update(cx, |ws, cx| {
                ws.lock_key(ev.keystroke.key.as_str(), window, cx)
            });
        });
        let ws = cx.weak_entity();
        let slept = cx.on_system_sleep(move |cx| {
            let _ = ws.update(cx, |ws, cx| {
                if ws.lock.sure() {
                    ws.lock_with(Why::Sleep, cx);
                }
            });
        });
        self._subs.extend([keys, slept]);
        if self.lock_minutes() == 0 {
            return;
        }
        self.lock_look(
            |ws, cx| match &ws.lock.way {
                // It was tried when it was turned on.
                Some(Ok(_)) => ws.lock_follow(cx),
                Some(Err(e)) => ws.banner = Some(cant_lock(e)),
                None => {}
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
                ws.lock.way = way;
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
        self.lock_arm(cx);
    }

    /// One timer up to the moment the time is over.
    fn lock_arm(&mut self, cx: &mut Context<Self>) {
        self.lock.core.input(self.lock.last_input.get());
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
        self.lock_look(
            |ws, cx| match &ws.lock.way {
                Some(Ok(_)) => {
                    // Somebody came back while the system was looked at.
                    ws.lock.core.input(ws.lock.last_input.get());
                    match ws.lock.core.idle(cx.background_executor().now()) {
                        Idle::Over => ws.lock_with(Why::Idle, cx),
                        _ => ws.lock_arm(cx),
                    }
                }
                // Not again until it is chosen again or MyXterm starts anew.
                Some(Err(e)) => ws.banner = Some(cant_lock(e)),
                None => {}
            },
            cx,
        );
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
                Ok(w) if !w.sure() && !proven => Some(system.ask(reason, window)),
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
                                ws.lock.proven = true;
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

    fn lock_with(&mut self, why: Why, cx: &mut Context<Self>) {
        if !self.lock.core.lock(why) {
            return;
        }
        LOCKED.set(true);
        self.lock.timer = None;
        self.lock.stop = Stop::Unlock;
        self.lock.quit_armed = false;
        self.menu = None;
        // A row of Settings that waits for a key would take the next one, from behind the card.
        self.keys_stop(cx);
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
            let _ = ws.update(cx, |ws, _| ws.lock.before = before);
        });
    }

    /// The person wants in: the system asks.
    fn lock_ask(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(asked) = self.lock.core.ask() else {
            return;
        };
        self.lock.quit_armed = false;
        let (system, window, reason) = (self.lock.system.clone(), native(window), reason());
        let answer = apart(cx, move || system.ask(reason, window));
        cx.spawn(async move |this, cx| {
            let answer = answer.await.unwrap_or(Answer::Failed(String::new()));
            let _ = this.update(cx, |ws, cx| {
                let now = cx.background_executor().now();
                if ws.lock.core.answered(asked, answer, now) {
                    ws.lock_opened(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn lock_opened(&mut self, cx: &mut Context<Self>) {
        LOCKED.set(false);
        self.lock.proven = true;
        self.lock_follow(cx);
        self.sync_windows(cx);
        let before = std::mem::take(&mut self.lock.before);
        cx.defer(move |cx| {
            for (h, focus) in before {
                let _ = h.update(cx, |_, window, cx| window.focus(&focus, cx));
            }
            cx.refresh_windows();
        });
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
            "enter" | "space" => match self.lock.stop {
                Stop::Quit if self.lock_can_quit() => self.lock_quit(cx),
                _ => self.lock_ask(window, cx),
            },
            _ => {}
        }
    }

    /// Only without another way out: otherwise a passer-by could end the connections with a click.
    fn lock_can_quit(&self) -> bool {
        matches!(self.lock.core.said(), Some(Said::NoWay(_)))
    }

    fn lock_quit(&mut self, cx: &mut Context<Self>) {
        if !self.lock_can_quit() {
            return;
        }
        if std::mem::replace(&mut self.lock.quit_armed, true) {
            App::defer(cx, quit_app);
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
        self.lock_follow(cx);
        cx.notify();
    }

    pub(super) fn lock_reset(&mut self, m: u16, cx: &mut Context<Self>) {
        self.lock.minutes = m;
        self.lock.trouble = None;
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
        let said: Option<(String, bool)> = match self.lock.core.said() {
            Some(Said::Refused) => Some((tr!("Not unlocked. Try again.").into(), false)),
            Some(Said::NoWay(_)) => Some((
                tr!("The system can't ask who you are any more, so MyXterm can't be unlocked. Try again, or quit: that ends every connection.").into(),
                true,
            )),
            Some(Said::Failed(e)) if e.is_empty() => {
                Some((tr!("The system couldn't ask. Try again.").into(), true))
            }
            Some(Said::Failed(e)) => Some((tr!("The system couldn't ask: {e}.", e = e), true)),
            None if asking => Some((tr!("Waiting for the system\u{2026}").into(), false)),
            None => None,
        };
        let quit = self.lock_can_quit().then(|| {
            let label = match self.lock.quit_armed {
                false => tr!(ctx = "app lock", "Quit MyXterm"),
                true => tr!("Quit and end every connection"),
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
                    .child(tr!("Connections go on in the background.")),
            )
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
mod tests;
