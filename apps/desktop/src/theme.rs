//! UI design tokens (UI_SPEC v1.2 §9, dark palette from DES-003 C7). Single source for chrome colours and sizes.

use gpui::{Hsla, rgb};
use std::sync::atomic::{AtomicU8, Ordering};

/// The app theme. `color::*` constants are *roles* (their dark values double as keys); [`c`] maps a role to the
/// active theme's colour, so every view follows a theme switch without touching call sites (UI review R2 #2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
    HighContrast,
    /// Mid greys and softer text: calmer than Dark.
    Graphite,
}

impl Theme {
    /// Dark chrome (Dark, Graphite, High contrast): what the window's native title bar should match (BUG-058).
    pub fn is_dark(self) -> bool {
        self != Theme::Light
    }
}

static THEME: AtomicU8 = AtomicU8::new(0);

pub fn set_theme(t: Theme) {
    THEME.store(t as u8, Ordering::Relaxed);
}

pub fn theme() -> Theme {
    match THEME.load(Ordering::Relaxed) {
        1 => Theme::Light,
        2 => Theme::HighContrast,
        3 => Theme::Graphite,
        _ => Theme::Dark,
    }
}

/// The role of a shortcut in a menu row: quieter than the command it stands beside, and still text.
pub const MENU_SHORTCUT: u32 = color::TEXT_TERTIARY;

/// The bundled terminal scheme that "Automatic" uses for a theme (MyXterm Night / Day / Night HC / Graphite Black).
pub fn theme_scheme(t: Theme) -> myxterm_terminal::Scheme {
    use myxterm_terminal::Scheme;
    match t {
        Theme::Dark => Scheme::Night,
        Theme::Light => Scheme::Day,
        Theme::HighContrast => Scheme::NightHc,
        Theme::Graphite => Scheme::GraphiteBlack,
    }
}

/// The terminal colour scheme for the active theme (MyXterm Night / Day / High contrast).
pub fn terminal_palette() -> myxterm_terminal::Palette {
    theme_scheme(theme()).palette()
}

/// How terminals look, chosen in Settings → Terminal (TERM-126): the font, the base size every pane zooms from, and
/// the colour scheme (`None` = Automatic, the scheme of the active theme). An App global: Settings replaces it and
/// refreshes the windows; panes compare `generation` and the scheme each frame (two loads, no allocation) and rebuild
/// their cell metrics or palette only after a change. Chrome (identity strip, PROD band, tabs) never reads it.
#[derive(Clone)]
pub struct TerminalLook {
    pub font: gpui::Font,
    /// Bumped by every font or size change, so panes notice without comparing fonts.
    pub generation: u32,
    pub size: f32,
    pub scheme: Option<myxterm_terminal::Scheme>,
    /// Settings → Terminal → Custom colours over the scheme (issue #238).
    pub colors: Option<myxterm_terminal::ColorOverrides>,
    /// Settings → Terminal → "Tint the background by environment" (issue #330).
    pub tint: crate::env_tint::TintScope,
}

impl gpui::Global for TerminalLook {}

impl Default for TerminalLook {
    fn default() -> TerminalLook {
        TerminalLook {
            font: mono_font(),
            generation: 0,
            size: size::TERMINAL_FONT,
            scheme: None,
            colors: None,
            tint: crate::env_tint::TintScope::Off,
        }
    }
}

impl TerminalLook {
    /// The scheme in effect under theme `t`.
    pub fn scheme_for(&self, t: Theme) -> myxterm_terminal::Scheme {
        self.scheme.unwrap_or_else(|| theme_scheme(t))
    }

    /// The palette in effect under theme `t`: the scheme, with the custom colours on top.
    pub fn palette_for(&self, t: Theme) -> myxterm_terminal::Palette {
        let p = self.scheme_for(t).palette();
        match &self.colors {
            Some(o) => p.with_overrides(o),
            None => p,
        }
    }

    /// `size` clamped to the terminal range.
    pub fn clamp_size(size: f32) -> f32 {
        size.clamp(size::TERMINAL_FONT_MIN, size::TERMINAL_FONT_MAX)
    }
}

/// The app's [`TerminalLook`], or the defaults before Settings set one (and in views tested on their own).
pub fn terminal_look(cx: &gpui::App) -> &TerminalLook {
    static DEFAULT: std::sync::OnceLock<TerminalLook> = std::sync::OnceLock::new();
    cx.try_global::<TerminalLook>()
        .unwrap_or_else(|| DEFAULT.get_or_init(TerminalLook::default))
}

