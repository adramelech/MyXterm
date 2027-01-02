//! The keys a system keeps for itself, for remote desktops (issue #462): the Windows key, Alt+Tab, Alt+Esc, Ctrl+Esc and
//! Ctrl+Shift+Esc. While a [`Grab`] lives they reach the remote desktop.
//!
//! **Windows** opens the local Start menu, Run or Explorer before an app sees the key; only a low-level keyboard hook gets
//! it first. While the window the grab was started in is the foreground window:
//!
//! - a Windows-key press is kept from the system and reported,
//! - every key pressed while it is held is kept and reported too, in order and by its scancode (what RDP sends anyway),
//! - Tab with Alt, and Esc with Alt or Ctrl, are kept and reported with the modifiers held ([`Key::with`]); the modifiers
//!   themselves reach the app the normal way,
//! - Win+Space and Win+Shift+Space switch this computer's input language, as always: the characters typed into a
//!   remote desktop are made here, by that language. With one language here there is nothing to switch, and they go to
//!   the remote, whose own language then decides (lab test 2026-12-25),
//! - everything else passes untouched: nothing else is looked at, stored or reported.
//!
//! A key whose press was kept has its release kept as well while the `Grab` lives, also after the window lost the
//! foreground, so the system sees no half of a key press; the reverse holds for a press that passed.
//!
//! The hook exists only while a `Grab` lives, on a thread of its own: Windows waits for every hook before it delivers
//! *any* key press on the computer, so it must never sit behind a busy UI thread. Ctrl+Alt+Del belongs to
//! Windows and never reaches a hook. Win+L locks this computer: the hook lets go of everything at the L, because the
//! releases happen on the lock screen, where it isn't asked.
//!
//! **Linux** has a way for exactly this, and the keys then come to the window like all others, so nothing is reported here:
//! X11 a keyboard grab (it ends when the window loses the keyboard), Wayland the keyboard-shortcuts-inhibit protocol. The
//! desktop may ask the user first or refuse ([`Grab::active`]), and some have shortcuts they never give away.
//!
//! **macOS** gives an app no such way without the right to watch every key typed on the computer (Accessibility), which a
//! remote desktop isn't worth: Command+Tab, Command+Space and Mission Control stay this Mac's. The Command key itself is
//! the remote's Windows key already, and Option+Tab its Alt+Tab.

#![deny(unsafe_code)]

use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod win;

/// A key kept from the system: its set-1 scancode (`0xE0xx` = extended), down or up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    pub scancode: u16,
    pub down: bool,
    /// The release of a Windows key that did something here (Win+Space, Win+L): for the remote it was no lone press,
    /// so its Start menu must stay closed.
    pub quiet: bool,
    /// A Tab or Esc that belongs to a shortcut of the system without the Windows key: the modifiers held with it. The
    /// app may not have seen their presses yet.
    pub with: Option<Held>,
}

/// Modifiers held at a key press.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Key {
    #[cfg_attr(not(windows), allow(dead_code))]
    fn new(scancode: u16, down: bool) -> Key {
        Key {
            scancode,
            down,
            quiet: false,
            with: None,
        }
    }

    /// Left or right Windows key.
    pub fn is_win(&self) -> bool {
        matches!(self.scancode, LWIN | RWIN)
    }
}

pub const LWIN: u16 = 0xE05B;
pub const RWIN: u16 = 0xE05C;
#[cfg_attr(not(windows), allow(dead_code))]
const SPACE: u16 = 0x39;
#[cfg_attr(not(windows), allow(dead_code))]
const SHIFTS: [u16; 2] = [0x2A, 0x36];
#[cfg_attr(not(windows), allow(dead_code))]
const TAB: u16 = 0x0F;
#[cfg_attr(not(windows), allow(dead_code))]
const ESC: u16 = 0x01;

/// Alt+Tab, Alt+Esc, Ctrl+Esc, each also with Shift.
#[cfg_attr(not(windows), allow(dead_code))]
fn of_the_system(scancode: u16, held: Held) -> bool {
    match scancode {
        TAB => held.alt,
        ESC => held.alt || held.control,
        _ => false,
    }
}

/// Since when a reported key waits for the app, in the system's milliseconds; 0: none does. An app that hangs takes no key
/// away from this computer: Alt+Tab and Ctrl+Shift+Esc are how one leaves it (review REMOTE_DESKTOPS_CODE_R1 S5).
#[derive(Debug, Clone, Default)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Waiting(Arc<AtomicU32>);

