//! The remote pointer's shape, reduced to one of the cursors the app can show (issue #324).
//!
//! A remote desktop sends its mouse pointer as a bitmap with a hotspot. The app's UI toolkit only offers a fixed set
//! of system cursors (no custom bitmaps), so the helper looks at the bitmap and names the closest one: arrow, text,
//! hand, the four resize arrows, move. Only that one byte crosses the pipe, never the server's pixels.
//!
//! The rules look at the shape, not at exact pixels, so they hold for any theme, size or DPI scale:
//! - hotspot at the top-left corner of the visible pixels: an arrow (also "working in background", help, …);
//! - hotspot at the top edge but not the corner: a hand (the index finger);
//! - hotspot in the middle of a shape at least ~1.7 times wider than tall: left-right resize;
//! - … taller than wide: up-down resize if the top row is a narrow tip, text (I-beam, wide serif on top) otherwise;
//! - … about square: diagonal resize when nearly all pixels off the axes lie in two opposite quadrants, move when
//!   most pixels lie on the axes (a four-way arrow), an arrow otherwise (a busy ring, anything unknown).

/// A cursor the app can show for the remote pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerShape {
    Arrow,
    Text,
    Hand,
    ResizeLeftRight,
    ResizeUpDown,
    /// The `\` diagonal (top-left / bottom-right).
    ResizeNwSe,
    /// The `/` diagonal (top-right / bottom-left).
    ResizeNeSw,
    Move,
    /// The remote hides its pointer (the app may still show an arrow: it has no hidden cursor).
    Hidden,
}

impl PointerShape {
    pub fn code(self) -> u8 {
        match self {
            Self::Arrow => 0,
            Self::Text => 1,
            Self::Hand => 2,
            Self::ResizeLeftRight => 3,
            Self::ResizeUpDown => 4,
            Self::ResizeNwSe => 5,
            Self::ResizeNeSw => 6,
            Self::Move => 7,
            Self::Hidden => 8,
        }
    }

    pub fn from_code(c: u8) -> Option<Self> {
        Some(match c {
            0 => Self::Arrow,
            1 => Self::Text,
            2 => Self::Hand,
            3 => Self::ResizeLeftRight,
            4 => Self::ResizeUpDown,
            5 => Self::ResizeNwSe,
            6 => Self::ResizeNeSw,
            7 => Self::Move,
            8 => Self::Hidden,
            _ => return None,
        })
    }
}

/// Alpha at or above this counts as a visible pixel (soft drop shadows stay below it).
const VISIBLE: u8 = 128;
/// Largest pointer looked at (RDP's large pointers go up to 384 × 384).
const MAX_SIDE: usize = 384;

