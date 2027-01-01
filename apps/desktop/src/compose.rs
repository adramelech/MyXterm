//! AUTO-102: write several lines first, then send them.
//!
//! The paste card with its lines open for editing (issue #302), started empty: the text goes the way of every paste
//! (paste guard, PROD and ADMIN words, multi-input, the paste history). It opens only when asked for, never while
//! typing. A text closed with Esc is offered again in the same pane; it is kept in memory only.

use super::*;
use crate::text_input::{Backspace, Paste, TextInput};
use myxterm_l10n::tr;

/// The lines a clipboard text brings, when it has more than one.
fn pasted_lines(text: &str) -> Option<Vec<&str>> {
    let lines: Vec<&str> = text.lines().collect();
    (lines.len() > 1).then_some(lines)
}

impl TerminalView {
    /// Opens the box, with the text closed last. Refused, with the reason, when this pane can't take input now.
    pub(crate) fn compose(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if self.exited {
            return Err(tr!("That terminal has ended."));
        }
        if self.watch_only() {
            return Err(tr!(safety, "That terminal is watch only."));
        }
        if self.pending_paste.as_ref().is_some_and(|p| p.compose) {
            return Ok(());
        }
        if self.input_blocked(cx)
            || self.pending_paste.is_some()
            || self.link_card.is_some()
            || self.link_focus.is_some()
            || self.session.copy_mode()
            || self.upload_asks()
            || self.slow.is_some()
        {
            return Err(tr!("That terminal can't take input right now."));
        }
        let mut lines = std::mem::take(&mut self.compose_draft);
        if lines.is_empty() {
            lines.push(String::new());
        }
        self.pending_paste = Some(PendingPaste {
            text: String::new(),
            check: crate::paste_guard::check(""),
            preview: crate::paste_guard::preview(""),
            prod: self.link.prod(),
            admin: self.admin(),
            mirrored: false,
            mouse: false,
            editable: Some((lines, false)),
            edit: None,
            compose: true,
            alone: false,
        });
        self.start_paste_edit(window, cx);
        let last = (self.pending_paste.as_ref())
            .and_then(|p| p.edit.as_ref())
            .and_then(|e| e.rows.last());
        if let Some(r) = last {
            window.focus(&r.focus_handle(cx), cx);
            crate::reveal::ask(window);
        }
        Ok(())
    }

    /// The box closed without sending: its text waits for the next time.
    pub(super) fn keep_compose_draft(&mut self, cx: &App) {
        if let Some(p) = self.pending_paste.as_ref().filter(|p| p.compose)
            && let Some(e) = &p.edit
        {
            let lines: Vec<String> = e.rows.iter().map(|r| r.read(cx).text()).collect();
            self.compose_draft = if lines.iter().all(String::is_empty) {
                Vec::new()
            } else {
                lines
            };
        }
    }

    pub(super) fn edit_row(text: &str, cx: &mut Context<Self>) -> Entity<TextInput> {
        cx.new(|cx| {
            TextInput::new("", text, cx)
                .mono()
                .max_len(crate::paste_guard::EDIT_MAX_CHARS * 4)
        })
    }

    /// Puts `lines` below row `at` and gives the last of them the keyboard. `false`: more than the box holds.
    pub(super) fn add_edit_rows(
        &mut self,
        at: usize,
        lines: &[&str],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let have = (self.pending_paste.as_ref())
            .and_then(|p| p.edit.as_ref())
            .map_or(0, |e| e.rows.len());
        let max = crate::paste_guard::EDIT_MAX_LINES;
        if have + lines.len() > max {
            let text = tr!("The box holds {max} lines.", max = max);
            cx.emit(TerminalEvent::Log(crate::session_log::Tell::Warn(text)));
            return false;
        }
        let rows: Vec<_> = lines.iter().map(|l| Self::edit_row(l, cx)).collect();
        if let Some(e) = (self.pending_paste.as_mut()).and_then(|p| p.edit.as_mut()) {
            let to = (at + 1).min(e.rows.len());
            if let Some(last) = rows.last() {
                window.focus(&last.focus_handle(cx), cx);
            }
            e.rows.splice(to..to, rows);
            e.scroll.scroll_to_item(to + lines.len() - 1);
            crate::reveal::ask(window); // the card around the lines scrolls as well in a low pane
        }
        cx.notify();
        true
    }

