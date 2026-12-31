//! A remote file in a tab, only to look at it (SFTP-004 preview, F3 in Files): text, JSON, CSV and TSV as a table, images,
//! Markdown as formatted text (SFTP-113, `preview_markdown.rs`).
//!
//! The file is read into memory over the tab's own connection, bounded, and never written to this computer. The tab
//! belongs to one host and one path, shown on its strip; when the connection ends, what was read stays readable.

use crate::assets::icon;
use crate::editor_view::{Place, name_of};
use crate::file_conn::{Conn, ConnEvent, FileConn};
use crate::file_list::{display_name, human_size, modified_label};
use crate::files_panel::{combo, tip};
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, c, color, size};
use crate::workspace::{env_plate, focusable_flat, plate};
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, FocusHandle, Focusable, KeyDownEvent,
    ListHorizontalSizingBehavior, MouseButton, MouseDownEvent, ObjectFit, RenderImage,
    ScrollStrategy, UniformListScrollHandle, WeakEntity, Window, div, img, prelude::*, px,
    uniform_list,
};
use myxterm_files::Preview;
use myxterm_l10n::{tr, trn};
use myxterm_preview::{Encoding, Markdown, Refused, Shown, Table, Text};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "preview_markdown.rs"]
mod formatted;

const ROW_H: f32 = 18.0;
/// Every read has its own number, over all connections.
static GENERATION: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_generation() -> u64 {
    GENERATION.fetch_add(1, Ordering::Relaxed)
}

enum State {
    Loading,
    Failed(String),
    Text(Text),
    /// The view made of the file, and the file as it is.
    Table(Table, Text),
    Json(Text, Text),
    Markdown(Markdown, Text),
    Picture {
        image: Arc<RenderImage>,
        about: String,
    },
    /// Nothing to show, with the reason.
    Plain(&'static str),
}

pub(crate) struct PreviewView {
    /// `None`: a file of this computer.
    fc: Option<WeakEntity<FileConn>>,
    label: String,
    environment: Option<String>,
    /// The path asked for (Reload asks for it again).
    asked: String,
    /// The real file, once read.
    path: String,
    generation: u64,
    state: State,
    size: Option<u64>,
    mtime: Option<u32>,
    complete: bool,
    /// JSON, tables and Markdown: the file as it is.
    plain: bool,
    /// Where a selection of rows started, and the cursor's row.
    rows: Option<(usize, usize)>,
    /// The longest row, for the width of the list.
    widest: usize,
    find: Option<Entity<TextInput>>,
    missed: bool,
    note: Option<String>,
    scroll: UniformListScrollHandle,
    /// The blocks of formatted text, which have heights of their own.
    blocks: gpui::ListState,
    focus: FocusHandle,
    _subs: Vec<gpui::Subscription>,
}

impl Focusable for PreviewView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.find {
            Some(f) => f.focus_handle(cx),
            None => self.focus.clone(),
        }
    }
}

/// The kinds that [`PreviewView`] shows better than as text: pictures, tables, JSON and Markdown.
pub(crate) fn has_own_view(path: &str) -> bool {
    const EXT: [&str; 11] = [
        "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "json", "csv", "tsv", "tab",
    ];
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    ext.is_some_and(|e| {
        EXT.contains(&e.as_str()) || myxterm_preview::MARKDOWN.contains(&e.as_str())
    })
}

/// The start of a file of this computer: as much as its kind needs.
fn start_of(path: &std::path::Path) -> Result<Preview, String> {
    let part = |from: usize, len: usize| myxterm_files::read_local_part(path, from as u64, len);
    let (mut data, mut size) = part(0, myxterm_preview::TEXT_BYTES as usize)?;
    let want = myxterm_preview::wanted(&data) as usize;
    while data.len() < want && (data.len() as u64) < size {
        let (more, now) = part(data.len(), want - data.len())?;
        if more.is_empty() {
            break;
        }
        data.extend(more);
        size = now;
    }
    let time = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let time = time.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    Ok(Preview {
        path: path.display().to_string(),
        size: Some(size),
        mtime: time.and_then(|t| u32::try_from(t.as_secs()).ok()),
        complete: data.len() as u64 >= size,
        data,
    })
}

impl PreviewView {
    pub(crate) fn new(place: &Place, path: String, cx: &mut Context<Self>) -> PreviewView {
        let mut subs = vec![cx.on_release(|v, cx| {
            v.forget(cx);
            v.drop_picture(cx);
        })];
        let (label, environment) = match place {
            Place::Remote(fc) => {
                subs.push(cx.subscribe(fc, |v, _, ev: &ConnEvent, cx| v.on_conn(ev, cx)));
                let conn = fc.read(cx);
                (conn.label.clone(), conn.environment.clone())
            }
            Place::Local => (crate::commander::this_computer().to_owned(), None),
        };
        let mut v = PreviewView {
            fc: match place {
                Place::Remote(fc) => Some(fc.downgrade()),
                Place::Local => None,
            },
            label,
            environment,
            path: path.clone(),
            asked: path,
            generation: 0,
            state: State::Loading,
            size: None,
            mtime: None,
            complete: true,
            plain: false,
            rows: None,
            widest: 0,
            find: None,
            missed: false,
            note: None,
            scroll: UniformListScrollHandle::new(),
            blocks: formatted::list_state(),
            focus: cx.focus_handle(),
            _subs: subs,
        };
        v.load(cx);
        v
    }

