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
    ]
);

const CONTEXT: &str = "TextInput";

/// Key bindings scoped to focused text fields (they win over the app-wide ones while a field has focus).
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(key_bindings());
}

pub fn key_bindings() -> Vec<KeyBinding> {
    let k = Some(CONTEXT);
    vec![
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
    ]
}

pub enum InputEvent {
    Changed,
}

impl EventEmitter<InputEvent> for TextInput {}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
    mono: bool,
    max_len: usize,
    first_line_paste: bool,
    /// No box of its own: the caller draws the field (search fields with an icon and a clear button).
    bare: bool,
    /// Text size in px (13 everywhere except the palette's 15 px input row, R3 P2).
    text_px: f32,
    /// Focus arrived by keyboard: draw the 2 px ring as well as the accent border (DES-007 §5: the ring is for
    /// keyboard focus; a click or an automatic focus shows the 1 px accent border only, R3 C5).
    ring: bool,
    was_focused: bool,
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

        if event.click_count >= 2 {
            // Text fields are single-line values in this app: double-click selects the whole value so the next
            // keystroke or Backspace replaces/clears it, rather than selecting only one word.
            self.select_all(&SelectAll, window, cx);
        } else if event.modifiers.shift {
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
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = if self.first_line_paste {
                // A paste can never smuggle a second line (UI_SPEC §15 paste-to-connect).
                text.lines().next().unwrap_or("").trim().to_string()
            } else {
                text.replace('\n', " ")
            };
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }
    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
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
        line.closest_index_for_x(position.x - bounds.left())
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
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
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
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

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
                bounds.left() + last_layout.x_for_index(range.start),
                bounds.top(),
            ),
            point(
                bounds.left() + last_layout.x_for_index(range.end),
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
        let utf8_index = last_layout.closest_index_for_x(line_point.x);
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    line: Option<ShapedLine>,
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
        let content = input.content.clone();
        let selected_range = input.selected_range.start..input.selected_range.end;
        let cursor = input.cursor_offset();
        let marked = input.marked_range.as_ref().map(|r| r.start..r.end);
        let style = window.text_style();

        let (display_text, text_color) = if content.is_empty() {
            (input.placeholder.clone(), c(color::TEXT_TERTIARY))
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
        let (selection, cursor) = if selected_range.is_empty() {
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(bounds.left() + cursor_pos, bounds.top()),
                        gsize(px(2.), bounds.bottom() - bounds.top()),
                    ),
                    c(color::ACCENT),
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(
                            bounds.left() + line.x_for_index(selected_range.start),
                            bounds.top(),
                        ),
                        point(
                            bounds.left() + line.x_for_index(selected_range.end),
                            bounds.bottom(),
                        ),
                    ),
                    c(color::SELECTED),
                )),
                None,
            )
        };
        PrepaintState {
            line: Some(line),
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
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        if let Some(selection) = prepaint.selection.take() {
            window.paint_quad(selection)
        }
        let Some(line) = prepaint.line.take() else {
            return;
        };
        // The placeholder starts a few px right of the caret so the caret never covers its first glyph (R3 P9).
        let origin = if self.input.read(cx).content.is_empty() {
            point(bounds.origin.x + px(PLACEHOLDER_INSET), bounds.origin.y)
        } else {
            bounds.origin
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

        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}

impl TextInput {
    pub fn new(placeholder: &str, value: &str, cx: &mut Context<Self>) -> TextInput {
        let content: SharedString = value.to_string().into();
        let end = content.len();
        TextInput {
            focus_handle: cx.focus_handle(),
            content,
            placeholder: placeholder.to_string().into(),
            selected_range: end..end,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
            mono: false,
            max_len: 1024,
            first_line_paste: false,
            bare: false,
            text_px: size::UI_TEXT,
            ring: false,
            was_focused: false,
        }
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

    /// Paste keeps only the first line (connection fields).
    pub fn first_line_paste(mut self) -> Self {
        self.first_line_paste = true;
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

    /// Selects the whole text (an inline rename starts with the old name selected).
    pub fn select_whole(&mut self, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        cx.notify();
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        if focused && !self.was_focused {
            self.ring = window.last_input_was_keyboard();
        }
        self.was_focused = focused;
        let ring = focused && self.ring;
        div()
            .flex()
            .items_center()
            .key_context(CONTEXT)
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
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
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
    use super::*;
    use gpui::{
        MouseButton, MouseDownEvent, MouseUpEvent, Render, TestAppContext, VisualTestContext, div,
        point, px,
    };

    struct InputHost {
        input: Entity<TextInput>,
    }

    impl Render for InputHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.input.clone())
        }
    }

    fn double_click(cx: &mut VisualTestContext) {
        let at = point(px(24.0), px(10.0));
        for count in 1..=2 {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: gpui::Modifiers::default(),
                click_count: count,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: gpui::Modifiers::default(),
                click_count: count,
            });
        }
        cx.run_until_parked();
    }

    #[gpui::test]
    fn double_click_selects_the_whole_field_for_replacement(cx: &mut TestAppContext) {
        let (host, cx) = cx.add_window_view(|_, cx| InputHost {
            input: cx.new(|cx| TextInput::new("value", "server.example", cx)),
        });
        cx.run_until_parked();

        double_click(cx);
        assert_eq!(
            host.read_with(cx, |host, cx| {
                host.input.read(cx).selected_range.clone()
            }),
            0.."server.example".len()
        );

        cx.simulate_keystrokes("x");
        assert_eq!(
            host.read_with(cx, |host, cx| host.input.read(cx).text()),
            "x"
        );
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
