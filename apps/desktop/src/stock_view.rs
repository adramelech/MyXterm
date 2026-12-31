//! "Images, volumes and projects…" (CONT-002): what docker and podman keep on the host in front beside its containers,
//! asked over the tab's own connection. One can be looked into and removed, a Compose project started and stopped.
//! What is sent and how the answers are read is `myxterm_containers::stock`.
//!
//! Asked when the list opens or another kind is chosen, on Refresh and after a change, never by a timer.

use super::list_sheet::{Cell, Head, Line, ListSheet, Press, Question, Source};
use super::processes_view::Whose;
use super::*;
use gpui::{ScrollStrategy, UniformListScrollHandle};
use myxterm_containers::stock::{
    self, Act, Answer, Done, Found, Item, Kind as Sort, Part, Thing, Word,
};
use myxterm_containers::{Engine, MAX_ANSWER, Trouble};
use std::time::Duration;

/// As for the containers: a list, and a change. A project stops its containers one after another.
const ANSWER: Duration = Duration::from_secs(20);
const ACT: Duration = Duration::from_secs(180);
const LINE_H: f32 = 18.0;
/// Rows of the details in sight.
const LINES: usize = 18;

pub(super) struct Stock {
    whose: Whose,
    sort: Sort,
    found: Found,
    trouble: Option<String>,
    asking: bool,
    page: Option<Page>,
}

/// What the engine tells of one thing.
struct Page {
    title: String,
    lines: Vec<String>,
    more: bool,
    /// The topmost line in sight.
    top: usize,
    scroll: UniformListScrollHandle,
}

type View = ListSheet<Stock>;

fn sort_words(s: Sort) -> &'static str {
    match s {
        Sort::Image => tr!(ctx = "containers of a host", "Images"),
        Sort::Volume => tr!(ctx = "containers of a host", "Volumes"),
        Sort::Network => tr!(ctx = "containers of a host", "Networks"),
        Sort::Project => tr!(ctx = "containers of a host", "Compose projects"),
    }
}

/// "the volume db-data (docker)", for questions and results.
fn called(t: &Thing) -> String {
    let (name, engine) = (t.name(), t.engine.program());
    match t.kind() {
        Sort::Image => tr!("the image {name} ({engine})", name = name, engine = engine),
        Sort::Volume => tr!("the volume {name} ({engine})", name = name, engine = engine),
        Sort::Network => tr!(
            "the network {name} ({engine})",
            name = name,
            engine = engine
        ),
        Sort::Project => tr!(
            "the project {name} ({engine})",
            name = name,
            engine = engine
        ),
    }
}

fn gone(t: &Thing) -> String {
    match t.kind() {
        Sort::Project => tr!(
            "{thing} has other containers or networks now than in this list. Nothing was done; refresh the list.",
            thing = called(t)
        ),
        _ => tr!(
            "{thing} was removed or replaced meanwhile. Nothing was done.",
            thing = called(t)
        ),
    }
}

fn unreadable() -> String {
    tr!("The host's answer can't be read.").into()
}

fn word() -> Result<Word, String> {
    Word::new().map_err(|e| e.to_string())
}

/// The names of what a question is about, all of them up to a number that can be read.
fn names(parts: &[Part]) -> String {
    const SHOWN: usize = 12;
    let first: Vec<&str> = parts.iter().take(SHOWN).map(|p| p.name.as_str()).collect();
    let first = first.join(", ");
    match parts.len().saturating_sub(SHOWN) {
        0 => first,
        more => tr!("{names} and {n} more", names = first, n = more),
    }
}

fn trouble_words(e: Engine, t: &Trouble) -> String {
    containers_view::trouble_words(e, t)
}

