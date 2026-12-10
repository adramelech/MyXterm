//! Terminal colour scheme (independent of UI chrome tokens, UI_SPEC §9) and colour resolution.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};

/// `0xRRGGBB` colours.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    pub foreground: u32,
    pub background: u32,
    pub cursor: u32,
    /// The character under a filled block cursor.
    pub cursor_text: u32,
    pub selection: u32,
    /// Background of every scrollback-search match (text keeps its own colour).
    pub search_match: u32,
    /// Background and text of the current search match.
    pub search_current: u32,
    pub search_current_text: u32,
    /// ANSI 0–15.
    pub ansi: [u32; 16],
    /// ANSI black (0, and dim black) when it is the *text* colour. `ansi[0]` stays the colour of black backgrounds
    /// (status lines, `\e[40m`), where white text must stay readable on it. Equal to `ansi[0]` in Night and Day;
    /// High contrast needs black text readable on its black background (RC1 S13.01).
    pub black_text: u32,
}

impl Default for Palette {
    fn default() -> Palette {
        Palette::dark()
    }
}

impl Palette {
    /// "MyXterm Night", the default. Original values (not derived from any published scheme), tuned on the app's
    /// TERMINAL plane `#0E0F12`: every ANSI colour except black is ≥ 4.5:1 on the background, bright black (comments,
    /// dim text) ≥ 3:1; asserted by `tests::*_contrast`. Black is raised just enough to read as a surface.
    pub fn dark() -> Palette {
        Palette {
            foreground: 0xDCE2EA,
            background: 0x0E0F12,
            cursor: 0x8DAAFF,
            cursor_text: 0x0B0E13,
            selection: 0x2C3B52,
            search_match: 0x4A3D1C,
            search_current: 0xE8A33D,
            search_current_text: 0x101319,
            ansi: [
                0x232A35, // black
                0xEF7B72, // red
                0x7FCB8A, // green
                0xE3BE6C, // yellow
                0x6FA8F5, // blue
                0xC792E0, // magenta
                0x55C4C8, // cyan
                0xBAC3CF, // white
                0x6E7A8C, // bright black
                0xFF9C91, // bright red
                0xA2E3AA, // bright green
                0xF6D58E, // bright yellow
                0x98C3FF, // bright blue
                0xDDB3F2, // bright magenta
                0x86DEE0, // bright cyan
                0xF3F6FA, // bright white
            ],
            black_text: 0x232A35,
        }
    }

    /// JetBrains Darcula terminal colours, matched to the desktop theme's `#2B2B2B` terminal plane.
    pub fn darcula() -> Palette {
        Palette {
            foreground: 0xD4D4D4,
            background: 0x2B2B2B,
            cursor: 0xA9B7C6,
            cursor_text: 0x2B2B2B,
            selection: 0x214283,
            search_match: 0x514735,
            search_current: 0xCC7832,
            search_current_text: 0x1E1E1E,
            ansi: [
                0x2B2B2B, // black
                0xE8757D, // red
                0xA5C261, // green
                0xE6B566, // yellow
                0x82AAFF, // blue
                0xBF8234, // amber (matches the Darcula folder accent)
                0x80CBC4, // cyan
                0xD4D4D4, // white
                0x858585, // bright black
                0xF07178, // bright red
                0xB5D99C, // bright green
                0xF0C674, // bright yellow
                0xA9C6FF, // bright blue
                0xBF8234, // bright amber (matches the Darcula folder accent)
                0x9DE0D3, // bright cyan
                0xFFFFFF, // bright white
            ],
            black_text: 0x2B2B2B,
        }
    }

