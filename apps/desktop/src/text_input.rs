//! Single-line text field: selection, clipboard, IME (marked text), mouse selection.
//!
//! Adapted from GPUI's `examples/input.rs` (Zed Industries, Apache-2.0, rev 46375fb), restyled with MyXterm tokens,
//! made single-line safe (control characters dropped, length capped) and emitting [`InputEvent::Changed`].

use std::ops::Range;

use crate::theme::{self, c, color, size};
use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    ShapedLine, SharedString, Style, TextRun, UTF16Selection, UnderlineStyle, Window, actions, div,
    fill, point, prelude::*, px, relative, size as gsize,
};
use myxterm_l10n::tr;
use unicode_segmentation::*;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectToStart,
        SelectToEnd,
        SelectAll,
        Home,
        End,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
        OpenMenu,
        MenuUp,
        MenuDown,
        MenuConfirm,
        MenuDismiss,
        MenuNoop,
        WordLeft,
        WordRight,
        DeleteWordLeft,
        DeleteToStart,
    ]
);

const CONTEXT: &str = "TextInput";
/// The field's right-click menu while it is open (issue #332). The keyboard stays in the field (its owners watch its
/// focus: a rename commits on blur, Fable M1); while the menu is open the field's context also names the menu, and
/// the menu's bindings, registered after the field's, win over them.
pub(crate) const MENU_CONTEXT: &str = "TextInputMenu";
const CONTEXT_WITH_MENU: &str = "TextInput TextInputMenu";
/// A name or path of the Files panel and the Commander ([`TextInput::names`]): a text field with keys of its own.
const NAME_CONTEXT: &str = "NameField";
const CONTEXT_OF_NAMES: &str = "TextInput NameField";

/// A row of a text field's right-click menu (issue #332).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuRow {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

const MENU_ROWS: [MenuRow; 4] = [
    MenuRow::Cut,
    MenuRow::Copy,
    MenuRow::Paste,
    MenuRow::SelectAll,
];

impl MenuRow {
    /// Cut and Copy need a selection, Select all some text; Paste is always offered (the clipboard is read only
    /// when it runs).
    fn enabled(self, has_selection: bool, has_text: bool) -> bool {
        match self {
            MenuRow::Cut | MenuRow::Copy => has_selection,
            MenuRow::Paste => true,
            MenuRow::SelectAll => has_text,
        }
    }
}

/// The panel of a field's menu, without its rows and without what closes it. The password field has the same one.
pub(crate) fn menu_panel() -> gpui::Stateful<gpui::Div> {
    div()
        .id("text-input-menu")
        .role(gpui::Role::Menu)
        // A menu in the UI font, also under a monospace field.
        .font_family(theme::UI_FONT)
        .aria_label(tr!(ctx = "text field menu name", "Edit"))
        .occlude()
        .min_w(px(180.0))
        .p_1()
        .bg(c(color::RAISED))
        .border_1()
        .border_color(c(color::BORDER))
        .rounded(px(size::R_LG))
        .shadow(theme::elevation(2))
        .flex()
        .flex_col()
}

/// One row of a field's menu, without its click.
pub(crate) fn menu_row(
    id: &'static str,
    label: &'static str,
    keys: &'static str,
    on: bool,
    current: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .role(gpui::Role::MenuItem)
        .aria_label(label)
        .aria_keyshortcuts(keys)
        .aria_selected(current)
        .when(current, |d| d.aria_active_descendant())
        .when(!on, |d| {
            d.aria_description(tr!(ctx = "text field menu", "Unavailable"))
        })
        .h(px(28.0))
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(size::R_MD))
        .text_size(px(size::UI_TEXT))
        .text_color(c(color::TEXT))
        // Greyed, not hidden: the menu keeps its shape.
        .when(!on, |d| d.opacity(0.45))
        .when(current, |d| d.bg(c(color::HOVER)))
        .when(on, |d| d.cursor_pointer().hover(|s| s.bg(c(color::HOVER))))
        .child(div().flex_1().whitespace_nowrap().child(label))
        .child(crate::workspace::menu_shortcut(keys))
}

/// The menu at `at`, above everything (a dialog's field can sit near the window's edge).
pub(crate) fn menu_layer(at: Point<Pixels>, panel: impl IntoElement) -> gpui::Deferred {
    gpui::deferred(
        gpui::anchored()
            .position(at)
            .snap_to_window_with_margin(px(8.0))
            .child(panel),
    )
    .with_priority(3)
}

/// The next enabled row from `from` in direction `step` (+1 / -1), wrapping; `from` itself when no other is.
fn step_row(from: usize, step: isize, enabled: &[bool]) -> usize {
    let n = enabled.len() as isize;
    let mut i = from as isize;
    for _ in 0..n {
        i = (i + step).rem_euclid(n);
        if enabled[i as usize] {
            return i as usize;
        }
    }
    from
}

/// Start of the word before `at` in a name or path: separators, spaces and punctuation end a word.
fn prev_word(text: &str, at: usize) -> usize {
    let sep = |ch: char| !ch.is_alphanumeric();
    let word = text[..at].trim_end_matches(sep);
    word.char_indices()
        .rev()
        .find(|&(_, ch)| sep(ch))
        .map_or(0, |(i, ch)| i + ch.len_utf8())
}

/// End of the word after `at`.
fn next_word(text: &str, at: usize) -> usize {
    let sep = |ch: char| !ch.is_alphanumeric();
    let after = &text[at..];
    let skipped = after.len() - after.trim_start_matches(sep).len();
    after[skipped..]
        .char_indices()
        .find(|&(_, ch)| sep(ch))
        .map_or(text.len(), |(i, _)| at + skipped + i)
}

