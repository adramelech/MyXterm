//! A popover list to pick one of many (TERM-126, review M2): a search field over a virtualized list, used by Settings →
//! Terminal for the font and the colour scheme. Keyboard first: the search field has focus; ↑ ↓ Page Up/Down move
//! the highlight without leaving it (Home and End too while the field is empty), Enter picks, Esc or Tab closes
//! without a change, and a click outside is Esc. Picking only reports; the owner applies it (on commit, never on
//! highlight, so arrowing through fonts doesn't resize every pane per key).

use crate::assets::icon;
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, c, color, lit, size};
use crate::workspace::{ButtonKind, Workspace};
use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle,
    Window, div, px, uniform_list,
};
use myxterm_l10n::tr;
use std::rc::Rc;

const DELETE: &[&str] = &["Del"]; // l10n: not-ui key caps
/// Rows shown at once before the list scrolls.
pub const VISIBLE_ROWS: usize = 8;
const ROW_H: f32 = 30.0;
/// The popover's width: at least the control it opens from (Fable: max(control, 280 px)).
pub const WIDTH: f32 = 320.0;

/// A colour-scheme row's sample: background, foreground and eight ANSI colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Swatch {
    pub bg: u32,
    pub fg: u32,
    pub colours: [u32; 8],
}

#[derive(Debug, Clone)]
pub struct PickItem {
    /// What [`PickerEvent::Picked`] reports.
    pub id: SharedString,
    pub label: SharedString,
    pub detail: Option<SharedString>,
    pub swatch: Option<Swatch>,
    /// Shown in the preview line while this row is highlighted (fonts).
    pub font: Option<gpui::Font>,
    /// A glyph before the label (session and folder icons, issue #343).
    pub icon: Option<crate::session_icons::Glyph>,
    /// More words the search finds this row by, never shown (English names, short forms).
    pub words: Option<SharedString>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerEvent {
    Picked(SharedString),
    /// The user wants this row gone and was asked. The list stays open.
    Remove(SharedString),
    Dismissed,
}

/// Rows that can be taken away, by a button or with Delete.
pub struct Removes {
    /// Whether it is one, by its id.
    pub can: fn(&str) -> bool,
    pub ask: AskRemove,
}

struct Asked {
    /// The row's id.
    id: SharedString,
    text: SharedString,
    /// The button that Enter presses is "Remove". It is "Cancel" at first.
    remove: bool,
}

/// What is asked before the row with this id goes.
pub type AskRemove = Rc<dyn Fn(&str, &App) -> SharedString>;

pub struct ListPicker {
    /// "Terminal font", "Colour scheme": the list's name.
    name: &'static str,
    /// The name is drawn above the list: a picker that doesn't hang under the button it belongs to.
    titled: bool,
    search: Option<Entity<TextInput>>,
    items: Vec<PickItem>,
    /// Indexes into `items` that match the search, in order.
    shown: Vec<usize>,
    /// Position in `shown`.
    highlight: Option<usize>,
    selected: SharedString,
    /// Above the list while something is still loading ("Looking for fixed-width fonts…").
    status: Option<SharedString>,
    /// Shown when the list has only what was there before loading (e.g. no other fonts found).
    only_note: Option<SharedString>,
    footer: Option<SharedString>,
    removes: Option<Removes>,
    /// The question before a row goes, which is drawn in place of the list.
    asked: Option<Asked>,
    scroll: UniformListScrollHandle,
    width: f32,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<PickerEvent> for ListPicker {}

impl Focusable for ListPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.search {
            Some(s) => s.focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

/// Indexes of the items whose label, detail or search words hold every word of `query` (case ignored).
pub fn filter(items: &[PickItem], query: &str) -> Vec<usize> {
    let q = query.trim().to_lowercase();
    items
        .iter()
        .enumerate()
        .filter(|(_, it)| {
            let hay = format!(
                "{} {} {}",
                it.label,
                it.detail.as_deref().unwrap_or_default(),
                it.words.as_deref().unwrap_or_default()
            )
            .to_lowercase();
            q.split_whitespace().all(|w| hay.contains(w))
        })
        .map(|(i, _)| i)
        .collect()
}

/// The highlight after a key: `None` for keys the list doesn't take. `len` rows, `at` the current one.
pub fn moved(key: &str, at: Option<usize>, len: usize, query_empty: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    let at = at.unwrap_or(0);
    Some(match key {
        "down" => (at + 1).min(last),
        "up" => at.saturating_sub(1),
        "pagedown" => (at + VISIBLE_ROWS).min(last),
        "pageup" => at.saturating_sub(VISIBLE_ROWS),
        "home" if query_empty => 0,
        "end" if query_empty => last,
        _ => return None,
    })
}

impl ListPicker {
    pub fn new(
        name: &'static str,
        items: Vec<PickItem>,
        selected: SharedString,
        searchable: bool,
        cx: &mut Context<Self>,
    ) -> ListPicker {
        let mut subs = Vec::new();
        let search = searchable.then(|| {
            let input = cx.new(|cx| {
                TextInput::new(tr!(ctx = "search field", "Search"), "", cx)
                    .first_line_paste()
                    .max_len(80)
            });
            subs.push(
                cx.subscribe(&input, |p: &mut ListPicker, _, _: &InputEvent, cx| {
                    p.refilter(cx);
                }),
            );
            input
        });
        let mut p = ListPicker {
            name,
            titled: false,
            search,
            items,
            shown: Vec::new(),
            highlight: None,
            selected,
            status: None,
            only_note: None,
            footer: None,
            removes: None,
            asked: None,
            scroll: UniformListScrollHandle::new(),
            width: WIDTH,
            focus: cx.focus_handle(),
            _subs: subs,
        };
        p.refilter(cx);
        p
    }

