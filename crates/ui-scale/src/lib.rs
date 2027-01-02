//! "Interface size" (issue #347): the whole GPUI-drawn interface larger by a user factor `U`, independent of the
//! operating system's display scale `S`, on every platform at once.
//!
//! How (design `docs/design/UI_SCALE.md`, as corrected by its review): GPUI reads the display scale and the window's
//! content size from its `PlatformWindow`, and everything it draws (text, icons, borders, the glyph atlas,
//! device-pixel rounding) follows `Window::scale_factor()`. [`ScaledPlatform`] wraps the real platform and
//! [`ScaledWindow`] each of its windows: the window reports `S × U` as its scale and `content / U` as its size, and
//! every point or size that crosses the boundary is converted the same way. GPUI then lays out in "layout px"
//! (OS px / U) and paints at `layout × S × U` = the true device pixels, so nothing is resampled.
//!
//! Units, the one rule for app code: **layout px** everywhere (`px()`, element bounds, `viewport_size`, mouse
//! events), except `Window::bounds()`, `window_bounds()`, display bounds and `WindowOptions::window_bounds`, which stay
//! **OS px** (so a saved window geometry stays valid at any `U`). Convert between them only with [`to_os`] /
//! [`to_layout`] and friends, and never `floor` a value that went through `/ U` and back (see [`os_px_floor`]).
//!
//! - IME geometry is in OS px on both paths (the platform pulls `bounds_for_range`, GPUI pushes
//!   `update_ime_position`): every input handler goes through [`handle_input`], which wraps it in
//!   [`ScaledInputHandler`], and [`ScaledWindow`] passes `update_ime_position` through unchanged.
//! - macOS traffic lights: their position is passed through unchanged; the app computes it in OS px for the current
//!   `U` (the decorator does not know the row height they are centred in).
//! - At `U = 1.0` every conversion returns its input unchanged (bit for bit; tested), so the default is today's
//!   behaviour.
//! - Every provided (defaulted) method of `Platform`, `PlatformWindow` and `InputHandler` is forwarded explicitly:
//!   `clippy::missing_trait_methods` is denied on the three `impl` blocks, so a method GPUI adds later fails the lint
//!   instead of silently falling back to GPUI's default.
//!
//! Not scaled (the operating system draws them): native menus, file pickers and prompts, OS title bars, the size of
//! the macOS traffic lights, the mouse cursor, the platform's double-click distance.

#![deny(unsafe_code)]

mod input;
mod platform;
mod window;

#[cfg(test)]
mod decorator_tests;
#[cfg(test)]
mod fake;

pub use input::{ScaledInputHandler, handle_input, input_to_layout, no_text_while};
pub use platform::ScaledPlatform;
pub use window::ScaledWindow;

use gpui::{App, Bounds, Corners, Edges, Global, Pixels, Point, Size, point, px, size};
use std::cell::Cell;
use std::rc::Rc;

/// The settings steps, in percent. 100 to 200 only: below 100 % GPUI would get a scale factor under 1.0 on a 100 %
/// display, which no backend reports and nothing in GPUI is tested at (design review M6).
pub const STEPS: [u16; 6] = [100, 110, 125, 150, 175, 200];
/// The default, 100 %: today's interface.
pub const DEFAULT_PERCENT: u16 = 100;
/// The factor's range.
pub const MIN_FACTOR: f32 = 1.0;
pub const MAX_FACTOR: f32 = 2.0;

/// A percent from the settings file as one of [`STEPS`]: the nearest one (the lower on a tie), so a hand-edited 130
/// becomes 125 and 1000 becomes 200.
pub fn step_of(percent: u16) -> u16 {
    STEPS
        .iter()
        .copied()
        .min_by_key(|s| s.abs_diff(percent))
        .unwrap_or(DEFAULT_PERCENT)
}

/// `MYXTERM_UI_SCALE`, the QA override (never saved): a factor such as `1.25` (or a percent such as `125`), 1.0 to
/// 2.0, any value in between. Anything else is ignored.
pub fn factor_from_env(v: Option<&str>) -> Option<f32> {
    let v = v?.trim().trim_end_matches('%').trim();
    let n: f32 = v.parse().ok()?;
    let f = if n >= 10.0 { n / 100.0 } else { n };
    (f.is_finite() && (MIN_FACTOR..=MAX_FACTOR).contains(&f)).then_some(f)
}

/// The user factor `U`, shared by [`ScaledPlatform`], its windows and the app (one `Rc`, main thread only: GPUI's
/// platform boundary is single-threaded). Also a GPUI global, so views read it with [`current`].
#[derive(Clone, Debug)]
pub struct Factor(Rc<Cell<f32>>);

impl Global for Factor {}

impl Default for Factor {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl Factor {
    /// `u` clamped to [`MIN_FACTOR`]..=[`MAX_FACTOR`]; not a number means 1.0.
    pub fn new(u: f32) -> Self {
        Self(Rc::new(Cell::new(clamp_factor(u))))
    }

    pub fn from_percent(percent: u16) -> Self {
        Self::new(f32::from(percent) / 100.0)
    }