    pub(crate) fn title(&self) -> String {
        display_name(name_of(&self.asked, self.fc.is_none())).into_owned()
    }

    pub(crate) fn environment(&self) -> Option<String> {
        self.environment.clone()
    }

    /// The tab shows this file of this connection.
    pub(crate) fn is_for(&self, place: &Place, path: &str) -> bool {
        let same = match (&self.fc, place) {
            (Some(a), Place::Remote(b)) => a.entity_id() == b.entity_id(),
            (None, Place::Local) => true,
            _ => false,
        };
        self.asked == path && same
    }

    fn ready(&self, cx: &App) -> bool {
        match &self.fc {
            Some(fc) => fc.upgrade().is_some_and(|c| c.read(cx).conn == Conn::Ready),
            None => true,
        }
    }

    /// A file of this computer: read off the window's thread, no more of it than is shown.
    fn load_local(&mut self, cx: &mut Context<Self>) {
        let generation = self.generation;
        let path = std::path::PathBuf::from(&self.asked);
        self.state = State::Loading;
        let work = cx.background_spawn(async move { start_of(&path) });
        cx.spawn(async move |v, cx| {
            let read = work.await;
            let _ = v.update(cx, |v, cx| {
                if v.generation != generation {
                    return;
                }
                match read {
                    Ok(p) => v.arrived(Arc::new(p), cx),
                    Err(why) => v.state = State::Failed(why),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.forget(cx);
        self.drop_picture(cx);
        self.note = None;
        self.generation = next_generation();
        let (path, generation) = (self.asked.clone(), self.generation);
        let Some(fc) = &self.fc else {
            return self.load_local(cx);
        };
        let asked = fc
            .update(cx, |c, _| c.preview(path, generation))
            .unwrap_or(false);
        self.state = if asked {
            State::Loading
        } else {
            State::Failed(tr!("The connection this file was opened on has ended.").into())
        };
        cx.notify();
    }

    /// F5. What is shown stays while the connection can't read it again.
    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        if self.ready(cx) || matches!(self.state, State::Failed(_)) {
            self.load(cx);
        } else {
            self.note = Some(
                tr!("Can't read it again: the connection has ended. This is what was read before.")
                    .into(),
            );
            cx.notify();
        }
    }

    fn forget(&self, cx: &mut App) {
        if let Some(fc) = &self.fc
            && matches!(self.state, State::Loading)
        {
            let generation = self.generation;
            let _ = fc.update(cx, |c, _| c.forget_preview(generation));
        }
    }

    /// Frees the image's place on the graphics card.
    fn drop_picture(&mut self, cx: &mut App) {
        if let State::Picture { image, .. } = &self.state {
            cx.drop_image(image.clone(), None);
        }
    }

    fn on_conn(&mut self, ev: &ConnEvent, cx: &mut Context<Self>) {
        match ev {
            ConnEvent::Preview { generation, result } if *generation == self.generation => {
                match result {
                    Ok(p) => self.arrived(p.clone(), cx),
                    Err(why) => self.state = State::Failed(why.clone()),
                }
                cx.notify();
            }
            // No answer comes over a connection that ended.
            ConnEvent::State if matches!(self.state, State::Loading) && !self.ready(cx) => {
                self.state =
                    State::Failed(tr!("The connection ended before the file was read.").into());
                cx.notify();
            }
            _ => {}
        }
    }

    /// The bytes are here: taking them apart must not hold up the window.
    fn arrived(&mut self, p: Arc<Preview>, cx: &mut Context<Self>) {
        self.path.clone_from(&p.path);
        (self.size, self.mtime, self.complete) = (p.size, p.mtime, p.complete);
        let generation = self.generation;
        let local = self.fc.is_none();
        let work = cx.background_spawn(async move {
            let name = name_of(&p.path, local).to_owned();
            made(myxterm_preview::show(&name, &p.data, p.complete))
        });
        cx.spawn(async move |v, cx| {
            let (state, widest) = work.await;
            let _ = v.update(cx, |v, cx| {
                if v.generation == generation {
                    (v.state, v.widest) = (state, widest);
                    v.blocks
                        .reset(v.formatted().map_or(0, |m| m.blocks().len()));
                    let last = v.count().saturating_sub(1);
                    v.rows = v.rows.map(|(a, b)| (a.min(last), b.min(last)));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The text whose lines are on the screen, or behind the table.
    fn text(&self) -> Option<&Text> {
        match &self.state {
            State::Text(t) => Some(t),
            State::Json(made, raw) => Some(if self.plain { raw } else { made }),
            State::Table(_, raw) | State::Markdown(_, raw) if self.plain => Some(raw),
            _ => None,
        }
    }

    fn table(&self) -> Option<&Table> {
        match &self.state {
            State::Table(t, _) if !self.plain => Some(t),
            _ => None,
        }
    }

    fn formatted(&self) -> Option<&Markdown> {
        match &self.state {
            State::Markdown(m, _) if !self.plain => Some(m),
            _ => None,
        }
    }

    fn count(&self) -> usize {
        match (self.text(), self.table()) {
            (Some(t), _) => t.lines(),
            (_, Some(t)) => t.rows(),
            _ => self.formatted().map_or(0, |m| m.blocks().len()),
        }
    }

    /// Brings a row into sight.
    fn reveal(&self, row: usize, to: ScrollStrategy) {
        if self.formatted().is_some() {
            formatted::reveal(&self.blocks, row);
        } else {
            self.scroll.scroll_to_item(row, to);
        }
    }

    fn picked(&self) -> Option<Range<usize>> {
        let (a, b) = self.rows?;
        Some(a.min(b)..a.max(b) + 1)
    }

    fn copy(&mut self, _: &crate::Copy, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.picked().unwrap_or(0..self.count());
        if rows.is_empty() {
            return;
        }
        let n = rows.len();
        let out = if let Some(t) = self.text() {
            t.copy(rows.start, rows.end - 1)
        } else if let Some(t) = self.table() {
            // Tabs between the cells: a spreadsheet takes them as columns.
            let line = |r| {
                let cells: Vec<_> = (0..t.widths().len()).map(|c| t.cell(r, c)).collect();
                cells.join("\t").trim_end_matches('\t').to_owned()
            };
            rows.map(line).collect::<Vec<_>>().join("\n")
        } else if let Some(m) = self.formatted() {
            let blocks: Vec<_> = m.blocks()[rows].iter().map(|b| b.plain()).collect();
            blocks.join("\n")
        } else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(out));
        self.note = Some(trn!(
            n = n,
            one = "Copied {n} line",
            other = "Copied {n} lines"
        ));
        cx.notify();
    }

    fn set_plain(&mut self, plain: bool, cx: &mut Context<Self>) {
        self.plain = plain;
        self.rows = None;
        self.widest = match &self.state {
            State::Json(made, raw) => widest(if plain { raw } else { made }),
            State::Table(_, raw) | State::Markdown(_, raw) if plain => widest(raw),
            _ => 0,
        };
        self.reveal(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn open_find(&mut self, _: &crate::Find, window: &mut Window, cx: &mut Context<Self>) {
        if self.count() == 0 {
            return;
        }
        let field = match &self.find {
            Some(f) => f.clone(),
            None => {
                let f = cx.new(|cx| {
                    TextInput::new(tr!("Find in this file"), "", cx)
                        .accessible(tr!("Find in this file"), "")
                });
                self._subs
                    .push(cx.subscribe(&f, |v, _, _: &InputEvent, cx| {
                        let from = v.rows.map_or(0, |(a, b)| a.min(b));
                        v.go_to(from, false, cx);
                    }));
                self.find = Some(f.clone());
                f
            }
        };
        field.update(cx, |f, cx| f.select_whole(cx));
        window.focus(&field.focus_handle(cx), cx);
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.missed = false;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Goes to the row at or after `from` that has the text looked for.
    fn go_to(&mut self, from: usize, back: bool, cx: &mut Context<Self>) {
        let Some(what) = self.find.as_ref().map(|f| f.read(cx).text()) else {
            return;
        };
        let hit = match (self.text(), self.table()) {
            (Some(t), _) => t.find(&what, from, back),
            (_, Some(t)) => t.find(&what, from, back),
            _ => (self.formatted()).and_then(|m| m.find(&what, from, back)),
        };
        self.missed = hit.is_none() && !what.is_empty();
        if let Some(row) = hit {
            self.rows = Some((row, row));
            self.reveal(row, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn next(&mut self, back: bool, cx: &mut Context<Self>) {
        let n = self.count().max(1);
        let from = match self.rows {
            None => 0,
            Some((_, at)) if back => (at + n - 1) % n,
            Some((_, at)) => (at + 1) % n,
        };
        self.go_to(from, back, cx);
    }

    fn move_to(&mut self, row: usize, extend: bool, cx: &mut Context<Self>) {
        let Some(last) = self.count().checked_sub(1) else {
            return;
        };
        let row = row.min(last);
        let anchor = match self.rows {
            Some((a, _)) if extend => a,
            _ => row,
        };
        self.rows = Some((anchor, row));
        self.reveal(row, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Long lines, from the keyboard.
    fn sideways(&self, by: f32, cx: &mut Context<Self>) {
        let handle = self.scroll.0.borrow().base_handle.clone();
        let mut at = handle.offset();
        at.x = (at.x + px(by)).clamp(-handle.max_offset().x, px(0.0));
        handle.set_offset(at);
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = combo(&ev.keystroke);
        let finding = (self.find.as_ref()).is_some_and(|f| f.focus_handle(cx).is_focused(window));
        let page = {
            let h = self.scroll.0.borrow().base_handle.bounds().size.height;
            ((f32::from(h) / ROW_H) as usize).saturating_sub(1).max(1)
        };
        let at = self.rows.map(|(_, at)| at);
        match key.as_str() {
            "escape" if self.find.is_some() => self.close_find(window, cx),
            "enter" if finding => self.next(false, cx),
            "shift-enter" if finding => self.next(true, cx),
            "f5" => self.reload(cx),
            _ if finding => return,
            k if k == crate::files_panel::keys::REFRESH => self.reload(cx),
            k if k == crate::files_panel::keys::SELECT_ALL => {
                if let Some(last) = self.count().checked_sub(1) {
                    self.rows = Some((0, last));
                    cx.notify();
                }
            }
            "down" => self.move_to(at.map_or(0, |i| i + 1), false, cx),
            "up" => self.move_to(at.map_or(0, |i| i.saturating_sub(1)), false, cx),
            "shift-down" => self.move_to(at.map_or(0, |i| i + 1), true, cx),
            "shift-up" => self.move_to(at.map_or(0, |i| i.saturating_sub(1)), true, cx),
            "pagedown" | "pageup" if self.formatted().is_some() => {
                formatted::page(&self.blocks, key == "pagedown");
                cx.notify();
            }
            "pagedown" => self.move_to(at.map_or(page, |i| i + page), false, cx),
            "pageup" => self.move_to(at.map_or(0, |i| i.saturating_sub(page)), false, cx),
            "home" => self.move_to(0, false, cx),
            "end" => self.move_to(usize::MAX, false, cx),
            "left" => self.sideways(80.0, cx),
            "right" => self.sideways(-80.0, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn strip(&self) -> impl IntoElement {
        let (env, line) = match &self.fc {
            None => (None, Some(color::LOCAL)),
            Some(_) => crate::terminal_view::strip_spec_remote(self.environment.as_deref()),
        };
        let band = match line {
            Some(col) => div().h(px(2.0)).w_full().bg(c(col)).into_any_element(),
            None => crate::workspace::band(self.environment.as_deref(), false)
                .unwrap_or_else(|| div().into_any_element()),
        };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(size::IDENTITY_STRIP))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(c(color::RAISED))
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .when_some(env, |d, env| d.child(env_plate(&env, true)))
                    .child(
                        div()
                            .flex_none()
                            .font_family(theme::MONO_FONT)
                            .text_color(c(color::TEXT))
                            .child(self.label.clone()),
                    )
                    .child(
                        div()
                            .id("preview-path")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::MONO_FONT)
                            .child(display_name(&self.path).into_owned())
                            .tooltip(tip(display_name(&self.path).into_owned(), &[])),
                    )
                    .child(plate(tr!("read only").into(), color::TEXT_TERTIARY, false)),
            )
            .child(band)
    }

    /// What the file is, in words.
    fn about(&self) -> Vec<String> {
        let mut out = Vec::new();
        match &self.state {
            State::Text(t) | State::Json(_, t) | State::Markdown(_, t) => {
                match &self.state {
                    State::Json(..) => out.push("JSON".into()), // l10n: not-ui format name
                    State::Markdown(..) => out.push("Markdown".into()), // l10n: not-ui format name
                    _ => {}
                }
                let n = t.lines();
                out.push(trn!(n = n, one = "{n} line", other = "{n} lines"));
                match t.encoding() {
                    Encoding::Utf8 => {}
                    Encoding::Utf16 => out.push("UTF-16".into()), // l10n: not-ui encoding name
                    Encoding::Damaged => out.push(
                        tr!("not all of it is UTF-8: other characters are shown as \u{fffd}")
                            .into(),
                    ),
                }
            }
            State::Table(t, _) => {
                let n = t.rows();
                out.push(trn!(n = n, one = "{n} row", other = "{n} rows"));
                if t.cut() {
                    out.push(tr!(
                        "only the first {n} columns",
                        n = myxterm_preview::MAX_COLUMNS
                    ));
                }
            }
            State::Picture { about, .. } => out.push(about.clone()),
            _ => {}
        }
        if let Some(n) = self.size {
            out.push(human_size(n));
        }
        if self.mtime.is_some() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            out.push(tr!(
                "changed {when}",
                when = modified_label(self.mtime, now)
            ));
        }
        out
    }

    fn bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let made = match &self.state {
            State::Json(..) | State::Markdown(..) => Some(tr!("Formatted")),
            State::Table(..) => Some(tr!("Table")),
            _ => None,
        };
        let button = |id: &'static str, label: &'static str, on: bool| {
            focusable_flat(div().id(id))
                .px(px(8.0))
                .h(px(24.0))
                .flex()
                .items_center()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .text_color(c(if on {
                    color::TEXT
                } else {
                    color::TEXT_SECONDARY
                }))
                .when(on, |d| d.bg(c(color::SELECTED)))
                .hover(|d| d.bg(c(color::HOVER)))
                .child(label)
        };
        div()
            .flex_none()
            .min_h(px(32.0))
            .px_2()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .text_size(px(size::UI_SECONDARY))
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.0))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(self.about().join(" · ")),
            )
            .when_some(made, |d, made| {
                d.child(
                    button("preview-made", made, !self.plain)
                        .on_click(cx.listener(|v, _, _, cx| v.set_plain(false, cx))),
                )
                .child(
                    button("preview-plain", tr!("As it is"), self.plain)
                        .on_click(cx.listener(|v, _, _, cx| v.set_plain(true, cx))),
                )
            })
            .when(self.count() > 0, |d| {
                d.child(
                    button("preview-find", tr!(ctx = "preview", "Find"), false)
                        .on_click(cx.listener(|v, _, w, cx| v.open_find(&crate::Find, w, cx))),
                )
                .child(
                    button("preview-copy", tr!(ctx = "preview", "Copy"), false)
                        .tooltip(tip(tr!("Copies the selected lines, or all of them"), &[]))
                        .on_click(cx.listener(|v, _, w, cx| v.copy(&crate::Copy, w, cx))),
                )
            })
            .child(
                button("preview-reload", tr!("Read again"), false)
                    .tooltip(tip(tr!("Reads the file again"), &["F5"]))
                    .on_click(cx.listener(|v, _, _, cx| v.reload(cx))),
            )
    }

    fn notes(&self) -> impl Iterator<Item = AnyElement> + use<> {
        let cut = (!self.complete && self.count() > 0).then(|| {
            tr!(
                "Only the first {mib} MiB are shown. Download the file to see all of it.",
                mib = myxterm_preview::TEXT_BYTES >> 20
            )
        });
        let row = |text: String, name: &'static str, col: u32| {
            div()
                .flex_none()
                .px_2()
                .py(px(5.0))
                .flex()
                .items_center()
                .gap_2()
                .bg(c(color::RAISED))
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_SECONDARY))
                .child(icon(name, 14.0, col))
                .child(div().flex_1().min_w_0().child(text))
                .into_any_element()
        };
        (cut.map(|t| row(t, "info", color::WARN)).into_iter())
            .chain(
                self.note
                    .clone()
                    .map(|t| row(t, "info", color::TEXT_TERTIARY)),
            )
            .collect::<Vec<_>>()
            .into_iter()
    }

    fn find_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let field = self.find.clone()?;
        let step = |id: &'static str, glyph: &'static str, says: &'static str| {
            focusable_flat(div().id(id))
                .size(px(24.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .hover(|d| d.bg(c(color::HOVER)))
                .child(icon(glyph, 14.0, color::TEXT_SECONDARY))
                .tooltip(tip(says, &[]))
        };
        Some(
            div()
                .flex_none()
                .px_2()
                .py(px(4.0))
                .flex()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .child(
                    div()
                        .key_context("TextInput")
                        .w(px(260.0))
                        .min_w_0()
                        .child(field),
                )
                .child(
                    step("preview-find-prev", "chevron-up", tr!("Previous match"))
                        .on_click(cx.listener(|v, _, _, cx| v.next(true, cx))),
                )
                .child(
                    step("preview-find-next", "chevron-down", tr!("Next match"))
                        .on_click(cx.listener(|v, _, _, cx| v.next(false, cx))),
                )
                .child(
                    step("preview-find-close", "close", tr!(ctx = "preview", "Close"))
                        .on_click(cx.listener(|v, _, w, cx| v.close_find(w, cx))),
                )
                .when(self.missed, |d| {
                    d.child(
                        div()
                            .text_size(px(size::UI_SECONDARY))
                            .text_color(c(color::WARN))
                            .child(tr!("Not found")),
                    )
                }),
        )
    }

    fn row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let picked = self.picked().is_some_and(|r| r.contains(&i));
        let digits = self.count().max(1).ilog10() as usize + 1;
        let row = div()
            .id(("preview-row", i))
            .h(px(ROW_H))
            .min_w_full()
            .flex()
            .items_center()
            .whitespace_nowrap()
            .when(picked, |d| d.bg(c(color::SELECTED)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                    window.focus(&v.focus, cx);
                    v.move_to(i, ev.modifiers.shift, cx);
                }),
            )
            .child(
                div()
                    .flex_none()
                    .px_2()
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(format!("{:>digits$}", i + 1)),
            );
        if let Some(t) = self.table() {
            let head = i == 0;
            return row
                .children(t.widths().iter().enumerate().map(|(col, w)| {
                    div()
                        .flex_none()
                        .w(px(cell_width(*w)))
                        .px(px(6.0))
                        .truncate()
                        .when(head, |d| d.font_weight(gpui::FontWeight::SEMIBOLD))
                        .child(t.cell(i, col).to_owned())
                }))
                .into_any_element();
        }
        let Some(t) = self.text() else {
            return row.into_any_element();
        };
        let (line, more) = t.line(i);
        row.child(div().flex_none().pr_4().child(line))
            .when(more > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .pr_4()
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(trn!(
                            n = more,
                            one = "\u{2026} {n} more character",
                            other = "\u{2026} {n} more characters"
                        )),
                )
            })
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
            State::Loading => say(tr!("Reading the file\u{2026}").into(), false),
            State::Failed(why) => say(why.clone(), true),
            State::Plain(why) => say((*why).to_owned(), false),
            // The frame takes its size from the tab alone: in the normal flow `img` gives itself the picture's aspect
            // ratio, and a tall one grew far below the tab (BUG-317).
            State::Picture { image, .. } => div()
                .size_full()
                .relative()
                .child(
                    div().absolute().inset_3().child(
                        img(image.clone())
                            .debug_selector(|| "preview-picture".into())
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(ObjectFit::ScaleDown),
                    ),
                )
                .into_any_element(),
            State::Markdown(..) if !self.plain => self.formatted_body(cx),
            State::Text(_) | State::Json(..) | State::Table(..) | State::Markdown(..) => {
                crate::page_scroll::tracked_rows(
                    "preview-rows-bar",
                    div().size_full(),
                    &self.scroll,
                    uniform_list(
                        "preview-rows",
                        self.count(),
                        cx.processor(|v: &mut Self, range: Range<usize>, _, cx| {
                            range.map(|i| v.row(i, cx)).collect::<Vec<_>>()
                        }),
                    )
                    .size_full()
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .with_width_from_item(Some(self.widest))
                    .track_scroll(&self.scroll)
                    .font_family(theme::MONO_FONT)
                    .text_size(px(size::UI_SECONDARY)),
                )
                .into_any_element()
            }
        }
    }
}

impl Render for PreviewView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("preview-tab")
            .key_context("Preview")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::open_find))
            .size_full()
            .flex()
            .flex_col()
            .bg(c(color::SURFACE))
            .font_family(theme::UI_FONT)
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .child(self.strip())
            .child(self.bar(cx))
            .children(self.notes())
            .children(self.find_bar(cx))
            .child(div().flex_1().min_h_0().child(self.body(cx)))
    }
}

