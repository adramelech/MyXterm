//! What a key that stays down may do.
//!
//! - The key that put a command into a terminal may still be down when the terminal gets the keyboard: its repeats must
//!   not run the command or answer the paste card (UI_BATCH_0.1.6_R1 M1, [`HeldKey`]).
//! - A destructive answer needs a new key press, never the repeat of the one that opened or armed it (BUG-241).
//!   [`guard`] on each window's root keeps the repeats of Enter and Space from every button, card, sheet and list, so a
//!   new two-step control is safe without a check of its own. Only what types them gets them: terminals, remote
//!   desktops, text fields (Space), Find (Enter goes on to the next hit), and only where the key went down: the Enter
//!   that closed a sheet doesn't go on in the shell behind it.
//! - A shortcut or a chord taken before the key listeners doesn't say that it repeats: [`Again`], and for the app's own
//!   shortcuts [`shortcut_repeats`].
//! - What is still typed for a session that has just closed its tab is not for what is in front now ([`rest`]).

use crate::multi_input::{ARM_MAX, ARM_MIN};
use gpui::{
    App, InteractiveElement as _, KeyDownEvent, Keystroke, Modifiers, ParentElement as _,
    Styled as _, WeakFocusHandle, Window,
};
use std::time::{Duration, Instant};

/// X11 reports a held key as pairs of key-up and key-down with nothing between them; a person needs longer.
const PAIR: Duration = Duration::from_millis(15);

#[derive(Default)]
pub(crate) struct HeldKey {
    on: bool,
    up: Option<Instant>,
}

impl HeldKey {
    /// A command was put in: drop repeats from here to the first fresh press.
    pub fn arm(&mut self) {
        *self = HeldKey { on: true, up: None };
    }

    pub fn key_up(&mut self, now: Instant) {
        if self.on {
            self.up = Some(now);
        }
    }

    /// Whether this key-down is a repeat of the key that was down. The first fresh press ends the watch.
    pub fn drops(&mut self, held: bool, now: Instant) -> bool {
        let paired = (self.up.take()).is_some_and(|up| now.saturating_duration_since(up) < PAIR);
        self.on &= held || paired;
        self.on
    }
}

/// Without a key-up in between, the same key coming again within this time is still down: X11 marks no repeat, and its
/// first one comes after 660 ms by default. A key-up that went to another window costs one press at most.
pub(crate) const SAME_PRESS: Duration = Duration::from_millis(1200);

/// The key that went down last (keyboards repeat only that one).
struct Down {
    key: String,
    /// When it came last, repeats included.
    at: Instant,
    /// What had the keyboard at the press itself.
    place: Option<WeakFocusHandle>,
    /// With a modifier. X11 can lose the key-up of a chord: then the modifier's tells that it is over.
    chord: bool,
}

/// The keystroke that came last, shortcuts too.
struct Stroke {
    key: String,
    modifiers: Modifiers,
    again: Again,
}

/// The keys as the windows' roots saw them.
#[derive(Default)]
struct Keys {
    /// Whether the platform leaves repeats unmarked; asked once.
    unmarked: Option<bool>,
    down: Option<Down>,
    up: Option<(String, Instant)>,
    /// The key-down being handled is a repeat.
    repeat: bool,
    stroke: Option<Stroke>,
    /// Whether the keystroke that is being handled is a repeat; `None`: nothing of the keyboard is.
    stroke_repeats: Option<bool>,
    /// A tab closed because the user left its session: when, or when something was typed last since.
    rest: Option<Instant>,
}

impl gpui::Global for Keys {}

/// Without a key for this long the user has seen that the tab is gone.
const REST: Duration = Duration::from_millis(800);

