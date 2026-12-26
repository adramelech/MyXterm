//! Settings as a list of sections with one section beside it (review TAB_LOOK_R1 §6a): which section is shown, the list
//! or the chips that choose it, and how a link or a search result lands on a row.
//!
//! One state drawn two ways: a list on the left where there is room for it and a readable page, else the chips. The
//! search above looks in every section, so nothing is selected while it is in use. The last section is kept while the
//! app runs, never saved.

use super::settings_page::{
    POLICY, Policy, SETTINGS, SettingDef, matches, section_rows, section_title, sections_here,
};
use super::*;
use myxterm_l10n::tr;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

/// The list, the gap beside it and the narrowest page it may leave (px).
pub(super) const LIST_W: f32 = 200.0;
pub(super) const LIST_GAP: f32 = 24.0;
const MIN_CONTENT: f32 = 560.0;
/// Both page paddings.
const PAGE_PAD: f32 = 48.0;
/// The list stays in view while the page scrolls, if the page's area is at least this tall (it holds the whole list).
const STICKY_MIN: f32 = 420.0;
/// Kept free above and below a row that is brought into view.
const ROW_MARGIN: f32 = 16.0;
/// How long a row a link led to stays marked.
const MARKED: Duration = Duration::from_secs(4);

/// Whether a page `width` px wide has room for the list.
pub(super) fn list_fits(width: f32) -> bool {
    width >= PAGE_PAD + LIST_W + LIST_GAP + MIN_CONTENT
}

/// The section after a key in the list of `n`, `at` the current one; `None` for a key the list doesn't take.
pub(super) fn stepped(key: &str, at: usize, n: usize) -> Option<usize> {
    let last = n.checked_sub(1)?;
    Some(match key {
        "up" => at.saturating_sub(1),
        "down" => (at + 1).min(last),
        "home" => 0,
        "end" => last,
        _ => return None,
    })
}

/// How far below its place the list is drawn, for a page scrolled by `scrolled` px in an area `view` px tall whose list
/// starts `head` px from the page's top.
fn sticky(head: f32, scrolled: f32, view: f32) -> f32 {
    if view < STICKY_MIN {
        return 0.0;
    }
    (scrolled + ROW_MARGIN - head).max(0.0)
}

/// How far a page moves to show a row from `top` to `bottom` in an area from `view_top` to `view_bottom`.
fn into_view(top: f32, bottom: f32, view_top: f32, view_bottom: f32) -> f32 {
    let (a, b) = (view_top + ROW_MARGIN, view_bottom - ROW_MARGIN);
    if top < a || bottom - top > b - a {
        a - top
    } else if bottom > b {
        b - bottom
    } else {
        0.0
    }
}

pub(super) struct SettingsNav {
    /// The section shown: an English key of `SECTIONS`, or [`POLICY`].
    pub section: &'static str,
    pub focus: FocusHandle,
    /// The row a link or a search result led to, marked for a moment; the number tells its timer from an older one's.
    marked: Option<&'static str>,
    mark_no: u64,
    /// A row to bring into view as soon as it is laid out.
    goto: Rc<Cell<Option<&'static str>>>,
    /// The search result the arrow keys chose; Enter without one opens the first.
    hit: Option<&'static str>,
    /// Where the list starts, from the page's top (measured).
    head: Rc<Cell<f32>>,
}

impl SettingsNav {
    pub fn new(cx: &mut App) -> SettingsNav {
        SettingsNav {
            section: "Appearance", // l10n: not-ui section key
            // One stop for Tab: the arrows go through the sections.
            focus: cx.focus_handle().tab_index(0).tab_stop(true),
            marked: None,
            mark_no: 0,
            goto: Rc::default(),
            hit: None,
            head: Rc::default(),
        }
    }

    /// Whether row `id` has the outline now: a link led to it, or the arrow keys chose it among the results.
    pub fn outlined(&self, id: &str) -> bool {
        self.marked == Some(id) || self.hit == Some(id)
    }
}

/// The sections of the page on this computer, in order: with a policy loaded, what it sets comes first.
pub(super) fn nav_sections(policy: &Policy) -> Vec<&'static str> {
    let mut v = sections_here();
    if !policy.locked.is_empty() {
        v.insert(0, POLICY);
    }
    v
}

impl Workspace {
    pub(super) fn settings_query(&self, cx: &App) -> String {
        (self.settings_search.as_ref())
            .map(|s| s.read(cx).text())
            .unwrap_or_default()
    }

