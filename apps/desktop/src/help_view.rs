//! The built-in help (APP-108) and the third-party licences (APP-008) in a tab: the pages of `docs/user`, with search,
//! from inside the program. No network; a web link opens the browser only on a click.
//!
//! The pages are written in English. What the pages say, and how their text is read, is in `myxterm-help`.

use crate::assets::icon;
use crate::page_scroll::PageScroll;
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, c, color, size};
use crate::workspace::focusable_flat;
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, FocusHandle, Focusable, FontWeight,
    HighlightStyle, KeyDownEvent, Role, ScrollStrategy, SharedString, StyledText, Subscription,
    UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use myxterm_help::{Block, Line, Link, Page, plain};
use myxterm_l10n::tr;
use std::cell::Cell;
use std::rc::Rc;

#[path = "data_page.rs"]
mod data_page;

/// The licences are drawn line by line; a line this long fits the text column.
const LICENCE_WIDTH: usize = 76;
const LICENCE_ROW: f32 = 18.0;
const LIST_WIDTH: f32 = 220.0;
/// A narrower tab (a small window, a large interface size) shows the list or the page, not both.
const BOTH_FIT: f32 = 620.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Page(usize),
    Licences,
    Data,
}

/// PowerShell on another Windows computer.
pub(crate) const POWERSHELL_PAGE: &str = "WINDOWS_POWERSHELL";

/// What the help tab opens at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HelpAt {
    Pages,
    /// One page, by its file name in `docs/user`.
    Page(&'static str),
    Licences,
    Data,
}

pub(crate) struct HelpView {
    pages: Vec<Page>,
    /// Read when they are first shown.
    licences: Vec<String>,
    shown: Shown,
    /// The pages the search left, in their order; all of them without a search.
    listed: Vec<usize>,
    query: Entity<TextInput>,
    /// The line of the licences the last search stopped at.
    line: Option<usize>,
    copied: Option<usize>,
    /// The places of "Where is my data?", read when it is shown.
    data: Vec<data_page::Item>,
    focus: FocusHandle,
    /// See [`BOTH_FIT`]; measured when the tab is laid out.
    narrow: Rc<Cell<bool>>,
    /// In a narrow tab: the list is shown.
    listing: bool,
    pub(crate) scroll: PageScroll,
    list_scroll: PageScroll,
    lines_scroll: UniformListScrollHandle,
    _sub: Subscription,
}

fn text_page(rows: Vec<AnyElement>) -> gpui::Stateful<gpui::Div> {
    div()
        .id("help-text")
        .size_full()
        .overflow_y_scroll()
        .py_4()
        .flex()
        .flex_col()
        .children(rows)
}

fn column() -> gpui::Div {
    div().w_full().max_w(px(size::TOOL_PAGE)).px_6().flex_none()
}

impl Focusable for HelpView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.query.focus_handle(cx)
    }
}

impl HelpView {
    pub(crate) fn new(cx: &mut Context<Self>) -> HelpView {
        let query = cx.new(|cx| {
            TextInput::new(tr!("Search in help"), "", cx).accessible(tr!("Search in help"), "")
        });
        let sub = cx.subscribe(&query, |v, _, _: &InputEvent, cx| v.search(cx));
        let pages = myxterm_help::pages();
        HelpView {
            listed: (0..pages.len()).collect(),
            pages,
            licences: Vec::new(),
            shown: Shown::Page(0),
            query,
            line: None,
            copied: None,
            data: Vec::new(),
            focus: cx.focus_handle(),
            narrow: Rc::default(),
            listing: false,
            scroll: PageScroll::new(),
            list_scroll: PageScroll::new(),
            lines_scroll: UniformListScrollHandle::new(),
            _sub: sub,
        }
    }

    pub(crate) fn show_licences(&mut self, cx: &mut Context<Self>) {
        if self.licences.is_empty() {
            self.licences = myxterm_help::licence_lines(LICENCE_WIDTH);
        }
        self.shown = Shown::Licences;
        self.line = None;
        cx.notify();
    }