#[cfg_attr(not(windows), allow(dead_code))]
const HANGS_AFTER_MS: u32 = 2000;

#[cfg_attr(not(windows), allow(dead_code))]
impl Waiting {
    fn reported(&self, time: u32) {
        let _ = (self.0).compare_exchange(0, time.max(1), Ordering::Relaxed, Ordering::Relaxed);
    }

    fn hangs(&self, now: u32) -> bool {
        let since = self.0.load(Ordering::Relaxed);
        // The clock starts again after 49 days; a time before `since` is a moment ago.
        since != 0 && (HANGS_AFTER_MS..=u32::MAX / 2).contains(&now.wrapping_sub(since))
    }

    fn taken(&self) {
        self.0.store(0, Ordering::Relaxed);
    }
}

/// Takes the system's keys until dropped.
pub struct Grab {
    #[cfg(windows)]
    waiting: Waiting,
    #[cfg(windows)]
    _hook: win::Hook,
    #[cfg(target_os = "linux")]
    held: linux::Held,
}

impl Grab {
    /// Starts taking the keys for `window`, whenever that is the window in front. `on_key` (Windows only) runs on the
    /// hook's thread and must return at once (send to a channel); on Linux the keys come to the window. `None` where the
    /// system has no way to do it or refused: its keys then work locally, as without this crate. Call it on the thread
    /// of the window, and drop it there before the window's display connection ends.
    pub fn start(
        window: &(impl HasWindowHandle + HasDisplayHandle),
        on_key: impl FnMut(Key) + Send + 'static,
    ) -> Option<Grab> {
        #[cfg(windows)]
        {
            let raw_window_handle::RawWindowHandle::Win32(h) =
                window.window_handle().ok()?.as_raw()
            else {
                return None;
            };
            let waiting = Waiting::default();
            Some(Grab {
                _hook: win::Hook::start(h.hwnd.get(), waiting.clone(), Box::new(on_key))?,
                waiting,
            })
        }
        #[cfg(target_os = "linux")]
        {
            let _ = on_key;
            Some(Grab {
                held: linux::Held::start(
                    window.window_handle().ok()?.as_raw(),
                    window.display_handle().ok()?.as_raw(),
                )?,
            })
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = (window, on_key);
            None
        }
    }

    /// Whether the keys do come here. A Wayland desktop may ask the user first, or refuse.
    pub fn active(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.held.active()
        }
        #[cfg(not(target_os = "linux"))]
        {
            true
        }
    }

    /// The app has taken every key reported so far. While one waits for more than two seconds, all keys work on this
    /// computer again.
    pub fn taken(&self) {
        #[cfg(windows)]
        self.waiting.taken();
    }

    /// While this grab is held, a screen locker can't take the keyboard and may not lock at all: X11, where only one
    /// program can have it.
    pub fn bars_lock(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            matches!(self.held, linux::Held::X11 { .. })
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    /// The grab works only while its window has the keyboard, by itself, and starting another one may bring up the
    /// desktop's question again: Wayland. Kept while the window is away, a question that took the keyboard can be
    /// answered.
    pub fn rests(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            matches!(self.held, linux::Held::Wayland(_))
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }
}

/// Asks this computer's session to lock, for the lock shortcut that a grab kept from the desktop (Linux; Windows locks from
/// the hook). Waits for `loginctl`: not for the UI thread. Whether a locker listens is the desktop's affair.
#[cfg(target_os = "linux")]
pub fn lock_here() -> std::io::Result<()> {
    use myxterm_spawn_lock::RunElsewhere;
    // The system's own first; by name where a system keeps it elsewhere (NixOS).
    let own = ["/usr/bin/loginctl", "/bin/loginctl"];
    let own = own.into_iter().find(|p| std::path::Path::new(p).is_file());
    let mut c = std::process::Command::new(own.unwrap_or("loginctl"));
    c.arg("lock-session");
    // Programs a desktop starts may run outside the session's own scope, where logind can't tell which one is meant.
    if let Ok(id) = std::env::var("XDG_SESSION_ID")
        && !id.is_empty()
        && id.chars().all(|c| c.is_ascii_alphanumeric())
    {
        c.arg(id);
    }
    let out = c.stdin(std::process::Stdio::null()).output_elsewhere()?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    Err(std::io::Error::other(said.trim().to_string()))
}

/// Whether this system lets an app take such keys (Settings shows its row only then).
pub const SUPPORTED: bool = cfg!(any(windows, target_os = "linux"));

