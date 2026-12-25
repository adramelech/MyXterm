//! The bounded buffer between the network thread and the device callback.
//!
//! One writer, one reader, no lock and no waiting on either side. A stereo frame is one atomic word, so a reader that
//! is overtaken by the writer hears a newer frame, never half a frame, and nothing else can go wrong.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Frames the buffer holds: 1.37 s at 48 kHz, 256 KiB. More than the jitter policy keeps (about 0.35 s), so that a
/// device that takes a while to open doesn't lose the start of a sound.
pub const RING_FRAMES: usize = 1 << 16;

/// One step of 16 bits is 90 dB below full scale, and what plain dither makes of silence: no reason to keep a device
/// open. It is still played while the device is open.
const INAUDIBLE: u16 = 1;

pub(crate) struct Ring {
    frames: Box<[AtomicU32]>,
    /// Frames written since the start (never wraps in practice: 2^64 frames).
    write: AtomicU64,
    /// Nothing before this position is played any more (mute, a new format, a handover).
    floor: AtomicU64,
    /// Where the reader is, for the latency the server is told.
    read: AtomicU64,
}

fn pack(l: i16, r: i16) -> u32 {
    let [a, b] = l.to_le_bytes();
    let [c, d] = r.to_le_bytes();
    u32::from_le_bytes([a, b, c, d])
}

fn unpack(v: u32) -> [i16; 2] {
    let [a, b, c, d] = v.to_le_bytes();
    [i16::from_le_bytes([a, b]), i16::from_le_bytes([c, d])]
}

fn slot(position: u64) -> usize {
    // The remainder is below RING_FRAMES, which fits any usize.
    (position % RING_FRAMES as u64) as usize
}

impl Ring {
    pub(crate) fn new() -> Self {
        Self {
            frames: (0..RING_FRAMES).map(|_| AtomicU32::new(0)).collect(),
            write: AtomicU64::new(0),
            floor: AtomicU64::new(0),
            read: AtomicU64::new(0),
        }
    }

    /// Adds PCM bytes (`channels` 1 or 2; mono goes to both sides). Never waits: what the device hasn't taken in time
    /// is overwritten, oldest first. An incomplete frame at the end is dropped. Returns whether any sample was louder
    /// than [`INAUDIBLE`].
    pub(crate) fn push(&self, pcm: &[u8], channels: u8) -> bool {
        let start = self.write.load(Ordering::Relaxed);
        let mut at = start;
        let mut audible = false;
        let mut put = |l: i16, r: i16| {
            audible |= l.unsigned_abs() > INAUDIBLE || r.unsigned_abs() > INAUDIBLE;
            self.frames[slot(at)].store(pack(l, r), Ordering::Relaxed);
            at += 1;
        };
        if channels == 1 {
            for s in pcm.as_chunks::<2>().0 {
                let v = i16::from_le_bytes(*s);
                put(v, v);
            }
        } else {
            for [a, b, c, d] in pcm.as_chunks::<4>().0 {
                put(i16::from_le_bytes([*a, *b]), i16::from_le_bytes([*c, *d]));
            }
        }
        self.write.store(at, Ordering::Release);
        audible
    }

    /// Everything written so far is not played any more.
    pub(crate) fn clear(&self) {
        self.floor
            .fetch_max(self.write.load(Ordering::Acquire), Ordering::AcqRel);
    }

    /// Where the next block goes (for the writer).
    pub(crate) fn end(&self) -> u64 {
        self.write.load(Ordering::Acquire)
    }

    /// Nothing before `position` is played any more.
    pub(crate) fn clear_before(&self, position: u64) {
        self.floor.fetch_max(position, Ordering::AcqRel);
    }

    /// The first frame a reader at `position` can still have, and how many follow.
    pub(crate) fn readable(&self, position: u64) -> (u64, usize) {
        let write = self.write.load(Ordering::Acquire);
        let from = position
            .max(self.floor.load(Ordering::Acquire))
            .max(write.saturating_sub(RING_FRAMES as u64))
            .min(write);
        (from, (write - from) as usize)
    }

    /// Copies the frames at `position` into interleaved stereo `out`.
    pub(crate) fn copy(&self, position: u64, out: &mut [i16]) {
        for (at, frame) in (position..).zip(out.as_chunks_mut::<2>().0) {
            *frame = unpack(self.frames[slot(at)].load(Ordering::Relaxed));
        }
    }

    /// The reader is at `position` now.
    pub(crate) fn taken(&self, position: u64) {
        self.read.store(position, Ordering::Release);
    }

    /// Frames waiting for the reader.
    pub(crate) fn waiting(&self) -> usize {
        self.readable(self.read.load(Ordering::Acquire)).1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stereo(n: usize, first: i16) -> Vec<u8> {
        (0..n)
            .flat_map(|i| {
                let v = first.wrapping_add(i as i16);
                let mut b = v.to_le_bytes().to_vec();
                b.extend(v.wrapping_neg().to_le_bytes());
                b
            })
            .collect()
    }

    #[test]
    fn frames_come_out_as_they_went_in() {
        let r = Ring::new();
        assert!(r.push(&stereo(3, 7), 2));
        let (at, n) = r.readable(0);
        assert_eq!((at, n), (0, 3));
        let mut out = [0i16; 6];
        r.copy(at, &mut out);
        assert_eq!(out, [7, -7, 8, -8, 9, -9]);
        r.taken(3);
        assert_eq!(r.waiting(), 0);
        // Mono to both sides; the odd byte at the end is dropped.
        assert!(
            !r.push(&[1, 0, 0xFF, 0xFF, 9], 1),
            "one step is not audible"
        );
        let mut out = [0i16; 4];
        r.copy(3, &mut out);
        assert_eq!(out, [1, 1, -1, -1]);
        assert_eq!(r.waiting(), 2);
        assert!(!r.push(&[0; 64], 2), "all zero is not audible");
        assert!(!r.push(&[], 2));
        assert!(r.push(&[0, 0, 0, 0, 0, 0, 0xFE, 0xFF], 2), "two steps are");
        assert!(r.push(&[0, 0x80], 1), "the lowest value");
        assert!(!r.push(&[1, 2, 3], 2), "less than a frame");
    }

    #[test]
    fn a_flood_drops_the_oldest_and_stays_bounded() {
        let r = Ring::new();
        for i in 0..40 {
            r.push(&stereo(10_000, i), 2);
        }
        let (at, n) = r.readable(0);
        assert_eq!(n, RING_FRAMES);
        assert_eq!(at, 400_000 - RING_FRAMES as u64);
        r.clear();
        assert_eq!(r.readable(at), (400_000, 0));
        assert_eq!(r.waiting(), 0);
        r.push(&stereo(5, 1), 2);
        assert_eq!(r.readable(0), (400_000, 5));
    }
}