    pub(crate) fn show_data(&mut self, cx: &mut Context<Self>) {
        self.data = data_page::items();
        self.shown = Shown::Data;
        self.copied = None;
        self.scroll.handle.scroll_to_top_of_item(0);
        cx.notify();
    }

    pub(crate) fn show_page(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(i) = self.pages.iter().position(|p| p.name == name) {
            self.show(i, 0, cx);
        }
    }

    /// Shows page `i`, at its block `block`.
    fn show(&mut self, i: usize, block: usize, cx: &mut Context<Self>) {
        self.shown = Shown::Page(i);
        self.copied = None;
        self.scroll.handle.scroll_to_top_of_item(block);
        cx.notify();
    }

    fn follow(&mut self, link: &Link, cx: &mut Context<Self>) {
        match link {
            Link::Web(url) => crate::offline::open_own(url, cx),
            Link::Page { name, anchor } => {
                if let Some(i) = self.pages.iter().position(|p| p.name == *name) {
                    let block = (anchor.as_deref()).and_then(|a| self.pages[i].find_anchor(a));
                    self.show(i, block.unwrap_or(0), cx);
                }
            }
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).text();
        if self.shown == Shown::Licences {
            // The list of pages stays whole: the search is in the licences.
            self.line = None;
            self.next_line(cx);
            return;
        }
        if query.trim().is_empty() {
            self.listed = (0..self.pages.len()).collect();
        } else {
            let hits = myxterm_help::search(&self.pages, &query);
            self.listed = hits.iter().map(|h| h.page).collect();
            if let Some(h) = hits.first() {
                self.show(h.page, h.block, cx);
            }
        }
        // In a narrow tab the hits are what the user looks for; Enter opens the first.
        self.listing = !query.trim().is_empty();
        cx.notify();
    }

    /// The next line of the licences with the text searched for, from the top again after the last one.
    fn next_line(&mut self, cx: &mut Context<Self>) {
        let wanted = self.query.read(cx).text().trim().to_lowercase();
        let from = self.line.map_or(0, |l| l + 1);
        self.line = (!wanted.is_empty())
            .then(|| {
                let has = |i: &usize| self.licences[*i].to_lowercase().contains(&wanted);
                (from..self.licences.len()).chain(0..from).find(has)
            })
            .flatten();
        if let Some(l) = self.line {
            self.lines_scroll.scroll_to_item(l, ScrollStrategy::Center);
        }
        cx.notify();
    }

