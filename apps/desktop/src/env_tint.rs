//! Environment tint (issue #330; review docs/reviews/ui/FABLE_TINT_ICONS_2026-12-19.md, local): with Settings →
//! Terminal → "Tint the background by environment" set to "Production only" or "All environments", a terminal pane's
//! default background takes a faint wash of its environment's colour (PROD red, STAGE amber, LAB teal, a custom
//! label's own colour).
//!
//! - **Decoration, never a safety signal** (review A-M1): the band, plate, strip and tab tag carry production. The
//!   wash is absent under programs that paint their own background, after a remote OSC 11, in high contrast, and
//!   whenever the scheme leaves no contrast room for it (MyXterm Day today). Nothing may depend on it.
//! - **One classifier** (A-M2): the colour is the role [`crate::workspace::env_style`] gives the plate, for the same
//!   environment value. An unclassified environment, a local pane and an unsaved tab get nothing.
//! - **Contrast** ([`wash`]): the blend starts at [`TARGET_DARK`] % on a dark background ([`TARGET_LIGHT`] % on a light
//!   one) and steps down 1 % at a time until every text colour that met 4.5:1 still does (3:1 for non-text marks),
//!   every other one keeps 90 % of its ratio, the default foreground keeps min(7:1, what it had) and at least 4.5:1,
//!   and the selection, search-match and composition surfaces keep at least their untinted ratio against the new
//!   background (moved away from it when needed, A-M7) with readable text on them. No step passes: no tint.
//! - **Red stays PROD's** (A-M8): a non-PROD wash that would sit within [`MIN_SEPARATION`] (CIEDE2000) of the PROD
//!   wash on the same scheme is dropped.
//! - **No per-frame work**: a pane builds its palette (and the highlight colours) only when its key changes; the key
//!   is a few `Copy` values compared each frame.

use crate::theme::{Theme, color};
use myxterm_terminal::{Palette, contrast_ratio, relative_luminance};
use serde::{Deserialize, Serialize};

/// Settings → Terminal → "Tint the background by environment" (review A-M4: a scope, one strength).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TintScope {
    #[default]
    Off,
    /// PROD and production-like labels only.
    Production,
    /// Every classified environment.
    All,
}

impl TintScope {
    pub const ALL: [TintScope; 3] = [TintScope::Off, TintScope::Production, TintScope::All];
}

/// The blend tried first on a dark background, in percent.
pub(crate) const TARGET_DARK: u32 = 10;
/// The blend tried first on a light background, in percent.
pub(crate) const TARGET_LIGHT: u32 = 7;
/// Smallest CIEDE2000 difference between a non-PROD wash and the PROD wash on the same scheme (review A-M8). On MyXterm
/// Night the closest pair is Orange at 6.7; under deuteranopia STAGE, Green and Orange fall to 0 to 2, which is why
/// the wash is decoration only and the plate carries the environment.
pub(crate) const MIN_SEPARATION: f64 = 5.0;
/// Smallest CIEDE2000 difference between a wash and the plain background: a fainter one is not applied (it would be
/// invisible, yet change the colours of selections and search matches).
pub(crate) const MIN_VISIBLE: f64 = 2.0;
/// Text floor (WCAG AA).
const TEXT_MIN: f64 = 4.5;
/// Non-text floor (WCAG 1.4.11).
const MARK_MIN: f64 = 3.0;
/// How far a surface (selection, search match, composition) may be moved away from the new background, in percent.
const SURFACE_PUSH_MAX: u32 = 40;

/// What a saved session says about its own terminal colours (issues #330, #442).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionColours {
    /// "Background tint: None".
    pub tint_off: bool,
    /// "Background tint: Own colour".
    pub background: Option<u32>,
    pub cursor: Option<u32>,
}

impl SessionColours {
    pub fn of(look: &myxterm_sessions::look::Look) -> SessionColours {
        SessionColours {
            tint_off: look.tint_off(),
            background: look.background(),
            cursor: look.cursor(),
        }
    }
}