/// The terminal font for `family`: ligatures off; the bundled face next, so glyphs a chosen font lacks (box drawing,
/// powerline) come from it, then the per-OS fallbacks. `None` = the bundled face itself.
pub fn terminal_font(family: Option<&str>) -> gpui::Font {
    match family {
        None => mono_font(),
        Some(f) => {
            let mut fallbacks = vec![MONO_FONT.to_string()];
            fallbacks.extend(mono_fallbacks());
            gpui::Font {
                features: no_ligatures(),
                fallbacks: Some(gpui::FontFallbacks::from_fonts(fallbacks)),
                ..gpui::font(f.to_string())
            }
        }
    }
}

/// A literal colour: the terminal palette, colours a server chose (SGR), highlight colours. Never a theme role.
/// [`c`] resolves roles, whose values look like colours, so passing it a literal recolours any value that happens to
/// equal a role: `0xFFFFFF` is `ON_ACCENT`, which is black in high contrast, so white terminal text vanished there.
pub fn lit(rgb_value: u32) -> Hsla {
    Hsla::from(rgb(rgb_value))
}

/// The active theme's colour for a role (a `color::*` constant).
pub fn c(role: u32) -> Hsla {
    Hsla::from(rgb(resolve(theme(), role)))
}

/// A role at tint strength over whatever plane it sits on (16 % dark, 10 % light, 8 % graphite). High contrast has no tints:
/// returns transparent, and callers draw a 2 px border in the role colour instead ([`tints`] is false).
pub fn tint(role: u32) -> Hsla {
    let a = match theme() {
        Theme::Dark => 0.16,
        // PROD a little stronger in Light so it isn't the quietest plate there (DES-007 R2 #14).
        Theme::Light if role == color::PROD => 0.14,
        Theme::Light => 0.10,
        Theme::HighContrast => 0.0,
        // Text on its own tint must hold 4.5:1 on mid greys, too.
        Theme::Graphite => 0.08,
    };
    Hsla { a, ..c(role) }
}

/// Whether tinted fills exist in the active theme (not in high contrast).
pub fn tints() -> bool {
    theme() != Theme::HighContrast
}

/// The recessed track of a segmented control (R2 D6): `APP` on the dark planes, `HOVER` on Light.
pub fn segment_track() -> u32 {
    if theme() == Theme::Light {
        color::HOVER
    } else {
        color::APP
    }
}

/// Under sheets, dialogs and the palette.
pub fn scrim() -> Hsla {
    match theme() {
        Theme::Light => Hsla {
            a: 0.22,
            ..Hsla::from(rgb(0x1B1A18))
        },
        _ => Hsla {
            a: 0.45,
            ..Hsla::from(rgb(0x000000))
        },
    }
}

/// Elevation (DES-007 §2.2): 1 = light-theme cards, 2 = menus/popovers/toasts, 3 = sheets/palette. None in HC.
pub fn elevation(level: u8) -> Vec<gpui::BoxShadow> {
    use gpui::{point, px};
    let t = theme();
    if t == Theme::HighContrast {
        return Vec::new();
    }
    let (y, blur, a) = match (level, t == Theme::Light) {
        (1, true) => (1.0, 2.0, 0.05),
        (1, false) => return Vec::new(),
        (2, true) => (6.0, 20.0, 0.14),
        (2, false) => (6.0, 20.0, 0.40),
        (_, true) => (20.0, 56.0, 0.22),
        (_, false) => (20.0, 56.0, 0.55),
    };
    let base = if t == Theme::Light {
        0x14120C
    } else {
        0x000000
    };
    vec![gpui::BoxShadow {
        color: Hsla {
            a,
            ..Hsla::from(rgb(base))
        },
        offset: point(px(0.0), px(y)),
        blur_radius: px(blur),
        spread_radius: px(0.0),
        inset: false,
    }]
}

/// Card hover lift (DES-007 R2 D2): light theme only (dark cards lift by fill).
pub fn card_hover() -> Vec<gpui::BoxShadow> {
    use gpui::{point, px};
    if theme() != Theme::Light {
        return Vec::new();
    }
    vec![gpui::BoxShadow {
        color: Hsla {
            a: 0.08,
            ..Hsla::from(rgb(0x14120C))
        },
        offset: point(px(0.0), px(2.0)),
        blur_radius: px(8.0),
        spread_radius: px(0.0),
        inset: false,
    }]
}

