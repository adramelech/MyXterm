//! The pixel format a guest asked for, and our pixels in it.

use myxterm_rfb::PixelFormat;

/// Why a guest's format is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadFormat {
    /// Not 8, 16 or 32 bits, or more depth than bits.
    Size,
    /// A largest value that isn't 1, 3, 7, …, 65535.
    Max,
    /// Colours that lie over each other or outside the pixel.
    Shift,
    /// A table of colours with more than 8 bits.
    Table,
}

/// How a pixel of 32 bits is written in ZRLE, where one byte may be left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Short {
    Whole,
    /// Without the highest byte.
    Low,
    /// Without the lowest byte.
    High,
}

/// A checked format. Colours are turned by tables, so that every format costs the same.
#[derive(Clone, PartialEq, Eq)]
pub struct Format {
    bytes: usize,
    big_endian: bool,
    short: Short,
    /// The guest asked for a table of colours and gets a fixed one ([`Format::table`]).
    table: bool,
    red: [u32; 256],
    green: [u32; 256],
    blue: [u32; 256],
}

impl std::fmt::Debug for Format {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Format({} bytes, big_endian {}, {:?}, table {})",
            self.bytes, self.big_endian, self.short, self.table
        )
    }
}

/// `(largest value, shift)` for the fixed table of 256 colours: 2 bits blue, 3 green, 3 red.
const TABLE: [(u16, u8); 3] = [(7, 0), (7, 3), (3, 6)];

impl Format {
    /// The format this server announces, and every guest has until it asks for another.
    pub fn native() -> Format {
        let pf = PixelFormat::BGRX32;
        build(
            4,
            pf.big_endian,
            Short::Low,
            false,
            [
                (pf.red_max, pf.red_shift),
                (pf.green_max, pf.green_shift),
                (pf.blue_max, pf.blue_shift),
            ],
        )
    }

    pub fn new(pf: &PixelFormat) -> Result<Format, BadFormat> {
        let bits = pf.bits_per_pixel;
        if !matches!(bits, 8 | 16 | 32) || pf.depth == 0 || pf.depth > bits {
            return Err(BadFormat::Size);
        }
        let bytes = usize::from(bits / 8);
        if !pf.true_colour {
            return if bits == 8 {
                Ok(build(1, false, Short::Whole, true, TABLE))
            } else {
                Err(BadFormat::Table)
            };
        }
        let colours = [
            (pf.red_max, pf.red_shift),
            (pf.green_max, pf.green_shift),
            (pf.blue_max, pf.blue_shift),
        ];
        let mut used = 0u32;
        for (max, shift) in colours {
            if max == 0 || max & max.wrapping_add(1) != 0 {
                return Err(BadFormat::Max);
            }
            let width = u32::from(max).count_ones();
            if u32::from(shift).saturating_add(width) > u32::from(bits) {
                return Err(BadFormat::Shift);
            }
            let mask = shifted(u32::from(max), shift);
            if used & mask != 0 {
                return Err(BadFormat::Shift);
            }
            used |= mask;
        }
        // rfbproto "ZRLE": three bytes if the depth is 24 or less and all colours lie in the lower or the upper three.
        let short = match (bits, pf.depth) {
            (32, ..=24) if used & 0xff00_0000 == 0 => Short::Low,
            (32, ..=24) if used & 0xff == 0 => Short::High,
            _ => Short::Whole,
        };
        Ok(build(bytes, pf.big_endian, short, false, colours))
    }

    /// Bytes of a pixel, and of one in ZRLE.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn short_bytes(&self) -> usize {
        match self.short {
            Short::Whole => self.bytes,
            Short::Low | Short::High => 3,
        }
    }

    /// Whether the guest needs [`Format::table`] before the next picture.
    pub fn needs_table(&self) -> bool {
        self.table
    }

    /// A pixel (blue, green, red, anything) as a number in this format.
    pub fn value(&self, [b, g, r, _]: [u8; 4]) -> u32 {
        self.red[usize::from(r)] | self.green[usize::from(g)] | self.blue[usize::from(b)]
    }

    /// Writes a pixel as Raw and Hextile have it.
    pub fn put(&self, value: u32, out: &mut Vec<u8>) {
        match (self.bytes, self.big_endian) {
            (1, _) => out.push(value.to_le_bytes()[0]),
            (2, false) => out.extend_from_slice(&value.to_le_bytes()[..2]),
            (2, true) => out.extend_from_slice(&value.to_be_bytes()[2..]),
            (_, false) => out.extend_from_slice(&value.to_le_bytes()),
            (_, true) => out.extend_from_slice(&value.to_be_bytes()),
        }
    }

    /// Writes a pixel as ZRLE has it.
    pub fn put_short(&self, value: u32, out: &mut Vec<u8>) {
        match (self.short, self.big_endian) {
            (Short::Whole, _) => self.put(value, out),
            (Short::Low, false) => out.extend_from_slice(&value.to_le_bytes()[..3]),
            (Short::Low, true) => out.extend_from_slice(&value.to_be_bytes()[1..]),
            (Short::High, false) => out.extend_from_slice(&value.to_le_bytes()[1..]),
            (Short::High, true) => out.extend_from_slice(&value.to_be_bytes()[..3]),
        }
    }

    /// SetColourMapEntries for the fixed table: 256 colours, 6 bytes each.
    pub fn table(out: &mut Vec<u8>) {
        out.extend_from_slice(&[1, 0, 0, 0, 1, 0]);
        for i in 0u8..=255 {
            let [r, g, b] = TABLE.map(|(max, shift)| {
                let v = u32::from(i >> shift) & u32::from(max);
                let full = v.saturating_mul(65535).checked_div(u32::from(max));
                u16::try_from(full.unwrap_or(0)).unwrap_or(u16::MAX)
            });
            for v in [r, g, b] {
                out.extend_from_slice(&v.to_be_bytes());
            }
        }
    }
}

