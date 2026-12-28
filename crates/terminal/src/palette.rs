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
    /// Red, blue and magenta (1, 4, 5) as a *background*. Programs put light text on these three (Midnight Commander's
    /// panels, dialogs, error messages) and dark text on green, yellow and cyan. A dark scheme's own are pale, to be
    /// read as text, so there these are deep; in the light schemes they equal `ansi`.
    pub fills: [u32; 3],
    /// ANSI black (0, and dim black) when it is the *text* colour. `ansi[0]` stays the colour of black backgrounds
    /// (status lines, `\e[40m`), where white text must stay readable on it. Equal to `ansi[0]` in Night and Day;
    /// High contrast needs black text readable on its black background (RC1 S13.01).
    pub black_text: u32,
    /// Everything else drawn inside the grid comes from the scheme too, never from the UI theme, so a scheme that
    /// differs from the theme (Light chrome with a dark scheme, or the reverse) stays readable (TERM-126, review M1):
    /// link underline and text on hover, the failed-prompt mark, the IME composition background, the scrollbar.
    pub link: u32,
    pub mark_error: u32,
    pub preedit_bg: u32,
    pub scrollbar: u32,
    /// The scrollbar while pointed at or dragged.
    pub scrollbar_active: u32,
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
            fills: [0x8F2730, 0x1F4A9E, 0x6E3286],
            black_text: 0x232A35,
            link: 0x8FA6FF,
            mark_error: 0xF2777A,
            preedit_bg: 0x1E2026,
            scrollbar: 0x6C717C,
            scrollbar_active: 0xB0B4BD,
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
            fills: [0xB3262E, 0x2457B8, 0x8B3CA8],
            black_text: 0x1E242D,
            link: 0x2F49B8,
            mark_error: 0xA8231B,
            preedit_bg: 0xFCFBF9,
            scrollbar: 0x777469,
            scrollbar_active: 0x4F4C46,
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
            fills: [0x8A1F1F, 0x1B3F94, 0x6A2A80],
            black_text: 0x969696,
            link: 0x9CC2FF,
            mark_error: 0xFF8A80,
            preedit_bg: 0x161616,
            scrollbar: 0x9A9A9A,
            scrollbar_active: 0xEDEDED,
        }
    }

    /// "MyXterm Graphite": the Graphite theme's dark grey. Plain colours recede, bright ones stand out.
    pub fn graphite() -> Palette {
        Palette {
            foreground: 0xDDDFE3,
            background: 0x2B2D31,
            cursor: 0xB2C2FF,
            cursor_text: 0x1B1C1F,
            selection: 0x44567E,
            search_match: 0x5A4C28,
            search_current: 0xE0A84A,
            search_current_text: 0x1B1C1F,
            ansi: [
                0x3A3D43, // black
                0xDE8078, // red
                0x86AA72, // green
                0xBCA05E, // yellow
                0x7FA1D2, // blue
                0xB98DC1, // magenta
                0x6DADB0, // cyan
                0xBFC3CA, // white
                0x9197A2, // bright black
                0xF2A29A, // bright red
                0xB2E096, // bright green
                0xEBD28C, // bright yellow
                0xA8C8F5, // bright blue
                0xDBB2E3, // bright magenta
                0x9ADDDF, // bright cyan
                0xF2F3F5, // bright white
            ],
            fills: [0x7E332D, 0x2F4C84, 0x693C72],
            black_text: 0x3A3D43,
            link: 0xB2C2FF,
            mark_error: 0xF2A29A,
            preedit_bg: 0x404348,
            scrollbar: 0x8A8F99,
            scrollbar_active: 0xC5C8CF,
        }
    }

    /// "MyXterm Graphite Black": black, deeper plain colours and vivid bright ones, as in classic terminals.
    pub fn graphite_black() -> Palette {
        Palette {
            foreground: 0xD8DADF,
            background: 0x000000,
            cursor: 0xA6EE80,
            cursor_text: 0x101114,
            selection: 0x2F4370,
            search_match: 0x4A3D1C,
            search_current: 0xE0A84A,
            search_current_text: 0x101114,
            ansi: [
                0x24262A, // black
                0xD4655B, // red
                0x62994A, // green
                0xB9983F, // yellow
                0x6B9AE2, // blue
                0xB970C8, // magenta
                0x68BDC2, // cyan
                0xC6C9CF, // white
                0x7F848D, // bright black
                0xFF8D83, // bright red
                0xA6EE80, // bright green
                0xFBE58A, // bright yellow
                0x90C1FF, // bright blue
                0xE58FF2, // bright magenta
                0x9FF0F2, // bright cyan
                0xFFFFFF, // bright white
            ],
            fills: [0x8E2A24, 0x23489A, 0x702F80],
            black_text: 0x24262A,
            link: 0x8FA6FF,
            mark_error: 0xFF8D83,
            preedit_bg: 0x24262A,
            scrollbar: 0x70757E,
            scrollbar_active: 0xC5C8CF,
        }
    }

    /// "MyXterm Slate": a neutral, low-saturation dark scheme for long log reading (TERM-126). Original values: a
    /// blue-grey plane (not black, so the pane edge shows against dark chrome); the six hues sit at OKLCH angles
    /// 27° (red), 150° (green), 80° (yellow), 255° (blue), 325° (magenta) and 205° (cyan) with low chroma, each
    /// solved for lightness against the background (≥ 5:1 normal, ≥ 7:1 bright) and hand-tuned. Red and green also
    /// differ in lightness (5.0 vs 6.7:1), so they separate without hue for colour-vision deficiency.
    pub fn slate() -> Palette {
        Palette {
            foreground: 0xD5DAE1,
            background: 0x1D222A,
            cursor: 0xE3C38A,
            cursor_text: 0x1D222A,
            selection: 0x3A4557,
            search_match: 0x5A4B2A,
            search_current: 0xD9A953,
            search_current_text: 0x1D222A,
            ansi: [
                0x2B323D, // black
                0xC97B73, // red
                0x7FB487, // green
                0xC0A063, // yellow
                0x7398C8, // blue
                0xB386B6, // magenta
                0x55A7AF, // cyan
                0xB4BBC6, // white
                0x768194, // bright black
                0xDEA099, // bright red
                0xA3CFAA, // bright green
                0xD8BE8A, // bright yellow
                0x9BB7DC, // bright blue
                0xCBA6CD, // bright magenta
                0x86C4CA, // bright cyan
                0xEEF1F5, // bright white
            ],
            fills: [0x78352F, 0x2F4A78, 0x643868],
            black_text: 0x2B323D,
            link: 0x8FB2E6,
            mark_error: 0xDE7F76,
            preedit_bg: 0x2A303A,
            scrollbar: 0x6D7686,
            scrollbar_active: 0xADB4C0,
        }
    }

    /// "MyXterm Sand": a warm, low-glare light scheme for long sessions in bright rooms (TERM-126). Original values:
    /// an off-white plane with a slight yellow cast (never pure white), a warm near-black foreground, and the same six
    /// OKLCH hue angles as [`Palette::slate`], darkened and desaturated until each holds ≥ 4.5:1 on the background.
    /// Yellow is an ochre (the colour that always fails on light); white and bright white are warm greys, as in Day.
    /// Bright colours differ from normal ones more by saturation than by lightness.
    pub fn sand() -> Palette {
        Palette {
            foreground: 0x2A251E,
            background: 0xF1ECDF,
            cursor: 0x34609A,
            cursor_text: 0xFFFFFF,
            selection: 0xD8CDB0,
            search_match: 0xEBD58F,
            search_current: 0xC98A2B,
            search_current_text: 0x2A251E,
            ansi: [
                0x2A251E, // black
                0x9A3F36, // red
                0x2F6B3E, // green
                0x7A5714, // yellow
                0x34609B, // blue
                0x7D4A84, // magenta
                0x0B6A73, // cyan
                0x625A4E, // white
                0x6E675B, // bright black
                0xAB473C, // bright red
                0x26743F, // bright green
                0x86600E, // bright yellow
                0x3768AA, // bright blue
                0x8B5297, // bright magenta
                0x09737F, // bright cyan
                0x433C33, // bright white
            ],
            fills: [0x9A3F36, 0x34609B, 0x7D4A84],
            black_text: 0x2A251E,
            link: 0x2F55A8,
            mark_error: 0xA8352B,
            preedit_bg: 0xFBF8F0,
            scrollbar: 0x8A8170,
            scrollbar_active: 0x5A5246,
        }
    }
}

