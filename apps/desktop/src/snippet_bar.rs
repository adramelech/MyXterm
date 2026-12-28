//! The snippet bar (AUTO-001): a row above the status bar with a button for each snippet that was given one. It is off
//! until the user turns it on, because it takes a line from the terminals.
//!
//! A button does what a double-click in the Snippets panel does ([`Workspace::use_snippet`]): the text goes into the
//! terminal in front of its window and nowhere else, by the way of a paste, without Enter. So the paste card, PROD and
//! "Watch only" hold for it, and variables are asked for first. The bar has no texts of its own: which snippets have a
//! button is a list of their ids in the settings of this computer.

use super::*;
use crate::snippet_sheet::SnippetSheet;
use myxterm_l10n::tr;

pub(super) const SETTING: &str = "snippet_bar";
/// Most buttons. More would be slower to look through than the panel's filter.
pub(super) const MAX_BUTTONS: usize = 100;
const HEIGHT: f32 = 30.0;
/// "+" and "»".
const ICON_W: f32 = 30.0;
const GAP: f32 = 4.0;
const PAD: f32 = 4.0;
/// The padding inside a button, on each side, and the widest one.
const BUTTON_PAD: f32 = 8.0;
const BUTTON_MAX: f32 = 220.0;

pub(super) struct SnippetBar {
    pub on: bool,
    /// Ids of snippets, in the order they got their button.
    pub buttons: Vec<String>,
    /// The open menu of the buttons that didn't fit.
    menu: Option<More>,
}

/// The "»" menu.
struct More {
    /// Its first row, which gets the keyboard when the menu was opened with it.
    first: FocusHandle,
    /// As high as its window has room for: more rows are scrolled to.
    height: gpui::Pixels,
}

/// How many of the buttons with these widths are drawn in `room` px: all of them, or those that leave room for "»".
fn fit(widths: &[f32], room: f32) -> usize {
    let taken = |n: usize| widths[..n].iter().map(|w| w + GAP).sum::<f32>();
    let all = widths.len();
    if taken(all) <= room {
        return all;
    }
    let room = room - ICON_W - GAP;
    (0..all).rev().find(|n| taken(*n) <= room).unwrap_or(0)
}

/// Whether the administrator holds the setting.
fn locked() -> bool {
    let policy = settings_page::Policy::current();
    policy.lock_of(SETTING).is_some()
}

impl SnippetBar {
    pub fn new(settings: &crate::app_settings::Settings) -> SnippetBar {
        SnippetBar {
            on: settings.snippet_bar,
            buttons: settings.snippet_buttons.clone(),
            menu: None,
        }
    }

    /// How high the row is now: notifications sit above it.
    pub fn height(&self) -> f32 {
        if self.on { HEIGHT } else { 0.0 }
    }

    pub fn has(&self, id: &str) -> bool {
        self.buttons.iter().any(|b| b == id)
    }
}

impl Workspace {
    pub(super) fn toggle_snippet_bar(&mut self, cx: &mut Context<Self>) {
        if locked() {
            return;
        }
        self.snippet_bar.on = !self.snippet_bar.on;
        self.read_snippets_in_sight(cx);
        self.save_settings();
        cx.notify();
    }

    /// Gives snippet `id` a button, or takes it away. A new button shows the bar: ticked and nowhere to be seen, it would
    /// look broken.
    pub(super) fn set_snippet_button(&mut self, id: &str, on: bool) {
        if on == self.snippet_bar.has(id) {
            return;
        }
        if on {
            self.snippet_bar.buttons.push(id.to_owned());
            self.snippet_bar.on |= !locked();
        } else {
            self.snippet_bar.buttons.retain(|b| b != id);
        }
        self.save_settings();
    }

    /// "+": writes a new snippet that gets a button.
    fn new_snippet_button(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(why) = self.snippets() {
            return self.snippet_says(why, window, cx);
        }
        self.open_snippet_sheet(window, cx, |w, cx| {
            SnippetSheet::edit(None, "", "", true, w, cx)
        });
    }

