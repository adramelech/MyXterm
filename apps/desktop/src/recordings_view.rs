//! The Recordings tab (REC-001): the files in the recordings folder, newest first: play, show in the file manager,
//! delete, and import one made elsewhere (asciinema). The folder is read off the interface's thread, when the tab opens
//! and when something changed; what is in the files is untrusted text.

use crate::assets::icon;
use crate::file_list::{human_size, modified_label, now_secs};
use crate::files_panel::{combo, tip};
use crate::theme::{self, c, color, size};
use crate::workspace::{ButtonKind, Workspace, focusable_flat};
use gpui::{
    AnyElement, App, Context, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    MouseDownEvent, Role, ScrollStrategy, Task, UniformListScrollHandle, Window, div, prelude::*,
    px, uniform_list,
};
use myxterm_l10n::{tr, trn};
use myxterm_recording::{Problem, shelf, shelf::Recording};
use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

const ROW_H: f32 = 44.0;

pub(crate) enum RecordingsEvent {
    Play(PathBuf),
    /// The file, and what the question calls it.
    Delete(PathBuf, String),
}

enum State {
    Loading,
    Failed(String),
    Ready,
}

pub(crate) struct RecordingsView {
    folder: Option<PathBuf>,
    /// The folder exists (the first recording makes it).
    there: bool,
    list: Vec<Recording>,
    state: State,
    at: Option<usize>,
    /// What the last import said, and whether something went wrong.
    note: Option<(String, bool)>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _read: Task<()>,
}

impl EventEmitter<RecordingsEvent> for RecordingsView {}

impl Focusable for RecordingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// `1:05`, `1:02:03`.
pub(crate) fn clock(d: Duration) -> String {
    let s = d.as_secs();
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s % 3600 / 60, s % 60),
    }
}

/// Why a file can't be played.
pub(crate) fn problem_text(p: &Problem) -> String {
    match p {
        Problem::NotACast => tr!("This isn't a terminal recording (asciicast).").into(),
        Problem::Version1 => tr!(
            "This recording has the old format of asciinema before 2018 (version 1). “asciinema convert” makes a newer one of it."
        )
        .into(),
        Problem::Newer(n) => tr!(
            "This recording has a newer format (version {n}) than this MyXterm knows.",
            n = n
        ),
        Problem::TooLarge => tr!("This recording is too large to play here.").into(),
        Problem::LineTooLong => tr!("The recording is damaged from here on.").into(),
        Problem::Io(e) => tr!("The recording can't be read: {e}.", e = e),
    }
}

impl RecordingsView {
    pub(crate) fn new(folder: Option<PathBuf>, cx: &mut Context<Self>) -> RecordingsView {
        let mut v = RecordingsView {
            folder,
            there: false,
            list: Vec::new(),
            state: State::Loading,
            at: None,
            note: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _read: Task::ready(()),
        };
        v.reload(cx);
        v
    }

