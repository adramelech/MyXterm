//! Pointer pictures as Windows gives them, turned into [`Pointer`]s. Pure, so that it can be tested anywhere.

use myxterm_picture::{MAX_POINTER, Pointer};

/// A picture of rows `pitch` bytes apart.
#[derive(Clone, Copy)]
pub struct Shape<'a> {
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub hot: (i32, i32),
    pub bytes: &'a [u8],
}

impl Shape<'_> {
    fn build(
        self,
        height: u32,
        mut pixel: impl FnMut(&[u8], u32, u32) -> Option<[u8; 4]>,
    ) -> Option<Pointer> {
        let side = |v: u32| {
            u16::try_from(v)
                .ok()
                .filter(|v| (1..=MAX_POINTER).contains(v))
        };
        let (w, h) = (side(self.width)?, side(height)?);
        let mut out = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
        for y in 0..u32::from(h) {
            for x in 0..u32::from(w) {
                out.extend_from_slice(&pixel(self.bytes, x, y)?);
            }
        }
        let hot = |v: i32, side: u16| u16::try_from(v.max(0)).unwrap_or(0).min(side - 1);
        Pointer::new(
            w,
            h,
            (hot(self.hot.0, w), hot(self.hot.1, h)),
            out.into_boxed_slice(),
        )
    }

    fn at(&self, x: usize, y: u32) -> usize {
        self.pitch as usize * y as usize + x
    }

    fn four(&self, bytes: &[u8], x: u32, y: u32) -> Option<[u8; 4]> {
        let at = self.at(x as usize * 4, y);
        bytes.get(at..at + 4)?.try_into().ok()
    }

    /// Blue, green, red and how opaque.
    pub fn colour(self) -> Option<Pointer> {
        self.build(self.height, |b, x, y| {
            let [blue, green, red, a] = self.four(b, x, y)?;
            // Not opaque at all would turn the screen over by its colour.
            Some(if a == 0 {
                [0; 4]
            } else {
                [blue, green, red, a]
            })
        })
    }

    /// Alpha is a mask here: 0 puts the colour there, anything else turns the screen over by it.
    pub fn masked_colour(self) -> Option<Pointer> {
        self.build(self.height, |b, x, y| {
            let [blue, green, red, a] = self.four(b, x, y)?;
            Some([blue, green, red, if a == 0 { 255 } else { 0 }])
        })
    }

    /// Two masks of one bit for each pixel, one below the other: "and" (keep the screen), then "or" (turn it over).
    pub fn two_masks(self) -> Option<Pointer> {
        let half = self.height / 2;
        self.build(half, |b, x, y| {
            let bit = |y: u32| {
                let byte = b.get(self.at(x as usize / 8, y))?;
                Some(byte & (0x80 >> (x % 8)) != 0)
            };
            Some(match (bit(y)?, bit(y + half)?) {
                (false, false) => [0, 0, 0, 255],
                (false, true) => [255; 4],
                (true, false) => [0; 4],
                (true, true) => [255, 255, 255, 0],
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes() {
        let bytes = [
            1, 2, 3, 255, 4, 5, 6, 0, 9, 9, 9, 9, //
            7, 8, 9, 128, 0, 0, 0, 255, 9, 9, 9, 9,
        ];
        let s = Shape {
            width: 2,
            height: 2,
            pitch: 12,
            hot: (1, 7),
            bytes: &bytes,
        };
        let p = s.colour().unwrap();
        assert_eq!((p.size(), p.hot()), ((2, 2), (1, 1)));
        assert_eq!(
            p.pixels(),
            [1, 2, 3, 255, 0, 0, 0, 0, 7, 8, 9, 128, 0, 0, 0, 255]
        );
        let p = s.masked_colour().unwrap();
        assert_eq!(
            p.pixels(),
            [1, 2, 3, 0, 4, 5, 6, 255, 7, 8, 9, 0, 0, 0, 0, 0]
        );
        // 10 pixels wide, one row: black, white, screen, turned over, then screen.
        let bytes = [0b0011_1111, 0b1100_0000, 0b0101_0000, 0];
        let s = Shape {
            width: 10,
            height: 2,
            pitch: 2,
            hot: (-3, 0),
            bytes: &bytes,
        };
        let p = s.two_masks().unwrap();
        assert_eq!((p.size(), p.hot()), ((10, 1), (0, 0)));
        assert_eq!(
            p.pixels()[..16],
            [
                0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 0, 255, 255, 255, 0
            ]
        );
        assert!(p.pixels()[16..].iter().all(|b| *b == 0));
    }

    #[test]
    fn nonsense_is_no_pointer() {
        let bytes = [0; 64];
        for (width, height, pitch) in [
            (0, 4, 4),
            (4, 0, 16),
            (4, 4, 17),
            (5000, 1, 4),
            (1, 257, 0),
            (u32::MAX, u32::MAX, u32::MAX),
        ] {
            let s = Shape {
                width,
                height,
                pitch,
                hot: (0, 0),
                bytes: &bytes,
            };
            assert!(s.colour().is_none(), "{width} {height}");
            assert!(s.masked_colour().is_none());
        }
        let one = Shape {
            width: 8,
            height: 1,
            pitch: 1,
            hot: (0, 0),
            bytes: &bytes,
        };
        assert!(one.two_masks().is_none());
    }
}
