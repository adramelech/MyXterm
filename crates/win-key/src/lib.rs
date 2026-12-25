//! The Windows key for remote desktops (issue #462). Windows opens the local Start menu, Run or Explorer before an app
//! sees the key; only a low-level keyboard hook gets it first. While a [`Grab`] lives and the window it was started in is
//! the foreground window:
//!
//! - a Windows-key press is kept from the system and reported,
//! - every key pressed while it is held is kept and reported too, in order and by its scancode (what RDP sends anyway),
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

#![deny(unsafe_code)]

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
}

impl Key {
    #[cfg_attr(not(windows), allow(dead_code))]
    fn new(scancode: u16, down: bool) -> Key {
        Key {
            scancode,
            down,
            quiet: false,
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

/// Takes the Windows key until dropped.
pub struct Grab {
    #[cfg(windows)]
    _hook: win::Hook,
}

impl Grab {
    /// Starts taking the Windows key for `window` (its `HWND`), whenever that is the foreground window. `on_key` runs on
    /// the hook's thread and must return at once (send to a channel). `None` off Windows, without a window, or when
    /// Windows refused the hook: the key then works locally, as without this crate.
    pub fn start(window: isize, on_key: impl FnMut(Key) + Send + 'static) -> Option<Grab> {
        #[cfg(windows)]
        {
            Some(Grab {
                _hook: win::Hook::start(window, Box::new(on_key))?,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (window, on_key);
            None
        }
    }
}

/// Whether this system has a Windows key to take (Settings shows its row only then).
pub const SUPPORTED: bool = cfg!(windows);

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

    /// `front`: the grab's window is the foreground window.
    fn decide(&mut self, key: &mut Key, front: bool) -> Verdict {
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
        if kept.is_some() {
            return Verdict::Keep(!key.is_win() && (key.scancode != SPACE || self.one_language));
        }
        let win_held = self
            .keys
            .iter()
            .flatten()
            .any(|k| matches!(*k, LWIN | RWIN));
        if !front || !(key.is_win() || win_held) {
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
        assert_eq!(k.decide(&mut up, true), Verdict::Keep(true));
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
            .map(|&(scancode, down)| kept.decide(&mut Key::new(scancode, down), front))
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
        assert_eq!(k.decide(&mut up, true), Verdict::Keep(true));
        assert!(up.quiet);
        // The next press is an ordinary one.
        run(&mut k, true, &[(LWIN, true)]);
        let mut up = Key::new(LWIN, false);
        k.decide(&mut up, true);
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

    #[cfg(not(windows))]
    #[test]
    fn nothing_to_take_elsewhere() {
        assert!(Grab::start(1, |_| {}).is_none());
    }
}
