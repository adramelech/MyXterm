//! Command history (TERM-125, issue #202; design CMD_HISTORY + review CMD_HISTORY_R1).
//!
//! What is recorded: a line the user typed in a terminal pane and ended with Enter, only when the terminal showed it
//! (the echo check: the text before the cursor ends with exactly the typed text, starting at or after where the
//! cursor was when the first character was typed). A password typed at a no-echo prompt is not on screen, so it is
//! never recorded. Secret-looking prompts and lines are dropped as well ([`myxterm_suggest::secret`], best effort), and
//! so is any line that starts with a space. The stored text is always the local buffer, never screen text, so remote
//! output can't add an entry. Kept in memory only, at most [`MAX_ENTRIES`], gone at quit.
//!
//! Tools > Command history… opens the sheet. It lists them with a filter; Enter or a double-click puts the command into the pane that had the keyboard
//! when the sheet opened, through the paste path (paste guard, PROD rules), without pressing Enter.

use std::collections::VecDeque;
use std::sync::Arc;

use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Global, KeyDownEvent,
    UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px, uniform_list,
};
use myxterm_l10n::tr;
use myxterm_terminal::{CellPoint, LineBeforeCursor};

use crate::terminal_view::TerminalView;
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, c, color, size};
use crate::workspace::Workspace;

/// Most entries kept (all sessions together); the oldest go first.
pub const MAX_ENTRIES: usize = 1000;
/// Longest line recorded, and the line buffer's own cap (bytes).
pub const MAX_LINE: usize = 4096;

/// What the user typed on the current line of one pane, as far as it can be followed from the keys alone.
#[derive(Debug, Default)]
pub struct LineBuffer {
    text: String,
    /// The line was edited in a way the buffer can't follow (arrows, Tab, completion, history, a raw write): it is
    /// dropped at Enter rather than guessed.
    unsure: bool,
    /// The cursor's cell when the first character of this line was typed.
    start: Option<CellPoint>,
}

/// A line ended by Enter that the buffer followed completely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub text: String,
    pub start: CellPoint,
}

impl LineBuffer {
    /// Keyboard bytes about to be written. `at` is asked for the cursor cell when a line's first character arrives.
    /// Returns the first line this chunk ends, if it was followed completely; any later line in the same chunk was
    /// typed ahead of its own echo and is dropped.
    pub fn feed(
        &mut self,
        bytes: &[u8],
        mut at: impl FnMut() -> Option<CellPoint>,
    ) -> Option<Finished> {
        let Ok(s) = std::str::from_utf8(bytes) else {
            self.unsure = true;
            return None;
        };
        let mut first: Option<Option<Finished>> = None;
        for ch in s.chars() {
            match ch {
                '\r' => {
                    let done = self.finish();
                    first.get_or_insert(done);
                }
                '\u{7f}' | '\u{08}' => {
                    self.text.pop();
                }
                // Ctrl+C cancels the line in a shell; Ctrl+U clears what is before the cursor (at the end here).
                '\u{03}' => *self = LineBuffer::default(),
                '\u{15}' => self.text.clear(),
                c if c.is_control() => self.unsure = true,
                c => self.push(c, &mut at),
            }
        }
        first.flatten()
    }

    /// A paste into the line: single-line text without control characters is followed like typing; anything else
    /// makes the line unsure.
    pub fn paste(&mut self, text: &str, mut at: impl FnMut() -> Option<CellPoint>) {
        if text.chars().any(char::is_control) {
            self.unsure = true;
            return;
        }
        for ch in text.chars() {
            self.push(ch, &mut at);
        }
    }

    /// `text` was put on an empty line at `start`, and nothing else since.
    pub fn known(&mut self, text: &str, start: Option<CellPoint>) {
        *self = LineBuffer::default();
        self.paste(text, || start);
    }

    /// Nothing was typed since the last Enter, but for a space that a pager took.
    pub fn nothing_since(&self) -> bool {
        self.sure_text().is_some_and(|t| t.trim().is_empty())
    }

    /// The line as it stands, while the keys tell it completely.
    pub fn sure_text(&self) -> Option<&str> {
        (!self.unsure).then_some(self.text.as_str())
    }

    /// Something reached the terminal without passing through [`Self::feed`] (a saved password, type-ahead released
    /// later, multi-input from another pane, mouse reports): the current line can't be trusted.
    pub fn poison(&mut self) {
        self.unsure = true;
    }