impl Keys {
    fn key_down(&mut self, ev: &KeyDownEvent, place: Option<WeakFocusHandle>, now: Instant) {
        let key = ev.keystroke.key.as_str();
        let before = self.down.take().filter(|d| d.key == key);
        let since = |t: Instant| now.saturating_duration_since(t);
        let paired = (self.up.take()).is_some_and(|(k, t)| k == key && since(t) < PAIR);
        self.repeat = ev.is_held
            || self.unmarked == Some(true)
                && (paired || before.as_ref().is_some_and(|d| since(d.at) < SAME_PRESS));
        // A repeat whose press nobody here saw went down somewhere else.
        let place = if self.repeat {
            before.and_then(|d| d.place)
        } else {
            place
        };
        self.down = Some(Down {
            key: key.to_string(),
            at: now,
            place,
            chord: ev.keystroke.modifiers.modified(),
        });
    }

    fn key_up(&mut self, key: &str, now: Instant) {
        if self.down.as_ref().is_some_and(|d| d.key == key) {
            self.down = None;
        }
        self.up = Some((key.to_string(), now));
        self.stroke_repeats = None;
        if let Some(s) = self.stroke.as_mut().filter(|s| s.key == key) {
            s.again.released(now);
        }
    }

    fn modifiers_changed(&mut self, modifiers: Modifiers, now: Instant) {
        if self.unmarked == Some(true) && self.down.as_ref().is_some_and(|d| d.chord) {
            self.down = None;
        }
        // Another one pressed as well lets go of nothing.
        if let Some(s) = (self.stroke.as_mut()).filter(|s| !s.modifiers.is_subset_of(&modifiers)) {
            s.again.released(now);
            self.stroke_repeats = None;
        }
    }

    /// A keystroke on its way to the shortcuts. `marked`: what the platform says of it.
    fn stroke(&mut self, k: &Keystroke, marked: Option<bool>, now: Instant) {
        let before = self.stroke.take().filter(|s| s.key == k.key);
        let repeats = before.is_some_and(|mut s| !s.again.pressed(now));
        self.stroke_repeats = Some(marked.unwrap_or(repeats));
        self.stroke = Some(Stroke {
            key: k.key.clone(),
            modifiers: k.modifiers,
            again: Again::new(now),
        });
    }

    /// Something is typed now; `held`: by a key that is still down.
    fn rests(&mut self, held: bool, now: Instant) -> bool {
        // A held key comes again later than that, the first time.
        let within = if held { PAUSE } else { REST };
        let typing = |t: Instant| now.saturating_duration_since(t) < within;
        let rests = self.rest.is_some_and(typing);
        if rests {
            self.rest = Some(now);
        }
        rests
    }
}

/// The tab the user was typing in has closed, and something else has the keyboard: the rest of the line must not run
/// there, whatever it is. What is typed, composed or pasted gets nowhere until typing has paused, or a click. Only the
/// app's shortcuts with Ctrl, Alt or Command work; they are typing, too. [`watch_keys`] and [`guard`] see to the keys;
/// what comes past them asks [`rests`].
pub(crate) fn rest(cx: &mut App) {
    cx.default_global::<Keys>().rest = Some(Instant::now());
}

/// Text that comes now goes nowhere ([`rest`]).
pub(crate) fn rests(cx: &mut App) -> bool {
    cx.default_global::<Keys>().rests(false, Instant::now())
}

/// Whether typing hasn't paused yet ([`rest`]), without counting as typing.
pub(crate) fn resting(cx: &App) -> bool {
    let rest = cx.try_global::<Keys>().and_then(|k| k.rest);
    rest.is_some_and(|t| t.elapsed() < REST)
}

/// Key bindings run before the listeners of [`guard`]: Tab, Backspace and the arrows on a page or in a field. Once, at
/// start.
pub(crate) fn watch_keys(cx: &mut App) {
    cx.intercept_keystrokes(|ev, _, cx| {
        let (k, m) = (&ev.keystroke, &ev.keystroke.modifiers);
        if k.is_modifier_key() {
            return;
        }
        let now = Instant::now();
        let keys = cx.default_global::<Keys>();
        keys.stroke(k, myxterm_kbd_probe::repeats(), now);
        let held = keys.down.as_ref().is_some_and(|d| d.key == k.key);
        if keys.rests(held, now) && !(m.control || m.alt || m.platform) {
            cx.stop_propagation();
        }
    })
    .detach();
}

