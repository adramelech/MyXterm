//! The Runbook side of the panel under the session tree (AUTO-106): the notes of the session in front and of the folders
//! it is in, in Markdown, with command lines.
//!
//! A press on a command puts it into the terminal the panel was drawn for, the way of a paste (paste guard, PROD rules)
//! and without Enter: nothing here runs a command. A command is one line without a line break (`myxterm_runbooks`).

use super::sidebar_history::Side;
use super::*;
use crate::snippet_sheet::{Owner, SnippetSheet, Target};
use gpui::{HighlightStyle, ListAlignment, ListOffset, ListState, StyledText, canvas, fill};
use myxterm_l10n::tr;
use myxterm_runbooks::{self as rb, Row, Span, Store, Style};
use myxterm_sessions::Op;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Rows above and below what is seen that are measured too.
const MORE: f32 = 200.0;

pub(super) struct RunbookPanel {
    /// Read when first needed.
    store: Option<Result<Store, String>>,
    /// Counts the changes of `store`.
    revision: u64,
    drawn: RefCell<Drawn>,
    focus: gpui::FocusHandle,
    /// Why a command wasn't inserted.
    note: Option<String>,
}

/// One note: whose it is, what that is called, and the note's id.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Part {
    owner: Owner,
    title: String,
    id: Option<String>,
}

/// What the list shows; made again when the parts or their texts change.
struct Drawn {
    of: Option<(Vec<Part>, u64)>,
    lines: Rc<Vec<Line>>,
    list: ListState,
    /// The command chosen with the keyboard, by its row.
    at: Rc<Cell<Option<usize>>>,
}

/// The lines, the list over them, and the command chosen in it.
type Shown = (Rc<Vec<Line>>, ListState, Rc<Cell<Option<usize>>>);

enum Line {
    /// Whose note begins here, and whether there is one.
    Head(Part, bool),
    Row(Row),
}

impl Line {
    fn command(&self) -> Option<&str> {
        match self {
            Line::Row(Row::Command(c)) => Some(c),
            _ => None,
        }
    }
}

impl RunbookPanel {
    pub fn new(cx: &mut Context<Workspace>) -> RunbookPanel {
        RunbookPanel {
            store: None,
            revision: 0,
            drawn: RefCell::new(Drawn {
                of: None,
                lines: Rc::default(),
                list: ListState::new(0, ListAlignment::Top, px(MORE)),
                at: Rc::default(),
            }),
            focus: cx.focus_handle(),
            note: None,
        }
    }

    fn text(&self, id: Option<&str>) -> Option<&str> {
        match &self.store {
            Some(Ok(s)) => s.get(id?),
            _ => None,
        }
    }

    /// The rows for `parts`: as last time when nothing changed, so that the list stays where it was scrolled to.
    fn lines(&self, parts: Vec<Part>) -> Shown {
        let mut d = self.drawn.borrow_mut();
        let of = Some((parts, self.revision));
        if d.of != of {
            let mut lines = Vec::new();
            for p in of.iter().flat_map(|(parts, _)| parts) {
                let text = self.text(p.id.as_deref());
                lines.push(Line::Head(p.clone(), text.is_some()));
                lines.extend(
                    rb::rows(text.unwrap_or_default())
                        .into_iter()
                        .map(Line::Row),
                );
            }
            // The same notes with another text: stay about there.
            let same = matches!((&d.of, &of), (Some(a), Some(b)) if a.0 == b.0);
            let top = d.list.logical_scroll_top();
            d.list.reset(lines.len());
            if same {
                d.list.scroll_to(ListOffset {
                    item_ix: top.item_ix.min(lines.len().saturating_sub(1)),
                    offset_in_item: px(0.0),
                });
            }
            (d.lines, d.of) = (Rc::new(lines), of);
            d.at.set(None);
        }
        (d.lines.clone(), d.list.clone(), d.at.clone())
    }
}

impl Workspace {
    /// The notes, read from the disk on first use; an unreadable file is tried again at each call.
    pub(super) fn runbooks(&mut self) -> Result<&mut Store, String> {
        if !matches!(self.runbook.store, Some(Ok(_))) {
            let loaded = if self.demo {
                let name = format!("myxterm-demo-runbooks-{}.toml", std::process::id());
                Ok(Store::empty(std::env::temp_dir().join(name)))
            } else {
                match myxterm_sessions::data_dir() {
                    Some(d) => Store::load(d.join("runbooks.toml")).map_err(|e| {
                        tr!(
                            "Runbooks can't be read ({e}); the file was left untouched.",
                            e = e
                        )
                    }),
                    None => Err(tr!("No home directory: runbooks are unavailable.").to_owned()),
                }
            };
            self.runbook.store = Some(loaded);
            self.runbook.revision += 1;
        }
        match self.runbook.store.as_mut() {
            Some(Ok(s)) => Ok(s),
            Some(Err(e)) => Err(e.clone()),
            None => Err(String::new()),
        }
    }

