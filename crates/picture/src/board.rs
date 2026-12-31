use crate::damage::tiles;
use crate::{Damage, Move, Rect, TILE, size_ok};

/// Pixels that belong to somebody else: rows from top to bottom, `stride` bytes apart, 4 bytes for each pixel (blue,
/// green, red, anything).
#[derive(Clone, Copy)]
pub struct View<'a> {
    width: u16,
    height: u16,
    stride: usize,
    pixels: &'a [u8],
}

impl<'a> View<'a> {
    /// `None` when the size is not a picture's or `pixels` is too short for it.
    pub fn new(width: u16, height: u16, stride: usize, pixels: &'a [u8]) -> Option<View<'a>> {
        let row = usize::from(width).checked_mul(4)?;
        let last = stride.checked_mul(usize::from(height.checked_sub(1)?))?;
        (size_ok(width, height) && stride >= row && pixels.len() >= last.checked_add(row)?)
            .then_some(View {
                width,
                height,
                stride,
                pixels,
            })
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    /// The bytes of `r`'s row `y` (counted from the top of the picture). Empty when the row or a part of it is outside.
    pub fn row(&self, r: Rect, y: u16) -> &'a [u8] {
        if y >= self.height || r.ends().0 > u32::from(self.width) {
            return &[];
        }
        let start = usize::from(y)
            .saturating_mul(self.stride)
            .saturating_add(usize::from(r.x).saturating_mul(4));
        let len = usize::from(r.width).saturating_mul(4);
        self.pixels
            .get(start..start.saturating_add(len))
            .unwrap_or(&[])
    }
}

/// The last picture of the screen, black at first.
pub struct Board {
    width: u16,
    height: u16,
    stride: usize,
    pixels: Vec<u8>,
}

impl Board {
    /// `None` for a size no picture may have.
    pub fn new(width: u16, height: u16) -> Option<Board> {
        if !size_ok(width, height) {
            return None;
        }
        let stride = usize::from(width).checked_mul(4)?;
        Some(Board {
            width,
            height,
            stride,
            pixels: vec![0; stride.checked_mul(usize::from(height))?],
        })
    }

    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    pub fn view(&self) -> View<'_> {
        View {
            width: self.width,
            height: self.height,
            stride: self.stride,
            pixels: &self.pixels,
        }
    }

    fn range(&self, r: Rect, y: u16) -> std::ops::Range<usize> {
        let start = usize::from(y)
            .saturating_mul(self.stride)
            .saturating_add(usize::from(r.x).saturating_mul(4));
        start..start.saturating_add(usize::from(r.width).saturating_mul(4))
    }

    /// Moves pixels, before [`Board::take`] brings what changed besides. `false` when it does not lie in the picture:
    /// then nothing is moved, and the caller marks `to` as changed.
    pub fn moved(&mut self, m: &Move) -> bool {
        if !m.to.inside(self.width, self.height) || !m.from().inside(self.width, self.height) {
            return false;
        }
        let mut one = |i: u16| {
            let from = self.range(m.from(), m.y.saturating_add(i));
            let to = self.range(m.to, m.to.y.saturating_add(i));
            self.pixels.copy_within(from, to.start);
        };
        // In the order that never reads a row that was already written.
        if m.to.y > m.y {
            (0..m.to.height).rev().for_each(&mut one);
        } else {
            (0..m.to.height).for_each(&mut one);
        }
        true
    }

    /// Compares `new` with this picture where it is said to have changed, copies the tiles that really differ and marks
    /// them in `damage`. `false` (and nothing done) when the sizes are not the same.
    pub fn take(&mut self, new: &View<'_>, changed: &[Rect], damage: &mut Damage) -> bool {
        if new.width != self.width || new.height != self.height || damage.size() != self.size() {
            return false;
        }
        let screen = Rect::new(0, 0, self.width, self.height);
        for r in changed {
            let r = r.cut(screen);
            for (col, row) in tiles(r) {
                let tile = Rect::new(
                    col.saturating_mul(TILE),
                    row.saturating_mul(TILE),
                    TILE,
                    TILE,
                )
                .cut(r);
                if self.tile(new, tile) {
                    damage.set(col, row);
                }
            }
        }
        true
    }

    /// Copies the rows from the first that differs to the last; whether there was one.
    fn tile(&mut self, new: &View<'_>, tile: Rect) -> bool {
        let mut differs = false;
        for y in (0..tile.height).map(|i| tile.y.saturating_add(i)) {
            let range = self.range(tile, y);
            let (Some(old), new) = (self.pixels.get_mut(range), new.row(tile, y)) else {
                return differs;
            };
            if old.len() == new.len() && old != new {
                old.copy_from_slice(new);
                differs = true;
            }
        }
        differs
    }

    /// Paints `r` in one colour (blue, green, red), for what a guest may not see.
    pub fn cover(&mut self, r: Rect, colour: [u8; 3], damage: &mut Damage) {
        let r = r.cut(Rect::new(0, 0, self.width, self.height));
        let pixel = [colour[0], colour[1], colour[2], 255];
        for (col, row) in tiles(r) {
            let tile = Rect::new(
                col.saturating_mul(TILE),
                row.saturating_mul(TILE),
                TILE,
                TILE,
            )
            .cut(r);
            let mut differs = false;
            for y in (0..tile.height).map(|i| tile.y.saturating_add(i)) {
                let range = self.range(tile, y);
                if let Some(old) = self.pixels.get_mut(range) {
                    let (old, _) = old.as_chunks_mut::<4>();
                    differs |= old.iter().any(|p| *p != pixel);
                    old.fill(pixel);
                }
            }
            if differs {
                damage.set(col, row);
            }
        }
    }
}
