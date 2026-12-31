//! "Search terminals, logs and recordings…" (SRCH-001): lines that terminals showed, in those that are open and in the
//! session logs and recordings of this computer ([`myxterm_output_search`]). A line of an open terminal is shown there
//! with the find bar, one of a log opens with the lines around it, one of a recording plays from
//! there. Files are read only while the sheet is open and something is typed; nothing is kept, no index is written.

use super::list_sheet::{Cell, Line, ListSheet, Press, Source};
use super::*;
use gpui::Task;
use myxterm_output_search::{Done, Hit, MAX_HITS, MAX_PER_FILE, Place, around, search, shown};
use myxterm_terminal::{FoundLine, Searcher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// After the last key before the files are read.
const PAUSE: Duration = Duration::from_millis(250);
/// While the search runs: how often what it found is taken over.
const LOOK: Duration = Duration::from_millis(120);
const BEFORE: usize = 100;
const AFTER: usize = 400;

/// Whether a palette query is offered as a search in the output.
pub(super) fn worth_it(typed: &str) -> bool {
    typed.chars().count() > 2
}

/// The lines of a log around the chosen one.
struct Around {
    name: String,
    path: PathBuf,
    at: u64,
    /// `None` while the file is read.
    lines: Option<Result<(u64, Vec<String>), String>>,
    scroll: gpui::UniformListScrollHandle,
}

/// A terminal that was open when the sheet opened.
#[derive(Clone)]
struct Open {
    view: gpui::WeakEntity<TerminalView>,
    name: String,
    env: Option<String>,
    search: Searcher,
}

/// A line in one of them.
struct InOpen {
    /// Its place in [`Output::open`].
    of: usize,
    line: FoundLine,
    text: String,
}

enum Found {
    InOpen(InOpen),
    File(Hit),
}

pub(super) struct Output {
    open: Vec<Open>,
    /// Listed before the files' lines.
    in_open: Vec<InOpen>,
    logs: Option<PathBuf>,
    recordings: Option<PathBuf>,
    hits: Vec<Hit>,
    /// What the hits belong to.
    query: String,
    done: Option<Done>,
    around: Option<Around>,
    /// Ends the search that runs when the sheet closes or something else is typed.
    stop: Stop,
    task: Task<()>,
}

#[derive(Default)]
struct Stop(Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

type View = ListSheet<Output>;

fn name_of(path: &Path) -> String {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    crate::file_list::display_name(&name).into_owned()
}

fn line_no(n: u64) -> String {
    tr!("line {n}", n = n)
}

fn unix(t: std::time::SystemTime) -> Option<u32> {
    let s = t.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    u32::try_from(s).ok()
}

fn start(v: &mut View, cx: &mut Context<View>) {
    let query = v.search.read(cx).text().trim().to_owned();
    // The old one ends here.
    v.s.stop = Stop::default();
    v.s.query = query.clone();
    if !worth_it(&query) {
        (v.s.hits, v.s.in_open, v.s.done) = (Vec::new(), Vec::new(), None);
        v.s.task = Task::ready(());
        return;
    }
    v.s.done = None;
    let stop = v.s.stop.0.clone();
    let (logs, casts) = (v.s.logs.clone(), v.s.recordings.clone());
    let open: Vec<Searcher> = v.s.open.iter().map(|o| o.search.clone()).collect();
    v.s.task = cx.spawn(async move |this, cx| {
        cx.background_executor().timer(PAUSE).await;
        let found: Arc<Mutex<Vec<Found>>> = Arc::default();
        let put = found.clone();
        let mut work = cx.background_spawn(async move {
            let put = |f| put.lock().unwrap_or_else(|e| e.into_inner()).push(f);
            let mut more = false;
            for (of, o) in open.iter().enumerate() {
                let (lines, cut) = o.lines(&query, MAX_PER_FILE, &|| stop.load(Ordering::Relaxed));
                more |= cut;
                for line in lines {
                    let text = shown(line.text.trim_end().as_bytes(), line.at);
                    put(Found::InOpen(InOpen { of, line, text }));
                }
            }
            let mut done = search(logs.as_deref(), casts.as_deref(), &query, &stop, &mut |h| {
                put(Found::File(h))
            });
            done.more |= more;
            done
        });
        let mut first = true;
        loop {
            let wait = cx.background_executor().timer(LOOK);
            let done = match futures::future::select(&mut work, wait).await {
                futures::future::Either::Left((d, _)) => Some(d),
                futures::future::Either::Right(_) => None,
            };
            let more = std::mem::take(&mut *found.lock().unwrap_or_else(|e| e.into_inner()));
            let ended = done.is_some();
            let there = this.update(cx, |v, cx| {
                if !more.is_empty() || ended {
                    // What the last query found stayed until this one had something or nothing.
                    if std::mem::take(&mut first) {
                        v.s.hits.clear();
                        v.s.in_open.clear();
                    }
                    for f in more {
                        match f {
                            Found::InOpen(l) => v.s.in_open.push(l),
                            Found::File(h) => v.s.hits.push(h),
                        }
                    }
                    v.s.done = done;
                    v.changed(cx);
                }
            });
            if ended || there.is_err() {
                return;
            }
        }
    });
}

fn open_log(v: &mut View, path: PathBuf, at: u64, cx: &mut Context<View>) {
    v.s.around = Some(Around {
        name: name_of(&path),
        path: path.clone(),
        at,
        lines: None,
        scroll: Default::default(),
    });
    v.ask(
        async move { around(&path, at, BEFORE, AFTER).map_err(|e| e.to_string()) },
        |v, r, _| {
            if let Some(a) = v.s.around.as_mut() {
                if let Ok((first, _)) = &r {
                    let row = a.at.saturating_sub(*first) as usize;
                    a.scroll.scroll_to_item(row, gpui::ScrollStrategy::Center);
                }
                a.lines = Some(r);
            }
        },
        cx,
    );
}

fn close_log(v: &mut View, window: &mut Window, cx: &mut Context<View>) {
    v.s.around = None;
    v.forget();
    window.focus(&v.search.focus_handle(cx), cx);
    cx.notify();
}

fn copy(v: &mut View, text: String, cx: &mut Context<View>) {
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
    v.said = Some((false, tr!("The line is in the clipboard.").into()));
}

impl Source for Output {
    type Act = std::convert::Infallible;
    const ID: &'static str = "output-search"; // l10n: not-ui id

    fn title(&self) -> &'static str {
        tr!("Search terminals, logs and recordings")
    }

    fn refresh(v: &mut View, cx: &mut Context<View>) {
        start(v, cx);
    }

    fn typed(v: &mut View, cx: &mut Context<View>) {
        start(v, cx);
    }

    fn lines(&self, _: &str) -> Vec<Line> {
        let now = crate::file_list::now_secs();
        let open = self.in_open.iter().filter_map(|l| {
            let o = self.open.get(l.of)?;
            let when = tr!(ctx = "when a terminal showed a line", "open now");
            let place = match l.line.up {
                0 => tr!("last line").to_string(),
                n => trn!(n = n, one = "{n} line up", other = "{n} lines up"),
            };
            Some(Line {
                key: format!("{}\n{}", o.view.entity_id(), l.line.up),
                dot: Some((color::OK, true)),
                env: o.env.clone(),
                cells: vec![
                    Cell::new(0.24, o.name.clone()),
                    Cell::new(0.13, when),
                    Cell::new(0.11, place.clone()),
                    Cell::name(0.52, l.text.clone()),
                ],
                whole: format!("{}\n{when}, {place}\n{}", o.name, l.text),
            })
        });
        let files = (self.hits.iter()).map(|h| {
            let (place, dot) = match h.place {
                Place::Line(n) => (line_no(n), None),
                Place::At(t) => (crate::recordings_view::clock(t), Some((color::PROD, true))),
            };
            let when = crate::file_list::modified_label(h.written.and_then(unix), now);
            let name = name_of(&h.path);
            Line {
                key: format!("{}\n{:?}", h.path.display(), h.place),
                dot,
                env: None,
                cells: vec![
                    Cell::new(0.24, name.clone()),
                    Cell::new(0.13, when.clone()),
                    Cell::new(0.11, place.clone()),
                    Cell::name(0.52, h.text.clone()),
                ],
                whole: format!("{name}\n{when}, {place}\n{}", h.text),
            }
        });
        open.chain(files).collect()
    }

    fn whose(&self, _: &App) -> (Option<String>, String) {
        (
            None,
            tr!("The open terminals, and what was logged or recorded on this computer").into(),
        )
    }

    fn of_row(&self, i: usize) -> Vec<Press> {
        use ButtonKind::{Primary, Secondary};
        if i < self.in_open.len() {
            return vec![
                Press::new("output-go", tr!("Show it in the terminal"), Primary),
                Press::new("output-copy", tr!("Copy the line"), Secondary),
            ];
        }
        let Some(h) = self.hits.get(i - self.in_open.len()) else {
            return Vec::new();
        };
        let first = match h.place {
            Place::Line(_) => Press::new("output-open", tr!("Show the lines around it"), Primary),
            Place::At(_) => Press::new("output-play", tr!("Play from here"), Primary),
        };
        vec![
            first,
            Press::new("output-copy", tr!("Copy the line"), Secondary),
            Press::new("output-reveal", tr!("Show in the file manager"), Secondary),
        ]
    }

    fn of_all(&self) -> Vec<Press> {
        Vec::new()
    }

    fn press(
        v: &mut View,
        id: &'static str,
        row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<View>,
    ) {
        let Some(row) = row else { return };
        if let Some(l) = v.s.in_open.get(row) {
            if id == "output-copy" {
                copy(v, l.line.text.trim_end().to_owned(), cx);
            } else if let Some(o) = v.s.open.get(l.of) {
                let (pane, line, query) = (o.view.clone(), l.line.clone(), v.s.query.clone());
                v.close_and(move |ws, _, cx| ws.show_line(pane, line, query, cx), cx);
            }
            return;
        }
        let Some(h) = v.s.hits.get(row - v.s.in_open.len()).cloned() else {
            return;
        };
        match (id, h.place) {
            ("output-copy", _) => copy(v, h.text, cx),
            ("output-reveal", _) => cx.reveal_path(&h.path),
            ("output-open", Place::Line(n)) => {
                open_log(v, h.path, n, cx);
                let focus = v.focus_handle(cx);
                window.focus(&focus, cx);
            }
            ("output-play", Place::At(t)) => {
                // A little before it, to see what led there.
                let t = t.saturating_sub(Duration::from_secs(2));
                v.close_and(
                    move |ws, window, cx| ws.play_recording_at(h.path, t, window, cx),
                    cx,
                );
            }
            _ => {}
        }
    }

    fn notes(&self) -> Vec<(bool, String)> {
        let mut v = Vec::new();
        let Some(done) = &self.done else {
            if worth_it(&self.query) {
                v.push((false, tr!("Searching\u{2026}").into()));
            } else {
                v.push((false, tr!("Type at least three characters.").into()));
            }
            return v;
        };
        if self.in_open.is_empty() && !self.open.is_empty() {
            v.push((false, tr!("Not found in the open terminals.").into()));
        }
        if self.hits.is_empty() {
            v.push((
                false,
                match done.files {
                    0 => tr!("There are no logs or recordings yet. Start or stop logging and Start or stop recording in the command box make them.").into(),
                    n => trn!(
                        n = n,
                        one = "Not found in {n} file.",
                        other = "Not found in {n} files."
                    ),
                },
            ));
        }
        if done.more {
            v.push((
                false,
                tr!(
                    "There is more: only the first {n} lines are listed, and 100 of one file. Type more of it.",
                    n = MAX_HITS
                ),
            ));
        }
        if done.unread > 0 {
            v.push((
                true,
                trn!(
                    n = done.unread,
                    one = "{n} file couldn't be read.",
                    other = "{n} files couldn't be read."
                ),
            ));
        }
        v
    }

    fn back(v: &mut View, window: &mut Window, cx: &mut Context<View>) -> bool {
        let open = v.s.around.is_some();
        if open {
            close_log(v, window, cx);
        }
        open
    }

    fn prod(&self, act: &Self::Act, _: &App) -> bool {
        match *act {}
    }

    fn go(_: &mut View, act: Self::Act, _: &mut Context<View>) {
        match act {}
    }

    fn paged(&self) -> bool {
        self.around.is_some()
    }

    fn page_key(v: &mut View, key: &str, _: bool, _: &mut Window, cx: &mut Context<View>) -> bool {
        let Some(a) = v.s.around.as_ref() else {
            return false;
        };
        let Some(Ok((_, lines))) = &a.lines else {
            return false;
        };
        let gone = -a.scroll.0.borrow().base_handle.offset().y / px(ROW_H);
        let top = gone.round().max(0.0) as usize;
        let last = lines.len().saturating_sub(1);
        let to = match key {
            "up" => top.saturating_sub(1),
            "down" => (top + 1).min(last),
            "pageup" => top.saturating_sub(SHOWN - 1),
            "pagedown" | "space" => (top + SHOWN - 1).min(last),
            "home" => 0,
            "end" => last,
            _ => return false,
        };
        a.scroll.scroll_to_item(to, gpui::ScrollStrategy::Top);
        cx.notify();
        true
    }

    fn page(v: &View, cx: &mut Context<View>) -> Option<gpui::AnyElement> {
        let a = v.s.around.as_ref()?;
        let head = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().font_weight(FontWeight::MEDIUM).child(format!(
                "{}, {}",
                a.name,
                line_no(a.at)
            )))
            .child(
                div()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(
                        crate::file_list::display_name(&a.path.display().to_string()).into_owned(),
                    ),
            );
        let body = match &a.lines {
            None => div().child(tr!("Reading\u{2026}")).into_any_element(),
            Some(Err(e)) => div()
                .text_color(c(color::ERROR))
                .child(tr!("The log can't be read: {e}", e = e))
                .into_any_element(),
            Some(Ok((_, lines))) if lines.is_empty() => div()
                .child(tr!("The log no longer has this line."))
                .into_any_element(),
            Some(Ok((_, lines))) => gpui::uniform_list(
                "output-around",
                lines.len(),
                cx.processor(|v: &mut View, range: std::ops::Range<usize>, _, _| {
                    let Some(Around {
                        at,
                        lines: Some(Ok((first, lines))),
                        ..
                    }) = &v.s.around
                    else {
                        return Vec::new();
                    };
                    range
                        .filter_map(|i| {
                            let n = first + i as u64;
                            Some(
                                div()
                                    .h(px(ROW_H))
                                    .w_full()
                                    .flex()
                                    .gap_3()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .when(n == *at, |d| d.bg(c(color::HOVER)))
                                    .child(
                                        div()
                                            .w(px(56.0))
                                            .flex_none()
                                            .text_right()
                                            .text_color(c(color::TEXT_TERTIARY))
                                            .child(n.to_string()),
                                    )
                                    .child(lines.get(i)?.clone()),
                            )
                        })
                        .collect()
                }),
            )
            .track_scroll(&a.scroll)
            .h(px(ROW_H * SHOWN as f32))
            .w_full()
            .font_family(theme::MONO_FONT)
            .text_size(px(size::UI_SECONDARY))
            .into_any_element(),
        };
        Some(
            div()
                .debug_selector(|| "output-around".into())
                .flex()
                .flex_col()
                .gap_3()
                .child(head)
                .child(body)
                .into_any_element(),
        )
    }

    fn page_buttons(v: &View, cx: &mut Context<View>) -> Option<gpui::AnyElement> {
        v.s.around.as_ref()?;
        let back = Workspace::button("output-back", "", tr!(button, ctx = "a list", "Back"), true)
            .debug_selector(|| "output-back".into())
            .on_click(cx.listener(|v, _, window, cx| close_log(v, window, cx)));
        Some(div().flex().justify_end().child(back).into_any_element())
    }
}