/// Room for `n` signs, within reason: a long cell is cut with an ellipsis.
fn cell_width(n: usize) -> f32 {
    n.clamp(4, 48) as f32 * 7.8 + 14.0
}

fn widest(t: &Text) -> usize {
    (0..t.lines()).max_by_key(|&l| t.raw(l).len()).unwrap_or(0)
}

/// What the tab shows of `shown`, and its widest row. Not on the window's thread.
fn made(shown: Shown) -> (State, usize) {
    let state = match shown {
        Shown::Empty => State::Plain(tr!("The file is empty.")),
        Shown::Binary => State::Plain(tr!(
            "This isn't a text file or an image that can be shown here. Download it to open it."
        )),
        Shown::BadPicture(Refused::TooLarge) => State::Plain(tr!(
            "This image is too large to show here. Download it to open it."
        )),
        Shown::BadPicture(Refused::Damaged) => {
            State::Plain(tr!("This image can't be shown: the file is damaged."))
        }
        Shown::Picture(p) => {
            let about = format!("{} · {} × {}", p.format, p.width, p.height);
            match image::RgbaImage::from_raw(p.shown_width, p.shown_height, p.bgra) {
                Some(i) => State::Picture {
                    image: Arc::new(RenderImage::new([image::Frame::new(i)])),
                    about,
                },
                None => State::Plain(tr!("This image can't be shown: the file is damaged.")),
            }
        }
        Shown::Text(t) => State::Text(t),
        Shown::Table(t, raw) => State::Table(t, raw),
        Shown::Json(spaced, raw) => State::Json(spaced, raw),
        Shown::Markdown(m, raw) => State::Markdown(m, raw),
    };
    let widest = match &state {
        State::Text(t) | State::Json(t, _) => widest(t),
        _ => 0,
    };
    (state, widest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn open<'a>(
        cx: &'a mut TestAppContext,
        path: &str,
    ) -> (
        Entity<PreviewView>,
        Entity<FileConn>,
        &'a mut VisualTestContext,
    ) {
        let fc = cx.new(|_| {
            let root = std::env::temp_dir();
            FileConn::for_test("ops@web1:22", Some("prod".into()), Conn::Ready, root)
        });
        let (f, path) = (fc.clone(), path.to_owned());
        let (v, cx) = cx.add_window_view(|window, cx| {
            let v = PreviewView::new(&Place::Remote(f), path, cx);
            window.focus(&v.focus, cx);
            v
        });
        (v, fc, cx)
    }

    fn answer(
        fc: &Entity<FileConn>,
        cx: &mut VisualTestContext,
        path: &str,
        data: &[u8],
        complete: bool,
    ) {
        let (_, generation) = fc.read_with(cx, |c, _| {
            c.test_previews.borrow().last().cloned().expect("asked")
        });
        let p = Preview {
            path: path.into(),
            size: Some(data.len() as u64),
            mtime: Some(1_700_000_000),
            data: data.to_vec(),
            complete,
        };
        fc.update(cx, |_, cx| {
            cx.emit(ConnEvent::Preview {
                generation,
                result: Ok(Arc::new(p)),
            })
        });
        cx.run_until_parked();
    }

    fn copied(v: &Entity<PreviewView>, cx: &mut VisualTestContext) -> String {
        v.update_in(cx, |v, w, cx| v.copy(&crate::Copy, w, cx));
        (cx.read_from_clipboard().and_then(|c| c.text())).unwrap_or_default()
    }

    #[gpui::test]
    fn the_rows_are_reached_selected_and_copied_from_the_keyboard(cx: &mut TestAppContext) {
        let (v, fc, cx) = open(cx, "/etc/app.conf");
        assert!(v.read_with(cx, |v, _| matches!(v.state, State::Loading)));
        answer(&fc, cx, "/etc/app.conf", b"one\ntwo\nthree\nfour", true);
        assert_eq!(v.read_with(cx, |v, _| v.count()), 4);
        assert_eq!(
            copied(&v, cx),
            "one\ntwo\nthree\nfour",
            "nothing selected: all"
        );
        cx.simulate_keystrokes("down down shift-down");
        assert_eq!(copied(&v, cx), "two\nthree");
        cx.simulate_keystrokes("end");
        assert_eq!(copied(&v, cx), "four");
        assert_eq!(
            v.read_with(cx, |v, _| v.environment()).as_deref(),
            Some("prod")
        );
    }

    #[gpui::test]
    fn json_and_tables_have_the_file_as_it_is_beside_them(cx: &mut TestAppContext) {
        let (v, fc, cx) = open(cx, "/srv/hosts.csv");
        answer(&fc, cx, "/srv/hosts.csv", b"host,port\nweb1,22\n", true);
        assert!(v.read_with(cx, |v, _| v.table().is_some()));
        cx.simulate_keystrokes("end");
        assert_eq!(copied(&v, cx), "web1\t22");
        v.update(cx, |v, cx| v.set_plain(true, cx));
        cx.simulate_keystrokes("end");
        assert_eq!(copied(&v, cx), "web1,22");

        v.update(cx, |v, cx| {
            v.plain = false;
            v.load(cx)
        });
        answer(&fc, cx, "/srv/a.json", b"{\"a\":[1,2]}", true);
        assert_eq!(v.read_with(cx, |v, _| v.count()), 6);
        v.update(cx, |v, cx| v.set_plain(true, cx));
        assert_eq!(v.read_with(cx, |v, _| v.count()), 1);
    }

    #[gpui::test]
    fn markdown_is_formatted_with_the_file_as_it_is_beside_it(cx: &mut TestAppContext) {
        let (v, fc, cx) = open(cx, "/srv/README.md");
        let file = format!(
            "# Title\n\nSee [the page](https://a.example).\n\n{}\n\n| a | b |\n|---|---|\n| 1 | 2 |\n",
            "- **item**\n".repeat(200)
        );
        answer(&fc, cx, "/srv/README.md", file.as_bytes(), true);
        assert_eq!(v.read_with(cx, |v, _| v.count()), 204);
        cx.simulate_keystrokes("down down");
        assert_eq!(copied(&v, cx), "See the page (https://a.example).");
        cx.simulate_keystrokes("end");
        assert_eq!(copied(&v, cx), "1\t2");
        cx.run_until_parked();
        let seen = |v: &PreviewView, i| {
            let view = v.blocks.viewport_bounds();
            (v.blocks.bounds_for_item(i)).is_some_and(|b| b.intersects(&view))
        };
        assert!(v.read_with(cx, |v, _| seen(v, 203) && !seen(v, 0)));
        cx.simulate_keystrokes("pageup home");
        cx.run_until_parked();
        assert!(v.read_with(cx, |v, _| seen(v, 0) && !seen(v, 203)));
        v.update(cx, |v, cx| v.set_plain(true, cx));
        cx.simulate_keystrokes("home");
        assert_eq!(copied(&v, cx), "# Title");
    }

    #[gpui::test]
    fn finding_marks_the_row_and_says_when_there_is_none(cx: &mut TestAppContext) {
        let (v, fc, cx) = open(cx, "/var/log/app");
        answer(
            &fc,
            cx,
            "/var/log/app",
            b"ok\nERROR one\nok\nerror two\n",
            true,
        );
        v.update_in(cx, |v, w, cx| v.open_find(&crate::Find, w, cx));
        let field = v.read_with(cx, |v, _| v.find.clone().expect("field"));
        field.update(cx, |f, cx| {
            f.set_text("error", cx);
            cx.emit(InputEvent::Changed);
        });
        cx.run_until_parked();
        let at = |cx: &mut VisualTestContext| v.read_with(cx, |v, _| v.rows);
        assert_eq!(at(cx), Some((1, 1)));
        cx.simulate_keystrokes("enter");
        assert_eq!(at(cx), Some((3, 3)));
        cx.simulate_keystrokes("enter");
        assert_eq!(at(cx), Some((1, 1)), "goes round");
        cx.simulate_keystrokes("shift-enter");
        assert_eq!(at(cx), Some((3, 3)));
        field.update(cx, |f, cx| {
            f.set_text("nothing", cx);
            cx.emit(InputEvent::Changed);
        });
        cx.run_until_parked();
        assert!(v.read_with(cx, |v, _| v.missed));
        cx.simulate_keystrokes("escape");
        assert!(v.read_with(cx, |v, _| v.find.is_none() && !v.missed));
    }

    #[gpui::test]
    fn a_lost_connection_ends_the_wait_but_keeps_what_was_read(cx: &mut TestAppContext) {
        let (v, fc, cx) = open(cx, "/etc/motd");
        let lose = |cx: &mut VisualTestContext| {
            fc.update(cx, |c, cx| {
                c.conn = Conn::Unavailable("gone".into());
                cx.emit(ConnEvent::State);
            });
            cx.run_until_parked();
        };
        lose(cx);
        assert!(v.read_with(cx, |v, _| matches!(v.state, State::Failed(_))));
        fc.update(cx, |c, _| c.conn = Conn::Ready);
        cx.simulate_keystrokes("f5");
        answer(&fc, cx, "/etc/motd", b"hello", true);
        lose(cx);
        cx.simulate_keystrokes("f5");
        v.read_with(cx, |v, _| {
            assert_eq!(v.count(), 1, "still there");
            assert!(v.note.is_some(), "and says why it wasn't read again");
        });
    }

    #[gpui::test]
    fn an_answer_to_an_earlier_question_is_ignored(cx: &mut TestAppContext) {
        let (v, fc, cx) = open(cx, "/etc/motd");
        let first = v.read_with(cx, |v, _| v.generation);
        cx.simulate_keystrokes("f5");
        fc.update(cx, |_, cx| {
            cx.emit(ConnEvent::Preview {
                generation: first,
                result: Err("late".into()),
            })
        });
        cx.run_until_parked();
        assert!(v.read_with(cx, |v, _| matches!(v.state, State::Loading)));
    }

    #[gpui::test]
    fn a_cut_file_says_so_and_an_image_is_drawn(cx: &mut TestAppContext) {
        let (v, fc, cx) = open(cx, "/var/log/big");
        answer(&fc, cx, "/var/log/big", b"start of it", false);
        assert_eq!(v.read_with(cx, |v, _| v.notes().count()), 1);
        cx.simulate_keystrokes("f5");
        // The smallest valid BMP: one 24-bit pixel.
        let mut bmp =
            b"BM\x3a\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x01\0\0\0\x01\0\0\0\x01\0\x18\0".to_vec();
        bmp.resize(58, 0);
        answer(&fc, cx, "/srv/dot.bmp", &bmp, true);
        v.read_with(cx, |v, _| {
            assert!(matches!(&v.state, State::Picture { about, .. } if about == "BMP · 1 × 1"));
            assert_eq!(v.notes().count(), 0);
        });
    }

    /// The room a picture gets is the tab's, whatever its shape: `ObjectFit` then fits the whole picture into it.
    #[gpui::test]
    fn a_picture_of_any_shape_stays_inside_the_tab(cx: &mut TestAppContext) {
        let (_, fc, cx) = open(cx, "/srv/a.png");
        cx.simulate_resize(gpui::size(px(800.0), px(600.0)));
        for (w, h) in [(3000, 300), (300, 3000), (1600, 1200), (10, 10)] {
            cx.simulate_keystrokes("f5");
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::new(w, h)
                .write_to(&mut png, image::ImageFormat::Png)
                .expect("written");
            answer(&fc, cx, "/srv/a.png", png.get_ref(), true);
            cx.run_until_parked();
            let at = cx.debug_bounds("preview-picture").expect("drawn");
            assert!(
                at.right() == px(788.0) && at.bottom() == px(588.0) && at.size.height > px(400.0),
                "{w} x {h}: {at:?}"
            );
        }
    }
}