    /// The panel was left open at the last end: its file is read here, off the UI thread.
    pub(super) fn read_runbooks_for_open_panel(&mut self, cx: &mut Context<Self>) {
        if !(self.history.on && self.history.side == Side::Runbook) || self.runbook.store.is_some()
        {
            return;
        }
        let Some(dir) = myxterm_sessions::data_dir().filter(|_| !self.demo) else {
            let _ = self.runbooks();
            return;
        };
        cx.spawn(async move |ws, cx| {
            let read =
                (cx.background_spawn(async move { Store::load(dir.join("runbooks.toml")) })).await;
            let _ = ws.update(cx, |ws, cx| {
                // Not over what was read, and perhaps changed, meanwhile.
                if ws.runbook.store.is_none() {
                    match read {
                        Ok(s) => {
                            ws.runbook.store = Some(Ok(s));
                            ws.runbook.revision += 1;
                        }
                        // Says what is wrong.
                        Err(_) => drop(ws.runbooks()),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The id of the note of a folder, if it ever had one.
    fn folder_runbook(&self, path: &[String]) -> Option<String> {
        (self.store.as_ref()?.folder_looks().iter())
            .find(|(p, _)| p == path)
            .and_then(|(_, l)| l.runbook().map(str::to_owned))
    }

    fn runbook_part(&self, owner: Owner) -> Option<Part> {
        let (title, id) = match &owner {
            Owner::Session(id) => (
                self.entry_by_id(id)?.name.clone(),
                Some(rb::id_of_session(id)),
            ),
            Owner::Folder(path) => (path.join(" / "), self.folder_runbook(path)),
        };
        Some(Part { owner, title, id })
    }

    /// The notes for a terminal of session `id`: its own, then those of its folders, the nearest first. The session's
    /// and the nearest folder's are there without a text too, to be written.
    fn runbook_parts(&self, id: &str) -> Vec<Part> {
        let Some(e) = self.entry_by_id(id) else {
            return Vec::new();
        };
        let depth = e.folder.len();
        std::iter::once(Owner::Session(e.id.clone()))
            .chain(
                (1..=depth)
                    .rev()
                    .map(|n| Owner::Folder(e.folder[..n].to_vec())),
            )
            .filter_map(|o| self.runbook_part(o))
            .filter(|p| {
                let near = match &p.owner {
                    Owner::Session(_) => true,
                    Owner::Folder(path) => path.len() == depth,
                };
                near || self.runbook.text(p.id.as_deref()).is_some()
            })
            .collect()
    }

    /// Opens the sheet that writes a runbook.
    pub(super) fn edit_runbook(
        &mut self,
        owner: Owner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        self.runbook.note = None;
        if let Err(e) = self.runbooks() {
            self.info = Some(e);
            return cx.notify();
        }
        let Some(p) = self.runbook_part(owner) else {
            return cx.notify();
        };
        let text = (self.runbook.text(p.id.as_deref()).unwrap_or_default()).to_owned();
        self.open_snippet_sheet(window, cx, move |w, cx| {
            SnippetSheet::runbook(p.owner, p.title, &text, w, cx)
        });
    }

    /// From the sheet: keeps it, or says why not.
    pub(super) fn save_runbook(
        &mut self,
        owner: &Owner,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let not_saved = |e: String| tr!("Not saved: {e}.", e = e);
        let (id, new) = match owner {
            Owner::Session(id) => (rb::id_of_session(id), None),
            Owner::Folder(path) => match self.folder_runbook(path) {
                Some(id) => (id, None),
                None if text.is_empty() => return Ok(()),
                None => (
                    rb::new_folder_id().map_err(|e| not_saved(e.to_string()))?,
                    Some(path.clone()),
                ),
            },
        };
        self.runbooks()?
            .set(&id, text)
            .map_err(|e| not_saved(e.to_string()))?;
        self.runbook.revision += 1;
        if let Some(path) = new {
            let done = tr!(
                "Runbook of {name} saved.",
                name = path.last().map(String::as_str).unwrap_or_default()
            );
            let op = Op::SetFolderRunbook {
                path,
                id: Some(id.clone()),
            };
            if let Err(why) = self.tree_apply(op, done, cx) {
                // Nobody would find it again.
                let _ = self.runbooks()?.set(&id, "");
                return Err(why);
            }
        }
        cx.notify();
        Ok(())
    }

    /// Puts `command`, drawn as row `row`, into the terminal the row was drawn for. The note may be another one by now,
    /// from a second window or a sync: then nothing is put there, not whatever has the row's place.
    fn use_runbook_command(
        &mut self,
        (row, command): (usize, &str),
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = self.runbook_command(row).filter(|s| s.text == command) else {
            let text = tr!("The runbook has changed. Look at the command again.");
            self.runbook.note = Some(text.into());
            cx.notify();
            return;
        };
        self.runbook.note = (self.insert_or_ask(s, target, window, cx))
            .err()
            .map(Into::into);
        cx.notify();
    }

    fn runbook_command(&self, row: usize) -> Option<myxterm_snippets::Snippet> {
        let d = self.runbook.drawn.borrow();
        let text = d.lines.get(row)?.command()?.to_owned();
        // The sheet that asks for the variables is called after the note.
        let title = d.lines[..row].iter().rev().find_map(|l| match l {
            Line::Head(p, _) => Some(p.title.clone()),
            Line::Row(_) => None,
        });
        Some(myxterm_snippets::Snippet {
            id: String::new(),
            name: title.unwrap_or_default(),
            text,
        })
    }

    fn run_runbook_command_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.runbook.drawn.borrow().at.get();
        let Some(s) = at.and_then(|i| self.runbook_command(i)) else {
            return;
        };
        if myxterm_snippets::variables(&s.text).is_empty() {
            let text = myxterm_snippets::fill(&s.text, |_| "");
            self.command_to_run_on(&text, window, cx);
        } else {
            self.open_snippet_sheet(window, cx, |w, cx| {
                SnippetSheet::fill(s, crate::snippet_sheet::Use::RunOn, w, cx)
            });
        }
    }

    fn runbook_key(
        &mut self,
        ev: &KeyDownEvent,
        target: Option<&Target>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The buttons keep their own keys.
        if !self.runbook.focus.is_focused(window) || ev.keystroke.modifiers.modified() {
            return;
        }
        let (lines, list, at) = {
            let d = self.runbook.drawn.borrow();
            (d.lines.clone(), d.list.clone(), d.at.clone())
        };
        let command = |i: &usize| lines[*i].command().is_some();
        let page = list.viewport_bounds().size.height * 0.8;
        match ev.keystroke.key.as_str() {
            "down" => {
                let from = at.get().map_or(0, |i| i + 1);
                match (from..lines.len()).find(command) {
                    Some(i) => at.set(Some(i)),
                    None => list.scroll_by(px(40.0)),
                }
            }
            "up" => {
                let to = at.get().unwrap_or(0);
                match (0..to).rev().find(command) {
                    Some(i) => at.set(Some(i)),
                    None => list.scroll_by(px(-40.0)),
                }
            }
            "pagedown" => list.scroll_by(page),
            "pageup" => list.scroll_by(-page),
            "home" => list.scroll_by(px(-1e6)),
            "end" => list.scroll_to_end(),
            "escape" => self.refocus_active(window, cx),
            "enter" => {
                if let (Some(i), Some(t), false) = (at.get(), target, ev.is_held) {
                    // What is drawn now is what was seen: the lines change only in a draw.
                    let command = self.runbook_command(i).map(|s| s.text).unwrap_or_default();
                    self.use_runbook_command((i, &command), t.clone(), window, cx);
                }
            }
            _ => return,
        }
        if let Some(i) = at.get()
            && matches!(ev.keystroke.key.as_str(), "up" | "down")
        {
            list.scroll_to_reveal_item(i);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The name and PROD mark of the terminal in front, and its notes.
    pub(super) fn runbook_body(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (String, bool, Vec<gpui::AnyElement>) {
        let target = self.snippet_target(MAIN_STRIP, false, cx);
        let (label, prod) =
            (target.as_ref()).map_or_else(Default::default, |t| (t.label.clone(), t.prod));
        let says = |t: String| {
            div()
                .id("runbook-says")
                .role(gpui::Role::Status)
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .px_1()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_TERTIARY))
                .child(t)
                .into_any_element()
        };
        if let Some(Err(e)) = &self.runbook.store {
            return (label, prod, vec![says(e.clone())]);
        }
        // In a container the session's id isn't the source: its notes are about the host.
        let parts = (target.as_ref())
            .and_then(|t| t.view.upgrade())
            .map(|v| self.runbook_parts(&self.history_source(&v, cx).0))
            .unwrap_or_default();
        if parts.is_empty() {
            let why = tr!(
                "Runbooks belong to saved sessions and to folders. Switch to the tab of a saved session to see its runbook."
            );
            return (label, prod, vec![says(why.into())]);
        }
        let (lines, list, at) = self.runbook.lines(parts);
        let focused = self.runbook.focus.is_focused(window);
        let count = lines.len();
        let (for_rows, chosen) = (target.clone(), at.clone());
        let rows = gpui::list(
            list.clone(),
            cx.processor(move |_, i: usize, _, cx| {
                let on = chosen.get() == Some(i);
                match lines.get(i) {
                    Some(l) => runbook_line(i, l, on, focused, for_rows.as_ref(), cx),
                    None => gpui::Empty.into_any_element(),
                }
            }),
        )
        .size_full();
        let area = div()
            .id("runbook-list")
            .debug_selector(|| "runbook-list".into())
            .role(gpui::Role::List)
            .aria_label(tr!(ctx = "panel title", "Runbook"))
            .map(focusable_flat)
            .track_focus(&self.runbook.focus)
            .relative()
            .flex_1()
            .min_h_0()
            .on_key_down(cx.listener(move |ws, ev, window, cx| {
                ws.runbook_key(ev, target.as_ref(), window, cx)
            }))
            .child(rows)
            .child(bar(list));
        let mut body = vec![area.into_any_element()];
        body.extend(self.runbook.note.clone().map(|t| {
            div()
                .id("runbook-note")
                .role(gpui::Role::Status)
                .flex_none()
                .px_1()
                .text_size(px(size::CAPTION))
                .text_color(c(color::TEXT_SECONDARY))
                .child(t)
                .into_any_element()
        }));
        if at.get().is_some_and(|i| i < count) {
            body.push(
                Self::button_kind(
                    "runbook-run-on",
                    "",
                    tr!(ctx = "snippets", "Run on hosts\u{2026}"),
                    ButtonKind::Ghost,
                )
                .h(px(24.0))
                .px_1()
                .debug_selector(|| "runbook-run-on".into())
                .on_click(cx.listener(|ws, _, window, cx| ws.run_runbook_command_on(window, cx)))
                .into_any_element(),
            );
        }
        (label, prod, body)
    }
}

/// How far down the list is: a mark, not something to drag.
fn bar(list: ListState) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |b, (), window, _| {
            let (view, max) = (
                f32::from(list.viewport_bounds().size.height),
                f32::from(list.max_offset_for_scrollbar().y),
            );
            let at = f32::from(list.scroll_px_offset_for_scrollbar().y);
            let h = f32::from(b.size.height);
            if let Some((top, tall)) = crate::page_scroll::thumb(view, max, at, h) {
                let origin = b.origin + gpui::point(px(0.0), px(top));
                let thumb = gpui::Bounds::new(origin, gpui::size(b.size.width, px(tall)));
                window.paint_quad(fill(thumb, c(color::SEPARATOR_STRONG)).corner_radii(px(2.0)));
            }
        },
    )
    .absolute()
    .top_0()
    .bottom_0()
    .right_0()
    .w(px(4.0))
}

fn words(spans: &[Span]) -> StyledText {
    let (mut text, mut marks) = (String::new(), Vec::new());
    for s in spans {
        let from = text.len();
        // Copied from somewhere: what can't be seen is shown.
        text += &myxterm_runon::command::visible_command(&s.text);
        if s.style != Style::Plain {
            marks.push((
                from..text.len(),
                HighlightStyle {
                    font_weight: (s.style == Style::Bold).then_some(FontWeight::SEMIBOLD),
                    background_color: (s.style == Style::Code).then(|| c(color::HOVER)),
                    ..HighlightStyle::default()
                },
            ));
        }
    }
    StyledText::new(text).with_highlights(marks)
}

fn runbook_line(
    i: usize,
    line: &Line,
    chosen: bool,
    focused: bool,
    target: Option<&Target>,
    cx: &mut Context<Workspace>,
) -> gpui::AnyElement {
    let base = || {
        div()
            .w_full()
            .px_1()
            .pr(px(8.0))
            .py(px(2.0))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT))
    };
    let row = match line {
        Line::Head(p, written) => return head(i, p, *written, cx),
        Line::Row(r) => r,
    };
    match row {
        Row::Heading(level, s) => base()
            .pt_2()
            .text_size(px(match level {
                1 => size::UI_TEXT + 1.0,
                2 => size::UI_TEXT,
                _ => size::UI_SECONDARY,
            }))
            .font_weight(FontWeight::SEMIBOLD)
            .child(words(s))
            .into_any_element(),
        Row::Text(s) => base().child(words(s)).into_any_element(),
        Row::Item(depth, mark, s) => base()
            .flex()
            .gap_1()
            .pl(px(4.0 + 12.0 * f32::from(*depth)))
            .child(
                div()
                    .flex_none()
                    .min_w(px(12.0))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(mark.clone()),
            )
            .child(div().flex_1().min_w_0().child(words(s)))
            .into_any_element(),
        Row::Quote(s) => base()
            .ml_1()
            .border_l_2()
            .border_color(c(color::SEPARATOR_STRONG))
            .text_color(c(color::TEXT_SECONDARY))
            .child(words(s))
            .into_any_element(),
        Row::Rule => div()
            .w_full()
            .py_2()
            .child(div().h(px(1.0)).w_full().bg(c(color::SEPARATOR)))
            .into_any_element(),
        Row::Code(t) => base()
            .pl_2()
            .font(theme::mono_font())
            .text_color(c(color::TEXT_SECONDARY))
            .child(match t.trim().is_empty() {
                true => " ".to_owned(),
                false => myxterm_runon::command::visible_command(t),
            })
            .into_any_element(),
        Row::Command(t) => {
            let shown = myxterm_runon::command::visible_command(t);
            let (target, drawn) = (target.cloned(), t.clone());
            div()
                .id(("runbook-command", i))
                .debug_selector(move || format!("runbook-command-{i}"))
                .role(gpui::Role::ListItem)
                .aria_label(tr!("Put into the terminal: {text}", text = shown))
                .aria_selected(chosen)
                .w_full()
                .my(px(1.0))
                .px_1()
                .py(px(3.0))
                .flex()
                .gap_1()
                .rounded(px(size::R_SM))
                .border_1()
                .border_color(c(match chosen && focused {
                    true => color::ACCENT,
                    false => color::SEPARATOR,
                }))
                .bg(c(color::HOVER))
                .hover(|s| s.border_color(c(color::ACCENT)))
                .cursor_pointer()
                .font(theme::mono_font())
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .tooltip(crate::files_panel::tip(
                    tr!("Puts it into the terminal. You press Enter."),
                    &[],
                ))
                .child(div().flex_1().min_w_0().child(shown))
                .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                    ws.runbook.drawn.borrow().at.set(Some(i));
                    // The second click of a double-click would put it there twice.
                    if let Some(t) = target.clone().filter(|_| ev.click_count() < 2) {
                        ws.use_runbook_command((i, &drawn), t, window, cx);
                    }
                }))
                .into_any_element()
        }
    }
}