/// Only the focused field shows its selection (issue #351): a field the focus left keeps its selection for when it
/// comes back, but doesn't draw it, so several fields never look selected at once while Copy takes only the focused
/// one's. An unfocused field draws no caret either.
fn shows_selection(focused: bool, selected: &Range<usize>) -> bool {
    focused && !selected.is_empty()
}

/// Key bindings scoped to focused text fields (they win over the app-wide ones while a field has focus).
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(key_bindings());
}

pub fn key_bindings() -> Vec<KeyBinding> {
    let k = Some(CONTEXT);
    let mut b = vec![
        KeyBinding::new("backspace", Backspace, k),
        KeyBinding::new("delete", Delete, k),
        KeyBinding::new("left", Left, k),
        KeyBinding::new("right", Right, k),
        KeyBinding::new("shift-left", SelectLeft, k),
        KeyBinding::new("shift-right", SelectRight, k),
        KeyBinding::new(crate::platform::key("cmd-a", "ctrl-a"), SelectAll, k),
        KeyBinding::new(crate::platform::key("cmd-v", "ctrl-v"), Paste, k),
        KeyBinding::new(crate::platform::key("cmd-c", "ctrl-c"), Copy, k),
        KeyBinding::new(crate::platform::key("cmd-x", "ctrl-x"), Cut, k),
        KeyBinding::new("home", Home, k),
        KeyBinding::new("end", End, k),
        KeyBinding::new(crate::platform::key("cmd-left", "ctrl-left"), Home, k),
        KeyBinding::new(crate::platform::key("cmd-right", "ctrl-right"), End, k),
        // RC1 S5.02: in a field ⌘⇧← / ⌘⇧→ select to the line's ends (the app's Move tab shortcut is off in fields),
        // so typed text then replaces the selection. Shift+Home/End everywhere.
        KeyBinding::new("shift-home", SelectToStart, k),
        KeyBinding::new("shift-end", SelectToEnd, k),
        KeyBinding::new(
            crate::platform::key("cmd-shift-left", "ctrl-shift-left"),
            SelectToStart,
            k,
        ),
        KeyBinding::new(
            crate::platform::key("cmd-shift-right", "ctrl-shift-right"),
            SelectToEnd,
            k,
        ),
        KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, k),
    ];
    if !crate::platform::IS_MAC {
        // Issue #332: the Windows and Linux clipboard keys (CUA) in every field, as in the terminal and the Files
        // panel's fields. Without these only the app-wide Shift+Insert / Ctrl+Insert matched, the terminal's Paste
        // and Copy, which a field doesn't handle. Not on macOS, which has no Insert key convention.
        b.extend([
            KeyBinding::new("shift-insert", Paste, k),
            KeyBinding::new("ctrl-insert", Copy, k),
            KeyBinding::new("shift-delete", Cut, k),
            // The terminal's paste chord pastes into a field too, instead of reaching the terminal behind it
            // (issue #302 M4: a field on the paste card).
            KeyBinding::new("ctrl-shift-v", Paste, k),
        ]);
    }
    // Names and paths: words, and what a list's user presses without letting go of Shift or Ctrl. After the field's own
    // keys, so they win over them.
    let n = Some(NAME_CONTEXT);
    b.extend([
        KeyBinding::new("up", Home, n),
        KeyBinding::new("down", End, n),
        KeyBinding::new("shift-backspace", Backspace, n),
        KeyBinding::new(crate::platform::key("alt-left", "ctrl-left"), WordLeft, n),
        KeyBinding::new(
            crate::platform::key("alt-right", "ctrl-right"),
            WordRight,
            n,
        ),
        KeyBinding::new(
            crate::platform::key("alt-backspace", "ctrl-backspace"),
            DeleteWordLeft,
            n,
        ),
        KeyBinding::new(crate::platform::key("alt-delete", "ctrl-delete"), Delete, n),
    ]);
    if crate::platform::IS_MAC {
        b.push(KeyBinding::new("cmd-backspace", DeleteToStart, n));
    } else {
        b.push(KeyBinding::new("ctrl-shift-c", Copy, n));
    }
    // Issue #332: Shift+F10 opens a field's menu (the Menu key too: a key listener, its name differs by OS).
    b.push(KeyBinding::new("shift-f10", OpenMenu, k));
    // A password field's menu has one row, Paste, and the same keys.
    b.push(KeyBinding::new("shift-f10", OpenMenu, Some("SecureInput")));
    let m = Some(MENU_CONTEXT);
    b.extend([
        KeyBinding::new("up", MenuUp, m),
        KeyBinding::new("shift-tab", MenuUp, m),
        KeyBinding::new("down", MenuDown, m),
        KeyBinding::new("tab", MenuDown, m),
        KeyBinding::new("enter", MenuConfirm, m),
        KeyBinding::new("space", MenuConfirm, m),
        KeyBinding::new("escape", MenuDismiss, m),
        KeyBinding::new("shift-f10", MenuDismiss, m),
    ]);
    // While the menu is open the field's editing keys do nothing (as in a native menu): without these the field's
    // own bindings, one context up, would delete or move the caret under the open menu.
    b.extend(
        [
            "backspace",
            "delete",
            "left",
            "right",
            "home",
            "end",
            "shift-left",
            "shift-right",
            "shift-home",
            "shift-end",
        ]
        .map(|key| KeyBinding::new(key, MenuNoop, m)),
    );
    b
}

pub enum InputEvent {
    Changed,
}

impl EventEmitter<InputEvent> for TextInput {}