/// Keyboard focus ring that doesn't change layout: a 2 px spread shadow in the accent (HC: text colour).
pub fn focus_ring() -> Vec<gpui::BoxShadow> {
    use gpui::{point, px};
    vec![gpui::BoxShadow {
        color: c(if theme() == Theme::HighContrast {
            color::TEXT
        } else {
            color::ACCENT
        }),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(2.0),
        inset: false,
    }]
}

/// [`focus_ring`] drawn inside the element's edge: for controls with no background, where the outer one fills them.
/// 3 px, because a border is painted over its outer pixel: 2 px stay visible, so a focused chip never looks like one
/// that is only selected (accent border).
pub fn focus_ring_inside() -> Vec<gpui::BoxShadow> {
    focus_ring()
        .into_iter()
        .map(|s| gpui::BoxShadow {
            inset: true,
            spread_radius: gpui::px(3.0),
            ..s
        })
        .collect()
}

/// The focus ring for a control whose background is already set (or left out): outside a filled one, inside one
/// without a fill.
pub fn focus_ring_for<E: gpui::Styled>(e: &mut E) -> Vec<gpui::BoxShadow> {
    if e.style().background.is_some() {
        focus_ring()
    } else {
        focus_ring_inside()
    }
}

/// The inner focus ring as a frame painted last, for a focused row whose children have fills of their own: they are
/// painted over [`focus_ring_inside`].
pub fn focus_outline(bounds: gpui::Bounds<gpui::Pixels>) -> gpui::PaintQuad {
    let color = focus_ring()[0].color;
    let mut q = gpui::outline(bounds, color, gpui::BorderStyle::Solid);
    q.border_widths = gpui::px(2.0).into();
    q.corner_radii = gpui::px(size::R_SM).into();
    q
}

/// Role → colour for a theme. Dark is the identity; unknown values pass through unchanged.
pub fn resolve(t: Theme, role: u32) -> u32 {
    use color::*;
    match t {
        Theme::Dark => role,
        Theme::Light => match role {
            // ENV_COLOUR_R1 §6.3: every plane about 5 % lower, no pure white, the page-to-card step widened so
            // cards separate by tone; primary text softer and tertiary darker (it must hold 4.5:1 on hover/selected).
            TERMINAL => 0xF0EFEB,
            APP => 0xE1E0DA,
            SURFACE => 0xE8E7E2,
            RAISED => 0xFCFBF9,
            HOVER => 0xDBD9D2,
            SEPARATOR => 0xD8D6CF,
            BORDER => 0xCBC8C0,
            SEPARATOR_STRONG => 0x777469,
            CONTROL_BORDER => 0x75726B,
            TEXT => 0x26251F,
            TEXT_SECONDARY => 0x4F4C46,
            TEXT_TERTIARY => 0x5C5953,
            ACCENT => 0x2F49B8,
            ACCENT_FILL => 0x3B5BDB,
            ON_ACCENT => 0xFFFFFF,
            SELECTED => 0xD3DCF6,
            OK => 0x11612F,
            WARN => 0x744B00,
            ERROR => 0xA8231B,
            LOCAL => 0x6B6862,
            PROD => 0xC62F35,
            PROD_TEXT => 0x961E17,
            STG => 0x754D00,
            LAB => 0x096055,
            BROADCAST => 0x981467,
            ON_FILL => 0xFFFFFF,
            PROD_MARK => 0xCF2F35,
            STG_MARK => 0xA36B00,
            LAB_MARK => 0x0C7A6C,
            FOLDER => 0x66738F,
            ENV_BLUE => 0x184F8F,
            ENV_VIOLET => 0x5A3DAE,
            ENV_GREEN => 0x285C19,
            ENV_ORANGE => 0x82400D,
            ENV_SLATE => 0x4A5468,
            other => other,
        },
        // The planes get lighter in the order of Dark's: terminal, bars, panels and cards, menus and sheets, hover.
        Theme::Graphite => match role {
            TERMINAL => 0x2B2D31,
            APP => 0x36383D,
            SURFACE => 0x3F4247,
            RAISED => 0x46494E,
            HOVER => 0x4C4F55,
            SEPARATOR => 0x505359,
            BORDER => 0x5C6069,
            SEPARATOR_STRONG => 0x9CA1AB,
            CONTROL_BORDER => 0xA0A5AF,
            TEXT => 0xECEDF0,
            TEXT_SECONDARY => 0xD0D3D9,
            TEXT_TERTIARY => 0xC5C8CF,
            ACCENT => 0xD0DAFF,
            // Light with dark text on it: Dark's blue would not stand out from mid greys.
            ACCENT_FILL => 0x94AAFF,
            ON_ACCENT => 0x0B0C0F,
            SELECTED => 0x3C4A6C,
            OK => 0xB1E5CC,
            WARN => 0xF6D49D,
            ERROR => 0xFACFD0,
            LOCAL => 0xA6ABB5,
            PROD => 0xEE878A,
            PROD_TEXT => 0xFFC3C4,
            STG => 0xF5D4A4,
            LAB => 0xA5E6DC,
            BROADCAST => 0xFFA6FF,
            ON_FILL => 0x0B0C0F,
            PROD_MARK => 0xEE878B,
            STG_MARK => 0xE9A23C,
            LAB_MARK => 0x35BFAB,
            FOLDER => 0xA3ACC1,
            ENV_BLUE => 0xC0DCFD,
            ENV_VIOLET => 0xDFD3FF,
            ENV_GREEN => 0xC0E3B0,
            ENV_ORANGE => 0xFAD1B6,
            ENV_SLATE => 0xD5DAE4,
            other => other,
        },
        Theme::HighContrast => match role {
            TERMINAL => 0x000000,
            APP => 0x000000,
            SURFACE => 0x0A0A0A,
            RAISED => 0x161616,
            HOVER => 0x262626,
            SEPARATOR => 0x5A5A5A,
            BORDER => 0x8A8A8A,
            SEPARATOR_STRONG => 0x9A9A9A,
            CONTROL_BORDER => 0xC8C8C8,
            TEXT => 0xFFFFFF,
            TEXT_SECONDARY => 0xEDEDED,
            TEXT_TERTIARY => 0xD6D6D6,
            ACCENT => 0x9CC2FF,
            ACCENT_FILL => 0x9CC2FE,
            ON_ACCENT => 0x000000,
            SELECTED => 0x1F3A70,
            OK => 0x7CF29A,
            WARN => 0xFFE066,
            ERROR => 0xFF8A80,
            LOCAL => 0xB0B0B0,
            PROD => 0xFF5A5F,
            PROD_TEXT => 0xFF8A81,
            STG => 0xFFC233,
            LAB => 0x6FF0F0,
            BROADCAST => 0xFF8AD8,
            ON_FILL => 0x000000,
            PROD_MARK => 0xFF5A5F,
            STG_MARK => 0xFFC233,
            LAB_MARK => 0x6FF0F0,
            FOLDER => 0xEDEDED,
            ENV_BLUE => 0x9ED0FF,
            ENV_VIOLET => 0xD6C2FF,
            ENV_GREEN => 0xA9F28E,
            ENV_ORANGE => 0xFFBE8F,
            ENV_SLATE => 0xD2DAE8,
            other => other,
        },
    }
}

