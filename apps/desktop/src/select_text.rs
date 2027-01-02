//! Text of the app itself that can be selected with the mouse and copied (APP-130): questions, notifications, errors.
//!
//! [`select_text`] draws a text as a plain string child does. Texts with the same `region` belong together, in the order
//! of `at`: a drag goes on from one into the next. A double click takes a word (also a host, a path or a fingerprint), a
//! third click the whole text. Ctrl+C (macOS: Command+C) copies the selection and ends it, so the next Ctrl+C is the
//! terminal's again; so does any other key or a click elsewhere end it. The right button opens a menu with Copy.
//!
//! With Settings > Terminal > "Copy on select" on, a selection made with the mouse is copied when the button is let go, as
//! in the terminal, and stays marked.
//!
//! It never takes the keyboard: that stays where it was, in the terminal or on a button.

use crate::theme::{self, c, color, size};
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, CursorStyle, Element, ElementId, EntityId, FocusHandle,
    Global, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, InteractiveElement,
    IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Point, SharedString, StatefulInteractiveElement, Styled, StyledText,
    Subscription, TextLayout, Window, WindowId, div, fill, point, px,
};
use myxterm_l10n::tr;
use std::collections::{BTreeMap, HashMap};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

/// The texts of one box: its window, the view that draws it and its name.
type Region = (WindowId, EntityId, SharedString);
/// A place in a region: which text, and the byte in it (in all of it, also in what is cut off on screen).
type Place = (usize, usize);

/// The texts that were drawn, by box and place.
type Blocks = HashMap<Region, BTreeMap<usize, Weak<Block>>>;

/// One text as it was drawn. It lives as long as it is on screen: its element state owns it.
struct Block {
    text: SharedString,
    layout: TextLayout,
    /// [`SelectText::of`].
    rows: usize,
}

impl Block {
    /// How far what is drawn is the text: all of it, or up to the "…" of a text that is cut short.
    fn same(&self) -> usize {
        let drawn = self.layout.text();
        let pairs = drawn.bytes().zip(self.text.bytes());
        pairs.take_while(|(a, b)| a == b).count()
    }

    /// The byte of the whole text for byte `at` of what is drawn. Behind the end of a text that is cut short is all the
    /// rest of it.
    fn whole(&self, at: usize) -> usize {
        let drawn = self.layout.text().len();
        if at >= drawn || (drawn != self.text.len() && at > self.same()) {
            return self.text.len();
        }
        self.text.floor_char_boundary(at)
    }

    /// The other way round.
    fn drawn(&self, at: usize) -> usize {
        let drawn = self.layout.text().len();
        if drawn != self.text.len() && at > self.same() {
            return drawn;
        }
        at.min(drawn)
    }

    /// The byte of the character at `p`.
    fn index_at(&self, p: Point<Pixels>) -> usize {
        // Exactly on the lower edge the layout looks for a line below the last one.
        let r = self.layout.bounds();
        let p = point(p.x, p.y.min(r.bottom() - px(1.0)).max(r.top()));
        match self.layout.index_for_position(p) {
            Ok(i) | Err(i) => i,
        }
    }

    /// The gap between two characters that is nearest to `p`: a selection begins and ends there.
    fn gap_at(&self, p: Point<Pixels>) -> usize {
        let i = self.index_at(p);
        let next = self.layout.text().get(i..).and_then(|t| t.chars().next());
        let Some(next) = next.map(|c| i + c.len_utf8()) else {
            return i;
        };
        let x = |i| self.layout.position_for_index(i);
        match (x(i), x(next)) {
            (Some(a), Some(b)) if a.y == b.y && p.x > a.x + (b.x - a.x) / 2.0 => next,
            _ => i,
        }
    }
}

struct Selection {
    region: Region,
    from: Place,
    to: Place,
    dragging: bool,
}

impl Selection {
    fn range(&self) -> (Place, Place) {
        (self.from.min(self.to), self.from.max(self.to))
    }

    fn is_empty(&self) -> bool {
        self.from == self.to
    }
}

/// In the key context of a PROD pane's terminal, while its program runs.
pub const PROD_TERMINAL: &str = "ProdTerminal"; // l10n: not-ui key context name

/// The right-click menu: for which texts, where, and the row that Enter takes.
struct Menu {
    region: Region,
    at: Point<Pixels>,
    row: usize,
}

/// How far beside a text (left and right, above and below) a drag can begin: nobody starts exactly on the first letter.
const NEAR: (f32, f32) = (24.0, 4.0);

/// Longer than this between two repeats no keyboard waits: Windows waits up to a second before the first one.
const REPEAT: Duration = Duration::from_millis(1200);

#[derive(Default)]
struct State {
    blocks: Blocks,
    selection: Option<Selection>,
    menu: Option<Menu>,
    /// When Ctrl+C last copied or was held on after that. The repeats of a key that is held too long don't go to the
    /// terminal, where they would interrupt a program.
    copied: Option<Instant>,
    /// What has the keyboard in each window when nothing else has: a press on a text must not put it there.
    roots: HashMap<WindowId, FocusHandle>,
    keys: Option<Subscription>,
}

impl Global for State {}

/// Texts one below the other are lines; what stands side by side, as the cells of a row, stays on one line.
fn joined(texts: impl Iterator<Item = (Bounds<Pixels>, String)>) -> String {
    let mut all = String::new();
    let mut last: Option<Bounds<Pixels>> = None;
    // A drag that begins behind the end of one text takes nothing of it.
    for (at, text) in texts.filter(|(_, t)| !t.is_empty()) {
        let beside = |b: Bounds<Pixels>| {
            // The middle of one is within the other: a cell can have more lines than the one before it.
            let level = |a: Bounds<Pixels>, b: Bounds<Pixels>| {
                a.center().y > b.top() && a.center().y < b.bottom()
            };
            at.left() >= b.right() && (level(at, b) || level(b, at))
        };
        match last {
            // `ops@` and the host are drawn as two texts, in two colours.
            Some(b) if beside(b) && all.ends_with('@') => {}
            Some(b) if beside(b) => all.push(' '),
            Some(_) => all.push('\n'),
            None => {}
        }
        all.push_str(&text);
        last = Some(at);
    }
    all
}

/// Set whenever something was copied without rows that belong to it: a long list draws only those on screen. The
/// workspace says so.
pub struct LeftOut;

impl Global for LeftOut {}

fn copy(text: String, left_out: bool, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    if left_out {
        cx.set_global(LeftOut);
    }
}