/// Whether text may go into the field now (see [`TextInput::gated`]).
type Gate = Box<dyn Fn(&App) -> bool>;

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    /// Asked before any text goes in: typed, pasted, composed by an input method or from the field's menu.
    gate: Option<Gate>,
    /// How far the text is scrolled left so the caret stays in view (a value longer than the field; issue #302 M3).
    scroll_x: Pixels,
    is_selecting: bool,
    mono: bool,
    max_len: usize,
    first_line_paste: bool,
    /// See [`TextInput::names`].
    names: bool,
    /// No box of its own: the caller draws the field (search fields with an icon and a clear button).
    bare: bool,
    /// Text size in px (13 everywhere except the palette's 15 px input row, R3 P2).
    text_px: f32,
    /// Focus arrived by keyboard: draw the 2 px ring as well as the accent border (DES-007 §5: the ring is for
    /// keyboard focus; a click or an automatic focus shows the 1 px accent border only, R3 C5).
    ring: bool,
    was_focused: bool,
    /// Accessible name and description, for a field whose meaning isn't in a visible label next to it (a
    /// keyboard-interactive answer, BUG-180): (name, description).
    a11y: Option<(SharedString, SharedString)>,
    /// Issue #332: the open right-click menu's window position and its highlighted row.
    menu: Option<Point<Pixels>>,
    menu_cursor: usize,
}

/// Gap between the caret and the placeholder's first glyph (R3 P9: the caret must not sit on the "T" of "Type").
const PLACEHOLDER_INSET: f32 = 4.0;

