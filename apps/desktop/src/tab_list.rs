//! The open tabs as a list at the side of a window (APP-126), a choice instead of the bar over it. The same pills as in
//! the bar, one below the other; only the rows in sight are made. The list has a handle for its width (side_handle.rs)
//! and never opens or closes by itself, so a terminal beside it keeps its size.

use super::*;
use myxterm_l10n::tr;
use myxterm_tab_groups::Item;

const DEFAULT: f32 = 208.0;
/// The least and the most a user can set. The window has the last word: never more than [`MAX_SHARE`] of it.
pub(super) const MIN: f32 = 140.0;
const MAX: f32 = 480.0;
const MAX_SHARE: f32 = 0.35;
/// A row with the space below it.
const ROW: f32 = 30.0;

/// The width drawn in a window `vw` px wide for the width the user `set`.
pub(super) fn width_in(vw: f32, set: Option<f32>) -> f32 {
    let most = (vw * MAX_SHARE).clamp(MIN, MAX);
    set.unwrap_or(DEFAULT).clamp(MIN, most)
}

impl Workspace {
    fn tab_list_w(&self, window: &Window) -> f32 {
        width_in(window.viewport_size().width.into(), self.tabs_width)
    }

    /// The width left for the tab's content and the Files panel in `window`.
    pub(super) fn tab_area(&self, window: &Window) -> f32 {
        let list = if self.tabs_drawn_at_side() && !self.bare(self.strip_in(window)) {
            self.tab_list_w(window) + side_handle::W
        } else {
            0.0
        };
        f32::from(window.viewport_size().width) - self.sidebar_space(window) - list
    }

    /// Settings > Workspaces > Tabs as a list at the side, its command, and the list dragged shut.
    pub(super) fn set_tabs_side(&mut self, on: bool, cx: &mut Context<Self>) {
        if settings_page::Policy::current()
            .lock_of("tabs_side")
            .is_some()
        {
            return;
        }
        self.tabs_side = on;
        (0..self.strips.len()).for_each(|s| self.bars_back(s));
        self.save_settings();
        cx.notify();
    }

    /// `content` of strip `s`, with the list of its tabs beside it if the user wants it there.
    pub(super) fn with_tab_list(
        &self,
        s: usize,
        content: gpui::Div,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        if !self.tabs_drawn_at_side() || self.bare(s) {
            // Also while the list is dragged shut: its handle's row must follow the pointer back.
            return Self::follow_handle(content, side_handle::Panel::Tabs, cx);
        }
        let row = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .child(self.tab_list(s, window, cx))
            .child(self.side_handle(side_handle::Panel::Tabs, cx))
            .child(content.min_w_0());
        Self::follow_handle(row, side_handle::Panel::Tabs, cx)
    }

    fn tab_list(
        &self,
        s: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let front = window.is_window_active();
        let n = self.strip_items(s).len();
        let win = self.strips[s].win;
        let rows = gpui::uniform_list(
            "tab-list-rows",
            n,
            cx.processor(move |ws, range: std::ops::Range<usize>, _, cx| {
                let Some(s) = ws.strip_ix(win) else {
                    return Vec::new();
                };
                let (items, start, active) =
                    (ws.strip_items(s), ws.strip_start(s), ws.active_of(s));
                range
                    .filter_map(|n| {
                        let grouped;
                        let row = match items.get(n)? {
                            Item::Label(id) => {
                                grouped = false;
                                ws.group_label(*id, s, true, cx)?
                            }
                            Item::Tab(l) => {
                                let i = start + l;
                                let key = ws.tabs.get(i)?.key();
                                grouped = ws.groups.group_of(key).is_some();
                                ws.tab_pill(i, i == active, None, front, cx)?
                            }
                        };
                        Some(
                            div()
                                .h(px(ROW))
                                .w_full()
                                .px(px(4.0))
                                .when(grouped, |d| d.pl(px(12.0)))
                                .child(row),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.strips[s].list_scroll)
        .flex_1()
        .min_h_0();
        div()
            .debug_selector(|| "tab-list".into())
            .w(px(self.tab_list_w(window)))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(c(color::APP))
            // The empty part takes a drop as the end of the bar does, and has the strip's menu.
            .drag_over::<tab_menu_view::DraggedTab>(|style, _, _, _| {
                style.border_b_2().border_color(c(color::ACCENT))
            })
            .on_drop(
                cx.listener(move |ws, d: &tab_menu_view::DraggedTab, _, cx| {
                    if let Some(s) = ws.strip_ix(win) {
                        ws.drop_tab(d, ws.strip_range(s).end, cx);
                    }
                }),
            )
            .on_drop(cx.listener(|ws, d: &tab_groups_view::DraggedGroup, _, cx| {
                ws.drop_group(d, None, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|ws, ev: &MouseDownEvent, window, cx| {
                    ws.open_tab_menu(MenuTarget::Strip, ev.position, false, window, cx);
                }),
            )
            .child(
                div()
                    .relative() // for "New window" over it (tab_drag_out.rs)
                    .h(px(size::TAB_BAR))
                    .px(px(8.0))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(size::UI_SECONDARY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(tr!(ctx = "heading of the list of open tabs", "Tabs")),
                    )
                    .child(self.plus_buttons(cx))
                    .children(self.new_window_target(s, cx)),
            )
            .child(rows)
    }

    /// The active tab of strip `s` comes into sight in the list, after a change by the user.
    pub(super) fn reveal_in_tab_list(&self, s: usize) {
        let start = self.strip_start(s);
        let Some(l) = self.active_of(s).checked_sub(start) else {
            return;
        };
        if let Some(n) = (self.strip_items(s).iter()).position(|x| *x == Item::Tab(l)) {
            self.strips[s]
                .list_scroll
                .scroll_to_item(n, gpui::ScrollStrategy::Nearest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_limits_the_width_of_the_list() {
        assert_eq!(width_in(1600.0, None), DEFAULT);
        assert_eq!(width_in(1600.0, Some(300.0)), 300.0);
        assert_eq!(width_in(1600.0, Some(20.0)), MIN);
        assert_eq!(width_in(3000.0, Some(2000.0)), MAX);
        assert_eq!(width_in(600.0, Some(400.0)).round(), 210.0);
        assert_eq!(width_in(100.0, None), MIN);
    }
}
