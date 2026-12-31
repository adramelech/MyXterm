//! The statement's field: a text field per line, as in the snippets. Enter makes a new line, ⌘Enter / Ctrl+Enter runs.
//! Pasted text never runs by itself.

use super::*;
use crate::text_input::{Backspace, Paste};

const MAX_LINES: usize = 500;
/// Lines on screen before the field scrolls.
pub(super) const SHOWN_LINES: usize = 8;

impl DbView {
    /// The statement as it is typed.
    pub(super) fn query(&self, cx: &App) -> String {
        let lines: Vec<String> = self.lines.iter().map(|l| l.read(cx).text()).collect();
        lines.join("\n")
    }

    fn new_line(text: &str, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::new("", text, cx)
                .mono()
                .max_len(64 * 1024)
                .accessible(tr!("SQL statement"), "")
        })
    }

    pub(super) fn set_query(&mut self, sql: &str, cx: &mut Context<Self>) {
        self.lines = (sql.split('\n').take(MAX_LINES))
            .map(|l| Self::new_line(l, cx))
            .collect();
        self.query_scroll.scroll_to_item(0);
        cx.notify();
    }

    fn line_at(&self, window: &Window, cx: &App) -> Option<usize> {
        (self.lines.iter()).position(|l| l.focus_handle(cx).is_focused(window))
    }

    fn go_to_line(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(l) = self.lines.get(i) {
            window.focus(&l.focus_handle(cx), cx);
            self.query_scroll.scroll_to_item(i);
            cx.notify();
        }
    }

    fn too_long(&mut self, cx: &mut Context<Self>) {
        let why = tr!("The field holds at most {n} lines.", n = MAX_LINES);
        self.said = Some((true, why));
        cx.notify();
    }

    /// Keys in the field that the text field itself doesn't use. `true`: used.
    pub(super) fn query_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(at) = self.line_at(window, cx) else {
            return false;
        };
        let m = &ev.keystroke.modifiers;
        match ev.keystroke.key.as_str() {
            "enter" if !m.modified() => {
                if self.lines.len() >= MAX_LINES {
                    self.too_long(cx);
                    return true;
                }
                let rest = self.lines[at].update(cx, |l, cx| l.cut_after_caret(cx));
                let new = Self::new_line(&rest, cx);
                new.update(cx, |l, cx| l.set_caret(0, cx));
                self.lines.insert(at + 1, new);
                self.go_to_line(at + 1, window, cx);
            }
            "up" if m.alt => self.earlier(true, window, cx),
            "down" if m.alt => self.earlier(false, window, cx),
            "up" if !m.modified() && at > 0 => self.go_to_line(at - 1, window, cx),
            "down" if !m.modified() => self.go_to_line(at + 1, window, cx),
            _ => return false,
        }
        true
    }

    /// Alt+Up and Alt+Down: the statements that ran in this tab. What was typed comes back at the end.
    fn earlier(&mut self, up: bool, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.history.len();
        let (at, typed) = match self.back.take() {
            Some((at, typed)) => (at, typed),
            None => (n, self.query(cx)),
        };
        let to = if up { at.saturating_sub(1) } else { at + 1 };
        let text = match self.history.get(to) {
            Some(h) => {
                let h = h.clone();
                self.back = Some((to, typed));
                h
            }
            None => typed,
        };
        self.set_query(&text, cx);
        self.go_to_line(0, window, cx);
    }

    /// Backspace in an empty line takes the line away. (A field's own key binding runs before any key listener.)
    pub(super) fn on_backspace(
        &mut self,
        _: &Backspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.line_at(window, cx).filter(|i| *i > 0) else {
            return;
        };
        if !self.lines[at].read(cx).text().is_empty() {
            return;
        }
        cx.stop_propagation();
        self.lines.remove(at);
        self.go_to_line(at - 1, window, cx);
    }

    /// Several lines pasted into a line become lines, at the caret.
    pub(super) fn on_paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.line_at(window, cx) else {
            return;
        };
        let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) else {
            return;
        };
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = text.strip_suffix('\n').unwrap_or(&text);
        if !text.contains('\n') {
            return; // one line: the field's own paste
        }
        cx.stop_propagation();
        let new: Vec<&str> = text.split('\n').collect();
        if self.lines.len() + new.len() > MAX_LINES || text.len() > first::MAX {
            // Nothing of it, rather than a part of a statement.
            self.too_long(cx);
            return;
        }
        let rest = self.lines[at].update(cx, |l, cx| {
            gpui::EntityInputHandler::replace_text_in_range(l, None, new[0], window, cx);
            l.cut_after_caret(cx)
        });
        let last = new.len() - 1;
        for (i, l) in new.iter().enumerate().skip(1) {
            let text = match i == last {
                true => format!("{l}{rest}"),
                false => (*l).to_owned(),
            };
            let line = Self::new_line(&text, cx);
            if i == last {
                line.update(cx, |f, cx| f.set_caret(l.len(), cx));
            }
            self.lines.insert(at + i, line);
        }
        self.go_to_line(at + last, window, cx);
    }
}