    /// A button of the bar, or a row of its menu, for snippet `s`.
    fn snippet_button(
        &self,
        base: gpui::Stateful<gpui::Div>,
        s: &myxterm_snippets::Snippet,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (id, edit) = (s.id.clone(), s.id.clone());
        base.aria_label(format!("{}: {}", s.name, s.text)) // l10n: not-ui the user's own words
            .tooltip(crate::files_panel::tip(s.text.clone(), &[]))
            .cursor_pointer()
            .hover(|s| s.bg(c(color::HOVER)))
            .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                // A double-click is one press.
                if ev.click_count() < 2 {
                    ws.close_snippet_menu();
                    // One click, one host: never into the rest of a multi-input group.
                    ws.put_snippet(&id, true, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |ws, _, window, cx| {
                    ws.close_snippet_menu();
                    ws.edit_snippet(Some(&edit), "", window, cx);
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(s.name.clone()),
            )
            .children(
                (self.sync_mark(myxterm_sync::item::What::Snippet, &s.id)).map(sync_run::new_mark),
            )
    }

    fn close_snippet_menu(&mut self) {
        self.snippet_bar.menu = None;
        if (self.menu.as_ref()).is_some_and(|m| matches!(m.target, MenuTarget::SnippetButtons(_))) {
            self.menu = None;
        }
    }

    /// How wide the button of `s` is.
    fn snippet_button_w(&self, s: &myxterm_snippets::Snippet, window: &Window) -> f32 {
        let measure = |text: &str, size: f32| {
            let run = gpui::TextRun {
                len: text.len(),
                font: gpui::font(theme::UI_FONT),
                color: c(color::TEXT),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let text = gpui::SharedString::from(text.to_owned());
            // GPUI keeps the line from the frame before.
            let line = (window.text_system()).shape_line(text, px(size), &[run], None);
            f32::from(line.width).ceil() + 1.0
        };
        let mark = self.sync_mark(myxterm_sync::item::What::Snippet, &s.id);
        let mark = mark.map_or(0.0, |_| {
            measure(tr!(ctx = "sync mark", "New"), size::CAPTION) + GAP
        });
        (measure(&s.name, size::UI_SECONDARY) + mark + 2.0 * BUTTON_PAD).min(BUTTON_MAX)
    }

    /// The row, in every window that shows tabs. The buttons that don't fit are in the menu of its "»".
    pub(super) fn snippet_bar_row(
        &self,
        strip: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.snippet_bar.on {
            return None;
        }
        // One that was removed in another window, or on another computer, has no button any more.
        let all: Vec<&myxterm_snippets::Snippet> = (self.snippet_bar.buttons.iter())
            .filter_map(|id| self.snippet(id))
            .collect();
        let mut room = f32::from(window.viewport_size().width) - 2.0 * PAD - ICON_W - GAP;
        if strip == MAIN_STRIP && self.sidebar_open {
            room -= self.sidebar_w(window);
        }
        let widths: Vec<f32> = all
            .iter()
            .map(|s| self.snippet_button_w(s, window))
            .collect();
        let shown = fit(&widths, room);
        let button = |id: gpui::ElementId| {
            focusable_flat(div().id(id))
                .role(gpui::Role::Button)
                .flex_none()
                .h(px(24.0))
                .max_w(px(BUTTON_MAX))
                .px(px(BUTTON_PAD))
                .flex()
                .items_center()
                .gap(px(GAP))
                .rounded(px(size::R_MD))
                // The keyboard stays in the terminal.
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        };
        let buttons: Vec<gpui::AnyElement> = (all.iter().take(shown).zip(&widths).enumerate())
            .map(|(i, (s, w))| {
                let base = button(("snippet-button", i).into())
                    .w(px(*w))
                    .debug_selector(move || format!("snippet-button-{i}"));
                self.snippet_button(base, s, cx).into_any_element()
            })
            .collect();
        let icon_button = |id: &'static str, icon_name: &'static str, label: &'static str| {
            button(id.into())
                .debug_selector(move || id.into())
                .aria_label(label)
                .tooltip(crate::files_panel::tip(label, &[]))
                .w(px(ICON_W))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .child(icon(icon_name, 14.0, color::TEXT_SECONDARY))
        };
        let more = (shown < all.len()).then(|| {
            let hidden: Vec<String> = all[shown..].iter().map(|s| s.id.clone()).collect();
            icon_button("snippet-button-more", "chevron-right", tr!("More snippets")).on_click(
                cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                    ws.open_snippet_menu(hidden.clone(), ev, window, cx)
                }),
            )
        });
        let says = self.snippets_problem().or_else(|| {
            all.is_empty().then(|| {
                tr!("A button puts a snippet into the terminal in front. A right-click changes it.")
                    .to_owned()
            })
        });
        let add = icon_button(
            "snippet-button-new",
            "plus",
            tr!("New snippet with a button"),
        )
        .on_click(cx.listener(|ws, _, window, cx| ws.new_snippet_button(window, cx)));
        Some(
            div()
                .id("snippet-bar")
                .debug_selector(|| "snippet-bar".into())
                .role(gpui::Role::Toolbar)
                .aria_label(tr!(ctx = "snippets", "Snippet bar"))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .h(px(HEIGHT))
                .flex_none()
                .px(px(PAD))
                .flex()
                .items_center()
                .gap(px(GAP))
                .bg(c(color::APP))
                .border_t_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .child(add)
                .children(buttons)
                .children(more)
                .children(says.map(|t| {
                    div()
                        .id("snippet-bar-says")
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(c(color::TEXT_TERTIARY))
                        .tooltip(crate::files_panel::tip(t.clone(), &[]))
                        .child(t)
                }))
                .into_any_element(),
        )
    }