impl State {
    /// Whether rows of a long list belong to what lies between `from` and `to`, but aren't drawn.
    fn leaves_out(&self, region: &Region, from: usize, to: usize) -> bool {
        let mut texts = self.on_screen(region);
        texts.retain(|(_, b)| b.rows > 0);
        let (Some(rows), Some(to)) = (texts.first().map(|(_, b)| b.rows), row_of(to)) else {
            return false;
        };
        let (from, end) = (row_of(from).unwrap_or(0), rows - 1);
        let mut drawn = texts.iter().filter_map(|(at, _)| row_of(*at));
        let first = drawn.next();
        let last = drawn.next_back().or(first);
        from <= end && (first.is_none_or(|n| from < n) || last.is_none_or(|n| to.min(end) > n))
    }

    /// The first text of `region` that is on screen. Those before it that aren't any more are forgotten, so that every
    /// text can ask this.
    fn first(&mut self, region: &Region) -> Option<usize> {
        let blocks = self.blocks.get_mut(region)?;
        while let Some(first) = blocks.first_entry() {
            #[cfg(test)]
            tests::LOOKED.set(tests::LOOKED.get() + 1);
            if first.get().strong_count() > 0 {
                return Some(*first.key());
            }
            first.remove();
        }
        None
    }

    /// The texts of `region` that are on screen.
    fn on_screen(&self, region: &Region) -> Vec<(usize, Rc<Block>)> {
        let blocks = self.blocks.get(region).into_iter().flatten();
        blocks
            .filter_map(|(at, b)| {
                #[cfg(test)]
                tests::LOOKED.set(tests::LOOKED.get() + 1);
                Some((*at, b.upgrade()?))
            })
            .collect()
    }

    fn all_text(&self, region: &Region) -> String {
        let texts = self.on_screen(region).into_iter();
        joined(texts.map(|(_, b)| (b.layout.bounds(), b.text.to_string())))
    }

    /// The rows of the menu for `region`.
    fn rows(&self, region: &Region) -> Vec<Row> {
        match self.selected_text(region.0) {
            Some(_) => vec![Row::Copy, Row::CopyAll],
            None => vec![Row::CopyAll],
        }
    }

    /// What is selected in `window` and still on screen.
    fn selected_text(&self, window: WindowId) -> Option<String> {
        let sel = self.selection.as_ref()?;
        if sel.region.0 != window || sel.is_empty() {
            return None;
        }
        let (from, to) = sel.range();
        let mut parts = Vec::new();
        for (at, block) in self.on_screen(&sel.region) {
            if at < from.0 || at > to.0 {
                continue;
            }
            let start = if at == from.0 { from.1 } else { 0 };
            let end = if at == to.0 { to.1 } else { block.text.len() };
            // The text can have changed since: a progress line gets shorter.
            let cut = |at: usize| block.text.floor_char_boundary(at);
            let (start, end) = (cut(start), cut(end));
            let part = block.text[start.min(end)..end].to_string();
            parts.push((block.layout.bounds(), part));
        }
        let text = joined(parts.into_iter());
        (!text.is_empty()).then_some(text)
    }

    /// The place under the mouse, or the nearest one.
    fn place_at(&self, region: &Region, p: Point<Pixels>) -> Option<Place> {
        let blocks = self.on_screen(region);
        let far = |b: &Rc<Block>| {
            let r = b.layout.bounds();
            let out = |at: Pixels, low: Pixels, high: Pixels| {
                f32::from(low - at).max(f32::from(at - high)).max(0.0)
            };
            // A line above or below is farther than anything on the same line.
            out(p.y, r.top(), r.bottom()) * 10_000.0 + out(p.x, r.left(), r.right())
        };
        let near = blocks.iter().min_by(|a, b| far(&a.1).total_cmp(&far(&b.1)));
        near.map(|(at, b)| {
            let r = b.layout.bounds();
            let i = match () {
                _ if p.y < r.top() => 0,
                _ if p.y > r.bottom() => usize::MAX,
                _ => b.gap_at(p),
            };
            (*at, b.whole(i))
        })
    }
}

/// Watches the keys. Once per app; more calls do nothing.
pub fn init(cx: &mut App) {
    if cx.default_global::<State>().keys.is_some() {
        return;
    }
    let keys = cx.intercept_keystrokes(|ev, window, cx| {
        // APP-110: a text marked before the lock isn't copied from behind it.
        if crate::workspace::app_lock::locked() {
            return;
        }
        // In a PROD terminal Ctrl+C is always the program's (TERM-127); Ctrl+Shift+C copies there, too.
        let k = &ev.keystroke;
        // Not on a card over it: that is inside the terminal, with a key context of its own.
        let prod = (ev.context_stack.last()).is_some_and(|c| c.contains(PROD_TERMINAL));
        if prod && k.key == "c" && k.modifiers.control && !k.modifiers.shift {
            return;
        }
        if key(k, window, cx) {
            cx.stop_propagation();
            // Every watcher sees every key: this tells the remote desktops that it isn't for them.
            window.prevent_default();
        }
    });
    cx.default_global::<State>().keys = Some(keys);
}

/// What a key does to the menu and the selection of this window. True if it was for them alone.
fn key(k: &gpui::Keystroke, window: &mut Window, cx: &mut App) -> bool {
    if matches!(
        k.key.as_str(),
        "" | "alt" | "shift" | "control" | "platform" | "function"
    ) {
        return false;
    }
    let id = window.window_handle().window_id();
    let copy = is_copy(k, cx);
    let state = cx.default_global::<State>();
    let held = state.copied.take().is_some_and(|at| at.elapsed() < REPEAT);
    if held && copy {
        state.copied = Some(Instant::now());
        return true;
    }
    let gone = |m: &mut Menu| state_gone(&state.blocks, &m.region);
    state.menu.take_if(gone);
    let open = state.menu.as_ref().map(|m| (m.region.clone(), m.row));
    if let Some((region, row)) = open.filter(|(r, _)| r.0 == id) {
        // The open menu has the keyboard, as every menu.
        let rows = state.rows(&region);
        let step = match k.key.as_str() {
            "down" | "tab" => 1,
            "up" => rows.len() - 1,
            "enter" | "space" => {
                run_row(rows[row.min(rows.len() - 1)], window, cx);
                return true;
            }
            "escape" => {
                close_menu(window, cx);
                return true;
            }
            _ if copy => {
                run_row(rows[0], window, cx);
                cx.default_global::<State>().copied = Some(Instant::now());
                return true;
            }
            _ => return true,
        };
        if let Some(m) = &mut state.menu {
            m.row = (row + step) % rows.len();
        }
        window.refresh();
        return true;
    }
    if !state.selection.as_ref().is_some_and(|s| s.region.0 == id) {
        return false;
    }
    let copied = copy && copy_selection(window, cx);
    let state = cx.default_global::<State>();
    state.selection = None;
    state.copied = copied.then(Instant::now);
    window.refresh();
    copied
}

