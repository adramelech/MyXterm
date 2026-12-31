//! The Sessions sidebar's width and side (issue #448).
//!
//! Its inner edge can be dragged (side_handle.rs): the width is kept in settings.toml, and a double-click goes back to
//! the default. The palette widens and narrows it in steps, for the keyboard.

use super::*;

/// The default: 260 px, narrower in small windows (never below 200) so the content keeps room.
const DEFAULT: f32 = 260.0;
/// The least and the most a user can set. The window has the last word: never more than [`MAX_SHARE`] of it.
pub(super) const MIN: f32 = 180.0;
const MAX: f32 = 720.0;
const MAX_SHARE: f32 = 0.6;
/// One step from the palette.
pub(super) const STEP: f32 = 40.0;

/// The width drawn in a window `vw` px wide for the width the user `set`. The set width is kept when a small window
/// can't give it, so it comes back with the room.
fn width_in(vw: f32, set: Option<f32>) -> f32 {
    match set {
        Some(w) => w.clamp(MIN, (vw * MAX_SHARE).clamp(MIN, MAX)),
        None => (vw * 0.3).clamp(200.0, DEFAULT),
    }
}

/// In the main window the macOS window buttons (`inset`) are over the tab bar unless the sidebar is there. A window of its
/// own has a title bar for them.
fn lead(main: bool, sidebar: bool, inset: f32) -> f32 {
    if main && !sidebar {
        inset.max(4.0)
    } else {
        4.0
    }
}

impl Workspace {
    pub(super) fn sidebar_w(&self, window: &Window) -> f32 {
        width_in(f32::from(window.viewport_size().width), self.sidebar_width)
    }

    /// What the sidebar takes with its handle from the width of `window`: nothing in a window of its own (issue #342), which has none.
    pub(super) fn sidebar_space(&self, window: &Window) -> f32 {
        if self.sidebar_drawn() && self.strip_in(window) == strips::MAIN_STRIP {
            self.sidebar_w(window) + side_handle::W
        } else {
            0.0
        }
    }

    /// The sidebar's left edge in the window.
    pub(super) fn sidebar_x(&self, window: &Window) -> gpui::Pixels {
        if self.sidebar_right {
            window.viewport_size().width - px(self.sidebar_w(window))
        } else {
            px(0.0)
        }
    }

    /// The left padding of strip `s`'s tab bar.
    pub(super) fn tab_bar_lead(&self, s: usize) -> f32 {
        let sidebar = self.sidebar_drawn() && !self.sidebar_right;
        lead(s == strips::MAIN_STRIP, sidebar, self.top_inset())
    }

    /// The width a drag to `w` px gives.
    pub(super) fn sidebar_fits(&self, w: f32, window: &Window) -> f32 {
        width_in(f32::from(window.viewport_size().width), Some(w))
    }

    /// The palette's "Widen / Narrow the sidebar". A hidden one is shown first, so the step is seen.
    pub(super) fn step_sidebar(&mut self, by: f32, window: &Window, cx: &mut Context<Self>) {
        self.sidebar_open = true;
        self.bars_back(strips::MAIN_STRIP);
        let vw = f32::from(window.viewport_size().width);
        let w = width_in(vw, Some(self.sidebar_w(window) + by));
        self.set_side_width(side_handle::Panel::Sessions, Some(w), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// macOS with the command bar unpinned: 78 px for the window buttons, only where they are over the tabs.
    #[test]
    fn only_the_main_windows_tabs_keep_clear_of_the_window_buttons() {
        assert_eq!(lead(true, false, 78.0), 78.0);
        assert_eq!(lead(true, true, 78.0), 4.0);
        assert_eq!(lead(false, false, 78.0), 4.0, "a window of its own");
        assert_eq!(lead(true, false, 0.0), 4.0);
    }

    #[test]
    fn the_window_limits_the_width_without_forgetting_it() {
        assert_eq!(width_in(1600.0, None), 260.0);
        assert_eq!(width_in(700.0, None).round(), 210.0);
        assert_eq!(width_in(1600.0, Some(420.0)), 420.0);
        assert_eq!(width_in(500.0, Some(420.0)).round(), 300.0);
        assert_eq!(width_in(200.0, Some(420.0)), MIN);
        assert_eq!(width_in(3000.0, Some(5000.0)), MAX);
        assert_eq!(width_in(1600.0, Some(10.0)), MIN);
    }
}