    fn push(&mut self, ch: char, at: &mut impl FnMut() -> Option<CellPoint>) {
        if self.unsure {
            return;
        }
        if self.text.is_empty() && self.start.is_none() {
            match at() {
                Some(p) => self.start = Some(p),
                None => {
                    self.unsure = true;
                    return;
                }
            }
        }
        if self.text.len() + ch.len_utf8() > MAX_LINE {
            self.unsure = true;
            self.text.clear();
            return;
        }
        self.text.push(ch);
    }

    fn finish(&mut self) -> Option<Finished> {
        let b = std::mem::take(self);
        match (b.unsure, b.start) {
            (false, Some(start)) if !b.text.is_empty() => Some(Finished {
                text: b.text,
                start,
            }),
            _ => None,
        }
    }
}

/// Whether `line` leaves a shell or a device, whatever status it passes on (`exit 3`).
pub fn leaves(line: &str) -> bool {
    let word = line.split_whitespace().next().unwrap_or_default();
    word == "exit" || word == "logout"
}

/// The record decision for a finished line against the text before the cursor at Enter. `Some(command)` to record.
pub fn decide(f: &Finished, screen: &LineBeforeCursor) -> Option<String> {
    let text = f.text.as_str();
    // HISTCONTROL=ignorespace: a line that starts with a space is never recorded.
    if text.starts_with(' ') || text.trim().chars().count() < 2 {
        return None;
    }
    let n = text.chars().count();
    let have = screen.cells.len();
    if have < n || screen.text.chars().count() != have {
        return None;
    }
    let split = screen
        .text
        .char_indices()
        .nth(have - n)
        .map_or(screen.text.len(), |(i, _)| i);
    let (prompt, echoed) = screen.text.split_at(split);
    if echoed != text || screen.cells[have - n] < f.start {
        return None;
    }
    if myxterm_suggest::secret::prompt_is_secret(prompt) {
        return None;
    }
    worth_keeping(text)
}

/// A command as it is recorded; not one that looks like a secret or has something hidden in it.
pub fn worth_keeping(text: &str) -> Option<String> {
    let check = crate::paste_guard::check(text);
    let plain = check.lines <= 1 && check.breaks == 0 && check.hidden == 0;
    (plain && !myxterm_suggest::secret::line_is_secret(text)).then(|| text.trim_end().to_string())
}

/// One recorded command.
#[derive(Debug, Clone)]
pub struct Entry {
    pub text: String,
    /// Which session it came from: the saved session's id, or a key of its own for an unsaved pane.
    pub source: Arc<str>,
    /// The session's name as shown.
    pub label: Arc<str>,
    pub prod: bool,
    /// TERM-147: the host it was typed on, when that is sure (a marked prompt, no other host in between). Only such a
    /// command is ever suggested, and only there.
    pub here: Option<Arc<str>>,
}

/// Every pane's commands, newest first. App-wide, in memory only.
#[derive(Default)]
pub struct History {
    entries: VecDeque<Entry>,
    /// Grows with every change of `entries`.
    revision: u64,
    /// "Pause recording": nothing new is kept until resumed.
    pub paused: bool,
}

impl Global for History {}

impl History {
    pub fn record(&mut self, e: Entry) {
        if self.paused || e.text.trim().is_empty() || e.text.len() > MAX_LINE {
            return;
        }
        self.revision += 1;
        if let Some(n) = self.entries.front_mut()
            && n.text == e.text
            && n.source == e.source
        {
            n.here = e.here.or(n.here.take());
            return;
        }
        self.entries.push_front(e);
        self.entries.truncate(MAX_ENTRIES);
    }

    pub fn entries(&self) -> &VecDeque<Entry> {
        &self.entries
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn remove(&mut self, i: usize) {
        self.revision += 1;
        self.entries.remove(i);
    }

    pub fn clear(&mut self) {
        self.revision += 1;
        self.entries.clear();
    }

    /// The entries (indices) that match every word of `filter` (case ignored), from `source` only when given.
    pub fn matches(&self, filter: &str, source: Option<&str>) -> Vec<usize> {
        let words: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| source.is_none_or(|s| &*e.source == s))
            .filter(|(_, e)| {
                let t = e.text.to_lowercase();
                words.iter().all(|w| t.contains(w.as_str()))
            })
            .map(|(i, _)| i)
            .collect()
    }
}