    #[cfg(test)]
    pub(crate) fn name(&self) -> &'static str {
        self.name
    }

    /// Draws the list's name above it.
    pub fn titled(mut self) -> ListPicker {
        self.titled = true;
        self
    }

    fn query(&self, cx: &App) -> String {
        self.search
            .as_ref()
            .map(|s| s.read(cx).text())
            .unwrap_or_default()
    }

    /// Replaces the rows (a scan finished), keeping the search and, when it is still listed, the highlighted row.
    pub fn set_items(&mut self, items: Vec<PickItem>, cx: &mut Context<Self>) {
        let keep = self
            .highlight
            .and_then(|h| self.shown.get(h))
            .and_then(|&i| self.items.get(i))
            .map(|it| it.id.clone());
        self.items = items;
        self.refilter(cx);
        if let Some(id) = keep
            && let Some(pos) = self.shown.iter().position(|&i| self.items[i].id == id)
        {
            self.highlight = Some(pos);
        }
        cx.notify();
    }

    /// Wider than [`WIDTH`], for long rows.
    pub fn wide(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    /// Whether the keyboard is in the list (a click elsewhere has taken it by the time the list closes).
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    pub fn set_status(&mut self, status: Option<SharedString>, cx: &mut Context<Self>) {
        self.status = status;
        cx.notify();
    }

    pub fn set_only_note(&mut self, note: Option<SharedString>, cx: &mut Context<Self>) {
        self.only_note = note;
        cx.notify();
    }

    pub fn set_footer(&mut self, footer: Option<SharedString>) {
        self.footer = footer;
    }

    pub fn set_removes(&mut self, removes: Removes) {
        self.removes = Some(removes);
    }

    #[cfg(test)]
    pub(crate) fn asked(&self) -> Option<&str> {
        self.asked.as_ref().map(|a| a.text.as_ref())
    }

    /// Asks before the row `id` goes. Whether it is one that can.
    fn ask_remove(&mut self, id: SharedString, cx: &mut Context<Self>) -> bool {
        let Some(r) = self.removes.as_ref().filter(|r| (r.can)(&id)) else {
            return false;
        };
        let text = (r.ask)(&id, cx);
        self.status = None;
        // The row in question is where the keyboard is, also when the button asked.
        let at = self.shown.iter().position(|&i| self.items[i].id == id);
        self.highlight = at.or(self.highlight);
        self.asked = Some(Asked {
            id,
            text,
            remove: false,
        });
        cx.notify();
        true
    }

    fn confirm_remove(&mut self, cx: &mut Context<Self>) {
        if let Some(asked) = self.asked.take() {
            cx.emit(PickerEvent::Remove(asked.id));
            cx.notify();
        }
    }

    /// Takes a row out of the open list, which keeps its search and its place.
    pub fn drop_row(&mut self, id: &str, cx: &mut Context<Self>) {
        let at = self.highlight;
        self.items.retain(|it| it.id != id);
        self.refilter(cx);
        if let (Some(at), Some(last)) = (at, self.shown.len().checked_sub(1)) {
            self.highlight = Some(at.min(last));
            self.scroll
                .scroll_to_item(at.min(last), ScrollStrategy::Nearest);
        }
    }

    /// Delete with nothing in the search field is for the highlighted row. It only asks and never answers: held down, it
    /// repeats.
    fn delete_key(
        &mut self,
        _: &crate::text_input::Delete,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.query(cx).is_empty() {
            return;
        }
        let row = self.highlighted().map(|it| it.id.clone());
        if self.asked.is_some() || row.is_some_and(|id| self.ask_remove(id, cx)) {
            cx.stop_propagation();
        }
    }

    /// Tab and the arrow keys go to the question's other button. Whether there is a question.
    fn other_button(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(asked) = &mut self.asked else {
            return false;
        };
        asked.remove = !asked.remove;
        cx.notify();
        true
    }

    /// Left and Right belong to the search field, which has the keyboard.
    fn side_key<A: 'static>(&mut self, _: &A, _: &mut Window, cx: &mut Context<Self>) {
        if self.other_button(cx) {
            cx.stop_propagation();
        }
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        self.asked = None;
        let q = self.query(cx);
        self.shown = filter(&self.items, &q);
        // The chosen row while nothing is typed; the first match while searching.
        self.highlight = if q.trim().is_empty() {
            self.shown
                .iter()
                .position(|&i| self.items[i].id == self.selected)
                .or((!self.shown.is_empty()).then_some(0))
        } else {
            (!self.shown.is_empty()).then_some(0)
        };
        if let Some(h) = self.highlight {
            self.scroll.scroll_to_item(h, ScrollStrategy::Center);
        }
        cx.notify();
    }

