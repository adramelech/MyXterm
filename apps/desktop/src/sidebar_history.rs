//! The Commands panel under the session tree (issue #202, asked again on 2026-12-22): the commands run in the
//! terminal in front, newest first, with a filter. Off until View > Commands panel turns it on. A double-click (or
//! Enter in the filter) puts a command into that same terminal through its paste check, never with Enter, as the
//! Command history sheet does. The history itself is `cmd_history`: in memory only.

use super::*;
use crate::cmd_history::History;
use crate::text_input::InputEvent;
use gpui::{DragMoveEvent, UniformListScrollHandle, WeakEntity, uniform_list};
use myxterm_l10n::tr;
use std::sync::Arc;

const DEFAULT_H: f32 = 200.0;
/// The host monitor's figures need more, and the terminal's name above them has a line of its own.
const MONITOR_H: f32 = 324.0;
const MIN_H: f32 = 120.0;
/// The tree above keeps at least the rest of the window.
const MAX_SHARE: f32 = 0.6;
const LIST_ROW: f32 = 24.0;
/// The least width for the terminal's name and its PROD mark beside the names of the pages.
const OF_MIN_W: f32 = 96.0;

/// What the panel shows: the commands of the terminal in front, how its host is doing (MON-001), the snippets, or the
/// details of the session that is highlighted in the list.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Commands,
    Monitor,
    Snippets,
    /// The highlighted session (SESS-128, `session_details`).
    Details,
    /// The notes of the session in front and of its folders (AUTO-106, `runbook_panel`).
    Runbook,
}

impl Side {
    /// How the settings file names it; anything else is Commands.
    pub fn from_setting(s: &str) -> Side {
        match s {
            "monitor" => Side::Monitor,
            "snippets" => Side::Snippets,
            "details" => Side::Details,
            "runbook" => Side::Runbook,
            _ => Side::Commands,
        }
    }

    /// Empty for the default, which isn't written.
    pub fn setting(self) -> &'static str {
        match self {
            Side::Commands => "",
            Side::Monitor => "monitor",
            Side::Snippets => "snippets",
            Side::Details => "details",
            Side::Runbook => "runbook",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Side::Commands => tr!(ctx = "panel title", "Commands"),
            Side::Monitor => tr!(ctx = "panel title", "Monitor"),
            Side::Snippets => tr!(ctx = "panel title", "Snippets"),
            Side::Details => tr!(ctx = "panel title", "Details"),
            Side::Runbook => tr!(ctx = "panel title", "Runbook"),
        }
    }
}

/// The panel's height in a window `vh` px high for the height the user `set` (kept when the window is too low).
fn height_in(vh: f32, set: Option<f32>, side: Side) -> f32 {
    let default = match side {
        Side::Commands | Side::Snippets | Side::Details => DEFAULT_H,
        Side::Monitor | Side::Runbook => MONITOR_H,
    };
    set.unwrap_or(default)
        .clamp(MIN_H, (vh * MAX_SHARE).max(MIN_H))
}

/// What a drag of the panel's upper edge carries.
struct HistoryEdge;

struct NoPreview;

impl Render for NoPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

pub(super) struct HistoryPanel {
    pub on: bool,
    pub side: Side,
    /// The last one that was not the session's details: what "Commands, monitor, snippets" shows.
    tool: Side,
    pub height: Option<f32>,
    filter: Entity<TextInput>,
    /// The chosen command. The text, not a row: a new command moves the rows.
    selected: Option<String>,
    /// The terminal and command of the last single click: a double-click takes only that one, so rows that moved
    /// between the two clicks never insert another command or reach another terminal.
    pressed: Option<(gpui::EntityId, String)>,
    /// Why a command wasn't inserted.
    note: Option<&'static str>,
    scroll: UniformListScrollHandle,
    dragging: bool,
    _sub: gpui::Subscription,
}

impl HistoryPanel {
    pub fn new(
        on: bool,
        height: Option<u16>,
        side: Side,
        cx: &mut Context<Workspace>,
    ) -> HistoryPanel {
        let filter = cx.new(|cx| {
            TextInput::new(crate::cmd_history::filter_label(), "", cx)
                .first_line_paste()
                .max_len(256)
        });
        let sub = cx.subscribe(&filter, |ws: &mut Workspace, _, _: &InputEvent, cx| {
            ws.history.note = None;
            cx.notify();
        });
        HistoryPanel {
            on,
            side,
            tool: match side {
                Side::Details => Side::Commands,
                tool => tool,
            },
            height: height.map(f32::from),
            filter,
            selected: None,
            pressed: None,
            note: None,
            scroll: UniformListScrollHandle::new(),
            dragging: false,
            _sub: sub,
        }
    }
}