    /// Reads the folder again. The chosen file stays chosen.
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        let chosen = self.chosen().map(|r| r.path.clone());
        self.read(chosen, cx);
    }

    fn read(&mut self, chosen: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(folder) = self.folder.clone() else {
            self.state = State::Failed(
                tr!("There is no folder for recordings on this computer.").to_owned(),
            );
            return;
        };
        let read = cx.background_spawn(async move { (folder.is_dir(), shelf::list(&folder)) });
        self._read = cx.spawn(async move |this, cx| {
            let (there, got) = read.await;
            let _ = this.update(cx, |v, cx| {
                v.there = there;
                match got {
                    Ok(list) => {
                        v.at = (chosen.as_ref())
                            .and_then(|p| list.iter().position(|r| &r.path == p))
                            .or_else(|| v.at.filter(|_| !list.is_empty()))
                            .map(|i| i.min(list.len().saturating_sub(1)));
                        v.list = list;
                        v.state = State::Ready;
                    }
                    Err(e) => {
                        v.list.clear();
                        v.state = State::Failed(tr!("The recordings can't be listed: {e}.", e = e));
                    }
                }
                cx.notify();
            });
        });
    }

    fn chosen(&self) -> Option<&Recording> {
        self.list.get(self.at?)
    }

    fn go(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(last) = self.list.len().checked_sub(1) {
            let i = i.min(last);
            self.at = Some(i);
            self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn play(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(r) = self.list.get(i) {
            cx.emit(RecordingsEvent::Play(r.path.clone()));
        }
    }

    fn delete(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(r) = self.list.get(i) {
            cx.emit(RecordingsEvent::Delete(r.path.clone(), r.name.clone()));
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A button in the page has the keyboard: Enter and Space are its own.
        if !self.focus.is_focused(window) {
            return;
        }
        let page = {
            let h = self.scroll.0.borrow().base_handle.bounds().size.height;
            ((f32::from(h) / ROW_H) as usize).saturating_sub(1).max(1)
        };
        let at = self.at;
        match combo(&ev.keystroke).as_str() {
            "down" => self.go(at.map_or(0, |i| i + 1), cx),
            "up" => self.go(at.map_or(0, |i| i.saturating_sub(1)), cx),
            "pagedown" => self.go(at.map_or(page, |i| i + page), cx),
            "pageup" => self.go(at.map_or(0, |i| i.saturating_sub(page)), cx),
            "home" => self.go(0, cx),
            "end" => self.go(usize::MAX, cx),
            "enter" | "space" if !ev.is_held => match at {
                Some(i) => self.play(i, cx),
                None => return,
            },
            "delete" | "cmd-backspace" if !ev.is_held => match at {
                Some(i) => self.delete(i, cx),
                None => return,
            },
            "f5" => self.reload(cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        let rx = crate::system_dialog::open_paths(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: true,
                prompt: Some(tr!(ctx = "file dialog", "Import").into()),
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let _ = this.update(cx, |v, cx| v.import(paths, cx));
            }
        })
        .detach();
    }

    /// Copies recordings made elsewhere into the folder.
    pub(crate) fn import(&mut self, from: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(folder) = self.folder.clone() else {
            return;
        };
        let work = cx.background_spawn(async move {
            let done: Vec<(PathBuf, Result<PathBuf, Problem>)> = (from.into_iter())
                .map(|f| {
                    let r = shelf::import(&f, &folder);
                    (f, r)
                })
                .collect();
            done
        });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = this.update(cx, |v, cx| v.imported(done, cx));
        })
        .detach();
    }

    fn imported(&mut self, done: Vec<(PathBuf, Result<PathBuf, Problem>)>, cx: &mut Context<Self>) {
        let good = done.iter().filter(|(_, r)| r.is_ok()).count();
        let bad = done
            .iter()
            .find_map(|(f, r)| Some((f, r.as_ref().err()?)))
            .map(|(f, p)| {
                let name = f.file_name().unwrap_or_default().to_string_lossy();
                format!(
                    "{}: {}",
                    crate::file_list::display_name(&name),
                    problem_text(p)
                )
            });
        let mut say = Vec::new();
        if good > 0 {
            say.push(trn!(
                n = good,
                one = "{n} recording imported.",
                other = "{n} recordings imported."
            ));
        }
        let wrong = bad.is_some();
        say.extend(bad);
        self.note = (!say.is_empty()).then(|| (say.join(" "), wrong));
        let chosen = done.into_iter().find_map(|(_, r)| r.ok());
        self.read(chosen, cx);
        cx.notify();
    }

    fn row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(r) = self.list.get(i) else {
            return div().into_any_element();
        };
        let chosen = self.at == Some(i);
        let title = (r.header.as_ref().and_then(|h| h.title.clone()))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| r.name.clone());
        let when = (r.header.as_ref())
            .and_then(|h| h.started.and_then(|s| u32::try_from(s).ok()))
            .or_else(|| {
                let t = r.modified?.duration_since(std::time::UNIX_EPOCH).ok()?;
                u32::try_from(t.as_secs()).ok()
            });
        let mut facts = vec![modified_label(when, now_secs())];
        facts.extend(r.length.map(clock));
        facts.push(human_size(r.bytes));
        if let Some(h) = &r.header {
            facts.push(format!("{}\u{d7}{}", h.cols, h.rows));
        } else {
            facts.push(tr!("can't be played").into());
        }
        facts.push(r.name.clone());
        let button = |id: &'static str, glyph: &'static str, label: &'static str| {
            focusable_flat(div().id((id, i)))
                .debug_selector(move || format!("{id}-{i}"))
                .role(Role::Button)
                .aria_label(label)
                .size(px(28.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|d| d.bg(c(color::HOVER)))
                .tooltip(tip(label, &[]))
                .child(icon(glyph, 14.0, color::TEXT_SECONDARY))
        };
        let show = r.path.clone();
        div()
            .id(("recording-row", i))
            .debug_selector(move || format!("recording-row-{i}"))
            .role(Role::ListItem)
            .aria_label(title.clone())
            .aria_selected(chosen)
            .h(px(ROW_H))
            .w_full()
            .px_3()
            .flex()
            .items_center()
            .gap_1()
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .when(chosen, |d| d.bg(c(color::SELECTED)))
            .when(!chosen, |d| d.hover(|d| d.bg(c(color::HOVER))))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                    window.focus(&v.focus, cx);
                    v.at = Some(i);
                    if ev.click_count == 2 {
                        v.play(i, cx);
                    }
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(title))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(facts.join(" \u{b7} ")),
                    ),
            )
            .child(
                button("recording-play", "play", tr!(ctx = "recording", "Play"))
                    .on_click(cx.listener(move |v, _, _, cx| v.play(i, cx))),
            )
            .child(
                button("recording-show", "folder", tr!("Show in the file manager"))
                    .on_click(move |_, _, cx| cx.reveal_path(&show)),
            )
            .child(
                button(
                    "recording-delete",
                    "trash",
                    tr!(ctx = "recordings", "Delete recording"),
                )
                .on_click(cx.listener(move |v, _, _, cx| v.delete(i, cx))),
            )
            .into_any_element()
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        let say = |text: String, bad: bool| {
            div()
                .size_full()
                .p_4()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(c(color::TEXT_SECONDARY))
                .when(bad, |d| d.child(icon("info", 16.0, color::WARN)))
                .child(div().min_w_0().max_w(px(560.0)).child(text))
                .into_any_element()
        };
        match &self.state {
            State::Loading => say(tr!("Reading the folder\u{2026}").into(), false),
            State::Failed(why) => say(why.clone(), true),
            State::Ready if self.list.is_empty() => say(
                tr!("No recordings yet. In a terminal tab, choose “Start or stop recording” in the command box or in the right-click menu.").into(),
                false,
            ),
            State::Ready => crate::page_scroll::tracked_rows(
                "recording-rows-bar",
                div().size_full(),
                &self.scroll,
                uniform_list(
                    "recording-rows",
                    self.list.len(),
                    cx.processor(|v: &mut Self, range: Range<usize>, _, cx| {
                        range.map(|i| v.row(i, cx)).collect::<Vec<_>>()
                    }),
                )
                .size_full()
                .track_scroll(&self.scroll),
            )
            .into_any_element(),
        }
    }
}

