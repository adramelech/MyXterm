//! The Snippets side of the panel under the session tree (AUTO-001): saved commands for the terminal in front, by
//! double-click or Enter, and their rows in the command box.
//!
//! A snippet goes the way of a paste (paste guard, PROD rules), without Enter (a button can press it, `snippet_bar`); one with variables asks for them
//! first. "Run on hosts" only fills in that page's command field.

use super::sidebar_history::Side;
use super::*;
use crate::snippet_sheet::{SheetEvent, SnippetSheet, Target, Use};
use crate::text_input::TextInput;
use gpui::{UniformListScrollHandle, uniform_list};
use myxterm_l10n::tr;
use myxterm_snippets::{Snippet, Store};

const ROW: f32 = 22.0;

pub(super) struct SnippetsPanel {
    /// Read when first needed.
    store: Option<Result<Store, String>>,
    filter: Entity<TextInput>,
    selected: Option<String>,
    scroll: UniformListScrollHandle,
    note: Option<String>,
    /// The snippet the last click was on: a double-click counts only for one.
    pressed: Option<String>,
    pub sheet: Option<(Entity<SnippetSheet>, Option<gpui::FocusHandle>)>,
    /// The window that shows the sheet.
    pub win: strips::WinId,
}

impl SnippetsPanel {
    pub fn new(cx: &mut Context<Workspace>) -> SnippetsPanel {
        SnippetsPanel {
            store: None,
            filter: cx.new(|cx| {
                TextInput::new(tr!("Filter snippets"), "", cx)
                    .first_line_paste()
                    .max_len(256)
            }),
            selected: None,
            scroll: UniformListScrollHandle::new(),
            note: None,
            pressed: None,
            sheet: None,
            win: strips::WinId::MAIN,
        }
    }

    fn all(&self) -> &[Snippet] {
        match &self.store {
            Some(Ok(s)) => s.all(),
            _ => &[],
        }
    }

    pub fn get(&self, id: &str) -> Option<&Snippet> {
        self.all().iter().find(|s| s.id == id)
    }

    /// The snippets, if their file was read and understood.
    pub fn read(&self) -> Option<&Store> {
        self.store.as_ref()?.as_ref().ok()
    }
}

impl Workspace {
    /// The snippets, read from the disk on first use; an unreadable file is tried again at each call.
    pub(super) fn snippets(&mut self) -> Result<&mut Store, String> {
        if !matches!(self.snip.store, Some(Ok(_))) {
            let loaded = if self.demo {
                let name = format!("myxterm-demo-snippets-{}.toml", std::process::id());
                Ok(Store::empty(std::env::temp_dir().join(name)))
            } else {
                match myxterm_sessions::data_dir() {
                    Some(d) => read(&d),
                    None => Err(tr!("No home directory: snippets are unavailable.").to_owned()),
                }
            };
            self.snip.store = Some(loaded);
        }
        match self.snip.store.as_mut() {
            Some(Ok(s)) => Ok(s),
            Some(Err(e)) => Err(e.clone()),
            None => Err(String::new()),
        }
    }

    /// "Command suggestions" as chosen, or off while a policy holds the setting (TERM-147).
    pub(super) fn sync_suggestions(&mut self, cx: &mut Context<Self>) {
        let locked = settings_page::Policy::current()
            .lock_of(settings_page::SUGGESTIONS)
            .is_some();
        crate::terminal_view::suggest_view::set_mode(
            self.suggestions.mode().in_pane(locked, false),
        );
        self.suggest_snippets(cx);
        self.read_snippets_in_sight(cx);
        self.read_runbooks_for_open_panel(cx);
    }