    /// The section shown; a policy that is gone leaves the first one.
    pub(super) fn settings_section(&self, sections: &[&'static str]) -> usize {
        (sections.iter())
            .position(|s| *s == self.settings_nav.section)
            .unwrap_or(0)
    }

    /// Shows a section from its top, with nothing searched or marked.
    pub(super) fn show_settings_section(&mut self, section: &'static str, cx: &mut Context<Self>) {
        self.settings_nav.section = section;
        self.settings_nav.marked = None;
        self.settings_nav.goto.set(None);
        self.settings_searched("", cx);
    }

    /// Puts `query` in the search field and starts at the top of what it finds.
    fn settings_searched(&mut self, query: &str, cx: &mut Context<Self>) {
        if let Some(s) = &self.settings_search
            && s.read(cx).text() != query
        {
            s.update(cx, |s, cx| s.set_text(query, cx));
        }
        self.settings_query_changed(cx);
    }

    /// The words in the search field changed: no result is chosen, and the page starts at its top.
    pub(super) fn settings_query_changed(&mut self, cx: &mut Context<Self>) {
        self.settings_nav.hit = None;
        (self.settings_scroll.handle).set_offset(gpui::point(px(0.0), px(0.0)));
        cx.notify();
    }

    /// Settings at `def`'s row: its section, the row in view and marked for a moment (links and search results).
    pub(super) fn open_settings_at(
        &mut self,
        def: &SettingDef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings(window, cx);
        self.show_settings_section(def.section, cx);
        let nav = &mut self.settings_nav;
        nav.goto.set(Some(def.id));
        nav.marked = Some(def.id);
        nav.mark_no += 1;
        let no = nav.mark_no;
        cx.spawn(async move |ws, cx| {
            cx.background_executor().timer(MARKED).await;
            let _ = ws.update(cx, |ws, cx| {
                if ws.settings_nav.mark_no == no {
                    ws.settings_nav.marked = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Settings at the row `words` name (`MYXTERM_OPEN=settings:<words>`): one with them in its name, else the first
    /// found; with none, the words are left in the search field.
    pub(crate) fn open_settings_words(
        &mut self,
        words: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let found = self.settings_results(words);
        let named = |d: &&&SettingDef| {
            let name = format!("{} {}", d.label.en(), d.label.t()).to_lowercase();
            (words.to_lowercase().split_whitespace()).all(|w| name.contains(w))
        };
        match found.iter().find(named).or(found.first()) {
            Some(d) => self.open_settings_at(d, window, cx),
            None => {
                self.open_settings(window, cx);
                self.settings_searched(words, cx);
            }
        }
    }

    /// What a search shows, in the page's order.
    fn settings_results(&self, query: &str) -> Vec<&'static SettingDef> {
        let policy = Policy::default();
        (sections_here().into_iter())
            .flat_map(|s| section_rows(s, &policy))
            .filter(|d| matches(d, query))
            .collect()
    }

    /// Keys in the search field: the arrows go through the results, Enter opens the chosen one (or the first) in its
    /// section.
    pub(super) fn settings_search_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.settings_query(cx);
        let m = ev.keystroke.modifiers;
        if query.trim().is_empty() || m.modified() {
            return;
        }
        let found = self.settings_results(&query);
        let at = (self.settings_nav.hit).and_then(|h| found.iter().position(|d| d.id == h));
        match ev.keystroke.key.as_str() {
            "enter" => {
                let Some(def) = found.get(at.unwrap_or(0)) else {
                    return;
                };
                self.open_settings_at(def, window, cx);
            }
            key @ ("up" | "down") => {
                let to = match at {
                    Some(at) => stepped(key, at, found.len()),
                    None => (!found.is_empty()).then_some(0),
                };
                let hit = to.and_then(|i| found.get(i)).map(|d| d.id);
                self.settings_nav.hit = hit;
                self.settings_nav.goto.set(hit);
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// A section holds a setting that waits for the next start.
    fn section_waits(&self, section: &str) -> bool {
        (SETTINGS.iter()).any(|d| d.section == section && self.waits_for_restart(d.id))
    }

    /// The list on the left: one stop for Tab, the arrows choose. `at`: `None` while searching.
    pub(super) fn settings_list(
        &self,
        sections: &[&'static str],
        at: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let handle = &self.settings_scroll.handle;
        // The wheel may have asked for more than there is: the page is held at its end only when it is laid out.
        let scrolled = (-handle.offset().y).min(handle.max_offset().y);
        let down = sticky(
            self.settings_nav.head.get(),
            f32::from(scrolled),
            f32::from(handle.bounds().size.height),
        );
        let mut list = focusable_flat(div().id("settings-sections"))
            .track_focus(&self.settings_nav.focus)
            .debug_selector(|| "settings-sections".into())
            .role(gpui::Role::List)
            .aria_label(tr!("Settings sections"))
            .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, _, cx| {
                if ev.keystroke.modifiers.modified() {
                    return;
                }
                let sections = nav_sections(&Policy::current());
                let at = ws.settings_section(&sections);
                if let Some(to) = stepped(&ev.keystroke.key, at, sections.len()) {
                    ws.show_settings_section(sections[to], cx);
                    cx.stop_propagation();
                }
            }))
            // Not a margin: that made the page longer, and scrolling went on into nothing (BUG-274).
            .relative()
            .top(px(down))
            .p(px(2.0))
            .rounded(px(size::R_MD))
            .flex()
            .flex_col();
        for (i, section) in sections.iter().copied().enumerate() {
            let on = at == Some(i);
            let title = section_title(section);
            let waits = self.section_waits(section);
            list = list.child(
                div()
                    .id(("settings-section", i))
                    .debug_selector(move || format!("settings-section-{section}"))
                    .role(gpui::Role::ListItem)
                    .aria_selected(on)
                    .aria_label(if waits {
                        format!("{title}. {}", super::settings_restart::saved_note())
                    } else {
                        title.to_string()
                    })
                    .h(px(28.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(size::R_MD))
                    .cursor_pointer()
                    .text_color(c(if on {
                        color::TEXT
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .when(on, |d| d.bg(c(color::SELECTED)))
                    .when(!on, |d| d.hover(|s| s.bg(c(color::HOVER))))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .when(on, |d| {
                                d.debug_selector(move || format!("settings-section-on-{section}"))
                            })
                            .child(title),
                    )
                    .when(waits, |d| {
                        d.tooltip(crate::files_panel::tip(
                            super::settings_restart::saved_note(),
                            &[],
                        ))
                        .child(
                            div()
                                .debug_selector(move || format!("settings-section-waits-{section}"))
                                .flex_none()
                                .child(icon("refresh", 12.0, color::TEXT_SECONDARY)),
                        )
                    })
                    .on_click(
                        cx.listener(move |ws, _, _, cx| ws.show_settings_section(section, cx)),
                    ),
            );
        }
        let (head, page) = (self.settings_nav.head.clone(), handle.clone());
        div()
            .relative()
            .w(px(LIST_W))
            .flex_none()
            .child(
                gpui::canvas(
                    move |b, _, _| {
                        head.set(f32::from(b.top() - page.bounds().top() - page.offset().y));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .child(list)
    }

    /// The same choice where the list has no room: chips that wrap.
    pub(super) fn settings_chips(
        &self,
        sections: &[&'static str],
        at: Option<usize>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let labels = (sections.iter())
            .map(|s| match (section_title(s), self.section_waits(s)) {
                (title, false) => gpui::SharedString::new_static(title),
                (title, true) => format!("{title} \u{2022}").into(),
            })
            .collect();
        div().flex().child(self.segments_shown(
            "settings-section",
            labels,
            at.unwrap_or(usize::MAX),
            cx,
            |ws, i, _, cx| {
                if let Some(s) = nav_sections(&Policy::current()).get(i) {
                    ws.show_settings_section(s, cx);
                }
            },
        ))
    }

    /// `row` of setting `id`, outlined while it is the one a link or the arrow keys mean, and brought into view when it
    /// is first laid out as such. The outline is drawn over the row: nothing moves and no text loses contrast.
    pub(super) fn settings_row_place(
        &self,
        id: &'static str,
        row: impl IntoElement,
    ) -> impl IntoElement {
        let goto = self.settings_nav.goto.clone();
        let page = self.settings_scroll.handle.clone();
        div()
            .relative()
            .child(row)
            .when(goto.get() == Some(id), |d| {
                d.child(
                    gpui::canvas(
                        move |b, window, cx| {
                            if goto.take().is_none() {
                                return;
                            }
                            // After this frame, when the page knows how far it scrolls.
                            window.defer(cx, move |window, _| {
                                let v = page.bounds();
                                let by = into_view(
                                    f32::from(b.top()),
                                    f32::from(b.bottom()),
                                    f32::from(v.top()),
                                    f32::from(v.bottom()),
                                );
                                let max = f32::from(page.max_offset().y);
                                let to = (f32::from(page.offset().y) + by).clamp(-max, 0.0);
                                page.set_offset(gpui::point(px(0.0), px(to)));
                                window.refresh();
                            });
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
            })
            .when(self.settings_nav.outlined(id), |d| {
                d.child(
                    div()
                        .debug_selector(move || format!("setting-mark-{id}"))
                        .absolute()
                        .inset(px(2.0))
                        .rounded(px(size::R_LG))
                        .border_2()
                        .border_color(c(color::ACCENT)),
                )
            })
    }
}

#[cfg(test)]
#[path = "settings_nav_tests.rs"]
mod tests;
