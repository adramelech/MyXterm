//! The app's copy of one remote desktop: BGRA pixels plus the damage since the UI last looked.
//!
//! Bounded: the size is checked against [`MAX_PIXELS`] and friends before anything is allocated,
//! the pixel buffer is allocated once per desktop size, and damage is a fixed array of [`MAX_RECTS`] rects that
//! collapses to "everything" when it overflows. Writing a rect and taking the damage allocate nothing.

/// Largest desktop accepted from a server or requested by the app (RDP_EMBED_R1 Q3.11, proposed numbers).
pub const MAX_WIDTH: u16 = 8192;
pub const MAX_HEIGHT: u16 = 8192;
pub const MAX_PIXELS: usize = 8192 * 4320;

/// Pixel rectangle, exclusive right/bottom.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Rect {
    pub fn right(&self) -> u32 {
        u32::from(self.x) + u32::from(self.w)
    }
    pub fn bottom(&self) -> u32 {
        u32::from(self.y) + u32::from(self.h)
    }
    pub fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }
    pub fn intersects(&self, o: &Rect) -> bool {
        !self.is_empty()
            && !o.is_empty()
            && u32::from(self.x) < o.right()
            && u32::from(o.x) < self.right()
            && u32::from(self.y) < o.bottom()
            && u32::from(o.y) < self.bottom()
    }
    fn union(&self, o: &Rect) -> Rect {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        let r = self.right().max(o.right());
        let b = self.bottom().max(o.bottom());
        Rect {
            x,
            y,
            w: (r - u32::from(x)) as u16,
            h: (b - u32::from(y)) as u16,
        }
    }
    fn touches(&self, o: &Rect) -> bool {
        u32::from(self.x) <= o.right()
            && u32::from(o.x) <= self.right()
            && u32::from(self.y) <= o.bottom()
            && u32::from(o.y) <= self.bottom()
    }
}

pub const MAX_RECTS: usize = 32;

/// Damage since the last [`Framebuffer::take_damage`]: up to [`MAX_RECTS`] rects, or the whole desktop.
#[derive(Clone, Copy, Debug)]
pub struct Damage {
    rects: [Rect; MAX_RECTS],
    len: usize,
    full: bool,
}

impl Default for Damage {
    fn default() -> Damage {
        Damage {
            rects: [Rect::default(); MAX_RECTS],
            len: 0,
            full: false,
        }
    }
}

impl Damage {
    pub fn is_empty(&self) -> bool {
        !self.full && self.len == 0
    }
    pub fn is_full(&self) -> bool {
        self.full
    }
    /// The damaged rects (empty when [`Damage::is_full`]).
    pub fn rects(&self) -> &[Rect] {
        if self.full {
            &[]
        } else {
            &self.rects[..self.len]
        }
    }
    pub fn mark_full(&mut self) {
        self.full = true;
        self.len = 0;
    }
    /// Adds `r`, merging it into a rect it touches; on overflow the damage becomes "everything".
    pub fn add(&mut self, r: Rect) {
        if self.full || r.is_empty() {
            return;
        }
        // Fold every rect `r` touches into it (merging can make it touch more), then store the result.
        let mut merged = r;
        let mut i = 0;
        while i < self.len {
            if self.rects[i].touches(&merged) {
                merged = merged.union(&self.rects[i]);
                self.len -= 1;
                self.rects[i] = self.rects[self.len];
                i = 0;
                continue;
            }
            i += 1;
        }
        let r = merged;
        if self.len == MAX_RECTS {
            self.mark_full();
            return;
        }
        self.rects[self.len] = r;
        self.len += 1;
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum FbError {
    TooLarge,
    OutOfBounds,
    BadLength,
}

impl std::fmt::Display for FbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            FbError::TooLarge => "desktop size above the limit",
            FbError::OutOfBounds => "rectangle outside the desktop",
            FbError::BadLength => "pixel data does not match the rectangle",
        })
    }
}

impl std::error::Error for FbError {}

pub fn check_size(width: u16, height: u16) -> Result<(), FbError> {
    if width == 0
        || height == 0
        || width > MAX_WIDTH
        || height > MAX_HEIGHT
        || usize::from(width) * usize::from(height) > MAX_PIXELS
    {
        return Err(FbError::TooLarge);
    }
    Ok(())
}

#[derive(Default)]
pub struct Framebuffer {
    width: u16,
    height: u16,
    data: Vec<u8>,
    damage: Damage,
    /// Bumped on every reallocation, so the UI knows its textures are stale.
    generation: u64,
}

impl std::fmt::Debug for Framebuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Framebuffer({}x{})", self.width, self.height)
    }
}