/// Whether nothing of `region` is on screen any more.
fn state_gone(blocks: &Blocks, region: &Region) -> bool {
    let mut texts = blocks.get(region).into_iter().flatten();
    !texts.any(|(_, b)| b.strong_count() > 0)
}

/// A key was let go: for the root of each window.
pub fn key_up(cx: &mut App) {
    cx.default_global::<State>().copied = None;
}

/// A row of the right-click menu.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Row {
    Copy,
    CopyAll,
}

fn close_menu(window: &mut Window, cx: &mut App) {
    cx.default_global::<State>().menu = None;
    window.refresh();
}

fn run_row(row: Row, window: &mut Window, cx: &mut App) {
    let state = cx.default_global::<State>();
    let region = state.menu.as_ref().map(|m| m.region.clone());
    match (row, region) {
        (Row::Copy, _) => {
            copy_selection(window, cx);
            cx.default_global::<State>().selection = None;
        }
        (Row::CopyAll, Some(region)) => {
            let text = state.all_text(&region);
            let left_out = state.leaves_out(&region, 0, usize::MAX);
            copy(text, left_out, cx);
        }
        (Row::CopyAll, None) => {}
    }
    close_menu(window, cx);
}

/// Ctrl+C, also with Shift as in a terminal (macOS: Command+C).
fn is_copy(k: &gpui::Keystroke, cx: &App) -> bool {
    k.key == "c" && k.modifiers.secondary(cx) && !k.modifiers.alt
}

/// Copies what is selected in this window. False if nothing is.
fn copy_selection(window: &Window, cx: &mut App) -> bool {
    let id = window.window_handle().window_id();
    let state = cx.default_global::<State>();
    let (Some(text), Some(sel)) = (state.selected_text(id), &state.selection) else {
        return false;
    };
    let (from, to) = sel.range();
    let left_out = state.leaves_out(&sel.region, from.0, to.0);
    copy(text, left_out, cx);
    true
}

/// For a box of `view` that has the keyboard: Ctrl+C with nothing selected copies all its texts, Ctrl+A selects them.
/// True if the key was one of these.
pub fn box_key(
    view: EntityId,
    region: impl Into<SharedString>,
    ev: &KeyDownEvent,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let k = &ev.keystroke;
    let region = (window.window_handle().window_id(), view, region.into());
    if is_copy(k, cx) {
        let text = cx.default_global::<State>().all_text(&region);
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        return true;
    }
    if k.key != "a" || !k.modifiers.secondary(cx) {
        return false;
    }
    let state = cx.default_global::<State>();
    let blocks = state.on_screen(&region);
    if let (Some((first, _)), Some((last, block))) = (blocks.first(), blocks.last()) {
        state.selection = Some(Selection {
            region,
            from: (*first, 0),
            to: (*last, block.text.len()),
            dragging: false,
        });
        window.refresh();
    }
    true
}

/// Whether something in `region` is selected or its menu is open: a notification stays that long.
pub fn in_use(region: &str, cx: &App) -> bool {
    cx.try_global::<State>().is_some_and(|s| {
        let sel = s.selection.as_ref().map(|s| &s.region);
        let menu = s.menu.as_ref().map(|m| &m.region);
        let mut both = sel.into_iter().chain(menu);
        both.any(|r| r.2 == region && !s.on_screen(r).is_empty())
    })
}

/// Tells what the window's root block tracks as its focus. For the root of each window, when it is drawn.
pub fn root(focus: Option<&FocusHandle>, window: &Window, cx: &mut App) {
    if let Some(focus) = focus {
        let id = window.window_handle().window_id();
        let roots = &mut cx.default_global::<State>().roots;
        roots.insert(id, focus.clone());
    }
}

/// The open right-click menu of this window, to be drawn above everything.
pub fn menu_box(window: &Window, cx: &mut App) -> Option<AnyElement> {
    let id = window.window_handle().window_id();
    let state = cx.default_global::<State>();
    let menu = state.menu.as_ref().filter(|m| m.region.0 == id)?;
    let (region, at, chosen) = (menu.region.clone(), menu.at, menu.row);
    if state.on_screen(&region).is_empty() {
        state.menu = None;
        return None;
    }
    let rows = state.rows(&region).into_iter().enumerate().map(|(i, row)| {
        let (id, label) = match row {
            Row::Copy => ("st-copy", tr!(ctx = "text field menu", "Copy")),
            Row::CopyAll => ("st-copy-all", tr!(ctx = "text menu", "Copy all")),
        };
        div()
            .id(id)
            .debug_selector(move || id.into())
            .role(gpui::Role::MenuItem)
            .aria_label(label)
            .aria_selected(i == chosen)
            .h(px(28.0))
            .px_2()
            .flex()
            .items_center()
            .rounded(px(size::R_MD))
            .cursor_pointer()
            .when(i == chosen, |d| d.bg(c(color::HOVER)))
            .hover(|s| s.bg(c(color::HOVER)))
            .on_click(move |_, window, cx| run_row(row, window, cx))
            .child(label)
    });
    let rows = div()
        .id("select-text-menu")
        .role(gpui::Role::Menu)
        .occlude()
        .min_w(px(160.0))
        .p_1()
        .bg(c(color::RAISED))
        .border_1()
        .border_color(c(color::BORDER))
        .rounded(px(size::R_LG))
        .shadow(theme::elevation(2))
        .font_family(theme::UI_FONT)
        .text_size(px(size::UI_TEXT))
        .text_color(c(color::TEXT))
        .on_mouse_down_out(|ev, window, cx| {
            // A press elsewhere ends the selection as it does without the menu: the next Ctrl+C is the terminal's.
            if ev.button == MouseButton::Left {
                cx.default_global::<State>().selection = None;
            }
            close_menu(window, cx);
        })
        .children(rows);
    let menu = gpui::anchored()
        .position(at)
        .snap_to_window_with_margin(px(8.0))
        .child(rows);
    Some(gpui::deferred(menu).with_priority(4).into_any_element())
}