/// Ends [`rest`] with a click anywhere in the window, also on what covers its root (a card).
pub(crate) fn click_ends_rest() -> impl gpui::IntoElement {
    gpui::canvas(
        |_, _, _| {},
        |_, _, window, _| {
            window.on_mouse_event(|_: &gpui::MouseDownEvent, phase, _, cx| {
                if phase.capture() {
                    cx.default_global::<Keys>().rest = None;
                }
            })
        },
    )
    .absolute()
    .size_0()
}

/// Tests: nothing was typed for `ms` milliseconds.
#[cfg(test)]
pub(crate) fn quiet_for(ms: u64, cx: &mut App) {
    let k = cx.default_global::<Keys>();
    k.rest = k.rest.map(|t| t - Duration::from_millis(ms));
}

/// Tests: long enough.
#[cfg(test)]
pub(crate) fn rested(cx: &mut App) {
    quiet_for(REST.as_millis() as u64, cx);
}

/// Whether `ev` is a repeat of a key that is still down, also where the platform doesn't say so (X11). For handlers
/// that [`guard`] lets repeats through to.
pub(crate) fn held(ev: &KeyDownEvent, cx: &App) -> bool {
    ev.is_held || cx.try_global::<Keys>().is_some_and(|k| k.repeat)
}

/// Whether what has the keyboard wants the repeats of `key`.
fn wants_repeats(key: &str, window: &Window) -> bool {
    let at = window.context_stack();
    let within = |names: &[&str]| at.iter().any(|c| names.iter().any(|n| c.contains(n)));
    // l10n: not-ui key context names
    within(&[
        "Terminal",
        "RemoteDesktop",
        "FindBar",
        "Preview",
        "AuthCard",
    ]) || key == "space" && within(&["TextInput", "SecureInput"])
}

/// Every window's root goes through this (see the module's text). The repeats of Escape are not held back: it is the safe answer.
pub(crate) fn guard(root: gpui::Div) -> gpui::Div {
    root.capture_key_down(|ev, window, cx| {
        let unmarked = cx.compositor_name() == "X11";
        let here = window.focused(cx).map(|f| f.downgrade());
        let k = cx.default_global::<Keys>();
        k.unmarked.get_or_insert(unmarked);
        let key = ev.keystroke.key.as_str();
        let now = Instant::now();
        k.key_down(ev, here.clone(), now);
        if k.rests(k.repeat, now) {
            cx.stop_propagation();
            return;
        }
        k.rest = None;
        if !k.repeat || !matches!(key, "enter" | "space") {
            return;
        }
        let same_place = here.is_some() && k.down.as_ref().is_some_and(|d| d.place == here);
        if !(same_place && wants_repeats(key, window)) {
            cx.stop_propagation();
        }
    })
    .capture_key_up(|ev, _, cx| {
        cx.default_global::<Keys>()
            .key_up(&ev.keystroke.key, Instant::now())
    })
    .on_modifiers_changed(|ev, _, cx| {
        cx.default_global::<Keys>()
            .modifiers_changed(ev.modifiers, Instant::now())
    })
    // What a click starts is no repeat; the key that is down meanwhile stays down.
    .capture_any_mouse_down(|_, _, cx| cx.default_global::<Keys>().stroke_repeats = None)
    .child(click_ends_rest())
}

/// The first press of a chord that asks and whose second press answers, where nobody says whether a key-down is a
/// repeat: the second counts after something was released, or after a pause no key repeat makes. A key-up with the next
/// key-down right behind it is a held key on X11, no release.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Again {
    tried: Instant,
    released: Option<Instant>,
}

/// Longer than the longest delay before a key repeats (macOS: 1.8 s). Without it Cmd held and V pressed twice would
/// never count: macOS reports no key-up while Cmd is down.
const PAUSE: Duration = Duration::from_secs(2);

impl Again {
    pub fn new(now: Instant) -> Again {
        Again {
            tried: now,
            released: None,
        }
    }

    pub fn released(&mut self, now: Instant) {
        self.released.get_or_insert(now);
    }

    /// Tests: let go of this very moment, however slow this computer is.
    #[cfg(test)]
    pub fn just_released(&mut self) {
        self.released = (self.released).map(|_| Instant::now() + Duration::from_secs(60));
    }