/// What came of an act; true: it isn't what was wanted.
fn result(t: &Thing, host: &str, act: Act, said: Result<Done, String>) -> (bool, String) {
    let name = called(t);
    match said {
        Err(why) => (
            true,
            tr!(
                "{name}: it isn't known whether this was done. {why}",
                name = name,
                why = why
            ),
        ),
        Ok(Done::Ok) => {
            let what = match act {
                Act::Start => tr!("Started on {host}: {thing}.", host = host, thing = name),
                Act::Stop => tr!("Stopped on {host}: {thing}.", host = host, thing = name),
                Act::Restart => tr!("Restarted on {host}: {thing}.", host = host, thing = name),
                Act::Remove | Act::Look => {
                    tr!("Removed on {host}: {thing}.", host = host, thing = name)
                }
            };
            (false, what)
        }
        Ok(other) => (true, no(t, other)),
    }
}

/// Why something wasn't done.
fn no(t: &Thing, done: Done) -> String {
    match done {
        Done::Gone => gone(t),
        Done::NoCompose => tr!(
            "This host has docker without its compose plugin, which is what removes a project. Nothing was done."
        )
        .into(),
        Done::File(file) => tr!(
            "There is a file {file} on this host. Compose would take it for this project's own. Nothing was done.",
            file = file
        ),
        Done::Not(why) => trouble_words(t.engine, &why),
        Done::Ok | Done::NotUnderstood => unreadable(),
    }
}

impl Stock {
    fn thing(&self, i: Option<usize>) -> Option<&Thing> {
        self.found.list.get(i?)
    }

    fn turn(v: &mut View, to: Sort, window: &mut Window, cx: &mut Context<View>) {
        if v.s.sort == to {
            return;
        }
        // An answer that is on its way is for the other kind.
        v.forget();
        (v.s.sort, v.s.asking, v.s.found) = (to, false, Found::default());
        Stock::refresh(v, cx);
        v.turned(window, cx);
    }

    fn look_into(v: &mut View, t: Thing, cx: &mut Context<View>) {
        let (whose, exec) = (v.s.whose.clone(), cx.background_executor().clone());
        (v.s.asking, v.s.trouble) = (true, None);
        v.ask(
            async move {
                let word = word()?;
                let command = stock::inspect(&word, &t);
                let said = whose.ask(command, MAX_ANSWER, ANSWER, exec).await?;
                stock::parse_inspect(&word, t.kind(), said.as_bytes())
                    .map_err(|d| no(&t, d))
                    .map(|l| (called(&t), l))
            },
            |v, r, _| {
                v.s.asking = false;
                match r {
                    Ok((title, (lines, more))) => {
                        v.s.page = Some(Page {
                            title,
                            lines,
                            more,
                            top: 0,
                            scroll: UniformListScrollHandle::new(),
                        });
                        v.refocus = true;
                    }
                    Err(e) => v.s.trouble = Some(e),
                }
            },
            cx,
        );
    }
}

fn close_page(v: &mut View, window: &mut Window, cx: &mut Context<View>) {
    v.s.page = None;
    window.focus(&v.focus_handle(cx), cx);
    cx.notify();
}

fn copy_page(v: &View, cx: &mut Context<View>) {
    if let Some(p) = &v.s.page {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(p.lines.join("\n")));
    }
}