/// Lines of the log that are seen at once, and their height.
const SHOWN: usize = 18;
const ROW_H: f32 = 18.0;

impl Workspace {
    pub(super) fn search_output(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_output_search(
            self.log_settings.base_root().ok(),
            myxterm_paths::recordings_dir(),
            text,
            window,
            cx,
        );
    }

    fn open_output_search(
        &mut self,
        logs: Option<PathBuf>,
        recordings: Option<PathBuf>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<View>> {
        let open = (self.tabs.iter())
            .filter_map(|t| match t {
                Tab::Terminal(t) => Some(&t.panes),
                _ => None,
            })
            .flatten()
            .map(|p| {
                let v = p.view.read(cx);
                Open {
                    view: p.view.downgrade(),
                    name: self.pane_title(p, cx),
                    env: v.environment().map(Into::into),
                    search: v.searcher(),
                }
            })
            .collect();
        let s = Output {
            open,
            in_open: Vec::new(),
            logs,
            recordings,
            hits: Vec::new(),
            query: String::new(),
            done: None,
            around: None,
            stop: Stop::default(),
            task: Task::ready(()),
        };
        let sheet = self.open_list(s, window, cx)?;
        if !text.is_empty() {
            let search = sheet.read(cx).search.clone();
            search.update(cx, |t, cx| t.set_text(text, cx));
            sheet.update(cx, start);
        }
        Some(sheet)
    }

    /// Goes to the pane, in whatever window it is, and to the line in it. Nothing if it was closed meanwhile.
    fn show_line(
        &mut self,
        pane: gpui::WeakEntity<TerminalView>,
        line: FoundLine,
        query: String,
        cx: &mut Context<Self>,
    ) {
        let place = move |ws: &Workspace| {
            ws.tabs.iter().enumerate().find_map(|(ti, t)| match t {
                Tab::Terminal(t) => (t.panes.iter())
                    .position(|p| p.view.entity_id() == pane.entity_id())
                    .map(|pi| (ti, pi)),
                _ => None,
            })
        };
        let Some((ti, _)) = place(self) else { return };
        let s = self.strip_of(ti);
        if self.strip_hidden(s) {
            // The drop-down terminal.
            self.set_active(s, ti);
            self.drop_show(cx);
        }
        let win = self.strips[s].win;
        self.in_strip(win, cx, move |ws, window, cx| {
            if ws.move_blocked().is_some() {
                return;
            }
            let Some((ti, pi)) = place(ws) else { return };
            window.activate_window();
            let Some(Tab::Terminal(t)) = ws.tabs.get_mut(ti) else {
                return;
            };
            t.focused = pi;
            let view = t.panes[pi].view.clone();
            ws.activate(ti, window, cx);
            view.update(cx, |v, cx| v.show_found(query, &line, window, cx));
            cx.notify();
        });
    }

    /// The saved tunnels for the palette, off the interface's thread. An error shows on the Tunnels page, not here.
    pub(super) fn read_palette_tunnels(&mut self, cx: &mut Context<Self>) {
        let read = cx.background_spawn(async move {
            let path = myxterm_tunnels::TunnelStore::default_path()?;
            let store = myxterm_tunnels::TunnelStore::load(path).ok()?;
            let row = |t: &myxterm_tunnels::Tunnel| crate::palette::TunnelRow {
                id: t.id.clone(),
                name: t.name.clone(),
                way: t.summary(),
            };
            Some(store.tunnels().iter().map(row).collect::<Vec<_>>())
        });
        cx.spawn(async move |ws, cx| {
            let rows = read.await.unwrap_or_default();
            let _ = ws.update(cx, |ws, cx| {
                if ws.palette_tunnels != rows {
                    ws.palette_tunnels = rows;
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
#[path = "output_search_tests.rs"]
mod tests;