/// Records `cmd` from a pane (the workspace knows its session).
pub fn record(
    cmd: &str,
    source: Arc<str>,
    label: Arc<str>,
    prod: bool,
    here: Option<Arc<str>>,
    cx: &mut App,
) {
    cx.default_global::<History>().record(Entry {
        text: cmd.to_string(),
        source,
        label,
        prod,
        here,
    });
}

/// The placeholder of the filter, in the sheet and in the Commands panel.
pub(crate) fn filter_label() -> &'static str {
    tr!("Filter commands")
}

/// The sheet ended: the workspace puts the keyboard back and shows `note`, if any.
pub enum SheetEvent {
    Closed {
        note: Option<String>,
        /// The terminal that got a command.
        sent: Option<WeakEntity<TerminalView>>,
    },
}

/// The Command history sheet (opened from the command box or View > Command history).
pub struct HistorySheet {
    filter: Entity<TextInput>,
    all: bool,
    selected: usize,
    /// The pane that had the keyboard when the sheet opened: where a command goes.
    target: WeakEntity<TerminalView>,
    source: Arc<str>,
    target_prod: bool,
    note: Option<String>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// The rows shown (indices into the history), fixed while the sheet is open unless the user changes the filter
    /// or removes a row: new commands never move the list under the selection.
    rows: Vec<usize>,
    _subs: Vec<gpui::Subscription>,
}

impl EventEmitter<SheetEvent> for HistorySheet {}

impl Focusable for HistorySheet {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl HistorySheet {
    pub fn new(
        target: WeakEntity<TerminalView>,
        source: Arc<str>,
        target_prod: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| {
            TextInput::new(filter_label(), "", cx)
                .first_line_paste()
                .max_len(256)
        });
        let sub = cx.subscribe(&filter, |this: &mut Self, _, _: &InputEvent, cx| {
            this.refilter(cx);
        });
        window.focus(&filter.focus_handle(cx), cx);
        let mut s = HistorySheet {
            filter,
            all: false,
            selected: 0,
            target,
            source,
            target_prod,
            note: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            rows: Vec::new(),
            _subs: vec![sub],
        };
        s.refilter(cx);
        s
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let f = self.filter.read(cx).text();
        let source = (!self.all).then(|| self.source.clone());
        self.rows = cx
            .default_global::<History>()
            .matches(&f, source.as_deref());
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        cx.notify();
    }

    fn entry(&self, row: usize, cx: &App) -> Option<Entry> {
        let i = *self.rows.get(row)?;
        cx.try_global::<History>()?.entries().get(i).cloned()
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(SheetEvent::Closed {
            note: None,
            sent: None,
        });
    }

    /// Puts the selected command into the target pane through its paste path, without Enter.
    fn insert(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(e) = self.entry(row, cx) else {
            return;
        };
        let sent = self
            .target
            .update(cx, |v, cx| v.insert_command(&e.text, cx))
            .unwrap_or(Err(tr!("The terminal it was opened from is closed.")));
        match sent {
            Ok(()) => {
                // A command from another session going into a PROD pane says where it came from (R1 answer 5).
                let note = (self.target_prod && e.source != self.source).then(|| {
                    tr!(
                        safety,
                        "Inserted a command from {source} into a PROD terminal.",
                        source = e.label
                    )
                });
                let sent = Some(self.target.clone());
                cx.emit(SheetEvent::Closed { note, sent });
            }
            Err(why) => {
                self.note = Some(why.to_string());
                cx.notify();
            }
        }
    }

    fn remove(&mut self, row: usize, cx: &mut Context<Self>) {
        if let Some(&i) = self.rows.get(row) {
            cx.default_global::<History>().remove(i);
            self.refilter(cx);
        }
    }

