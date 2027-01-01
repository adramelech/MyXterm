//! The snippet bar (AUTO-001): a row above the status bar with a button for each snippet that was given one. It is off
//! until the user turns it on, because it takes a line from the terminals.
//!
//! A button does what a double-click in the Snippets panel does ([`Workspace::use_snippet`]): the text goes into the
//! terminal in front of its window and nowhere else, by the way of a paste, without Enter unless that is ticked. So the paste card, PROD and
//! "Watch only" hold for it, and variables are asked for first. The bar has no texts of its own: which snippets have a
//! button is a list of their ids in the settings of this computer.
//!
//! A button can press Enter, too, if that was ticked for it. The tick is for the snippet as it was then: the settings keep
//! a hash of its name and text. Once another computer or program changed the snippet, a click only inserts it, until the
//! user ticked it again.

use super::*;
use crate::snippet_sheet::SnippetSheet;
use gpui::SharedString;
use myxterm_l10n::tr;
use myxterm_paths::store::Fingerprint;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) const SETTING: &str = "snippet_bar";
/// What an administrator's lock is for: no button presses Enter.
pub(super) const ENTER: &str = "snippet_enter";
/// "Press Enter only at an empty prompt", on unless the user turned it off. An administrator's lock counts as on.
pub(super) const AT_PROMPT: &str = "snippet_enter_prompt";
static ONLY_AT_PROMPT: AtomicBool = AtomicBool::new(true);

pub(crate) fn only_at_prompt() -> bool {
    let policy = settings_page::Policy::current();
    ONLY_AT_PROMPT.load(Ordering::Relaxed) || policy.lock_of(AT_PROMPT).is_some()
}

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
    /// What a list written by hand has beyond the most snippets there can be. Kept for the settings file, and looked
    /// through at the next change.
    rest: Vec<String>,
    /// The buttons that press Enter, by id: [`seal`] of the snippet for which that was ticked.
    pub enter: BTreeMap<String, String>,
    /// The open menu of the buttons that didn't fit.
    menu: Option<More>,
    drawn: RefCell<Option<Drawn>>,
}

/// Whether a button presses Enter.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Enter {
    No,
    Yes,
    /// It was ticked, but this terminal leads to the machine of a saved PROD session ([`crate::place::leads_to_prod`]).
    ProdPlace,
    /// It was ticked, but for another name or text.
    Changed,
}

