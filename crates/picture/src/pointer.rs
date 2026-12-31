use crate::Rect;

/// The longest side of a pointer.
pub const MAX_POINTER: u16 = 256;

/// The mouse pointer's picture: 4 bytes for each pixel (blue, green, red, how opaque). A pixel that is not opaque at
/// all turns the screen under it over (exclusive or) by its colour; black leaves the screen as it is. So one format
/// holds soft pointers and the old kind that inverts, such as the bar over text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pointer {
    width: u16,
    height: u16,
    hot_x: u16,
    hot_y: u16,
    pixels: Box<[u8]>,
}

impl Pointer {
    /// `None` unless `pixels` holds exactly `width * height * 4` bytes and no side is longer than [`MAX_POINTER`].
    pub fn new(
        width: u16,
        height: u16,
        (hot_x, hot_y): (u16, u16),
        pixels: Box<[u8]>,
    ) -> Option<Pointer> {
        let len = usize::from(width)
            .checked_mul(usize::from(height))?
            .checked_mul(4)?;
        (len > 0
            && width <= MAX_POINTER
            && height <= MAX_POINTER
            && pixels.len() == len
            && hot_x < width
            && hot_y < height)
            .then_some(Pointer {
                width,
                height,
                hot_x,
                hot_y,
                pixels,
            })
    }

    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    pub fn hot(&self) -> (u16, u16) {
        (self.hot_x, self.hot_y)
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }
}

/// A pointer and the pixel of the screen it points at (which may lie outside).
#[derive(Clone, Copy)]
pub struct Placed<'a> {
    pub pointer: &'a Pointer,
    pub x: i32,
    pub y: i32,
}

impl Placed<'_> {
    fn corner(&self) -> (i32, i32) {
        (
            self.x.saturating_sub(i32::from(self.pointer.hot_x)),
            self.y.saturating_sub(i32::from(self.pointer.hot_y)),
        )
    }

    /// Left, top, right and bottom, wherever the screen ends.
    pub fn corners(&self) -> (i32, i32, i32, i32) {
        let (left, top) = self.corner();
        (
            left,
            top,
            left.saturating_add(i32::from(self.pointer.width)),
            top.saturating_add(i32::from(self.pointer.height)),
        )
    }

    /// What it covers of a screen of this size.
    pub fn covers(&self, width: u16, height: u16) -> Rect {
        Rect::from_corners(self.corners(), width, height)
    }

    /// Draws the part that falls on `r` into `pixels`, which hold just `r` (`r.width * 4` bytes for each row).
    pub fn draw(&self, r: Rect, pixels: &mut [u8]) {
        let (left, top) = self.corner();
        let (right, bottom) = r.ends();
        let part = self.covers(
            u16::try_from(right).unwrap_or(u16::MAX),
            u16::try_from(bottom).unwrap_or(u16::MAX),
        );
        let part = part.cut(r);
        let own = |at: u16, corner: i32| {
            usize::try_from(i32::from(at).saturating_sub(corner)).unwrap_or(usize::MAX)
        };
        let (from_x, to_x) = (
            own(part.x, left),
            usize::from(part.x.saturating_sub(r.x)).saturating_mul(4),
        );
        for y in (0..part.height).map(|i| part.y.saturating_add(i)) {
            let from = own(y, top)
                .saturating_mul(usize::from(self.pointer.width))
                .saturating_add(from_x)
                .saturating_mul(4);
            let to = usize::from(y.saturating_sub(r.y))
                .saturating_mul(usize::from(r.width))
                .saturating_mul(4)
                .saturating_add(to_x);
            let len = usize::from(part.width).saturating_mul(4);
            if let (Some(src), Some(dst)) = (
                self.pointer.pixels.get(from..from.saturating_add(len)),
                pixels.get_mut(to..to.saturating_add(len)),
            ) {
                let (dst, _) = dst.as_chunks_mut::<4>();
                for (d, s) in dst.iter_mut().zip(src.as_chunks::<4>().0) {
                    blend(d, *s);
                }
            }
        }
    }
}

fn blend(d: &mut [u8; 4], [b, g, r, a]: [u8; 4]) {
    for (d, s) in d.iter_mut().zip([b, g, r]) {
        *d = match a {
            0 => *d ^ s,
            255 => s,
            _ => {
                let sum = u32::from(s)
                    .saturating_mul(u32::from(a))
                    .saturating_add(
                        u32::from(*d).saturating_mul(255u32.saturating_sub(u32::from(a))),
                    )
                    .saturating_add(127);
                u8::try_from(sum / 255).unwrap_or(255)
            }
        };
    }
}