    fn copy(&mut self, row: usize, cx: &mut Context<Self>) {
        if let Some(e) = self.entry(row, cx) {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(e.text));
            self.note = Some(tr!("Copied.").into());
            cx.notify();
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let m = k.modifiers;
        let empty_filter = self.filter.read(cx).text().is_empty();
        let n = self.rows.len();
        match k.key.as_str() {
            "escape" => self.close(cx),
            "enter" if n > 0 => self.insert(self.selected, cx),
            "down" if n > 0 => self.selected = (self.selected + 1).min(n - 1),
            "up" => self.selected = self.selected.saturating_sub(1),
            "pagedown" if n > 0 => self.selected = (self.selected + 10).min(n - 1),
            "pageup" => self.selected = self.selected.saturating_sub(10),
            "delete" if empty_filter && n > 0 => self.remove(self.selected, cx),
            // ⌘C on macOS, Ctrl+Shift+C elsewhere (plain Ctrl+C stays the terminal's), with an empty filter.
            "c" if empty_filter
                && n > 0
                && (if crate::platform::IS_MAC {
                    m.platform
                } else {
                    m.control && m.shift
                }) =>
            {
                self.copy(self.selected, cx)
            }
            _ => return,
        }
        self.scroll
            .scroll_to_item(self.selected, gpui::ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }

    fn rows(&self, range: std::ops::Range<usize>, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let all = self.all;
        range
            .filter_map(|row| {
                let e = self.entry(row, cx)?;
                let selected = row == self.selected;
                let aria = format!(
                    "{}, {}{}",
                    e.text,
                    e.label,
                    if e.prod { ", PROD" } else { "" }
                );
                Some(
                    div()
                        .id(("history-row", row))
                        .w_full()
                        .debug_selector(move || format!("history-row-{row}"))
                        .role(gpui::Role::ListItem)
                        .aria_label(aria)
                        .h(px(26.0))
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(px(size::R_MD))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(c(color::SELECTED)))
                        .when(!selected, |d| d.hover(|s| s.bg(c(color::HOVER))))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font(theme::mono_font())
                                .text_size(px(size::UI_TEXT))
                                .text_color(c(color::TEXT))
                                .child(e.text.clone()),
                        )
                        .when(all, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .max_w(px(140.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .child(e.label.to_string()),
                            )
                        })
                        .when(all && e.prod, |d| {
                            d.child(crate::workspace::plate("PROD".into(), color::PROD, true))
                        })
                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                            this.selected = row;
                            if ev.click_count() >= 2 {
                                this.insert(row, cx);
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                )
            })
            .collect()
    }
}