/// The terminal the panel belongs to: its view, and its session as the history knows it.
struct Front {
    view: Entity<TerminalView>,
    source: Arc<str>,
    label: Arc<str>,
    prod: bool,
}

impl Workspace {
    /// The pane with the keyboard in the main window's tab in front.
    fn history_front(&self, cx: &App) -> Option<Front> {
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(0)) else {
            return None;
        };
        let view = t.panes.get(t.focused)?.view.clone();
        let (source, _, prod) = self.history_source(&view, cx);
        // The identity strip's own text, as the monitor shows it: never a title that the host set.
        let label = view.read(cx).identity().default_title().into();
        Some(Front {
            view,
            source,
            label,
            prod,
        })
    }

    fn history_rows(&self, front: &Front, cx: &App) -> Vec<usize> {
        let filter = self.history.filter.read(cx).text();
        cx.try_global::<History>()
            .map(|h| h.matches(&filter, Some(&front.source)))
            .unwrap_or_default()
    }

    pub(super) fn toggle_history_panel(&mut self, cx: &mut Context<Self>) {
        self.toggle_side_panel(self.history.tool, cx);
    }

    pub(super) fn side_shown(&self, side: Side) -> bool {
        self.history.on && self.sidebar_open && self.history.side == side
    }

    /// Shows `side`, also when the sidebar was hidden.
    pub(super) fn show_side_panel(&mut self, side: Side, cx: &mut Context<Self>) {
        if !self.side_shown(side) {
            self.toggle_side_panel(side, cx);
        }
    }

    /// Shows `side`, or hides the panel when that is what it shows.
    pub(super) fn toggle_side_panel(&mut self, side: Side, cx: &mut Context<Self>) {
        // With the sidebar hidden the panel can't be seen: turning it on shows both.
        self.history.on = !self.side_shown(side);
        self.history.side = side;
        self.panel_closes(vec![strips::WinId::MAIN]);
        if side != Side::Details {
            self.history.tool = side;
        }
        if self.history.on {
            self.sidebar_open = true;
            if side == Side::Snippets {
                // An error is shown by the panel.
                let _ = self.snippets();
            }
            if side == Side::Runbook {
                let _ = self.runbooks();
            }
        }
        self.save_settings();
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn focus_history_filter(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.history.filter.focus_handle(cx), cx);
    }

    /// Puts `text` into the terminal it was chosen for, and the keyboard there.
    fn insert_from_history(
        &mut self,
        view: &WeakEntity<TerminalView>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = view.upgrade() else { return };
        self.history.note = view.update(cx, |v, cx| v.insert_command(text, cx)).err();
        if self.history.note.is_none() {
            window.focus(&view.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn history_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(front) = self.history_front(cx) else {
            return;
        };
        let rows = self.history_rows(&front, cx);
        let text = |i: usize, cx: &App| {
            let h = cx.try_global::<History>()?;
            Some(h.entries().get(*rows.get(i)?)?.text.clone())
        };
        let at = (0..rows.len()).find(|i| text(*i, cx) == self.history.selected);
        let last = rows.len().saturating_sub(1);
        let to = match ev.keystroke.key.as_str() {
            "escape" => {
                if self.history.filter.read(cx).text().is_empty() {
                    self.refocus_active(window, cx);
                } else {
                    self.history.filter.update(cx, |i, cx| i.set_text("", cx));
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
            "enter" => {
                if let Some(t) = text(at.unwrap_or(0), cx).filter(|_| !ev.is_held) {
                    self.insert_from_history(&front.view.downgrade(), &t, window, cx);
                }
                cx.stop_propagation();
                return;
            }
            "down" => at.map_or(0, |i| (i + 1).min(last)),
            "up" => at.map_or(0, |i| i.saturating_sub(1)),
            "pagedown" => at.map_or(0, |i| (i + 5).min(last)),
            "pageup" => at.map_or(0, |i| i.saturating_sub(5)),
            _ => return,
        };
        self.history.selected = text(to, cx);
        self.history
            .scroll
            .scroll_to_item(to, gpui::ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }

    /// Follows a drag of the panel's upper edge over `d`, the sidebar.
    pub(super) fn history_drag_area(&self, d: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        if !self.history.on {
            return d;
        }
        d.on_drag_move(
            cx.listener(|ws, ev: &DragMoveEvent<HistoryEdge>, window, cx| {
                ws.history.dragging = true;
                let vh = f32::from(window.viewport_size().height);
                let h = f32::from(ev.bounds.bottom() - ev.event.position.y);
                let h = Some(height_in(vh, Some(h), ws.history.side).round());
                if ws.history.height != h {
                    ws.history.height = h;
                    cx.notify();
                }
            }),
        )
        .capture_any_mouse_up(cx.listener(|ws, _: &gpui::MouseUpEvent, _, _| {
            ws.settle_history_drag();
        }))
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|ws, _: &gpui::MouseUpEvent, _, _| ws.settle_history_drag()),
        )
    }

    fn settle_history_drag(&mut self) {
        if std::mem::take(&mut self.history.dragging) {
            self.save_settings();
        }
    }

    pub(super) fn history_panel(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !self.history.on {
            return None;
        }
        let side = self.history.side;
        let (label, prod, body) = match side {
            Side::Commands => self.commands_body(cx),
            Side::Monitor => {
                let (label, prod, body) = self.monitor_body(cx);
                (label, prod, vec![body])
            }
            Side::Snippets => self.snippets_body(cx),
            Side::Details => (String::new(), false, vec![self.details_body(cx)]),
            Side::Runbook => self.runbook_body(window, cx),
        };
        let edge = div()
            .id("side-history-edge")
            .debug_selector(|| "side-history-edge".into())
            .absolute()
            .top(px(-3.0))
            .left_0()
            .right_0()
            .h(px(6.0))
            .occlude()
            .cursor(gpui::CursorStyle::ResizeUpDown)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|ws, ev: &MouseDownEvent, _, cx| {
                    if ev.click_count == 2 {
                        ws.history.height = None;
                        ws.save_settings();
                        cx.notify();
                    }
                }),
            )
            .on_drag(HistoryEdge, |_, _, _, cx| cx.new(|_| NoPreview))
            .tooltip(crate::files_panel::tip(
                tr!("Drag to resize \u{b7} double-click for the default height"),
                &[],
            ));
        Some(
            div()
                .id("side-history")
                .debug_selector(|| "side-history".into())
                .role(gpui::Role::Group)
                .aria_label(side.title())
                .when(side == Side::Commands, |d| {
                    d.capture_key_down(cx.listener(Self::history_key))
                })
                .when(side == Side::Snippets, |d| {
                    d.capture_key_down(cx.listener(Self::snippets_key))
                })
                .relative()
                .flex_none()
                .h(px(height_in(
                    f32::from(window.viewport_size().height),
                    self.history.height,
                    self.history.side,
                )))
                .px_2()
                .pt_2()
                .pb_1()
                .flex()
                .flex_col()
                .gap_1()
                .border_t_1()
                .border_color(c(color::SEPARATOR))
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_start()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .child(self.side_switch(cx))
                                // In a narrow sidebar it goes below the names of the pages.
                                .when(!label.is_empty() || prod, |d| {
                                    d.child(
                                        div()
                                            .debug_selector(|| "side-history-of".into())
                                            .flex_1()
                                            .min_w(px(OF_MIN_W))
                                            .px_1()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_ellipsis()
                                                    .text_size(px(size::UI_SECONDARY))
                                                    .text_color(c(color::TEXT_TERTIARY))
                                                    .child(label),
                                            )
                                            .when(prod, |d| {
                                                d.child(plate("PROD".into(), color::PROD, true))
                                            }),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .id("side-history-close")
                                .debug_selector(|| "side-history-close".into())
                                .size(px(20.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(size::R_SM))
                                .cursor_pointer()
                                .hover(|s| s.bg(c(color::HOVER)))
                                .tooltip(crate::files_panel::tip(tr!("Hide this panel"), &[]))
                                .on_click(cx.listener(|ws, _, _, cx| {
                                    ws.toggle_side_panel(ws.history.side, cx)
                                }))
                                .child(icon("close", 12.0, color::TEXT_TERTIARY)),
                        ),
                )
                .children(body)
                .child(edge),
        )
    }

    /// The name of the terminal in front, whether it is a PROD one, and its commands.
    fn commands_body(&self, cx: &mut Context<Self>) -> (String, bool, Vec<gpui::AnyElement>) {
        let front = self.history_front(cx);
        let rows = front
            .as_ref()
            .map(|f| self.history_rows(f, cx))
            .unwrap_or_default();
        let paused = cx.try_global::<History>().is_some_and(|h| h.paused);
        let filtered = !self.history.filter.read(cx).text().is_empty();
        let list: gpui::AnyElement = match &front {
            Some(f) if !rows.is_empty() => {
                let view = f.view.downgrade();
                crate::page_scroll::tracked_rows("side-history-list-bar", div().flex_1().min_h_0().flex().flex_col(), &self.history.scroll, uniform_list(
                    "side-history-list",
                    rows.len(),
                    cx.processor(move |ws, range: std::ops::Range<usize>, window, cx| {
                        let typing = (ws.history.filter.focus_handle(cx)).is_focused(window);
                        ws.history_list_rows(&rows, range, typing, &view, cx)
                    }),
                )
                .track_scroll(&self.history.scroll)
                .flex_1()
                .min_h_0()).into_any_element()
            }
            f => div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .px_1()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_TERTIARY))
                .child(if f.is_none() {
                    tr!("Switch to a terminal tab to see its commands.")
                } else if filtered {
                    tr!("No command matches.")
                } else {
                    tr!("No commands yet. Commands you type and run in a terminal appear here (not what you type at a password prompt).")
                })
                .into_any_element(),
        };
        let note = self
            .history
            .note
            .or(paused.then(|| tr!("Recording is paused (Tools > Command history).")))
            .map(|t| {
                div()
                    .id("side-history-note")
                    .role(gpui::Role::Status)
                    .flex_none()
                    .px_1()
                    .text_size(px(size::CAPTION))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(t)
                    .into_any_element()
            });
        let mut body = vec![self.history.filter.clone().into_any_element(), list];
        body.extend(note);
        if let Some(text) = self.history.selected.clone() {
            body.push(
                div()
                    .flex_none()
                    .flex()
                    .child(
                        Self::button_kind(
                            "side-history-keep",
                            "",
                            tr!("Save as snippet\u{2026}"),
                            ButtonKind::Ghost,
                        )
                        .h(px(24.0))
                        .px_1()
                        .debug_selector(|| "side-history-keep".into())
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            ws.edit_snippet(None, &text, window, cx)
                        })),
                    )
                    .into_any_element(),
            );
        }
        let (label, prod) = front.map_or((String::new(), false), |f| (f.label.to_string(), f.prod));
        (label, prod, body)
    }

    /// "Commands | Monitor | Snippets | Details": what the panel shows. In two lines where one is too short.
    fn side_switch(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let item = |side: Side, id: &'static str, cx: &mut Context<Self>| {
            let on = self.history.side == side;
            let text = side.title();
            focusable_flat(div().id(id))
                .debug_selector(move || id.into())
                .role(gpui::Role::Tab)
                .aria_label(text)
                .aria_selected(on)
                .px(px(2.0))
                // Only a name that is longer than the whole line is shortened.
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(if on {
                    color::TEXT
                } else {
                    color::TEXT_TERTIARY
                }))
                // Not by colour alone.
                .border_b_2()
                .border_color(if on {
                    c(color::ACCENT)
                } else {
                    gpui::transparent_black()
                })
                .when(!on, |d| d.hover(|s| s.text_color(c(color::TEXT))))
                .child(text)
                .on_click(cx.listener(move |ws, _, _, cx| {
                    if ws.history.side != side {
                        ws.toggle_side_panel(side, cx);
                    }
                }))
        };
        div()
            .id("side-switch")
            .role(gpui::Role::TabList)
            .min_w_0()
            .flex()
            .flex_wrap()
            .text_size(px(size::UI_SECONDARY))
            .child(item(Side::Commands, "side-commands", cx))
            .child(item(Side::Monitor, "side-monitor", cx))
            .child(item(Side::Snippets, "side-snippets", cx))
            .child(item(Side::Runbook, "side-runbook", cx))
            .child(item(Side::Details, "side-details", cx))
    }

    fn history_list_rows(
        &self,
        rows: &[usize],
        range: std::ops::Range<usize>,
        typing: bool,
        view: &WeakEntity<TerminalView>,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        // Enter in the filter takes the first row when none is chosen: that row is marked.
        let first = typing && {
            let all = cx.try_global::<History>().map(|h| h.entries());
            let chosen = self.history.selected.as_deref();
            !(rows.iter()).any(|&i| {
                chosen.is_some() && all.and_then(|e| e.get(i)).map(|e| e.text.as_str()) == chosen
            })
        };
        range
            .filter_map(|row| {
                let i = *rows.get(row)?;
                let text = cx.try_global::<History>()?.entries().get(i)?.text.clone();
                let selected =
                    self.history.selected.as_deref() == Some(text.as_str()) || (first && row == 0);
                let (view, shown) = (view.clone(), text.clone());
                Some(
                    div()
                        .id(("side-history-row", row))
                        .debug_selector(move || format!("side-history-row-{row}"))
                        .role(gpui::Role::ListItem)
                        .aria_label(shown.clone())
                        .h(px(LIST_ROW))
                        .px_1()
                        .flex()
                        .items_center()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(c(color::SELECTED)))
                        .when(!selected, |d| d.hover(|s| s.bg(c(color::HOVER))))
                        .tooltip(crate::files_panel::tip(shown.clone(), &[]))
                        .child(
                            div()
                                .w_full()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font(theme::mono_font())
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT))
                                .child(shown),
                        )
                        .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                            let this = (view.entity_id(), text.clone());
                            ws.history.selected = Some(text.clone());
                            ws.history.note = None;
                            if ev.click_count() >= 2 {
                                if ws.history.pressed.take().as_ref() == Some(&this) {
                                    ws.insert_from_history(&view, &text, window, cx);
                                }
                            } else {
                                ws.history.pressed = Some(this);
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::hosts_ui_tests::{in_profile_with, open};
    use super::super::sidebar_monitor::tests::tab;
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    #[test]
    fn the_height_stays_usable_and_leaves_the_tree_room() {
        assert_eq!(height_in(900.0, None, Side::Commands), 200.0);
        assert_eq!(height_in(900.0, Some(40.0), Side::Commands), 120.0);
        assert_eq!(height_in(900.0, Some(800.0), Side::Commands), 540.0);
        assert_eq!(height_in(150.0, Some(800.0), Side::Commands), 120.0);
    }

    /// How wide a page's name is when nothing of it is cut.
    fn written(name: &'static str, window: &Window) -> gpui::Pixels {
        let run = gpui::TextRun {
            len: name.len(),
            font: gpui::Font {
                weight: FontWeight::SEMIBOLD,
                ..gpui::font(theme::UI_FONT)
            },
            color: c(color::TEXT),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let size = px(size::UI_SECONDARY);
        (window.text_system())
            .shape_line(name.into(), size, &[run], None)
            .width()
    }

    #[test]
    fn the_names_of_all_pages_fit_in_the_sidebar() {
        for lang in ["en", "de", "es", "fr", "pt-BR", "ru", "uk", "zh-CN"] {
            in_profile_with(
                "workspace::sidebar_history::tests::names_child",
                &[("MYXTERM_LANG", lang)],
            );
        }
    }

    /// At the sidebar's usual width no name of a page is cut, and none lies over the button that hides the panel or over
    /// the terminal's name. In a wide sidebar all of it is one line.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by the_names_of_all_pages_fit_in_the_sidebar"]
    fn names_child(cx: &mut TestAppContext) {
        let lang = std::env::var("MYXTERM_LANG").expect("which language");
        crate::lang::install_at_start();
        let (ws, cx) = open(cx, 1);
        cx.simulate_resize(gpui::size(px(1600.0), px(900.0)));
        let (_, _host) = tab(&ws, "a-host-with-a-rather-long-name", Some("prod"), cx);
        ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Commands, cx));
        for width in [None, Some(600.0)] {
            ws.update(cx, |ws, cx| {
                ws.set_side_width(side_handle::Panel::Sessions, width, cx)
            });
            cx.run_until_parked();
            let at = |what: &'static str, cx: &mut VisualTestContext| {
                cx.debug_bounds(what)
                    .unwrap_or_else(|| panic!("{lang}: {what}"))
            };
            let (panel, close) = (at("side-history", cx), at("side-history-close", cx));
            let of = at("side-history-of", cx);
            assert!(close.right() <= panel.right() && of.right() <= close.left());
            for (side, name) in [
                (Side::Commands, "side-commands"),
                (Side::Monitor, "side-monitor"),
                (Side::Snippets, "side-snippets"),
                (Side::Runbook, "side-runbook"),
                (Side::Details, "side-details"),
            ] {
                let b = at(name, cx);
                let text = cx.update(|window, _| written(side.title(), window));
                assert!(
                    b.size.width >= text,
                    "{lang}: {name} is cut: {b:?}, {text:?}"
                );
                assert!(b.left() >= panel.left() && b.right() <= close.left());
                let beside = b.right() <= of.left() && b.top() < of.bottom();
                let clear = beside || (width.is_none() && b.bottom() <= of.top());
                assert!(
                    clear,
                    "{lang}: {name} at {b:?}, the terminal's name at {of:?}"
                );
            }
        }
    }
}