/// The word around byte `at`: everything up to white space, without quotes, brackets and the sentence's punctuation
/// around it. So a host, a path or a fingerprint is one word.
fn word(text: &str, at: usize) -> (usize, usize) {
    let at = text.floor_char_boundary(at);
    let start = text[..at]
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(i, c)| i + c.len_utf8());
    let end = text[at..]
        .find(char::is_whitespace)
        .map_or(text.len(), |i| at + i);
    let around = |c: char| {
        "\"'()[]{}<>,;!?\u{201c}\u{201d}\u{201e}\u{2018}\u{2019}\u{ab}\u{bb}\u{2026}".contains(c)
    };
    let part = &text[start..end];
    let inner = part.trim_start_matches(around);
    let start = start + (part.len() - inner.len());
    let inner = inner.trim_end_matches(|c| around(c) || c == '.' || c == ':');
    (start, start + inner.len())
}

pub struct SelectText {
    id: ElementId,
    region: SharedString,
    at: usize,
    text: SharedString,
    styled: StyledText,
    link: bool,
    rows: usize,
}

/// A text that can be selected and copied. `region` names the box it is in, `at` its place among the box's texts.
pub fn select_text(
    region: impl Into<SharedString>,
    at: usize,
    text: impl Into<SharedString>,
) -> SelectText {
    let (region, text) = (region.into(), text.into());
    SelectText {
        id: ElementId::NamedInteger(format!("select-{region}").into(), at as u64),
        region,
        at,
        styled: StyledText::new(text.clone()),
        text,
        link: false,
        rows: 0,
    }
}

/// [`select_text`] for the texts of a page: their order is the order of the calls in the source. In a loop or in a
/// function that draws many of them, `region` or `at` has to tell them apart: use [`select_text`] there.
///
/// A function that draws one of them can be `#[track_caller]` itself: then the place where it is called counts.
#[track_caller]
pub fn page_text(region: impl Into<SharedString>, text: impl Into<SharedString>) -> SelectText {
    select_text(region, in_source(std::panic::Location::caller()), text)
}

/// A number that rises with the place in the source, with room for 10,000 texts at each. A label and its value can stand
/// on one line there.
fn in_source(place: &std::panic::Location) -> usize {
    (place.line() as usize * 1_000 + place.column().min(999) as usize) * 10_000
}

/// What lies between the places of two rows of a list.
const ROW: usize = 1_000_000_000_000;

/// The row of the text at `at`. `None`: it is one of the page's own.
fn row_of(at: usize) -> Option<usize> {
    (at / ROW).checked_sub(1)
}

/// [`page_text`] for a row of a list, rows counted from 0: behind the page's other texts, row by row, and in a row in the
/// order of the calls. One list per region; a text below the list takes the number of rows as its row.
#[track_caller]
pub fn list_text(
    region: impl Into<SharedString>,
    row: usize,
    text: impl Into<SharedString>,
) -> SelectText {
    let at = in_source(std::panic::Location::caller());
    select_text(region, (row + 1) * ROW + at, text)
}

impl SelectText {
    /// Of the texts that one [`list_text`] draws in the same row, this is number `n` (counted from 0, below 10,000).
    pub fn nth(self, n: usize) -> Self {
        let (link, rows) = (self.link, self.rows);
        SelectText {
            link,
            rows,
            ..select_text(self.region, self.at + n.min(9_999), self.text)
        }
    }

    /// The text of a link: the pointer stays the link's. Its click asks [`in_use`] first: a drag isn't a click.
    pub fn link(mut self) -> Self {
        self.link = true;
        self
    }

    /// The list has `rows` rows and draws only those on screen (`uniform_list`): what is copied without some of them is
    /// said to be. For one text of each row, and, if a row can be without one, for a text of the page.
    pub fn of(mut self, rows: usize) -> Self {
        self.rows = rows;
        self
    }

    /// The part of this text that is selected.
    fn marked(&self, region: &Region, cx: &mut App) -> Option<(usize, usize)> {
        let sel = cx.default_global::<State>().selection.as_ref()?;
        let (from, to) = sel.range();
        if sel.region != *region || sel.is_empty() || self.at < from.0 || self.at > to.0 {
            return None;
        }
        let block = Block {
            text: self.text.clone(),
            layout: self.styled.layout().clone(),
            rows: self.rows,
        };
        let start = if self.at == from.0 { from.1 } else { 0 };
        let end = if self.at == to.0 {
            to.1
        } else {
            self.text.len()
        };
        let (start, end) = (block.drawn(start), block.drawn(end));
        (start < end).then_some((start, end))
    }

    fn paint_mark(&self, (start, end): (usize, usize), window: &mut Window) {
        let layout = self.styled.layout();
        let (Some(a), Some(b)) = (
            layout.position_for_index(start),
            layout.position_for_index(end),
        ) else {
            return;
        };
        let (area, line) = (layout.bounds(), layout.line_height());
        let mut mark = |left: Pixels, right: Pixels, top: Pixels, bottom: Pixels| {
            let r = Bounds::from_corners(point(left, top), point(right, bottom));
            window.paint_quad(fill(r, c(color::SELECTED)));
        };
        if a.y == b.y {
            return mark(a.x, b.x, a.y, a.y + line);
        }
        mark(a.x, area.right(), a.y, a.y + line);
        if b.y > a.y + line {
            mark(area.left(), area.right(), a.y + line, b.y);
        }
        mark(area.left(), b.x, b.y, b.y + line);
    }