/// The bundled terminal colour schemes a user can pick in Settings → Terminal (TERM-126). Night, Day and Night HC are
/// also what "Automatic" uses for the Dark, Light and High contrast themes, Graphite Black for the Graphite theme. Every
/// scheme is an original MyXterm one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scheme {
    Night,
    Day,
    NightHc,
    Slate,
    Sand,
    Graphite,
    GraphiteBlack,
}

impl Scheme {
    pub const ALL: [Scheme; 7] = [
        Scheme::Night,
        Scheme::Day,
        Scheme::NightHc,
        Scheme::Graphite,
        Scheme::GraphiteBlack,
        Scheme::Slate,
        Scheme::Sand,
    ];

    /// The stable id written to settings.toml.
    pub fn id(self) -> &'static str {
        match self {
            Scheme::Night => "night",
            Scheme::Day => "day",
            Scheme::NightHc => "night-hc",
            Scheme::Slate => "slate",
            Scheme::Sand => "sand",
            Scheme::Graphite => "graphite",
            Scheme::GraphiteBlack => "graphite-black",
        }
    }

    pub fn from_id(id: &str) -> Option<Scheme> {
        Scheme::ALL.into_iter().find(|s| s.id() == id)
    }

    /// The name shown in Settings.
    pub fn name(self) -> &'static str {
        match self {
            Scheme::Night => "MyXterm Night",
            Scheme::Day => "MyXterm Day",
            Scheme::NightHc => "MyXterm Night HC",
            Scheme::Slate => "MyXterm Slate",
            Scheme::Sand => "MyXterm Sand",
            Scheme::Graphite => "MyXterm Graphite",
            Scheme::GraphiteBlack => "MyXterm Graphite Black",
        }
    }

    pub fn palette(self) -> Palette {
        match self {
            Scheme::Night => Palette::dark(),
            Scheme::Day => Palette::light(),
            Scheme::NightHc => Palette::high_contrast(),
            Scheme::Slate => Palette::slate(),
            Scheme::Sand => Palette::sand(),
            Scheme::Graphite => Palette::graphite(),
            Scheme::GraphiteBlack => Palette::graphite_black(),
        }
    }

    /// A light background (dark text).
    pub fn is_light(self) -> bool {
        matches!(self, Scheme::Day | Scheme::Sand)
    }

    /// Meets the high-contrast bar (every text colour ≥ 7:1).
    pub fn is_high_contrast(self) -> bool {
        self == Scheme::NightHc
    }
}