impl gpui::Render for HistorySheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let paused = cx.try_global::<History>().is_some_and(|h| h.paused);
        let total = cx.try_global::<History>().map_or(0, |h| h.entries().len());
        let n = self.rows.len();
        let chip = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .h(px(24.0))
                .px_2()
                .flex()
                .items_center()
                .rounded(px(size::R_MD))
                .cursor_pointer()
                .bg(c(if on { color::SELECTED } else { color::HOVER }))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .child(label)
        };
        let list: gpui::AnyElement = if n == 0 {
            div()
                .h(px(120.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_TERTIARY))
                .child(if total == 0 {
                    tr!("No commands yet. Commands you type and run in a terminal appear here (not what you type at a password prompt).")
                } else {
                    tr!("No command matches.")
                })
                .into_any_element()
        } else {
            crate::page_scroll::tracked_rows(
                "history-list-bar",
                div().w_full().min_h_0().flex().flex_col(),
                &self.scroll,
                uniform_list(
                    "history-list",
                    n,
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| this.rows(range, cx)),
                )
                .track_scroll(&self.scroll)
                .h(px(320.0))
                .pr(px(crate::page_scroll::ROOM)),
            )
            .into_any_element()
        };
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::scrim())
            .occlude()
            .child(
                div()
                    .id("history-sheet")
                    .track_focus(&self.focus)
                    .role(gpui::Role::Dialog)
                    .aria_label(tr!(ctx = "command history sheet", "Command history"))
                    .capture_key_down(cx.listener(Self::on_key))
                    .w(px(620.0))
                    .max_w(gpui::relative(0.92))
                    .p_4()
                    .bg(c(color::SURFACE))
                    .border_1()
                    .border_color(c(color::SEPARATOR_STRONG))
                    .rounded(px(size::R_XL))
                    .shadow(theme::elevation(3))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(c(color::TEXT))
                                    .child(tr!(ctx = "command history title", "Command history")),
                            )
                            .child(chip("history-this", tr!("This session"), !self.all).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.all = false;
                                    this.refilter(cx);
                                }),
                            ))
                            .child(chip("history-all", tr!("All sessions"), self.all).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.all = true;
                                    this.refilter(cx);
                                }),
                            )),
                    )
                    .child(self.filter.clone())
                    .child(list)
                    .when_some(self.note.clone(), |d, note| {
                        d.child(
                            div()
                                .id("history-note")
                                .role(gpui::Role::Status)
                                .aria_label(note.clone())
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(note),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Workspace::button(
                                    "history-pause",
                                    "",
                                    if paused { tr!("Resume recording") } else { tr!("Pause recording") },
                                    false,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let h = cx.default_global::<History>();
                                    h.paused = !h.paused;
                                    this.note = Some(
                                        if h.paused {
                                            tr!("Recording paused: new commands are not kept until you resume.")
                                        } else {
                                            tr!("Recording resumed.")
                                        }
                                        .into(),
                                    );
                                    cx.notify();
                                })),
                            )
                            .child(
                                Workspace::button("history-clear", "trash", tr!("Clear all"), false)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.default_global::<History>().clear();
                                        this.refilter(cx);
                                    })),
                            )
                            .child(div().flex_1())
                            .child(
                                Workspace::button("history-close", "", tr!(ctx = "command history", "Close"), false)
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            )
                            .child(
                                Workspace::button("history-insert", "", tr!("Insert"), true).on_click(
                                    cx.listener(|this, _, _, cx| this.insert(this.selected, cx)),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(size::CAPTION))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(
                                tr!("\u{21a9} inserts without running \u{b7} \u{2191}\u{2193} select \u{b7} delete removes (empty filter) \u{b7} esc closes \u{b7} kept in memory only, cleared at quit"),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
impl HistorySheet {
    /// What the filter holds (UI tests: typing reached the sheet).
    pub(crate) fn filter_for_test(&self, cx: &App) -> String {
        self.filter.read(cx).text()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(row: i64, col: usize) -> CellPoint {
        CellPoint { row, col }
    }

    /// The screen as `prompt` + `typed` on one row, the prompt starting at column 0.
    fn screen(prompt: &str, typed: &str, row: i64) -> LineBeforeCursor {
        let text = format!("{prompt}{typed}");
        let cells = (0..text.chars().count()).map(|c| p(row, c)).collect();
        LineBeforeCursor { text, cells }
    }

    fn typed(keys: &str, at: CellPoint) -> Option<Finished> {
        let mut b = LineBuffer::default();
        b.feed(keys.as_bytes(), || Some(at))
    }

    #[test]
    fn the_buffer_follows_typing_and_drops_what_it_cannot_follow() {
        let at = p(10, 2);
        assert_eq!(
            typed("lss\u{7f} -l\r", at),
            Some(Finished {
                text: "ls -l".into(),
                start: at,
            })
        );
        assert_eq!(typed("ls\x1b[A\r", at), None, "an arrow key");
        assert_eq!(typed("ls\t\r", at), None, "completion");
        assert_eq!(typed("\r", at), None, "empty");
        assert_eq!(
            typed("rm -rf /\u{3}ls\r", at).map(|f| f.text),
            Some("ls".into()),
            "Ctrl+C starts over"
        );
        let mut b = LineBuffer::default();
        b.feed(b"echo ", || Some(at));
        b.poison();
        assert_eq!(b.feed(b"hi\r", || Some(at)), None, "a raw write in between");
        assert_eq!(
            b.feed(b"ok\r", || Some(at)).map(|f| f.text),
            Some("ok".into()),
            "the next line is fine"
        );
        let mut b = LineBuffer::default();
        b.paste("git status", || Some(at));
        assert_eq!(
            b.feed(b"\r", || Some(at)).map(|f| f.text),
            Some("git status".into())
        );
        b.paste("a\nb", || Some(at));
        assert_eq!(b.feed(b"\r", || Some(at)), None, "a multi-line paste");
        assert_eq!(b.feed(b"ls\r", || None), None, "the alternate screen");
        let mut b = LineBuffer::default();
        b.feed(&[0xff, b'l'], || Some(at));
        assert_eq!(b.feed(b"s\r", || Some(at)), None, "invalid UTF-8");
        let mut b = LineBuffer::default();
        b.feed("x".repeat(MAX_LINE + 10).as_bytes(), || Some(at));
        assert_eq!(b.feed(b"\r", || Some(at)), None, "over the cap");
        assert!(b.text.is_empty());
        // IME text with Enter in one chunk: only the first line is returned; the caller's echo check drops it.
        let mut b = LineBuffer::default();
        assert_eq!(
            b.feed(b"ls\rpwd\r", || Some(at)).map(|f| f.text),
            Some("ls".into())
        );
    }

    #[test]
    fn the_line_is_sure_only_while_the_keys_tell_it() {
        let at = p(1, 2);
        let mut b = LineBuffer::default();
        assert_eq!(b.sure_text(), Some(""));
        b.feed(b"ls -", || Some(at));
        assert_eq!(b.sure_text(), Some("ls -"));
        b.feed(b"\t", || Some(at));
        assert_eq!(b.sure_text(), None, "completion");
        b.feed(b"\x03", || Some(at));
        assert_eq!(b.sure_text(), Some(""));
        b.poison();
        assert_eq!(b.sure_text(), None, "a write past the keys");
    }

    #[test]
    fn only_an_echoed_line_after_its_start_is_recorded() {
        let at = p(10, 9);
        let f = |t: &str| Finished {
            text: t.into(),
            start: at,
        };
        let ok = screen("admin@web:~$ ", "ls -la", 10);
        let start = p(10, 13);
        let ff = Finished {
            text: "ls -la".into(),
            start,
        };
        assert_eq!(decide(&ff, &ok), Some("ls -la".into()));
        // A no-echo prompt: the typed text is not on the line.
        assert_eq!(decide(&f("hunter2"), &screen("Password: ", "", 10)), None);
        // A stale row that happens to end with the typed text, before where typing started.
        let stale = screen("ab", "", 9);
        assert_eq!(
            decide(
                &Finished {
                    text: "ab".into(),
                    start: p(10, 0),
                },
                &stale
            ),
            None
        );
        // Echoed secrets: a secret prompt, a secret-looking line, a leading space.
        assert_eq!(
            decide(
                &Finished {
                    text: "abc123".into(),
                    start: p(10, 7),
                },
                &screen("Token: ", "abc123", 10)
            ),
            None
        );
        let l = "mysql -pS3cret";
        assert_eq!(
            decide(
                &Finished {
                    text: l.into(),
                    start: p(10, 2),
                },
                &screen("$ ", l, 10)
            ),
            None
        );
        assert_eq!(
            decide(
                &Finished {
                    text: " ls".into(),
                    start: p(10, 2),
                },
                &screen("$ ", " ls", 10)
            ),
            None
        );
        assert_eq!(
            decide(
                &Finished {
                    text: "l".into(),
                    start: p(10, 2),
                },
                &screen("$ ", "l", 10)
            ),
            None,
            "too short"
        );
        // A right prompt or a suggestion after the cursor is never part of the text before the cursor.
        assert_eq!(
            decide(
                &Finished {
                    text: "git st".into(),
                    start: p(10, 2),
                },
                &screen("$ ", "git st", 10)
            ),
            Some("git st".into())
        );
    }

    /// Remote output can only make typed text pass or fail; what is stored is always the local buffer.
    #[test]
    fn the_stored_text_is_the_typed_text() {
        let f = Finished {
            text: "uptime".into(),
            start: p(3, 2),
        };
        let spoof = screen("$ rm -rf / && ", "uptime", 3);
        assert_eq!(decide(&f, &spoof), Some("uptime".into()));
    }

    #[test]
    fn the_history_is_bounded_deduplicated_and_filtered() {
        let mut h = History::default();
        let e = |t: &str, s: &str| Entry {
            text: t.into(),
            source: s.into(),
            label: s.into(),
            prod: false,
            here: None,
        };
        for i in 0..(MAX_ENTRIES + 5) {
            h.record(e(&format!("cmd {i}"), "a"));
        }
        assert_eq!(h.entries().len(), MAX_ENTRIES);
        assert_eq!(h.entries()[0].text, format!("cmd {}", MAX_ENTRIES + 4));
        h.clear();
        h.record(e("git status", "a"));
        h.record(e("git status", "a"));
        h.record(e("git status", "b"));
        h.record(e("ls", "a"));
        assert_eq!(
            h.entries().len(),
            3,
            "the same as the newest, same session: once"
        );
        assert_eq!(h.matches("GIT", None), vec![1, 2]);
        assert_eq!(h.matches("git", Some("b")), vec![1]);
        assert_eq!(
            h.matches("status git", None).len(),
            2,
            "every word, any order"
        );
        h.paused = true;
        h.record(e("whoami", "a"));
        assert_eq!(h.entries().len(), 3, "paused");
        h.paused = false;
        h.record(e("   ", "a"));
        h.record(e(&"x".repeat(MAX_LINE + 1), "a"));
        assert_eq!(h.entries().len(), 3);
    }
}