pub mod color {
    //! Dark values double as the role keys (all distinct; a test checks it). DES-007 (PREMIUM_R1 §3):
    //! neutral graphite planes, fills instead of outlines, one saturated accent.
    pub const TERMINAL: u32 = 0x0E0F12; // P0: terminal, page background
    pub const APP: u32 = 0x131418; // P1: command bar, tab bar, status bar, field insets
    pub const SURFACE: u32 = 0x17191D; // P2: sidebar, docks, cards at rest
    pub const RAISED: u32 = 0x1E2026; // P3: menus, sheets, active tab, card hover
    pub const HOVER: u32 = 0x272A31;
    pub const SEPARATOR: u32 = 0x24262D; // plane boundaries
    /// Cards, menus, secondary buttons: deliberately below 3:1 (not an input).
    pub const BORDER: u32 = 0x31343C;
    pub const SEPARATOR_STRONG: u32 = 0x6C717C; // >= 3:1: drag handles, HC outlines
    pub const CONTROL_BORDER: u32 = 0x747985; // text inputs and checkboxes only
    pub const TEXT: u32 = 0xECEDF0;
    pub const TEXT_SECONDARY: u32 = 0xB0B4BD;
    pub const TEXT_TERTIARY: u32 = 0x8D919C;
    /// Accent as text, rings and tints.
    pub const ACCENT: u32 = 0x8FA6FF;
    /// Accent as a fill: the one primary button per view, checkbox on.
    pub const ACCENT_FILL: u32 = 0x4A63E0;
    pub const ON_ACCENT: u32 = 0xFFFFFF;
    pub const SELECTED: u32 = 0x232B45; // selected row, checked toggle
    pub const OK: u32 = 0x4CC38A;
    pub const WARN: u32 = 0xF0B658; // status only, never the staging colour
    pub const ERROR: u32 = 0xF2777A;
    pub const LOCAL: u32 = 0x6E727C; // neutral "local" colour
    pub const PROD: u32 = 0xE5484D; // fills, bands
    pub const PROD_TEXT: u32 = 0xFF7377; // PROD as text and tinted plates
    pub const STG: u32 = 0xE9A23B; // staging has its own role
    pub const LAB: u32 = 0x35BFAA;
    /// Multi-input is on: its own colour, never the staging/warning amber.
    pub const BROADCAST: u32 = 0xF06FC6;
    /// Non-text environment marks (card edges, bands, summary squares): >= 3:1 on every plane, brighter than the
    /// text roles in Light (DES-007 R2 #3: Light card edges read brown / bottle green).
    pub const PROD_MARK: u32 = 0xE5484E;
    pub const STG_MARK: u32 = 0xE9A23C;
    pub const LAB_MARK: u32 = 0x35BFAB;
    pub const ON_FILL: u32 = 0x0B0C0F; // text on env/status fills
    /// The folder glyph in the session tree (ENV_COLOUR_R1 §7): one fixed low-chroma slate with a blue cast,
    /// never an environment or status colour, never user-set. A non-text mark: >= 3:1 on every row plane.
    pub const FOLDER: u32 = 0x8793AE;
    /// Custom environment labels (discussion #86): the palette a user picks from. No red (red is PROD only); each
    /// is text on every plane, a mark, a fill under ON_FILL and text on its own tint (tests below).
    pub const ENV_BLUE: u32 = 0x7DB8FA;
    pub const ENV_VIOLET: u32 = 0xBFA6FF;
    pub const ENV_GREEN: u32 = 0x8CCB6E;
    pub const ENV_ORANGE: u32 = 0xF5A06A;
    pub const ENV_SLATE: u32 = 0xAEB8CB;
}