    pub(super) fn open_snippet_menu(
        &mut self,
        ids: Vec<String>,
        ev: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = cx.focus_handle().tab_stop(true);
        if matches!(ev, gpui::ClickEvent::Keyboard(_)) {
            window.focus(&first, cx);
        }
        // Above the bar.
        let bottom = window.viewport_size().height - px(size::STATUS_BAR + HEIGHT);
        self.snippet_bar.menu = Some(More {
            first,
            height: bottom - px(HEIGHT),
        });
        let win = self.strips[self.strip_in(window)].win;
        self.drop_floating_elsewhere(win, cx);
        self.menu = Some(ContextMenu {
            target: MenuTarget::SnippetButtons(ids),
            at: gpui::point(ev.position().x, bottom),
            armed: None,
            side: None,
            win,
        });
        cx.notify();
    }

    /// The rows of the "»" menu.
    pub(super) fn snippet_menu_rows(
        &self,
        ids: &[String],
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some(menu) = &self.snippet_bar.menu else {
            return gpui::Empty.into_any_element();
        };
        let snippets = ids.iter().filter_map(|id| self.snippet(id)).enumerate();
        let rows: Vec<_> = snippets
            .map(|(i, s)| {
                let base = focusable_flat(div().id(("snippet-more", i)))
                    .when(i == 0, |d| d.track_focus(&menu.first))
                    .debug_selector(move || format!("snippet-more-{i}"))
                    .role(gpui::Role::MenuItem)
                    .h(px(28.0))
                    .flex_none()
                    .px_2()
                    .mx_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(size::R_MD))
                    .text_size(px(size::UI_TEXT))
                    .text_color(c(color::TEXT));
                self.snippet_button(base, s, cx)
            })
            .collect();
        crate::page_scroll::block(
            "snippet-more-bar",
            div().max_h(menu.height).min_h_0().flex().flex_col(),
            div()
                .id("snippet-more-rows")
                .debug_selector(|| "snippet-more-rows".into())
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .children(rows),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_does_not_fit_leaves_room_for_its_menu() {
        let w = [96.0; 5];
        assert_eq!(fit(&[], 0.0), 0);
        assert_eq!(fit(&w, 500.0), 5, "all, and no menu");
        assert_eq!(fit(&w, 499.0), 4);
        assert_eq!(
            fit(&w, 400.0),
            3,
            "the fourth would cover the menu's button"
        );
        assert_eq!(fit(&w, 20.0), 0);
        for room in 0..600 {
            let room = room as f32;
            let n = fit(&w, room);
            let more = if n < 5 && room >= ICON_W + GAP {
                ICON_W + GAP
            } else {
                0.0
            };
            assert!(n as f32 * 100.0 + more <= room, "{room}: {n}");
        }
    }
}
