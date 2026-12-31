//! MyXterm's own windows while this computer's screen is shared (SRV-102; review `VNC_SERVER_R1`, M2, M7, M9).
//!
//! - **Out of the picture.** Every top-level window of this process is excluded from capture, the ones that are there and
//!   each new one as it is made. There is no list of kinds: a new dialog can't be forgotten. The system is asked
//!   afterwards whether it did so ([`Look::hidden`]).
//! - **No input.** [`Guard::lock`] switches the windows off for keyboard, mouse and drops in the system itself, whatever
//!   the program would do with an event. Only the bars stay on.
//! - **The bar is there.** [`Guard::look`] asks the system whether each bar is visible, above the others, and what is
//!   really seen at three places of it.
//!
//! Call [`Guard::lock`] and [`Guard::look`] on the thread of the windows, but outside of any handler of them: the system
//! answers by calling the windows back before the call returns.
//!
//! Windows only. Elsewhere [`Guard::start`] says so, and nothing is shared.

#![deny(unsafe_code)]

#[cfg(windows)]
#[allow(unsafe_code)]
mod win;
#[cfg(windows)]
use win as imp;

#[cfg(not(windows))]
mod imp {
    pub enum Guard {}

    impl Guard {
        pub fn start() -> std::io::Result<Guard> {
            Err(std::io::ErrorKind::Unsupported.into())
        }
        pub fn bars(&self, _: &[isize]) {}
        pub fn lock(&self, _: bool) {}
        pub fn look(&self) -> super::Look {
            match *self {}
        }
    }
}

/// What the system says about our windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    /// No window of ours that is on the screen can be in a picture of it.
    pub hidden: bool,
    /// There is a bar, and every one is really seen.
    pub bars: bool,
}

/// While it lives the windows are out of the picture. Dropped: they are as before.
pub struct Guard(imp::Guard);

impl Guard {
    pub fn start() -> std::io::Result<Guard> {
        imp::Guard::start().map(Guard)
    }

    /// The windows that say who is watching, by the system's numbers. They stay above the others and keep their input.
    pub fn bars(&self, windows: &[isize]) {
        self.0.bars(windows);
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
#[cfg_attr(not(windows), allow(dead_code))]
fn places(left: i32, top: i32, right: i32, bottom: i32) -> [(i32, i32); 3] {
    let (w, y) = (right - left, top + (bottom - top) / 2);
    [(left + w / 10, y), (left + w / 2, y), (right - 1 - w / 10, y)]
}

#[cfg(test)]
mod tests {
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