/// `palette` washed for a pane: the PROD wash where Settings asks for one, else the session's own colour, else its
/// environment's (`role`, from [`pane_role`]). A session's own colour is held to every rule of an environment's, so it
/// can neither make text hard to read nor pass for production.
pub(crate) fn apply_for(palette: &mut Palette, role: Option<u32>, own: Option<u32>) -> u32 {
    match (role, own) {
        (Some(r), _) if r == color::PROD => apply(palette, r),
        (_, Some(rgb)) => apply_rgb(palette, rgb, false),
        (Some(r), None) => apply(palette, r),
        (None, None) => 0,
    }
}

/// The session's own cursor colour, moved towards white or black by the least that keeps it 3:1 against the background
/// and the composition surface. Unchanged when no step does.
pub(crate) fn apply_cursor(palette: &mut Palette, rgb: u32) {
    let ok = |c: u32| {
        contrast_ratio(c, palette.background) >= MARK_MIN
            && contrast_ratio(c, palette.preedit_bg) >= MARK_MIN
    };
    let to = if is_dark(palette.background) {
        0xFFFFFF
    } else {
        0x000000
    };
    let Some(cursor) = (0..=100).map(|p| mix(rgb, to, p)).find(|&c| ok(c)) else {
        return;
    };
    palette.cursor = cursor;
    palette.cursor_text = if contrast_ratio(cursor, 0x000000) >= contrast_ratio(cursor, 0xFFFFFF) {
        0x000000
    } else {
        0xFFFFFF
    };
}

/// The theme role a pane's background is tinted with under `scope`, or `None`. `local`: a local shell (never
/// classified, never tinted); `env`: the bound session's environment, as the strip shows it; `session_off`: the
/// session's own "Background tint: None". Allocates (the classifier lowercases): call on a change, not per frame.
pub(crate) fn pane_role(
    scope: TintScope,
    local: bool,
    env: Option<&str>,
    session_off: bool,
) -> Option<u32> {
    if scope == TintScope::Off || local || session_off {
        return None;
    }
    let (role, _) = crate::workspace::env_style(env)?;
    if role == color::TEXT_TERTIARY {
        // Unclassified: the plate has no colour, so neither has the background.
        return None;
    }
    if scope == TintScope::Production && role != color::PROD {
        return None;
    }
    Some(role)
}

/// Whether a pane under theme `t` with `palette` can be tinted at all: never in the high-contrast theme or with a
/// high-contrast scheme.
pub(crate) fn allowed(t: Theme, scheme_is_hc: bool) -> bool {
    t != Theme::HighContrast && !scheme_is_hc
}

/// The colour of `role` for a terminal background `bg`: the dark-theme value on a dark background, the light-theme
/// value on a light one (a fixed dark scheme under the Light theme still washes with the dark values).
fn role_rgb(role: u32, bg: u32) -> u32 {
    let t = if is_dark(bg) {
        Theme::Dark
    } else {
        Theme::Light
    };
    crate::theme::resolve(t, role)
}

fn is_dark(bg: u32) -> bool {
    relative_luminance(bg) < 0.18
}

/// `palette` washed with `role` as strongly as the rules allow; returns the percent used (0: unchanged). A wash too
/// faint to see ([`MIN_VISIBLE`]) or, for a non-PROD role, too close to the PROD wash ([`MIN_SEPARATION`]) is not
/// applied.
pub(crate) fn apply(palette: &mut Palette, role: u32) -> u32 {
    apply_rgb(
        palette,
        role_rgb(role, palette.background),
        role == color::PROD,
    )
}

/// [`apply`] for a colour that is already an RGB value; `prod`: it is the PROD colour itself.
fn apply_rgb(palette: &mut Palette, rgb: u32, prod: bool) -> u32 {
    let Some((tinted, pct)) = wash(palette, rgb) else {
        return 0;
    };
    if delta_e2000(tinted.background, palette.background) < MIN_VISIBLE {
        return 0;
    }
    if !prod
        && let Some((prod, _)) = wash(palette, role_rgb(color::PROD, palette.background))
        && delta_e2000(tinted.background, prod.background) < MIN_SEPARATION
    {
        return 0;
    }
    *palette = tinted;
    pct
}