    /// The panel or the bar was left open at the last end: nobody presses its button, so its file is read here, off the
    /// UI thread.
    pub(super) fn read_snippets_in_sight(&mut self, cx: &mut Context<Self>) {
        let panel = self.history.on && self.history.side == Side::Snippets;
        if !(panel || self.snippet_bar.on) || self.snip.store.is_some() {
            return;
        }
        let Some(dir) = myxterm_sessions::data_dir().filter(|_| !self.demo) else {
            // The demo's own list, or what is wrong: no file is read.
            let _ = self.snippets();
            return;
        };
        cx.spawn(async move |ws, cx| {
            let read = cx.background_spawn(async move { read(&dir) }).await;
            let _ = ws.update(cx, |ws, cx| {
                // Not over what was read, and perhaps changed, meanwhile.
                if ws.snip.store.is_none() {
                    ws.snip.store = Some(read);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Gives the panes the snippets a suggestion may offer; none while suggestions are off. A file not read yet is
    /// read off the UI thread.
    fn suggest_snippets(&mut self, cx: &mut Context<Self>) {
        use crate::terminal_view::suggest_view::{mode, set_snippets};
        // SYNC-001 M10: one that came from another computer is offered after its first use, not before.
        let lines = |ws: &Workspace, all: &[Snippet]| -> Vec<String> {
            all.iter()
                .filter(|s| (ws.sync_mark(myxterm_sync::item::What::Snippet, &s.id)).is_none())
                .filter_map(|s| myxterm_suggest::snippet_line(&s.text))
                .collect()
        };
        if mode() == myxterm_suggest::Mode::Off {
            return set_snippets(Vec::new(), cx);
        }
        if matches!(self.snip.store, Some(Ok(_))) || self.demo {
            return set_snippets(lines(self, self.snip.all()), cx);
        }
        let Some(dir) = myxterm_sessions::data_dir() else {
            return;
        };
        cx.spawn(async move |ws, cx| {
            let read = cx
                .background_spawn(async move { Store::load(dir.join("snippets.toml")) })
                .await;
            let _ = ws.update(cx, |ws, cx| {
                // Turned off, or read and perhaps changed by the Snippets panel meanwhile.
                if matches!(ws.snip.store, Some(Ok(_))) || mode() == myxterm_suggest::Mode::Off {
                    ws.suggest_snippets(cx);
                } else if let Ok(s) = read {
                    set_snippets(lines(ws, s.all()), cx);
                }
            });
        })
        .detach();
    }

    /// Why the snippets can't be read.
    pub(super) fn snippets_problem(&self) -> Option<String> {
        self.snip.store.as_ref()?.as_ref().err().cloned()
    }

    /// Every snippet, for the command box.
    pub(super) fn palette_snippets(&self) -> &[Snippet] {
        self.snip.all()
    }

    fn snippet_rows(&self, cx: &App) -> Vec<String> {
        let filter = self.snip.filter.read(cx).text();
        match &self.snip.store {
            Some(Ok(s)) => s.matches(&filter).iter().map(|s| s.id.clone()).collect(),
            _ => Vec::new(),
        }
    }

    /// The terminal that has the keyboard in the tab in front of strip `s`.
    pub(super) fn snippet_target(&self, s: usize, alone: bool, cx: &App) -> Option<Target> {
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_of(s)) else {
            return None;
        };
        let view = &t.panes.get(t.focused)?.view;
        let (_, _, prod) = self.history_source(view, cx);
        Some(Target {
            view: view.downgrade(),
            // The identity strip's own text, as the monitor shows it: never a title that the host set.
            label: view.read(cx).identity().default_title(),
            prod: prod || view.read(cx).link().prod(),
            alone,
            enter: Enter::No,
        })
    }

    /// Puts snippet `id` into the terminal in front of the window it was chosen in; variables are asked for first.
    pub(super) fn use_snippet(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.put_snippet(id, false, window, cx);
    }

    /// `alone`: into that terminal only, also while it is in multi-input. That is a button of the bar, which can press
    /// Enter.
    pub(super) fn put_snippet(
        &mut self,
        id: &str,
        alone: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.snip.note = None;
        self.sync_looked(myxterm_sync::item::What::Snippet, id, cx);
        let Some(s) = self.snip.get(id).cloned() else {
            return;
        };
        let strip = self.strip_in(window);
        let Some(mut target) = self.snippet_target(strip, alone, cx) else {
            self.snippet_says(
                tr!("Switch to a terminal tab to use a snippet.").into(),
                window,
                cx,
            );
            return;
        };
        if alone {
            target.enter = self.snippet_bar.enter_of(&s);
            // Once, at the click: the sheet for the variables says in every frame whether Enter comes.
            if target.enter == Enter::Yes
                && (target.view.upgrade())
                    .is_some_and(|v| crate::place::leads_to_prod(v.read(cx).identity()))
            {
                target.enter = Enter::ProdPlace;
            }
        }
        if let Err(why) = self.insert_or_ask(s, target, window, cx) {
            self.snippet_says(why.into(), window, cx);
        }
    }

    /// Puts a text into that terminal; its variables are asked for first. Enter comes behind it only if the target says so,
    /// and only `put_snippet` makes one that does.
    pub(super) fn insert_or_ask(
        &mut self,
        s: Snippet,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        if !myxterm_snippets::variables(&s.text).is_empty() {
            let to = Use::Insert(target);
            self.open_snippet_sheet(window, cx, |w, cx| SnippetSheet::fill(s, to, w, cx));
            return Ok(());
        }
        let text = myxterm_snippets::fill(&s.text, |_| "");
        if let Some(view) = target.view.upgrade() {
            let why = target.insert(&text, cx)?;
            window.focus(&view.focus_handle(cx), cx);
            if let Some(why) = why {
                self.snippet_says(why.into(), window, cx);
            }
        }
        cx.notify();
        Ok(())
    }

    /// In the panel when it is in sight, else at the bottom of the window.
    pub(super) fn snippet_says(&mut self, why: String, window: &Window, cx: &mut Context<Self>) {
        if self.side_shown(Side::Snippets) && self.strip_in(window) == MAIN_STRIP {
            self.snip.note = Some(why);
        } else {
            self.info = Some(why);
        }
        cx.notify();
    }

    fn run_snippet_on(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.snip.note = None;
        self.sync_looked(myxterm_sync::item::What::Snippet, id, cx);
        let Some(s) = self.snip.get(id).cloned() else {
            return;
        };
        // Written by hand, a line can have a break at its end.
        let text = myxterm_snippets::without_end(&s.text);
        if text.contains(['\n', '\r']) {
            self.snippet_says(
                tr!("\u{201c}Run command on hosts\u{201d} takes one line; this snippet has more.")
                    .into(),
                window,
                cx,
            );
        } else if myxterm_snippets::variables(&s.text).is_empty() {
            let text = myxterm_snippets::fill(text, |_| "");
            self.command_to_run_on(&text, window, cx);
        } else {
            self.open_snippet_sheet(window, cx, |w, cx| SnippetSheet::fill(s, Use::RunOn, w, cx));
        }
    }

    pub(super) fn command_to_run_on(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_run_on(window, cx);
        let view = self.tabs.iter().find_map(|t| match t {
            Tab::RunOn(v) => Some(v.clone()),
            _ => None,
        });
        if let Some(v) = view
            && !v.update(cx, |v, cx| v.set_command(text, cx))
        {
            self.info = Some(
                tr!("\u{201c}Run command on hosts\u{201d} is busy: its command was left as it is.")
                    .into(),
            );
        }
    }

    pub(super) fn edit_snippet(
        &mut self,
        id: Option<&str>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(e) = self.snippets() {
            self.snippet_says(e, window, cx);
            return;
        }
        if let Some(id) = id {
            self.sync_looked(myxterm_sync::item::What::Snippet, id, cx);
        }
        let old = id.and_then(|id| self.snip.get(id).cloned());
        if id.is_some() && old.is_none() {
            return;
        }
        let text = text.to_owned();
        let button = (
            id.is_some_and(|id| self.snippet_bar.has(id)),
            (old.as_ref()).map_or(Enter::No, |s| self.snippet_bar.enter_of(s)),
        );
        self.open_snippet_sheet(window, cx, move |w, cx| match old {
            Some(s) => SnippetSheet::edit(Some(s.id), &s.name, &s.text, button, w, cx),
            None => SnippetSheet::edit(None, "", &text, (false, Enter::No), w, cx),
        });
    }

    pub(super) fn open_snippet_sheet(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(&mut Window, &mut Context<SnippetSheet>) -> SnippetSheet,
    ) {
        (self.menu, self.palette) = (None, None);
        if let Some((open, _)) = &self.snip.sheet {
            // It covers its own window only. A second one would take its place, with what was typed there.
            let why = if open.read(cx).fills() {
                tr!(
                    "Another window asks for the values of a snippet: insert or close that one first."
                )
            } else {
                tr!("Save or close the snippet that is open in another window first.")
            };
            self.info = Some(why.into());
            return cx.notify();
        }
        let ret = window.focused(cx).filter(|h| *h != self.menu_focus);
        self.snip.win = self.strips[self.strip_in(window)].win;
        let sheet = cx.new(|cx| build(window, cx));
        let sub = self.hub_subscribe(&sheet, cx, Self::snippet_event);
        self._subs.push(sub);
        self.snip.sheet = Some((sheet, ret));
        cx.notify();
    }

    fn snippet_event(
        &mut self,
        sheet: &Entity<SnippetSheet>,
        ev: &SheetEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (mut run_on, mut saved) = (None, None);
        let done = match ev {
            SheetEvent::Close => Ok(()),
            SheetEvent::Inserted(_, why) => {
                if let Some(why) = why {
                    self.snippet_says((*why).into(), window, cx);
                }
                Ok(())
            }
            SheetEvent::RunOn(text) => {
                run_on = Some(text.clone());
                Ok(())
            }
            SheetEvent::Remove(id) => {
                (self.snippets()).and_then(|s| s.remove(id).map_err(|e| not_saved(&e)))
            }
            SheetEvent::SaveRunbook(owner, text) => self.save_runbook(owner, text, cx),
            // Said before anything is written.
            SheetEvent::Save {
                id, button: true, ..
            } if self.snippet_buttons_n() >= snippet_bar::MAX_BUTTONS
                && !(id.as_ref()).is_some_and(|id| self.snippet_bar.has(id)) =>
            {
                Err(tr!(
                    "The snippet bar has {n} buttons already.",
                    n = snippet_bar::MAX_BUTTONS
                ))
            }
            SheetEvent::Save { id, name, text, .. } => self.snippets().and_then(|s| {
                match id {
                    Some(id) => s
                        .update(Snippet {
                            id: id.clone(),
                            name: name.clone(),
                            text: text.clone(),
                        })
                        .map(|()| id.clone()),
                    None => s.add(name, text),
                }
                .map_err(|e| not_saved(&e))
                .map(|id| saved = Some(id))
            }),
        };
        match ev {
            SheetEvent::Remove(id) if done.is_ok() => self.set_snippet_button(id, false),
            SheetEvent::Save {
                button,
                enter,
                name,
                text,
                ..
            } => {
                if let Some(id) = &saved {
                    self.set_snippet_button(id, *button);
                    if let Some(on) = enter {
                        self.set_snippet_enter(id, *on, name, text);
                    }
                }
            }
            _ => {}
        }
        if saved.is_some() {
            self.snip.selected = saved;
        }
        self.suggest_snippets(cx);
        if let Err(why) = done {
            sheet.update(cx, |s, cx| s.failed(why, cx));
            return;
        }
        if let Some((_, ret)) = self.snip.sheet.take() {
            // Not back to the panel's filter: the next Enter there would open the sheet again.
            let sent = match ev {
                SheetEvent::Inserted(view, _) => view.upgrade(),
                _ => None,
            };
            match (run_on, sent, ret) {
                (Some(text), ..) => self.command_to_run_on(&text, window, cx),
                (_, Some(view), _) => self.show_pane(&view, window, cx),
                (.., Some(f)) => window.focus(&f, cx),
                _ => self.refocus_active(window, cx),
            }
        }
        cx.notify();
    }

    pub(super) fn snippets_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The buttons under the list keep their own keys.
        if !self.snip.filter.focus_handle(cx).is_focused(window) {
            return;
        }
        let rows = self.snippet_rows(cx);
        let at = (rows.iter()).position(|id| Some(id) == self.snip.selected.as_ref());
        let last = rows.len().saturating_sub(1);
        let to = match ev.keystroke.key.as_str() {
            "escape" => {
                if self.snip.filter.read(cx).text().is_empty() {
                    self.refocus_active(window, cx);
                } else {
                    self.snip.filter.update(cx, |i, cx| i.set_text("", cx));
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
            "enter" => {
                if let Some(id) = rows.get(at.unwrap_or(0)).filter(|_| !ev.is_held) {
                    self.use_snippet(id, window, cx);
                }
                cx.stop_propagation();
                return;
            }
            "down" => at.map_or(0, |i| (i + 1).min(last)),
            "up" => at.map_or(0, |i| i.saturating_sub(1)),
            "pagedown" => at.map_or(0, |i| (i + 5).min(last)),
            "pageup" => at.map_or(0, |i| i.saturating_sub(5)),
            _ => return,
        };
        self.snip.selected = rows.get(to).cloned();
        (self.snip.scroll).scroll_to_item(to, gpui::ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }

    /// The name and PROD mark of the terminal in front, and the list.
    pub(super) fn snippets_body(
        &self,
        cx: &mut Context<Self>,
    ) -> (String, bool, Vec<gpui::AnyElement>) {
        let rows = self.snippet_rows(cx);
        let count = rows.len();
        let says = |t: String| {
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .px_1()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_TERTIARY))
                .child(t)
                .into_any_element()
        };
        let list = match &self.snip.store {
            Some(Err(e)) => says(e.clone()),
            _ if count > 0 => crate::page_scroll::tracked_rows("side-snippets-list-bar", div().flex_1().min_h_0().flex().flex_col(), &self.snip.scroll, uniform_list(
                "side-snippets-list",
                count,
                cx.processor(move |ws, range: std::ops::Range<usize>, window, cx| {
                    let typing = ws.snip.filter.focus_handle(cx).is_focused(window);
                    ws.snippet_list_rows(&rows, range, typing, cx)
                }),
            )
            .track_scroll(&self.snip.scroll)
            .flex_1()
            .min_h_0()).into_any_element(),
            None => says(String::new()),
            _ if self.snip.all().is_empty() => says(
                tr!("No snippets yet. Save a command you use often; a double-click then puts it into the terminal in front, without running it.")
                    .into(),
            ),
            _ => says(tr!("No snippet matches.").into()),
        };
        let chosen = (self.snip.selected.clone()).filter(|id| self.snip.get(id).is_some());
        let button = |id: &'static str, label: &'static str, on: bool| {
            Self::button_kind(id, "", label, ButtonKind::Ghost)
                .h(px(24.0))
                .px_1()
                .debug_selector(move || id.into())
                .when(!on, |d| d.opacity(0.5))
        };
        let (edit, run) = (chosen.clone(), chosen.clone());
        let buttons = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .child(
                button("snippets-new", tr!(ctx = "snippets", "New\u{2026}"), true).on_click(
                    cx.listener(|ws, _, window, cx| ws.edit_snippet(None, "", window, cx)),
                ),
            )
            .child(
                button(
                    "snippets-edit",
                    tr!(ctx = "snippets", "Edit\u{2026}"),
                    chosen.is_some(),
                )
                .on_click(cx.listener(move |ws, _, window, cx| {
                    if let Some(id) = &edit {
                        ws.edit_snippet(Some(id), "", window, cx);
                    }
                })),
            )
            .child(
                button(
                    "snippets-run-on",
                    tr!(ctx = "snippets", "Run on hosts\u{2026}"),
                    chosen.is_some(),
                )
                .on_click(cx.listener(move |ws, _, window, cx| {
                    if let Some(id) = &run {
                        ws.run_snippet_on(id, window, cx);
                    }
                })),
            );
        let note = self.snip.note.clone().map(|t| {
            div()
                .id("side-snippets-note")
                .role(gpui::Role::Status)
                .flex_none()
                .px_1()
                .text_size(px(size::CAPTION))
                .text_color(c(color::TEXT_SECONDARY))
                .child(t)
                .into_any_element()
        });
        let mut body = vec![self.snip.filter.clone().into_any_element(), list];
        body.extend(note);
        body.push(buttons.into_any_element());
        let (label, prod) = (self.snippet_target(MAIN_STRIP, false, cx))
            .map_or_else(Default::default, |t| (t.label, t.prod));
        (label, prod, body)
    }

    fn snippet_list_rows(
        &self,
        rows: &[String],
        range: std::ops::Range<usize>,
        typing: bool,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        // Enter in the filter takes the first row when none is chosen: that row is marked.
        let first = typing && !(rows.iter()).any(|r| Some(r) == self.snip.selected.as_ref());
        range
            .filter_map(|row| {
                let s = self.snip.get(rows.get(row)?)?;
                let id = s.id.clone();
                let selected = self.snip.selected.as_ref() == Some(&id) || (first && row == 0);
                let first = s.text.lines().next().unwrap_or_default().to_owned();
                Some(
                    div()
                        .id(("side-snippet-row", row))
                        .debug_selector(move || format!("side-snippet-row-{row}"))
                        .role(gpui::Role::ListItem)
                        .aria_label(format!("{}: {}", s.name, s.text)) // l10n: not-ui the user's own words
                        .h(px(ROW))
                        .px_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(c(color::SELECTED)))
                        .when(!selected, |d| d.hover(|s| s.bg(c(color::HOVER))))
                        .tooltip(crate::files_panel::tip(s.text.clone(), &[]))
                        .child(
                            div()
                                .max_w(gpui::relative(0.6))
                                .flex_none()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(size::UI_SECONDARY))
                                .text_color(c(color::TEXT))
                                .child(s.name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .font(theme::mono_font())
                                .text_size(px(size::CAPTION))
                                .text_color(c(color::TEXT_TERTIARY))
                                .child(first),
                        )
                        .children(
                            (self.sync_mark(myxterm_sync::item::What::Snippet, &s.id))
                                .map(sync_run::new_mark),
                        )
                        .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                            ws.snip.selected = Some(id.clone());
                            ws.snip.note = None;
                            if ev.click_count() < 2 {
                                ws.snip.pressed = Some(id.clone());
                            } else if ws.snip.pressed.take().as_ref() == Some(&id) {
                                ws.use_snippet(&id, window, cx);
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                )
            })
            .collect()
    }
}

fn read(dir: &std::path::Path) -> Result<Store, String> {
    Store::load(dir.join("snippets.toml")).map_err(|e| {
        tr!(
            "Snippets can't be read ({e}); the file was left untouched.",
            e = e
        )
    })
}

fn not_saved(e: &myxterm_snippets::Error) -> String {
    tr!("Not saved: {e}.", e = e)
}

#[cfg(test)]
#[path = "sidebar_snippets_tests.rs"]
mod tests;
