//! Settings › Appearance › Interface size (issue #347): the app side of `myxterm-ui-scale`.
//!
//! - At start: the saved step (or the `MYXTERM_UI_SCALE` QA override) becomes the [`Factor`] the platform decorator
//!   is built with, before the first window opens.
//! - Live: [`apply`] changes the factor and re-reads every window in one deferred step, outside any view update and
//!   outside a draw (the window's bounds observers update the workspace; design review S2).
//! - The macOS traffic lights are positioned here in OS px for the current factor (review M2: the decorator passes
//!   their position through, it does not know the row they sit in).
//! - A window smaller than the minimum at the new size grows to it, within its display (review M4).

use crate::window_geometry as wg;
use gpui::{App, Pixels, Point, Window, point, px, size};
use myxterm_ui_scale::{Factor, factor_from_env, step_of};

/// The traffic lights at 100 %: what `main.rs` has always asked for.
const TRAFFIC_LIGHTS: (f32, f32) = (12.0, 10.0);

/// The factor the app starts with: `MYXTERM_UI_SCALE` (QA, never saved) or the saved step.
pub fn startup_factor(saved_percent: u16) -> Factor {
    match factor_from_env(std::env::var("MYXTERM_UI_SCALE").ok().as_deref()) {
        Some(u) => Factor::new(u),
        None => Factor::from_percent(step_of(saved_percent)),
    }
}

/// Where the macOS traffic lights go at factor `u`, in OS px. The row they sit in (the command bar, or the tab bar
/// when the bar is unpinned: both [`crate::theme::size::COMMAND_BAR`] tall) and the strip reserved for them
/// ([`crate::workspace::TRAFFIC_LIGHTS_W`] wide) grow by `u`; the buttons are drawn by macOS and keep their size. So
/// the lights move by half the growth on each axis and stay where they were relative to the row's centre and the
/// strip's centre. At 100 % exactly (12, 10), as before.
pub fn traffic_lights(u: f32) -> Point<Pixels> {
    if u == 1.0 {
        return point(px(TRAFFIC_LIGHTS.0), px(TRAFFIC_LIGHTS.1));
    }
    let row = crate::theme::size::COMMAND_BAR;
    let strip = crate::workspace::TRAFFIC_LIGHTS_W;
    point(
        px(TRAFFIC_LIGHTS.0 + strip * (u - 1.0) / 2.0),
        px(TRAFFIC_LIGHTS.1 + row * (u - 1.0) / 2.0),
    )
}

/// Changes the interface size of every window to `percent` (a step; others are rounded to one). Nothing happens
/// without the decorator (GPUI's test platform) or when the size is already that.
pub fn apply(percent: u16, cx: &mut App) {
    let Some(factor) = cx.try_global::<Factor>().cloned() else {
        return;
    };
    let u = f32::from(step_of(percent)) / 100.0;
    if factor.get() == u {
        return;
    }
    // Deferred: the caller is inside a view update (a click), and `bounds_changed` runs the windows' bounds
    // observers, which update views. The factor and every window's re-read happen together in this one step.
    cx.defer(move |cx| {
        factor.set(u);
        for handle in cx.windows() {
            let _ = handle.update(cx, |_, window, cx| refit(u, window, cx));
        }
    });
}

