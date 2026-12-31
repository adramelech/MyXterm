//! A fake guest: asks like a VNC program and reads what this server writes, by itself and from the specification, so
//! that a mistake in the server can't hide in shared code. It knows every pixel format; MyXterm's own client, the
//! second witness, knows only one.
#![allow(dead_code)]

use miniz_oxide::DataFormat;
use miniz_oxide::MZFlush;
use miniz_oxide::inflate::stream::{InflateState, inflate};
use myxterm_picture::{Placed, Rect, View};
use myxterm_rfb::PixelFormat;
use myxterm_rfb::messages::{encoding, set_encodings, set_pixel_format, update_request};

pub struct Fake {
    pub width: usize,
    pub height: usize,
    pub pf: PixelFormat,
    /// Every pixel as the number that came.
    pub pixels: Vec<u32>,
    pub table: Option<Vec<[u16; 3]>>,
    zlib: Box<InflateState>,
    /// How often each encoding came.
    pub seen: std::collections::BTreeMap<i32, usize>,
}

pub struct Bytes<'a>(pub &'a [u8]);

impl Bytes<'_> {
    pub fn take(&mut self, n: usize) -> &[u8] {
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        a
    }
    fn u8(&mut self) -> usize {
        usize::from(self.take(1)[0])
    }
    fn u16(&mut self) -> usize {
        let b = self.take(2);
        usize::from(u16::from_be_bytes([b[0], b[1]]))
    }
    fn number(&mut self, n: usize, big: bool) -> u32 {
        let b = self.take(n);
        let add = |v: u32, b: &u8| v << 8 | u32::from(*b);
        if big {
            b.iter().fold(0, add)
        } else {
            b.iter().rev().fold(0, add)
        }
    }
}

impl Fake {
    pub fn new(width: u16, height: u16) -> Fake {
        Fake {
            width: width.into(),
            height: height.into(),
            pf: PixelFormat::BGRX32,
            pixels: vec![u32::MAX; usize::from(width) * usize::from(height)],
            table: None,
            zlib: InflateState::new_boxed(DataFormat::Zlib),
            seen: Default::default(),
        }
    }

    pub fn says_format(&mut self, pf: PixelFormat) -> Vec<u8> {
        self.pf = pf;
        set_pixel_format(&pf).to_vec()
    }

    pub fn says_encodings(list: &[i32]) -> Vec<u8> {
        let (b, n) = set_encodings(list).unwrap();
        b[..n].to_vec()
    }

    pub fn asks(&self, incremental: bool) -> Vec<u8> {
        update_request(incremental, 0, 0, self.width as u16, self.height as u16).to_vec()
    }

    fn colours(&self) -> [(u32, u32); 3] {
        let p = &self.pf;
        if !p.true_colour {
            return [(7, 0), (7, 3), (3, 6)];
        }
        [
            (p.red_max.into(), p.red_shift.into()),
            (p.green_max.into(), p.green_shift.into()),
            (p.blue_max.into(), p.blue_shift.into()),
        ]
    }

    /// What a pixel must be here.
    pub fn expect(&self, bgrx: &[u8]) -> u32 {
        self.colours()
            .iter()
            .zip([bgrx[2], bgrx[1], bgrx[0]])
            .map(|((max, shift), v)| {
                ((f64::from(v) * f64::from(*max) / 255.0).round() as u32) << shift
            })
            .fold(0, |a, b| a | b)
    }

    pub fn assert_shows(&self, view: &View<'_>, pointer: Option<Placed<'_>>) {
        for y in 0..self.height {
            for x in 0..self.width {
                let at = Rect::new(x as u16, y as u16, 1, 1);
                let mut px = [0x40, 0x40, 0x40, 0];
                let row = view.row(at, y as u16);
                if !row.is_empty() {
                    px.copy_from_slice(row);
                }
                if let Some(p) = pointer {
                    p.draw(at, &mut px);
                }
                assert_eq!(
                    self.pixels[y * self.width + x],
                    self.expect(&px),
                    "pixel {x}, {y} of {} x {}",
                    self.width,
                    self.height
                );
            }
        }
    }

    fn pixel(&self, b: &mut Bytes<'_>) -> u32 {
        let v = b.number(usize::from(self.pf.bits_per_pixel / 8), self.pf.big_endian);
        if self.pf.bits_per_pixel == 32 {
            v & self.used()
        } else {
            v
        }
    }

    fn used(&self) -> u32 {
        self.colours()
            .iter()
            .fold(0, |a, (max, shift)| a | max << shift)
    }

    fn short(&self, b: &mut Bytes<'_>) -> u32 {
        let small = self.pf.true_colour && self.pf.bits_per_pixel == 32 && self.pf.depth <= 24;
        if small && self.used() <= 0xff_ffff {
            b.number(3, self.pf.big_endian)
        } else if small && self.used() & 0xff == 0 {
            b.number(3, self.pf.big_endian) << 8
        } else {
            self.pixel(b)
        }
    }

    fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, v: u32) {
        for row in y..y + h {
            assert!(x + w <= self.width);
            self.pixels[row * self.width + x..][..w].fill(v);
        }
    }

    /// Reads whole messages; all bytes must be used.
    pub fn reads(&mut self, bytes: &[u8]) {
        let mut b = Bytes(bytes);
        while !b.0.is_empty() {
            match b.u8() {
                0 => {
                    b.take(1);
                    for _ in 0..b.u16() {
                        self.rectangle(&mut b);
                    }
                }
                1 => {
                    b.take(1);
                    assert_eq!(b.u16(), 0);
                    let n = b.u16();
                    self.table = Some(
                        (0..n)
                            .map(|_| [0; 3].map(|_: u16| b.u16() as u16))
                            .collect(),
                    );
                }
                other => panic!("message {other}"),
            }
        }
    }

    fn rectangle(&mut self, b: &mut Bytes<'_>) {
        let (x, y, w, h) = (b.u16(), b.u16(), b.u16(), b.u16());
        let e = b.number(4, true) as i32;
        *self.seen.entry(e).or_default() += 1;
        if e == encoding::DESKTOP_SIZE {
            (self.width, self.height) = (w, h);
            self.pixels = vec![u32::MAX; w * h];
            return;
        }
        assert!(w > 0 && h > 0 && x + w <= self.width && y + h <= self.height);
        match e {
            encoding::RAW => {
                for row in y..y + h {
                    for col in x..x + w {
                        self.pixels[row * self.width + col] = self.pixel(b);
                    }
                }
            }
            encoding::COPY_RECT => {
                let (sx, sy) = (b.u16(), b.u16());
                assert!(sx + w <= self.width && sy + h <= self.height);
                let old = self.pixels.clone();
                for i in 0..h {
                    let from = (sy + i) * self.width + sx;
                    self.pixels[(y + i) * self.width + x..][..w].copy_from_slice(&old[from..][..w]);
                }
            }
            encoding::HEXTILE => self.hextile(b, x, y, w, h),
            encoding::ZRLE => {
                let len = b.number(4, true) as usize;
                let mut packed = b.take(len);
                let mut plain = Vec::new();
                let mut buf = [0; 4096];
                loop {
                    let r = inflate(&mut self.zlib, packed, &mut buf, MZFlush::None);
                    packed = &packed[r.bytes_consumed..];
                    plain.extend_from_slice(&buf[..r.bytes_written]);
                    // A short buffer is no end: more can wait where the window of 32 KiB wraps.
                    if r.bytes_consumed == 0 && r.bytes_written == 0 {
                        assert!(packed.is_empty());
                        break;
                    }
                }
                let mut plain = Bytes(&plain);
                for ty in (0..h).step_by(64) {
                    for tx in (0..w).step_by(64) {
                        self.zrle(&mut plain, x + tx, y + ty, 64.min(w - tx), 64.min(h - ty));
                    }
                }
                assert!(plain.0.is_empty());
            }
            other => panic!("encoding {other}"),
        }
    }

    fn hextile(&mut self, b: &mut Bytes<'_>, x: usize, y: usize, w: usize, h: usize) {
        let (mut bg, mut fg) = (None, None);
        for ty in (0..h).step_by(16) {
            for tx in (0..w).step_by(16) {
                let (tw, th) = (16.min(w - tx), 16.min(h - ty));
                let (x, y) = (x + tx, y + ty);
                let kind = b.u8();
                assert!(kind < 32);
                if kind & 1 != 0 {
                    for row in y..y + th {
                        for col in x..x + tw {
                            self.pixels[row * self.width + col] = self.pixel(b);
                        }
                    }
                    // rfbproto: colours don't carry over a raw tile.
                    (bg, fg) = (None, None);
                    continue;
                }
                if kind & 2 != 0 {
                    bg = Some(self.pixel(b));
                }
                if kind & 4 != 0 {
                    assert_eq!(kind & 16, 0);
                    fg = Some(self.pixel(b));
                }
                self.fill(x, y, tw, th, bg.expect("a background"));
                if kind & 8 != 0 {
                    for _ in 0..b.u8() {
                        let v = if kind & 16 != 0 {
                            self.pixel(b)
                        } else {
                            fg.expect("a foreground")
                        };
                        let (xy, wh) = (b.u8(), b.u8());
                        let (sx, sy, sw, sh) = (xy >> 4, xy & 15, (wh >> 4) + 1, (wh & 15) + 1);
                        assert!(sx + sw <= tw && sy + sh <= th);
                        self.fill(x + sx, y + sy, sw, sh, v);
                    }
                }
                if kind & 16 != 0 {
                    fg = None;
                }
            }
        }
    }

    fn zrle(&mut self, b: &mut Bytes<'_>, x: usize, y: usize, w: usize, h: usize) {
        let kind = b.u8();
        let n = kind & 127;
        let palette: Vec<u32> = (0..if kind == 128 { 0 } else { n })
            .map(|_| self.short(b))
            .collect();
        let mut out = Vec::with_capacity(w * h);
        let run = |b: &mut Bytes<'_>| {
            let mut len = 1;
            loop {
                let v = b.u8();
                len += v;
                if v < 255 {
                    return len;
                }
            }
        };
        match kind {
            0 => out.extend((0..w * h).map(|_| self.short(b))),
            1 => out.extend((0..w * h).map(|_| palette[0])),
            2..=16 => {
                let bits = match n {
                    2 => 1,
                    3 | 4 => 2,
                    _ => 4,
                };
                for _ in 0..h {
                    let row = b.take((w * bits).div_ceil(8));
                    for i in 0..w {
                        let shift = 8 - bits - i * bits % 8;
                        let index = row[i * bits / 8] >> shift & ((1 << bits) - 1);
                        out.push(palette[usize::from(index)]);
                    }
                }
            }
            128 => {
                while out.len() < w * h {
                    let v = self.short(b);
                    let len = run(b);
                    out.extend((0..len).map(|_| v));
                }
            }
            130..=255 => {
                while out.len() < w * h {
                    let i = b.u8();
                    let len = if i & 128 != 0 { run(b) } else { 1 };
                    out.extend((0..len).map(|_| palette[i & 127]));
                }
            }
            other => panic!("tile {other}"),
        }
        assert_eq!(out.len(), w * h);
        for (i, row) in out.chunks(w).enumerate() {
            self.pixels[(y + i) * self.width + x..][..w].copy_from_slice(row);
        }
    }
}
