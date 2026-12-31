//! The picture in the encodings a guest knows: Raw, Hextile and ZRLE (rfbproto.rst "Encodings").
//!
//! All three read the picture through a [`Tile`]: at most 64 x 64 pixels, the pointer drawn over them, already in the
//! guest's own pixel format. So an encoding knows nothing of colours, pointers and sizes.

pub mod hextile;
pub mod raw;
pub mod zrle;

use crate::pixels::Format;
use myxterm_picture::{Placed, Rect, TILE, View};

/// Pixels in a whole tile.
pub(crate) const PIXELS: usize = 64 * 64;
/// What a guest sees beyond the edge of a screen that has become smaller, if it can't change its own size.
const BEYOND: [u8; 4] = [0x40, 0x40, 0x40, 0];

/// A piece of the picture in the guest's format, row by row without gaps.
pub(crate) struct Tile {
    raw: Box<[u8; PIXELS * 4]>,
    values: Box<[u32; PIXELS]>,
    width: usize,
    len: usize,
}

impl Tile {
    pub fn new() -> Tile {
        Tile {
            raw: Box::new([0; PIXELS * 4]),
            values: Box::new([0; PIXELS]),
            width: 1,
            len: 0,
        }
    }

    /// Reads `r` (at most 64 x 64).
    pub fn load(
        &mut self,
        view: &View<'_>,
        pointer: Option<&Placed<'_>>,
        r: Rect,
        format: &Format,
    ) {
        let r = Rect::new(r.x, r.y, r.width.min(TILE), r.height.min(TILE));
        self.width = usize::from(r.width).max(1);
        self.len = self.width.saturating_mul(usize::from(r.height)).min(PIXELS);
        let bytes = self.len.saturating_mul(4);
        let raw = self.raw.get_mut(..bytes).unwrap_or(&mut []);
        let there = r.cut(Rect::new(0, 0, view.width(), view.height()));
        if there != r {
            raw.as_chunks_mut::<4>().0.fill(BEYOND);
        }
        let row = self.width.saturating_mul(4);
        // `there` begins where `r` does, or is empty.
        for (i, to) in raw
            .chunks_exact_mut(row)
            .take(usize::from(there.height))
            .enumerate()
        {
            let y = r.y.saturating_add(u16::try_from(i).unwrap_or(u16::MAX));
            let from = view.row(there, y);
            if let Some(to) = to.get_mut(..from.len()) {
                to.copy_from_slice(from);
            }
        }
        if let Some(p) = pointer {
            p.draw(r, raw);
        }
        for (v, px) in self.values.iter_mut().zip(raw.as_chunks::<4>().0) {
            *v = format.value(*px);
        }
    }

    pub fn values(&self) -> &[u32] {
        self.values.get(..self.len).unwrap_or(&[])
    }

    pub fn rows(&self) -> std::slice::ChunksExact<'_, u32> {
        self.values().chunks_exact(self.width)
    }
}

/// The parts of `r` with sides of at most `side`, row by row.
pub(crate) fn parts(r: Rect, side: u16) -> impl Iterator<Item = Rect> {
    let step = usize::from(side.max(1));
    (0..r.height).step_by(step).flat_map(move |dy| {
        (0..r.width).step_by(step).map(move |dx| {
            Rect::new(
                r.x.saturating_add(dx),
                r.y.saturating_add(dy),
                side.min(r.width.saturating_sub(dx)),
                side.min(r.height.saturating_sub(dy)),
            )
        })
    })
}

/// A rectangle's head: where, and which encoding.
pub(crate) fn head(r: Rect, encoding: i32, out: &mut Vec<u8>) {
    for v in [r.x, r.y, r.width, r.height] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out.extend_from_slice(&encoding.to_be_bytes());
}