fn shifted(v: u32, shift: u8) -> u32 {
    v.checked_shl(u32::from(shift)).unwrap_or(0)
}

fn build(
    bytes: usize,
    big_endian: bool,
    short: Short,
    table: bool,
    [red, green, blue]: [(u16, u8); 3],
) -> Format {
    let channel = |(max, shift): (u16, u8)| {
        std::array::from_fn(|v| {
            let v = u32::try_from(v).unwrap_or(255);
            let scaled = v.saturating_mul(u32::from(max)).saturating_add(127) / 255;
            shifted(scaled, shift)
        })
    };
    Format {
        bytes,
        big_endian,
        short,
        table,
        red: channel(red),
        green: channel(green),
        blue: channel(blue),
    }
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    fn pf(bits: u8, depth: u8, big: bool, c: [(u16, u8); 3]) -> PixelFormat {
        PixelFormat {
            bits_per_pixel: bits,
            depth,
            big_endian: big,
            true_colour: true,
            red_max: c[0].0,
            green_max: c[1].0,
            blue_max: c[2].0,
            red_shift: c[0].1,
            green_shift: c[1].1,
            blue_shift: c[2].1,
        }
    }

    #[test]
    fn known_pixels() {
        let red_ish = [0x10, 0x80, 0xff, 9];
        let bytes = |f: &Format| {
            let (mut a, mut b) = (Vec::new(), Vec::new());
            f.put(f.value(red_ish), &mut a);
            f.put_short(f.value(red_ish), &mut b);
            assert_eq!((a.len(), b.len()), (f.bytes(), f.short_bytes()));
            (a, b)
        };
        assert_eq!(
            bytes(&Format::native()),
            (vec![0x10, 0x80, 0xff, 0], vec![0x10, 0x80, 0xff])
        );
        assert_eq!(Format::new(&PixelFormat::BGRX32), Ok(Format::native()));
        let f = Format::new(&pf(32, 24, true, [(255, 24), (255, 16), (255, 8)])).unwrap();
        assert_eq!(
            bytes(&f),
            (vec![0xff, 0x80, 0x10, 0], vec![0xff, 0x80, 0x10])
        );
        let f = Format::new(&pf(32, 24, false, [(255, 24), (255, 16), (255, 8)])).unwrap();
        assert_eq!(
            bytes(&f),
            (vec![0, 0x10, 0x80, 0xff], vec![0x10, 0x80, 0xff])
        );
        let f = Format::new(&pf(32, 32, false, [(255, 16), (255, 8), (255, 0)])).unwrap();
        assert_eq!(f.short_bytes(), 4);
        let f = Format::new(&pf(16, 16, false, [(31, 11), (63, 5), (31, 0)])).unwrap();
        // 31 << 11 | 32 << 5 | 2
        assert_eq!(f.value(red_ish), 31 << 11 | 32 << 5 | 2);
        let f = Format::new(&pf(32, 30, false, [(1023, 20), (1023, 10), (1023, 0)])).unwrap();
        assert_eq!(f.value([255; 4]), 0x3fff_ffff);
    }

    #[test]
    fn nonsense_is_refused() {
        let good = [(255, 16), (255, 8), (255, 0)];
        for (bits, depth, c, why) in [
            (24, 24, good, BadFormat::Size),
            (0, 0, good, BadFormat::Size),
            (32, 33, good, BadFormat::Size),
            (32, 0, good, BadFormat::Size),
            (32, 24, [(0, 16), (255, 8), (255, 0)], BadFormat::Max),
            (32, 24, [(254, 16), (255, 8), (255, 0)], BadFormat::Max),
            (32, 24, [(255, 25), (255, 8), (255, 0)], BadFormat::Shift),
            (32, 24, [(255, 255), (255, 8), (255, 0)], BadFormat::Shift),
            (32, 24, [(255, 9), (255, 8), (255, 0)], BadFormat::Shift),
            (8, 8, good, BadFormat::Shift),
        ] {
            assert_eq!(Format::new(&pf(bits, depth, false, c)), Err(why));
        }
        let mut p = pf(16, 16, false, good);
        p.true_colour = false;
        assert_eq!(Format::new(&p), Err(BadFormat::Table));
        p.bits_per_pixel = 8;
        p.depth = 8;
        assert!(Format::new(&p).unwrap().needs_table());
    }

    #[test]
    fn the_table_gives_the_colours_back() {
        let mut out = Vec::new();
        Format::table(&mut out);
        assert_eq!(out.len(), 6 + 256 * 6);
        let mut p = PixelFormat::BGRX32;
        (p.true_colour, p.bits_per_pixel, p.depth) = (false, 8, 8);
        let f = Format::new(&p).unwrap();
        for px in [
            [0, 0, 0, 0],
            [255, 255, 255, 0],
            [255, 0, 0, 0],
            [0, 0, 255, 0],
        ] {
            let at = 6 + f.value(px) as usize * 6;
            assert_eq!([out[at + 4], out[at + 2], out[at]], px[..3]);
        }
    }
}