    /// The highlighted row's id (tests and the owner's preview).
    pub fn highlighted(&self) -> Option<&PickItem> {
        self.highlight
            .and_then(|h| self.shown.get(h))
            .and_then(|&i| self.items.get(i))
    }

    fn pick(&mut self, at: usize, cx: &mut Context<Self>) {
        if let Some(&i) = self.shown.get(at) {
            let id = self.items[i].id.clone();
            cx.emit(PickerEvent::Picked(id));
        }
    }

    fn key_down(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let m = &ev.keystroke.modifiers;
        if m.control || m.alt || m.platform {
            return;
        }
        match key {
            // Back to the list.
            "escape" if self.asked.is_some() => self.asked = None,
            "enter" if self.asked.as_ref().is_some_and(|a| a.remove) => self.confirm_remove(cx),
            "enter" if self.asked.is_some() => self.asked = None,
            "tab" | "up" | "down" | "left" | "right" if self.other_button(cx) => {}
            "escape" | "tab" => cx.emit(PickerEvent::Dismissed),
            "enter" => {
                if let Some(h) = self.highlight {
                    self.pick(h, cx);
                }
            }
            _ => {
                let empty = self.query(cx).trim().is_empty();
                match moved(key, self.highlight, self.shown.len(), empty) {
                    Some(h) => {
                        self.asked = None;
                        self.highlight = Some(h);
                        self.scroll.scroll_to_item(h, ScrollStrategy::Nearest);
                    }
                    None => return,
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The button at the end of a row that can go.
    fn remove_button(&self, id: SharedString, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let name = SharedString::from(format!("pick-remove-{id}"));
        let selector = name.clone();
        div()
            .id(name)
            .debug_selector(move || selector.to_string())
            .role(gpui::Role::Button)
            .aria_label(tr!("Remove from the list"))
            .flex_none()
            .size(px(20.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(size::R_SM))
            .hover(|s| s.bg(c(color::SURFACE)))
            .tooltip(crate::files_panel::tip(tr!("Remove from the list"), DELETE))
            // The keyboard stays in the search field.
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.prevent_default()
            })
            .on_click(cx.listener(move |p, _, _, cx| {
                cx.stop_propagation();
                p.ask_remove(id.clone(), cx);
            }))
            .child(icon("close", 12.0, color::TEXT_TERTIARY))
    }

    /// The question in place of the list and as high, so that nothing else moves under the pointer.
    fn question(&self, asked: &Asked, h: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let button = |id: &'static str, label: &'static str, kind, chosen: bool| {
            Workspace::button_kind(id, "", label, kind)
                .debug_selector(move || id.into())
                .when(chosen, |mut d| {
                    let ring = theme::focus_ring_for(&mut d);
                    d.shadow(ring)
                })
        };
        div()
            .debug_selector(|| "pick-remove-ask".into())
            // The keyboard stays in the search field.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .min_h(px(h))
            .px(px(8.0))
            .py(px(6.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .id("pick-remove-text")
                    .role(gpui::Role::Alert)
                    .text_color(c(color::TEXT))
                    .child(asked.text.clone()),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        button(
                            "pick-remove-no",
                            tr!(button, ctx = "icon list", "Cancel"),
                            ButtonKind::Secondary,
                            !asked.remove,
                        )
                        .on_click(cx.listener(|p, _, _, cx| {
                            p.asked = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        button(
                            "pick-remove-yes",
                            tr!(button, ctx = "icon list", "Remove"),
                            ButtonKind::Danger,
                            asked.remove,
                        )
                        .on_click(cx.listener(
                            |p, ev: &gpui::ClickEvent, _, cx| {
                                // The second click of a double click hasn't read it.
                                if ev.click_count() < 2 {
                                    p.confirm_remove(cx)
                                }
                            },
                        )),
                    ),
            )
    }

    fn rows(&self, range: std::ops::Range<usize>, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let tints = theme::tints();
        range
            .filter_map(|pos| {
                let &i = self.shown.get(pos)?;
                let it = &self.items[i];
                let lit_row = self.highlight == Some(pos);
                let chosen = it.id == self.selected;
                let swatch = it.swatch.map(|s| {
                    let mut strip = div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(1.0))
                        .p(px(2.0))
                        .rounded(px(size::R_SM))
                        .bg(lit(s.bg))
                        // A light swatch stays visible on a light popover (and a dark one on a dark popover).
                        .border_1()
                        .border_color(c(color::SEPARATOR_STRONG))
                        .child(
                            div()
                                .px(px(3.0))
                                .text_size(px(size::CAPTION))
                                .text_color(lit(s.fg))
                                .child("Aa"),
                        );
                    for col in s.colours {
                        strip = strip.child(div().size(px(8.0)).rounded(px(2.0)).bg(lit(col)));
                    }
                    strip
                });
                Some(
                    div()
                        .id(("pick-row", pos))
                        .w_full()
                        .h(px(ROW_H))
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .rounded(px(size::R_MD))
                        .cursor_pointer()
                        .when(lit_row && tints, |d| d.bg(c(color::SELECTED)))
                        // High contrast has no tinted fills: the highlight is an outline in the focus colour.
                        .when(lit_row && !tints, |d| {
                            d.border_2().border_color(c(color::ACCENT))
                        })
                        .when(!lit_row, |d| d.hover(|s| s.bg(c(color::HOVER))))
                        // The keyboard stays in the search field.
                        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                            window.prevent_default()
                        })
                        .on_click(cx.listener(move |p, ev: &gpui::ClickEvent, _, cx| {
                            // The list is back under the second click of a double click on "Remove".
                            if ev.click_count() < 2 {
                                p.pick(pos, cx)
                            }
                        }))
                        .child(
                            div()
                                .w(px(14.0))
                                .flex_none()
                                .when(chosen, |d| d.child(icon("check", 14.0, color::ACCENT))),
                        )
                        .children(swatch)
                        .when_some(it.icon, |d, glyph| {
                            d.child(glyph.draw(16.0, color::TEXT_SECONDARY))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_color(c(color::TEXT))
                                .when(chosen, |d| d.font_weight(FontWeight::MEDIUM))
                                .child(it.label.clone()),
                        )
                        .when_some(it.detail.clone(), |d, detail| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_size(px(size::CAPTION))
                                    .text_color(c(color::TEXT_SECONDARY))
                                    .child(detail),
                            )
                        })
                        .when(
                            self.removes.as_ref().is_some_and(|r| (r.can)(&it.id)),
                            |d| d.child(self.remove_button(it.id.clone(), cx)),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }
}

/// The line drawn in a highlighted font: letters that are easy to confuse and the box drawing terminals use.
pub const PREVIEW: &str = "0O 1lI {}[] ─┼─ The quick brown fox";

impl Render for ListPicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let n = self.shown.len();
        let query = self.query(cx);
        let preview = self.highlighted().and_then(|it| it.font.clone());
        let list_h = ROW_H * n.clamp(1, VISIBLE_ROWS) as f32;
        let asked = self
            .asked
            .as_ref()
            .map(|a| self.question(a, list_h, cx).into_any_element());
        let empty = if n == 0 {
            Some(tr!(
                "Nothing matches \u{201c}{query}\u{201d}.",
                query = query.trim()
            ))
        } else {
            None
        };
        div()
            .id("list-picker")
            .track_focus(&self.focus)
            .key_context("ListPicker")
            .role(gpui::Role::Dialog)
            .aria_label(self.name)
            .on_key_down(cx.listener(Self::key_down))
            .capture_action(cx.listener(Self::delete_key))
            .capture_action(cx.listener(Self::side_key::<crate::text_input::Left>))
            .capture_action(cx.listener(Self::side_key::<crate::text_input::Right>))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(PickerEvent::Dismissed)))
            .occlude()
            .w(px(self.width))
            .max_w(px(self.width))
            .p(px(6.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .rounded(px(size::R_LG))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(2))
            .text_size(px(size::UI_TEXT))
            .when(self.titled, |d| {
                d.child(
                    div()
                        .debug_selector(|| "list-picker-title".into())
                        .px(px(8.0))
                        .text_size(px(size::UI_SECONDARY))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(self.name),
                )
            })
            .children(self.search.clone())
            .when_some(self.status.clone(), |d, s| {
                d.child(
                    div()
                        .px(px(8.0))
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(s),
                )
            })
            .when_some(empty, |d, e| {
                d.child(
                    div()
                        .px(px(8.0))
                        .py(px(6.0))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(e),
                )
            })
            .when(n > 0 && asked.is_none(), |d| {
                d.child(crate::page_scroll::tracked_rows(
                    "pick-list-bar",
                    div().w_full().min_h_0().flex().flex_col(),
                    &self.scroll,
                    uniform_list(
                        "pick-list",
                        n,
                        cx.processor(|p, range: std::ops::Range<usize>, _window, cx| {
                            p.rows(range, cx)
                        }),
                    )
                    .track_scroll(&self.scroll)
                    .w_full()
                    .h(px(list_h))
                    .when(n > VISIBLE_ROWS, |d| d.pr(px(crate::page_scroll::ROOM))),
                ))
            })
            .children(asked)
            .when_some(self.only_note.clone(), |d, s| {
                d.child(
                    div()
                        .px(px(8.0))
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(s),
                )
            })
            .when_some(preview, |d, font| {
                d.child(
                    div()
                        .mx(px(2.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(size::R_MD))
                        .bg(c(color::APP))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .font(font)
                        .text_size(px(size::TERMINAL_FONT))
                        .text_color(c(color::TEXT))
                        .child(PREVIEW),
                )
            })
            .when_some(self.footer.clone(), |d, s| {
                d.child(
                    div()
                        .px(px(8.0))
                        .text_size(px(size::CAPTION))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(s),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, label: &str, detail: Option<&str>) -> PickItem {
        PickItem {
            id: id.to_string().into(),
            label: label.to_string().into(),
            detail: detail.map(|d| d.to_string().into()),
            swatch: None,
            font: None,
            icon: None,
            words: None,
        }
    }

    #[test]
    fn search_matches_every_word_in_label_or_detail() {
        let items = [
            item("", "JetBrains Mono", Some("Bundled, default")),
            item("Consolas", "Consolas", Some("Suggested on Windows")),
            item("Courier New", "Courier New", None),
        ];
        assert_eq!(filter(&items, ""), [0, 1, 2]);
        assert_eq!(filter(&items, "co"), [1, 2]);
        assert_eq!(filter(&items, "CONSOLAS"), [1]);
        assert_eq!(filter(&items, "windows sugg"), [1]);
        assert_eq!(filter(&items, "bundled"), [0]);
        assert!(filter(&items, "xyz").is_empty());
    }

    #[test]
    fn keys_move_the_highlight_within_the_list() {
        assert_eq!(moved("down", Some(0), 3, true), Some(1));
        assert_eq!(moved("down", Some(2), 3, true), Some(2), "no wrap");
        assert_eq!(moved("up", Some(0), 3, true), Some(0));
        assert_eq!(moved("pagedown", Some(0), 20, true), Some(VISIBLE_ROWS));
        assert_eq!(moved("pageup", Some(3), 20, true), Some(0));
        assert_eq!(moved("end", Some(0), 20, true), Some(19));
        assert_eq!(moved("home", Some(9), 20, true), Some(0));
        // While a search is typed, Home and End move the caret in the field instead.
        assert_eq!(moved("home", Some(9), 20, false), None);
        assert_eq!(moved("end", Some(0), 20, false), None);
        assert_eq!(moved("a", Some(0), 20, true), None);
        assert_eq!(moved("down", None, 0, true), None);
    }
}
