//! Raw: every pixel, row by row.

use super::Tile;
use crate::pixels::Format;
use myxterm_picture::{Placed, Rect, View};

pub(crate) fn encode(
    tile: &mut Tile,
    view: &View<'_>,
    pointer: Option<&Placed<'_>>,
    r: Rect,
    format: &Format,
    out: &mut Vec<u8>,
) {
    out.reserve(
        usize::from(r.width)
            .saturating_mul(usize::from(r.height))
            .saturating_mul(format.bytes()),
    );
    // Rows go over the whole rectangle, so it is read in pieces one pixel high.
    for y in (0..r.height).map(|i| r.y.saturating_add(i)) {
        for part in super::parts(Rect::new(r.x, y, r.width, 1), myxterm_picture::TILE) {
            tile.load(view, pointer, part, format);
            for v in tile.values() {
                format.put(*v, out);
            }
        }
    }
}