/// Comfortable density (UI_SPEC §9), in logical pixels.
pub mod size {
    pub const TAB_BAR: f32 = 36.0;
    /// The command bar row (menus + labelled buttons; DES-006: one 34 px row, labels beside icons).
    pub const COMMAND_BAR: f32 = 36.0;
    pub const IDENTITY_STRIP: f32 = 24.0;
    /// Of a remote desktop in full screen: as flat as its plates and buttons (18 px) allow.
    pub const IDENTITY_STRIP_FLAT: f32 = 20.0;
    pub const STATUS_BAR: f32 = 24.0;
    pub const BAND: f32 = 3.0;
    /// Radius scale (DES-007 §2.2): plates/keycaps/checkbox · buttons/fields/rows/tabs · cards/menus · sheets.
    pub const R_SM: f32 = 4.0;
    pub const R_MD: f32 = 6.0;
    pub const R_LG: f32 = 8.0;
    pub const R_XL: f32 = 12.0;
    pub const UI_TEXT: f32 = 13.0;
    pub const UI_SECONDARY: f32 = 12.0;
    /// Hints, captions, shortcuts in menus (UI_SPEC §9: never below 12 px for tertiary text).
    pub const CAPTION: f32 = 12.0;
    /// Tags, badges, keycaps: 11 px, but 12 px on Windows (RF-2: the floor there is 12 px everywhere).
    pub const TAG: f32 = if cfg!(windows) { 12.0 } else { 11.0 };
    pub const TERMINAL_FONT: f32 = 13.0;
    pub const TERMINAL_FONT_MIN: f32 = 8.0;
    pub const TERMINAL_FONT_MAX: f32 = 32.0;
    pub const LINE_HEIGHT: f32 = 1.2;
    /// Content width of tool tabs (Credentials, Tunnels, Network tools): one value so the pages line up.
    pub const TOOL_PAGE: f32 = 820.0;
}

pub const UI_FONT: &str = ".SystemUIFont";
/// Bundled on every OS (OFL-1.1, `assets/fonts`; owner decision D1 in DES-007): one mono face so macOS, Windows
/// and Linux look like one product. Ligatures are always off (a terminal is a character grid).
pub const MONO_FONT: &str = "JetBrains Mono"; // l10n: not-ui font family name

/// If the bundled face is missing a glyph, or failed to load: the best mono each OS ships.
fn mono_fallbacks() -> Vec<String> {
    let v: &[&str] = if cfg!(target_os = "macos") {
        &["SF Mono", "Menlo"] // l10n: not-ui font family names
    } else if cfg!(windows) {
        &["Cascadia Mono", "Consolas"] // l10n: not-ui font family names
    } else {
        &["DejaVu Sans Mono", "Noto Sans Mono"] // l10n: not-ui font family names
    };
    v.iter().map(|s| s.to_string()).collect()
}