    pub fn get(&self) -> f32 {
        self.0.get()
    }

    /// Changes `U` for the platform and every window. The caller then calls `Window::bounds_changed` for each window
    /// in the same main-thread turn, outside a draw (GPUI caches the scale and the viewport until then).
    pub fn set(&self, u: f32) {
        self.0.set(clamp_factor(u));
    }
}

fn clamp_factor(u: f32) -> f32 {
    if u.is_finite() {
        u.clamp(MIN_FACTOR, MAX_FACTOR)
    } else {
        1.0
    }
}

/// `U` for code that has an `App`: the [`Factor`] global, or 1.0 where none was installed (tests on GPUI's test
/// platform, which is not wrapped).
pub fn current(cx: &App) -> f32 {
    cx.try_global::<Factor>().map_or(1.0, Factor::get)
}

// ---- Unit conversion. At u == 1.0 each returns its input unchanged (no arithmetic at all). ----

/// OS px → layout px.
pub fn to_layout(v: Pixels, u: f32) -> Pixels {
    if u == 1.0 { v } else { px(f32::from(v) / u) }
}

/// Layout px → OS px.
pub fn to_os(v: Pixels, u: f32) -> Pixels {
    if u == 1.0 { v } else { px(f32::from(v) * u) }
}

pub fn point_to_layout(p: Point<Pixels>, u: f32) -> Point<Pixels> {
    point(to_layout(p.x, u), to_layout(p.y, u))
}

pub fn point_to_os(p: Point<Pixels>, u: f32) -> Point<Pixels> {
    point(to_os(p.x, u), to_os(p.y, u))
}

pub fn size_to_layout(s: Size<Pixels>, u: f32) -> Size<Pixels> {
    size(to_layout(s.width, u), to_layout(s.height, u))
}

pub fn size_to_os(s: Size<Pixels>, u: f32) -> Size<Pixels> {
    size(to_os(s.width, u), to_os(s.height, u))
}

pub fn bounds_to_layout(b: Bounds<Pixels>, u: f32) -> Bounds<Pixels> {
    Bounds::new(point_to_layout(b.origin, u), size_to_layout(b.size, u))
}

pub fn bounds_to_os(b: Bounds<Pixels>, u: f32) -> Bounds<Pixels> {
    Bounds::new(point_to_os(b.origin, u), size_to_os(b.size, u))
}

pub fn corners_to_os(c: Corners<Pixels>, u: f32) -> Corners<Pixels> {
    Corners {
        top_left: to_os(c.top_left, u),
        top_right: to_os(c.top_right, u),
        bottom_right: to_os(c.bottom_right, u),
        bottom_left: to_os(c.bottom_left, u),
    }
}

pub fn corners_to_layout(c: Corners<Pixels>, u: f32) -> Corners<Pixels> {
    Corners {
        top_left: to_layout(c.top_left, u),
        top_right: to_layout(c.top_right, u),
        bottom_right: to_layout(c.bottom_right, u),
        bottom_left: to_layout(c.bottom_left, u),
    }
}

pub fn edges_to_layout(e: Edges<Pixels>, u: f32) -> Edges<Pixels> {
    Edges {
        top: to_layout(e.top, u),
        right: to_layout(e.right, u),
        bottom: to_layout(e.bottom, u),
        left: to_layout(e.left, u),
    }
}

/// Whole OS (or remote) pixels that fit in a length of `layout` layout px, for code that turns a layout length back
/// into pixels of the outside world (the RDP session size). Design review M3: in f32, `(k / u) * u` is often
/// `k - 4e-6`, and a plain `floor` would then lose a pixel (the remote desktop one pixel narrow and resampled). A
/// product within 1e-3 below a whole number counts as that number. At `u == 1.0` nothing was divided: a plain
/// `floor`, as before.
pub fn os_px_floor(layout: f32, u: f32) -> f32 {
    if u == 1.0 {
        layout.floor()
    } else {
        (layout * u + 1e-3).floor()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(p: Pixels) -> u32 {
        f32::from(p).to_bits()
    }

    /// Design §8.1 / review M5: at 100 % every conversion returns the same bits, for ordinary, negative, fractional,
    /// huge, tiny, signed-zero and infinite values.
    #[test]
    fn at_one_every_conversion_is_bit_identical() {
        let mut values: Vec<f32> = vec![
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.1,
            1e-30,
            -1e-30,
            f32::MIN_POSITIVE,
            f32::MAX,
            f32::MIN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            12_345.678,
        ];
        // 1,000 more, spread over many magnitudes (a fixed LCG: deterministic).
        let mut x: u32 = 0x1234_5678;
        for _ in 0..1000 {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let mantissa = (x >> 8) as f32 / (1u32 << 24) as f32;
            let exp = ((x & 0xff) as i32 % 40) - 20;
            let sign = if x & 0x100 == 0 { 1.0 } else { -1.0 };
            values.push(sign * mantissa * 2f32.powi(exp) * 1000.0);
        }
        for v in values {
            let p = px(v);
            assert_eq!(bits(to_layout(p, 1.0)), bits(p), "{v}");
            assert_eq!(bits(to_os(p, 1.0)), bits(p), "{v}");
            let pt = point(p, px(-v));
            assert_eq!(point_to_layout(pt, 1.0), pt);
            assert_eq!(point_to_os(pt, 1.0), pt);
            let b = Bounds::new(pt, size(p, px(v * 0.5)));
            let (l, o) = (bounds_to_layout(b, 1.0), bounds_to_os(b, 1.0));
            for (a, c) in [
                (l.origin.x, b.origin.x),
                (l.origin.y, b.origin.y),
                (l.size.width, b.size.width),
                (l.size.height, b.size.height),
                (o.origin.x, b.origin.x),
                (o.size.height, b.size.height),
            ] {
                assert_eq!(bits(a), bits(c), "{v}");
            }
            assert_eq!(os_px_floor(v, 1.0).to_bits(), v.floor().to_bits(), "{v}");
        }
        let nan = px(f32::NAN);
        assert!(f32::from(to_layout(nan, 1.0)).is_nan());
    }

    /// Round trip within 1e-4 (relative) at every step.
    #[test]
    fn layout_and_os_round_trip_at_every_step() {
        for step in STEPS {
            let u = f32::from(step) / 100.0;
            for k in -3000..3000 {
                let v = k as f32 * 0.37;
                let back = f32::from(to_layout(to_os(px(v), u), u));
                assert!((back - v).abs() <= 1e-4 * v.abs().max(1.0), "{v} at {u}");
                let c = corners_to_layout(corners_to_os(Corners::all(px(v)), u), u);
                assert!((f32::from(c.bottom_left) - v).abs() <= 1e-4 * v.abs().max(1.0));
            }
            let e = edges_to_layout(Edges::all(px(30.0 * u)), u);
            assert!((f32::from(e.left) - 30.0).abs() < 1e-4);
        }
    }

    /// Review M3 / required test 3: for every whole OS length k from 50 to 8000, at every step and at the odd
    /// factors 0.9, 1.1 and 1.75 the review simulated, the layout length the window reports (k / U, as the decorator
    /// computes it in f32) turns back into exactly k. The OS display scale S does not enter this conversion: OS px
    /// are what the platform reports at any S, and the decorator divides only by U. A plain `floor` fails here.
    #[test]
    fn os_px_floor_gets_back_every_whole_length() {
        let mut odd: Vec<f32> = STEPS.iter().map(|s| f32::from(*s) / 100.0).collect();
        odd.extend([0.9, 1.1, 1.75, 1.375, 1.875]);
        let mut plain_floor_lost = 0;
        for u in odd {
            for k in 50..=8000u32 {
                let k = k as f32;
                let layout = f32::from(to_layout(px(k), u));
                assert_eq!(os_px_floor(layout, u), k, "{k} at {u}");
                if (layout * u).floor() != k {
                    plain_floor_lost += 1;
                }
            }
        }
        assert!(
            plain_floor_lost > 0,
            "the case M3 describes no longer occurs"
        );
        // Lengths that are not whole are still floored.
        assert_eq!(os_px_floor(100.4, 1.25), 125.0);
        assert_eq!(os_px_floor(812.5, 1.25), 1015.0);
        assert_eq!(os_px_floor(99.99, 1.0), 99.0);
    }

    #[test]
    fn steps_and_factor_are_clamped() {
        assert_eq!(step_of(100), 100);
        assert_eq!(step_of(0), 100);
        assert_eq!(step_of(50), 100);
        assert_eq!(step_of(80), 100);
        assert_eq!(step_of(104), 100);
        assert_eq!(step_of(106), 110);
        assert_eq!(step_of(130), 125);
        assert_eq!(step_of(201), 200);
        assert_eq!(step_of(1000), 200);
        assert_eq!(step_of(u16::MAX), 200);
        for s in STEPS {
            assert_eq!(step_of(s), s);
        }
        assert_eq!(Factor::new(f32::NAN).get(), 1.0);
        assert_eq!(Factor::new(0.5).get(), 1.0);
        assert_eq!(Factor::new(9.0).get(), 2.0);
        assert_eq!(Factor::from_percent(125).get(), 1.25);
        let f = Factor::default();
        let g = f.clone();
        g.set(1.5);
        assert_eq!(f.get(), 1.5, "one shared value");
        g.set(f32::INFINITY);
        assert_eq!(f.get(), 1.0);
    }

    #[test]
    fn the_env_override_takes_a_factor_or_a_percent() {
        assert_eq!(factor_from_env(Some("1.25")), Some(1.25));
        assert_eq!(factor_from_env(Some(" 1.1 ")), Some(1.1));
        assert_eq!(factor_from_env(Some("150")), Some(1.5));
        assert_eq!(factor_from_env(Some("175%")), Some(1.75));
        assert_eq!(factor_from_env(Some("2")), Some(2.0));
        assert_eq!(factor_from_env(Some("1")), Some(1.0));
        for bad in ["", "0.8", "80", "2.5", "abc", "NaN", "inf", "-1.5", "1e9"] {
            assert_eq!(factor_from_env(Some(bad)), None, "{bad}");
        }
        assert_eq!(factor_from_env(None), None);
    }
}
