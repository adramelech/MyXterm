//! A sheet with a list of things on a server and what can be done with them: the pods of a cluster, the guests of a
//! Proxmox server, the devices of a tailnet. This is the part they share: the search, the list, the buttons, the notes
//! and the question before something is changed; a [`Source`] knows the things themselves.
//!
//! Nothing is asked by a timer: only when the sheet opens, on Refresh and after a change. A change runs on when the
//! sheet closes; its result is then said in the banner. The question has the rules of the containers panel
//! (CONTAINERS_R1): the thing is looked at again first, Enter that was on its way answers nothing, and for a thing of
//! production its name is typed.

use super::notices::{Closed, sheet_frame};
use super::*;
use crate::auth_card::TYPE_AHEAD_GRACE;
use crate::list_picker::{VISIBLE_ROWS, moved};
use crate::text_input::{InputEvent, TextInput};
use gpui::{EventEmitter, ScrollStrategy, UniformListScrollHandle};
use std::collections::HashMap;
use std::time::Instant;

const WIDTH: f32 = 720.0;
const ROW_H: f32 = 30.0;
/// The keys' place on the search line, in the list, and on the buttons under it.
const MAX_QUERY: usize = 120;

pub(super) struct Cell {
    /// The part of the row it takes.
    pub part: f32,
    pub text: String,
    /// Follows the text and stays whole when that is cut.
    pub end: String,
    pub mono: bool,
    pub color: u32,
}

impl Cell {
    pub fn new(part: f32, text: impl Into<String>) -> Cell {
        Cell {
            part,
            text: text.into(),
            end: String::new(),
            mono: false,
            color: color::TEXT_SECONDARY,
        }
    }

    pub fn name(part: f32, text: impl Into<String>) -> Cell {
        Cell {
            mono: true,
            color: color::TEXT,
            ..Cell::new(part, text)
        }
    }
}

/// One row. The texts are clean already (the crates' own rule).
pub(super) struct Line {
    /// Stays the same while the thing does: the highlight follows it through a refresh.
    pub key: String,
    /// The state's colour, and whether the dot is filled (it runs). The words of the state are in the row too.
    pub dot: Option<(u32, bool)>,
    /// The environment.
    pub env: Option<String>,
    pub cells: Vec<Cell>,
    /// Everything about it, for the tooltip.
    pub whole: String,
}

impl Line {
    fn matches(&self, query: &str) -> bool {
        let mut hay = self.whole.to_lowercase();
        for c in &self.cells {
            hay.push(' ');
            hay.push_str(&c.text.to_lowercase());
        }
        query.split_whitespace().all(|w| hay.contains(w))
    }
}

pub(super) struct Press {
    /// Its name for the keyboard and the tests: "kube-shell".
    pub id: &'static str,
    pub label: String,
    pub kind: ButtonKind,
}

impl Press {
    pub fn new(id: &'static str, label: impl Into<String>, kind: ButtonKind) -> Press {
        Press {
            id,
            label: label.into(),
            kind,
        }
    }
}

/// Above a column. One with a name sorts the list by it when pressed.
pub(super) struct Head {
    pub part: f32,
    pub label: &'static str,
    pub sorts: Option<&'static str>,
    /// The list is sorted by it.
    pub on: bool,
}

/// Where the keyboard is in a question.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum At {
    Name,
    Cancel,
    Do,
}

/// "Delete the pod …?"
pub(super) struct Question<A> {
    pub act: A,
    pub title: String,
    /// What it is and where, then what happens.
    pub text: Vec<String>,
    /// The button that does it.
    pub go: String,
    /// What is typed first on production.
    pub name: String,
}

struct Asked<A> {
    q: Question<A>,
    /// Looked at again when the question opened: `None` until the answer, then why it can't be done.
    checked: Option<Result<(), String>>,
    at: At,
    since: Instant,
    typed: Entity<TextInput>,
    _sub: Subscription,
    _look: gpui::Task<()>,
}

