//! How much sound is kept ahead of the device: IronRDP's jitter and drift policy as the player's, with the length of
//! the server's blocks taken into account.
//!
//! A module of its own so that `tests/jitter_no_alloc.rs` can run it under a counting allocator (the helper itself has
//! the capped one).

use ironrdp_rdpsnd::playout::{Period, PlayoutController, stretch};
use myxterm_rdp_sound::{Playout, Step};
use std::time::Duration;

/// More hides more network jitter and lags further behind the picture. Proposed, not measured.
const TARGET: u32 = 120;
/// What must be left when the next block comes, for a block that is late (ms). Proposed, not measured.
const MARGIN: u32 = 80;

/// The policy steers the mean of what waits. That mean swings by one block: it is a block higher right after one came
/// than right before the next. So the target is half a block and the margin, and the two moments where the level says
/// little about that swing are handled here: the start waits for a whole block and the margin (or for the margin's
/// time, when no more comes), and a skip to the present leaves as much.
#[derive(Default)]
pub struct Jitter {
    policy: Option<PlayoutController>,
    rate: u32,
    /// Frames that arrive at once.
    block: usize,
    /// The block length changed: a policy for the new one takes over as soon as it can without a gap.
    resized: bool,
    playing: bool,
    /// Frames the device asked for since the first of the waiting sound came.
    waited: usize,
}

impl Jitter {
    fn frames(&self, ms: u32) -> usize {
        (u64::from(self.rate) * u64::from(ms) / 1000) as usize
    }

    fn target(&self) -> usize {
        self.frames(TARGET)
            .max(self.block / 2 + self.frames(MARGIN))
    }

    /// Enough for the wait until the next block, whenever the last one came.
    fn whole(&self) -> usize {
        self.block + self.frames(MARGIN)
    }

    fn policy(&self) -> PlayoutController {
        let rate = u64::from(self.rate.max(1));
        let target = Duration::from_micros(self.target() as u64 * 1_000_000 / rate);
        PlayoutController::new(self.rate, target)
    }
}

impl Playout for Jitter {
    fn restart(&mut self, rate: u32, block: usize) -> usize {
        *self = Self {
            rate,
            block,
            ..Self::default()
        };
        self.policy = Some(self.policy());
        // The policy's own tolerance above the target; never less than the newest block.
        (self.target() * 5 / 4).max(block)
    }

    fn resize(&mut self, block: usize) {
        self.block = block;
        self.resized = true;
    }

    fn next(&mut self, buffered: usize, requested: usize) -> Step {
        let enough = buffered >= self.target().max(requested);
        // A new policy starts at once when there is enough, and otherwise interrupts.
        if self.resized && (enough || !self.playing) {
            self.resized = false;
            self.policy = Some(self.policy());
        }
        let whole = self.whole();
        if !self.playing {
            self.waited = if buffered == 0 {
                0
            } else {
                self.waited.saturating_add(requested)
            };
            if enough && buffered < whole && self.waited < self.frames(MARGIN) {
                return Step::Silence;
            }
        }
        let Some(policy) = &mut self.policy else {
            return Step::Silence;
        };
        let step = match policy.next_period(buffered, requested) {
            Period::Silence => return Step::Silence,
            Period::Play { skip, consume } => Step::Play {
                skip: skip.min(buffered.saturating_sub(consume + whole)),
                consume,
            },
            Period::Underrun { consume } => Step::Underrun { consume },
        };
        self.playing = matches!(step, Step::Play { .. });
        self.waited = 0;
        step
    }

    fn stretch(&self, input: &[i16], output: &mut [i16]) {
        stretch(input, 2, output);
    }
}
