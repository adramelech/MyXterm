//! Saved searches of the Sessions list (SESS-113): the filter as typed (`myxterm_sessions::query`), kept with the star
//! in the search field and shown as chips below it. A chip is always up to date: it is the filter, not a copy of
//! what it found.

use super::*;
use gpui::Role;

/// Chips are for a handful of searches; past this the star says so.
pub(super) const MAX: usize = 12;
/// A chip's text; the tooltip has all of it.
const CHIP_CHARS: usize = 28;

/// The filter as it is compared and kept.
fn clean(filter: &str) -> String {
    filter.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What a settings file may hold: no empty ones, no doubles, no more than [`MAX`].
pub(super) fn checked(list: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in list.iter().map(|s| clean(s)) {
        if !s.is_empty() && !out.contains(&s) && out.len() < MAX {
            out.push(s);
        }
    }
    out
}

impl Workspace {
    fn search_saved(&self) -> Option<usize> {
        let now = clean(&self.filter);
        self.saved_searches.iter().position(|s| *s == now)
    }

    /// The star: keeps the search in the field, or forgets it.
    pub(super) fn toggle_saved_search(&mut self, cx: &mut Context<Self>) {
        match self.search_saved() {
            Some(i) => {
                self.saved_searches.remove(i);
            }
            None if self.saved_searches.len() >= MAX => {
                return self.push_toast(
                    tr!("The list of saved searches is full. Remove one first.").into(),
                    cx,
                );
            }
            None => self.saved_searches.push(clean(&self.filter)),
        }
        self.save_settings();
        cx.notify();
    }

    pub(super) fn save_search_button(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if clean(&self.filter).is_empty() {
            return None;
        }
        let saved = self.search_saved().is_some();
        let label = if saved {
            tr!("Remove from the saved searches")
        } else {
            tr!("Keep this search")
        };
        Some(
            focusable_flat(div().id("filter-save"))
                .debug_selector(|| "filter-save".into())
                .role(Role::Button)
                .aria_label(label)
                .size(px(20.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .tooltip(crate::files_panel::tip(label, &[]))
                .on_click(cx.listener(|ws, _, _, cx| ws.toggle_saved_search(cx)))
                .child(icon(
                    "star",
                    12.0,
                    if saved {
                        color::ACCENT
                    } else {
                        color::TEXT_TERTIARY
                    },
                ))
                .into_any_element(),
        )
    }

    /// The chips below the field; a click searches, another one shows everything again.
    pub(super) fn saved_search_chips(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if self.saved_searches.is_empty() {
            return None;
        }
        let active = self.search_saved();
        let chips = (self.saved_searches.iter().enumerate()).map(|(i, s)| {
            let on = active == Some(i);
            let short: String = match s.char_indices().nth(CHIP_CHARS) {
                Some((at, _)) => format!("{}…", &s[..at]),
                None => s.clone(),
            };
            let query = s.clone();
            focusable_flat(div().id(("saved-search", i)))
                .debug_selector(move || format!("saved-search-{i}"))
                .role(Role::Button)
                .aria_label(s.clone())
                .aria_selected(on)
                .max_w_full()
                .px_2()
                .h(px(20.0))
                .flex()
                .items_center()
                .rounded(px(size::R_SM))
                .border_1()
                .border_color(c(if on {
                    color::ACCENT
                } else {
                    color::SEPARATOR_STRONG
                }))
                .when(on, |d| d.bg(c(color::SELECTED)))
                .when(!on, |d| d.hover(|s| s.bg(c(color::HOVER))))
                .cursor_pointer()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(if on {
                    color::TEXT
                } else {
                    color::TEXT_SECONDARY
                }))
                .tooltip(crate::files_panel::tip(s.clone(), &[]))
                .on_click(cx.listener(move |ws, _, window, cx| {
                    ws.set_filter(if on { String::new() } else { query.clone() }, cx);
                    window.focus(&ws.filter_focus, cx);
                }))
                .child(div().min_w_0().truncate().child(short))
        });
        Some(
            div()
                .px_3()
                .pt(px(6.0))
                .flex_none()
                .flex()
                .flex_wrap()
                .gap_1()
                .children(chips)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
#[path = "saved_search_tests.rs"]
mod tests;