/// Font features with ligatures off, built once (the window root and the terminal ask for it every frame).
pub fn no_ligatures() -> gpui::FontFeatures {
    static F: std::sync::OnceLock<gpui::FontFeatures> = std::sync::OnceLock::new();
    F.get_or_init(gpui::FontFeatures::disable_ligatures).clone()
}

/// The bundled terminal font: [`MONO_FONT`], ligatures off, per-OS fallbacks. Built once; clones are reference-count
/// bumps. Terminals draw [`TerminalLook::font`], which is this unless Settings chose another family.
pub fn mono_font() -> gpui::Font {
    static F: std::sync::OnceLock<gpui::Font> = std::sync::OnceLock::new();
    F.get_or_init(|| gpui::Font {
        features: no_ligatures(),
        fallbacks: Some(gpui::FontFallbacks::from_fonts(mono_fallbacks())),
        ..gpui::font(MONO_FONT)
    })
    .clone()
}

#[cfg(test)]
mod tests {
    use super::color::*;
    use super::*;

    /// BUG-058: the Windows title bar is dark for Dark and High contrast (black planes), light for Light.
    #[test]
    fn title_bar_darkness_follows_the_theme() {
        assert!(Theme::Dark.is_dark());
        assert!(Theme::HighContrast.is_dark());
        assert!(Theme::Graphite.is_dark());
        assert!(!Theme::Light.is_dark());
        assert!(lum(myxterm_terminal::Palette::high_contrast().background) < 0.05);
    }