    /// "MyXterm Day": light companion of [`Palette::dark`]. On a light background "white" can't be near-white and stay
    /// readable, so white/bright white are mid and dark greys (≥ 4.5:1), like the other colours.
    pub fn light() -> Palette {
        Palette {
            foreground: 0x1E242D,
            background: 0xF0EFEB,
            cursor: 0x2F5FC4,
            cursor_text: 0xFFFFFF,
            selection: 0xC9D7EE,
            search_match: 0xF6E2A6,
            search_current: 0xF0A43A,
            search_current_text: 0x1E242D,
            ansi: [
                0x1E242D, // black
                0xB3262E, // red
                0x1D7A3A, // green
                0x8A5A00, // yellow
                0x2457B8, // blue
                0x8B3CA8, // magenta
                0x0F6E76, // cyan
                0x5C6573, // white
                0x646D7B, // bright black
                0xC4343A, // bright red
                0x1A7439, // bright green
                0x8F5D00, // bright yellow
                0x2F5FC0, // bright blue
                0x9444B2, // bright magenta
                0x0F7078, // bright cyan
                0x3A414C, // bright white
            ],
            black_text: 0x1E242D,
        }
    }

    /// "MyXterm Night HC": black background; every colour used as text, black and bright black included, is ≥ 7:1.
    /// Black as a background stays a dark grey (white text on it ≥ 7:1); black as text is a mid grey (S13.01: it was
    /// #3A3A3A, 1.8:1, nearly invisible).
    pub fn high_contrast() -> Palette {
        Palette {
            foreground: 0xFFFFFF,
            background: 0x000000,
            cursor: 0xFFD24A,
            cursor_text: 0x000000,
            selection: 0x1F4FA8,
            search_match: 0x5A4300,
            search_current: 0xFFD24A,
            search_current_text: 0x000000,
            ansi: [
                0x3A3A3A, // black
                0xFF8A80, // red
                0x7CF29A, // green
                0xFFE066, // yellow
                0x8CB8FF, // blue
                0xF0A6FF, // magenta
                0x6FF0F0, // cyan
                0xE6E6E6, // white
                0xB0B0B0, // bright black
                0xFFB0A8, // bright red
                0xA8FFBE, // bright green
                0xFFF0A0, // bright yellow
                0xB8D4FF, // bright blue
                0xF8C8FF, // bright magenta
                0xA8FFFF, // bright cyan
                0xFFFFFF, // bright white
            ],
            black_text: 0x969696,
        }
    }
}

/// WCAG 2.x relative luminance of a `0xRRGGBB` colour.
pub fn relative_luminance(c: u32) -> f64 {
    let lin = |v: u32| {
        let s = f64::from(v & 0xff) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c >> 16) + 0.7152 * lin(c >> 8) + 0.0722 * lin(c)
}

/// WCAG 2.x contrast ratio, 1.0 ..= 21.0.
pub fn contrast_ratio(a: u32, b: u32) -> f64 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn rgb(c: Rgb) -> u32 {
    (u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b)
}

/// xterm 256-colour table for indices 16–255.
fn indexed_256(i: u8) -> u32 {
    match i {
        16..=231 => {
            let i = u32::from(i - 16);
            let level = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
            (level(i / 36) << 16) | (level((i / 6) % 6) << 8) | level(i % 6)
        }
        232..=255 => {
            let v = 8 + u32::from(i - 232) * 10;
            (v << 16) | (v << 8) | v
        }
        _ => 0,
    }
}