    fn watch_mouse(
        &self,
        region: Region,
        (hitbox, near): (Hitbox, Hitbox),
        block: Rc<Block>,
        window: &mut Window,
    ) {
        let at = self.at;
        let (r, b) = (region.clone(), block);
        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            let state = cx.default_global::<State>();
            if phase.capture() {
                // With the mouse at work the key was let go long ago; macOS doesn't tell for Command+C.
                state.copied = None;
                // A press ends the selection, wherever it is; one on a text then begins the next.
                if ev.button == MouseButton::Left
                    && state.menu.is_none()
                    && state.selection.as_ref().is_some_and(|s| s.region.0 == r.0)
                {
                    state.selection = None;
                    window.refresh();
                }
                return;
            }
            if !hitbox.is_hovered(window) {
                // Beside it: the nearest text begins, unless the press is on another one. Until the mouse moves this
                // is nothing, so a button there is pressed as always.
                let first = ev.button == MouseButton::Left && ev.click_count == 1;
                if first && near.is_hovered(window) && state.selection.is_none() {
                    let place = state.place_at(&r, ev.position);
                    state.selection = place.filter(|p| p.0 == at).map(|p| Selection {
                        region: r.clone(),
                        from: p,
                        to: p,
                        dragging: true,
                    });
                }
                return;
            }
            match ev.button {
                MouseButton::Left => {
                    let i = b.whole(b.gap_at(ev.position));
                    let (from, to) = match ev.click_count {
                        0 | 1 => (i, i),
                        2 => word(&b.text, b.whole(b.index_at(ev.position))),
                        _ => (0, b.text.len()),
                    };
                    state.selection = Some(Selection {
                        region: r.clone(),
                        from: (at, from),
                        to: (at, to),
                        dragging: ev.click_count < 2,
                    });
                }
                MouseButton::Right => {
                    state.menu = Some(Menu {
                        region: r.clone(),
                        at: ev.position,
                        row: 0,
                    });
                }
                _ => return,
            }
            // The keyboard stays where it is, unless something under the pointer takes it: the window's root would,
            // and then the terminal had lost it.
            let root = state.roots.get(&r.0).cloned();
            if let (Some(root), Some(was)) = (root, window.focused(cx)) {
                window.defer(cx, move |window, cx| {
                    if root.is_focused(window) && was != root {
                        window.focus(&was, cx);
                    }
                });
            }
            window.refresh();
        });
        let r = region.clone();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
            let state = cx.default_global::<State>();
            let mine = |s: &Selection| s.dragging && s.region == r;
            // One of the region's texts does it for all.
            if !phase.capture()
                || !state.selection.as_ref().is_some_and(mine)
                || state.first(&r) != Some(at)
            {
                return;
            }
            let to = state.place_at(&r, ev.position);
            if let (Some(s), Some(to)) = (state.selection.as_mut(), to) {
                if ev.pressed_button != Some(MouseButton::Left) {
                    s.dragging = false;
                } else if s.to != to {
                    s.to = to;
                    window.refresh();
                }
            }
        });
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
            let state = cx.default_global::<State>();
            if phase.capture()
                && let Some(s) = state.selection.as_mut()
                && s.region == region
            {
                s.dragging = false;
                if s.is_empty() {
                    state.selection = None;
                } else if ev.button == MouseButton::Left
                    && crate::terminal_view::copy_on_select()
                    // Not the one where it began: that can have been scrolled out of sight.
                    && state.first(&region) == Some(at)
                {
                    copy_selection(window, cx);
                }
            }
        });
    }
}

impl Element for SelectText {
    type RequestLayoutState = ();
    type PrepaintState = (Hitbox, Hitbox);

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn a11y_role(&self) -> Option<gpui::accesskit::Role> {
        Some(gpui::accesskit::Role::Label)
    }

