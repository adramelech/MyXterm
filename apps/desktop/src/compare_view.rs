//! Two text files side by side in a tab (EDIT-002): both on servers, both on this computer, or one of each.
//!
//! Only to look at. Both files are read into memory over their own connections and never written to this computer's disk.
//! Each half names its host and its file, always. The comparison is `crates/editor`'s, off the window's thread; the rows
//! are drawn as they come into sight.

use crate::assets::icon;
use crate::editor_view::{Place, name_of};
use crate::file_conn::{Conn, ConnEvent, FileConn};
use crate::file_list::display_name;
use crate::files_panel::{combo, tip};
use crate::theme::{self, c, color, size};
use crate::workspace::{env_plate, focusable_flat};
use gpui::{
    AnyElement, App, ClipboardItem, Context, FocusHandle, Focusable, HighlightStyle, KeyDownEvent,
    MouseButton, MouseDownEvent, ScrollEvent, ScrollStrategy, StyledText, UniformListScrollHandle,
    WeakEntity, Window, div, prelude::*, px, uniform_list,
};
use myxterm_editor::{Buffer, Compared, Encoding, Ignore, MAX_BYTES, Refused, Row, Shown, within};
use myxterm_files::Preview;
use myxterm_l10n::{tr, trn};
use std::ops::Range;
use std::sync::Arc;

const ROW_H: f32 = 18.0;
/// "Only differences" shows so many equal lines beside each.
const AROUND: usize = 3;

/// What was read of one file.
struct Read {
    text: Buffer,
    /// To tell "the same lines" from "the same file".
    bytes: Arc<Preview>,
}

enum State {
    Loading,
    Failed(String),
    Read(Arc<Read>),
}

/// One of the two files.
struct Half {
    /// `None`: a file of this computer.
    fc: Option<WeakEntity<FileConn>>,
    label: String,
    environment: Option<String>,
    path: String,
    state: State,
    /// The number of the read that is on its way.
    generation: u64,
}

struct Outcome {
    compared: Compared,
    rows: Vec<Row>,
    /// The same bytes, not only the same lines.
    same_bytes: bool,
}

pub(crate) struct CompareView {
    halves: [Half; 2],
    ignore: Ignore,
    only_differences: bool,
    /// Counts the comparisons: an old one's answer isn't taken.
    job: u64,
    outcome: Option<Outcome>,
    /// The rows picked, from where to where, and in which half.
    picked: Option<(usize, usize, usize)>,
    /// How far both texts are moved to the left.
    aside: f32,
    /// The longest line, in signs.
    widest: usize,
    note: Option<String>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _subs: Vec<gpui::Subscription>,
}

impl Focusable for CompareView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// A server's file that is compared is read as far as this: one byte more than can be compared tells that it is bigger.
fn most(_: &[u8]) -> u64 {
    MAX_BYTES as u64 + 1
}

fn read_local(path: &str) -> Result<Preview, String> {
    let (data, size) =
        myxterm_files::read_local_part(std::path::Path::new(path), 0, MAX_BYTES + 1)?;
    Ok(Preview {
        path: path.to_owned(),
        size: Some(size),
        mtime: None,
        complete: data.len() as u64 >= size,
        data,
    })
}

/// The text of a file that was read, or why it can't be compared.
fn text_of(p: Arc<Preview>) -> Result<Read, String> {
    let why = match Buffer::open(&p.data) {
        _ if !p.complete || p.data.len() > MAX_BYTES => Refused::TooLarge,
        Ok(text) => return Ok(Read { text, bytes: p }),
        Err(why) => why,
    };
    Err(match why {
        Refused::TooLarge => tr!(
            "Only files up to {mib} MiB and {lines} lines can be compared here.",
            mib = MAX_BYTES >> 20,
            lines = myxterm_editor::MAX_LINES
        ),
        Refused::LongLine(n) => tr!("Line {n} is too long to be compared here.", n = n),
        Refused::NotText | Refused::NotInEncoding => {
            tr!("This isn't a text file, so it can't be compared here.").into()
        }
    })
}