/// Whose note begins, with the button that changes or begins it.
fn head(i: usize, p: &Part, written: bool, cx: &mut Context<Workspace>) -> gpui::AnyElement {
    let (icon, says) = match (&p.owner, written) {
        (Owner::Session(_), false) => ("terminal", tr!("No runbook yet for this session.")),
        (Owner::Session(_), true) => ("terminal", ""),
        (Owner::Folder(_), false) => ("folder", tr!("No runbook yet for this folder.")),
        (Owner::Folder(_), true) => ("folder", ""),
    };
    let owner = p.owner.clone();
    let label = match written {
        true => tr!(ctx = "snippets", "Edit\u{2026}"),
        false => tr!(ctx = "runbook", "Write\u{2026}"),
    };
    div()
        .w_full()
        .when(i > 0, |d| {
            d.mt_2().border_t_1().border_color(c(color::SEPARATOR))
        })
        .pr(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(crate::assets::icon(icon, 12.0, color::TEXT_TERTIARY))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(p.title.clone()),
                )
                .child(
                    Workspace::button_kind(("runbook-edit", i), "", label, ButtonKind::Ghost)
                        .h(px(22.0))
                        .px_1()
                        .debug_selector(move || format!("runbook-edit-{i}"))
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            ws.edit_runbook(owner.clone(), window, cx)
                        })),
                ),
        )
        .when(!says.is_empty(), |d| {
            d.child(
                div()
                    .px_1()
                    .text_size(px(size::CAPTION))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(says),
            )
        })
        .into_any_element()
}

#[cfg(test)]
#[path = "runbook_panel_tests.rs"]
mod tests;