    /// The chord came again: whether that is a press of its own.
    pub fn pressed(&mut self, now: Instant) -> bool {
        let since = |t: Instant| now.saturating_duration_since(t);
        let fresh = self.released.is_some_and(|t| since(t) >= PAIR) || since(self.tried) >= PAUSE;
        *self = Again::new(now);
        fresh
    }
}

/// A question that comes up by itself and takes the keyboard (a file that exists already): what is typed for the list at
/// that moment answers nothing, until nobody has typed for a moment, as on a sign-in card. Keys that belong together
/// count all or not at all.
#[derive(Default)]
pub(crate) struct CameUp {
    /// When it came up, or the last key since.
    at: Option<Instant>,
    /// When the user answered one: the next takes keys at once, a row of questions is answered as fast as one types.
    answered: Option<Instant>,
}

impl CameUp {
    /// Another question, or none, is shown now. `took`: it took the keyboard by itself.
    pub fn shown(&mut self, took: bool, now: Instant) {
        let follows = (self.answered.take())
            .is_some_and(|t| now.saturating_duration_since(t) < crate::auth_card::TYPE_AHEAD_GRACE);
        self.at = (took && !follows).then_some(now);
    }

    pub fn answered(&mut self, now: Instant) {
        self.answered = Some(now);
    }

    /// Whether a key that comes now was meant for something else.
    pub fn takes_no_key(&mut self, now: Instant) -> bool {
        let early = (self.at)
            .is_some_and(|t| now.saturating_duration_since(t) < crate::auth_card::TYPE_AHEAD_GRACE);
        self.at = early.then_some(now);
        early
    }
}

/// For a shortcut whose second press answers what the first one asked, or that sends something: whether this one is only
/// the key still down. Once per keystroke; what a click or a menu starts is none.
pub(crate) fn shortcut_repeats(cx: &mut App) -> bool {
    let known = cx.default_global::<Keys>().stroke_repeats.take();
    // macOS: a shortcut that came by way of the menu bar.
    known.unwrap_or_else(|| myxterm_kbd_probe::repeats() == Some(true))
}

/// A question on PROD whose second press answers it (BREAK, the unlock of a watch-only pane, DTR and RTS). It goes by
/// itself after [`ARM_MAX`].
pub(crate) struct Asked {
    at: Instant,
    _forget: gpui::Task<()>,
}

/// What a press means while such a question may stand.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Press {
    /// None stands: ask.
    Asks,
    /// Part of the press that asked, as in a double click.
    TooSoon,
    Answers,
}

impl Asked {
    /// `forget` runs when nobody answered.
    pub fn new<V: 'static>(
        cx: &mut gpui::Context<V>,
        forget: impl FnOnce(&mut V) + 'static,
    ) -> Asked {
        Asked {
            at: cx.background_executor().now(),
            _forget: cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ARM_MAX).await;
                let _ = this.update(cx, |v, cx| {
                    forget(v);
                    cx.notify();
                });
            }),
        }
    }

    pub fn press(asked: Option<&Asked>, cx: &App) -> Press {
        let now = cx.background_executor().now();
        match asked.map(|a| now.saturating_duration_since(a.at)) {
            Some(age) if age < ARM_MIN => Press::TooSoon,
            Some(age) if age <= ARM_MAX => Press::Answers,
            _ => Press::Asks,
        }
    }
}

/// How a platform reports a held key.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Repeats {
    /// macOS, Windows, Wayland: each says so. A shortcut doesn't hear it.
    Marked,
    /// X11: each looks like a press.
    Plain,
    /// X11, where the client didn't get both at once: a key-up before each, at the same moment.
    Pairs,
}

/// One key held for a while in a test's window: down, five repeats, up. `marked`: as macOS, Windows and Wayland report
/// it; otherwise as X11 does, where a repeat looks like a press.
#[cfg(test)]
pub(crate) fn hold(key: &'static str, marked: bool, cx: &mut gpui::VisualTestContext) {
    let how = match marked {
        true => Repeats::Marked,
        false => Repeats::Plain,
    };
    hold_while(key, how, cx, |_| {});
}