    fn write_a11y_info(&self, node: &mut gpui::accesskit::Node) {
        node.set_value(self.text.to_string());
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.styled.request_layout(None, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> (Hitbox, Hitbox) {
        self.styled
            .prepaint(None, inspector, bounds, state, window, cx);
        let by = point(px(NEAR.0), px(NEAR.1));
        let around = Bounds::from_corners(bounds.origin - by, bounds.bottom_right() + by);
        let near = window.insert_hitbox(around, HitboxBehavior::Normal);
        (window.insert_hitbox(bounds, HitboxBehavior::Normal), near)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        hitbox: &mut (Hitbox, Hitbox),
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.text.is_empty() {
            return; // An empty cell: nothing to draw, and no empty line in what is copied.
        }
        let view = window.current_view();
        let region: Region = (
            window.window_handle().window_id(),
            view,
            self.region.clone(),
        );
        let block = Rc::new(Block {
            text: self.text.clone(),
            layout: self.styled.layout().clone(),
            rows: self.rows,
        });
        let all = &mut cx.default_global::<State>().blocks;
        all.retain(|_, b| b.values().any(|b| b.strong_count() > 0));
        let mine = all.entry(region.clone()).or_default();
        mine.insert(self.at, Rc::downgrade(&block));
        if let Some(id) = id {
            // Owned by the element's state: once it isn't drawn any more, it is gone from the region, too.
            window.with_element_state::<Rc<Block>, _>(id, |_, _| ((), block.clone()));
        }
        if let Some(marked) = self.marked(&region, cx) {
            self.paint_mark(marked, window);
        }
        if !self.link {
            window.set_cursor_style(CursorStyle::IBeam, &hitbox.0);
        }
        self.watch_mouse(region, hitbox.clone(), block, window);
        self.styled
            .paint(None, inspector, bounds, state, &mut (), window, cx);
    }
}

/// Tests: all of the text `what`, which is on screen in this window, is selected.
#[cfg(test)]
pub(crate) fn select_for_test(what: &str, window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let state = cx.default_global::<State>();
    let mut all = (state.blocks.iter()).flat_map(|(r, b)| b.iter().map(move |(at, b)| (r, at, b)));
    let (region, at) = all
        .find(|(r, _, b)| r.0 == id && b.upgrade().is_some_and(|b| b.text == what))
        .map(|(r, at, _)| (r.clone(), *at))
        .unwrap_or_else(|| panic!("not on screen: {what}"));
    state.selection = Some(Selection {
        region,
        from: (at, 0),
        to: (at, what.len()),
        dragging: false,
    });
}

/// For the tests of the pages.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use gpui::{Modifiers, VisualTestContext};

    /// "Copy all" for the box of the text `what`, which is on screen. How many lines are in the clipboard then, and whether
    /// rows were left out.
    pub(crate) fn copy_all(what: &str, cx: &mut VisualTestContext) -> (usize, bool) {
        cx.run_until_parked();
        let said = Rc::new(std::cell::Cell::new(false));
        let says = said.clone();
        let _watch = cx.update(|_, cx| cx.observe_global::<LeftOut>(move |_| says.set(true)));
        cx.update(|window, cx| {
            let state = cx.default_global::<State>();
            let mut all = state.blocks.iter();
            let has = |b: &Weak<Block>| b.upgrade().is_some_and(|b| b.text == what);
            let region = all.find(|(_, texts)| texts.values().any(has));
            state.menu = Some(Menu {
                region: region.expect(what).0.clone(),
                at: Point::default(),
                row: 0,
            });
            run_row(Row::CopyAll, window, cx);
        });
        cx.run_until_parked();
        let item = cx.read_from_clipboard();
        let text = item.and_then(|i| i.text()).unwrap_or_default();
        (text.lines().count(), said.get())
    }

    /// Marks all of the text `what`, which is on screen, with the mouse and copies it with the keys. What is in the
    /// clipboard then.
    pub(crate) fn mark_and_copy(what: &str, cx: &mut VisualTestContext) -> String {
        cx.run_until_parked();
        let (area, line) = cx.update(|_, cx| {
            let regions = cx.default_global::<State>().blocks.values();
            let block = regions
                .flat_map(BTreeMap::values)
                .filter_map(Weak::upgrade)
                .find(|b| b.text == what)
                .unwrap_or_else(|| panic!("no text to select: {what}"));
            (block.layout.bounds(), block.layout.line_height())
        });
        let from = area.origin + point(px(0.5), line / 2.0);
        let to = area.bottom_right() - point(px(0.5), line / 2.0);
        let none = Modifiers::none();
        cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
        cx.simulate_mouse_move(from, None, none);
        cx.simulate_mouse_down(from, MouseButton::Left, none);
        cx.simulate_mouse_move(to, MouseButton::Left, none);
        cx.simulate_mouse_up(to, MouseButton::Left, none);
        cx.simulate_keystrokes(crate::platform::key("cmd-c", "ctrl-shift-c"));
        cx.update(|_, cx| key_up(cx));
        let item = cx.read_from_clipboard();
        item.and_then(|i| i.text()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Modifiers, Render, TestAppContext, VisualTestContext, size};

    #[test]
    fn cells_of_a_row_stay_on_one_line() {
        let at =
            |x: f32, y: f32, w: f32, h: f32| Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        let texts = [
            (at(0.0, 0.0, 200.0, 20.0), "head"),
            (at(0.0, 30.0, 40.0, 20.0), "seq 1"),
            (at(60.0, 32.0, 40.0, 16.0), "ttl 64"),
            (at(120.0, 30.0, 40.0, 40.0), "two lines"),
            (at(0.0, 80.0, 40.0, 20.0), "seq 2"),
            (at(60.0, 80.0, 40.0, 20.0), "ops@"),
            (at(104.0, 80.0, 40.0, 20.0), "db1"),
        ];
        let texts = texts.into_iter().map(|(b, t)| (b, t.to_string()));
        assert_eq!(joined(texts), "head\nseq 1 ttl 64 two lines\nseq 2 ops@db1");
    }

    #[test]
    fn a_double_click_takes_hosts_paths_and_fingerprints_whole() {
        let t = "Key of \u{201c}ops@db-1.example:22\u{201d} is SHA256:oR5J/k+e. Path (C:\\Users\\a b), done.";
        let at = |what: &str| {
            let i = t.find(what).expect(what);
            let (a, b) = word(t, i + 2);
            &t[a..b]
        };
        assert_eq!(at("ops@db"), "ops@db-1.example:22");
        assert_eq!(at("SHA256"), "SHA256:oR5J/k+e");
        assert_eq!(at("C:"), "C:\\Users\\a");
        assert_eq!(at("done"), "done");
        assert_eq!(word("", 0), (0, 0));
        assert_eq!(word("\u{e4}\u{f6}\u{fc}", 1), (0, 6));
    }

    #[test]
    fn a_lists_texts_come_row_by_row_after_the_pages() {
        let row = |i| {
            let name = list_text("r", i, "name");
            let notes = [0, 1].map(|n| list_text("r", i, "note").nth(n).at);
            [name.at, notes[0], notes[1]]
        };
        let all = [&[page_text("r", "title").at], &row(0)[..], &row(1)[..]].concat();
        assert!(all.is_sorted_by(|a, b| a < b), "{all:?}");
    }

    thread_local! {
        /// How many texts were looked at.
        pub(super) static LOOKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    struct Box {
        focus: FocusHandle,
        texts: Vec<&'static str>,
        /// Keys that reached what has the keyboard.
        keys: Vec<String>,
    }

    impl Render for Box {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            root(Some(&self.focus), window, cx);
            let texts = self.texts.iter().enumerate();
            div()
                .size_full()
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|v, ev: &KeyDownEvent, window, cx| {
                    v.keys.push(ev.keystroke.key.clone());
                    box_key(cx.entity_id(), "box", ev, window, cx);
                }))
                .flex()
                .flex_col()
                .items_start()
                .children(texts.map(|(i, t)| {
                    let line = format!("line-{i}");
                    div()
                        .debug_selector(move || line.clone())
                        .child(select_text("box", i, *t))
                }))
                .children(menu_box(window, cx))
                .capture_key_up(|_, _, cx| key_up(cx))
        }
    }

    const TEXTS: [&str; 3] = [
        "Delete host-07?",
        "It is in DC-East.",
        "Nobody can undo this.",
    ];

    fn open(cx: &mut TestAppContext) -> (gpui::Entity<Box>, &mut VisualTestContext) {
        cx.update(init);
        let (view, cx) = cx.add_window_view(|_, cx| Box {
            focus: cx.focus_handle(),
            texts: TEXTS.to_vec(),
            keys: Vec::new(),
        });
        view.update_in(cx, |v, window, cx| window.focus(&v.focus.clone(), cx));
        cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
        cx.run_until_parked();
        (view, cx)
    }

    /// The left or right edge of line `i`, at half its height.
    fn edge(i: usize, right: bool, cx: &mut VisualTestContext) -> Point<Pixels> {
        let name: &'static str = ["line-0", "line-1", "line-2"][i];
        let b = cx.debug_bounds(name).expect("drawn");
        let x = if right {
            b.right() + px(40.0)
        } else {
            b.left() + px(0.5)
        };
        point(x, b.center().y)
    }

    fn drag(from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext) {
        let none = Modifiers::none();
        cx.simulate_mouse_move(from, None, none);
        cx.simulate_mouse_down(from, MouseButton::Left, none);
        cx.simulate_mouse_move(to, MouseButton::Left, none);
        cx.simulate_mouse_up(to, MouseButton::Left, none);
        cx.run_until_parked();
    }

    fn clipboard(cx: &mut VisualTestContext) -> String {
        let item = cx.read_from_clipboard();
        item.and_then(|i| i.text()).unwrap_or_default()
    }

