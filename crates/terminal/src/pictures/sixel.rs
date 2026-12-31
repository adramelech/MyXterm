//! Sixel, the picture format of DEC's terminals: six dots of a column in one character, one colour at a time.
//! Decoded as it comes in; what a server sends is only ever numbers for a bounded set of rows.

use super::{Budget, MAX_SIDE, Pixels};

/// One band is six rows of dots.
const BAND: usize = 6;
/// Colours a picture can name.
const COLOURS: usize = 256;

/// The colours a VT340 starts with, in percent.
const FIRST: [[u8; 3]; 16] = [
    [0, 0, 0],
    [20, 20, 80],
    [80, 13, 13],
    [20, 80, 20],
    [80, 20, 80],
    [20, 80, 80],
    [80, 80, 20],
    [53, 53, 53],
    [26, 26, 26],
    [33, 33, 60],
    [60, 26, 26],
    [33, 60, 33],
    [60, 33, 60],
    [33, 60, 60],
    [60, 60, 33],
    [80, 80, 80],
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    Dots,
    Repeat,
    Colour,
    /// `"`: the proportions and the size.
    Raster,
}

pub(super) struct Sixel {
    colours: Vec<[u8; 4]>,
    colour: usize,
    rows: Vec<Vec<[u8; 4]>>,
    x: usize,
    band: usize,
    width: usize,
    dots: usize,
    /// The size its sender announced.
    announced: (usize, usize),
    reading: Reading,
    numbers: [u32; 6],
    count: usize,
    repeat: usize,
    /// More than a picture may have: the rest isn't read.
    full: bool,
}

/// Blue, green, red, opacity, as the screen takes them.
fn percent(rgb: [u32; 3]) -> [u8; 4] {
    let [r, g, b] = rgb.map(|v| ((v.min(100) * 255 + 50) / 100) as u8);
    [b, g, r, 255]
}

/// DEC's circle starts at blue.
fn hls(h: u32, l: u32, s: u32) -> [u8; 4] {
    let (h, l, s) = (
        f64::from((h + 240) % 360) / 60.0,
        f64::from(l.min(100)) / 100.0,
        f64::from(s.min(100)) / 100.0,
    );
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let byte = |v: f64| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    [byte(b), byte(g), byte(r), 255]
}

impl Sixel {
    pub fn new() -> Sixel {
        let mut colours: Vec<[u8; 4]> = (FIRST.iter()).map(|c| percent(c.map(u32::from))).collect();
        colours.resize(COLOURS, [0, 0, 0, 255]);
        Sixel {
            colours,
            colour: 0,
            rows: Vec::new(),
            x: 0,
            band: 0,
            width: 0,
            dots: 0,
            announced: (0, 0),
            reading: Reading::Dots,
            numbers: [0; 6],
            count: 0,
            repeat: 1,
            full: false,
        }
    }

    pub fn feed(&mut self, bytes: &[u8], budget: &mut Budget) {
        for &b in bytes {
            if self.full {
                return;
            }
            if self.reading != Reading::Dots {
                match b {
                    b'0'..=b'9' => {
                        let at = self.count.min(self.numbers.len() - 1);
                        let n = &mut self.numbers[at];
                        *n = n.saturating_mul(10).saturating_add(u32::from(b - b'0'));
                        continue;
                    }
                    b';' => {
                        self.count += 1;
                        continue;
                    }
                    // Line breaks may stand anywhere.
                    b'\r' | b'\n' => continue,
                    _ => self.finish_numbers(),
                }
            }
            match b {
                b'?'..=b'~' => {
                    let n = std::mem::replace(&mut self.repeat, 1);
                    self.draw(b - b'?', n, budget);
                }
                b'!' => self.read(Reading::Repeat),
                b'#' => self.read(Reading::Colour),
                b'"' => self.read(Reading::Raster),
                b'$' => self.x = 0,
                b'-' => {
                    self.x = 0;
                    self.band += 1;
                    self.full = (self.band + 1) * BAND > MAX_SIDE;
                }
                _ => {}
            }
        }
    }

    fn read(&mut self, what: Reading) {
        self.reading = what;
        self.numbers = [0; 6];
        self.count = 0;
    }

    fn finish_numbers(&mut self) {
        let n = self.numbers;
        match std::mem::replace(&mut self.reading, Reading::Dots) {
            Reading::Repeat => self.repeat = (n[0] as usize).clamp(1, MAX_SIDE),
            Reading::Colour => {
                let at = n[0] as usize % COLOURS;
                self.colour = at;
                match (self.count, n[1]) {
                    (4.., 1) => self.colours[at] = hls(n[2], n[3], n[4]),
                    (4.., 2) => self.colours[at] = percent([n[2], n[3], n[4]]),
                    _ => {}
                }
            }
            Reading::Raster => {
                let side = |v: u32| (v as usize).min(MAX_SIDE);
                self.announced = (side(n[2]), side(n[3]));
            }
            Reading::Dots => {}
        }
    }