/// The user's own colours over the chosen scheme (issue #238, Settings → Terminal → Custom colours): the 16 ANSI
/// colours, and optionally the foreground, background and cursor. `Copy` and small, so a pane compares it every frame
/// without allocating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorOverrides {
    pub ansi: [u32; 16],
    pub foreground: Option<u32>,
    pub background: Option<u32>,
    pub cursor: Option<u32>,
}

/// The classic VGA / xterm colours (black background), the usual fix for Midnight Commander's blue panels; the
/// colours of issue #238. Foreground, background and cursor follow.
pub const CLASSIC_COLORS: [u32; 19] = [
    0x000000, 0xBB0000, 0x00BB00, 0xBBBB00, 0x0000BB, 0xBB00BB, 0x00BBBB, 0xBBBBBB, 0x555555,
    0xFF5555, 0x55FF55, 0xFFFF55, 0x5555FF, 0xFF55FF, 0x55FFFF, 0xFFFFFF, 0xBBBBBB, 0x000000,
    0x00FF00,
];

impl ColorOverrides {
    /// Reads colours from free text: every `#RRGGBB` or bare 6-digit hex word, in order. 16 are the ANSI colours;
    /// 17, 18 or 19 add the foreground, background and cursor. So a pasted list, a settings line or a script of
    /// `printf '\033]4;%d;%s\007'` lines with `\033]10;…` / `11` / `12` after them all work. Nothing found: `Ok(None)`.
    pub fn parse(text: &str) -> Result<Option<ColorOverrides>, String> {
        // With any `#` in the text only `#RRGGBB` counts (a script's numbers such as 100000 are not colours);
        // without one, every 6-digit hex word does (`BB0000 00BB00 …`).
        let hashed = text.contains('#');
        let found: Vec<u32> = text
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '#')
            .filter_map(|w| {
                let hex = match w.strip_prefix('#') {
                    Some(h) => h,
                    None if hashed => return None,
                    None => w,
                };
                if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
                    return None;
                }
                u32::from_str_radix(hex, 16).ok()
            })
            .collect();
        match found.len() {
            0 => Ok(None),
            16..=19 => Ok(Some(ColorOverrides::from_list(&found))),
            n => Err(format!(
                "Found {n} colour{}: give 16 (ANSI 0 to 15), then optionally the foreground, background and cursor.",
                if n == 1 { "" } else { "s" }
            )),
        }
    }

    /// From 16 to 19 colours in order (see [`Self::parse`]); extra ones are ignored, missing ANSI ones are black.
    pub fn from_list(c: &[u32]) -> ColorOverrides {
        let mut ansi = [0u32; 16];
        for (a, v) in ansi.iter_mut().zip(c) {
            *a = *v;
        }
        ColorOverrides {
            ansi,
            foreground: c.get(16).copied(),
            background: c.get(17).copied(),
            cursor: c.get(18).copied(),
        }
    }

    /// The colours as `#RRGGBB` words, in the order [`Self::parse`] reads them.
    pub fn to_words(&self) -> Vec<String> {
        let mut out: Vec<String> = self.ansi.iter().map(|c| format!("#{c:06X}")).collect();
        for c in [self.foreground, self.background, self.cursor] {
            match c {
                Some(c) => out.push(format!("#{c:06X}")),
                None => break,
            }
        }
        out
    }
}