/// The question before something is changed.
fn ask_first(v: &mut View, t: Thing, act: Act, window: &mut Window, cx: &mut Context<View>) {
    let thing = called(&t);
    let (title, go) = match act {
        Act::Start => (
            tr!("Start {thing}?", thing = thing),
            tr!(button, ctx = "containers of a host", "Start"),
        ),
        Act::Stop => (
            tr!("Stop {thing}?", thing = thing),
            tr!(button, ctx = "containers of a host", "Stop"),
        ),
        Act::Restart => (
            tr!("Restart {thing}?", thing = thing),
            tr!(button, ctx = "containers of a host", "Restart"),
        ),
        Act::Remove | Act::Look => (
            tr!("Remove {thing}?", thing = thing),
            tr!(button, ctx = "containers of a host", "Remove"),
        ),
    };
    let mut text = vec![tr!("On {host}", host = v.s.whose.host)];
    // Two networks can have one name, and an image several.
    let id = match &t.item {
        Item::Image(i) => Some(i.id.short()),
        Item::Network(n) => Some(n.id.short()),
        Item::Volume(_) | Item::Project(_) => None,
    };
    text.extend(id.map(|id| tr!("ID: {id}", id = id)));
    match (&t.item, act) {
        (Item::Image(_), _) => text.push(
            tr!(
                "It can be fetched or built again only if its source is still there. An image that a container uses isn't removed."
            )
            .into(),
        ),
        (Item::Volume(_), _) => text.push(
            tr!(
                "All data in it is deleted and can't be brought back. A volume that a container uses isn't removed."
            )
            .into(),
        ),
        (Item::Network(_), _) => text.push(
            tr!("Stopped containers that use it can't start again until there is a network of this name.")
                .into(),
        ),
        (Item::Project(p), _) => {
            if !p.folder.is_empty() {
                text.push(tr!("From the folder {folder}", folder = p.folder));
            }
            text.push(format!(
                "{}: {}", // l10n: not-ui put together from translated parts
                trn!(n = p.parts.len(), one = "{n} container", other = "{n} containers"),
                names(&p.parts)
            ));
            if act == Act::Remove {
                if !p.networks.is_empty() {
                    text.push(format!(
                        "{}: {}", // l10n: not-ui put together from translated parts
                        trn!(n = p.networks.len(), one = "{n} network", other = "{n} networks"),
                        names(&p.networks)
                    ));
                }
                text.push(
                    tr!("Its containers and networks are removed, and what was changed inside the containers is lost. Its volumes stay.")
                        .into(),
                );
            }
        }
    }
    let q = Question {
        title,
        text,
        go: go.into(),
        name: t.name().to_owned(),
        act: (t.clone(), act),
    };
    let look = run(v.s.whose.clone(), t.clone(), Act::Look, cx);
    let look = async move {
        match look.await? {
            Done::Ok => Ok(()),
            other => Err(no(&t, other)),
        }
    };
    v.question(q, look, window, cx);
}

fn run(
    whose: Whose,
    t: Thing,
    act: Act,
    cx: &App,
) -> impl Future<Output = Result<Done, String>> + Send + 'static {
    let exec = cx.background_executor().clone();
    async move {
        let word = word()?;
        let command = stock::act(&word, act, &t).ok_or_else(unreadable)?;
        let within = if act == Act::Look { ANSWER } else { ACT };
        let said = whose.ask(command, MAX_ANSWER, within, exec).await?;
        Ok(stock::parse_act(&word, t.kind(), said.as_bytes()))
    }
}

/// The words of a project's state.
fn running(p: &stock::Project) -> String {
    match p.running {
        0 => tr!(ctx = "containers of a host", "stopped").into(),
        n if n == p.parts.len() => tr!(ctx = "containers of a host", "running").into(),
        n => tr!("{n} of {all} running", n = n, all = p.parts.len()),
    }
}

impl Source for Stock {
    type Act = (Thing, Act);
    const ID: &'static str = "stock"; // l10n: not-ui id

