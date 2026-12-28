//! The Sessions sidebar's width and side (issue #448).
//!
//! Its inner edge can be dragged: the width is kept in settings.toml, and a double-click goes back to the default. The
//! terminals hold their grid size while the edge moves, so a PTY or SSH channel gets one window change per drag, as
//! with a split divider (pane_split.rs). The palette widens and narrows it in steps, for the keyboard.

use super::*;
use gpui::{CursorStyle, DragMoveEvent, MouseUpEvent};
use myxterm_l10n::tr;

/// The default: 260 px, narrower in small windows (never below 200) so the content keeps room.
const DEFAULT: f32 = 260.0;
/// The least and the most a user can set. The window has the last word: never more than [`MAX_SHARE`] of it.
const MIN: f32 = 180.0;
const MAX: f32 = 720.0;
const MAX_SHARE: f32 = 0.6;
/// One step from the palette.
pub(super) const STEP: f32 = 40.0;
/// The grab zone: this much inside the sidebar (its scrollbar is there) and this much outside.
const ZONE_IN: f32 = 2.0;
const ZONE_OUT: f32 = 4.0;

/// The width drawn in a window `vw` px wide for the width the user `set`. The set width is kept when a small window
/// can't give it, so it comes back with the room.
fn width_in(vw: f32, set: Option<f32>) -> f32 {
    match set {
        Some(w) => w.clamp(MIN, (vw * MAX_SHARE).clamp(MIN, MAX)),
        None => (vw * 0.3).clamp(200.0, DEFAULT),
    }
}

/// What a drag of the sidebar's edge carries.
pub(super) struct SidebarEdge;

struct NoPreview;

impl Render for NoPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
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

    /// What the sidebar takes from the width of `window`: nothing in a window of its own (issue #342), which has none.
    pub(super) fn sidebar_space(&self, window: &Window) -> f32 {
        if self.sidebar_open && self.strip_in(window) == strips::MAIN_STRIP {
            self.sidebar_w(window)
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
        let sidebar = self.sidebar_open && !self.sidebar_right;
        lead(s == strips::MAIN_STRIP, sidebar, self.top_inset())
    }

    /// Follows a drag of the edge over `d`, the row that holds the sidebar and the content.
    pub(super) fn sidebar_drag_area(
        &self,
        d: gpui::Stateful<gpui::Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        d.on_drag_move(
            cx.listener(|ws, ev: &DragMoveEvent<SidebarEdge>, window, cx| {
                let x = ev.event.position.x;
                let w = f32::from(if ws.sidebar_right {
                    ev.bounds.right() - x
                } else {
                    x - ev.bounds.left()
                });
                ws.drag_sidebar(w, window, cx);
            }),
        )
        .capture_any_mouse_up(cx.listener(|ws, _: &MouseUpEvent, _, cx| {
            ws.settle_sidebar_drag(cx);
        }))
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|ws, _: &MouseUpEvent, _, cx| {
                ws.settle_sidebar_drag(cx);
            }),
        )
    }

    /// The zone that is dragged, over the sidebar's inner edge.
    pub(super) fn sidebar_edge(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let at = px(self.sidebar_w(window) - ZONE_IN);
        div()
            .id("sidebar-edge")
            .debug_selector(|| "sidebar-edge".into())
            .absolute()
            .top_0()
            .bottom_0()
            .map(|d| {
                if self.sidebar_right {
                    d.right(at)
                } else {
                    d.left(at)
                }
            })
            .w(px(ZONE_IN + ZONE_OUT))
            .occlude()
            .cursor(CursorStyle::ResizeLeftRight)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|ws, ev: &MouseDownEvent, _, cx| {
                    if ev.click_count == 2 {
                        ws.set_sidebar_width(None, cx);
                    }
                }),
            )
            .on_drag(SidebarEdge, |_, _, _, cx| cx.new(|_| NoPreview))
            .tooltip(crate::files_panel::tip(
                tr!("Drag to resize · double-click for the default width"),
                &[],
            ))
    }

    fn drag_sidebar(&mut self, w: f32, window: &Window, cx: &mut Context<Self>) {
        if !self.sidebar_drag {
            self.sidebar_drag = true;
            self.hold_all(true, cx);
        }
        let w = width_in(f32::from(window.viewport_size().width), Some(w)).round();
        if self.sidebar_width != Some(w) {
            self.sidebar_width = Some(w);
            cx.notify();
        }
    }

    /// Ends a drag of the edge: the width is saved and the terminals take their final size.
    pub(super) fn settle_sidebar_drag(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.sidebar_drag) {
            self.hold_all(false, cx);
            self.save_settings();
            cx.notify();
        }
    }

    pub(super) fn set_sidebar_width(&mut self, w: Option<f32>, cx: &mut Context<Self>) {
        self.sidebar_width = w;
        self.save_settings();
        cx.notify();
    }

    /// The palette's "Widen / Narrow the sidebar". A hidden one is shown first, so the step is seen.
    pub(super) fn step_sidebar(&mut self, by: f32, window: &Window, cx: &mut Context<Self>) {
        self.sidebar_open = true;
        let vw = f32::from(window.viewport_size().width);
        let w = width_in(vw, Some(self.sidebar_w(window) + by));
        self.set_sidebar_width(Some(w), cx);
    }

    fn hold_all(&mut self, hold: bool, cx: &mut Context<Self>) {
        for i in 0..self.tabs.len() {
            self.hold_tab(i, hold, cx);
        }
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