impl TextInput {
    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx)
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_to_start(&mut self, _: &SelectToStart, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(0, window, cx);
    }

    fn select_to_end(&mut self, _: &SelectToEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.content.len(), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        // Its shortcut under an open menu runs it and closes the menu, as a native one does.
        self.menu = None;
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                window.play_system_bell();
                return;
            }
            self.select_to(prev, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                window.play_system_bell();
                return;
            }
            self.select_to(next, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn word_left(&mut self, _: &WordLeft, window: &mut Window, cx: &mut Context<Self>) {
        let to = match self.selected_range.is_empty() {
            true => prev_word(&self.content, self.cursor_offset()),
            false => self.selected_range.start,
        };
        self.move_to(to, window, cx);
    }

    fn word_right(&mut self, _: &WordRight, window: &mut Window, cx: &mut Context<Self>) {
        let to = match self.selected_range.is_empty() {
            true => next_word(&self.content, self.cursor_offset()),
            false => self.selected_range.end,
        };
        self.move_to(to, window, cx);
    }

    fn delete_word_left(
        &mut self,
        _: &DeleteWordLeft,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selected_range.is_empty() {
            self.select_to(prev_word(&self.content, self.cursor_offset()), window, cx);
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete_to_start(&mut self, _: &DeleteToStart, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(0, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The whole box is the click target (owner review 2026-11-30: a click on the placeholder side of a field did
        // nothing): the field focuses itself and keeps the press, so a clickable row, card or pane around it (an RDP
        // view, a list row) can't take the focus straight back in the same click.
        window.focus(&self.focus_handle, cx);
        cx.stop_propagation();
        self.is_selecting = true;
        window.request_virtual_keyboard();

        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), window, cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn show_character_palette(
        &mut self,
        _: &ShowCharacterPalette,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        // Its shortcut under an open menu runs it and closes the menu, as a native one does.
        self.menu = None;
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = if self.first_line_paste {
                // A paste can never smuggle a second line (UI_SPEC §15 paste-to-connect).
                text.lines().next().unwrap_or("").trim().to_string()
            } else if self.names {
                // Spaces can be meant: " (copy)" goes into the middle of a name.
                text.lines().next().unwrap_or("").to_string()
            } else {
                text.replace('\n', " ")
            };
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        // Its shortcut under an open menu runs it and closes the menu, as a native one does.
        self.menu = None;
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.fit_range(self.selected_range.clone())].to_string(),
            ));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        // Its shortcut under an open menu runs it and closes the menu, as a native one does.
        self.menu = None;
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.fit_range(self.selected_range.clone())].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    /// Issue #332: a right click focuses the field; outside the selection it also moves the caret there (inside, the
    /// selection stays, so Copy and Cut act on it); then the menu opens at the pointer.
    fn on_right_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        cx.stop_propagation();
        let at = self.index_for_mouse_position(event.position);
        if self.selected_range.is_empty()
            || at < self.selected_range.start
            || at > self.selected_range.end
        {
            self.move_to(at, window, cx);
        }
        self.open_menu_at(event.position, window, cx);
    }

    /// Shift+F10 (Windows and Linux): the menu at the field's left edge, below the text.
    fn open_menu(&mut self, _: &OpenMenu, window: &mut Window, cx: &mut Context<Self>) {
        let at = self
            .last_bounds
            .map(|b| point(b.left(), b.bottom()))
            .unwrap_or_default();
        self.open_menu_at(at, window, cx);
    }

    fn menu_enabled(&self) -> [bool; 4] {
        let (sel, text) = (!self.selected_range.is_empty(), !self.content.is_empty());
        MENU_ROWS.map(|r| r.enabled(sel, text))
    }

    fn open_menu_at(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = Some(at);
        // The likely row first: Copy with a selection, Paste without.
        let want = if self.selected_range.is_empty() {
            MenuRow::Paste
        } else {
            MenuRow::Copy
        };
        self.menu_cursor = MENU_ROWS.iter().position(|r| *r == want).unwrap_or(0);
        // The keyboard stays in the field (no blur for its owner); the field's key context names the menu now.
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn menu_up(&mut self, _: &MenuUp, _: &mut Window, cx: &mut Context<Self>) {
        self.menu_cursor = step_row(self.menu_cursor, -1, &self.menu_enabled());
        cx.notify();
    }

    fn menu_down(&mut self, _: &MenuDown, _: &mut Window, cx: &mut Context<Self>) {
        self.menu_cursor = step_row(self.menu_cursor, 1, &self.menu_enabled());
        cx.notify();
    }

    fn menu_confirm(&mut self, _: &MenuConfirm, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(row) = MENU_ROWS.get(self.menu_cursor).copied() {
            self.run_menu_row(row, window, cx);
        }
    }

    fn menu_dismiss(&mut self, _: &MenuDismiss, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(window, cx);
    }

    /// Runs a menu row on this field: the same code as its shortcut. A disabled row does nothing.
    fn run_menu_row(&mut self, row: MenuRow, window: &mut Window, cx: &mut Context<Self>) {
        let i = MENU_ROWS.iter().position(|r| *r == row).unwrap_or(0);
        if !self.menu_enabled()[i] {
            return;
        }
        self.close_menu(window, cx);
        match row {
            MenuRow::Cut => self.cut(&Cut, window, cx),
            MenuRow::Copy => self.copy(&Copy, window, cx),
            MenuRow::Paste => self.paste(&Paste, window, cx),
            MenuRow::SelectAll => self.select_all(&SelectAll, window, cx),
        }
    }

    /// The open menu, drawn above everything (a dialog's field can sit near the window's edge).
    fn menu_box(&self, at: Point<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let enabled = self.menu_enabled();
        let mut rows = menu_panel().on_mouse_down_out(cx.listener(|input, _, _, cx| {
            // The field still has the keyboard; the click's own target takes it if it is focusable.
            input.menu = None;
            cx.notify();
        }));
        for (i, row) in MENU_ROWS.into_iter().enumerate() {
            let (id, label, keys) = match row {
                MenuRow::Cut => (
                    "tim-cut",
                    tr!(ctx = "text field menu", "Cut"),
                    crate::platform::key("⌘X", "Ctrl+X"),
                ),
                MenuRow::Copy => (
                    "tim-copy",
                    tr!(ctx = "text field menu", "Copy"),
                    crate::platform::key("⌘C", "Ctrl+C"),
                ),
                MenuRow::Paste => (
                    "tim-paste",
                    tr!(ctx = "text field menu", "Paste"),
                    crate::platform::key("⌘V", "Ctrl+V"),
                ),
                MenuRow::SelectAll => (
                    "tim-select-all",
                    tr!(ctx = "text field menu", "Select all"),
                    crate::platform::key("⌘A", "Ctrl+A"),
                ),
            };
            let on = enabled[i];
            let current = on && i == self.menu_cursor;
            rows = rows.child(menu_row(id, label, keys, on, current).when(on, |d| {
                d.on_click(
                    cx.listener(move |input, _, window, cx| input.run_menu_row(row, window, cx)),
                )
            }));
        }
        menu_layer(at, rows)
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }

        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        // The layout is the one last painted: if the value changed since (set by the app between two frames), its
        // index can lie past the end. Never hand out an offset the value doesn't have (crash seen on Windows, RC-0.1.5).
        self.fit(line.closest_index_for_x(position.x - bounds.left() + self.scroll_x))
    }

    /// `offset` moved into the value: at most its length and on a character boundary.
    fn fit(&self, offset: usize) -> usize {
        let mut o = offset.min(self.content.len());
        while !self.content.is_char_boundary(o) {
            o -= 1;
        }
        o
    }

    /// `r` moved into the value (see [`Self::fit`]), start never past end.
    fn fit_range(&self, r: Range<usize>) -> Range<usize> {
        let end = self.fit(r.end);
        self.fit(r.start.min(end))..end
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;

        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }

        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;

        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }

        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Typing under an open menu closes it (Fable S on #332); the text goes into the field.
        self.menu = None;
        if !self.lets_in(cx) {
            return;
        }
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let range = self.fit_range(range);
        // Nothing but control characters (a Tab or Enter that comes as text): that is no reason to delete a selection.
        if self.marked_range.is_none()
            && !new_text.is_empty()
            && new_text.chars().all(char::is_control)
        {
            return;
        }
        // Single-line field: control characters (newlines from a paste, tabs) never enter the value; length is capped.
        let room = self
            .max_len
            .saturating_sub(self.content.len() - (range.end - range.start));
        let mut clean = String::new();
        for ch in new_text.chars().filter(|c| !c.is_control()) {
            if clean.len() + ch.len_utf8() > room {
                break;
            }
            clean.push(ch);
        }
        let new_text = clean.as_str();

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.lets_in(cx) {
            return;
        }
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let range = self.fit_range(range);
        let clean: String = new_text.chars().filter(|c| !c.is_control()).collect();
        let new_text = clean.as_str();

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..])
                .into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;

        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let last_layout = self.last_layout.as_ref()?;
        if last_layout.text != self.content {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        let range = range.start..range.end;
        Some(Bounds::from_corners(
            point(
                bounds.left() + last_layout.x_for_index(range.start) - self.scroll_x,
                bounds.top(),
            ),
            point(
                bounds.left() + last_layout.x_for_index(range.end) - self.scroll_x,
                bounds.bottom(),
            ),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let line_point = self.last_bounds?.localize(&point)?;
        let last_layout = self.last_layout.as_ref()?;

        if last_layout.text != self.content {
            return None;
        }
        let utf8_index = last_layout.closest_index_for_x(line_point.x + self.scroll_x);
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

/// The scroll that keeps the caret at `caret` (from the text's start) inside a field `width` wide, moving as little as
/// possible from `scroll`; never past the text's end, never negative.
fn follow_caret(scroll: Pixels, caret: Pixels, text_width: Pixels, width: Pixels) -> Pixels {
    let room = (width - px(2.)).max(px(0.));
    let mut s = scroll;
    if caret - s > room {
        s = caret - room;
    }
    if caret < s {
        s = caret;
    }
    let max = (text_width - room).max(px(0.));
    s.max(px(0.)).min(max.max(caret - room))
}

struct PrepaintState {
    line: Option<ShapedLine>,
    scroll_x: Pixels,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        crate::reveal::field(&input.focus_handle, bounds, window);
        let content = input.content.clone();
        let selected_range = input.selected_range.start..input.selected_range.end;
        let cursor = input.cursor_offset();
        let marked = input.marked_range.as_ref().map(|r| r.start..r.end);
        let style = window.text_style();

        let (display_text, text_color) = if content.is_empty() {
            let hidden = input.names && input.focus_handle.is_focused(window);
            let text = if hidden {
                SharedString::default()
            } else {
                input.placeholder.clone()
            };
            (text, c(color::TEXT_TERTIARY))
        } else {
            (content, style.color)
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = if let Some(marked_range) = marked.as_ref() {
            vec![
                TextRun {
                    len: marked_range.start,
                    ..run.clone()
                },
                TextRun {
                    len: marked_range.end - marked_range.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: display_text.len() - marked_range.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect()
        } else {
            vec![run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);

        let cursor_pos = line.x_for_index(cursor);
        // A value wider than the field scrolls so the caret stays in view (issue #302 M3); the placeholder never
        // scrolls.
        let scroll = if input.content.is_empty() {
            px(0.)
        } else {
            follow_caret(input.scroll_x, cursor_pos, line.width, bounds.size.width)
        };
        let left = bounds.left() - scroll;
        let focused = input.focus_handle.is_focused(window);
        let (selection, cursor) = if !shows_selection(focused, &selected_range) {
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(left + cursor_pos, bounds.top()),
                        gsize(px(2.), bounds.bottom() - bounds.top()),
                    ),
                    c(color::ACCENT),
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(left + line.x_for_index(selected_range.start), bounds.top()),
                        point(left + line.x_for_index(selected_range.end), bounds.bottom()),
                    ),
                    c(color::SELECTED),
                )),
                None,
            )
        };
        PrepaintState {
            line: Some(line),
            scroll_x: scroll,
            cursor,
            selection,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        myxterm_ui_scale::handle_input(
            window,
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let Some(line) = prepaint.line.take() else {
            return;
        };
        let scroll = prepaint.scroll_x;
        // Scrolled text is clipped to the field (the caret's 2 px included).
        let mask = gpui::ContentMask {
            bounds: Bounds::from_corners(
                bounds.origin,
                point(bounds.right() + px(2.), bounds.bottom()),
            ),
        };
        window.with_content_mask(Some(mask), |window| {
            if let Some(selection) = prepaint.selection.take() {
                window.paint_quad(selection)
            }
            // The placeholder starts a few px right of the caret so the caret never covers its first glyph (R3 P9).
            let origin = if self.input.read(cx).content.is_empty() {
                point(bounds.origin.x + px(PLACEHOLDER_INSET), bounds.origin.y)
            } else {
                point(bounds.origin.x - scroll, bounds.origin.y)
            };
            let _ = line.paint(
                origin,
                window.line_height(),
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            );

            if focus_handle.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });

        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
            input.scroll_x = scroll;
        });
    }
}

impl TextInput {
    pub fn new(placeholder: &str, value: &str, cx: &mut Context<Self>) -> TextInput {
        let content: SharedString = value.to_string().into();
        let end = content.len();
        TextInput {
            // Tab reaches it, in the order the page is drawn (pages with an order of their own don't ask).
            focus_handle: cx.focus_handle().tab_stop(true),
            content,
            placeholder: placeholder.to_string().into(),
            selected_range: end..end,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            gate: None,
            scroll_x: px(0.),
            is_selecting: false,
            mono: false,
            max_len: 1024,
            first_line_paste: false,
            names: false,
            bare: false,
            text_px: size::UI_TEXT,
            ring: false,
            was_focused: false,
            a11y: None,
            menu: None,
            menu_cursor: 0,
        }
    }

    /// The name a screen reader says for this field, and a description it reads after it.
    pub fn accessible(
        mut self,
        name: impl Into<SharedString>,
        description: impl Into<SharedString>,
    ) -> Self {
        self.a11y = Some((name.into(), description.into()));
        self
    }

    /// Text, caret and selection only; the parent draws the box and its focus state.
    pub fn bare(mut self) -> Self {
        self.bare = true;
        self
    }

    /// Text size in px (default 13).
    pub fn text_px(mut self, px: f32) -> Self {
        self.text_px = px;
        self
    }

    /// Monospace text (hosts, paths, commands).
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    /// Returns the text and clears the field: a visible one-time answer (a keyboard-interactive prompt the server asked
    /// to echo). Passwords and passphrases are never typed here; they go into [`crate::secure_input::SecureInput`].
    pub fn take_text(&mut self, cx: &mut Context<Self>) -> String {
        let text = self.content.to_string();
        self.content = SharedString::default();
        self.selected_range = 0..0;
        self.marked_range = None;
        self.last_layout = None;
        cx.notify();
        text
    }

    /// Text goes in only while `gate` says so, whichever way it comes: a key binding's paste runs before any key
    /// listener, and composed text comes without a key (review ASK_USER_465 R2 M1).
    pub fn gated(mut self, gate: impl Fn(&App) -> bool + 'static) -> Self {
        self.gate = Some(Box::new(gate));
        self
    }

    fn lets_in(&self, cx: &mut Context<Self>) -> bool {
        let ok = !crate::held_key::rests(cx) && self.gate.as_ref().is_none_or(|g| g(cx));
        if !ok {
            cx.notify();
        }
        ok
    }

    /// Paste keeps only the first line (connection fields).
    pub fn first_line_paste(mut self) -> Self {
        self.first_line_paste = true;
        self
    }

    /// A name or path of the Files panel and the Commander: word-wise keys, a paste keeps its first line as it is, the
    /// placeholder goes when the field has the keyboard, and Tab doesn't come by.
    pub fn names(mut self) -> Self {
        self.names = true;
        self.focus_handle = self.focus_handle.tab_stop(false);
        self
    }

    pub fn max_len(mut self, n: usize) -> Self {
        self.max_len = n;
        self
    }

    pub fn text(&self) -> String {
        self.content.to_string()
    }

    /// Where the field's text line was drawn in the last frame (window coordinates), if it was drawn.
    pub fn painted_bounds(&self) -> Option<Bounds<Pixels>> {
        self.last_bounds
    }

    pub fn set_text(&mut self, value: &str, cx: &mut Context<Self>) {
        self.content = value.to_string().into();
        let end = self.content.len();
        self.selected_range = end..end;
        self.marked_range = None;
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    /// Takes away the text behind the caret (or the end of the selection) and gives it.
    pub fn cut_after_caret(&mut self, cx: &mut Context<Self>) -> String {
        let at = self.selected_range.end;
        let (kept, rest) = (
            self.content[..at].to_string(),
            self.content[at..].to_string(),
        );
        if !rest.is_empty() {
            self.set_text(&kept, cx);
        }
        rest
    }

    #[cfg(test)]
    pub(crate) fn bounds_for_test(&self) -> Option<Bounds<Pixels>> {
        self.last_bounds
    }

    /// Puts the caret at byte `offset`, nothing selected.
    pub fn set_caret(&mut self, offset: usize, cx: &mut Context<Self>) {
        let at = self.fit(offset);
        self.selected_range = at..at;
        self.selection_reversed = false;
        cx.notify();
    }

    /// Selects the whole text (an inline rename starts with the old name selected).
    pub fn select_whole(&mut self, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        cx.notify();
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A field that lost the keyboard (a click elsewhere, a dialog closing) has no menu.
        if self.menu.is_some() && !self.focus_handle.is_focused(window) {
            self.menu = None;
        }
        let focused = self.focus_handle.is_focused(window);
        if focused && !self.was_focused {
            self.ring = window.last_input_was_keyboard();
        }
        self.was_focused = focused;
        let ring = focused && self.ring;
        let root = div()
            .flex()
            .items_center()
            .key_context(if self.menu.is_some() {
                CONTEXT_WITH_MENU
            } else if self.names {
                CONTEXT_OF_NAMES
            } else {
                CONTEXT
            })
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_to_start))
            .on_action(cx.listener(Self::select_to_end))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::open_menu))
            .on_action(cx.listener(Self::menu_up))
            .on_action(cx.listener(Self::menu_down))
            .on_action(cx.listener(Self::menu_confirm))
            .on_action(cx.listener(Self::menu_dismiss))
            .on_action(cx.listener(|_, _: &MenuNoop, _, _| {}))
            .when(self.names, |d| {
                d.on_action(cx.listener(Self::word_left))
                    .on_action(cx.listener(Self::word_right))
                    .on_action(cx.listener(Self::delete_word_left))
                    .on_action(cx.listener(Self::delete_to_start))
                    // The app's own Paste (its menu, its shortcut).
                    .on_action(cx.listener(|input, _: &crate::Paste, window, cx| {
                        input.paste(&Paste, window, cx)
                    }))
            })
            // The Menu key (UI_SPEC §6): its name differs by OS and it has no binding, so a listener.
            .on_key_down(cx.listener(|input, ev: &gpui::KeyDownEvent, window, cx| {
                let k = &ev.keystroke;
                if !k.modifiers.modified()
                    && matches!(k.key.as_str(), "menu" | "contextmenu" | "apps")
                {
                    match input.menu {
                        Some(_) => input.close_menu(window, cx),
                        None => input.open_menu(&OpenMenu, window, cx),
                    }
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_mouse_down))
            // GPUI does that by itself, but not on a card (`chrome::left_only`).
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|input, _, window, cx| window.focus(&input.focus_handle, cx)),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .when(self.bare, |d| d.h_full())
            // DES-007 §5.6: inset fill, 3:1 border (it's an input), accent border + soft glow when focused.
            .when(!self.bare, |d| self.boxed(d, focused, ring))
            .text_size(px(self.text_px))
            .line_height(px((self.text_px + 5.0).round()))
            .text_color(c(color::TEXT))
            // Placeholders are prose: UI font even in mono fields (a mono placeholder looks like a filled value).
            .when(self.mono && !self.content.is_empty(), |d| {
                d.font_family(theme::MONO_FONT)
            })
            .overflow_hidden()
            .child(TextElement { input: cx.entity() })
            .children(self.menu.map(|at| self.menu_box(at, cx)));
        match self.a11y.clone() {
            Some((name, description)) => root
                .id("text-input")
                .role(gpui::Role::TextInput)
                .aria_label(name)
                .aria_description(description)
                .into_any_element(),
            None => root.into_any_element(),
        }
    }
}