impl Palette {
    /// This palette with the user's colours on top (see [`ColorOverrides`]). Black text is ANSI black, as in
    /// xterm (Midnight Commander draws black text on cyan); the character under a block cursor is black or white,
    /// whichever reads better on the cursor.
    pub fn with_overrides(mut self, o: &ColorOverrides) -> Palette {
        self.ansi = o.ansi;
        self.fills = [o.ansi[1], o.ansi[4], o.ansi[5]];
        self.black_text = o.ansi[0];
        if let Some(f) = o.foreground {
            self.foreground = f;
        }
        if let Some(b) = o.background {
            self.background = b;
        }
        if let Some(cur) = o.cursor {
            self.cursor = cur;
            self.cursor_text = if contrast_ratio(cur, 0x000000) >= contrast_ratio(cur, 0xFFFFFF) {
                0x000000
            } else {
                0xFFFFFF
            };
        }
        self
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
    /// ANSI colour `i` as a background.
    fn fill(&self, i: usize) -> u32 {
        match i {
            1 => self.fills[0],
            4 => self.fills[1],
            5 => self.fills[2],
            _ => self.ansi[i],
        }
    }

    fn index(&self, i: u8, overrides: &Colors, is_fg: bool) -> u32 {
        if let Some(c) = overrides[usize::from(i)] {
            return rgb(c);
        }
        if i == 0 && is_fg {
            self.black_text
        } else if i < 16 && !is_fg {
            self.fill(usize::from(i))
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
            _ if idx < 16 && !is_fg => self.fill(idx),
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

    /// Issue #238: the reporter's script, pasted as is, gives the 16 colours and the foreground, background and
    /// cursor it sets with OSC 10 / 11 / 12.
    #[test]
    fn custom_colours_come_from_a_pasted_list_or_script() {
        let script = "colors=(\n    '#000000'\n    '#BB0000'\n    '#00BB00'\n    '#BBBB00'\n    '#0000BB'\n    '#BB00BB'\n    '#00BBBB'\n    '#BBBBBB'\n    '#555555'\n    '#FF5555'\n    '#55FF55'\n    '#FFFF55'\n    '#5555FF'\n    '#FF55FF'\n    '#55FFFF'\n    '#FFFFFF'\n)\nfor i in \"${!colors[@]}\"; do\n    printf '\\033]4;%d;%s\\007' \"$i\" \"${colors[$i]}\"\ndone\nprintf '\\033]10;#BBBBBB\\007'\nprintf '\\033]11;#000000\\007'\nprintf '\\033]12;#00FF00\\007'\n";
        let o = ColorOverrides::parse(script).expect("ok").expect("colours");
        assert_eq!(o, ColorOverrides::from_list(&CLASSIC_COLORS));
        assert_eq!(o.ansi[4], 0x0000BB);
        assert_eq!(
            (o.foreground, o.background, o.cursor),
            (Some(0xBBBBBB), Some(0), Some(0x00FF00))
        );
        // Bare hex words, 16 of them: no foreground, background or cursor.
        let bare = "000000 BB0000 00BB00 BBBB00 0000BB BB00BB 00BBBB BBBBBB 555555 FF5555 55FF55 FFFF55 5555FF FF55FF 55FFFF FFFFFF";
        let o = ColorOverrides::parse(bare).expect("ok").expect("colours");
        assert_eq!(o.ansi[8], 0x555555);
        assert_eq!(o.foreground, None);
        // The words round-trip.
        let words = ColorOverrides::from_list(&CLASSIC_COLORS)
            .to_words()
            .join(" ");
        assert_eq!(
            ColorOverrides::parse(&words).expect("ok"),
            Some(ColorOverrides::from_list(&CLASSIC_COLORS))
        );
        assert_eq!(
            ColorOverrides::parse("  ").expect("ok"),
            None,
            "empty: the scheme's own colours"
        );
        assert!(
            ColorOverrides::parse("#112233 #445566").is_err(),
            "2 colours"
        );
        assert!(
            ColorOverrides::parse(&"#112233 ".repeat(20)).is_err(),
            "20 colours"
        );
    }

    #[test]
    fn overrides_replace_the_ansi_colours_and_keep_the_rest_of_the_scheme() {
        let night = Palette::dark();
        let o = ColorOverrides::from_list(&CLASSIC_COLORS[..16]);
        let p = night.clone().with_overrides(&o);
        assert_eq!(p.ansi, o.ansi);
        assert_eq!(
            p.black_text, 0x000000,
            "black text is ANSI black, as in xterm"
        );
        assert_eq!(
            (p.foreground, p.background, p.cursor),
            (night.foreground, night.background, night.cursor)
        );
        assert_eq!(p.selection, night.selection);
        let p = night.with_overrides(&ColorOverrides::from_list(&CLASSIC_COLORS));
        assert_eq!(
            (p.foreground, p.background, p.cursor),
            (0xBBBBBB, 0x000000, 0x00FF00)
        );
        assert_eq!(p.cursor_text, 0x000000, "black reads better on green");
        // mc's panel: white text on the blue background is readable again (it was light blue in Night).
        assert!(contrast_ratio(p.ansi[7], p.ansi[4]) > 4.5);
    }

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
        for s in Scheme::ALL.into_iter().filter(|s| !s.is_high_contrast()) {
            let p = s.palette();
            assert_eq!(p.black_text, p.ansi[0], "{}", s.name());
        }
    }

    #[test]
    fn default_is_dark() {
        assert_eq!(Palette::default(), Palette::dark());
    }

    #[test]
    fn ansi_colours_are_distinct() {
        for s in Scheme::ALL {
            let p = s.palette();
            for i in 0..16 {
                for j in (i + 1)..16 {
                    assert_ne!(
                        p.ansi[i],
                        p.ansi[j],
                        "{}: {} == {}",
                        s.name(),
                        NAMES[i],
                        NAMES[j]
                    );
                }
            }
        }
    }

    /// TERM-126: the two schemes added for Settings → Terminal meet the same bar as Night and Day.
    /// Light text reads on the three backgrounds programs put it on, without being changed.
    #[test]
    fn light_text_reads_on_the_dark_schemes_fills() {
        for s in Scheme::ALL {
            let p = s.palette();
            if s.is_light() {
                assert_eq!(p.fills, [p.ansi[1], p.ansi[4], p.ansi[5]], "{}", s.name());
                continue;
            }
            for fill in p.fills {
                for text in [p.ansi[7], p.ansi[15], p.ansi[11], p.foreground] {
                    let c = contrast_ratio(text, fill);
                    assert!(
                        c >= 4.5,
                        "{}: #{text:06X} on #{fill:06X} = {c:.2}",
                        s.name()
                    );
                }
                assert!(
                    contrast_ratio(fill, p.background) >= 1.5,
                    "{}: seen",
                    s.name()
                );
            }
        }
    }

    #[test]
    fn slate_and_sand_contrast() {
        check(&Palette::slate(), "slate", 4.5, 3.0, 3.0);
        check(&Palette::sand(), "sand", 4.5, 3.0, 3.0);
    }

    /// The Graphite schemes: the same bar, and a bold (bright) colour always stands out from its plain one.
    #[test]
    fn graphite_contrast() {
        for (p, name) in [
            (Palette::graphite(), "graphite"),
            (Palette::graphite_black(), "graphite black"),
        ] {
            check(&p, name, 4.5, 3.0, 3.0);
            for i in 1..8 {
                let (plain, bright) = (
                    contrast_ratio(p.ansi[i], p.background),
                    contrast_ratio(p.ansi[i + 8], p.background),
                );
                assert!(
                    bright >= plain * 1.3,
                    "{name} {}: {plain:.2} -> {bright:.2}",
                    NAMES[i]
                );
            }
        }
    }

    /// TERM-126 (review M1): what the grid draws besides cell colours is readable on the scheme's own background in
    /// every scheme, so a scheme that differs from the UI theme never shows a theme colour on the wrong plane: links
    /// as text (4.5:1, 7:1 in HC), the failed-prompt mark and the scrollbar as non-text (3:1), composition text on
    /// its plate.
    #[test]
    fn grid_marks_are_readable_in_every_scheme() {
        let mut failures = Vec::new();
        for s in Scheme::ALL {
            let p = s.palette();
            let text = if s.is_high_contrast() { 7.0 } else { 4.5 };
            for (what, a, b, min) in [
                ("link", p.link, p.background, text),
                ("failed-prompt mark", p.mark_error, p.background, 3.0),
                ("scrollbar", p.scrollbar, p.background, 3.0),
                ("scrollbar active", p.scrollbar_active, p.background, 3.0),
                ("composition text", p.foreground, p.preedit_bg, text),
                ("cursor on composition", p.cursor, p.preedit_bg, 3.0),
            ] {
                let r = contrast_ratio(a, b);
                if r < min {
                    failures.push(format!(
                        "{} {what}: #{a:06X} on #{b:06X} = {r:.2}",
                        s.name()
                    ));
                }
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    }

    #[test]
    fn scheme_ids_round_trip_and_names_are_unique() {
        let mut names = Vec::new();
        for s in Scheme::ALL {
            assert_eq!(Scheme::from_id(s.id()), Some(s));
            assert!(s.name().starts_with("MyXterm "), "an original scheme");
            names.push(s.name());
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), Scheme::ALL.len());
        assert_eq!(Scheme::from_id("solarized"), None);
        // Light schemes have light backgrounds, dark ones dark backgrounds.
        for s in Scheme::ALL {
            let bg = relative_luminance(s.palette().background);
            assert_eq!(s.is_light(), bg > 0.5, "{}", s.name());
        }
    }
}
