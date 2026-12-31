//! Text that stays readable on the background a program chose for it.
//!
//! Programs such as Midnight Commander pick text and background by their ANSI numbers and expect the classic colours:
//! light grey on dark blue. A scheme whose "white" is a dark grey (a light scheme) or whose "blue" is a pale one (a
//! dark scheme) turns that into grey on grey. The scheme can't be right for both uses of a number, so the text colour
//! moves towards white or black until it stands out from its own cell.
//!
//! Left alone: text on the terminal's own background (the schemes are tested for that), pairs a program made of fixed
//! colours only, equal colours (hidden on purpose), and glyphs that are shapes rather than text, whose colour must meet
//! the background of the cell beside them (Powerline separators, block elements).

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::Color;
use std::cell::Cell;
use std::sync::LazyLock;

/// WCAG's bar for text of normal size.
const MIN: f32 = 4.5;
/// The same for text the program asked to dim (SGR 2): it stays quieter than the rest.
const MIN_DIM: f32 = 2.5;

/// sRGB channel to linear light: the only costly step of the contrast formula.
static LINEAR: LazyLock<[f32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|v| {
        let s = v as f64 / 255.0;
        (if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }) as f32
    })
});

/// Whether the scheme gives this colour, not the program (24-bit, the fixed 16–255, or set with OSC 4/10/11).
fn from_scheme(c: Color, overrides: &Colors) -> bool {
    match c {
        Color::Spec(_) => false,
        Color::Indexed(i) => i < 16 && overrides[usize::from(i)].is_none(),
        Color::Named(n) => overrides[n].is_none(),
    }
}

/// Glyphs that fill (part of) their cell: block elements and Powerline separators.
fn is_shape(ch: char) -> bool {
    matches!(ch, '\u{2580}'..='\u{259F}' | '\u{E0B0}'..='\u{E0D7}')
}

/// Answers kept per frame. A screen uses few pairs of colours, so nearly every cell finds its own here.
const KEPT: usize = 256;

/// Whether `ch` in a text colour must look like the same colour as a background: Powerline separators always go from one
/// segment to the next, block elements only where the cell has a background too (alone they are a bar or a picture).
#[inline]
pub(crate) fn joins(ch: char, bg: bool) -> bool {
    ch >= '\u{2580}' && is_shape(ch) && (bg || ch >= '\u{E0B0}')
}

/// Adjusts text colours. Made for one frame, without allocating.
pub(crate) struct Readable {
    linear: &'static [f32; 256],
    kept: [Cell<(u32, u32, f32, u32)>; KEPT],
}

impl Readable {
    pub(crate) fn new() -> Readable {
        Readable {
            linear: &LINEAR,
            // Equal colours, which `on` never looks up.
            kept: [const { Cell::new((0, 0, 0.0, 0)) }; KEPT],
        }
    }

    /// The text colour of a cell: `ch` with its flags, the text and background colours it `asked` for, and what those
    /// are drawn in. Not for a cell without a background: that is the terminal's own.
    #[inline]
    pub(crate) fn text(
        &self,
        (ch, flags): (char, Flags),
        asked: (Color, Color),
        (fg, bg): (u32, u32),
        overrides: &Colors,
    ) -> u32 {
        if is_shape(ch) || !(from_scheme(asked.0, overrides) || from_scheme(asked.1, overrides)) {
            return fg;
        }
        self.on(
            fg,
            bg,
            if flags.contains(Flags::DIM) {
                MIN_DIM
            } else {
                MIN
            },
        )
    }

    /// `fg`, moved as little as needed to reach `min`:1 on `bg`.
    #[inline]
    fn on(&self, fg: u32, bg: u32, min: f32) -> u32 {
        if fg == bg {
            return fg;
        }
        let hash = (fg ^ bg.rotate_left(13)).wrapping_mul(0x9E37_79B1);
        let kept = &self.kept[hash as usize >> 24];
        let (f, b, m, out) = kept.get();
        if (f, b) == (fg, bg) && m == min {
            return out;
        }
        let out = self.find(fg, bg, min);
        kept.set((fg, bg, min, out));
        out
    }

    fn luminance(&self, c: u32) -> f32 {
        let l = |s: u32| self.linear[(c >> s & 0xff) as usize];
        0.2126 * l(16) + 0.7152 * l(8) + 0.0722 * l(0)
    }

    fn find(&self, fg: u32, bg: u32, min: f32) -> u32 {
        let ground = self.luminance(bg);
        let reaches = |c: u32| {
            let l = self.luminance(c);
            (l.max(ground) + 0.05) / (l.min(ground) + 0.05) >= min
        };
        if reaches(fg) {
            return fg;
        }
        // First the way it already leans, so light text stays light where that can work.
        let ends = if self.luminance(fg) > ground {
            [0xFF_FF_FF, 0]
        } else {
            [0, 0xFF_FF_FF]
        };
        let Some(end) = ends.into_iter().find(|e| reaches(*e)) else {
            return ends[0]; // not at 4.5: black or white reaches that on every colour
        };
        // The smallest of 16 steps that is enough. Once a step reaches `min`, every later one does.
        let (mut low, mut high) = (0, 16);
        while high - low > 1 {
            let mid = (low + high) / 2;
            if reaches(mix(fg, end, mid)) {
                high = mid;
            } else {
                low = mid;
            }
        }
        mix(fg, end, high)
    }
}

/// `n` sixteenths of the way from `a` to `b`.
fn mix(a: u32, b: u32, n: u32) -> u32 {
    let ch = |s: u32| ((a >> s & 0xff) * (16 - n) + (b >> s & 0xff) * n + 8) / 16;
    ch(16) << 16 | ch(8) << 8 | ch(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Scheme, contrast_ratio};

    #[test]
    fn every_pair_of_a_scheme_becomes_readable() {
        let r = Readable::new();
        for s in Scheme::ALL {
            let p = s.palette();
            for bg in p.ansi.into_iter().chain(p.fills) {
                for fg in p.ansi.into_iter().chain([p.foreground, p.black_text]) {
                    let out = r.on(fg, bg, MIN);
                    if fg == bg {
                        assert_eq!(out, fg, "hidden on purpose");
                        continue;
                    }
                    let c = contrast_ratio(out, bg);
                    assert!(
                        c >= 4.49,
                        "{}: #{fg:06X} on #{bg:06X} became #{out:06X}, {c:.2}",
                        s.name()
                    );
                    if contrast_ratio(fg, bg) >= 4.51 {
                        assert_eq!(out, fg, "was readable already");
                    }
                }
            }
        }
    }

    #[test]
    fn light_text_stays_light_where_it_can() {
        let r = Readable::new();
        let day = Scheme::Day.palette();
        let out = r.on(day.ansi[7], day.ansi[4], MIN);
        let (text, blue) = (
            crate::relative_luminance(out),
            crate::relative_luminance(day.ansi[4]),
        );
        assert!(text > blue, "#{out:06X}");
    }

    #[test]
    fn it_moves_no_further_than_needed() {
        let r = Readable::new();
        let out = r.on(0x777777, 0x000000, 7.0);
        let c = contrast_ratio(out, 0);
        assert!((7.0..8.6).contains(&c), "{c}");
    }
}