impl TextInput {
    fn boxed(&self, d: gpui::Div, focused: bool, ring: bool) -> gpui::Div {
        field_box(d, focused, ring)
    }
}

/// The fill of an enabled input in a theme (DES-007 §5.6): raised white on Light, the inset on dark themes.
/// Shared by [`TextInput`] and [`crate::secure_input::SecureInput`] so a password field never looks disabled.
pub fn field_fill(t: theme::Theme) -> u32 {
    if t == theme::Theme::Light {
        color::RAISED
    } else {
        color::APP
    }
}

/// The box of an enabled single-line input: inset fill, 3:1 border, accent border + soft glow when focused.
pub fn field_box<E>(d: E, focused: bool, ring: bool) -> E
where
    E: Styled + InteractiveElement + gpui::prelude::FluentBuilder,
{
    d.h(px(30.0))
        .px(px(10.0))
        .rounded(px(size::R_MD))
        .bg(c(field_fill(theme::theme())))
        .border_1()
        .border_color(c(if focused {
            color::ACCENT
        } else {
            color::CONTROL_BORDER
        }))
        .when(!focused, |d| {
            d.hover(|s| s.border_color(c(color::TEXT_TERTIARY)))
        })
        .when(ring, |d| {
            d.shadow(vec![gpui::BoxShadow {
                color: gpui::Hsla {
                    a: 0.35,
                    ..c(color::ACCENT)
                },
                offset: gpui::point(px(0.0), px(0.0)),
                blur_radius: px(0.0),
                spread_radius: px(2.0),
                inset: false,
            }])
        })
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::shows_selection;
    use super::{follow_caret, px};

    /// Issue #302 M3: a value wider than the field scrolls just enough to keep the caret in view, never past the end
    /// and never before the start.
    #[test]
    fn the_caret_stays_in_view() {
        let w = px(100.);
        assert_eq!(follow_caret(px(0.), px(50.), px(80.), w), px(0.), "fits");
        assert_eq!(
            follow_caret(px(0.), px(300.), px(300.), w),
            px(202.),
            "caret at the end"
        );
        assert_eq!(
            follow_caret(px(202.), px(250.), px(300.), w),
            px(202.),
            "inside: no move"
        );
        assert_eq!(
            follow_caret(px(202.), px(10.), px(300.), w),
            px(10.),
            "back to the left"
        );
        assert_eq!(
            follow_caret(px(500.), px(20.), px(60.), w),
            px(0.),
            "text got shorter"
        );
    }

    /// Issue #351: selecting text in one field and then in another left both highlighted, while Copy took only the
    /// focused one. A field shows its selection only while it has the focus.
    #[test]
    fn only_the_focused_field_shows_its_selection() {
        assert!(shows_selection(true, &(2..5)));
        assert!(!shows_selection(false, &(2..5)), "unfocused: not drawn");
        assert!(!shows_selection(true, &(3..3)), "empty: a caret instead");
        let src = include_str!("text_input.rs");
        let prepaint = &src[src.find("fn prepaint(").unwrap()..src.find("fn paint(").unwrap()];
        assert!(prepaint.contains("let focused = input.focus_handle.is_focused(window);"));
        assert!(prepaint.contains("if !shows_selection(focused, &selected_range)"));
    }

    /// Owner review 2026-11-30: the whole field is the click target. A press focuses the field itself and stops
    /// there, so a clickable container (an RDP pane, a card, a list row) can't take the focus back in the same click.
    #[test]
    fn a_press_anywhere_in_the_field_focuses_it_and_stays_there() {
        let src = include_str!("text_input.rs");
        let start = src.find("fn on_mouse_down(").unwrap();
        let body = &src[start..start + src[start..].find("\n    }\n").unwrap()];
        assert!(body.contains("window.focus(&self.focus_handle, cx);"));
        assert!(body.contains("cx.stop_propagation();"));
        let render = &src[src.find("impl Render for TextInput").unwrap()..];
        assert!(
            render.contains(".on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))")
        );
        assert!(render.contains(".w_full()"));
    }
}

