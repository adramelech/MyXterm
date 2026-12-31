use crate::{Rect, TILE, size_ok};

/// Which tiles of a picture have changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Damage {
    width: u16,
    height: u16,
    cols: u16,
    rows: u16,
    /// Words for each row of tiles.
    words: usize,
    bits: Vec<u64>,
}

impl Damage {
    /// Nothing changed. `None` for a size no picture may have.
    pub fn new(width: u16, height: u16) -> Option<Damage> {
        if !size_ok(width, height) {
            return None;
        }
        let (cols, rows) = (width.div_ceil(TILE), height.div_ceil(TILE));
        let words = usize::from(cols).div_ceil(64);
        Some(Damage {
            width,
            height,
            cols,
            rows,
            words,
            bits: vec![0; words.saturating_mul(usize::from(rows))],
        })
    }

    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    pub fn is_empty(&self) -> bool {
        self.bits.iter().all(|w| *w == 0)
    }

    pub fn clear(&mut self) {
        self.bits.fill(0);
    }

    pub fn all(&mut self) {
        self.mark(Rect::new(0, 0, self.width, self.height));
    }

    /// The most rectangles [`Damage::take`] can give.
    pub fn most(&self) -> usize {
        usize::from(self.cols.div_ceil(2)).saturating_mul(usize::from(self.rows))
    }

    fn at(&self, col: u16, row: u16) -> (usize, u64) {
        let word = usize::from(row)
            .saturating_mul(self.words)
            .saturating_add(usize::from(col / 64));
        (word, 1u64.rotate_left(u32::from(col % 64)))
    }

    pub(crate) fn set(&mut self, col: u16, row: u16) {
        if col < self.cols && row < self.rows {
            let (word, bit) = self.at(col, row);
            if let Some(w) = self.bits.get_mut(word) {
                *w |= bit;
            }
        }
    }

    fn get(&self, col: u16, row: u16) -> bool {
        let (word, bit) = self.at(col, row);
        col < self.cols && self.bits.get(word).is_some_and(|w| w & bit != 0)
    }

    /// Marks every tile that `r` touches.
    pub fn mark(&mut self, r: Rect) {
        for (col, row) in tiles(r.cut(Rect::new(0, 0, self.width, self.height))) {
            self.set(col, row);
        }
    }

    /// Whether a tile that `r` touches is marked.
    pub fn touches(&self, r: Rect) -> bool {
        tiles(r.cut(Rect::new(0, 0, self.width, self.height))).any(|(col, row)| self.get(col, row))
    }

    /// Marks what `other` has marked. The sizes may differ: tiles this picture doesn't have are left out.
    pub fn merge(&mut self, other: &Damage) {
        if (self.cols, self.rows) == (other.cols, other.rows) {
            for (a, b) in self.bits.iter_mut().zip(&other.bits) {
                *a |= b;
            }
            return;
        }
        for row in 0..self.rows.min(other.rows) {
            for col in 0..self.cols.min(other.cols) {
                if other.get(col, row) {
                    self.set(col, row);
                }
            }
        }
    }

    /// Takes the marks of all tiles that `area` touches and appends them to `out` as rectangles of whole tiles, one
    /// row of tiles high, cut at the picture's edge. They may be larger than `area`: a tile is never sent in parts,
    /// so that no mark is left that would answer the same question again and again.
    pub fn take(&mut self, area: Rect, out: &mut Vec<Rect>) {
        let screen = Rect::new(0, 0, self.width, self.height);
        let area = area.cut(screen);
        if area.is_empty() {
            return;
        }
        let (right, bottom) = area.ends();
        let side = u32::from(TILE);
        let to = |end: u32| u16::try_from(end.div_ceil(side)).unwrap_or(u16::MAX);
        for row in area.y / TILE..to(bottom) {
            let mut run: Option<(u16, u16)> = None;
            for col in area.x / TILE..to(right) {
                if self.get(col, row) {
                    let (word, bit) = self.at(col, row);
                    if let Some(w) = self.bits.get_mut(word) {
                        *w &= !bit;
                    }
                    run = Some(run.map_or((col, 1), |(c, n)| (c, n.saturating_add(1))));
                } else if let Some(r) = run.take() {
                    out.push(strip(r, row).cut(screen));
                }
            }
            if let Some(r) = run {
                out.push(strip(r, row).cut(screen));
            }
        }
    }
}

fn strip((col, n): (u16, u16), row: u16) -> Rect {
    Rect::new(
        col.saturating_mul(TILE),
        row.saturating_mul(TILE),
        n.saturating_mul(TILE),
        TILE,
    )
}

/// The tiles a rectangle touches, row by row.
pub(crate) fn tiles(r: Rect) -> impl Iterator<Item = (u16, u16)> {
    let (right, bottom) = r.ends();
    let to = |end: u32, start: u16| {
        if r.is_empty() {
            start
        } else {
            u16::try_from(end.div_ceil(u32::from(TILE))).unwrap_or(u16::MAX)
        }
    };
    let (c0, r0) = (r.x / TILE, r.y / TILE);
    let (c1, r1) = (to(right, c0), to(bottom, r0));
    (r0..r1).flat_map(move |row| (c0..c1).map(move |col| (col, row)))
}