    fn lum(hex: u32) -> f64 {
        let ch = |s: u32| {
            let c = ((hex >> s) & 0xFF) as f64 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
    }

    /// `fg` at `alpha` over `bg`, per channel in sRGB (how the compositor blends).
    fn blend(fg: u32, alpha: f64, bg: u32) -> u32 {
        let ch = |v: u32, s: u32| ((v >> s) & 0xFF) as f64;
        let mix = |s: u32| (ch(fg, s) * alpha + ch(bg, s) * (1.0 - alpha)).round() as u32;
        (mix(16) << 16) | (mix(8) << 8) | mix(0)
    }

    const THEMES: [Theme; 4] = [
        Theme::Dark,
        Theme::Light,
        Theme::HighContrast,
        Theme::Graphite,
    ];

    fn ratio(a: u32, b: u32) -> f64 {
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// Button labels on their own fill (DES-007 §5.1): Secondary (and the update sheet's Cancel) = TEXT on RAISED,
    /// and on HOVER; Primary = ON_ACCENT on ACCENT_FILL; Danger = PROD_TEXT on RAISED. AA 4.5 in every theme.
    /// Terminal colours are literals: a value that equals a role constant must not be re-resolved as that role
    /// (white terminal text became black on black in high contrast because 0xFFFFFF is ON_ACCENT).
    #[test]
    fn literal_colours_ignore_roles() {
        assert_ne!(
            resolve(Theme::HighContrast, ON_ACCENT),
            ON_ACCENT,
            "the hazard this guards against"
        );
        // `lit` never reads the theme (no set_theme here: THEME is global and tests run in parallel).
        for v in [ON_ACCENT, TEXT, APP, ACCENT, 0x000000, 0x7CF29A] {
            assert_eq!(lit(v), Hsla::from(rgb(v)), "{v:06X}");
        }
    }

    #[test]
    fn button_labels_meet_contrast_on_their_fills() {
        for t in THEMES {
            let r = |role| resolve(t, role);
            for (fg, bg, what) in [
                (TEXT, RAISED, "secondary"),
                (TEXT, HOVER, "secondary hovered"),
                (ON_ACCENT, ACCENT_FILL, "primary"),
                (PROD_TEXT, RAISED, "danger"),
            ] {
                let v = ratio(r(fg), r(bg));
                assert!(v >= 4.5, "{t:?} {what}: {v:.2}");
            }
        }
    }

    /// UI_SPEC §9: a control is seen on the planes it stands on (3:1, a switch that is on, a primary button), body text has
    /// 7:1, on a row under the pointer, too, and what is raised is lighter than what it rises from.
    #[test]
    fn controls_text_and_planes_hold_the_spec_in_every_theme() {
        for t in THEMES {
            let r = |role| resolve(t, role);
            for plane in [SURFACE, RAISED] {
                let v = ratio(r(ACCENT_FILL), r(plane));
                assert!(v >= 3.0, "{t:?}: ACCENT_FILL on {plane:06X} = {v:.2}");
            }
            for plane in [TERMINAL, APP, SURFACE, RAISED, HOVER, SELECTED] {
                let v = ratio(r(TEXT), r(plane));
                assert!(v >= 7.0, "{t:?}: TEXT on {plane:06X} = {v:.2}");
            }
            assert!(lum(r(RAISED)) > lum(r(SURFACE)), "{t:?}: a hovered card");
            // The lines between things: no floor of the spec, but as much as Dark has.
            for (plane, least) in [
                (TERMINAL, 1.25),
                (APP, 1.09),
                (SURFACE, 1.16),
                (RAISED, 1.07),
            ] {
                let v = ratio(r(SEPARATOR), r(plane));
                assert!(v >= least, "{t:?}: SEPARATOR on {plane:06X} = {v:.2}");
            }
        }
    }

    /// Keys that go to several hosts must not look like production, nor like an error.
    #[test]
    fn multi_input_is_no_production_and_no_error_in_any_theme() {
        for t in THEMES {
            let r = |role| resolve(t, role);
            for other in [PROD, PROD_TEXT, PROD_MARK, ERROR] {
                let v = crate::env_tint::delta_e2000(r(BROADCAST), r(other));
                assert!(v >= 20.0, "{t:?}: BROADCAST and {other:06X}: {v:.1}");
            }
        }
    }

    /// W8: a menu's shortcuts are quieter than its commands and readable in every theme, also under the pointer.
    #[test]
    fn menu_shortcuts_are_quiet_and_readable() {
        assert_ne!(super::MENU_SHORTCUT, TEXT);
        for t in THEMES {
            let min = if t == Theme::HighContrast { 7.0 } else { 4.5 };
            for plane in [RAISED, HOVER] {
                let of = |role| ratio(resolve(t, role), resolve(t, plane));
                let v = of(super::MENU_SHORTCUT);
                assert!(v >= min, "{t:?} on {plane:06X}: {v:.2}");
                assert!(v < of(TEXT), "{t:?}: quieter than the command");
            }
        }
    }

    /// TAB_LOOK_R1 M4: the active tab's mark is what tells it from the others without reading, so it has the 3:1 of a
    /// state signal on the pill's fill (`tab_look`), also in the neutral role of the window behind.
    #[test]
    fn the_active_tab_mark_is_visible_in_every_theme() {
        for t in THEMES {
            for front in [true, false] {
                let p = crate::tab_look::pill(t, true, false, false, front);
                let (mark, _) = p.mark.expect("a mark");
                let v = ratio(resolve(t, mark), resolve(t, p.fill.expect("a fill")));
                assert!(v >= 3.0, "{t:?}, in front {front}: {v:.2}");
            }
        }
    }

    #[test]
    fn every_theme_meets_contrast_on_every_plane() {
        let roles = [
            TERMINAL,
            APP,
            SURFACE,
            RAISED,
            HOVER,
            SEPARATOR,
            SEPARATOR_STRONG,
            CONTROL_BORDER,
            TEXT,
            TEXT_SECONDARY,
            TEXT_TERTIARY,
            ACCENT,
            OK,
            WARN,
            ERROR,
            LOCAL,
            PROD,
            PROD_TEXT,
            LAB,
            SELECTED,
            ON_FILL,
            BROADCAST,
            BORDER,
            ACCENT_FILL,
            ON_ACCENT,
            STG,
            PROD_MARK,
            STG_MARK,
            LAB_MARK,
            FOLDER,
            ENV_BLUE,
            ENV_VIOLET,
            ENV_GREEN,
            ENV_ORANGE,
            ENV_SLATE,
        ];
        let mut sorted = roles.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            roles.len(),
            "role values must be distinct: they are lookup keys"
        );
        for t in THEMES {
            let r = |role| resolve(t, role);
            let text_min = if t == Theme::HighContrast { 7.0 } else { 4.5 };
            // Rows hover and select (ENV_COLOUR_R1 §8.1): text roles, env marks and plates are checked on
            // HOVER and SELECTED too. A pair that is exempt is named here, with what it is held to instead.
            let text_floor = |fg: u32, plane: u32| -> f64 {
                match (t, fg, plane) {
                    // Known Dark gap (4.43): the count on a selected folder row. Dark tokens are unchanged by
                    // ENV_COLOUR_R1 §2.4; held to 4.4 so it cannot get worse.
                    (Theme::Dark, TEXT_TERTIARY, SELECTED) => 4.4,
                    // HC coloured roles on a hovered / selected row (lowest: ERROR / PROD_TEXT on SELECTED 4.85):
                    // held to AA (4.5) instead of AAA. HC tokens are unchanged by ENV_COLOUR_R1 §2.4; quiet
                    // markers draw their label in TEXT there, so only PROD plates carry a coloured label.
                    (
                        Theme::HighContrast,
                        ACCENT | OK | WARN | ERROR | PROD_TEXT | LAB | BROADCAST | STG | ENV_BLUE
                        | ENV_VIOLET | ENV_GREEN | ENV_ORANGE | ENV_SLATE,
                        HOVER | SELECTED,
                    ) => 4.5,
                    _ => text_min,
                }
            };
            for plane in [TERMINAL, APP, SURFACE, RAISED, HOVER, SELECTED] {
                let row_plane = plane == HOVER || plane == SELECTED;
                for fg in [
                    TEXT,
                    TEXT_SECONDARY,
                    TEXT_TERTIARY,
                    ACCENT,
                    OK,
                    WARN,
                    ERROR,
                    PROD_TEXT,
                    LAB,
                    BROADCAST,
                    STG,
                    ENV_BLUE,
                    ENV_VIOLET,
                    ENV_GREEN,
                    ENV_ORANGE,
                    ENV_SLATE,
                ] {
                    let v = ratio(r(fg), r(plane));
                    let min = text_floor(fg, plane);
                    assert!(v >= min, "{t:?}: {fg:06X} on {plane:06X} = {v:.2}");
                }
                for mark in [
                    PROD_MARK, STG_MARK, LAB_MARK, PROD, LAB, FOLDER, ENV_BLUE, ENV_VIOLET,
                    ENV_GREEN, ENV_ORANGE, ENV_SLATE,
                ] {
                    let v = ratio(r(mark), r(plane));
                    assert!(v >= 3.0, "{t:?}: mark {mark:06X} on {plane:06X} = {v:.2}");
                }
                for border in [SEPARATOR_STRONG, CONTROL_BORDER] {
                    if plane == APP && t != Theme::HighContrast {
                        continue; // controls never sit on the title/status plane
                    }
                    if row_plane {
                        continue; // drag handles and inputs never sit inside a list row
                    }
                    let v = ratio(r(border), r(plane));
                    assert!(
                        v >= 3.0,
                        "{t:?}: border {border:06X} on {plane:06X} = {v:.2}"
                    );
                }
            }
            for fill in [
                ACCENT, WARN, PROD, BROADCAST, STG, LAB, ENV_BLUE, ENV_VIOLET, ENV_GREEN,
                ENV_ORANGE, ENV_SLATE,
            ] {
                let v = ratio(r(ON_FILL), r(fill));
                assert!(v >= 4.0, "{t:?}: text on {fill:06X} fill = {v:.2}");
            }
            let accent = ratio(r(ON_ACCENT), r(ACCENT_FILL));
            assert!(
                accent >= 4.5,
                "{t:?}: text on the primary button = {accent:.2}"
            );
            // Tinted plates: env/status text on its own tint, over every plane (DES-007 §3), rows included.
            if t == Theme::HighContrast {
                continue; // no tints in HC: plates are a 2 px outline with TEXT inside
            }
            for (fg, tint) in [
                (PROD_TEXT, PROD),
                (STG, STG),
                (LAB, LAB),
                (WARN, WARN),
                (ERROR, ERROR),
                (ACCENT, ACCENT),
                (ENV_BLUE, ENV_BLUE),
                (ENV_VIOLET, ENV_VIOLET),
                (ENV_GREEN, ENV_GREEN),
                (ENV_ORANGE, ENV_ORANGE),
                (ENV_SLATE, ENV_SLATE),
            ] {
                let alpha = match (t, tint) {
                    (Theme::Light, PROD) => 0.14,
                    (Theme::Light, _) => 0.10,
                    (Theme::Graphite, _) => 0.08,
                    _ => 0.16,
                };
                for plane in [TERMINAL, APP, SURFACE, RAISED, HOVER, SELECTED] {
                    let v = ratio(r(fg), blend(r(tint), alpha, r(plane)));
                    let min = match (t, tint, plane) {
                        // No ERROR- or ACCENT-tinted plate sits in a hoverable / selectable row today (ENV_COLOUR_R1 §6.4:
                        // Light ERROR on HOVER 4.38; Dark ERROR 4.13 / 4.05, ACCENT on SELECTED 4.45). Held to 4.0.
                        (_, ERROR, HOVER | SELECTED) | (Theme::Dark, ACCENT, SELECTED) => 4.0,
                        _ => text_min,
                    };
                    assert!(
                        v >= min,
                        "{t:?}: {fg:06X} on its tint over {plane:06X} = {v:.2}"
                    );
                }
            }
        }
    }
}
