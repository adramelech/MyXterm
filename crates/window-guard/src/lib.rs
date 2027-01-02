//! MyXterm's own windows while this computer's screen is shared (SRV-102; review `VNC_SERVER_R1`, M2, M7, M9).
//!
//! - **Out of the picture.** Every top-level window of this process is excluded from capture, the ones that are there and
//!   each new one as it is made. There is no list of kinds: a new dialog can't be forgotten. The system is asked
//!   afterwards whether it did so ([`Look::hidden`]).
//! - **No input.** [`Guard::lock`] switches the windows off for keyboard, mouse and drops in the system itself, whatever
//!   the program would do with an event. Only the bars stay on.
//! - **The bar is there.** [`Guard::look`] asks the system whether each bar is visible, above the others, and what is
//!   really seen at three places of it.
//! - **No second MyXterm.** Another process of MyXterm would be outside of all this. [`Only`] is one for the whole Windows
//!   session, each start of MyXterm asks [`shared_elsewhere`] before it opens a window, and one that doesn't know that
//!   (an older version) is seen by its first window.
//!
//! Call [`Guard::lock`] and [`Guard::look`] on the thread of the windows, but outside of any handler of them: the system
//! answers by calling the windows back before the call returns.
//!
//! Windows, and Linux with an X server, where the helper does the first two (see `x11`). Elsewhere [`Guard::start`] says so,
//! and nothing is shared.

#![deny(unsafe_code)]

#[cfg(windows)]
#[allow(unsafe_code)]
mod alone;
#[cfg(windows)]
#[allow(unsafe_code)]
mod win;
#[cfg(windows)]
mod imp {
    pub use crate::alone::{Only, others, taken, tell};
    pub use crate::win::{Guard, build, hide_new, stretch};
}
#[cfg(target_os = "linux")]
#[path = "x11.rs"]
mod imp;

use std::path::PathBuf;
use std::time::Duration;

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::Bar;

    pub enum Guard {}
    pub enum Only {}

    pub fn stretch(_: isize, _: f32) {}
    pub fn hide_new(_: isize) {}

    impl Guard {
        pub fn start(_: super::Told, _: super::Told) -> std::io::Result<Guard> {
            Err(std::io::ErrorKind::Unsupported.into())
        }
        pub fn bars(&self, _: &[Bar]) {}
        pub fn lock(&self, _: bool) {}
        pub fn look(&self) -> super::Look {
            match *self {}
        }
    }
}

/// A window that says who is watching, and the monitor it belongs to, by the system's numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bar {
    pub window: isize,
    pub monitor: isize,
}

/// What the system says about our windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    /// No window of ours that is on the screen can be in a picture of it.
    pub hidden: bool,
    /// There is a bar, and every one is really seen.
    pub bars: bool,
    /// No other MyXterm has a window here.
    pub alone: bool,
}

/// Called on a thread of the guard's: it may only pass the word on.
pub type Told = Box<dyn Fn() + Send + Sync>;

/// Another process of MyXterm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Another {
    pub process: u32,
    /// Its program file, if the system says it.
    pub file: Option<PathBuf>,
}

/// While it lives no other MyXterm of this Windows session starts: see [`shared_elsewhere`].
pub struct Only(#[allow(dead_code)] imp::Only);

impl Only {
    /// `None`: somebody has it already. `another` is told each time a MyXterm didn't start because of it.
    pub fn take(another: Told) -> std::io::Result<Option<Only>> {
        #[cfg(any(windows, target_os = "linux"))]
        return Ok(imp::Only::take(another)?.map(Only));
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            drop(another);
            Err(std::io::ErrorKind::Unsupported.into())
        }
    }
}

/// Other processes of MyXterm with a window on this desktop, whatever their version, edition or folder. A copy whose
/// program file has another name isn't found: to MyXterm it is another program.
pub fn others() -> std::io::Result<Vec<Another>> {
    #[cfg(any(windows, target_os = "linux"))]
    return imp::others();
    #[cfg(not(any(windows, target_os = "linux")))]
    Ok(Vec::new())
}