impl CompareView {
    pub(crate) fn new(files: [(Place, String); 2], cx: &mut Context<Self>) -> CompareView {
        let mut subs = vec![cx.on_release(|v: &mut CompareView, cx| {
            for i in 0..2 {
                v.forget(i, cx);
            }
        })];
        let halves = files.map(|(place, path)| {
            let (fc, label, environment) = match &place {
                Place::Remote(fc) => {
                    // Once for two files of one server would do; twice does no harm.
                    subs.push(cx.subscribe(fc, |v, fc, ev: &ConnEvent, cx| {
                        v.on_conn(fc.entity_id(), ev, cx)
                    }));
                    let conn = fc.read(cx);
                    let env = conn.environment.clone();
                    (Some(fc.downgrade()), conn.label.clone(), env)
                }
                Place::Local => (None, crate::commander::this_computer().to_owned(), None),
            };
            Half {
                fc,
                label,
                environment,
                path,
                state: State::Loading,
                generation: 0,
            }
        });
        let mut v = CompareView {
            halves,
            ignore: Ignore::default(),
            only_differences: false,
            job: 0,
            outcome: None,
            picked: None,
            aside: 0.0,
            widest: 0,
            note: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _subs: subs,
        };
        v.load(cx);
        v
    }

    pub(crate) fn title(&self) -> String {
        let [a, b] = [&self.halves[0], &self.halves[1]]
            .map(|h| display_name(name_of(&h.path, h.fc.is_none())).into_owned());
        match a == b {
            true => tr!(ctx = "tab title", "Compare {name}", name = a),
            false => format!("{a} \u{2194} {b}"),
        }
    }

    /// The more severe one of both.
    pub(crate) fn environment(&self) -> Option<String> {
        crate::workspace::most_severe_env(self.halves.iter().map(|h| h.environment.clone()))
    }

    /// The tab compares these two files.
    pub(crate) fn is_for(&self, files: &[(Place, String); 2]) -> bool {
        self.halves.iter().zip(files).all(|(h, (place, path))| {
            let same = match (&h.fc, place) {
                (Some(a), Place::Remote(b)) => a.entity_id() == b.entity_id(),
                (None, Place::Local) => true,
                _ => false,
            };
            same && h.path == *path
        })
    }

    fn forget(&mut self, i: usize, cx: &mut App) {
        let h = &self.halves[i];
        if let (Some(fc), State::Loading) = (&h.fc, &h.state) {
            let generation = h.generation;
            let _ = fc.update(cx, |c, _| c.forget_preview(generation));
        }
    }

    /// Reads both files, also again (F5).
    pub(crate) fn load(&mut self, cx: &mut Context<Self>) {
        self.note = None;
        for i in 0..2 {
            self.forget(i, cx);
            let h = &mut self.halves[i];
            h.generation = crate::preview_view::next_generation();
            let (generation, path) = (h.generation, h.path.clone());
            let Some(fc) = h.fc.clone() else {
                h.state = State::Loading;
                let work = cx.background_spawn(async move { read_local(&path).map(Arc::new) });
                cx.spawn(async move |v, cx| {
                    let read = work.await;
                    let _ = v.update(cx, |v, cx| v.arrived(generation, read, cx));
                })
                .detach();
                continue;
            };
            let asked = fc
                .update(cx, |c, _| c.preview_most(path, generation, most))
                .unwrap_or(false);
            h.state = match asked {
                true => State::Loading,
                false => {
                    State::Failed(tr!("The connection this file was opened on has ended.").into())
                }
            };
        }
        self.compare(cx);
    }