/// What the tick for Enter is for: the name on the button and the text behind it.
fn seal(name: &str, text: &str) -> String {
    use sha2::Digest as _;
    let sum = sha2::Sha256::new()
        .chain_update(name)
        .chain_update([0])
        .chain_update(text);
    sum.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The buttons as they are drawn. The bar is in every frame of a terminal's output, so nothing is searched, measured or
/// copied again until something of this is another one.
struct Drawn {
    snippets: Fingerprint,
    buttons: Vec<String>,
    all: Rc<[Button]>,
}

pub(super) struct Button {
    id: SharedString,
    name: SharedString,
    label: SharedString,
    /// From another computer, and not looked at yet: whose.
    new: Option<SharedString>,
    enter: bool,
    pub tip: SharedString,
    width: f32,
}

/// The "»" menu.
struct More {
    /// Its first row, which gets the keyboard when the menu was opened with it.
    first: FocusHandle,
    /// As high as its window has room for: more rows are scrolled to.
    height: gpui::Pixels,
}

/// How many of these buttons are drawn in `room` px: all of them, or those that leave room for "»".
fn fit<B>(buttons: &[B], width: impl Fn(&B) -> f32, room: f32) -> usize {
    let taken = |n: usize| buttons[..n].iter().map(|b| width(b) + GAP).sum::<f32>();
    let all = buttons.len();
    if taken(all) <= room {
        return all;
    }
    let room = room - ICON_W - GAP;
    (0..all).rev().find(|n| taken(*n) <= room).unwrap_or(0)
}

/// The sign of a button that presses Enter.
const ENTER_SIGN: &str = "\u{21b5}";

/// How wide the button of a snippet is, with the mark "New" and the sign for Enter or without.
fn width(name: &str, new: bool, enter: bool, window: &Window) -> f32 {
    let measure = |text: SharedString, size: f32| {
        let run = gpui::TextRun {
            len: text.len(),
            font: gpui::font(theme::UI_FONT),
            color: c(color::TEXT),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = (window.text_system()).shape_line(text, px(size), &[run], None);
        f32::from(line.width).ceil() + 1.0
    };
    let mark = match new {
        true => measure(tr!(ctx = "sync mark", "New").into(), size::CAPTION) + GAP,
        false => 0.0,
    };
    let sign = match enter {
        true => measure(ENTER_SIGN.into(), size::UI_SECONDARY) + GAP,
        false => 0.0,
    };
    (measure(name.to_owned().into(), size::UI_SECONDARY) + mark + sign + 2.0 * BUTTON_PAD)
        .min(BUTTON_MAX)
}

/// Whether the administrator holds the setting.
fn locked() -> bool {
    let policy = settings_page::Policy::current();
    policy.lock_of(SETTING).is_some()
}

/// Why no button may press Enter: who says so, and the reason.
pub(crate) fn enter_lock() -> Option<(&'static str, &'static str)> {
    let policy = settings_page::Policy::current();
    policy.lock_of(ENTER).map(|why| (policy.origin, why))
}

impl SnippetBar {
    /// The settings file can have been written by hand: each id counts once. Which of them are drawn is decided when the
    /// snippets are read: ids of removed ones don't count, and nothing of the list is lost while they can't be read.
    pub fn new(settings: &crate::app_settings::Settings) -> SnippetBar {
        ONLY_AT_PROMPT.store(settings.snippet_enter_prompt, Ordering::Relaxed);
        let mut seen = std::collections::HashSet::new();
        let mut ids = (settings.snippet_buttons.iter())
            .filter(|id| seen.insert(*id))
            .cloned();
        SnippetBar {
            on: settings.snippet_bar,
            buttons: ids.by_ref().take(myxterm_snippets::MAX_SNIPPETS).collect(),
            rest: ids.collect(),
            enter: settings.snippet_enter.clone(),
            menu: None,
            drawn: RefCell::default(),
        }
    }

    /// The list for the settings file.
    pub fn saved(&self) -> Vec<String> {
        [self.buttons.as_slice(), &self.rest].concat()
    }

    /// Whether the button of this snippet presses Enter. A lock by the administrator counts as "no".
    pub fn enter_of(&self, s: &myxterm_snippets::Snippet) -> Enter {
        match self.enter.get(&s.id) {
            Some(_) if enter_lock().is_some() => Enter::No,
            Some(old) if *old == seal(&s.name, &s.text) => Enter::Yes,
            Some(_) => Enter::Changed,
            None => Enter::No,
        }
    }

    /// The marks of the snippets that are new from another computer changed.
    pub fn marks_changed(&mut self) {
        self.drawn.take();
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

    /// The switch as chosen, without a lock.
    pub(super) fn enter_at_prompt(&self) -> bool {
        ONLY_AT_PROMPT.load(Ordering::Relaxed)
    }

    pub(super) fn set_enter_at_prompt(&mut self, on: bool, cx: &mut Context<Self>) {
        ONLY_AT_PROMPT.store(on, Ordering::Relaxed);
        // Their tooltips say it.
        self.snippet_bar.drawn.take();
        self.save_settings();
        cx.notify();
    }

    /// Gives snippet `id` a button, or takes it away. A new button shows the bar: ticked and nowhere to be seen, it would
    /// look broken.
    pub(super) fn set_snippet_button(&mut self, id: &str, on: bool) {
        let read = self.snip.read();
        if read.is_some() {
            let bar = &mut self.snippet_bar;
            bar.buttons.append(&mut bar.rest);
        }
        if on == self.snippet_bar.has(id) {
            return;
        }
        // Those of removed snippets go now, but not while the file can't be read.
        if let Some(store) = read {
            (self.snippet_bar.buttons).retain(|b| b == id || store.get(b).is_some());
            (self.snippet_bar.enter).retain(|b, _| b == id || store.get(b).is_some());
        }
        if on {
            self.snippet_bar.buttons.push(id.to_owned());
            self.snippet_bar.on |= !locked();
        } else {
            self.snippet_bar.buttons.retain(|b| b != id);
            self.snippet_bar.enter.remove(id);
        }
        self.save_settings();
    }

    /// Whether the button of snippet `id` presses Enter, for this name and text of it, which the user has just seen.
    pub(super) fn set_snippet_enter(&mut self, id: &str, on: bool, name: &str, text: &str) {
        let bar = &mut self.snippet_bar;
        let new = (on && bar.has(id)).then(|| seal(name, text));
        if new.as_ref() == bar.enter.get(id) {
            return;
        }
        match new {
            Some(seal) => bar.enter.insert(id.to_owned(), seal),
            None => bar.enter.remove(id),
        };
        bar.drawn.take();
        self.save_settings();
    }

    /// How many buttons there are. One whose snippet was removed is none.
    pub(super) fn snippet_buttons_n(&self) -> usize {
        let buttons = self.snippet_bar.buttons.iter();
        match self.snip.read() {
            Some(store) => buttons.filter(|b| store.get(b).is_some()).count(),
            None => buttons.count(),
        }
    }

    /// "+": writes a new snippet that gets a button.
    fn new_snippet_button(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(why) = self.snippets() {
            return self.snippet_says(why, window, cx);
        }
        self.open_snippet_sheet(window, cx, |w, cx| {
            SnippetSheet::edit(None, "", "", (true, Enter::No), w, cx)
        });
    }

    /// The buttons, in their order. One that was removed in another window, or on another computer, has none any more.
    pub(super) fn snippet_buttons(&self, window: &Window) -> Rc<[Button]> {
        let Some(store) = self.snip.read() else {
            return Rc::default();
        };
        let snippets = store.version();
        let mut drawn = self.snippet_bar.drawn.borrow_mut();
        if let Some(d) = drawn
            .as_ref()
            .filter(|d| d.snippets == snippets && d.buttons == self.snippet_bar.buttons)
        {
            return d.all.clone();
        }
        let by_id: std::collections::HashMap<&str, &myxterm_snippets::Snippet> =
            (store.all().iter()).map(|s| (s.id.as_str(), s)).collect();
        let all: Rc<[Button]> = (self.snippet_bar.buttons.iter())
            .filter_map(|id| by_id.get(id.as_str()))
            .take(MAX_BUTTONS)
            .map(|s| {
                let new = self.sync_mark(myxterm_sync::item::What::Snippet, &s.id);
                let enter = self.snippet_bar.enter_of(s) == Enter::Yes;
                let tip = match (enter, only_at_prompt()) {
                    (false, _) => s.text.clone(),
                    (_, true) => {
                        let says = tr!("A click presses Enter, too, if an empty prompt waits.");
                        format!("{}\n{says}", s.text)
                    }
                    (_, false) => format!("{}\n{}", s.text, tr!("A click presses Enter, too.")),
                };
                Button {
                    id: s.id.clone().into(),
                    name: s.name.clone().into(),
                    label: format!("{}: {tip}", s.name).into(), // l10n: not-ui the user's own words
                    new: new.map(|from| from.to_owned().into()),
                    width: width(&s.name, new.is_some(), enter, window),
                    enter,
                    tip: tip.into(),
                }
            })
            .collect();
        *drawn = Some(Drawn {
            snippets,
            buttons: self.snippet_bar.buttons.clone(),
            all: all.clone(),
        });
        all
    }

    /// A button of the bar, or a row of its menu.
    fn snippet_button(
        &self,
        base: gpui::Stateful<gpui::Div>,
        b: &Button,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (id, edit) = (b.id.clone(), b.id.clone());
        base.aria_label(b.label.clone())
            .tooltip(crate::files_panel::tip(b.tip.clone(), &[]))
            .cursor_pointer()
            .hover(|s| s.bg(c(color::HOVER)))
            .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                // A double-click is one press.
                if ev.click_count() < 2 {
                    ws.close_snippet_menu(window, cx);
                    // One click, one host: never into the rest of a multi-input group.
                    ws.put_snippet(&id, true, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |ws, _, window, cx| {
                    ws.close_snippet_menu(window, cx);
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
                    .child(b.name.clone()),
            )
            .when(b.enter, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(ENTER_SIGN),
                )
            })
            .children(b.new.as_deref().map(sync_run::new_mark))
    }

    /// Before what a row of it does: the row goes, and with it the keyboard, if that was there.
    fn close_snippet_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.snippet_bar.menu = None;
        if (self.menu.as_ref()).is_some_and(|m| matches!(m.target, MenuTarget::SnippetButtons(_))) {
            self.menu = None;
            self.refocus_active(window, cx);
        }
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
        let all = self.snippet_buttons(window);
        let mut room = f32::from(window.viewport_size().width) - 2.0 * PAD - ICON_W - GAP;
        if strip == MAIN_STRIP && self.sidebar_open {
            room -= self.sidebar_w(window);
        }
        let shown = fit(&all, |b| b.width, room);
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
        let buttons: Vec<gpui::AnyElement> = (all.iter().take(shown).enumerate())
            .map(|(i, b)| {
                let base = button(("snippet-button", i).into())
                    .w(px(b.width))
                    .debug_selector(move || format!("snippet-button-{i}"));
                self.snippet_button(base, b, cx).into_any_element()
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
            let all = all.clone();
            icon_button("snippet-button-more", "chevron-right", tr!("More snippets")).on_click(
                cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                    let hidden = all[shown..].iter().map(|b| b.id.to_string()).collect();
                    ws.open_snippet_menu(hidden, ev, window, cx)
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
        let drawn = self.snippet_bar.drawn.borrow();
        let all = drawn.iter().flat_map(|d| d.all.iter());
        let hidden = all.filter(|b| ids.iter().any(|id| **id == *b.id));
        let rows: Vec<_> = hidden
            .enumerate()
            .map(|(i, b)| {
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
                self.snippet_button(base, b, cx)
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
        assert_eq!(fit(&[], |w: &f32| *w, 0.0), 0);
        assert_eq!(fit(&w, |w| *w, 500.0), 5, "all, and no menu");
        assert_eq!(fit(&w, |w| *w, 499.0), 4);
        assert_eq!(
            fit(&w, |w| *w, 400.0),
            3,
            "the fourth would cover the menu's button"
        );
        assert_eq!(fit(&w, |w| *w, 20.0), 0);
        for room in 0..600 {
            let room = room as f32;
            let n = fit(&w, |w| *w, room);
            let more = if n < 5 && room >= ICON_W + GAP {
                ICON_W + GAP
            } else {
                0.0
            };
            assert!(n as f32 * 100.0 + more <= room, "{room}: {n}");
        }
    }

    /// Written by hand, the list can be of any length and have an id twice.
    #[test]
    fn a_list_from_the_settings_has_no_doubles() {
        let ids = (0..500).flat_map(|i| [format!("a-{i}"), "a-0".into()]);
        let settings = crate::app_settings::Settings {
            snippet_buttons: ids.collect(),
            ..Default::default()
        };
        let bar = SnippetBar::new(&settings);
        let want: Vec<String> = (0..500).map(|i| format!("a-{i}")).collect();
        assert_eq!(
            bar.buttons, want,
            "and is not cut: some may be of removed snippets"
        );
        // More than there can be snippets.
        let most = myxterm_snippets::MAX_SNIPPETS;
        let want: Vec<String> = (0..most + 9).map(|i| format!("a-{i}")).collect();
        let bar = SnippetBar::new(&crate::app_settings::Settings {
            snippet_buttons: want.clone(),
            ..Default::default()
        });
        assert_eq!(bar.buttons.len(), most);
        assert_eq!(bar.saved(), want, "nothing is lost");
    }
}
