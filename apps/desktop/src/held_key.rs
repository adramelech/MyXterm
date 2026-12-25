//! The key that put a command into a terminal may still be down when the terminal gets the keyboard: its repeats must
//! not run the command or answer the paste card (UI_BATCH_0.1.6_R1 M1).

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

#[cfg(test)]
mod tests {
    use super::*;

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