    fn on_conn(&mut self, fc: gpui::EntityId, ev: &ConnEvent, cx: &mut Context<Self>) {
        match ev {
            ConnEvent::Preview { generation, result } => {
                self.arrived(*generation, result.clone(), cx);
            }
            // No answer comes over a connection that ended.
            ConnEvent::State => {
                let mut lost = false;
                for h in &mut self.halves {
                    let ended = (h.fc.as_ref()).is_some_and(|f| {
                        f.entity_id() == fc
                            && f.upgrade().is_none_or(|f| f.read(cx).conn != Conn::Ready)
                    });
                    if ended && matches!(h.state, State::Loading) {
                        h.state = State::Failed(
                            tr!("The connection ended before the file was read.").into(),
                        );
                        lost = true;
                    }
                }
                if lost {
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    /// A file is here: its text is made off the window's thread.
    fn arrived(
        &mut self,
        generation: u64,
        read: Result<Arc<Preview>, String>,
        cx: &mut Context<Self>,
    ) {
        if self.halves.iter().all(|h| h.generation != generation) {
            return;
        }
        let work = cx.background_spawn(async move { read.and_then(text_of) });
        cx.spawn(async move |v, cx| {
            let made = work.await;
            let _ = v.update(cx, |v, cx| {
                let Some(h) = v.halves.iter_mut().find(|h| h.generation == generation) else {
                    return;
                };
                h.state = match made {
                    Ok(r) => State::Read(Arc::new(r)),
                    Err(why) => State::Failed(why),
                };
                v.compare(cx);
            });
        })
        .detach();
    }

    fn texts(&self) -> Option<[Arc<Read>; 2]> {
        match (&self.halves[0].state, &self.halves[1].state) {
            (State::Read(a), State::Read(b)) => Some([a.clone(), b.clone()]),
            _ => None,
        }
    }

    /// Compares again, once both files are here.
    fn compare(&mut self, cx: &mut Context<Self>) {
        self.job += 1;
        cx.notify();
        let Some([a, b]) = self.texts() else {
            self.outcome = None;
            return;
        };
        let (job, ignore, only) = (self.job, self.ignore, self.only_differences);
        let work = cx.background_spawn(async move {
            fn lines(r: &Read) -> impl Iterator<Item = &str> {
                (0..r.text.lines()).map(|i| r.text.line(i))
            }
            let compared = myxterm_editor::compare(lines(&a), lines(&b), ignore);
            let widest = (lines(&a).chain(lines(&b)))
                .map(str::len)
                .max()
                .unwrap_or(0);
            let outcome = Outcome {
                rows: compared.rows(only.then_some(AROUND)),
                same_bytes: a.bytes.data == b.bytes.data,
                compared,
            };
            (outcome, widest)
        });
        cx.spawn(async move |v, cx| {
            let (outcome, widest) = work.await;
            let _ = v.update(cx, |v, cx| {
                if v.job == job {
                    let first = v.outcome.is_none();
                    (v.outcome, v.widest, v.picked) = (Some(outcome), widest, None);
                    if first {
                        v.go(false, cx);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn rows(&self) -> &[Row] {
        self.outcome.as_ref().map_or(&[], |o| &o.rows)
    }

    /// To the next difference, or the one before, from the picked row.
    fn go(&mut self, back: bool, cx: &mut Context<Self>) {
        let rows = self.rows();
        let differs = |i: usize| matches!(rows.get(i), Some(Row::Changed(..)));
        let starts = |i: &usize| differs(*i) && (*i == 0 || !differs(*i - 1));
        let at = self.picked.map(|(_, a, b)| a.min(b));
        let found = match (back, at) {
            (false, None) => (0..rows.len()).find(starts),
            (false, Some(at)) => (at + 1..rows.len()).find(starts),
            (true, at) => (0..at.unwrap_or(rows.len())).rev().find(starts),
        };
        let last = |i: usize| (i..rows.len()).take_while(|i| differs(*i)).last();
        let found = found.map(|i| (i, last(i).unwrap_or(i)));
        self.note = None;
        match found {
            Some((i, end)) => {
                let half = self.picked.map_or(0, |(h, ..)| h);
                self.picked = Some((half, i, end));
                self.scroll.scroll_to_item(i, ScrollStrategy::Center);
            }
            None if self
                .outcome
                .as_ref()
                .is_some_and(|o| o.compared.differences() > 0) =>
            {
                self.note = Some(
                    match back {
                        true => tr!("There is no difference before this one."),
                        false => tr!("There is no difference after this one."),
                    }
                    .into(),
                );
            }
            None => {}
        }
        cx.notify();
    }

    fn line_of(row: Row, half: usize) -> Option<usize> {
        let n = match (row, half) {
            (Row::Same(a, _), 0) => Some(a),
            (Row::Same(_, b), _) => Some(b),
            (Row::Changed(a, _), 0) => a,
            (Row::Changed(_, b), _) => b,
            (Row::Hidden(_), _) => None,
        };
        n.map(|n| n as usize)
    }

    /// The picked lines of the half that was clicked.
    fn copy(&mut self, _: &crate::Copy, _: &mut Window, cx: &mut Context<Self>) {
        let (Some((half, a, b)), Some(texts)) = (self.picked, self.texts()) else {
            return;
        };
        let lines: Vec<&str> = (self.rows().iter())
            .skip(a.min(b))
            .take(a.abs_diff(b) + 1)
            .filter_map(|r| Self::line_of(*r, half))
            .map(|i| texts[half].text.line(i))
            .collect();
        if lines.is_empty() {
            return;
        }
        let n = lines.len();
        cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
        self.note = Some(trn!(
            n = n,
            one = "Copied {n} line",
            other = "Copied {n} lines"
        ));
        cx.notify();
    }

    fn pick(&mut self, half: usize, row: usize, extend: bool, cx: &mut Context<Self>) {
        let Some(last) = self.rows().len().checked_sub(1) else {
            return;
        };
        let row = row.min(last);
        let from = match self.picked {
            Some((h, a, _)) if extend && h == half => a,
            _ => row,
        };
        self.picked = Some((half, from, row));
        self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn sideways(&mut self, by: f32, cx: &mut Context<Self>) {
        // Signs of the terminal font are about so wide; the end of the longest line stays in sight.
        let most = (self.widest as f32 * 8.0 - 80.0).max(0.0);
        self.aside = (self.aside + by).clamp(0.0, most);
        cx.notify();
    }

    fn on_wheel(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let d = ev.delta.pixel_delta(px(ROW_H));
        let (x, y) = (f32::from(d.x), f32::from(d.y));
        if x.abs() > y.abs() {
            self.sideways(-x, cx);
        }
    }

    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let page = {
            let h = self.scroll.0.borrow().base_handle.bounds().size.height;
            ((f32::from(h) / ROW_H) as usize).saturating_sub(1).max(1)
        };
        let (half, at) = self.picked.map_or((0, None), |(h, _, b)| (h, Some(b)));
        let up = |n: usize| at.map_or(0, |i| i.saturating_sub(n));
        let down = |n: usize| at.map_or(0, |i| i + n);
        match combo(&ev.keystroke).as_str() {
            "f5" => self.load(cx),
            k if k == crate::files_panel::keys::REFRESH => self.load(cx),
            "f7" => self.go(false, cx),
            "shift-f7" => self.go(true, cx),
            k if k == crate::files_panel::keys::SELECT_ALL => {
                if let Some(last) = self.rows().len().checked_sub(1) {
                    self.picked = Some((half, 0, last));
                    cx.notify();
                }
            }
            "tab" | "shift-tab" => {
                if let Some((h, ..)) = &mut self.picked {
                    *h = 1 - *h;
                }
                cx.notify();
            }
            "down" => self.pick(half, down(1), false, cx),
            "up" => self.pick(half, up(1), false, cx),
            "shift-down" => self.pick(half, down(1), true, cx),
            "shift-up" => self.pick(half, up(1), true, cx),
            "pagedown" => self.pick(half, down(page), false, cx),
            "pageup" => self.pick(half, up(page), false, cx),
            "home" => self.pick(half, 0, false, cx),
            "end" => self.pick(half, usize::MAX, false, cx),
            "left" => self.sideways(-80.0, cx),
            "right" => self.sideways(80.0, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Whose file it is: never hidden.
    fn strip(&self, i: usize) -> AnyElement {
        let h = &self.halves[i];
        let (env, line) = match &h.fc {
            None => (None, Some(color::LOCAL)),
            Some(_) => crate::terminal_view::strip_spec_remote(h.environment.as_deref()),
        };
        let band = match line {
            Some(col) => div().h(px(2.0)).w_full().bg(c(col)).into_any_element(),
            None => crate::workspace::band(h.environment.as_deref(), false)
                .unwrap_or_else(|| div().into_any_element()),
        };
        let path = display_name(&h.path).into_owned();
        div()
            .flex_1()
            .min_w_0()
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
                            .max_w(gpui::relative(0.6))
                            .truncate()
                            .font_family(theme::MONO_FONT)
                            .text_color(c(color::TEXT))
                            .child(h.label.clone()),
                    )
                    .child(
                        div()
                            .id(("compare-path", i))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::MONO_FONT)
                            .child(path.clone())
                            .tooltip(tip(path, &[])),
                    ),
            )
            .child(band)
            .into_any_element()
    }

    /// What came out, in words.
    fn about(&self) -> String {
        let (Some(o), Some([a, b])) = (&self.outcome, self.texts()) else {
            return String::new();
        };
        let n = o.compared.differences();
        if o.same_bytes {
            return tr!("The files are the same.").into();
        }
        if n > 0 {
            let mut t = trn!(n = n, one = "{n} difference", other = "{n} differences");
            if o.compared.rough {
                t.push_str(" · ");
                t.push_str(tr!(
                    "a large part was compared roughly: more may be marked than differs"
                ));
            }
            return t;
        }
        let mut what: Vec<String> = Vec::new();
        if self.ignore != Ignore::default() {
            what.push(tr!("what is ignored").into());
        }
        if a.text.crlf() != b.text.crlf() {
            what.push(tr!("the line ends (LF, CRLF)").into());
        }
        if a.text.encoding() != b.text.encoding() {
            let names = [&a, &b].map(|r| Encoding::name(r.text.encoding()));
            what.push(tr!(
                "the encoding ({one}, {two})",
                one = names[0],
                two = names[1]
            ));
        }
        match what.is_empty() {
            true => tr!(
                "The lines are the same, but not every byte: line ends or a byte order mark differ."
            )
            .into(),
            false => tr!(
                "The lines are the same. What differs: {what}.",
                what = what.join(", ")
            ),
        }
    }

    fn bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let button = |id: &'static str, label: &'static str, on: Option<bool>| {
            focusable_flat(div().id(id))
                .px(px(8.0))
                .h(px(24.0))
                .flex()
                .items_center()
                .gap(px(5.0))
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .text_color(c(match on {
                    Some(true) => color::TEXT,
                    _ => color::TEXT_SECONDARY,
                }))
                .when(on == Some(true), |d| {
                    d.bg(c(color::SELECTED))
                        .child(icon("check", 12.0, color::TEXT))
                })
                .hover(|d| d.bg(c(color::HOVER)))
                .child(label)
        };
        let some = self
            .outcome
            .as_ref()
            .is_some_and(|o| o.compared.differences() > 0);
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
                    .debug_selector(|| "compare-about".into())
                    .flex_1()
                    .min_w(px(140.0))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(self.about()),
            )
            .when(some, |d| {
                d.child(
                    button("compare-previous", tr!(ctx = "compare", "Previous"), None)
                        .tooltip(tip(tr!("Previous difference"), &["Shift", "F7"]))
                        .on_click(cx.listener(|v, _, _, cx| v.go(true, cx))),
                )
                .child(
                    button("compare-next", tr!(ctx = "compare", "Next"), None)
                        .tooltip(tip(tr!("Next difference"), &["F7"]))
                        .on_click(cx.listener(|v, _, _, cx| v.go(false, cx))),
                )
            })
            .child(
                button(
                    "compare-only",
                    tr!("Only differences"),
                    Some(self.only_differences),
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.only_differences = !v.only_differences;
                    v.compare(cx);
                })),
            )
            .child(
                button(
                    "compare-spaces",
                    tr!("Ignore spaces"),
                    Some(self.ignore.spaces),
                )
                .on_click(cx.listener(|v, _, _, cx| {
                    v.ignore.spaces = !v.ignore.spaces;
                    v.compare(cx);
                })),
            )
            .child(
                button("compare-case", tr!("Ignore case"), Some(self.ignore.case)).on_click(
                    cx.listener(|v, _, _, cx| {
                        v.ignore.case = !v.ignore.case;
                        v.compare(cx);
                    }),
                ),
            )
            .child(
                button(
                    "compare-reload",
                    tr!(ctx = "compare files", "Read again"),
                    None,
                )
                .tooltip(tip(tr!("Reads both files again"), &["F5"]))
                .on_click(cx.listener(|v, _, _, cx| v.load(cx))),
            )
    }

    /// One half of a row. The sign beside the number says what the colour says.
    fn cell(&self, at: usize, row: Row, half: usize, cx: &mut Context<Self>) -> AnyElement {
        let texts = self.texts();
        let line = Self::line_of(row, half);
        let changed = matches!(row, Row::Changed(..));
        let col = if half == 0 { color::ERROR } else { color::OK };
        let picked =
            (self.picked).is_some_and(|(h, a, b)| h == half && (a.min(b)..=a.max(b)).contains(&at));
        let digits =
            (texts.as_ref()).map_or(1, |t| t[half].text.lines().max(1).ilog10() as usize + 1);
        let sign = match (changed, line, half) {
            (true, Some(_), 0) => "\u{2212}",
            (true, Some(_), _) => "+",
            _ => " ",
        };
        let number = line.map_or(String::new(), |n| (n + 1).to_string());
        let body = line.zip(texts.as_ref()).map(|(n, t)| {
            let text = t[half].text.line(n);
            let shown = Shown::of(text);
            let mut marks: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
            if let Row::Changed(Some(a), Some(b)) = row {
                let (x, y) = (t[0].text.line(a as usize), t[1].text.line(b as usize));
                let piece = match within(x, y) {
                    (piece, _) if half == 0 => piece,
                    (_, piece) => piece,
                };
                let piece = shown.from_line(piece.start)..shown.from_line(piece.end);
                if !piece.is_empty() {
                    let style = HighlightStyle {
                        background_color: Some(c(col).opacity(0.35)),
                        ..HighlightStyle::default()
                    };
                    marks.push((piece, style));
                }
            }
            StyledText::new(shown.text).with_highlights(marks)
        });
        div()
            .id(("compare-cell", at * 2 + half))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap()
            .map(|d| match (changed, line) {
                (true, Some(_)) => d.bg(c(col).opacity(0.12)),
                (true, None) => d.bg(c(color::APP)),
                _ => d,
            })
            .when(picked, |d| d.bg(c(color::SELECTED)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, ev: &MouseDownEvent, window, cx| {
                    window.focus(&v.focus, cx);
                    v.pick(half, at, ev.modifiers.shift, cx);
                }),
            )
            .child(
                div()
                    .flex_none()
                    .px_2()
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(format!("{number:>digits$} {sign}")),
            )
            .child(
                div().flex_1().min_w_0().h_full().overflow_hidden().child(
                    div()
                        .h_full()
                        .flex()
                        .items_center()
                        .ml(px(-self.aside))
                        .children(body),
                ),
            )
            .into_any_element()
    }

    fn row(&self, at: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.rows().get(at).copied() else {
            return div().into_any_element();
        };
        let d = div().id(("compare-row", at)).h(px(ROW_H)).w_full().flex();
        if let Row::Hidden(n) = row {
            let n = n as usize;
            return d
                .items_center()
                .justify_center()
                .bg(c(color::RAISED))
                .font_family(theme::UI_FONT)
                .text_color(c(color::TEXT_TERTIARY))
                .child(trn!(
                    n = n,
                    one = "{n} equal line",
                    other = "{n} equal lines"
                ))
                .into_any_element();
        }
        d.child(self.cell(at, row, 0, cx))
            .child(
                div()
                    .flex_none()
                    .w(px(1.0))
                    .h_full()
                    .bg(c(color::SEPARATOR)),
            )
            .child(self.cell(at, row, 1, cx))
            .into_any_element()
    }

    fn body(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.outcome.is_some() {
            return crate::page_scroll::tracked_rows(
                "compare-rows-bar",
                div().size_full(),
                &self.scroll,
                uniform_list(
                    "compare-rows",
                    self.rows().len(),
                    cx.processor(|v: &mut Self, range: Range<usize>, _, cx| {
                        range.map(|i| v.row(i, cx)).collect::<Vec<_>>()
                    }),
                )
                .size_full()
                .track_scroll(&self.scroll)
                .font_family(theme::MONO_FONT)
                .text_size(px(size::UI_SECONDARY)),
            )
            .into_any_element();
        }
        let half = |h: &Half| {
            let (text, bad) = match &h.state {
                State::Loading => (tr!("Reading the file\u{2026}").to_string(), false),
                State::Failed(why) => (why.clone(), true),
                State::Read(_) => (tr!("The file was read.").to_string(), false),
            };
            div()
                .flex_1()
                .min_w_0()
                .p_4()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(c(color::TEXT_SECONDARY))
                .when(bad, |d| d.child(icon("info", 16.0, color::WARN)))
                .child(div().min_w_0().max_w(px(420.0)).child(text))
        };
        div()
            .size_full()
            .flex()
            .child(half(&self.halves[0]))
            .child(
                div()
                    .flex_none()
                    .w(px(1.0))
                    .h_full()
                    .bg(c(color::SEPARATOR)),
            )
            .child(half(&self.halves[1]))
            .into_any_element()
    }
}

impl Render for CompareView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("compare-tab")
            .key_context("Compare")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(Self::copy))
            .on_scroll(cx.listener(Self::on_wheel))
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
                    .flex()
                    .child(self.strip(0))
                    .child(div().flex_none().w(px(1.0)).bg(c(color::SEPARATOR)))
                    .child(self.strip(1)),
            )
            .child(self.bar(cx))
            .when_some(self.note.clone(), |d, note| {
                d.child(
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
                        .child(icon("info", 14.0, color::TEXT_TERTIARY))
                        .child(div().flex_1().min_w_0().child(note)),
                )
            })
            .child(div().flex_1().min_h_0().child(self.body(cx)))
    }
}

#[cfg(test)]
#[path = "compare_view_tests.rs"]
mod tests;
