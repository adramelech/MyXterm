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
    use super::Bar;

    pub enum Guard {}

    pub fn stretch(_: isize, _: f32) {}

    impl Guard {
        pub fn start() -> std::io::Result<Guard> {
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
}

/// Makes a window of ours higher or lower by this factor. The keyboard stays where it is: a question that comes up must
/// not take it from what the person types. To be called as [`Guard::look`].
pub fn stretch(window: isize, by: f32) {
    imp::stretch(window, by);
}

/// While it lives the windows are out of the picture. Dropped: they are as before.
pub struct Guard(imp::Guard);

impl Guard {
    pub fn start() -> std::io::Result<Guard> {
        imp::Guard::start().map(Guard)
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
#[cfg_attr(not(windows), allow(dead_code))]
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