fn refit(u: f32, window: &mut Window, cx: &mut App) {
    // Re-reads the scale, the viewport and the mouse position, clears the layout cache and redraws.
    window.bounds_changed(cx);
    #[cfg(target_os = "macos")]
    window.set_traffic_light_position(traffic_lights(u));
    if window.is_maximized() || window.is_fullscreen() {
        return;
    }
    let vp = window.viewport_size();
    let room = window.display(cx).map(|d| {
        let v = d.visible_bounds();
        let r = wg::room(
            (f32::from(v.size.width), f32::from(v.size.height)),
            wg::Chrome::platform(),
        );
        (r.0 / u, r.1 / u)
    });
    if let Some((w, h)) = wg::grown(
        (f32::from(vp.width), f32::from(vp.height)),
        wg::MIN_SIZE,
        room,
    ) {
        // Layout px: the decorator turns them into OS px.
        window.resize(size(px(w), px(h)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_ui_scale::STEPS;

    /// The size of a macOS traffic-light button (14 pt) and the three of them with their gaps (about 54 pt).
    const BUTTON: f32 = 14.0;
    const LIGHTS_W: f32 = 54.0;

    /// Review M2 / required test 4: at every step the lights sit where they sit at 100 % relative to the centre of
    /// the row (which grows by U) and inside the strip reserved for them; at 100 % exactly the old position.
    #[test]
    fn traffic_lights_stay_centred_in_the_grown_row() {
        assert_eq!(traffic_lights(1.0), point(px(12.0), px(10.0)));
        assert_eq!(
            crate::theme::size::COMMAND_BAR,
            crate::theme::size::TAB_BAR,
            "the lights sit in either row"
        );
        let row = crate::theme::size::COMMAND_BAR;
        let strip = crate::workspace::TRAFFIC_LIGHTS_W;
        let offset_at = |u: f32| {
            let p = traffic_lights(u);
            let (x, y) = (f32::from(p.x), f32::from(p.y));
            (
                (y + BUTTON / 2.0) - row * u / 2.0,
                (x + LIGHTS_W / 2.0) - strip * u / 2.0,
            )
        };
        let at_100 = offset_at(1.0);
        for s in STEPS {
            let u = f32::from(s) / 100.0;
            let (dy, dx) = offset_at(u);
            assert!((dy - at_100.0).abs() < 1e-4, "{s}: {dy}");
            assert!((dx - at_100.1).abs() < 1e-4, "{s}: {dx}");
            let p = traffic_lights(u);
            assert!(
                f32::from(p.x) + LIGHTS_W <= strip * u,
                "{s}: inside the strip"
            );
            assert!(f32::from(p.y) + BUTTON <= row * u, "{s}: inside the row");
        }
    }

    /// A text-input handler that answers in layout px and remembers the point it was asked about.
    #[derive(Default)]
    struct Probe {
        asked: Option<Point<Pixels>>,
    }

    fn caret() -> gpui::Bounds<Pixels> {
        gpui::Bounds::new(point(px(10.0), px(20.0)), size(px(2.0), px(16.0)))
    }

    impl gpui::InputHandler for Probe {
        fn selected_text_range(
            &mut self,
            _: bool,
            _: &mut Window,
            _: &mut App,
        ) -> Option<gpui::UTF16Selection> {
            None
        }
        fn marked_text_range(
            &mut self,
            _: &mut Window,
            _: &mut App,
        ) -> Option<std::ops::Range<usize>> {
            None
        }
        fn text_for_range(
            &mut self,
            _: std::ops::Range<usize>,
            _: &mut Option<std::ops::Range<usize>>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<String> {
            Some("probe".into())
        }
        fn replace_text_in_range(
            &mut self,
            _: Option<std::ops::Range<usize>>,
            _: &str,
            _: &mut Window,
            _: &mut App,
        ) {
        }
        fn replace_and_mark_text_in_range(
            &mut self,
            _: Option<std::ops::Range<usize>>,
            _: &str,
            _: Option<std::ops::Range<usize>>,
            _: &mut Window,
            _: &mut App,
        ) {
        }
        fn unmark_text(&mut self, _: &mut Window, _: &mut App) {}
        fn bounds_for_range(
            &mut self,
            _: std::ops::Range<usize>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<gpui::Bounds<Pixels>> {
            Some(caret())
        }
        fn selection_bounds_for_range(
            &mut self,
            _: std::ops::Range<usize>,
            _: &mut Window,
            _: &mut App,
        ) -> Vec<gpui::Bounds<Pixels>> {
            vec![caret(), caret()]
        }
        fn element_bounds(&mut self, _: &mut Window, _: &mut App) -> Option<gpui::Bounds<Pixels>> {
            Some(caret())
        }
        fn character_index_for_point(
            &mut self,
            point: Point<Pixels>,
            _: &mut Window,
            _: &mut App,
        ) -> Option<usize> {
            self.asked = Some(point);
            Some(3)
        }
    }

    /// Design §4.3 / §8.1: the IME geometry an app handler reports leaves in OS px (x U) on both paths, the point the
    /// platform asks about arrives in layout px (/ U), and everything else is forwarded; at 100 % nothing changes.
    #[gpui::test]
    fn input_handlers_speak_os_px_to_the_platform(cx: &mut gpui::TestAppContext) {
        use gpui::InputHandler as _;
        use myxterm_ui_scale::ScaledInputHandler;
        let cx = cx.add_empty_window();
        cx.update(|window, cx| {
            let factor = Factor::new(1.25);
            cx.set_global(factor.clone());
            let mut h = ScaledInputHandler(Probe::default());
            let os = gpui::Bounds::new(point(px(12.5), px(25.0)), size(px(2.5), px(20.0)));
            assert_eq!(h.bounds_for_range(0..1, window, cx), Some(os));
            assert_eq!(h.selection_bounds_for_range(0..1, window, cx), vec![os, os]);
            assert_eq!(h.element_bounds(window, cx), Some(os));
            assert_eq!(
                h.character_index_for_point(point(px(125.0), px(250.0)), window, cx),
                Some(3)
            );
            assert_eq!(h.0.asked, Some(point(px(100.0), px(200.0))));
            let mut adjusted = None;
            assert_eq!(
                h.text_for_range(0..5, &mut adjusted, window, cx).as_deref(),
                Some("probe")
            );
            factor.set(1.0);
            assert_eq!(h.bounds_for_range(0..1, window, cx), Some(caret()));
            h.character_index_for_point(point(px(125.0), px(250.0)), window, cx);
            assert_eq!(h.0.asked, Some(point(px(125.0), px(250.0))));
        });
    }

    /// Review M1 / required test 5: the text-input sites go through the scaling helper, and the raw GPUI call is
    /// disallowed for this crate (`clippy.toml`), so a new one cannot be added unscaled.
    #[test]
    fn every_input_handler_goes_through_the_helper() {
        let sites = [
            ("text_input.rs", include_str!("text_input.rs")),
            ("terminal_view.rs", include_str!("terminal_view.rs")),
            ("vnc_view.rs", include_str!("vnc_view.rs")),
            ("rdp_view.rs", include_str!("rdp_view.rs")),
            ("find_bar.rs", include_str!("find_bar.rs")),
            ("secure_input.rs", include_str!("secure_input.rs")),
            ("editor_view.rs", include_str!("editor_view.rs")),
            ("rdp_view/monitors.rs", include_str!("rdp_view/monitors.rs")),
        ];
        for (name, src) in sites {
            assert!(
                src.contains("myxterm_ui_scale::handle_input("),
                "{name} registers its input handler through myxterm_ui_scale::handle_input"
            );
            assert!(!src.contains("window.handle_input("), "{name}");
        }
        let toml = include_str!("../clippy.toml");
        assert!(toml.contains("\"gpui::Window::handle_input\""), "{toml}");
    }

    #[test]
    fn the_start_factor_is_the_saved_step() {
        // MYXTERM_UI_SCALE is not set in the test environment.
        if std::env::var_os("MYXTERM_UI_SCALE").is_none() {
            assert_eq!(startup_factor(100).get(), 1.0);
            assert_eq!(startup_factor(150).get(), 1.5);
            assert_eq!(startup_factor(130).get(), 1.25, "rounded to a step");
            assert_eq!(startup_factor(80).get(), 1.0, "80 % is not offered");
        }
    }
}
