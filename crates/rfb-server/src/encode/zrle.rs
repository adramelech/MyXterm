//! ZRLE: tiles of 64 x 64 with few colours or long runs, all through one zlib stream that lasts as long as the guest.

use super::{PIXELS, Tile};
use crate::pixels::Format;
use miniz_oxide::deflate::core::{CompressorOxide, create_comp_flags_from_zip_params};
use miniz_oxide::deflate::stream::deflate;
use miniz_oxide::{MZError, MZFlush};
use myxterm_picture::{Placed, Rect, TILE, View};

/// zlib's level: 1 costs the least, and a screen is mostly runs and small palettes already.
const LEVEL: i32 = 1;
/// More colours than this and a tile has no palette (rfbproto: 127 with runs, 16 without).
const MOST_COLOURS: usize = 127;
const SLOTS: usize = 512;

pub(crate) struct Zrle {
    zlib: Box<CompressorOxide>,
    /// One tile before zlib: at most 1 + 4 * 4096 bytes, as a longer way to write it is never chosen.
    plain: Vec<u8>,
    packed: Box<[u8; 16 * 1024]>,
    palette: Palette,
}

impl Zrle {
    pub fn new() -> Zrle {
        let flags = create_comp_flags_from_zip_params(LEVEL, 1, 0);
        Zrle {
            zlib: Box::new(CompressorOxide::new(flags)),
            plain: Vec::with_capacity(PIXELS.saturating_mul(4).saturating_add(1)),
            packed: Box::new([0; 16 * 1024]),
            palette: Palette::new(),
        }
    }

    pub fn encode(
        &mut self,
        tile: &mut Tile,
        view: &View<'_>,
        pointer: Option<&Placed<'_>>,
        r: Rect,
        format: &Format,
        out: &mut Vec<u8>,
    ) -> Result<(), MZError> {
        let len_at = out.len();
        out.extend_from_slice(&[0; 4]);
        for part in super::parts(r, TILE) {
            tile.load(view, pointer, part, format);
            self.plain.clear();
            one(tile, format, &mut self.palette, &mut self.plain);
            self.press(false, out)?;
        }
        // Twice: miniz_oxide 0.9 leaves the flush out, and says Ok, when the same call still had a finished block to
        // hand out. The second call has none, and costs 5 bytes.
        self.plain.clear();
        self.press(true, out)?;
        self.press(true, out)?;
        // How every flush ends. Without it the guest would wait for pixels.
        if !out.ends_with(&[0, 0, 0xff, 0xff]) {
            return Err(MZError::Stream);
        }
        let start = len_at.saturating_add(4);
        let len = u32::try_from(out.len().saturating_sub(start)).map_err(|_| MZError::Buf)?;
        if let Some(at) = out.get_mut(len_at..start) {
            at.copy_from_slice(&len.to_be_bytes());
        }
        Ok(())
    }

    /// Puts `plain` through zlib; `flush` brings everything out to a whole byte.
    fn press(&mut self, flush: bool, out: &mut Vec<u8>) -> Result<(), MZError> {
        let mode = if flush { MZFlush::Sync } else { MZFlush::None };
        let mut rest = self.plain.as_slice();
        loop {
            let r = deflate(&mut self.zlib, rest, self.packed.as_mut_slice(), mode);
            r.status?;
            rest = rest.get(r.bytes_consumed..).unwrap_or(&[]);
            out.extend_from_slice(self.packed.get(..r.bytes_written).unwrap_or(&[]));
            // A full buffer may mean that more is waiting.
            if rest.is_empty() && r.bytes_written < self.packed.len() {
                return Ok(());
            }
        }
    }
}

/// The colours of a tile in the order they come, found by a small hash table.
struct Palette {
    slots: [u8; SLOTS],
    colours: [u32; MOST_COLOURS],
    len: usize,
}

const FREE: u8 = u8::MAX;

impl Palette {
    fn new() -> Palette {
        Palette {
            slots: [FREE; SLOTS],
            colours: [0; MOST_COLOURS],
            len: 0,
        }
    }

    fn clear(&mut self) {
        self.slots.fill(FREE);
        self.len = 0;
    }