/// [`hold`], and what happens before each repeat.
#[cfg(test)]
pub(crate) fn hold_while(
    key: &'static str,
    how: Repeats,
    cx: &mut gpui::VisualTestContext,
    mut meanwhile: impl FnMut(&mut gpui::VisualTestContext),
) {
    let keystroke = Keystroke::parse(key).expect("a key");
    let marked = how == Repeats::Marked;
    cx.update(|_, cx| cx.default_global::<Keys>().unmarked = Some(!marked));
    for n in 0..6 {
        if n > 0 {
            meanwhile(cx);
        }
        if n > 0 && how == Repeats::Pairs {
            cx.simulate_event(gpui::KeyUpEvent {
                keystroke: keystroke.clone(),
            });
            // However long this computer takes to draw: the same moment.
            cx.update(|_, cx| {
                let k = cx.default_global::<Keys>();
                let soon = Instant::now() + Duration::from_secs(60);
                k.up = k.up.take().map(|(key, _)| (key, soon));
                if let Some(s) = &mut k.stroke {
                    s.again.released = s.again.released.map(|_| soon);
                }
            });
        }
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: marked && n > 0,
            prefer_character_input: false,
        });
        cx.run_until_parked();
    }
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    cx.update(|_, cx| cx.default_global::<Keys>().unmarked = None);
    cx.run_until_parked();
    // A person needs longer for the next press than X11 for a pair.
    std::thread::sleep(2 * PAIR);
}

/// The shortcuts of Windows and Linux in a test's window, as in the program. Once per test.
#[cfg(test)]
pub(crate) fn with_shortcuts(cx: &mut gpui::VisualTestContext) {
    cx.update(|_, cx| {
        watch_keys(cx);
        cx.bind_keys(crate::key_bindings_for(false));
    });
}