/// What to do with one key event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Verdict {
    /// The system gets it.
    Pass,
    /// Kept; `true`: reported as well (a held Windows key repeats, which means nothing).
    Keep(bool),
    /// Kept: switch this computer's input language, `true` to the previous one.
    Language(bool),
}

/// Which keys are down that the system never saw go down. At most a hand's worth; a full list passes the key.
#[derive(Debug, Default)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Kept {
    keys: [Option<u16>; 16],
    /// This computer has a single input language: Win+Space belongs to the remote. Set before a Space goes down.
    one_language: bool,
    /// The Windows key that is held did something on this computer.
    used_here: bool,
    /// When the last key event came, in the system's milliseconds.
    last: u32,
}

/// A held key repeats, so after this long without any event the releases of kept keys were lost: they happened on the
/// lock or consent screen, where no hook runs.
#[cfg_attr(not(windows), allow(dead_code))]
const LOST_AFTER_MS: u32 = 3000;

#[cfg_attr(not(windows), allow(dead_code))]
impl Kept {
    /// Whether this key is down and the system never saw it go down.
    fn holds(&self, scancode: u16) -> bool {
        self.keys.contains(&Some(scancode))
    }

    /// `front`: the grab's window is the foreground window. `held`: the modifiers the system knows of.
    fn decide(&mut self, key: &mut Key, front: bool, held: Held) -> Verdict {
        let kept = self.keys.iter().position(|k| *k == Some(key.scancode));
        if !key.down {
            return match kept {
                Some(i) => {
                    self.keys[i] = None;
                    if key.is_win() {
                        key.quiet = std::mem::take(&mut self.used_here);
                    }
                    // The Space that switched the language here was never reported.
                    Verdict::Keep(key.scancode != SPACE || self.one_language)
                }
                None => Verdict::Pass,
            };
        }
        let win_held = self
            .keys
            .iter()
            .flatten()
            .any(|k| matches!(*k, LWIN | RWIN));
        let system = !win_held && of_the_system(key.scancode, held);
        if system {
            key.with = Some(held);
        }
        if kept.is_some() {
            return Verdict::Keep(!key.is_win() && (key.scancode != SPACE || self.one_language));
        }
        if !front || !(key.is_win() || win_held || system) {
            return Verdict::Pass;
        }
        let shift = self.keys.iter().flatten().any(|k| SHIFTS.contains(k));
        match self.keys.iter_mut().find(|k| k.is_none()) {
            Some(free) => {
                *free = Some(key.scancode);
                if key.scancode == SPACE && !self.one_language {
                    self.used_here = true;
                    return Verdict::Language(shift);
                }
                Verdict::Keep(true)
            }
            None => Verdict::Pass,
        }
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Kept {
    /// An L went down. With a Windows key among the kept ones it is Win+L: lets go of every key, reporting each release,
    /// and the caller locks this computer. The L is nobody's then: passed on it was typed on the remote (BUG-228).
    fn lock(&mut self, mut on_key: impl FnMut(Key)) -> bool {
        let win = |k: &u16| matches!(*k, LWIN | RWIN);
        let locks = self.keys.iter().flatten().any(win);
        if locks {
            self.let_go(&mut on_key);
        }
        locks
    }

    fn let_go(&mut self, on_key: &mut impl FnMut(Key)) {
        self.used_here = false;
        for scancode in std::mem::take(&mut self.keys).into_iter().flatten() {
            on_key(Key {
                quiet: matches!(scancode, LWIN | RWIN),
                ..Key::new(scancode, false)
            });
        }
    }

    /// Every key event first: `time` is the event's. Kept keys whose release was lost are let go of, so what is typed
    /// next is no Windows-key shortcut.
    fn tick(&mut self, time: u32, mut on_key: impl FnMut(Key)) {
        if time.wrapping_sub(self.last) > LOST_AFTER_MS {
            self.let_go(&mut on_key);
        }
        self.last = time;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: u16 = 0x13;

    /// Two seconds with a key the app hasn't taken: it hangs, and the keys are this computer's until it takes them.
    #[test]
    fn a_hanging_app_keeps_no_key() {
        let w = Waiting::default();
        assert!(!w.hangs(50_000), "nothing waits");
        w.reported(1_000);
        w.reported(2_500);
        assert!(!w.hangs(2_999));
        assert!(w.hangs(3_000), "counted from the first one");
        w.taken();
        assert!(!w.hangs(9_000));
        w.reported(u32::MAX - 500);
        assert!(!w.hangs(100), "the clock went round");
        assert!(w.hangs(1_600));
        assert!(!w.hangs(u32::MAX - 501), "an event from just before");
    }

    /// With one input language here Win+Space is the remote's, like any other shortcut.
    #[test]
    fn win_space_goes_to_the_remote_when_this_computer_has_one_language() {
        let mut k = Kept {
            one_language: true,
            ..Kept::default()
        };
        let keys = [(LWIN, true), (SPACE, true), (SPACE, true), (SPACE, false)];
        assert_eq!(run(&mut k, true, &keys), [Verdict::Keep(true); 4]);
        let mut up = Key::new(LWIN, false);
        assert_eq!(
            k.decide(&mut up, true, Held::default()),
            Verdict::Keep(true)
        );
        assert!(!up.quiet, "the remote saw the Space itself");
    }

    /// After Win+L the computer is locked and the releases are never seen: the next r is a plain r.
    #[test]
    fn locking_leaves_no_key_held() {
        let mut k = Kept::default();
        let mut out = Vec::new();
        assert!(!k.lock(|key| out.push(key)), "a plain l");
        assert!(out.is_empty());
        run(&mut k, true, &[(LWIN, true)]);
        assert!(k.lock(|key| out.push(key)), "Win+L");
        assert_eq!(
            out,
            [Key {
                quiet: true,
                ..Key::new(LWIN, false)
            }],
            "the remote's Start menu stays closed"
        );
        assert_eq!(run(&mut k, true, &[(R, true)]), [Verdict::Pass]);
    }

    /// Review R2-4, R2-5: the consent screen took the releases.
    #[test]
    fn keys_whose_release_was_lost_are_let_go_of() {
        let mut k = Kept::default();
        let mut out = Vec::new();
        // The system's clock starts over after 49 days.
        let start = u32::MAX - 100;
        k.tick(start, |key| out.push(key.scancode));
        run(&mut k, true, &[(LWIN, true), (0x1D, true)]);
        k.tick(start.wrapping_add(LOST_AFTER_MS), |key| {
            out.push(key.scancode)
        });
        assert!(out.is_empty(), "still held");
        k.tick(start.wrapping_add(2 * LOST_AFTER_MS + 1), |key| {
            assert!(!key.down);
            out.push(key.scancode)
        });
        assert_eq!(out, [LWIN, 0x1D]);
        assert_eq!(run(&mut k, true, &[(R, true)]), [Verdict::Pass]);
    }

    fn run(kept: &mut Kept, front: bool, keys: &[(u16, bool)]) -> Vec<Verdict> {
        keys.iter()
            .map(|&(scancode, down)| {
                kept.decide(&mut Key::new(scancode, down), front, Held::default())
            })
            .collect()
    }

    #[test]
    fn win_r_is_kept_whole_and_typing_passes() {
        let mut k = Kept::default();
        assert_eq!(
            run(&mut k, true, &[(R, true), (R, false)]),
            [Verdict::Pass; 2],
            "a plain r is the app's"
        );
        assert_eq!(
            run(
                &mut k,
                true,
                &[(LWIN, true), (R, true), (R, false), (LWIN, false)]
            ),
            [Verdict::Keep(true); 4]
        );
        assert_eq!(run(&mut k, true, &[(R, true)]), [Verdict::Pass]);
    }

    #[test]
    fn a_held_windows_key_is_reported_once() {
        let mut k = Kept::default();
        assert_eq!(
            run(
                &mut k,
                true,
                &[(RWIN, true), (RWIN, true), (R, true), (R, true)]
            ),
            [
                Verdict::Keep(true),
                Verdict::Keep(false),
                Verdict::Keep(true),
                Verdict::Keep(true)
            ]
        );
    }

    /// The system never sees half of a key press, whichever window is in front by the time it ends.
    #[test]
    fn a_release_follows_its_press() {
        let mut k = Kept::default();
        // Pressed elsewhere, released here: the system's.
        assert_eq!(run(&mut k, false, &[(LWIN, true)]), [Verdict::Pass]);
        assert_eq!(run(&mut k, true, &[(LWIN, false)]), [Verdict::Pass]);
        // Pressed here, released elsewhere: kept, and nothing pressed there is.
        run(&mut k, true, &[(LWIN, true), (R, true)]);
        assert_eq!(
            run(&mut k, false, &[(0x20, true), (R, false), (LWIN, false)]),
            [Verdict::Pass, Verdict::Keep(true), Verdict::Keep(true)]
        );
        // Released before the letter: the letter's own release is still kept.
        run(&mut k, true, &[(LWIN, true), (R, true), (LWIN, false)]);
        assert_eq!(run(&mut k, true, &[(R, false)]), [Verdict::Keep(true)]);
        assert!(k.keys.iter().all(Option::is_none));
    }

    /// Win+Space switches the language here, forwards or (with Shift) back; the remote sees no Space and no lone press
    /// of the Windows key.
    #[test]
    fn win_space_is_this_computer_s() {
        const SHIFT: u16 = 0x2A;
        let mut k = Kept::default();
        assert_eq!(
            run(&mut k, true, &[(SPACE, true), (SPACE, false)]),
            [Verdict::Pass; 2],
            "a plain space"
        );
        assert_eq!(
            run(
                &mut k,
                true,
                &[(LWIN, true), (SPACE, true), (SPACE, true), (SPACE, false)]
            ),
            [
                Verdict::Keep(true),
                Verdict::Language(false),
                Verdict::Keep(false),
                Verdict::Keep(false)
            ]
        );
        assert_eq!(
            run(
                &mut k,
                true,
                &[(SHIFT, true), (SPACE, true), (SPACE, false)]
            ),
            [
                Verdict::Keep(true),
                Verdict::Language(true),
                Verdict::Keep(false)
            ]
        );
        run(&mut k, true, &[(SHIFT, false)]);
        let mut up = Key::new(LWIN, false);
        assert_eq!(
            k.decide(&mut up, true, Held::default()),
            Verdict::Keep(true)
        );
        assert!(up.quiet);
        // The next press is an ordinary one.
        run(&mut k, true, &[(LWIN, true)]);
        let mut up = Key::new(LWIN, false);
        k.decide(&mut up, true, Held::default());
        assert!(!up.quiet);
    }

    #[test]
    fn more_keys_than_fingers_pass() {
        let mut k = Kept::default();
        let mut keys = vec![(LWIN, true)];
        keys.extend((1..=15).map(|c| (c, true)));
        assert!(
            run(&mut k, true, &keys)
                .iter()
                .all(|v| *v == Verdict::Keep(true))
        );
        assert_eq!(
            run(&mut k, true, &[(99, true), (99, false)]),
            [Verdict::Pass; 2]
        );
    }

    /// Alt+Tab and its kin go to the remote with the modifiers held; Tab and Esc alone, and Ctrl+Tab, are the app's.
    #[test]
    fn the_system_s_shortcuts_are_kept_with_their_modifiers() {
        let none = Held::default();
        let alt = Held { alt: true, ..none };
        let control = Held {
            control: true,
            ..none
        };
        let shift = |h| Held { shift: true, ..h };
        let mut k = Kept::default();
        let mut press = |scancode, down, held, front| {
            let mut key = Key::new(scancode, down);
            let v = k.decide(&mut key, front, held);
            (v, key.with)
        };
        for (scancode, held) in [
            (TAB, alt),
            (TAB, shift(alt)),
            (ESC, alt),
            (ESC, control),
            (ESC, shift(control)),
        ] {
            for _ in 0..2 {
                // Held down it goes on to the next window there.
                assert_eq!(
                    press(scancode, true, held, true),
                    (Verdict::Keep(true), Some(held))
                );
            }
            // Its release is kept, whatever is held or in front by then.
            assert_eq!(press(scancode, false, none, false).0, Verdict::Keep(true));
            assert_eq!(press(scancode, true, held, false).0, Verdict::Pass);
            assert_eq!(press(scancode, false, held, true).0, Verdict::Pass);
        }
        for (scancode, held) in [(TAB, none), (TAB, control), (TAB, shift(none)), (ESC, none)] {
            assert_eq!(press(scancode, true, held, true).0, Verdict::Pass);
            assert_eq!(press(scancode, false, held, true).0, Verdict::Pass);
        }
        // With the Windows key held it is that one's shortcut.
        press(LWIN, true, none, true);
        assert_eq!(
            press(TAB, true, alt, true),
            (Verdict::Keep(true), None),
            "Win+Tab"
        );
    }

    struct NoWindow;

    impl HasWindowHandle for NoWindow {
        fn window_handle(
            &self,
        ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
            Err(raw_window_handle::HandleError::NotSupported)
        }
    }

    impl HasDisplayHandle for NoWindow {
        fn display_handle(
            &self,
        ) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
            Err(raw_window_handle::HandleError::NotSupported)
        }
    }

    #[test]
    fn without_a_window_nothing_is_taken() {
        assert!(Grab::start(&NoWindow, |_| {}).is_none());
    }
}