    fn title(&self) -> &'static str {
        tr!("Images, volumes, networks and projects")
    }

    fn refresh(v: &mut View, cx: &mut Context<View>) {
        if v.s.asking {
            return;
        }
        (v.s.asking, v.s.trouble) = (true, None);
        let (whose, exec, sort) = (
            v.s.whose.clone(),
            cx.background_executor().clone(),
            v.s.sort,
        );
        v.ask(
            async move {
                let word = word()?;
                let said = whose
                    .ask(stock::list(&word, sort), MAX_ANSWER, ANSWER, exec)
                    .await?;
                match stock::parse(&word, sort, said.as_bytes()) {
                    Answer::Found(f) => Ok(f),
                    Answer::NoEngine => {
                        Err(tr!("This host has neither docker nor podman.").to_owned())
                    }
                    Answer::NotUnderstood => {
                        Err(tr!("This host doesn't run commands beside the terminal.").to_owned())
                    }
                }
            },
            |v, r, _| {
                v.s.asking = false;
                match r {
                    Ok(f) => v.s.found = f,
                    // Old rows never look like new ones.
                    Err(e) => (v.s.found, v.s.trouble) = (Found::default(), Some(e)),
                }
            },
            cx,
        );
    }

    fn lines(&self, _: &str) -> Vec<Line> {
        (self.found.list.iter())
            .map(|t| {
                let engine = t.engine.program();
                let (dot, a, b, c) = match &t.item {
                    Item::Image(i) => (None, i.size.clone(), i.made.clone(), i.id.short().into()),
                    Item::Volume(x) => (None, x.driver.clone(), x.made.clone(), x.path.clone()),
                    Item::Network(n) => (
                        None,
                        n.driver.clone(),
                        n.id.short().to_owned(),
                        match n.fixed {
                            true => tr!("the engine's own").to_owned(),
                            false => String::new(),
                        },
                    ),
                    Item::Project(p) => {
                        let col = match p.running {
                            0 => color::TEXT_TERTIARY,
                            n if n == p.parts.len() => color::OK,
                            _ => color::WARN,
                        };
                        (
                            Some((col, p.running > 0)),
                            running(p),
                            p.services.join(", "),
                            p.folder.clone(),
                        )
                    }
                };
                let same = match &t.item {
                    Item::Image(i) => i.id.short(),
                    Item::Network(n) => n.id.short(),
                    Item::Project(p) => p.files.as_str(),
                    Item::Volume(_) => "",
                };
                Line {
                    // An image can have several names, and a name several networks or projects.
                    key: format!("{engine} {} {same}", t.name()), // l10n: not-ui a key
                    dot,
                    env: None,
                    whole: [t.name(), engine, &a, &b, &c]
                        .into_iter()
                        .filter(|x| !x.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n"),
                    cells: vec![
                        Cell::name(0.36, t.name()),
                        Cell::new(0.1, engine),
                        Cell::new(0.14, a),
                        Cell::new(0.2, b),
                        Cell::new(0.2, c),
                    ],
                }
            })
            .collect()
    }

    fn heads(&self) -> Vec<Head> {
        let words = match self.sort {
            Sort::Image => [
                tr!(ctx = "containers of a host", "Size"),
                tr!(ctx = "containers of a host", "Made"),
                tr!(ctx = "containers of a host", "ID"),
            ],
            Sort::Volume => [
                tr!(ctx = "containers of a host", "Driver"),
                tr!(ctx = "containers of a host", "Made"),
                tr!(ctx = "containers of a host", "Folder"),
            ],
            Sort::Network => [
                tr!(ctx = "containers of a host", "Driver"),
                tr!(ctx = "containers of a host", "ID"),
                "",
            ],
            Sort::Project => [
                tr!(ctx = "containers of a host", "State"),
                tr!(ctx = "containers of a host", "Services"),
                tr!(ctx = "containers of a host", "Folder"),
            ],
        };
        let head = |part, label| Head {
            part,
            label,
            sorts: None,
            on: false,
        };
        vec![
            head(0.36, tr!(ctx = "containers of a host", "Name")),
            head(0.1, tr!(ctx = "containers of a host", "Engine")),
            head(0.14, words[0]),
            head(0.2, words[1]),
            head(0.2, words[2]),
        ]
    }

    fn whose(&self, cx: &App) -> (Option<String>, String) {
        let text = format!("{} \u{b7} {}", self.whose.host, sort_words(self.sort)); // l10n: not-ui put together from translated parts
        (self.whose.plate(cx), text)
    }

    fn of_row(&self, i: usize) -> Vec<Press> {
        use ButtonKind::{Primary, Secondary};
        let Some(t) = self.found.list.get(i) else {
            return Vec::new();
        };
        let mut v = vec![Press::new(
            "stock-inspect",
            tr!(ctx = "containers of a host", "Details"),
            Primary,
        )];
        let words = |a: Act| match a {
            Act::Start => (
                "stock-start",
                tr!(
                    ctx = "button: start a container, asks first",
                    "Start\u{2026}"
                ),
            ),
            Act::Stop => (
                "stock-stop",
                tr!(ctx = "button: stop a container, asks first", "Stop\u{2026}"),
            ),
            Act::Restart => (
                "stock-restart",
                tr!(
                    ctx = "button: restart a container, asks first",
                    "Restart\u{2026}"
                ),
            ),
            Act::Remove | Act::Look => (
                "stock-remove",
                tr!(ctx = "containers of a host", "Remove\u{2026}"),
            ),
        };
        for a in [Act::Start, Act::Restart, Act::Stop, Act::Remove] {
            if t.can(a) {
                let (id, label) = words(a);
                v.push(Press::new(id, label, Secondary));
            }
        }
        v
    }

    fn of_all(&self) -> Vec<Press> {
        let mut v: Vec<Press> = (Sort::ALL.iter())
            .filter(|s| **s != self.sort)
            .map(|s| Press::new(turn_id(*s), sort_words(*s), ButtonKind::Ghost))
            .collect();
        v.push(Press::new(
            "stock-refresh",
            tr!(ctx = "containers of a host", "Refresh"),
            ButtonKind::Ghost,
        ));
        v
    }

    fn press(
        v: &mut View,
        id: &'static str,
        row: Option<usize>,
        window: &mut Window,
        cx: &mut Context<View>,
    ) {
        if id == "stock-refresh" {
            return Stock::refresh(v, cx);
        }
        if let Some(to) = Sort::ALL.into_iter().find(|s| turn_id(*s) == id) {
            return Stock::turn(v, to, window, cx);
        }
        let Some(t) = v.s.thing(row).cloned() else {
            return;
        };
        let act = match id {
            "stock-inspect" => return Stock::look_into(v, t, cx),
            "stock-start" => Act::Start,
            "stock-stop" => Act::Stop,
            "stock-restart" => Act::Restart,
            "stock-remove" => Act::Remove,
            _ => return,
        };
        ask_first(v, t, act, window, cx);
    }

    fn notes(&self) -> Vec<(bool, String)> {
        let mut v = Vec::new();
        if self.asking {
            v.push((false, tr!("Asking the host\u{2026}").into()));
        }
        v.extend(self.trouble.iter().map(|t| (true, t.clone())));
        let troubles = self.found.troubles.iter();
        v.extend(troubles.map(|(e, t)| (true, trouble_words(*e, t))));
        if !self.asking && !self.found.engines.is_empty() && self.found.list.is_empty() {
            v.push((false, tr!("There are none on this host.").into()));
        }
        if self.found.more {
            v.push((false, tr!("There are more than this list shows.").into()));
        }
        v
    }

    fn back(v: &mut View, window: &mut Window, cx: &mut Context<View>) -> bool {
        let open = v.s.page.is_some();
        if open {
            close_page(v, window, cx);
        }
        open
    }

    fn prod(&self, act: &Self::Act, cx: &App) -> bool {
        // To start something needs no typed name; the plate above says where it is.
        act.1 != Act::Start && self.whose.prod(cx)
    }

    fn go(v: &mut View, (t, act): Self::Act, cx: &mut Context<View>) {
        let thing = called(&t);
        let words = match act {
            Act::Start => tr!("Starting {thing}\u{2026}", thing = thing),
            Act::Stop => tr!("Stopping {thing}\u{2026}", thing = thing),
            Act::Restart => tr!("Restarting {thing}\u{2026}", thing = thing),
            Act::Remove | Act::Look => tr!("Removing {thing}\u{2026}", thing = thing),
        };
        let host = v.s.whose.host.clone();
        let done = run(v.s.whose.clone(), t.clone(), act, cx);
        let work = async move { result(&t, &host, act, done.await) };
        v.carry_out(words, work, cx);
    }

    fn paged(&self) -> bool {
        self.page.is_some()
    }

    fn page_key(v: &mut View, key: &str, _: bool, _: &mut Window, cx: &mut Context<View>) -> bool {
        let Some(p) = v.s.page.as_mut() else {
            return false;
        };
        let last = p.lines.len().saturating_sub(LINES);
        p.top = match key {
            "up" => p.top.saturating_sub(1),
            "down" => p.top + 1,
            "pageup" => p.top.saturating_sub(LINES - 1),
            "pagedown" | "space" => p.top + LINES - 1,
            "home" => 0,
            "end" => last,
            _ => return false,
        }
        .min(last);
        p.scroll.scroll_to_item(p.top, ScrollStrategy::Top);
        cx.notify();
        true
    }

    fn page(v: &View, cx: &mut Context<View>) -> Option<gpui::AnyElement> {
        let p = v.s.page.as_ref()?;
        let list = gpui::uniform_list(
            "stock-lines",
            p.lines.len(),
            cx.processor(|v, range: std::ops::Range<usize>, _, _| {
                let lines = v.s.page.as_ref().map(|p| p.lines.as_slice());
                let lines = lines.and_then(|l| l.get(range.clone())).unwrap_or_default();
                (lines.iter().zip(range))
                    .map(|(l, i)| {
                        div()
                            .debug_selector(move || format!("stock-line-{i}"))
                            .h(px(LINE_H))
                            .w_full()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(l.clone())
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&p.scroll)
        .h(px(LINE_H * p.lines.len().clamp(1, LINES) as f32))
        .pr(px(crate::page_scroll::ROOM));
        Some(
            div()
                .debug_selector(|| "stock-page".into())
                .flex()
                .flex_col()
                .gap_2()
                .min_h_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .children(v.s.whose.plate(cx).map(|e| env_plate(&e, true)))
                        .child(
                            div()
                                .min_w_0()
                                .text_color(c(color::TEXT))
                                .child(format!("{} \u{b7} {}", v.s.whose.host, p.title)), // l10n: not-ui names
                        ),
                )
                .when(p.more, |d| {
                    d.child(
                        div()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(tr!("Only the beginning is shown.")),
                    )
                })
                .child(crate::page_scroll::tracked_rows(
                    "stock-bar",
                    div()
                        .w_full()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT)),
                    &p.scroll,
                    list,
                ))
                .into_any_element(),
        )
    }

    fn page_buttons(v: &View, cx: &mut Context<View>) -> Option<gpui::AnyElement> {
        v.s.page.as_ref()?;
        Some(
            div()
                .flex()
                .flex_wrap()
                .justify_end()
                .gap_2()
                .child(
                    Workspace::button(
                        "stock-copy",
                        "",
                        tr!(ctx = "containers of a host", "Copy all"),
                        false,
                    )
                    .debug_selector(|| "stock-copy".into())
                    .on_click(cx.listener(|v, _, _, cx| copy_page(v, cx))),
                )
                .child(
                    Workspace::button(
                        "stock-back",
                        "",
                        tr!(ctx = "containers of a host", "Back"),
                        false,
                    )
                    .debug_selector(|| "stock-back".into())
                    .on_click(cx.listener(|v, _, window, cx| close_page(v, window, cx))),
                )
                .into_any_element(),
        )
    }
}

fn turn_id(s: Sort) -> &'static str {
    match s {
        Sort::Image => "stock-images",
        Sort::Volume => "stock-volumes",
        Sort::Network => "stock-networks",
        Sort::Project => "stock-projects",
    }
}

impl Workspace {
    pub(super) fn open_stock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let not_ssh = tr!("Containers can be listed in an SSH tab.");
        if let Some(whose) = self.front_host(not_ssh, window, cx) {
            self.open_list(Stock::new(whose), window, cx);
        }
    }
}

impl Stock {
    fn new(whose: Whose) -> Stock {
        Stock {
            whose,
            sort: Sort::default(),
            found: Found::default(),
            trouble: None,
            asking: false,
            page: None,
        }
    }
}

#[cfg(test)]
#[path = "stock_view_tests.rs"]
mod tests;