impl Framebuffer {
    pub fn width(&self) -> u16 {
        self.width
    }
    pub fn height(&self) -> u16 {
        self.height
    }
    pub fn stride(&self) -> usize {
        usize::from(self.width) * 4
    }
    pub fn data(&self) -> &[u8] {
        &self.data
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Reallocates for a new desktop size (black), everything damaged.
    pub fn resize(&mut self, width: u16, height: u16) -> Result<(), FbError> {
        check_size(width, height)?;
        let len = usize::from(width) * usize::from(height) * 4;
        if width != self.width || height != self.height {
            self.data = vec![0; len];
            self.width = width;
            self.height = height;
            self.generation += 1;
        } else {
            self.data.fill(0);
        }
        self.damage.mark_full();
        Ok(())
    }

    /// A new size for the same desktop (the server resized it): the picture so far stays where the two sizes
    /// overlap, from the top-left corner, and the rest is black, until the server repaints. Never a black pane while
    /// waiting for that repaint (RC1 S11.04). Everything is damaged.
    pub fn resize_keeping(&mut self, width: u16, height: u16) -> Result<(), FbError> {
        check_size(width, height)?;
        if width != self.width || height != self.height {
            let (new_stride, old_stride) = (usize::from(width) * 4, self.stride());
            let mut data = vec![0; new_stride * usize::from(height)];
            let row = new_stride.min(old_stride);
            for y in 0..usize::from(height.min(self.height)) {
                data[y * new_stride..y * new_stride + row]
                    .copy_from_slice(&self.data[y * old_stride..y * old_stride + row]);
            }
            self.data = data;
            self.width = width;
            self.height = height;
            self.generation += 1;
        }
        self.damage.mark_full();
        Ok(())
    }

    /// Checks a rect against the desktop before any byte of it is read.
    pub fn check_rect(&self, r: Rect) -> Result<(), FbError> {
        if r.is_empty() || r.right() > u32::from(self.width) || r.bottom() > u32::from(self.height)
        {
            return Err(FbError::OutOfBounds);
        }
        Ok(())
    }

    /// Copies tightly packed BGRA rows for `r` into the desktop and records the damage.
    pub fn write_rect(&mut self, r: Rect, pixels: &[u8]) -> Result<(), FbError> {
        self.check_rect(r)?;
        let row = usize::from(r.w) * 4;
        if pixels.len() != row * usize::from(r.h) {
            return Err(FbError::BadLength);
        }
        let stride = self.stride();
        for (i, src) in pixels.chunks_exact(row).enumerate() {
            let start = (usize::from(r.y) + i) * stride + usize::from(r.x) * 4;
            self.data[start..start + row].copy_from_slice(src);
        }
        self.damage.add(r);
        Ok(())
    }

    /// The damage so far, cleared. Copying a fixed array: no allocation.
    pub fn take_damage(&mut self) -> Damage {
        std::mem::take(&mut self.damage)
    }

    /// Everything must be redrawn (a hidden tab shown again).
    pub fn damage_all(&mut self) {
        self.damage.mark_full();
    }

    /// Copies the `r` part of the desktop into `out` as tightly packed BGRA rows (a UI texture tile).
    pub fn copy_rect(&self, r: Rect, out: &mut [u8]) -> Result<(), FbError> {
        self.check_rect(r)?;
        let row = usize::from(r.w) * 4;
        if out.len() != row * usize::from(r.h) {
            return Err(FbError::BadLength);
        }
        let stride = self.stride();
        for (i, dst) in out.chunks_exact_mut(row).enumerate() {
            let start = (usize::from(r.y) + i) * stride + usize::from(r.x) * 4;
            dst.copy_from_slice(&self.data[start..start + row]);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u16, y: u16, w: u16, h: u16) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn sizes_are_bounded() {
        assert!(check_size(1920, 1080).is_ok());
        assert!(check_size(8192, 4320).is_ok());
        assert_eq!(check_size(0, 10), Err(FbError::TooLarge));
        assert_eq!(check_size(8193, 100), Err(FbError::TooLarge));
        assert_eq!(check_size(8192, 8192), Err(FbError::TooLarge));
    }

    #[test]
    fn rects_outside_the_desktop_and_bad_lengths_are_refused() {
        let mut fb = Framebuffer::default();
        fb.resize(100, 50).unwrap();
        let _ = fb.take_damage();
        assert_eq!(
            fb.write_rect(rect(90, 0, 11, 1), &[0; 44]),
            Err(FbError::OutOfBounds)
        );
        assert_eq!(
            fb.write_rect(rect(0, 49, 1, 2), &[0; 8]),
            Err(FbError::OutOfBounds)
        );
        assert_eq!(
            fb.write_rect(rect(u16::MAX, 0, 2, 1), &[0; 8]),
            Err(FbError::OutOfBounds)
        );
        assert_eq!(
            fb.write_rect(rect(0, 0, 0, 1), &[]),
            Err(FbError::OutOfBounds)
        );
        assert_eq!(
            fb.write_rect(rect(0, 0, 2, 2), &[0; 15]),
            Err(FbError::BadLength)
        );
        // Nothing was damaged by refused writes.
        assert!(fb.take_damage().is_empty());
    }

    #[test]
    fn written_pixels_land_at_the_right_place_and_are_damaged() {
        let mut fb = Framebuffer::default();
        fb.resize(4, 3).unwrap();
        assert!(fb.take_damage().is_full());
        let px: Vec<u8> = (1..=16).collect();
        fb.write_rect(rect(1, 1, 2, 2), &px).unwrap();
        let s = fb.stride();
        assert_eq!(&fb.data()[s + 4..s + 12], &px[..8]);
        assert_eq!(&fb.data()[2 * s + 4..2 * s + 12], &px[8..]);
        assert_eq!(&fb.data()[..4], &[0; 4]);
        let d = fb.take_damage();
        assert_eq!(d.rects(), &[rect(1, 1, 2, 2)]);
        let mut out = vec![0u8; 16];
        fb.copy_rect(rect(1, 1, 2, 2), &mut out).unwrap();
        assert_eq!(out, px);
        assert!(fb.take_damage().is_empty());
    }

    #[test]
    fn damage_merges_touching_rects_and_collapses_on_overflow() {
        let mut d = Damage::default();
        d.add(rect(0, 0, 10, 10));
        d.add(rect(10, 0, 10, 10));
        assert_eq!(d.rects(), &[rect(0, 0, 20, 10)]);
        d.add(rect(100, 100, 5, 5));
        assert_eq!(d.rects().len(), 2);
        // A rect bridging both merges all three.
        d.add(rect(15, 5, 90, 96));
        assert_eq!(d.rects().len(), 1);
        assert_eq!(d.rects()[0], rect(0, 0, 105, 105));

        let mut d = Damage::default();
        for i in 0..MAX_RECTS as u16 {
            d.add(rect(i * 3, 0, 1, 1));
        }
        assert_eq!(d.rects().len(), MAX_RECTS);
        assert!(!d.is_full());
        d.add(rect(1000, 1000, 1, 1));
        assert!(d.is_full());
        assert!(d.rects().is_empty());
    }

    /// RC1 S11.04: a resize of the same desktop keeps the picture where old and new overlap (growing and
    /// shrinking, several times in a row); a new desktop (`resize`) starts black.
    #[test]
    fn a_desktop_resize_keeps_the_overlapping_picture() {
        let mut fb = Framebuffer::default();
        fb.resize(4, 3).unwrap();
        let px: Vec<u8> = (0..4 * 3 * 4).map(|i| i as u8 + 1).collect();
        fb.write_rect(rect(0, 0, 4, 3), &px).unwrap();
        let _ = fb.take_damage();
        let g = fb.generation();
        // Wider and shorter.
        fb.resize_keeping(6, 2).unwrap();
        assert_eq!((fb.width(), fb.height()), (6, 2));
        assert_eq!(fb.generation(), g + 1);
        assert!(fb.take_damage().is_full());
        for y in 0..2usize {
            assert_eq!(&fb.data()[y * 24..y * 24 + 16], &px[y * 16..y * 16 + 16]);
            assert!(fb.data()[y * 24 + 16..y * 24 + 24].iter().all(|b| *b == 0));
        }
        // Narrower and taller: the kept part again, black below.
        fb.resize_keeping(2, 4).unwrap();
        for y in 0..2usize {
            assert_eq!(&fb.data()[y * 8..y * 8 + 8], &px[y * 16..y * 16 + 8]);
        }
        assert!(fb.data()[16..].iter().all(|b| *b == 0));
        // The same size again changes nothing but the damage.
        let before = fb.data().to_vec();
        fb.resize_keeping(2, 4).unwrap();
        assert_eq!(fb.data(), &before[..]);
        assert!(fb.take_damage().is_full());
        // Sizes are still bounded, and a new desktop is black.
        assert!(fb.resize_keeping(0, 4).is_err());
        fb.resize(2, 4).unwrap();
        assert!(fb.data().iter().all(|b| *b == 0));
    }

    #[test]
    fn same_size_resize_keeps_the_allocation() {
        let mut fb = Framebuffer::default();
        fb.resize(64, 64).unwrap();
        let g = fb.generation();
        let ptr = fb.data().as_ptr();
        fb.resize(64, 64).unwrap();
        assert_eq!(fb.generation(), g);
        assert_eq!(fb.data().as_ptr(), ptr);
        fb.resize(65, 64).unwrap();
        assert_eq!(fb.generation(), g + 1);
    }

    #[test]
    fn intersects_is_exclusive_at_edges() {
        assert!(rect(0, 0, 10, 10).intersects(&rect(9, 9, 1, 1)));
        assert!(!rect(0, 0, 10, 10).intersects(&rect(10, 0, 1, 1)));
        assert!(!rect(0, 0, 0, 10).intersects(&rect(0, 0, 1, 1)));
    }
}