/// Halves the brightness (SGR 2 / DIM).
pub fn dim(c: u32) -> u32 {
    let ch = |s: u32| ((c >> s) & 0xff) * 2 / 3;
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

impl Palette {
    fn index(&self, i: u8, overrides: &Colors, is_fg: bool) -> u32 {
        if let Some(c) = overrides[usize::from(i)] {
            return rgb(c);
        }
        if i == 0 && is_fg {
            self.black_text
        } else if i < 16 {
            self.ansi[usize::from(i)]
        } else {
            indexed_256(i)
        }
    }

    /// Foreground colour. `bold_is_bright` maps normal ANSI 0–7 to 8–15 when bold, as most terminals do.
    pub fn resolve(&self, color: Color, overrides: &Colors, is_fg: bool, bold: bool) -> u32 {
        match color {
            Color::Spec(c) => rgb(c),
            Color::Indexed(i) => {
                let i = if bold && i < 8 { i + 8 } else { i };
                self.index(i, overrides, is_fg)
            }
            Color::Named(n) => self.named(n, overrides, is_fg, bold),
        }
    }

    /// Background colour; `None` means "the terminal background" (so the UI can skip painting it).
    pub fn resolve_bg(&self, color: Color, overrides: &Colors) -> Option<u32> {
        match color {
            Color::Named(NamedColor::Background) => overrides[NamedColor::Background].map(rgb),
            other => Some(self.resolve(other, overrides, false, false)),
        }
    }

    fn named(&self, n: NamedColor, overrides: &Colors, is_fg: bool, bold: bool) -> u32 {
        if let Some(c) = overrides[n] {
            return rgb(c);
        }
        let idx = n as usize;
        match n {
            NamedColor::Foreground | NamedColor::BrightForeground => self.foreground,
            NamedColor::Background => self.background,
            NamedColor::Cursor => self.cursor,
            NamedColor::DimForeground => dim(self.foreground),
            _ if idx < 8 && bold && is_fg => self.ansi[idx + 8],
            NamedColor::Black if is_fg => self.black_text,
            _ if idx < 16 => self.ansi[idx],
            _ => {
                // Dim variants of the 8 base colours.
                let base = idx
                    .checked_sub(NamedColor::DimBlack as usize)
                    .filter(|b| *b < 8);
                base.map_or(self.foreground, |b| {
                    dim(if b == 0 && is_fg {
                        self.black_text
                    } else {
                        self.ansi[b]
                    })
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_and_grey_ramp() {
        assert_eq!(indexed_256(16), 0x000000);
        assert_eq!(indexed_256(231), 0xFFFFFF);
        assert_eq!(indexed_256(196), 0xFF0000);
        assert_eq!(indexed_256(232), 0x080808);
        assert_eq!(indexed_256(255), 0xEEEEEE);
    }

    #[test]
    fn dim_reduces_each_channel() {
        assert_eq!(dim(0x969696), 0x646464);
    }

    #[test]
    fn contrast_formula_matches_wcag_reference_values() {
        assert!((contrast_ratio(0x000000, 0xFFFFFF) - 21.0).abs() < 1e-9);
        assert!((contrast_ratio(0xFFFFFF, 0xFFFFFF) - 1.0).abs() < 1e-9);
        // #777777 on white is the textbook "just below AA" grey: 4.48:1.
        assert!((contrast_ratio(0x777777, 0xFFFFFF) - 4.478).abs() < 0.01);
    }

    const NAMES: [&str; 16] = [
        "black",
        "red",
        "green",
        "yellow",
        "blue",
        "magenta",
        "cyan",
        "white",
        "bright black",
        "bright red",
        "bright green",
        "bright yellow",
        "bright blue",
        "bright magenta",
        "bright cyan",
        "bright white",
    ];

    /// `text` = minimum for ANSI 1–7 and 9–15, the foreground and text on selection/search fills;
    /// `muted` = minimum for bright black; `cursor` = minimum for the cursor block against the background (non-text).
    fn check(p: &Palette, name: &str, text: f64, muted: f64, cursor: f64) {
        let mut failures = Vec::new();
        let mut need = |what: String, a: u32, b: u32, min: f64| {
            let r = contrast_ratio(a, b);
            if r < min {
                failures.push(format!("{what}: #{a:06X} on #{b:06X} = {r:.2} < {min}"));
            }
        };
        for (i, &c) in p.ansi.iter().enumerate().skip(1) {
            let min = if i == 8 { muted } else { text };
            need(format!("{name} {}", NAMES[i]), c, p.background, min);
        }
        need(
            format!("{name} foreground"),
            p.foreground,
            p.background,
            text.max(7.0),
        );
        need(
            format!("{name} foreground on selection"),
            p.foreground,
            p.selection,
            text,
        );
        need(
            format!("{name} foreground on match"),
            p.foreground,
            p.search_match,
            text,
        );
        need(
            format!("{name} current match text"),
            p.search_current_text,
            p.search_current,
            text,
        );
        need(format!("{name} cursor text"), p.cursor_text, p.cursor, text);
        need(format!("{name} cursor"), p.cursor, p.background, cursor);
        assert!(failures.is_empty(), "{failures:#?}");
    }

    #[test]
    fn dark_contrast() {
        let p = Palette::dark();
        assert_eq!(p.background, 0x0E0F12, "matches the app's TERMINAL plane");
        check(&p, "dark", 4.5, 3.0, 3.0);
    }

    #[test]
    fn darcula_contrast() {
        let p = Palette::darcula();
        assert_eq!(p.background, 0x2B2B2B);
        assert_eq!(p.ansi[5], 0xBF8234, "magenta uses the folder amber");
        assert_eq!(p.ansi[13], 0xBF8234, "bright magenta uses the folder amber");
        // The requested folder amber is a non-text icon colour; in the terminal its 4.35:1 contrast is just under AA.
        check(&p, "Darcula", 4.0, 3.0, 3.0);
    }

    #[test]
    fn light_contrast() {
        let p = Palette::light();
        // ENV_COLOUR_R1 §6.5: the softer Light TERMINAL plane (no near-white field for hours).
        assert_eq!(
            p.background, 0xF0EFEB,
            "matches the app's Light TERMINAL plane"
        );
        check(&p, "light", 4.5, 3.0, 3.0);
    }

    #[test]
    fn high_contrast_contrast() {
        check(&Palette::high_contrast(), "high contrast", 7.0, 7.0, 7.0);
    }

    /// RC1 S13.01: in High contrast every ANSI colour *as text* (SGR 30–37, 90–97 and 38;5;0–15, plain and bold) is
    /// ≥ 7:1 on the background, black included, while black as a *background* stays dark so white text on it reads.
    /// Fails while black text is #3A3A3A (1.8:1).
    #[test]
    fn high_contrast_every_ansi_text_colour_is_readable() {
        use alacritty_terminal::vte::ansi::NamedColor as N;
        let p = Palette::high_contrast();
        let none = Colors::default();
        let named = [
            N::Black,
            N::Red,
            N::Green,
            N::Yellow,
            N::Blue,
            N::Magenta,
            N::Cyan,
            N::White,
            N::BrightBlack,
            N::BrightRed,
            N::BrightGreen,
            N::BrightYellow,
            N::BrightBlue,
            N::BrightMagenta,
            N::BrightCyan,
            N::BrightWhite,
        ];
        let mut failures = Vec::new();
        for bold in [false, true] {
            for i in 0..16u8 {
                for (how, c) in [
                    ("indexed", Color::Indexed(i)),
                    ("named", Color::Named(named[usize::from(i)])),
                ] {
                    let fg = p.resolve(c, &none, true, bold);
                    let r = contrast_ratio(fg, p.background);
                    if r < 7.0 {
                        failures.push(format!(
                            "{} ({how}, bold {bold}): #{fg:06X} = {r:.2}",
                            NAMES[usize::from(i)]
                        ));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
        // Black as a background is unchanged: a dark surface white and bright white text stay readable on.
        let bg = p
            .resolve_bg(Color::Indexed(0), &none)
            .expect("black background");
        assert_eq!(bg, p.ansi[0]);
        assert!(contrast_ratio(p.ansi[7], bg) >= 7.0);
        assert!(contrast_ratio(p.ansi[15], bg) >= 7.0);
        // Black text stays distinct from the other colours.
        assert!(!p.ansi[1..].contains(&p.black_text));
    }

    /// Night and Day keep black text as black (a surface colour there, like other terminals).
    #[test]
    fn black_text_is_black_outside_high_contrast() {
        for p in [Palette::dark(), Palette::light()] {
            assert_eq!(p.black_text, p.ansi[0]);
        }
    }

    #[test]
    fn default_is_dark() {
        assert_eq!(Palette::default(), Palette::dark());
    }

    #[test]
    fn ansi_colours_are_distinct() {
        for p in [Palette::dark(), Palette::light(), Palette::high_contrast()] {
            for i in 0..16 {
                for j in (i + 1)..16 {
                    assert_ne!(p.ansi[i], p.ansi[j], "{} == {}", NAMES[i], NAMES[j]);
                }
            }
        }
    }
}