    fn draw(&mut self, dots: u8, n: usize, budget: &mut Budget) {
        let end = (self.x + n).min(MAX_SIDE);
        let from = std::mem::replace(&mut self.x, end);
        if dots == 0 || from == end {
            self.width = self.width.max(end);
            return;
        }
        let top = self.band * BAND;
        let colour = self.colours[self.colour];
        for bit in (0..BAND).filter(|b| dots & (1 << b) != 0) {
            let y = top + bit;
            if self.rows.len() <= y {
                self.rows.resize_with(y + 1, Vec::new);
            }
            let row = &mut self.rows[y];
            // What was left out before it counts, too: it takes room.
            let grown = end.saturating_sub(row.len());
            if !budget.take(end - from) || !Pixels::fits(self.dots + grown) {
                self.full = true;
                return;
            }
            if grown > 0 {
                self.dots += grown;
                row.resize(end, [0; 4]);
            }
            row[from..end].fill(colour);
        }
        self.width = self.width.max(end);
    }

    pub fn finish(mut self, budget: &mut Budget) -> Option<Pixels> {
        if self.reading != Reading::Dots {
            self.finish_numbers();
        }
        let width = self.width.max(self.announced.0);
        // Dots below the announced size are padding of the last band.
        let height = match self.announced.1 {
            0 => self.rows.len(),
            h => h,
        };
        if self.rows.is_empty() || !Pixels::fits(width * height) || !budget.take(width * height) {
            return None;
        }
        let mut bgra = vec![0; width * height * 4];
        for (row, to) in self.rows.iter().zip(bgra.chunks_exact_mut(width * 4)) {
            to[..row.len() * 4].copy_from_slice(row.as_flattened());
        }
        Pixels::new(width, height, bgra)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(s: &str) -> Option<Pixels> {
        let mut six = Sixel::new();
        let mut budget = Budget::full();
        // As it comes: in pieces.
        for b in s.as_bytes().chunks(3) {
            six.feed(b, &mut budget);
        }
        six.finish(&mut budget)
    }

    fn at(p: &Pixels, x: usize, y: usize) -> [u8; 4] {
        let i = (y * p.width + x) * 4;
        p.bgra[i..i + 4].try_into().unwrap()
    }

    const RED: [u8; 4] = [0, 0, 255, 255];
    const NONE: [u8; 4] = [0; 4];

    #[test]
    fn dots_repeats_and_bands() {
        // One column of six, three of the topmost dot, then a second band.
        let p = picture("#1;2;100;0;0#1~!3@-@").unwrap();
        assert_eq!((p.width, p.height), (4, 7));
        assert_eq!([at(&p, 0, 0), at(&p, 0, 5), at(&p, 3, 0)], [RED; 3]);
        assert_eq!([at(&p, 1, 1), at(&p, 1, 6)], [NONE; 2]);
        assert_eq!(at(&p, 0, 6), RED);
    }

    #[test]
    fn colours_over_each_other_and_the_announced_size() {
        let p = picture("\"1;1;2;4#1;2;0;0;100#1~~$#2;2;100;0;0#2?@").unwrap();
        assert_eq!(
            (p.width, p.height),
            (2, 4),
            "two rows of the band are padding"
        );
        assert_eq!((at(&p, 0, 0), at(&p, 1, 0)), ([255, 0, 0, 255], RED));
        assert_eq!(hls(120, 50, 100), RED);
        assert_eq!(hls(0, 50, 100), [255, 0, 0, 255]);
        assert_eq!(hls(77, 100, 100), [255; 4]);
    }

    #[test]
    fn nothing_and_nonsense() {
        assert!(picture("").is_none());
        assert!(picture("#1;2;3").is_none());
        assert!(picture("\"1;1;4000;4000").is_none(), "a size without a dot");
        assert!(picture("!99999999999999999999;;;;;;;;;;;;~").is_some());
    }

    #[test]
    fn a_picture_has_an_end() {
        // Wider and higher than allowed: cut, not grown.
        let p = picture(&"!4294967295@-".repeat(5_000));
        assert!(p.is_none_or(|p| p.width <= MAX_SIDE && p.height <= MAX_SIDE));
        let mut six = Sixel::new();
        let mut budget = Budget::full();
        for _ in 0..200_000 {
            six.feed(b"$!4096~", &mut budget);
        }
        assert!(six.full, "drawing over itself ends with the budget");
        assert!(six.dots <= MAX_SIDE * BAND);
    }
}