pub(super) trait Source: Sized + 'static {
    /// What a question is about.
    type Act: Clone + 'static;
    /// The name of the sheet for the tests.
    const ID: &'static str;

    fn title(&self) -> &'static str;
    /// The sheet opened, or Refresh was pressed: ask.
    fn refresh(v: &mut ListSheet<Self>, cx: &mut Context<ListSheet<Self>>);
    /// `typed` is what is in the search field.
    fn lines(&self, typed: &str) -> Vec<Line>;
    /// What stands above the search: whose list this is. Each with whether it is a plate of an environment.
    fn whose(&self, cx: &App) -> (Option<String>, String);
    /// What can be done with the row `i` of [`Self::lines`]; the first is what Enter does.
    fn of_row(&self, i: usize) -> Vec<Press>;
    /// What can be done without a row.
    fn of_all(&self) -> Vec<Press>;
    fn press(
        v: &mut ListSheet<Self>,
        id: &'static str,
        row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<ListSheet<Self>>,
    );
    /// What stands above the columns; none: the list needs no words there.
    fn heads(&self) -> Vec<Head> {
        Vec::new()
    }
    /// What there is to say above the list, each with whether it is a problem.
    fn notes(&self) -> Vec<(bool, String)>;
    /// Escape: one step back inside the sheet. `false`: there is none, the sheet closes.
    fn back(
        v: &mut ListSheet<Self>,
        window: &mut Window,
        cx: &mut Context<ListSheet<Self>>,
    ) -> bool;
    /// Whether what the question is about belongs to production, read fresh.
    fn prod(&self, act: &Self::Act, cx: &App) -> bool;
    /// Whether [`Question::name`] is typed first.
    fn typed(&self, act: &Self::Act, cx: &App) -> bool {
        self.prod(act, cx)
    }
    /// The question was answered with yes.
    fn go(v: &mut ListSheet<Self>, act: Self::Act, cx: &mut Context<ListSheet<Self>>);
    /// Whether [`Self::page`] is shown instead of the list: a form, a certificate.
    fn paged(&self) -> bool {
        false
    }
    fn page(_: &ListSheet<Self>, _: &mut Context<ListSheet<Self>>) -> Option<gpui::AnyElement> {
        None
    }
    fn page_buttons(
        _: &ListSheet<Self>,
        _: &mut Context<ListSheet<Self>>,
    ) -> Option<gpui::AnyElement> {
        None
    }
    /// The field that has the keyboard there; `None`: a button.
    fn page_focus(_: &ListSheet<Self>, _: &App) -> Option<FocusHandle> {
        None
    }
    /// A key there, without modifiers but Shift. `false`: it isn't used.
    fn page_key(
        _: &mut ListSheet<Self>,
        _key: &str,
        _shift: bool,
        _: &mut Window,
        _: &mut Context<ListSheet<Self>>,
    ) -> bool {
        false
    }
}

pub(super) struct ListSheet<S: Source> {
    pub s: S,
    pub ws: gpui::WeakEntity<Workspace>,
    /// The window it is drawn in: tabs open there.
    pub win: strips::WinId,
    pub search: Entity<TextInput>,
    focus: FocusHandle,
    lines: Vec<Line>,
    /// Indexes into `lines` that match the search.
    shown: Vec<usize>,
    at: usize,
    /// The highlighted thing left the list with an answer: nothing is highlighted before the user chooses again.
    lost: bool,
    /// When an answer put another thing under the highlight: an Enter that was on its way isn't meant for it.
    fresh: Option<Instant>,
    /// Counts keys, clicks and typed text: whoever opens something later than it was asked for looks whether the user
    /// went on with something else.
    pub stirred: usize,
    /// The search as it was last looked at.
    typed: String,
    /// The button Tab went to.
    mark: Option<&'static str>,
    question: Option<Asked<S::Act>>,
    /// A change that runs: nothing else is offered meanwhile.
    busy: Option<String>,
    /// How the last one ended (true: it failed).
    pub said: Option<(bool, String)>,
    /// Another page came with an answer: the keyboard goes to its place there with the next drawing.
    pub refocus: bool,
    scroll: UniformListScrollHandle,
    _sub: Subscription,
    asking: gpui::Task<()>,
}

impl<S: Source> EventEmitter<Closed> for ListSheet<S> {}

impl<S: Source> Focusable for ListSheet<S> {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.question {
            Some(q) if q.at == At::Name => q.typed.focus_handle(cx),
            Some(_) => self.focus.clone(),
            None if self.s.paged() => S::page_focus(self, cx).unwrap_or_else(|| self.focus.clone()),
            None => self.search.focus_handle(cx),
        }
    }
}

