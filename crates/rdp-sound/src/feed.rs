//! The device side: what the sound device's callback calls.
//!
//! [`Feed::render`] allocates nothing, takes no lock and makes no system call.

use crate::player::Shared;
use std::sync::Arc;

/// Most output frames rendered in one step; longer device periods are cut into steps.
const STEP_FRAMES: usize = 1024;
/// Device rates outside this are refused: nothing real has them, and the buffers below are sized for them.
pub(crate) const DEVICE_RATES: std::ops::RangeInclusive<u32> = 8_000..=384_000;
/// Input frames one step may take: 1024 frames at 8 kHz of a 48 kHz stream are 6144, plus the drift correction.
const SCRATCH_FRAMES: usize = 8192;

/// What a [`Playout`] does with one device period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Silence; nothing is taken (the buffer fills).
    Silence,
    /// Drop `skip` frames, then play `consume` frames over the whole period.
    Play { skip: usize, consume: usize },
    /// Play the last `consume` frames, then silence.
    Underrun { consume: usize },
}

/// The jitter and drift policy. Called in the device callback: it must not allocate, lock or wait.
pub trait Playout: Send {
    /// A stream of `rate` frames per second starts. `block` frames arrive at once, and then nothing for as long as they
    /// last. Returns how many frames may wait at the start: what is older is dropped, so that a device that opens
    /// slowly doesn't leave the sound behind the picture.
    fn restart(&mut self, rate: u32, block: usize) -> usize;
    /// The blocks are longer or shorter now. No reason to interrupt the sound.
    fn resize(&mut self, block: usize);
    /// `buffered` frames wait, the period needs `requested` of them.
    fn next(&mut self, buffered: usize, requested: usize) -> Step;
    /// Fits interleaved stereo `input` to the length of `output`.
    fn stretch(&self, input: &[i16], output: &mut [i16]);
}

/// The reader of the buffer, owned by the open device.
pub struct Feed {
    shared: Arc<Shared>,
    playout: Box<dyn Playout>,
    position: u64,
    device_rate: u32,
    /// The stream's rate the playout was started for (0: none yet).
    rate: u32,
    /// The block length it knows.
    block: u32,
    /// What the last division by the device rate left over, so rates don't drift apart by rounding.
    rest: u64,
    scratch: Box<[i16]>,
}

impl Feed {
    pub(crate) fn new(
        shared: Arc<Shared>,
        playout: Box<dyn Playout>,
        device_rate: u32,
    ) -> Option<Self> {
        if !DEVICE_RATES.contains(&device_rate) {
            return None;
        }
        Some(Self {
            shared,
            playout,
            position: 0,
            device_rate,
            rate: 0,
            block: 0,
            rest: 0,
            scratch: vec![0; SCRATCH_FRAMES * 2].into(),
        })
    }

    /// The most frames [`fill`] and [`Feed::render`] handle in one step.
    pub const STEP: usize = STEP_FRAMES;

    /// Fills interleaved stereo `out` with the next sound, or silence.
    pub fn render(&mut self, out: &mut [i16]) {
        for step in out.chunks_mut(STEP_FRAMES * 2) {
            self.step(step);
        }
        self.shared.ring.taken(self.position);
    }

    fn step(&mut self, out: &mut [i16]) {
        let (from, mut buffered) = self.shared.ring.readable(self.position);
        self.position = from;
        let rate = self.shared.rate();
        if self.shared.closed() {
            // This device is being closed; what arrives now is for the next one.
            return out.fill(0);
        }
        if self.shared.muted() || rate == 0 {
            // Muted: what is there is thrown away, so unmuting never plays the past.
            self.position = from + buffered as u64;
            self.rate = 0;
            out.fill(0);
            return;
        }
        let block = self.shared.block();
        if rate == self.rate && block != self.block {
            self.block = block;
            self.playout.resize(block as usize);
        }
        if rate != self.rate {
            self.rate = rate;
            self.block = block;
            self.rest = 0;
            let most = self.playout.restart(rate, block as usize);
            let late = buffered.saturating_sub(most);
            self.position += late as u64;
            buffered -= late;
        }
        let frames = out.len() / 2;
        let scaled = frames as u64 * u64::from(rate) + self.rest;
        let requested = (scaled / u64::from(self.device_rate)) as usize;
        self.rest = scaled % u64::from(self.device_rate);
        if requested == 0 {
            out.fill(0);
            return;
        }
        match self.playout.next(buffered, requested) {
            Step::Silence => out.fill(0),
            Step::Play { skip, consume } => {
                let skip = skip.min(buffered);
                self.position += skip as u64;
                self.take(consume.min(buffered - skip), out);
            }
            Step::Underrun { consume } => {
                let consume = consume.min(buffered).min(requested);
                let sound = frames * consume / requested;
                let (head, tail) = out.split_at_mut(sound * 2);
                self.take(consume, head);
                tail.fill(0);
            }
        }
    }

    fn take(&mut self, frames: usize, out: &mut [i16]) {
        let frames = frames.min(SCRATCH_FRAMES);
        let input = &mut self.scratch[..frames * 2];
        self.shared.ring.copy(self.position, input);
        self.position += frames as u64;
        if frames == 0 || out.is_empty() {
            out.fill(0);
        } else {
            self.playout.stretch(input, out);
        }
    }
}

/// Fills a device buffer of any sample type and channel count: left and right to the first two channels, silence to
/// the rest; a one-channel device gets the mean. `scratch` must hold [`Feed::STEP`] stereo frames.
pub fn fill<T: Copy>(
    feed: &mut Feed,
    out: &mut [T],
    channels: usize,
    scratch: &mut [i16],
    sample: impl Fn(i16) -> T,
) {
    let zero = sample(0);
    let step = scratch.len() / 2;
    if channels == 0 || step == 0 {
        return out.fill(zero);
    }
    for part in out.chunks_mut(step * channels) {
        let frames = part.len() / channels;
        let stereo = &mut scratch[..frames * 2];
        feed.render(stereo);
        let (whole, tail) = part.split_at_mut(frames * channels);
        for (frame, s) in whole
            .chunks_exact_mut(channels)
            .zip(stereo.as_chunks::<2>().0)
        {
            if let [one] = frame {
                // The mean of two i16 is an i16.
                *one = sample(((i32::from(s[0]) + i32::from(s[1])) / 2) as i16);
            } else {
                frame.fill(zero);
                frame[0] = sample(s[0]);
                frame[1] = sample(s[1]);
            }
        }
        tail.fill(zero);
    }
}