/// Whether the PROD wash fits `palette` at all (Settings says so when it doesn't, review A-M5).
pub(crate) fn has_room(palette: &Palette) -> bool {
    let mut p = palette.clone();
    apply(&mut p, color::PROD) > 0
}

/// The strongest wash of `base` with `tint` that keeps every contrast rule, and its percent; `None` when no step
/// from the target down to 1 % passes.
pub(crate) fn wash(base: &Palette, tint: u32) -> Option<(Palette, u32)> {
    let target = if is_dark(base.background) {
        TARGET_DARK
    } else {
        TARGET_LIGHT
    };
    (1..=target)
        .rev()
        .find_map(|pct| wash_at(base, tint, pct).map(|p| (p, pct)))
}

/// `base` with its background moved `pct` % towards `tint`, the surfaces kept apart from it; `None` if any rule fails.
fn wash_at(base: &Palette, tint: u32, pct: u32) -> Option<Palette> {
    let (bg0, bg) = (base.background, mix(base.background, tint, pct));
    // The default foreground: min(7:1, what it had), never below AA.
    let fg0 = contrast_ratio(base.foreground, bg0);
    let fg = contrast_ratio(base.foreground, bg);
    if fg < TEXT_MIN || fg < fg0.min(7.0) {
        return None;
    }
    let keeps = |c: u32, floor: f64| {
        let (r0, r) = (contrast_ratio(c, bg0), contrast_ratio(c, bg));
        if r0 >= floor {
            r >= floor
        } else {
            r >= r0 * 0.9
        }
    };
    let text_ok = base
        .ansi
        .iter()
        .chain([&base.black_text, &base.link])
        .all(|&c| keeps(c, TEXT_MIN));
    let marks_ok = [
        base.cursor,
        base.mark_error,
        base.scrollbar,
        base.scrollbar_active,
        base.search_current,
    ]
    .iter()
    .all(|&c| keeps(c, MARK_MIN));
    if !text_ok || !marks_ok {
        return None;
    }
    let selection = keep_apart(base.selection, bg0, bg)?;
    let search_match = keep_apart(base.search_match, bg0, bg)?;
    let preedit_bg = keep_apart(base.preedit_bg, bg0, bg)?;
    // Text on the moved surfaces stays as readable as it was (up to AA).
    let on = |text: u32, old: u32, new: u32, floor: f64| {
        contrast_ratio(text, new) >= contrast_ratio(text, old).min(floor)
    };
    if !(on(base.foreground, base.selection, selection, TEXT_MIN)
        && on(base.foreground, base.search_match, search_match, TEXT_MIN)
        && on(base.foreground, base.preedit_bg, preedit_bg, TEXT_MIN)
        && on(base.cursor, base.preedit_bg, preedit_bg, MARK_MIN))
    {
        return None;
    }
    Some(Palette {
        background: bg,
        selection,
        search_match,
        preedit_bg,
        ..base.clone()
    })
}

/// `surface` as seen against the new background `bg`: unchanged when it still stands out at least as much as against
/// `bg0`; otherwise moved away from `bg` (towards white when it was lighter than `bg0`, black when darker) by the
/// least whole percent that restores the ratio, keeping the side it was on. `None` past [`SURFACE_PUSH_MAX`].
fn keep_apart(surface: u32, bg0: u32, bg: u32) -> Option<u32> {
    let want = contrast_ratio(surface, bg0);
    let lighter = relative_luminance(surface) >= relative_luminance(bg0);
    let side_ok = |s: u32| (relative_luminance(s) >= relative_luminance(bg)) == lighter;
    let to = if lighter { 0xFFFFFF } else { 0x000000 };
    (0..=SURFACE_PUSH_MAX)
        .map(|p| mix(surface, to, p))
        .find(|&s| side_ok(s) && contrast_ratio(s, bg) >= want)
}

/// `a` moved `pct` % of the way to `b`, per sRGB channel, rounded.
pub(crate) fn mix(a: u32, b: u32, pct: u32) -> u32 {
    let ch = |shift: u32| {
        let (x, y) = ((a >> shift) & 0xff, (b >> shift) & 0xff);
        ((x * (100 - pct) + y * pct + 50) / 100) << shift
    };
    ch(16) | ch(8) | ch(0)
}