    /// Moves to the page above or below in the list.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let at = match self.shown {
            Shown::Page(p) => self.listed.iter().position(|l| *l == p),
            Shown::Licences | Shown::Data => None,
        };
        let last = self.listed.len().saturating_sub(1);
        let to = at.map_or(0, |at| at.saturating_add_signed(by).min(last));
        if let Some(&page) = self.listed.get(to) {
            let query = self.query.read(cx).text();
            let hits = myxterm_help::search(std::slice::from_ref(&self.pages[page]), &query);
            self.show(page, hits.first().map_or(0, |h| h.block), cx);
            self.list_scroll.handle.scroll_to_item(to);
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = ev.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.shift {
            return;
        }
        let finding = self.query.focus_handle(cx).is_focused(window);
        let handle = match self.shown {
            Shown::Page(_) | Shown::Data => self.scroll.handle.clone(),
            Shown::Licences => self.lines_scroll.0.borrow().base_handle.clone(),
        };
        let screen = handle.bounds().size.height * 0.9;
        let by = |d: gpui::Pixels| {
            let mut at = handle.offset();
            at.y = (at.y + d).clamp(-handle.max_offset().y, px(0.0));
            handle.set_offset(at);
        };
        match ev.keystroke.key.as_str() {
            "enter" if finding && self.shown == Shown::Licences => self.next_line(cx),
            "enter" if finding => {
                self.listing = false;
                window.focus(&self.focus, cx);
            }
            "down" if finding => self.step(1, cx),
            "up" if finding => self.step(-1, cx),
            "pagedown" => by(-screen),
            "pageup" => by(screen),
            _ if finding || !self.focus.is_focused(window) => return,
            "down" => by(px(-40.0)),
            "up" => by(px(40.0)),
            "space" => by(-screen),
            "home" => by(handle.max_offset().y),
            "end" => by(-handle.max_offset().y),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn find(&mut self, _: &crate::Find, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |f, cx| f.select_whole(cx));
        window.focus(&self.query.focus_handle(cx), cx);
    }

    /// One line of text. Without a link it is one text; with one it is words that wrap, so a link is a control of its
    /// own: Tab reaches it and it says where it goes.
    fn line(&self, id: usize, line: &Line, cx: &mut Context<Self>) -> AnyElement {
        if line.iter().all(|s| s.link.is_none()) {
            let mut marks = Vec::new();
            let mut at = 0;
            for s in line {
                let range = at..at + s.text.len();
                at = range.end;
                if s.code || s.bold {
                    marks.push((
                        range,
                        HighlightStyle {
                            font_weight: s.bold.then_some(FontWeight::SEMIBOLD),
                            color: s.code.then(|| c(color::ACCENT)),
                            ..HighlightStyle::default()
                        },
                    ));
                }
            }
            return StyledText::new(plain(line))
                .with_highlights(marks)
                .into_any_element();
        }
        let mut words: Vec<AnyElement> = Vec::new();
        for (n, s) in line.iter().enumerate() {
            if let Some(link) = &s.link {
                let to = link.clone();
                let tip: SharedString = match link {
                    Link::Web(url) => crate::offline::own_link_tip(url).into(),
                    Link::Page { name, .. } => (self.pages.iter().find(|p| p.name == *name))
                        .map_or_else(SharedString::default, |p| p.title.clone().into()),
                };
                words.push(
                    focusable_flat(div().id(("help-link", id * 100 + n)))
                        .role(Role::Link)
                        .aria_label(s.text.clone())
                        .rounded(px(size::R_SM))
                        .text_color(c(color::ACCENT))
                        .underline()
                        .cursor_pointer()
                        .tooltip(crate::files_panel::tip(tip, &[]))
                        .on_click(cx.listener(move |v, _, _, cx| v.follow(&to, cx)))
                        .child(s.text.clone())
                        .into_any_element(),
                );
                continue;
            }
            for w in s.text.split_inclusive(' ') {
                words.push(
                    div()
                        .when(s.bold, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .when(s.code, |d| d.text_color(c(color::ACCENT)))
                        .child(w.to_owned())
                        .into_any_element(),
                );
            }
        }
        div().flex().flex_wrap().children(words).into_any_element()
    }

    fn block(&self, i: usize, b: &Block, cx: &mut Context<Self>) -> AnyElement {
        match b {
            Block::Heading { level, text, .. } => column()
                .pt(px(if *level == 1 { 4.0 } else { 14.0 }))
                .pb_1()
                .text_size(px(match level {
                    1 => 20.0,
                    2 => 15.0,
                    _ => size::UI_TEXT,
                }))
                .font_weight(FontWeight::SEMIBOLD)
                .child(self.line(i, text, cx))
                .into_any_element(),
            Block::Paragraph(text) => column()
                .py_1()
                .child(self.line(i, text, cx))
                .into_any_element(),
            Block::Quote(text) => column()
                .py_1()
                .child(
                    div()
                        .pl_3()
                        .border_l_2()
                        .border_color(c(color::SEPARATOR_STRONG))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(self.line(i, text, cx)),
                )
                .into_any_element(),
            Block::Item {
                depth,
                marker,
                text,
            } => column()
                .child(
                    div()
                        .pl(px(16.0 * *depth as f32))
                        .py(px(2.0))
                        .flex()
                        .child(
                            div()
                                .w(px(22.0))
                                .flex_none()
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(marker.clone()),
                        )
                        .child(div().flex_1().min_w_0().child(self.line(i, text, cx))),
                )
                .into_any_element(),
            Block::Code(lines) => {
                let text = lines.join("\n");
                let copied = self.copied == Some(i);
                column()
                    .py_1()
                    .child(
                        div()
                            .p_2()
                            .rounded(px(size::R_MD))
                            .bg(c(color::SURFACE))
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(theme::MONO_FONT)
                                    .text_size(px(size::UI_SECONDARY))
                                    .children(lines.iter().map(|l| {
                                        div().child(if l.is_empty() {
                                            " ".to_owned()
                                        } else {
                                            l.clone()
                                        })
                                    })),
                            )
                            .child(
                                focusable_flat(div().id(("help-copy", i)))
                                    .role(Role::Button)
                                    .aria_label(tr!("Copy this text"))
                                    .p_1()
                                    .rounded(px(size::R_SM))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c(color::HOVER)))
                                    .tooltip(crate::files_panel::tip(tr!("Copy this text"), &[]))
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            text.clone(),
                                        ));
                                        v.copied = Some(i);
                                        cx.notify();
                                    }))
                                    .child(icon(
                                        if copied { "check" } else { "copy" },
                                        14.0,
                                        color::TEXT_SECONDARY,
                                    )),
                            ),
                    )
                    .into_any_element()
            }
            Block::Row { cells, head } => column()
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .py_1()
                        .border_b_1()
                        .border_color(c(color::BORDER))
                        .when(*head, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .children(cells.iter().enumerate().map(|(n, cell)| {
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(self.line(i * 10 + n, cell, cx))
                        })),
                )
                .into_any_element(),
        }
    }

    fn list_row(
        &self,
        id: usize,
        name: String,
        on: bool,
        go: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        focusable_flat(div().id(("help-page", id)))
            .role(Role::Link)
            .aria_label(name.clone())
            .aria_selected(on)
            .flex_none()
            .px_2()
            .py_1()
            .mx_1()
            .rounded(px(size::R_SM))
            .cursor_pointer()
            .text_color(c(if on {
                color::TEXT
            } else {
                color::TEXT_SECONDARY
            }))
            .when(on, |d| d.bg(c(color::SELECTED)))
            .hover(|s| s.bg(c(color::HOVER)))
            .on_click(cx.listener(move |v, _, window, cx| {
                go(v, cx);
                if v.narrow.get() {
                    // The row that was pressed goes with the list.
                    v.listing = false;
                    window.focus(&v.focus, cx);
                }
            }))
            .child(name)
            .into_any_element()
    }

    fn page_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows: Vec<AnyElement> = Vec::new();
        for &p in &self.listed {
            let on = self.shown == Shown::Page(p);
            let name = self.pages[p].short().to_owned();
            rows.push(self.list_row(p, name, on, move |v, cx| v.show(p, 0, cx), cx));
        }
        if rows.is_empty() {
            rows.push(
                div()
                    .px_3()
                    .py_1()
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(tr!("No page has all these words."))
                    .into_any_element(),
            );
        }
        let data = self.list_row(
            usize::MAX - 1,
            tr!("Where is my data?").to_owned(),
            self.shown == Shown::Data,
            |v, cx| v.show_data(cx),
            cx,
        );
        let licences = self.list_row(
            usize::MAX,
            tr!(ctx = "help page", "Third-party licenses").to_owned(),
            self.shown == Shown::Licences,
            |v, cx| v.show_licences(cx),
            cx,
        );
        let narrow = self.narrow.get();
        div()
            .when(!narrow, |d| {
                d.w(px(LIST_WIDTH))
                    .flex_none()
                    .h_full()
                    .border_r_1()
                    .border_color(c(color::SEPARATOR))
                    .child(div().p_2().flex_none().child(self.query.clone()))
            })
            .when(narrow, |d| d.flex_1().min_h_0())
            .flex()
            .flex_col()
            .child(
                self.list_scroll.wrap_in(
                    div().flex_1().min_h_0(),
                    div()
                        .id("help-pages")
                        .size_full()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(rows),
                ),
            )
            .child(
                div()
                    .py_1()
                    .flex_none()
                    .border_t_1()
                    .border_color(c(color::SEPARATOR))
                    .child(data)
                    .child(licences),
            )
            .into_any_element()
    }

    /// Notes whether the list and a page fit beside each other; the next frame follows.
    fn measure(&self) -> impl IntoElement + use<> {
        let narrow = self.narrow.clone();
        gpui::canvas(
            move |b, window, _| {
                let now = f32::from(b.size.width) < BOTH_FIT;
                if narrow.replace(now) != now {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// A narrow tab: the search, and what brings the list back.
    fn narrow_top(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = tr!("All help pages");
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .p_2()
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .child(
                focusable_flat(div().id("help-list"))
                    .debug_selector(|| "help-list".into())
                    .role(Role::Button)
                    .aria_label(label)
                    .aria_expanded(self.listing)
                    .flex_none()
                    .p_1()
                    .rounded(px(size::R_SM))
                    .cursor_pointer()
                    .when(self.listing, |d| d.bg(c(color::SELECTED)))
                    .hover(|s| s.bg(c(color::HOVER)))
                    .tooltip(crate::files_panel::tip(label, &[]))
                    .child(icon("list", 16.0, color::TEXT_SECONDARY))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.listing = !v.listing;
                        cx.notify();
                    })),
            )
            .child(div().flex_1().min_w_0().child(self.query.clone()))
            .into_any_element()
    }

    fn licences_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = uniform_list(
            "help-licences",
            self.licences.len(),
            cx.processor(|v, range: std::ops::Range<usize>, _, _| {
                range
                    .map(|i| {
                        div()
                            .h(px(LICENCE_ROW))
                            .px_6()
                            .whitespace_nowrap()
                            .when(v.line == Some(i), |d| d.bg(c(color::SELECTED)))
                            .child(v.licences[i].clone())
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.lines_scroll)
        .size_full();
        let bar = PageScroll::of_list(&self.lines_scroll);
        div()
            .size_full()
            .py_2()
            .font_family(theme::MONO_FONT)
            .text_size(px(size::UI_SECONDARY))
            .child(bar.over(div().size_full(), list))
            .into_any_element()
    }
}

impl Render for HelpView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.shown {
            Shown::Licences => self.licences_page(cx),
            Shown::Page(p) => {
                let blocks: Vec<AnyElement> = (self.pages[p].blocks.iter().enumerate())
                    .map(|(i, b)| self.block(i, b, cx))
                    .collect();
                self.scroll.wrap(text_page(blocks))
            }
            Shown::Data => {
                let rows = self.data_rows(cx);
                self.scroll.wrap(text_page(rows))
            }
        };
        let narrow = self.narrow.get();
        let english = myxterm_l10n::current() != myxterm_l10n::Lang::En;
        div()
            .id("help")
            .key_context("Help") // l10n: not-ui key context
            .on_action(cx.listener(Self::find))
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .relative()
            .flex()
            .bg(c(color::TERMINAL))
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .child(self.measure())
            .when(narrow, |d| d.flex_col().child(self.narrow_top(cx)))
            .when(!narrow || self.listing, |d| d.child(self.page_list(cx)))
            .when(!narrow || !self.listing, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .when(!narrow, |d| d.h_full())
                        .flex()
                        .flex_col()
                        .when(english && matches!(self.shown, Shown::Page(_)), |d| {
                            d.child(
                                div()
                                    .px_6()
                                    .pt_2()
                                    .flex_none()
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .child(tr!("The help pages are in English for now.")),
                            )
                        })
                        .child(
                            div()
                                .id("help-body")
                                .track_focus(&self.focus)
                                .focus_visible(|s| s.shadow(theme::focus_ring_inside()))
                                .flex_1()
                                .min_h_0()
                                .child(body),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn search_links_and_licences(cx: &mut TestAppContext) {
        let (v, cx) = cx.add_window_view(|_, cx| HelpView::new(cx));
        let type_in = |v: &Entity<HelpView>, text: &str, cx: &mut gpui::VisualTestContext| {
            let field = v.read_with(cx, |v, _| v.query.clone());
            // As typing does: the field says that it changed.
            field.update(cx, |f, cx| {
                f.set_text(text, cx);
                cx.emit(InputEvent::Changed);
            });
            cx.run_until_parked();
        };
        let name = |v: &HelpView| match v.shown {
            Shown::Page(p) => v.pages[p].name.clone(),
            Shown::Licences => "licences".into(),
            Shown::Data => "data".into(),
        };
        type_in(&v, "s3 storage", cx);
        v.read_with(cx, |v, _| {
            assert_eq!(name(v), "S3");
            assert!(v.listed.len() < v.pages.len());
        });
        type_in(&v, "qqqqxyz", cx);
        v.read_with(cx, |v, _| {
            assert!(v.listed.is_empty());
            assert_eq!(name(v), "S3", "what was read stays on screen");
        });
        type_in(&v, "", cx);
        v.update(cx, |v, cx| {
            assert_eq!(v.listed.len(), v.pages.len());
            assert_eq!(v.pages[0].name, "START");
            let to = Link::Page {
                name: "LINKS_AND_PROMPTS".into(),
                anchor: Some("prompt-marks".into()),
            };
            v.follow(&to, cx);
            assert_eq!(name(v), "LINKS_AND_PROMPTS");
            v.step(1, cx);
            assert_ne!(name(v), "LINKS_AND_PROMPTS");
            v.show_page(POWERSHELL_PAGE, cx);
            assert!(matches!(v.shown, Shown::Page(i) if v.pages[i].name == POWERSHELL_PAGE));
            v.show_data(cx);
            assert!(v.data.len() > myxterm_paths::places::PLACES.len());
            assert!(v.data.iter().all(|d| !d.what.is_empty()));
            v.show_licences(cx);
        });
        type_in(&v, "licen", cx);
        v.update(cx, |v, cx| {
            assert_eq!(v.line, Some(0));
            v.next_line(cx);
            assert!(v.line.expect("another") > 0);
        });
    }
    /// A small window or a large interface size: one of the two at a time, and the page has the whole width.
    #[gpui::test]
    fn a_narrow_tab_shows_the_list_or_the_page(cx: &mut TestAppContext) {
        let (v, cx) = cx.add_window_view(|_, cx| HelpView::new(cx));
        let width = |v: &Entity<HelpView>, cx: &mut gpui::VisualTestContext| {
            v.read_with(cx, |v, _| f32::from(v.scroll.handle.bounds().size.width))
        };
        cx.simulate_resize(gpui::size(px(1000.0), px(600.0)));
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert_eq!(width(&v, cx), 1000.0 - LIST_WIDTH);
        assert!(cx.debug_bounds("help-list").is_none());

        cx.simulate_resize(gpui::size(px(400.0), px(300.0)));
        for _ in 0..3 {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        }
        assert!(v.read_with(cx, |v, _| v.narrow.get()));
        assert_eq!(width(&v, cx), 400.0);
        let at = cx.debug_bounds("help-list").expect("the list button");
        cx.simulate_click(at.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(v.read_with(cx, |v, _| v.listing));
        // Enter in the search opens the page and gives it the keyboard.
        v.update_in(cx, |v, window, cx| window.focus(&v.focus_handle(cx), cx));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        v.update_in(cx, |v, window, _| {
            assert!(!v.listing && v.focus.is_focused(window));
        });
    }
}
