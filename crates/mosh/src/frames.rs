//! The server's screens we still have, by their numbers. The newest is never dropped: so there is always a screen that
//! we confirmed and that the server can start from again.
#![deny(clippy::indexing_slicing, clippy::arithmetic_side_effects)]

use crate::limits::{MAX_FRAME_BYTES, MAX_FRAMES};
use crate::screen::{Frame, Screen};

pub(crate) struct Frames {
    /// Rising numbers, never empty.
    kept: Vec<(u64, Frame)>,
    spare: Vec<Frame>,
}

impl Frames {
    /// Begins with state 0.
    pub(crate) fn new(screen: &mut Screen) -> Frames {
        let mut f = Frames {
            kept: Vec::with_capacity(MAX_FRAMES + 1),
            spare: (0..=MAX_FRAMES).map(|_| Screen::frame()).collect(),
        };
        f.add(0, 0, screen);
        f
    }

    pub(crate) fn newest(&self) -> u64 {
        self.kept.last().map_or(0, |(n, _)| *n)
    }

    /// The screen, and how many newer ones there are.
    pub(crate) fn get(&self, number: u64) -> Option<(&Frame, usize)> {
        let mut from_newest = self.kept.iter().rev().zip(0..);
        from_newest.find_map(|((n, frame), newer)| (*n == number).then_some((frame, newer)))
    }

    /// Keeps the screen as the newest. The server won't start from older ones than `drop_before` any more, so those go
    /// first; only what is left counts as too many. Then the second newest goes and the oldest stays: with it a needed
    /// one was lost in 8 of 5,024 steps at 10 % loss, and never at 0, 30 and 50 % (W 7).
    pub(crate) fn add(&mut self, number: u64, drop_before: u64, screen: &mut Screen) {
        let mut frame = self.spare.pop().unwrap_or_else(Screen::frame);
        screen.keep(&mut frame);
        self.kept.push((number, frame));
        while self.kept.len() > 1 && self.kept.first().is_some_and(|k| k.0 < drop_before) {
            let (_, frame) = self.kept.remove(0);
            self.free(frame, screen);
        }
        while self.kept.len() > 1
            && (self.kept.len() > MAX_FRAMES || self.bytes() > MAX_FRAME_BYTES)
        {
            let (_, frame) = self.kept.remove(self.kept.len().saturating_sub(2));
            self.free(frame, screen);
        }
    }

    fn free(&mut self, mut frame: Frame, screen: &mut Screen) {
        screen.forget(&mut frame);
        self.spare.push(frame);
    }

    pub(crate) fn len(&self) -> usize {
        self.kept.len()
    }

    pub(crate) fn bytes(&self) -> usize {
        self.kept.iter().map(|(_, f)| f.bytes()).sum()
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::arithmetic_side_effects)]
mod tests {
    use super::*;
    use crate::limits::{MAX_COLS, MAX_ROWS};

    fn numbers(f: &Frames) -> Vec<u64> {
        f.kept.iter().map(|(n, _)| *n).collect()
    }

    #[test]
    fn keeps_the_oldest_and_the_newest() {
        let mut s = Screen::blank(80, 24);
        let mut f = Frames::new(&mut s);
        for n in 1..=7 {
            f.add(n, 0, &mut s);
        }
        assert_eq!(numbers(&f), [0, 1, 2, 3, 4, 5, 6, 7]);
        f.add(8, 0, &mut s);
        f.add(9, 0, &mut s);
        assert_eq!(numbers(&f), [0, 1, 2, 3, 4, 5, 6, 9]);
        assert_eq!(f.get(6).map(|(_, d)| d), Some(1));
        assert!(f.get(8).is_none());
        // The old ones make room first: 9 is still needed.
        f.add(10, 5, &mut s);
        assert_eq!(numbers(&f), [5, 6, 9, 10]);
        f.add(11, u64::MAX, &mut s);
        assert_eq!((numbers(&f), f.newest()), (vec![11], 11));
    }

    #[test]
    fn the_memory_bound_holds_and_the_newest_stays() {
        let mut s = Screen::blank(MAX_COLS, MAX_ROWS);
        let mut f = Frames::new(&mut s);
        // Eight combining characters on every cell: more than the cells themselves.
        let row = "e\u{301}\u{301}\u{301}\u{301}\u{301}\u{301}\u{301}\u{301}\u{301}"
            .repeat(usize::from(MAX_COLS));
        for n in 1..=20 {
            s.feed(b"\x1b[H", &mut |_| {});
            for _ in 0..MAX_ROWS {
                s.feed(row.as_bytes(), &mut |_| {});
            }
            f.add(n, 0, &mut s);
            assert!(f.bytes() <= MAX_FRAME_BYTES, "{} at {n}", f.bytes());
            assert_eq!(f.newest(), n);
        }
    }
}