    /// The slot that holds `colour` or is free for it. There is always one: 127 colours in 512 slots.
    fn slot(&self, colour: u32) -> usize {
        let mut i = usize::try_from(colour.wrapping_mul(0x9e37_79b1) >> 23).unwrap_or(0) % SLOTS;
        while let Some(n) = self.slots.get(i).filter(|n| **n != FREE) {
            if self.colours.get(usize::from(*n)) == Some(&colour) {
                break;
            }
            i = i.wrapping_add(1) % SLOTS;
        }
        i
    }

    fn index(&self, colour: u32) -> u8 {
        self.slots.get(self.slot(colour)).copied().unwrap_or(0)
    }

    /// `false` when there is no room for one more.
    fn add(&mut self, colour: u32) -> bool {
        let slot = self.slot(colour);
        let Some(s) = self.slots.get_mut(slot) else {
            return false;
        };
        if *s != FREE {
            return true;
        }
        let (Some(c), Ok(n)) = (self.colours.get_mut(self.len), u8::try_from(self.len)) else {
            return false;
        };
        *c = colour;
        *s = n;
        self.len = self.len.saturating_add(1);
        true
    }

    fn colours(&self) -> &[u32] {
        self.colours.get(..self.len).unwrap_or(&[])
    }
}

fn runs(pixels: &[u32]) -> impl Iterator<Item = (u32, usize)> {
    pixels
        .chunk_by(|a, b| a == b)
        .filter_map(|run| run.first().map(|c| (*c, run.len())))
}

/// Bytes of a run's length: one for every 255 pixels after the first, and one more.
fn length_bytes(run: usize) -> usize {
    (run.saturating_sub(1) / 255).saturating_add(1)
}

fn put_length(run: usize, out: &mut Vec<u8>) {
    let mut rest = run.saturating_sub(1);
    while rest >= 255 {
        out.push(255);
        rest = rest.saturating_sub(255);
    }
    out.push(u8::try_from(rest).unwrap_or(0));
}

/// Writes a tile the shortest of the five ways.
fn one(tile: &Tile, format: &Format, palette: &mut Palette, out: &mut Vec<u8>) {
    let pixels = tile.values();
    let each = format.short_bytes();
    palette.clear();
    let mut few = true;
    let (mut with_runs, mut palette_runs) = (0usize, 0usize);
    for (colour, run) in runs(pixels) {
        few = few && palette.add(colour);
        let length = length_bytes(run);
        with_runs = with_runs.saturating_add(each).saturating_add(length);
        palette_runs = palette_runs.saturating_add(if run == 1 {
            1
        } else {
            length.saturating_add(1)
        });
    }
    let n = palette.len;
    if few && n == 1 {
        out.push(1);
        format.put_short(palette.colours()[0], out);
        return;
    }
    let table = n.saturating_mul(each);
    palette_runs = palette_runs.saturating_add(table);
    let (bits, in_a_byte) = match n {
        ..=2 => (1u8, 8),
        3 | 4 => (2, 4),
        _ => (4, 2),
    };
    let row = tile.width.saturating_mul(usize::from(bits)).div_ceil(8);
    let packed = row.saturating_mul(tile.rows().len()).saturating_add(table);
    let raw = pixels.len().saturating_mul(each);

    let mut best = raw.min(with_runs);
    if few {
        best = best.min(palette_runs);
    }
    if few && n <= 16 && packed <= best {
        out.push(u8::try_from(n).unwrap_or(0));
        for c in palette.colours() {
            format.put_short(*c, out);
        }
        for row in tile.rows() {
            for group in row.chunks(in_a_byte) {
                let mut byte = 0u8;
                let mut left = 8u8;
                for p in group {
                    left = left.saturating_sub(bits);
                    byte |= palette.index(*p).wrapping_shl(u32::from(left));
                }
                out.push(byte);
            }
        }
    } else if few && palette_runs == best {
        out.push(u8::try_from(n).unwrap_or(0) | 128);
        for c in palette.colours() {
            format.put_short(*c, out);
        }
        for (colour, run) in runs(pixels) {
            let index = palette.index(colour);
            if run == 1 {
                out.push(index);
            } else {
                out.push(index | 128);
                put_length(run, out);
            }
        }
    } else if with_runs == best {
        out.push(128);
        for (colour, run) in runs(pixels) {
            format.put_short(colour, out);
            put_length(run, out);
        }
    } else {
        out.push(0);
        for p in pixels {
            format.put_short(*p, out);
        }
    }
}
