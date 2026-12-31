//! Hextile: tiles of 16 x 16, each a background with rectangles on it, or raw.

use super::Tile;
use crate::pixels::Format;
use myxterm_picture::{Placed, Rect, View};

const RAW: u8 = 1;
const BACKGROUND: u8 = 2;
const FOREGROUND: u8 = 4;
const ANY: u8 = 8;
const COLOURED: u8 = 16;

/// What the tiles before left behind.
#[derive(Default)]
struct Colours {
    background: Option<u32>,
    foreground: Option<u32>,
}

pub(crate) fn encode(
    tile: &mut Tile,
    view: &View<'_>,
    pointer: Option<&Placed<'_>>,
    r: Rect,
    format: &Format,
    out: &mut Vec<u8>,
) {
    let mut before = Colours::default();
    for part in super::parts(r, 16) {
        tile.load(view, pointer, part, format);
        one(tile, format, &mut before, out);
    }
}

fn one(tile: &Tile, format: &Format, before: &mut Colours, out: &mut Vec<u8>) {
    let pixels = tile.values();
    let Some(first) = pixels.first().copied() else {
        return;
    };
    // The background is the more frequent of the first two colours. A third one makes every rectangle bring its own.
    let mut other = None;
    let (mut of_first, mut of_other, mut more) = (0usize, 0usize, false);
    for p in pixels {
        if *p == first {
            of_first = of_first.saturating_add(1);
        } else if *other.get_or_insert(*p) == *p {
            of_other = of_other.saturating_add(1);
        } else {
            more = true;
        }
    }
    let (background, foreground) = match other {
        Some(o) if of_other > of_first => (o, Some(first)),
        o => (first, o),
    };

    let start = out.len();
    let most = pixels.len().saturating_mul(format.bytes());
    out.push(0);
    let mut kind = 0u8;
    if before.background != Some(background) {
        kind |= BACKGROUND;
        format.put(background, out);
    }
    if let (Some(f), false) = (foreground, more)
        && before.foreground != Some(f)
    {
        kind |= FOREGROUND;
        format.put(f, out);
    }
    if foreground.is_some() {
        kind |= ANY;
        if more {
            kind |= COLOURED;
        }
        let count_at = out.len();
        out.push(0);
        let count = rectangles(tile, background, |colour, xy, wh| {
            if more {
                format.put(colour, out);
            }
            out.extend_from_slice(&[xy, wh]);
            out.len().saturating_sub(start) <= most
        });
        match (count, out.get_mut(count_at)) {
            (Some(n), Some(at)) => *at = n,
            _ => {
                // Longer than the pixels themselves.
                out.truncate(start);
                out.push(RAW);
                for p in pixels {
                    format.put(*p, out);
                }
                *before = Colours::default();
                return;
            }
        }
    }
    if let Some(at) = out.get_mut(start) {
        *at = kind;
    }
    before.background = Some(background);
    if more {
        before.foreground = None;
    } else if foreground.is_some() {
        before.foreground = foreground;
    }
}

/// Covers everything that isn't background with rectangles of one colour: as wide as possible, then as high. `None`
/// when there are more than 255, or `add` says that it is enough.
fn rectangles(
    tile: &Tile,
    background: u32,
    mut add: impl FnMut(u32, u8, u8) -> bool,
) -> Option<u8> {
    let mut rows = [&[][..]; 16];
    let mut height = 0u8;
    for (to, row) in rows.iter_mut().zip(tile.rows()) {
        *to = row;
        height = height.saturating_add(1);
    }
    let at = |x: u8, y: u8| {
        rows.get(usize::from(y))
            .and_then(|r| r.get(usize::from(x)))
            .copied()
    };
    let width = u8::try_from(rows[0].len()).unwrap_or(16).min(16);
    // One bit for each pixel that a rectangle covers already.
    let mut done = [0u16; 16];
    let mask = |x: u8, n: u8| {
        (u32::MAX.checked_shr(32u32.saturating_sub(u32::from(n))))
            .unwrap_or(0)
            .checked_shl(u32::from(x))
            .and_then(|m| u16::try_from(m & 0xffff).ok())
            .unwrap_or(0)
    };
    let covered = |done: &[u16; 16], x: u8, y: u8| {
        done.get(usize::from(y))
            .is_some_and(|d| d & mask(x, 1) != 0)
    };
    let mut count = 0u8;
    for y in 0..height {
        for x in 0..width {
            let Some(colour) = at(x, y) else { continue };
            if colour == background || covered(&done, x, y) {
                continue;
            }
            let same =
                |done: &[u16; 16], x: u8, y: u8| at(x, y) == Some(colour) && !covered(done, x, y);
            let w = (x..width).take_while(|x| same(&done, *x, y)).count();
            let w = u8::try_from(w).unwrap_or(1);
            let right = x.saturating_add(w);
            let h = (y..height)
                .take_while(|y| (x..right).all(|x| same(&done, x, *y)))
                .count();
            let h = u8::try_from(h).unwrap_or(1);
            for d in done.iter_mut().skip(usize::from(y)).take(usize::from(h)) {
                *d |= mask(x, w);
            }
            count = count.checked_add(1)?;
            let pack = |a: u8, b: u8| a.wrapping_shl(4) | (b & 15);
            if !add(
                colour,
                pack(x, y),
                pack(w.saturating_sub(1), h.saturating_sub(1)),
            ) {
                return None;
            }
        }
    }
    Some(count)
}