    fn focused_edit_row(&self, window: &Window, cx: &App) -> Option<(usize, Entity<TextInput>)> {
        let e = self.pending_paste.as_ref()?.edit.as_ref()?;
        let i = (e.rows.iter()).position(|r| r.focus_handle(cx).is_focused(window))?;
        Some((i, e.rows[i].clone()))
    }

    /// The clipboard in a line of the box: every line of it gets a row of its own.
    pub(super) fn paste_into_rows(
        &mut self,
        _: &Paste,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = cx.read_from_clipboard().and_then(|i| i.text());
        let Some((i, row)) = self.focused_edit_row(window, cx) else {
            return;
        };
        let Some(lines) = text.as_deref().and_then(pasted_lines) else {
            return; // one line: the field's own paste
        };
        cx.stop_propagation();
        if self.add_edit_rows(i, &lines[1..], window, cx) {
            let rest = row.update(cx, |r, cx| {
                gpui::EntityInputHandler::replace_text_in_range(r, None, lines[0], window, cx);
                r.cut_after_caret(cx)
            });
            self.put_after(i + lines.len() - 1, &rest, cx);
        }
    }

    /// `rest` behind the text of row `at`, the caret between them.
    fn put_after(&mut self, at: usize, rest: &str, cx: &mut Context<Self>) {
        let rows = (self.pending_paste.as_ref()).and_then(|p| p.edit.as_ref());
        if let Some(r) = rows
            .and_then(|e| e.rows.get(at))
            .filter(|_| !rest.is_empty())
        {
            r.update(cx, |r, cx| {
                let before = r.text();
                r.set_text(&(before.clone() + rest), cx);
                r.set_caret(before.len(), cx);
            });
        }
    }

    /// Enter: a new line below, with what stood behind the caret.
    pub(super) fn split_edit_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.focused_edit_row(window, cx);
        let i = at.as_ref().map_or(usize::MAX - 1, |a| a.0);
        if self.add_edit_rows(i, &[""], window, cx)
            && let Some((i, row)) = at
        {
            let rest = row.update(cx, |r, cx| r.cut_after_caret(cx));
            self.put_after(i + 1, &rest, cx);
            // The caret stays where the text was cut: at the start of the new line.
        }
    }

    /// Backspace in an empty line takes the line away.
    pub(super) fn backspace_in_rows(
        &mut self,
        _: &Backspace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((i, row)) = self.focused_edit_row(window, cx)
            && i > 0
            && row.read(cx).text().is_empty()
        {
            cx.stop_propagation();
            self.remove_paste_row(i, window, cx);
            let rows = (self.pending_paste.as_ref()).and_then(|p| p.edit.as_ref());
            if let Some(r) = rows.and_then(|e| e.rows.get(i - 1)) {
                window.focus(&r.focus_handle(cx), cx);
                crate::reveal::ask(window);
            }
        }
    }
}

/// The box's keys. The names of keys are never part of a translation.
pub(super) fn hint() -> String {
    tr!(
        "{send}: send   \u{b7}   {next}: new line   \u{b7}   {esc}: close, the text stays",
        send = crate::platform::key("⌘Enter", "Ctrl+Enter"),
        next = "Enter",
        esc = "Esc"
    )
}

/// What happens with the last line.
pub(super) fn last_line_note() -> gpui::Div {
    div()
        .text_size(px(size::CAPTION))
        .text_color(c(color::TEXT_SECONDARY))
        .child(tr!(
            "The last line waits at the prompt for your Enter. With an empty line after it, it runs too."
        ))
}