    /// The key that copies on this system.
    const COPY: &str = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    };

    #[gpui::test]
    fn a_drag_goes_over_several_texts_and_is_copied_once(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let (from, to) = (edge(0, false, cx), edge(1, true, cx));
        drag(from, to, cx);
        cx.simulate_keystrokes(COPY);
        assert_eq!(clipboard(cx), "Delete host-07?\nIt is in DC-East.");
        // That key was for the selection alone, and the selection is over.
        assert_eq!(view.read_with(cx, |v, _| v.keys.len()), 0);
        cx.simulate_keystrokes("x");
        assert_eq!(view.read_with(cx, |v, _| v.keys.clone()), ["x"]);
        // Backwards is the same.
        let to = edge(1, false, cx);
        let b = cx.debug_bounds("line-2").expect("drawn");
        let from = point(b.right() - px(0.5), b.center().y);
        drag(from, to, cx);
        cx.simulate_keystrokes(COPY);
        assert_eq!(clipboard(cx), "It is in DC-East.\nNobody can undo this.");
    }

    #[gpui::test]
    fn another_key_or_click_ends_the_selection(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let (from, to) = (edge(0, false, cx), edge(0, true, cx));
        let selected = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let id = window.window_handle().window_id();
                cx.default_global::<State>().selected_text(id)
            })
        };
        drag(from, to, cx);
        assert_eq!(selected(cx).as_deref(), Some(TEXTS[0]));
        cx.simulate_keystrokes("x");
        assert_eq!(selected(cx), None);
        assert_eq!(
            view.read_with(cx, |v, _| v.keys.clone()),
            ["x"],
            "it still types"
        );
        drag(from, to, cx);
        cx.simulate_click(point(px(700.0), px(500.0)), Modifiers::none());
        assert_eq!(selected(cx), None);
        // A plain click selects nothing.
        cx.simulate_click(from, Modifiers::none());
        assert_eq!(selected(cx), None);
        // Gone from the screen: not copied either, the key goes where it belongs.
        drag(from, to, cx);
        view.update(cx, |v, cx| {
            v.texts.clear();
            v.keys.clear();
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes(COPY);
        assert_eq!(clipboard(cx), "before");
        assert_eq!(view.read_with(cx, |v, _| v.keys.clone()), ["c"]);
    }

    #[gpui::test]
    fn double_click_menu_and_the_keys_of_a_box(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        // Nothing selected: the whole message.
        cx.simulate_keystrokes(COPY);
        assert_eq!(clipboard(cx), TEXTS.join("\n"));
        // A double click takes the last word of the line, without the question mark.
        let b = cx.debug_bounds("line-0").expect("drawn");
        let at = point(b.right() - px(12.0), b.center().y);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        for click_count in [1, 2] {
            let position = at;
            let (button, modifiers) = (MouseButton::Left, Modifiers::none());
            cx.simulate_event(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count,
            });
        }
        cx.run_until_parked();
        cx.simulate_keystrokes(COPY);
        assert_eq!(clipboard(cx), "host-07");
        // The menu: nothing is selected, so it has one row.
        let press = |at: Point<Pixels>, button, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.simulate_mouse_down(at, button, Modifiers::none());
            cx.simulate_mouse_up(at, button, Modifiers::none());
            cx.run_until_parked();
        };
        press(at, MouseButton::Right, cx);
        assert!(cx.debug_bounds("st-copy").is_none());
        let all = cx.debug_bounds("st-copy-all").expect("menu").center();
        press(all, MouseButton::Left, cx);
        assert_eq!(clipboard(cx), TEXTS.join("\n"));
        assert!(cx.debug_bounds("st-copy-all").is_none(), "closed");
        // With a selection it copies that, and Escape closes it alone.
        let (from, to) = (edge(1, false, cx), edge(1, true, cx));
        drag(from, to, cx);
        press(from, MouseButton::Right, cx);
        let copy = cx.debug_bounds("st-copy").expect("menu").center();
        press(copy, MouseButton::Left, cx);
        assert_eq!(clipboard(cx), TEXTS[1]);
        press(from, MouseButton::Right, cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("st-copy-all").is_none());
        // A press beside the menu closes it and ends the selection: the next Ctrl+C copies nothing.
        drag(from, to, cx);
        press(from, MouseButton::Right, cx);
        assert!(cx.debug_bounds("st-copy").is_some());
        press(point(px(700.0), px(500.0)), MouseButton::Left, cx);
        assert!(cx.debug_bounds("st-copy-all").is_none(), "closed");
        cx.update(|window, cx| {
            let id = window.window_handle().window_id();
            assert_eq!(cx.default_global::<State>().selected_text(id), None);
        });
        // The open menu has the keys: none reaches what has the keyboard. Enter takes the row.
        view.update(cx, |v, _| v.keys.clear());
        press(from, MouseButton::Right, cx);
        cx.simulate_keystrokes("x down down enter");
        cx.run_until_parked();
        assert_eq!(clipboard(cx), TEXTS.join("\n"));
        assert!(cx.debug_bounds("st-copy-all").is_none());
        assert_eq!(view.read_with(cx, |v, _| v.keys.len()), 0);
    }

    /// A text that got shorter while it was selected is copied as it is now, and the key isn't the terminal's.
    #[gpui::test]
    fn a_text_that_changed_meanwhile_is_still_copied(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let (from, to) = (edge(0, false, cx), edge(0, true, cx));
        drag(from, to, cx);
        view.update(cx, |v, cx| {
            v.texts[0] = "\u{e4}\u{f6}";
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes(COPY);
        assert_eq!(clipboard(cx), "\u{e4}\u{f6}");
        assert_eq!(view.read_with(cx, |v, _| v.keys.len()), 0);
    }

    /// A remote desktop watches every key, too. One that was for a selection isn't for it.
    #[gpui::test]
    fn other_watchers_are_told_that_the_key_is_used(cx: &mut TestAppContext) {
        let (_, cx) = open(cx);
        let got = Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = got.clone();
        let _watch = cx.update(|_, cx| {
            cx.intercept_keystrokes(move |ev, window, _| {
                if !window.default_prevented() {
                    seen.borrow_mut().push(ev.keystroke.key.clone());
                }
            })
        });
        let (from, to) = (edge(0, false, cx), edge(0, true, cx));
        drag(from, to, cx);
        cx.simulate_keystrokes(COPY);
        assert_eq!(clipboard(cx), TEXTS[0]);
        assert!(got.borrow().is_empty());
        cx.simulate_keystrokes("x");
        assert_eq!(*got.borrow(), ["x"]);
    }

    /// Ctrl+C held a moment too long: its repeats don't go to the terminal. Pressed again, it does.
    #[gpui::test]
    fn a_held_copy_key_does_not_interrupt_a_program(cx: &mut TestAppContext) {
        let (view, cx) = open(cx);
        let (from, to) = (edge(0, false, cx), edge(0, true, cx));
        drag(from, to, cx);
        for _ in 0..4 {
            cx.simulate_keystrokes(COPY);
        }
        assert_eq!(view.read_with(cx, |v, _| v.keys.len()), 0);
        let keystroke = gpui::Keystroke::parse(COPY).expect("key");
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        cx.simulate_keystrokes(COPY);
        assert_eq!(view.read_with(cx, |v, _| v.keys.clone()), ["c"]);
    }

    /// macOS doesn't say that C was let go while Command is held: the next text marked with the mouse is copied all the same.
    #[gpui::test]
    fn the_next_text_is_copied_without_a_key_up(cx: &mut TestAppContext) {
        let (_, cx) = open(cx);
        for (i, text) in TEXTS.into_iter().enumerate() {
            let (from, to) = (edge(i, false, cx), edge(i, true, cx));
            drag(from, to, cx);
            cx.simulate_keystrokes(COPY);
            assert_eq!(clipboard(cx), text);
        }
    }

    /// 400 rows, as Local ports can have: the mouse moves during a drag, and every text is looked at a few times, not as
    /// often as there are texts.
    #[gpui::test]
    fn a_drag_over_many_texts_looks_at_each_a_few_times(cx: &mut TestAppContext) {
        const ROWS: usize = 400;
        let (view, cx) = open(cx);
        view.update(cx, |v, cx| {
            v.texts = vec!["tcp 127.0.0.1:631 cupsd"; ROWS];
            cx.notify();
        });
        cx.run_until_parked();
        let (from, to) = (edge(0, false, cx), edge(2, true, cx));
        let none = Modifiers::none();
        cx.simulate_mouse_move(from, None, none);
        cx.simulate_mouse_down(from, MouseButton::Left, none);
        LOOKED.set(0);
        cx.simulate_mouse_move(to, MouseButton::Left, none);
        let looked = LOOKED.get();
        assert!((ROWS..4 * ROWS).contains(&looked), "{looked}");
        cx.simulate_mouse_up(to, MouseButton::Left, none);
        cx.simulate_keystrokes(COPY);
        assert_eq!(clipboard(cx).lines().count(), 3);
    }

    /// A list of 100 rows draws the five on screen. What is copied without rows that belong to it is said to be, also with
    /// "Copy on select" and when the row where the selection began is out of sight.
    #[gpui::test]
    fn rows_that_are_not_drawn_are_not_left_out_silently(cx: &mut TestAppContext) {
        struct Long(gpui::UniformListScrollHandle);
        impl Render for Long {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let rows = gpui::uniform_list("rows", 100, |range, _, _| {
                    let row = |i| list_text("long", i, format!("row {i}")).of(100);
                    range
                        .map(|i| div().h(px(20.0)).child(row(i)))
                        .collect::<Vec<_>>()
                });
                let title = div().h(px(20.0)).child(page_text("long", "title"));
                let rows = rows.h(px(100.0)).track_scroll(&self.0);
                div().w(px(300.0)).child(title).child(rows)
            }
        }
        cx.update(init);
        let scroll = gpui::UniformListScrollHandle::new();
        let (view, cx) = cx.add_window_view(|_, _| Long(scroll.clone()));
        cx.run_until_parked();
        let said = Rc::new(std::cell::Cell::new(0));
        let says = said.clone();
        let _watch =
            cx.update(|_, cx| cx.observe_global::<LeftOut>(move |_| says.set(says.get() + 1)));
        let none = Modifiers::none();
        // From line `a` to line `b` on screen, the title is line 0; meanwhile the list scrolls to row `to`.
        let mark = |a: usize, b: usize, to: usize, cx: &mut VisualTestContext| {
            let at = |line: usize, x: f32| point(px(x), px(20.0 * line as f32 + 10.0));
            scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            cx.simulate_mouse_move(at(a, 0.5), None, none);
            cx.simulate_mouse_down(at(a, 0.5), MouseButton::Left, none);
            cx.simulate_mouse_move(at(a + 1, 200.0), MouseButton::Left, none);
            scroll.scroll_to_item(to, gpui::ScrollStrategy::Top);
            view.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            cx.simulate_mouse_move(at(b, 200.0), MouseButton::Left, none);
            cx.simulate_mouse_up(at(b, 200.0), MouseButton::Left, none);
            cx.run_until_parked();
        };
        let copied = |cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(COPY);
            cx.update(|_, cx| key_up(cx));
            cx.run_until_parked();
            (clipboard(cx), said.replace(0))
        };
        mark(0, 3, 0, cx);
        assert_eq!(
            copied(cx),
            ("title\nrow 0\nrow 1\nrow 2".into(), 0),
            "all of it"
        );
        // It began in row 1, which is out of sight at the end.
        mark(2, 2, 50, cx);
        assert_eq!(copied(cx), ("row 50\nrow 51".into(), 1));
        // Between the title and the first row that is drawn are fifty.
        mark(0, 1, 50, cx);
        assert_eq!(copied(cx), ("title\nrow 50".into(), 1));
        assert!(testing::copy_all("title", cx).1);
        said.set(0);
        // With "Copy on select".
        crate::terminal_view::set_copy_on_select(true);
        cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
        mark(1, 2, 10, cx);
        assert_eq!((clipboard(cx), said.get()), ("row 10\nrow 11".into(), 1));
        crate::terminal_view::set_copy_on_select(false);
    }

    /// A text that is cut short with an ellipsis is copied whole.
    #[gpui::test]
    fn a_text_that_is_cut_short_is_copied_whole(cx: &mut TestAppContext) {
        struct Narrow;
        impl Render for Narrow {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .debug_selector(|| "narrow".into())
                    .w(px(120.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(select_text("narrow", 0, LONG))
            }
        }
        const LONG: &str = "Couldn't connect to server.example: nobody answered on port 22.";
        cx.update(init);
        let (_, cx) = cx.add_window_view(|_, _| Narrow);
        cx.run_until_parked();
        let b = cx.debug_bounds("narrow").expect("drawn");
        let y = b.top() + px(10.0);
        let from = point(b.left() + px(0.5), y);
        drag(from, point(b.right() + px(50.0), y), cx);
        cx.simulate_keystrokes(COPY);
        assert_eq!(clipboard(cx), LONG);
        cx.update(|_, cx| key_up(cx));
        // A word that is cut, too.
        let at = point(b.right() - px(20.0), y);
        for click_count in [1, 2] {
            let (button, modifiers) = (MouseButton::Left, Modifiers::none());
            cx.simulate_event(MouseDownEvent {
                button,
                position: at,
                modifiers,
                click_count,
                first_mouse: false,
            });
        }
        cx.simulate_keystrokes(COPY);
        let word = clipboard(cx);
        assert!(
            LONG.split(' ').any(|w| w.trim_end_matches(':') == word),
            "{word}"
        );
    }
}