impl<S: Source> ListSheet<S> {
    fn new(
        s: S,
        ws: gpui::WeakEntity<Workspace>,
        win: strips::WinId,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            TextInput::new(tr!(ctx = "search field", "Search"), "", cx)
                .first_line_paste()
                .max_len(MAX_QUERY)
        });
        let sub = cx.subscribe(&search, |v: &mut Self, _, _: &InputEvent, cx| {
            let typed = v.search.read(cx).text();
            // Emptied by another page, which has looked at its list already.
            if typed == v.typed {
                return;
            }
            v.typed = typed;
            v.stirred += 1;
            (v.mark, v.lost) = (None, false);
            // The first that matches.
            v.shown.clear();
            v.changed(cx);
            v.fresh = None;
        });
        let mut v = ListSheet {
            s,
            ws,
            win,
            search,
            focus: cx.focus_handle(),
            lines: Vec::new(),
            shown: Vec::new(),
            at: 0,
            lost: false,
            fresh: None,
            stirred: 0,
            typed: String::new(),
            mark: None,
            question: None,
            busy: None,
            said: None,
            refocus: false,
            scroll: UniformListScrollHandle::new(),
            _sub: sub,
            asking: gpui::Task::ready(()),
        };
        S::refresh(&mut v, cx);
        v.changed(cx);
        v
    }

    /// Asks something; `done` gets the answer unless the sheet closed or something else was asked meanwhile.
    pub fn ask<T: Send + 'static>(
        &mut self,
        work: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let work = cx.background_spawn(work);
        self.asking = cx.spawn(async move |v, cx| {
            let answer = work.await;
            let _ = v.update(cx, |v, cx| {
                done(v, answer, cx);
                v.changed(cx);
            });
        });
        self.changed(cx);
    }

    /// What was asked no longer matters: its answer isn't taken.
    pub fn forget(&mut self) {
        self.asking = gpui::Task::ready(());
    }

    /// The things, or the search, changed.
    pub fn changed(&mut self, cx: &mut Context<Self>) {
        let keep = (self.highlighted()).map(|i| std::mem::take(&mut self.lines[i].key));
        let typed = self.search.read(cx).text();
        self.lines = self.s.lines(typed.trim());
        let query = typed.to_lowercase();
        self.shown = (0..self.lines.len())
            .filter(|&i| self.lines[i].matches(&query))
            .collect();
        let at =
            (keep.as_ref()).and_then(|k| self.shown.iter().position(|&i| &self.lines[i].key == k));
        self.lost = !self.shown.is_empty() && (self.lost || keep.is_some() && at.is_none());
        self.at = at.unwrap_or(0);
        if at.is_none() && self.highlighted().is_some() {
            self.fresh = Some(cx.background_executor().now());
        }
        self.scroll.scroll_to_item(self.at, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Another list is shown now: from its top, nothing searched.
    pub fn turned(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |t, cx| t.set_text("", cx));
        (self.at, self.mark, self.said) = (0, None, None);
        (self.lost, self.typed) = (false, String::new());
        self.shown.clear();
        window.focus(&self.search.focus_handle(cx), cx);
        self.changed(cx);
    }

    fn highlighted(&self) -> Option<usize> {
        (self.shown.get(self.at).copied()).filter(|_| !self.lost)
    }

    pub fn offered(&self) -> Vec<Press> {
        match self.highlighted() {
            Some(i) if self.busy.is_none() => self.s.of_row(i),
            _ => Vec::new(),
        }
    }

    fn press(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.stirred += 1;
        // A click takes the keyboard to its button: back to the search.
        window.focus(&self.search.focus_handle(cx), cx);
        let row = (self.offered().iter())
            .any(|p| p.id == id)
            .then(|| self.highlighted())
            .flatten();
        let head = self.s.heads().iter().any(|h| h.sorts == Some(id));
        if row.is_some()
            || head
            || self.busy.is_none() && self.s.of_all().iter().any(|p| p.id == id)
        {
            S::press(self, id, row, window, cx);
            cx.notify();
        }
    }

    // ---------------------------------------------------------------- the question

    /// Opens a question; `look` finds out whether the thing is still what the question says.
    pub fn question(
        &mut self,
        q: Question<S::Act>,
        look: impl Future<Output = Result<(), String>> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = cx.new(|cx| {
            TextInput::new(&q.name, "", cx)
                .mono()
                .first_line_paste()
                .max_len(300)
        });
        let sub = cx.subscribe(&typed, |_, _, _: &InputEvent, cx| cx.notify());
        let look = cx.background_spawn(look);
        let task = cx.spawn(async move |v, cx| {
            let answer = look.await;
            let _ = v.update(cx, |v, cx| {
                if let Some(q) = v.question.as_mut() {
                    q.checked = Some(answer);
                }
                cx.notify();
            });
        });
        let at = match self.s.typed(&q.act, cx) {
            true => At::Name,
            false => At::Cancel,
        };
        self.said = None;
        self.question = Some(Asked {
            q,
            checked: None,
            at,
            since: cx.background_executor().now(),
            typed,
            _sub: sub,
            _look: task,
        });
        window.focus(&self.focus_handle(cx), cx);
        cx.notify();
    }

    /// Whether the question's act may run now, read fresh: what became production meanwhile needs the name too.
    fn may_go(&self, cx: &App) -> bool {
        self.question.as_ref().is_some_and(|q| {
            q.checked == Some(Ok(()))
                && (!self.s.typed(&q.q.act, cx)
                    || !q.q.name.is_empty() && q.typed.read(cx).text().trim() == q.q.name)
        })
    }

    #[cfg(test)]
    pub fn question_text(&self) -> String {
        (self.question.as_ref()).map_or_else(String::new, |q| q.q.text.join("\n"))
    }

    #[cfg(test)]
    pub fn asks(&self) -> bool {
        self.question.is_some()
    }

    /// The thing was looked at again and is as the question says.
    #[cfg(test)]
    pub fn checked(&self) -> bool {
        self.question
            .as_ref()
            .is_some_and(|q| q.checked == Some(Ok(())))
    }

    fn end_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.question = None;
        self.mark = None;
        // The next Enter of the same burst was meant for the question, not for the row under it.
        self.fresh = Some(cx.background_executor().now());
        window.focus(&self.search.focus_handle(cx), cx);
        cx.notify();
    }

    fn answer(&mut self, at: At, window: &mut Window, cx: &mut Context<Self>) {
        let Some(q) = self.question.as_ref() else {
            return;
        };
        // Not by the click or key that was on its way when the question appeared.
        let early = early(Some(q.since), cx);
        match at {
            // The name is there: on to the button. It still takes an Enter of its own.
            At::Name => {
                if self.may_go(cx) {
                    self.step(true, window, cx);
                }
            }
            At::Cancel => self.end_question(window, cx),
            At::Do if !early && self.may_go(cx) => {
                let act = q.q.act.clone();
                self.end_question(window, cx);
                S::go(self, act, cx);
            }
            // A click took the keyboard to the button: back to where it was.
            At::Do => {
                window.focus(&self.focus_handle(cx), cx);
                cx.notify();
            }
        }
    }

    /// Runs a change, `words` meanwhile. It goes on when the sheet closes; its result is then in the banner.
    pub fn carry_out(
        &mut self,
        words: String,
        work: impl Future<Output = (bool, String)> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        self.busy = Some(words);
        let ws = self.ws.clone();
        let work = cx.background_spawn(work);
        cx.spawn(async move |v, cx| {
            let said = work.await;
            let open = v.update(cx, |v, cx| {
                v.busy = None;
                v.said = Some(said.clone());
                S::refresh(v, cx);
                v.changed(cx);
            });
            if open.is_err() {
                let _ = ws.update(cx, |ws, cx| {
                    ws.banner = Some(said.1);
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// Closes the sheet, then runs `f` in the window it was drawn in.
    pub fn close_and(
        &mut self,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.emit(Closed);
        let (ws, win) = (self.ws.clone(), self.win);
        // After the sheet gave the keyboard back.
        cx.defer(move |cx| {
            let _ = ws.update(cx, |ws, cx| ws.in_strip(win, cx, f));
        });
    }

    // ---------------------------------------------------------------- keys

    fn step(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let next = |i: usize, n: usize| (i + if back { n - 1 } else { 1 }) % n;
        let typed = (self.question.as_ref()).is_some_and(|q| self.s.typed(&q.q.act, cx));
        if let Some(q) = self.question.as_mut() {
            let stops: &[At] = match typed {
                true => &[At::Name, At::Cancel, At::Do],
                false => &[At::Cancel, At::Do],
            };
            let i = stops.iter().position(|s| *s == q.at).unwrap_or(0);
            q.at = stops[next(i, stops.len())];
            window.focus(&self.focus_handle(cx), cx);
        } else {
            // None (the search) is a stop too.
            let stops: Vec<Option<&'static str>> = std::iter::once(None)
                .chain(self.offered().iter().map(|p| Some(p.id)))
                .chain(self.s.of_all().iter().map(|p| Some(p.id)))
                .chain(self.s.heads().iter().filter_map(|h| h.sorts).map(Some))
                .collect();
            let i = stops.iter().position(|s| *s == self.mark).unwrap_or(0);
            self.mark = stops[next(i, stops.len())];
        }
        cx.notify();
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.stirred += 1;
        let key = ev.keystroke.key.as_str();
        let m = &ev.keystroke.modifiers;
        if m.control || m.alt || m.platform {
            return;
        }
        let asking = self.question.as_ref().map(|q| q.at);
        if asking.is_none() && self.s.paged() {
            let used = match key {
                "escape" => {
                    if !S::back(self, window, cx) {
                        cx.emit(Closed);
                    }
                    true
                }
                // A held key's repeats press nothing.
                "enter" | "space" if ev.is_held => true,
                _ => S::page_key(self, key, m.shift, window, cx),
            };
            if used {
                cx.stop_propagation();
            }
            return;
        }
        match (key, asking) {
            ("escape", Some(_)) => self.end_question(window, cx),
            ("escape", None) => {
                if !S::back(self, window, cx) {
                    cx.emit(Closed);
                }
            }
            ("tab", _) => self.step(m.shift, window, cx),
            // A held key's repeats press nothing: the Enter that opened the question must not answer it.
            ("enter", _) if ev.is_held => {}
            ("enter", Some(at)) => self.answer(at, window, cx),
            ("left" | "right", Some(At::Cancel | At::Do)) => self.step(key == "left", window, cx),
            ("space", Some(at @ (At::Cancel | At::Do))) if !ev.is_held => {
                self.answer(at, window, cx)
            }
            // Not on a thing that came under the highlight a moment ago.
            ("enter", None) if early(self.fresh, cx) => {}
            ("enter", None) => {
                // Without a button chosen: the row's first, when that only opens something.
                let first = self.offered().into_iter().next();
                let first = first
                    .filter(|p| p.kind == ButtonKind::Primary)
                    .map(|p| p.id);
                if let Some(id) = self.mark.or(first) {
                    self.press(id, window, cx);
                }
            }
            (_, None) => {
                let empty = self.search.read(cx).text().trim().is_empty();
                match moved(key, Some(self.at), self.shown.len(), empty) {
                    Some(at) => {
                        let first = std::mem::take(&mut self.lost) && matches!(key, "up" | "down");
                        self.at = if first { 0 } else { at };
                        (self.mark, self.fresh) = (None, None);
                        self.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
                        cx.notify();
                    }
                    None => return,
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    // ---------------------------------------------------------------- drawing

    fn row(&self, pos: usize, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let l = self.lines.get(*self.shown.get(pos)?)?;
        let (on, tints) = (self.at == pos && !self.lost, theme::tints());
        // The plate stands in the widest cell, the first of those, so that the columns stay in line.
        let wide = (l.cells.iter().enumerate().rev())
            .max_by(|a, b| a.1.part.total_cmp(&b.1.part))
            .map(|(i, _)| i);
        let cell = |(i, x): (usize, &Cell)| {
            let text = div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(c(x.color))
                .when(x.mono, |d| d.font_family(theme::MONO_FONT))
                .child(x.text.clone());
            div()
                .w(gpui::relative(x.part))
                .flex_shrink(1.0)
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.0))
                .children(
                    (l.env.as_deref().filter(|_| wide == Some(i))).map(|e| env_plate(e, true)),
                )
                .child(text)
                .when(!x.end.is_empty(), |d| {
                    // One word space, as if it were one text.
                    d.gap(px(4.0)).child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_color(c(x.color))
                            .child(x.end.clone()),
                    )
                })
        };
        Some(
            div()
                .id(("list-sheet-row", pos))
                .debug_selector(move || format!("{}-row-{pos}", S::ID))
                .role(gpui::Role::ListItem)
                .aria_label(l.whole.clone())
                .aria_selected(on)
                // A row takes the width of its text otherwise: a long name pushed the rest out of the sheet.
                .w_full()
                .h(px(ROW_H))
                .px(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .rounded(px(size::R_MD))
                .cursor_pointer()
                .when(on && tints, |d| d.bg(c(color::SELECTED)))
                // High contrast has no tinted fills: an outline in the focus colour.
                .when(on && !tints, |d| {
                    d.border_2().border_color(c(color::ACCENT))
                })
                .when(!on, |d| d.hover(|s| s.bg(c(color::HOVER))))
                .tooltip(crate::files_panel::tip(l.whole.clone(), &[]))
                .on_click(cx.listener(move |v, _, window, cx| {
                    v.stirred += 1;
                    (v.at, v.lost) = (pos, false);
                    (v.mark, v.fresh) = (None, None);
                    window.focus(&v.search.focus_handle(cx), cx);
                    cx.notify();
                }))
                .children(l.dot.map(|(col, filled)| {
                    div()
                        .size(px(8.0))
                        .flex_none()
                        .rounded_full()
                        .border_1()
                        .border_color(c(col))
                        .when(filled, |d| d.bg(c(col)))
                }))
                .children(l.cells.iter().enumerate().map(cell))
                .into_any_element(),
        )
    }

    fn button(&self, p: Press, cx: &mut Context<Self>) -> gpui::AnyElement {
        let id = p.id;
        Workspace::button_kind(id, "", p.label, p.kind)
            .debug_selector(move || id.into())
            .when(self.mark == Some(id), marked)
            .on_click(cx.listener(move |v, _, window, cx| v.press(id, window, cx)))
            .into_any_element()
    }

    fn list_body(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let n = self.shown.len();
        let mut notes: Vec<(bool, String)> =
            (self.busy.iter().map(|b| (false, b.clone()))).collect();
        notes.extend(self.said.clone());
        notes.extend(self.s.notes());
        if !self.lines.is_empty() && n == 0 {
            notes.push((false, tr!("Nothing here matches the search.").into()));
        }
        let mut v = vec![self.search.clone().into_any_element()];
        v.extend(notes.into_iter().map(|(bad, text)| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(if bad {
                    color::WARN
                } else {
                    color::TEXT_SECONDARY
                }))
                .child(text)
                .into_any_element()
        }));
        let heads = self.s.heads();
        if n > 0 && !heads.is_empty() {
            v.push(self.head_row(heads, cx));
        }
        if n > 0 {
            v.push(
                crate::page_scroll::tracked_rows(
                    "list-sheet-bar",
                    div().w_full().min_h_0().flex().flex_col(),
                    &self.scroll,
                    gpui::uniform_list(
                        "list-sheet-rows",
                        n,
                        cx.processor(|v, range: std::ops::Range<usize>, _, cx| {
                            range.filter_map(|i| v.row(i, cx)).collect::<Vec<_>>()
                        }),
                    )
                    .track_scroll(&self.scroll)
                    .h(px(ROW_H * n.min(VISIBLE_ROWS) as f32))
                    .pr(px(crate::page_scroll::ROOM)),
                )
                .into_any_element(),
            );
        }
        v
    }

    /// In line with the cells of [`Self::row`].
    fn head_row(&self, heads: Vec<Head>, cx: &mut Context<Self>) -> gpui::AnyElement {
        div()
            .flex_none()
            .w_full()
            .pl(px(8.0))
            .pr(px(8.0 + crate::page_scroll::ROOM))
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(size::UI_SECONDARY))
            .children(heads.into_iter().map(|h| {
                let words = match h.on {
                    true => format!("{} \u{25be}", h.label),
                    false => h.label.to_owned(),
                };
                let cell = div()
                    .id(h.label)
                    .w(gpui::relative(h.part))
                    .flex_shrink(1.0)
                    .min_w_0()
                    .rounded(px(size::R_SM))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(c(match h.on {
                        true => color::TEXT,
                        false => color::TEXT_SECONDARY,
                    }))
                    .child(words);
                match h.sorts {
                    None => cell,
                    Some(id) => cell
                        .debug_selector(move || id.into())
                        .role(gpui::Role::Button)
                        .aria_label(tr!("Sort by {column}", column = h.label))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .when(self.mark == Some(id), marked)
                        .on_click(cx.listener(move |v, _, window, cx| v.press(id, window, cx))),
                }
            }))
            .into_any_element()
    }

    fn whose(&self, cx: &App) -> gpui::AnyElement {
        let (env, text) = self.s.whose(cx);
        div()
            .debug_selector(|| "list-sheet-whose".into())
            .flex()
            .items_center()
            .gap_2()
            .children(env.map(|e| env_plate(&e, true)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(c(color::TEXT))
                    .child(text),
            )
            .into_any_element()
    }

    fn question_body(&self, a: &Asked<S::Act>, cx: &App) -> Vec<gpui::AnyElement> {
        let prod = self.s.prod(&a.q.act, cx);
        let line = |text: String, col: u32| div().text_color(c(col)).child(text).into_any_element();
        let mut v = vec![
            div()
                .flex()
                .items_center()
                .gap_2()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(c(color::TEXT))
                .when(prod, |d| d.child(env_plate("prod", true)))
                .child(div().min_w_0().child(a.q.title.clone()))
                .into_any_element(),
        ];
        v.extend((a.q.text.iter()).map(|t| line(t.clone(), color::TEXT_SECONDARY)));
        match &a.checked {
            None => v.push(line(tr!("Checking\u{2026}").into(), color::TEXT_SECONDARY)),
            Some(Err(e)) => v.push(line(e.clone(), color::WARN)),
            Some(Ok(())) => {}
        }
        if prod {
            v.push(line(
                tr!(safety, "This belongs to PROD.").into(),
                color::PROD_TEXT,
            ));
        }
        if self.s.typed(&a.q.act, cx) {
            v.push(line(
                tr!(safety, "Type its name to go on: {name}", name = a.q.name),
                color::TEXT,
            ));
            // The body cuts at its edges: room for the ring.
            v.push(
                div()
                    .pl(px(2.0))
                    .pb(px(2.0))
                    .child(a.typed.clone())
                    .into_any_element(),
            );
        }
        v
    }

    fn question_buttons(&self, a: &Asked<S::Act>, cx: &mut Context<Self>) -> gpui::Div {
        let (prod, can) = (self.s.prod(&a.q.act, cx), self.may_go(cx));
        div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap_3()
            .child(
                Workspace::button(
                    "list-sheet-cancel",
                    "",
                    tr!(button, ctx = "session tree", "Cancel"),
                    false,
                )
                .debug_selector(|| "list-sheet-cancel".into())
                .when(a.at == At::Cancel, marked)
                .on_click(cx.listener(|v, _, window, cx| v.answer(At::Cancel, window, cx))),
            )
            .child(
                Workspace::button_kind("list-sheet-do", "", a.q.go.clone(), ButtonKind::Danger)
                    .debug_selector(|| "list-sheet-do".into())
                    .when(prod, |d| d.bg(c(color::PROD)).text_color(c(color::ON_FILL)))
                    .when(!can, |d| d.opacity(0.45))
                    .when(a.at == At::Do, marked)
                    .on_click(cx.listener(|v, ev: &gpui::ClickEvent, window, cx| {
                        // The keyboard answers through `key_down`, which knows a held key.
                        if !ev.is_keyboard() {
                            v.answer(At::Do, window, cx);
                        }
                    })),
            )
    }

    fn list_buttons(&self, cx: &mut Context<Self>) -> gpui::Div {
        let row = self.offered();
        let all = match self.busy {
            None => self.s.of_all(),
            Some(_) => Vec::new(),
        };
        let mut d = div().flex().flex_wrap().items_center().gap_2();
        for p in row {
            d = d.child(self.button(p, cx));
        }
        // Together: where there isn't room for all, Close goes down with the others and not alone.
        let mut right = div()
            .flex()
            .flex_wrap()
            .flex_grow(1.0)
            .justify_end()
            .items_center()
            .gap_2();
        for p in all {
            right = right.child(self.button(p, cx));
        }
        d.child(
            right.child(
                Workspace::button(
                    "list-sheet-close",
                    "",
                    tr!(ctx = "notifications", "Close"),
                    false,
                )
                .debug_selector(|| "list-sheet-close".into())
                .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
            ),
        )
    }
}

/// Whether `since` is so short ago that a key or click was on its way before.
fn early(since: Option<Instant>, cx: &App) -> bool {
    let now = cx.background_executor().now();
    since.is_some_and(|s| now.saturating_duration_since(s) < TYPE_AHEAD_GRACE)
}

/// The button that Enter presses: the keyboard ring, inside a button that has no fill of its own (BUG-212).
pub(super) fn marked<E: Styled>(mut button: E) -> E {
    let ring = theme::focus_ring_for(&mut button);
    button.shadow(ring)
}

impl<S: Source> Render for ListSheet<S> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.refocus) {
            window.focus(&self.focus_handle(cx), cx);
        }
        let mut frame = sheet_frame(S::ID, self.s.title(), &self.focus, WIDTH)
            .on_key_down(cx.listener(Self::key_down));
        if let Some(q) = &self.question {
            frame = frame
                .child(self.whose(cx))
                .children(self.question_body(q, cx))
                .footer(self.question_buttons(q, cx));
        } else if let Some(page) = self.s.paged().then(|| S::page(self, cx)).flatten() {
            frame = frame.child(page);
            if let Some(buttons) = S::page_buttons(self, cx) {
                frame = frame.footer(buttons);
            }
        } else {
            frame = frame
                .child(self.whose(cx))
                .children(self.list_body(cx))
                .footer(self.list_buttons(cx));
        }
        frame.finish()
    }
}

/// The saved sessions by where they go, read once when a list opens: to open one instead of a second for the same
/// address, and to say what is production.
#[derive(Default)]
pub(super) struct Known(HashMap<String, Vec<Saved>>);

struct Saved {
    id: String,
    name: String,
    ssh: bool,
    environment: Option<String>,
}

/// What is saved for one machine.
#[derive(Clone, Default, PartialEq, Debug)]
pub(super) struct Kept {
    /// The SSH session to open.
    pub ssh: Option<String>,
    /// Its name, else that of a session of another kind.
    pub name: Option<String>,
    /// Of all its sessions, whatever their kind.
    pub environment: Option<String>,
}

/// A host as people type it, to compare.
fn plain(host: &str) -> String {
    host.trim().trim_end_matches('.').to_lowercase()
}

impl Known {
    /// What is saved for the machine with these names and addresses. One of production comes before the others: to take
    /// too much for production is the safe side.
    pub fn of<'a>(&self, hosts: impl IntoIterator<Item = &'a str>) -> Kept {
        let all: Vec<&Saved> = (hosts.into_iter())
            .filter_map(|h| self.0.get(&plain(h)))
            .flatten()
            .collect();
        let prod = |s: &&&Saved| myxterm_sessions::is_prod_tag(s.environment.as_deref());
        let ssh: Vec<&Saved> = all.iter().copied().filter(|s| s.ssh).collect();
        let open = ssh.iter().find(prod).or(ssh.first());
        let first = all.iter().find(prod).or(open).or(all.first());
        Kept {
            ssh: open.map(|s| s.id.clone()),
            name: open.or(first).map(|s| s.name.clone()),
            environment: first.and_then(|s| s.environment.clone()),
        }
    }
}

impl Workspace {
    /// The saved sessions, to find the one of a machine in a list.
    pub(super) fn known(&self) -> Known {
        let all = self.store.as_ref().map(|s| s.entries()).unwrap_or_default();
        let mut by: HashMap<String, Vec<Saved>> = HashMap::new();
        for e in all {
            let host = plain(&e.host);
            if !host.is_empty() {
                by.entry(host).or_default().push(Saved {
                    id: e.id.clone(),
                    name: e.name.clone(),
                    ssh: e.kind == Kind::Ssh,
                    environment: e.environment.clone(),
                });
            }
        }
        Known(by)
    }

    pub(super) fn open_list<S: Source>(
        &mut self,
        s: S,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ListSheet<S>>> {
        // One sheet at a time: nothing is asked for one that doesn't open.
        if self.sheet.is_some() {
            return None;
        }
        let (me, win) = (cx.weak_entity(), self.strips[self.strip_in(window)].win);
        let sheet = cx.new(|cx| ListSheet::new(s, me, win, cx));
        let focus = sheet.focus_handle(cx);
        self.open_sheet(sheet.clone(), &focus, window, cx);
        if let Some(open) = self.sheet.as_mut() {
            let sheet = sheet.clone();
            open.focus = Box::new(move |cx| sheet.focus_handle(cx));
        }
        Some(sheet)
    }
}

/// Runs `work`, which waits for a program or a network, on a thread of its own.
pub(super) async fn beside<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = futures::channel::oneshot::channel();
    (std::thread::Builder::new().name("list-sheet".into()))
        .spawn(move || {
            let _ = tx.send(work());
        })
        .ok()?;
    rx.await.ok()
}