#[cfg(test)]
mod menu_ui_tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    struct Host(Entity<TextInput>);
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .p(px(20.0))
                .capture_any_mouse_down(|ev, window, _| {
                    crate::remote_view::chrome::left_only(ev, window)
                })
                .child(div().w(px(300.0)).child(self.0.clone()))
        }
    }

    fn field<'a>(
        cx: &'a mut TestAppContext,
        text: &str,
    ) -> (Entity<TextInput>, &'a mut VisualTestContext) {
        // The app's bindings first, the fields' after them, as in the app.
        cx.update(|cx| {
            cx.bind_keys(crate::key_bindings_for(crate::platform::IS_MAC));
            cx.bind_keys(key_bindings());
        });
        let text = text.to_string();
        let (host, cx) = cx.add_window_view(move |window, cx| {
            let input = cx.new(|cx| TextInput::new("", &text, cx));
            window.focus(&input.focus_handle(cx), cx);
            Host(input)
        });
        cx.simulate_resize(gpui::size(px(600.0), px(400.0)));
        cx.run_until_parked();
        let input = host.read_with(cx, |h, _| h.0.clone());
        (input, cx)
    }

    fn right_click(input: &Entity<TextInput>, cx: &mut VisualTestContext) {
        let b = input.read_with(cx, |i, _| i.last_bounds.expect("laid out"));
        cx.simulate_mouse_down(b.center(), MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(b.center(), MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
    }

    /// The middle button gives the field the keyboard, also on a card, and does nothing else.
    #[gpui::test]
    fn a_middle_click_focuses_the_field(cx: &mut TestAppContext) {
        let (input, cx) = field(cx, "sw1.lab.example");
        cx.write_to_clipboard(ClipboardItem::new_string("other".into()));
        cx.dispatch_action(SelectAll);
        cx.update(|window, cx| window.blur(cx));
        cx.run_until_parked();
        let b = input.read_with(cx, |i, _| i.last_bounds.expect("laid out"));
        cx.simulate_mouse_down(b.center(), MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(b.center(), MouseButton::Middle, Modifiers::none());
        cx.run_until_parked();
        cx.update(|window, cx| assert!(input.read(cx).focus_handle.is_focused(window)));
        input.read_with(cx, |i, _| {
            assert_eq!(i.content.as_ref(), "sw1.lab.example");
            assert_eq!(i.selected_range, 0..15, "the selection stays");
            assert!(i.menu.is_none());
        });
    }

    /// Issue #332: a right click on a selection opens the menu with Copy ready and keeps the selection; Enter copies
    /// it, closes the menu and gives the field its focus back.
    #[gpui::test]
    fn a_right_click_on_a_selection_offers_copy(cx: &mut TestAppContext) {
        let (input, cx) = field(cx, "sw1.lab.example");
        cx.dispatch_action(SelectAll);
        right_click(&input, cx);
        input.read_with(cx, |i, _| {
            assert!(i.menu.is_some(), "the menu is open");
            assert_eq!(i.selected_range, 0..15, "the selection stays");
            assert_eq!(MENU_ROWS[i.menu_cursor], MenuRow::Copy);
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("sw1.lab.example")
        );
        input.read_with(cx, |i, _| assert!(i.menu.is_none()));
        cx.update(|window, cx| {
            assert!(
                input.read(cx).focus_handle.is_focused(window),
                "focus is back in the field"
            );
        });
    }

    /// RC-0.1.5 crash on Windows: a selection left past the end of a value that got shorter (an offset from the last
    /// painted layout) never panics; typing goes to the end, copying copies what is there.
    #[gpui::test]
    fn a_stale_offset_past_the_end_never_panics(cx: &mut TestAppContext) {
        let (input, cx) = field(cx, "");
        input.update(cx, |i, cx| {
            i.content = "abc".into();
            i.selected_range = 8..8;
            i.marked_range = None;
            cx.notify();
        });
        cx.simulate_input("x");
        input.read_with(cx, |i, _| assert_eq!(i.content.as_ref(), "abcx"));
        input.update(cx, |i, cx| {
            i.content = "é".into();
            i.selected_range = 1..9;
            cx.notify();
        });
        cx.simulate_input("y");
        input.read_with(cx, |i, _| assert_eq!(i.content.as_ref(), "y"));
    }

    /// Escape closes the menu and changes nothing; with no selection Paste is the row, the arrows skip the
    /// greyed rows, and a pasted line break becomes a space (a single-line field).
    #[gpui::test]
    fn escape_closes_and_paste_skips_greyed_rows(cx: &mut TestAppContext) {
        let (input, cx) = field(cx, "");
        right_click(&input, cx);
        input.read_with(cx, |i, _| assert!(i.menu.is_some()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        input.read_with(cx, |i, _| assert!(i.menu.is_none()));
        // The field's editing keys do nothing under an open menu.
        input.update(cx, |i, cx| {
            i.content = "abc".into();
            i.selected_range = 3..3;
            cx.notify();
        });
        right_click(&input, cx);
        cx.simulate_keystrokes("backspace left delete");
        input.read_with(cx, |i, _| {
            assert_eq!(i.content.as_ref(), "abc");
            assert!(i.menu.is_some());
        });
        cx.simulate_keystrokes("escape");
        input.update(cx, |i, cx| {
            i.content = "".into();
            i.selected_range = 0..0;
            cx.notify();
        });
        cx.write_to_clipboard(ClipboardItem::new_string("a\nb".into()));
        cx.dispatch_action(OpenMenu);
        cx.run_until_parked();
        input.read_with(cx, |i, _| {
            assert_eq!(MENU_ROWS[i.menu_cursor], MenuRow::Paste)
        });
        cx.simulate_keystrokes("down up down");
        input.read_with(cx, |i, _| {
            assert_eq!(
                MENU_ROWS[i.menu_cursor],
                MenuRow::Paste,
                "the only row that does something"
            )
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        input.read_with(cx, |i, _| assert_eq!(i.content.as_ref(), "a b"));
    }

    /// Fable M1/M3 on #332: opening the menu never takes the keyboard from the field (a rename field commits on
    /// blur), and Shift+F10 opens and closes the field's menu, never the app's session menu.
    #[gpui::test]
    fn the_menu_keeps_the_field_focused_and_shift_f10_is_the_fields(cx: &mut TestAppContext) {
        let (input, cx) = field(cx, "rename me");
        let blurs = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = blurs.clone();
        cx.update(|window, cx| {
            let handle = input.read(cx).focus_handle.clone();
            input.update(cx, |_, cx| {
                cx.on_blur(&handle, window, move |_, _, _| seen.set(seen.get() + 1))
                    .detach()
            });
        });
        right_click(&input, cx);
        input.read_with(cx, |i, _| assert!(i.menu.is_some()));
        cx.update(|w, cx| assert!(input.read(cx).focus_handle.is_focused(w)));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(
            blurs.get(),
            0,
            "no blur: an owner that commits on blur sees nothing"
        );
        cx.simulate_keystrokes("shift-f10");
        cx.run_until_parked();
        input.read_with(cx, |i, _| {
            assert!(i.menu.is_some(), "Shift+F10 opens the field's menu")
        });
        cx.simulate_keystrokes("shift-f10");
        cx.run_until_parked();
        input.read_with(cx, |i, _| assert!(i.menu.is_none(), "and closes it"));
        // Typing under the open menu closes it and types.
        cx.simulate_keystrokes("shift-f10");
        cx.simulate_input("!");
        cx.run_until_parked();
        input.read_with(cx, |i, _| {
            assert!(i.menu.is_none());
            assert!(i.content.ends_with('!'), "{}", i.content);
        });
        assert_eq!(blurs.get(), 0);
    }

    #[test]
    fn the_arrows_wrap_and_skip_disabled_rows() {
        let all = [true; 4];
        assert_eq!(step_row(3, 1, &all), 0);
        assert_eq!(step_row(0, -1, &all), 3);
        let sel_off = [false, false, true, true];
        assert_eq!(step_row(3, 1, &sel_off), 2);
        assert_eq!(step_row(2, -1, &sel_off), 3);
        assert_eq!(step_row(2, 1, &[false, false, true, false]), 2);
    }
}
