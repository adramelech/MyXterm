/// A part of the screen, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

/// Pixels that moved: `to.width` x `to.height` of them, from (`x`, `y`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Move {
    pub x: u16,
    pub y: u16,
    pub to: Rect,
}

impl Move {
    pub fn from(&self) -> Rect {
        Rect {
            x: self.x,
            y: self.y,
            ..self.to
        }
    }
}

impl Rect {
    pub const fn new(x: u16, y: u16, width: u16, height: u16) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    pub fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn area(self) -> u64 {
        u64::from(self.width).saturating_mul(u64::from(self.height))
    }

    /// The first column right of it and the first row below it.
    pub fn ends(self) -> (u32, u32) {
        (
            u32::from(self.x).saturating_add(u32::from(self.width)),
            u32::from(self.y).saturating_add(u32::from(self.height)),
        )
    }

    /// The part both have; empty (all zero) when there is none.
    pub fn cut(self, other: Rect) -> Rect {
        let ((ax, ay), (bx, by)) = (self.ends(), other.ends());
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let side = |end: u32, start: u16| {
            u16::try_from(end.saturating_sub(u32::from(start))).unwrap_or(u16::MAX)
        };
        let r = Rect::new(x, y, side(ax.min(bx), x), side(ay.min(by), y));
        if r.is_empty() { Rect::default() } else { r }
    }

    pub fn touches(self, other: Rect) -> bool {
        !self.cut(other).is_empty()
    }

    /// Whether it lies in a picture of this size.
    pub fn inside(self, width: u16, height: u16) -> bool {
        let (x, y) = self.ends();
        x <= u32::from(width) && y <= u32::from(height)
    }

    /// The rectangle from signed corners (`left`, `top`) to (`right`, `bottom`), cut to a picture of this size.
    pub fn from_corners(
        (left, top, right, bottom): (i32, i32, i32, i32),
        width: u16,
        height: u16,
    ) -> Rect {
        let at = |v: i32, max: u16| u16::try_from(v.clamp(0, i32::from(max))).unwrap_or(0);
        let (x, y) = (at(left, width), at(top, height));
        let r = Rect::new(
            x,
            y,
            at(right, width).saturating_sub(x),
            at(bottom, height).saturating_sub(y),
        );
        if r.is_empty() { Rect::default() } else { r }
    }
}