/// Whether another MyXterm shares the screen of this session, so that this one must not open a window. That one is told.
/// Asks for `wait` before it says yes: at a restart the old process may still be on its way out.
pub fn shared_elsewhere(wait: Duration) -> bool {
    #[cfg(any(windows, target_os = "linux"))]
    {
        if !imp::taken() {
            return false;
        }
        imp::tell();
        let end = std::time::Instant::now() + wait;
        while std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(100));
            if !imp::taken() {
                return false;
            }
        }
        true
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = wait;
        false
    }
}

/// Tells the person something without a window of this process: Windows shows it in a box of its own, which goes by itself
/// after two minutes. Nothing waits for it. On Linux nothing: there the MyXterm that shares the screen says it.
pub fn say(text: &str) {
    #[cfg(windows)]
    alone::say(text, 120);
    #[cfg(not(windows))]
    let _ = text;
}

/// Windows 10 2004, the first that leaves a window out of a picture. Before, it is a black area there.
#[cfg_attr(not(windows), allow(dead_code))]
const LEAVES_OUT: u32 = 19041;

/// Whether this system can keep our windows out of a picture. Nothing is shared where it can't.
pub fn can_hide() -> bool {
    #[cfg(windows)]
    return new_enough(imp::build());
    #[cfg(not(windows))]
    return cfg!(target_os = "linux");
}

/// A build that isn't known is too old.
#[cfg_attr(not(windows), allow(dead_code))]
fn new_enough(build: Option<u32>) -> bool {
    build.is_some_and(|b| b >= LEAVES_OUT)
}

/// Makes a window of ours higher or lower by this factor. The keyboard stays where it is: a question that comes up must
/// not take it from what the person types. To be called as [`Guard::look`].
pub fn stretch(window: isize, by: f32) {
    imp::stretch(window, by);
}

/// Takes a new window of ours out of the picture before it draws anything, if there is a [`Guard`]. The guard itself
/// hears of a window a moment after it was made.
pub fn hide_new(window: isize) {
    imp::hide_new(window);
}

/// While it lives the windows are out of the picture. Dropped: they are as before.
pub struct Guard(imp::Guard);

impl Guard {
    /// `another` is told when a window of another MyXterm appears, `seen` when a new window of ours can't be hidden.
    pub fn start(another: Told, seen: Told) -> std::io::Result<Guard> {
        imp::Guard::start(another, seen).map(Guard)
    }

    /// All bars there are. They keep their input, and [`Guard::look`] keeps them at the top of their monitors, above
    /// the other windows.
    pub fn bars(&self, bars: &[Bar]) {
        self.0.bars(bars);
    }

    pub fn lock(&self, on: bool) {
        self.0.lock(on);
    }

    /// Puts right what it can, then looks.
    pub fn look(&self) -> Look {
        self.0.look()
    }
}

/// Where a bar is looked for: near both ends and in the middle, in the system's units.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn places(left: i32, top: i32, right: i32, bottom: i32) -> [(i32, i32); 3] {
    let (w, y) = (right - left, top + (bottom - top) / 2);
    [
        (left + w / 10, y),
        (left + w / 2, y),
        (right - 1 - w / 10, y),
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_windows_that_shows_our_windows_black_is_too_old() {
        for (build, yes) in [
            (None, false),
            (Some(17763), false),
            (Some(19040), false),
            (Some(19041), true),
            (Some(26200), true),
        ] {
            assert_eq!(super::new_enough(build), yes, "{build:?}");
        }
        #[cfg(windows)]
        assert!(super::imp::build().is_some_and(|b| b > 10_000));
    }

    #[test]
    fn three_places_inside() {
        for (l, t, r, b) in [(0, 0, 400, 40), (-1920, -200, -1400, -150), (5, 5, 6, 6)] {
            let p = super::places(l, t, r, b);
            assert!(
                p.iter()
                    .all(|(x, y)| (l..r).contains(x) && (t..b).contains(y)),
                "{p:?}"
            );
        }
    }
}