/// CIE L*a*b* (D65) of an sRGB colour.
fn lab(c: u32) -> (f64, f64, f64) {
    let lin = |v: u32| {
        let s = f64::from(v & 0xff) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let (r, g, b) = (lin(c >> 16), lin(c >> 8), lin(c));
    let x = (0.4124564 * r + 0.3575761 * g + 0.1804375 * b) / 0.95047;
    let y = 0.2126729 * r + 0.7151522 * g + 0.0721750 * b;
    let z = (0.0193339 * r + 0.119192 * g + 0.9503041 * b) / 1.08883;
    let f = |t: f64| {
        if t > 216.0 / 24389.0 {
            t.cbrt()
        } else {
            (24389.0 / 27.0 * t + 16.0) / 116.0
        }
    };
    let (fx, fy, fz) = (f(x), f(y), f(z));
    (116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz))
}

/// CIEDE2000 colour difference of two sRGB colours (Sharma, Wu, Dalal 2005).
pub(crate) fn delta_e2000(c1: u32, c2: u32) -> f64 {
    use std::f64::consts::PI;
    let ((l1, a1, b1), (l2, a2, b2)) = (lab(c1), lab(c2));
    let deg = |r: f64| r * 180.0 / PI;
    let rad = |d: f64| d * PI / 180.0;
    let c_bar = ((a1 * a1 + b1 * b1).sqrt() + (a2 * a2 + b2 * b2).sqrt()) / 2.0;
    let c7 = c_bar.powi(7);
    let g = 0.5 * (1.0 - (c7 / (c7 + 25f64.powi(7))).sqrt());
    let (a1p, a2p) = ((1.0 + g) * a1, (1.0 + g) * a2);
    let (c1p, c2p) = ((a1p * a1p + b1 * b1).sqrt(), (a2p * a2p + b2 * b2).sqrt());
    let hue = |b: f64, a: f64| {
        if a == 0.0 && b == 0.0 {
            0.0
        } else {
            let h = deg(b.atan2(a));
            if h < 0.0 { h + 360.0 } else { h }
        }
    };
    let (h1p, h2p) = (hue(b1, a1p), hue(b2, a2p));
    let dl = l2 - l1;
    let dc = c2p - c1p;
    let dh = if c1p * c2p == 0.0 {
        0.0
    } else if (h2p - h1p).abs() <= 180.0 {
        h2p - h1p
    } else if h2p - h1p > 180.0 {
        h2p - h1p - 360.0
    } else {
        h2p - h1p + 360.0
    };
    let dhh = 2.0 * (c1p * c2p).sqrt() * (rad(dh) / 2.0).sin();
    let l_bar = (l1 + l2) / 2.0;
    let cp_bar = (c1p + c2p) / 2.0;
    let hp_bar = if c1p * c2p == 0.0 {
        h1p + h2p
    } else if (h1p - h2p).abs() <= 180.0 {
        (h1p + h2p) / 2.0
    } else if h1p + h2p < 360.0 {
        (h1p + h2p + 360.0) / 2.0
    } else {
        (h1p + h2p - 360.0) / 2.0
    };
    let t = 1.0 - 0.17 * rad(hp_bar - 30.0).cos()
        + 0.24 * rad(2.0 * hp_bar).cos()
        + 0.32 * rad(3.0 * hp_bar + 6.0).cos()
        - 0.20 * rad(4.0 * hp_bar - 63.0).cos();
    let d_theta = 30.0 * (-((hp_bar - 275.0) / 25.0).powi(2)).exp();
    let cp7 = cp_bar.powi(7);
    let rc = 2.0 * (cp7 / (cp7 + 25f64.powi(7))).sqrt();
    let l50 = (l_bar - 50.0).powi(2);
    let sl = 1.0 + 0.015 * l50 / (20.0 + l50).sqrt();
    let sc = 1.0 + 0.045 * cp_bar;
    let sh = 1.0 + 0.015 * cp_bar * t;
    let rt = -(rad(2.0 * d_theta)).sin() * rc;
    ((dl / sl).powi(2) + (dc / sc).powi(2) + (dhh / sh).powi(2) + rt * (dc / sc) * (dhh / sh))
        .sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_terminal::Scheme;

    const ROLES: [u32; 8] = [
        color::PROD,
        color::STG,
        color::LAB,
        color::ENV_BLUE,
        color::ENV_VIOLET,
        color::ENV_GREEN,
        color::ENV_ORANGE,
        color::ENV_SLATE,
    ];

    fn tinted(s: Scheme, role: u32) -> (Palette, u32) {
        let mut p = s.palette();
        let pct = apply(&mut p, role);
        (p, pct)
    }

    /// Issue #442: a session's own colour tints like an environment's, never like production; PROD's own wash wins.
    #[test]
    fn a_sessions_own_colour_keeps_the_rules() {
        let night = Scheme::Night.palette();
        let washed = |role, own| {
            let mut p = night.clone();
            let pct = apply_for(&mut p, role, own);
            (pct, p.background)
        };
        assert_eq!(washed(None, None), (0, night.background));
        let (pct, blue) = washed(None, Some(0x3366FF));
        assert!(pct > 0 && blue != night.background);
        assert_eq!(washed(Some(color::LAB), Some(0x3366FF)), (pct, blue));
        let red = role_rgb(color::PROD, night.background);
        assert_eq!(washed(None, Some(red)).0, 0, "looks like production");
        assert_eq!(
            washed(Some(color::PROD), Some(0x3366FF)),
            washed(Some(color::PROD), None)
        );
        assert_eq!(washed(None, Some(night.background)).0, 0, "can't be seen");
    }

    /// Issue #442: whatever cursor colour is asked for, the cursor and the letter on it can be seen in every scheme.
    #[test]
    fn a_sessions_own_cursor_can_always_be_seen() {
        for s in Scheme::ALL {
            for rgb in [0x000000, 0xFFFFFF, 0x808080, 0xFF00FF, 0x00FF00, 0x101010] {
                let mut p = s.palette();
                let plain = p.clone();
                apply_cursor(&mut p, rgb);
                assert!(
                    p == plain || contrast_ratio(p.cursor, p.background) >= MARK_MIN,
                    "{s:?} {rgb:06X}"
                );
                assert!(contrast_ratio(p.cursor_text, p.cursor) >= TEXT_MIN);
            }
        }
        let mut p = Scheme::Night.palette();
        apply_cursor(&mut p, 0x00FF00);
        assert_eq!(p.cursor, 0x00FF00, "a readable one is taken as it is");
    }

    #[test]
    fn mixing_is_exact_at_the_ends_and_rounds_between() {
        assert_eq!(mix(0x0E0F12, 0xE5484D, 0), 0x0E0F12);
        assert_eq!(mix(0x0E0F12, 0xE5484D, 100), 0xE5484D);
        assert_eq!(mix(0x000000, 0xFFFFFF, 50), 0x808080);
        assert_eq!(mix(0x0E0F12, 0xE5484D, 10), 0x241518);
    }

    /// Reference pairs from Sharma, Wu, Dalal (2005), through sRGB they are not exact, so the formula is checked on
    /// identities and on a known sRGB pair instead.
    #[test]
    fn ciede2000_is_zero_for_equal_colours_and_symmetric() {
        assert!(delta_e2000(0x123456, 0x123456) < 1e-9);
        let (a, b) = (0xE5484D, 0x35BFAA);
        assert!((delta_e2000(a, b) - delta_e2000(b, a)).abs() < 1e-9);
        // Black and white: L* 0 and 100, ΔE00 = 100.
        assert!((delta_e2000(0x000000, 0xFFFFFF) - 100.0).abs() < 0.01);
        // A just-noticeable step stays small.
        assert!(delta_e2000(0x808080, 0x818181) < 0.5);
    }

    /// Review §4.2: the clamped percent per scheme and role, as a snapshot. A change here is a reviewed diff.
    #[test]
    fn the_wash_per_scheme_and_role_is_the_reviewed_one() {
        let table: Vec<(&str, Vec<u32>)> = [
            Scheme::Night,
            Scheme::Day,
            Scheme::Slate,
            Scheme::Sand,
            Scheme::Graphite,
            Scheme::GraphiteBlack,
        ]
        .iter()
        .map(|&s| (s.id(), ROLES.iter().map(|&r| tinted(s, r).1).collect()))
        .collect();
        let expected: Vec<(&str, Vec<u32>)> = vec![
            ("night", vec![10, 7, 7, 7, 7, 7, 7, 6]),
            ("day", vec![0, 0, 0, 0, 0, 0, 0, 0]),
            ("slate", vec![10, 5, 6, 5, 5, 5, 5, 5]),
            // Light: PROD alone, at 3 %; every other wash is under MIN_SEPARATION from it.
            ("sand", vec![3, 0, 0, 0, 0, 0, 0, 0]),
            ("graphite", vec![5, 0, 2, 0, 0, 0, 0, 0]),
            ("graphite-black", vec![10, 9, 10, 9, 9, 9, 0, 9]),
        ];
        assert_eq!(table, expected);
    }

    #[test]
    fn every_wash_keeps_every_contrast_rule() {
        for s in Scheme::ALL {
            let base = s.palette();
            for r in ROLES {
                let (p, pct) = tinted(s, r);
                if pct == 0 {
                    assert_eq!(p, base, "{} untouched", s.id());
                    continue;
                }
                let (bg0, bg) = (base.background, p.background);
                let fg = contrast_ratio(p.foreground, bg);
                assert!(fg >= 4.5 && fg >= contrast_ratio(base.foreground, bg0).min(7.0));
                for c in base.ansi.iter().chain([&base.black_text, &base.link]) {
                    let (r0, r1) = (contrast_ratio(*c, bg0), contrast_ratio(*c, bg));
                    assert!(
                        if r0 >= 4.5 { r1 >= 4.5 } else { r1 >= r0 * 0.9 },
                        "{} {c:06X}: {r0:.2} -> {r1:.2}",
                        s.id()
                    );
                }
                // A-M7: selection, search match and composition stand out at least as much as before.
                for (old, new) in [
                    (base.selection, p.selection),
                    (base.search_match, p.search_match),
                    (base.preedit_bg, p.preedit_bg),
                ] {
                    assert!(
                        contrast_ratio(new, bg) >= contrast_ratio(old, bg0),
                        "{} surface {old:06X} -> {new:06X}",
                        s.id()
                    );
                    assert_eq!(
                        relative_luminance(new) >= relative_luminance(bg),
                        relative_luminance(old) >= relative_luminance(bg0),
                        "same side of the background"
                    );
                }
                // Only the background and the three surfaces move.
                assert_eq!(p.ansi, base.ansi);
                assert_eq!(p.foreground, base.foreground);
                assert_eq!(p.cursor, base.cursor);
            }
        }
    }

    /// A-M8: red stays PROD's. Every non-PROD wash applied is at least MIN_SEPARATION away from the PROD wash.
    #[test]
    fn no_wash_is_mistaken_for_prod() {
        for s in Scheme::ALL {
            let (prod, prod_pct) = tinted(s, color::PROD);
            for r in ROLES.into_iter().skip(1) {
                let (p, pct) = tinted(s, r);
                if pct > 0 && prod_pct > 0 {
                    let d = delta_e2000(p.background, prod.background);
                    assert!(d >= MIN_SEPARATION, "{} {r:06X}: {d:.2}", s.id());
                }
            }
        }
    }

    #[test]
    fn the_prod_wash_is_faint_and_visible_on_night() {
        let (p, pct) = tinted(Scheme::Night, color::PROD);
        assert_eq!(pct, 10);
        let base = Scheme::Night.palette();
        assert!(delta_e2000(p.background, base.background) > 3.0, "visible");
        assert!(relative_luminance(p.background) < 0.02, "still dark");
    }

    /// Review A-S13: a scheme whose foreground is under AA never tints (nobody may "fix" that).
    #[test]
    fn a_scheme_with_a_weak_foreground_never_tints() {
        let mut p = Scheme::Night.palette();
        p.foreground = 0x3A3D44;
        assert!(contrast_ratio(p.foreground, p.background) < 4.5);
        let before = p.clone();
        assert_eq!(apply(&mut p, color::PROD), 0);
        assert_eq!(p, before);
        assert!(!has_room(&p));
    }

    #[test]
    fn high_contrast_never_tints() {
        assert!(!allowed(Theme::HighContrast, false));
        assert!(!allowed(Theme::Dark, true));
        assert!(allowed(Theme::Dark, false));
        assert!(allowed(Theme::Light, false));
        assert!(has_room(&Scheme::Night.palette()));
        assert!(!has_room(&Scheme::Day.palette()));
    }

    /// A-M2: one classifier. The tint role is the plate's role (`env_style`) or nothing, for built-in words, PROD
    /// aliases, custom labels, production-like labels and the fail-closed state.
    #[test]
    fn the_tint_follows_the_plate_classifier() {
        use myxterm_sessions::env_labels::{self, EnvColour, EnvLabel, EnvLabels};
        let _g = crate::workspace::labels_test_lock();
        env_labels::install(
            EnvLabels::new(vec![
                EnvLabel {
                    name: "customer-x".into(),
                    colour: EnvColour::Blue,
                    production_like: false,
                },
                EnvLabel {
                    name: "payments".into(),
                    colour: EnvColour::Violet,
                    production_like: true,
                },
            ])
            .expect("labels"),
        );
        let words = [
            "prod",
            "PRODUCTION",
            "prd",
            "live",
            "Producción",
            "прод",
            "staging",
            "stg",
            "Stage",
            "lab",
            "dev",
            "test",
            "customer-x",
            "payments",
            "unknown-thing",
            "",
        ];
        for w in words {
            let plate = crate::workspace::env_style(Some(w)).map(|s| s.0);
            let tint = pane_role(TintScope::All, false, Some(w), false);
            match tint {
                Some(r) => assert_eq!(Some(r), plate, "{w}"),
                None => assert!(
                    matches!(plate, None | Some(color::TEXT_TERTIARY)),
                    "{w}: plate {plate:?} but no tint"
                ),
            }
            // Production only: PROD or nothing.
            let prod_only = pane_role(TintScope::Production, false, Some(w), false);
            assert!(matches!(prod_only, None | Some(color::PROD)), "{w}");
            assert_eq!(prod_only.is_some(), myxterm_sessions::is_prod_env(w), "{w}");
        }
        assert_eq!(
            pane_role(TintScope::All, false, Some("payments"), false),
            Some(color::PROD),
            "production-like is red, as its plate"
        );
        env_labels::install_fail_closed();
        assert_eq!(
            pane_role(TintScope::All, false, Some("customer-x"), false),
            crate::workspace::env_style(Some("customer-x")).map(|s| s.0)
        );
        env_labels::install(EnvLabels::default());
    }

    #[test]
    fn off_local_unsaved_and_session_none_tint_nothing() {
        assert_eq!(pane_role(TintScope::Off, false, Some("prod"), false), None);
        assert_eq!(pane_role(TintScope::All, true, Some("prod"), false), None);
        assert_eq!(pane_role(TintScope::All, false, None, false), None);
        assert_eq!(pane_role(TintScope::All, false, Some("prod"), true), None);
        assert_eq!(
            pane_role(TintScope::All, false, Some("prod"), false),
            Some(color::PROD)
        );
    }

    #[test]
    fn the_scope_round_trips_as_words() {
        for s in TintScope::ALL {
            let text = toml::to_string(&std::collections::BTreeMap::from([("v", s)])).expect("w");
            let back: std::collections::BTreeMap<String, TintScope> =
                toml::from_str(&text).expect("r");
            assert_eq!(back["v"], s);
        }
        assert!(
            toml::to_string(&std::collections::BTreeMap::from([(
                "v",
                TintScope::Production
            )]))
            .expect("w")
            .contains("\"production\"")
        );
    }
}