impl Render for RecordingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let folder = self.folder.clone().filter(|_| self.there);
        div()
            .id("recordings-tab")
            .key_context("Recordings")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .bg(c(color::SURFACE))
            .font_family(theme::UI_FONT)
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(c(color::SEPARATOR))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(260.0))
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(tr!(
                                "Recordings stay on this computer and are not encrypted. A password that a program showed on the screen is in them: look before you give one away."
                            )),
                    )
                    .child(
                        // The two stay side by side.
                        div()
                            .flex_none()
                            .flex()
                            .gap_2()
                            .child(
                                Workspace::button_kind(
                                    "recordings-import",
                                    "import",
                                    tr!("Import\u{2026}"),
                                    ButtonKind::Secondary,
                                )
                                .tooltip(tip(
                                    tr!("Copies recordings made with asciinema (.cast files) into this list"),
                                    &[],
                                ))
                                .on_click(cx.listener(|v, _, _, cx| v.pick(cx))),
                            )
                            .when_some(folder, |d, f| {
                                d.child(
                                    Workspace::button_kind(
                                        "recordings-folder",
                                        "folder",
                                        tr!("Open folder"),
                                        ButtonKind::Ghost,
                                    )
                                    .on_click(move |_, _, cx| cx.open_with_system(&f)),
                                )
                            }),
                    ),
            )
            .when_some(self.note.clone(), |d, (text, bad)| {
                d.child(
                    div()
                        .flex_none()
                        .px_3()
                        .py(px(5.0))
                        .flex()
                        .items_center()
                        .gap_2()
                        .bg(c(color::RAISED))
                        .border_b_1()
                        .border_color(c(color::SEPARATOR))
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .child(icon(
                            if bad { "info" } else { "check" },
                            14.0,
                            if bad { color::WARN } else { color::OK },
                        ))
                        .child(div().flex_1().min_w_0().child(text)),
                )
            })
            .child(div().flex_1().min_h_0().child(self.body(cx)))
    }
}