/// Names the shape of a `width` × `height` RGBA pointer (non-premultiplied, 4 bytes per pixel, rows top to bottom)
/// whose hotspot is (`hot_x`, `hot_y`). Anything malformed or unknown is an arrow; nothing visible is hidden.
pub fn classify(width: u16, height: u16, hot_x: u16, hot_y: u16, rgba: &[u8]) -> PointerShape {
    let (w, h) = (usize::from(width), usize::from(height));
    if w == 0 || h == 0 {
        return PointerShape::Hidden;
    }
    if w > MAX_SIDE || h > MAX_SIDE || rgba.len() != w * h * 4 {
        return PointerShape::Arrow;
    }
    let on = |x: usize, y: usize| rgba[(y * w + x) * 4 + 3] >= VISIBLE;

    let (mut min_x, mut max_x, mut min_y, mut max_y) = (usize::MAX, 0, usize::MAX, 0);
    let mut count = 0usize;
    for y in 0..h {
        for x in 0..w {
            if on(x, y) {
                count += 1;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    if count == 0 {
        return PointerShape::Hidden;
    }
    let hx = usize::from(hot_x).min(w - 1);
    let hy = usize::from(hot_y).min(h - 1);
    let (bw, bh) = (max_x - min_x + 1, max_y - min_y + 1);

    // Hotspot at the top-left corner of the shape: the arrow and its variants. "At" allows a few pixels, more for a
    // larger pointer (a scaled-up arrow's tip is several pixels wide).
    let slack = (bw.max(bh) / 8).max(2);
    let near_left = hx <= min_x + slack;
    let near_top = hy <= min_y + slack;
    if near_left && near_top {
        return PointerShape::Arrow;
    }

    // Distance of the hotspot from the middle of the shape, in quarters of its size.
    let off_x = (2 * hx).abs_diff(min_x + max_x); // twice the distance
    let off_y = (2 * hy).abs_diff(min_y + max_y);
    let centred = off_x <= bw / 2 + 2 && off_y <= bh / 2 + 2;
    if !centred {
        return if near_top {
            PointerShape::Hand
        } else {
            PointerShape::Arrow
        };
    }

    // Wide or tall shapes around the hotspot: the straight resize arrows and the I-beam.
    if bw * 10 >= bh * 17 {
        return PointerShape::ResizeLeftRight;
    }
    if bh * 10 >= bw * 17 {
        // An up-down arrow starts with a tip; an I-beam starts with its serif, nearly as wide as the shape.
        let row = |y: usize| {
            let xs = (min_x..=max_x).filter(|&x| on(x, y));
            let (mut lo, mut hi) = (usize::MAX, 0);
            for x in xs {
                lo = lo.min(x);
                hi = hi.max(x);
            }
            if lo == usize::MAX { 0 } else { hi - lo + 1 }
        };
        let tip = row(min_y).min(row(max_y));
        return if tip * 2 <= bw {
            PointerShape::ResizeUpDown
        } else {
            PointerShape::Text
        };
    }

    // About square: where do the pixels lie relative to the hotspot?
    let band = (bw.max(bh) / 10).max(1);
    let (mut axis, mut same, mut opposite) = (0usize, 0usize, 0usize);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            if !on(x, y) {
                continue;
            }
            let (dx, dy) = (x.abs_diff(hx), y.abs_diff(hy));
            if dx <= band || dy <= band {
                axis += 1;
            } else if (x < hx) == (y < hy) {
                same += 1;
            } else {
                opposite += 1;
            }
        }
    }
    let off_axis = same + opposite;
    if off_axis * 2 >= count {
        if same >= opposite * 4 {
            return PointerShape::ResizeNwSe;
        }
        if opposite >= same * 4 {
            return PointerShape::ResizeNeSw;
        }
    } else if axis * 10 >= count * 7 && bw >= 8 && bh >= 8 {
        return PointerShape::Move;
    }
    PointerShape::Arrow
}

#[cfg(test)]
mod tests {
    use super::{PointerShape, classify};

    /// A pointer drawn from ASCII art: `#` black, `o` white, `x` inverted (checker), `.` transparent, `s` a soft shadow.
    /// `H` marks the hotspot (and is drawn black).
    fn art(rows: &[&str]) -> (u16, u16, u16, u16, Vec<u8>) {
        let h = rows.len();
        let w = rows[0].len();
        let (mut hx, mut hy) = (0, 0);
        let mut px = Vec::with_capacity(w * h * 4);
        for (y, row) in rows.iter().enumerate() {
            assert_eq!(row.len(), w, "ragged art");
            for (x, c) in row.chars().enumerate() {
                px.extend_from_slice(&match c {
                    '#' => [0, 0, 0, 255],
                    'o' => [255, 255, 255, 255],
                    'x' if (x + y) % 2 == 0 => [255, 255, 255, 255],
                    'x' => [0, 0, 0, 255],
                    's' => [0, 0, 0, 60],
                    'H' => {
                        (hx, hy) = (x, y);
                        [0, 0, 0, 255]
                    }
                    _ => [0, 0, 0, 0],
                });
            }
        }
        let n = |v: usize| u16::try_from(v).unwrap();
        (n(w), n(h), n(hx), n(hy), px)
    }

    fn shape(rows: &[&str]) -> PointerShape {
        let (w, h, hx, hy, px) = art(rows);
        classify(w, h, hx, hy, &px)
    }

    /// Scales art by `k` (each pixel becomes k × k; the hotspot stays on the scaled hotspot pixel's top-left).
    fn scaled(rows: &[&str], k: usize) -> Vec<String> {
        let mut out = Vec::new();
        for row in rows {
            let wide: String = row
                .chars()
                .flat_map(|c| {
                    let fill = if c == 'H' { '#' } else { c };
                    std::iter::once(c).chain(std::iter::repeat_n(fill, k - 1))
                })
                .collect();
            let plain = wide.replace('H', "#");
            out.push(wide);
            for _ in 1..k {
                out.push(plain.clone());
            }
        }
        out
    }

    const ARROW: &[&str] = &[
        "H...........",
        "##..........",
        "#o#.........",
        "#oo#........",
        "#ooo#.......",
        "#oooo#......",
        "#ooooo#.....",
        "#oooooo#....",
        "#ooooooo#...",
        "#oooooooo#..",
        "#ooooo#####.",
        "#oo#oo#.....",
        "#o#.#oo#....",
        "##..#oo#....",
        "#....#oo#...",
        ".....####...",
    ];

    const HAND: &[&str] = &[
        ".....##.........",
        "....#H.#........",
        "....#oo#........",
        "....#oo#........",
        "....#oo###......",
        "....#oo#oo###...",
        "....#oo#oo#oo##.",
        "##..#oo#oo#oo#o#",
        "#o#.#oooooooooo#",
        "#oo##oooooooooo#",
        ".#ooooooooooooo#",
        "..#oooooooooooo#",
        "..#ooooooooooo#.",
        "...#oooooooooo#.",
        "....#oooooooo#..",
        ".....########...",
    ];

    const EW: &[&str] = &[
        "....#.............#....",
        "...##.............##...",
        "..#o###############o#..",
        ".#ooooooooooHoooooooo#.",
        "..#o###############o#..",
        "...##.............##...",
        "....#.............#....",
    ];

    const NS: &[&str] = &[
        "...#...", "..#o#..", ".#ooo#.", "#ooooo#", "###o###", "..#o#..", "..#o#..", "..#o#..",
        "..#o#..", "..#H#..", "..#o#..", "..#o#..", "..#o#..", "..#o#..", "###o###", "#ooooo#",
        ".#ooo#.", "..#o#..", "...#...",
    ];

    const IBEAM: &[&str] = &[
        "xxx.xxx", "...x...", "...x...", "...x...", "...x...", "...x...", "...x...", "...x...",
        "...H...", "...x...", "...x...", "...x...", "...x...", "...x...", "...x...", "...x...",
        "xxx.xxx",
    ];

    const NWSE: &[&str] = &[
        "#######.........",
        "#ooooo#.........",
        "#oooo#..........",
        "#ooo#...........",
        "#oo#o#..........",
        "#o#.#o#.........",
        "##...#o#........",
        "......#H#.......",
        ".......#o#...##.",
        "........#o#.#o#.",
        ".........#o#oo#.",
        "..........#ooo#.",
        ".........#oooo#.",
        "........#ooooo#.",
        "........#######.",
        "................",
    ];

    const MOVE: &[&str] = &[
        ".......#.......",
        "......#o#......",
        ".....#ooo#.....",
        "......#o#......",
        "...#..#o#..#...",
        "..##..#o#..##..",
        ".#o####o####o#.",
        "#ooooooHooooooo",
        ".#o####o####o#.",
        "..##..#o#..##..",
        "...#..#o#..#...",
        "......#o#......",
        ".....#ooo#.....",
        "......#o#......",
        ".......#.......",
    ];

    const BUSY: &[&str] = &[
        "....######....",
        "..##oooooo##..",
        ".#oo######oo#.",
        ".#o#......#o#.",
        "#o#........#o#",
        "#o#........#o#",
        "#o#...H....#o#",
        "#o#........#o#",
        "#o#........#o#",
        ".#o#......#o#.",
        ".#oo######oo#.",
        "..##oooooo##..",
        "....######....",
    ];

    fn mirror(rows: &[&str]) -> Vec<String> {
        rows.iter().map(|r| r.chars().rev().collect()).collect()
    }

    fn rotate(rows: &[&str]) -> Vec<String> {
        // 90° clockwise: new row x = old column x read bottom to top.
        let w = rows[0].len();
        (0..w)
            .map(|x| rows.iter().rev().map(|r| r.as_bytes()[x] as char).collect())
            .collect()
    }

    fn refs(v: &[String]) -> Vec<&str> {
        v.iter().map(String::as_str).collect()
    }

    #[test]
    fn standard_shapes_are_recognised() {
        assert_eq!(shape(ARROW), PointerShape::Arrow);
        assert_eq!(shape(HAND), PointerShape::Hand);
        assert_eq!(shape(EW), PointerShape::ResizeLeftRight);
        assert_eq!(shape(NS), PointerShape::ResizeUpDown);
        assert_eq!(shape(IBEAM), PointerShape::Text);
        assert_eq!(shape(NWSE), PointerShape::ResizeNwSe);
        assert_eq!(shape(&refs(&mirror(NWSE))), PointerShape::ResizeNeSw);
        assert_eq!(shape(MOVE), PointerShape::Move);
        assert_eq!(shape(BUSY), PointerShape::Arrow);
    }

    #[test]
    fn rotating_a_resize_arrow_turns_its_shape() {
        assert_eq!(shape(&refs(&rotate(EW))), PointerShape::ResizeUpDown);
        assert_eq!(shape(&refs(&rotate(NS))), PointerShape::ResizeLeftRight);
        assert_eq!(shape(&refs(&rotate(NWSE))), PointerShape::ResizeNeSw);
    }

    #[test]
    fn larger_pointers_keep_their_shape() {
        for k in [2, 3] {
            for (art, want) in [
                (ARROW, PointerShape::Arrow),
                (HAND, PointerShape::Hand),
                (EW, PointerShape::ResizeLeftRight),
                (NS, PointerShape::ResizeUpDown),
                (IBEAM, PointerShape::Text),
                (NWSE, PointerShape::ResizeNwSe),
                (MOVE, PointerShape::Move),
            ] {
                assert_eq!(shape(&refs(&scaled(art, k))), want, "{want:?} at {k}x");
            }
        }
    }

    #[test]
    fn padding_and_soft_shadows_do_not_matter() {
        // Windows sends 32 × 32 (or larger) bitmaps with the shape in a corner and a faint shadow next to it.
        let pad = |rows: &[&str]| -> Vec<String> {
            let w = rows[0].len() + 12;
            let mut out: Vec<String> = rows
                .iter()
                .map(|r| format!("{}{}", r, "s".repeat(3) + &".".repeat(w - r.len() - 3)))
                .collect();
            out.extend(std::iter::repeat_n(".".repeat(w), 10));
            out
        };
        assert_eq!(shape(&refs(&pad(EW))), PointerShape::ResizeLeftRight);
        assert_eq!(shape(&refs(&pad(ARROW))), PointerShape::Arrow);
        assert_eq!(shape(&refs(&pad(IBEAM))), PointerShape::Text);
    }

    #[test]
    fn empty_malformed_and_odd_pointers() {
        assert_eq!(classify(0, 0, 0, 0, &[]), PointerShape::Hidden);
        assert_eq!(classify(2, 2, 0, 0, &[0; 16]), PointerShape::Hidden);
        // Wrong length, too large, hotspot outside: never a panic.
        assert_eq!(classify(4, 4, 0, 0, &[255; 10]), PointerShape::Arrow);
        assert_eq!(classify(400, 1, 0, 0, &[255; 1600]), PointerShape::Arrow);
        assert_eq!(classify(4, 4, 900, 900, &[255; 64]), PointerShape::Arrow);
        // A single dot.
        assert_eq!(classify(1, 1, 0, 0, &[0, 0, 0, 255]), PointerShape::Arrow);
    }

    #[test]
    fn codes_round_trip() {
        for c in 0..=255u8 {
            if let Some(s) = PointerShape::from_code(c) {
                assert_eq!(s.code(), c);
            }
        }
        assert_eq!(PointerShape::from_code(9), None);
    }
}

/// Checks the rules against real cursor files: `MYXTERM_CURSOR_DIR=<dir> cargo test -p myxterm-remote-display
/// real_cursor_files -- --ignored --nocapture` prints the shape of every BMP image of each `.cur` file in the folder (such as
/// a copy of `C:\Windows\Cursors`). Not run by default: no cursor files are part of the repository.
#[cfg(test)]
mod real_cursors {
    use super::classify;

    fn u16le(b: &[u8], i: usize) -> usize {
        usize::from(u16::from_le_bytes([b[i], b[i + 1]]))
    }
    fn u32le(b: &[u8], i: usize) -> usize {
        u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as usize
    }

    /// Every BMP image of a `.cur` file (1, 4, 8, 24 or 32 bits): (width, height, hotspot x, hotspot y, top-down
    /// RGBA). As the RDP decoder does it: a pixel with its AND bit set is transparent when its colour is black and
    /// inverted (drawn as an opaque checker) when it is white.
    fn images(b: &[u8]) -> Vec<(usize, usize, usize, usize, Vec<u8>)> {
        let mut out = Vec::new();
        if b.len() < 6 || u16le(b, 2) != 2 {
            return out;
        }
        for e in 0..u16le(b, 4) {
            let d = 6 + e * 16;
            if d + 16 > b.len() {
                break;
            }
            let (hx, hy, off) = (u16le(b, d + 4), u16le(b, d + 6), u32le(b, d + 12));
            if off + 40 > b.len() || u32le(b, off) != 40 {
                continue; // PNG: skipped
            }
            let w = u32le(b, off + 4);
            let h = u32le(b, off + 8) / 2;
            let bpp = u16le(b, off + 14);
            if ![1, 4, 8, 24, 32].contains(&bpp) {
                continue;
            }
            let colours = match (bpp, u32le(b, off + 32)) {
                (32 | 24, _) => 0,
                (_, 0) => 1 << bpp,
                (_, n) => n,
            };
            let palette = off + 40;
            let xor = palette + colours * 4;
            let xor_stride = (w * bpp).div_ceil(32) * 4;
            let and = xor + xor_stride * h;
            let and_stride = w.div_ceil(32) * 4;
            if and + and_stride * h > b.len() {
                continue;
            }
            let mut rgba = vec![0u8; w * h * 4];
            for y in 0..h {
                let row = xor + (h - 1 - y) * xor_stride; // bottom-up
                let mrow = and + (h - 1 - y) * and_stride;
                for x in 0..w {
                    let colour = match bpp {
                        32 => {
                            let s = row + x * 4;
                            [b[s + 2], b[s + 1], b[s], b[s + 3]]
                        }
                        24 => {
                            let s = row + x * 3;
                            [b[s + 2], b[s + 1], b[s], 255]
                        }
                        _ => {
                            let bit = x * bpp;
                            let byte = b[row + bit / 8];
                            let index =
                                (usize::from(byte) >> (8 - bpp - bit % 8)) & ((1 << bpp) - 1);
                            let p = palette + index * 4;
                            [b[p + 2], b[p + 1], b[p], 255]
                        }
                    };
                    let masked = b[mrow + x / 8] & (0x80 >> (x % 8)) != 0;
                    let px = if bpp == 32 {
                        colour
                    } else if masked && colour == [0, 0, 0, 255] {
                        [0, 0, 0, 0]
                    } else if masked && colour == [255, 255, 255, 255] {
                        if (x + y) % 2 == 0 {
                            [255; 4]
                        } else {
                            [0, 0, 0, 255]
                        }
                    } else {
                        colour
                    };
                    let t = (y * w + x) * 4;
                    rgba[t..t + 4].copy_from_slice(&px);
                }
            }
            out.push((w, h, hx, hy, rgba));
        }
        out
    }

    #[test]
    #[ignore = "needs MYXTERM_CURSOR_DIR"]
    fn real_cursor_files() {
        let dir = std::env::var_os("MYXTERM_CURSOR_DIR").expect("MYXTERM_CURSOR_DIR");
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("cur")))
            .collect();
        names.sort();
        for p in names {
            let b = std::fs::read(&p).unwrap();
            let shapes: Vec<String> = images(&b)
                .into_iter()
                .map(|(w, h, hx, hy, rgba)| {
                    let n = |v: usize| u16::try_from(v).unwrap();
                    format!("{w}:{:?}", classify(n(w), n(h), n(hx), n(hy), &rgba))
                })
                .collect();
            println!(
                "{}: {}",
                p.file_name().unwrap().to_string_lossy(),
                shapes.join(" ")
            );
        }
    }
}