/// A shortcut in a test's window ([`with_shortcuts`]), held each way a platform reports it, without and with a click
/// meanwhile; the executor's clock goes on 600 ms before each repeat. `after` gets the window when it is let go.
#[cfg(test)]
pub(crate) fn hold_each_way(
    key: &'static str,
    cx: &mut gpui::VisualTestContext,
    mut after: impl FnMut(&str, &mut gpui::VisualTestContext),
) {
    for how in [Repeats::Marked, Repeats::Plain, Repeats::Pairs] {
        for click in [false, true] {
            hold_while(key, how, cx, |cx| {
                if click {
                    let at = cx.update(|w, _| w.viewport_size());
                    let at = gpui::point(at.width / 2.0, at.height / 2.0);
                    cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::none());
                    cx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::none());
                }
                cx.executor().advance_clock(Duration::from_millis(600));
                // What was sent goes out on a real thread.
                std::thread::sleep(Duration::from_millis(50));
                cx.run_until_parked();
            });
            after(&format!("{how:?}, click: {click}"), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_on_prolongs_the_rest() {
        let (mut k, t0) = (Keys::default(), Instant::now());
        let at = |ms| t0 + Duration::from_millis(ms);
        assert!(!k.rests(false, t0) && !k.rests(true, t0), "no tab closed");
        k.rest = Some(t0);
        for ms in [700, 1400, 2100] {
            assert!(k.rests(false, at(ms)), "{ms}");
        }
        assert!(!k.rests(false, at(2900)), "a pause");
        // A key that is still down comes again later than that, the first time; but not much later.
        assert!(k.rests(true, at(3500)) && k.rests(false, at(4200)));
        assert!(!k.rests(true, at(6300)), "long ago");
    }

    #[test]
    fn a_repeat_is_known_with_and_without_the_platforms_word() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut k = Keys::default();
        let down = |k: &mut Keys, key: &'static str, held, at| {
            let ev = KeyDownEvent {
                keystroke: gpui::Keystroke::parse(key).expect("a key"),
                is_held: held,
                prefer_character_input: false,
            };
            k.key_down(&ev, None, ms(at));
            k.repeat
        };
        assert!(!down(&mut k, "enter", false, 0));
        assert!(down(&mut k, "enter", true, 500));
        assert!(!down(&mut k, "enter", false, 600), "marked: a new press");
        // X11: no mark, no key-up.
        k.unmarked = Some(true);
        assert!(down(&mut k, "enter", false, 1260));
        assert!(down(&mut k, "enter", false, 1300));
        assert!(!down(&mut k, "tab", false, 1310), "another key");
        assert!(down(&mut k, "tab", false, 1970));
        k.key_up("tab", ms(1980));
        assert!(!down(&mut k, "tab", false, 2100), "released");
        // Key-up and key-down in pairs.
        k.key_up("tab", ms(2800));
        assert!(down(&mut k, "tab", false, 2801));
        // The key-up went to another window: later presses count.
        assert!(!down(&mut k, "tab", false, 4100));
        // The key-up of a chord got lost; its modifier's came.
        assert!(!down(&mut k, "ctrl-enter", false, 5000));
        k.modifiers_changed(Modifiers::none(), ms(5100));
        assert!(!down(&mut k, "ctrl-enter", false, 5300));
    }

    #[test]
    fn a_shortcut_repeats_until_its_own_keys_are_let_go() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut k = Keys::default();
        let stroke = |k: &mut Keys, key: &'static str, marked, at| {
            k.stroke(&Keystroke::parse(key).expect("a key"), marked, ms(at));
            k.stroke_repeats.expect("of the keyboard")
        };
        const BREAK: &str = "ctrl-shift-f9";
        assert!(!stroke(&mut k, BREAK, None, 0));
        assert!(stroke(&mut k, BREAK, None, 660));
        // X11's pairs.
        for n in [690, 720, 750] {
            k.key_up("f9", ms(n));
            assert!(stroke(&mut k, BREAK, None, n + 1), "{n}");
        }
        // Another key let go, another modifier pressed as well.
        k.key_up("a", ms(760));
        let more = Modifiers {
            alt: true,
            ..Modifiers::control_shift()
        };
        k.modifiers_changed(more, ms(770));
        assert!(stroke(&mut k, BREAK, None, 800));
        // Let go: the key, or what it needs.
        k.key_up("f9", ms(810));
        assert!(!stroke(&mut k, BREAK, None, 900));
        k.modifiers_changed(Modifiers::control(), ms(910));
        assert!(!stroke(&mut k, BREAK, None, 1000));
        assert!(!stroke(&mut k, "ctrl-shift-f8", None, 1010), "another");

        // macOS with Command kept down: no key-up, but its word.
        let bye = "cmd-alt-b";
        assert!(!stroke(&mut k, bye, Some(false), 2000));
        assert!(stroke(&mut k, bye, Some(true), 2400));
        assert!(!stroke(&mut k, bye, Some(false), 2700), "pressed again");
    }

    #[test]
    fn a_chord_answers_after_a_release_or_a_long_pause() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut a = Again::new(t);
        for n in [1800, 1830, 1860] {
            assert!(!a.pressed(ms(n)));
        }
        a.released(ms(1870));
        assert!(a.pressed(ms(1900)));
        assert!(!a.pressed(ms(1930)), "each press starts anew");
        a.released(ms(1960));
        assert!(!a.pressed(ms(1961)), "X11: still down");
        assert!(a.pressed(ms(3961)));
    }

    #[test]
    fn only_repeats_are_dropped() {
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut k = HeldKey::default();
        assert!(!k.drops(true, t), "not armed: a held key repeats as always");
        k.arm();
        assert!(k.drops(true, ms(400)) && k.drops(true, ms(430)));
        k.key_up(ms(440));
        assert!(!k.drops(false, ms(600)), "a fresh press");
        assert!(!k.drops(true, ms(900)), "and its own repeats");
        // X11.
        k.arm();
        for n in [500, 530, 560] {
            k.key_up(ms(n));
            assert!(k.drops(false, ms(n)));
        }
        k.key_up(ms(570));
        assert!(!k.drops(false, ms(700)));
        // Put in with the mouse: the first Enter counts.
        k.arm();
        assert!(!k.drops(false, ms(701)));
    }
}
