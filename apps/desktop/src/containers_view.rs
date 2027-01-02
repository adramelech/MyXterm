//! "Containers of this host…" (PROTO-104, CONT-001): the docker and podman containers of the host in front, asked over
//! the tab's own connection; a shell in one or its log opens in a new tab, and one can be started, stopped or restarted
//! after a question. What is sent and how the answer is read is `crates/containers`'; this is the panel.
//!
//! The host is asked when the panel opens, on Refresh and after a start, stop or restart, never by a timer, and only if
//! its SSH server is one a Linux, BSD or macOS host runs (as for tmux). A start, stop or restart runs on when the panel
//! closes; its result is then said in the banner.

use super::*;
use crate::auth_card::TYPE_AHEAD_GRACE;
use crate::list_picker::{VISIBLE_ROWS, moved};
use crate::text_input::{InputEvent, TextInput};
use futures::future::{Either, select};
use gpui::{EventEmitter, ScrollStrategy, UniformListScrollHandle};
use myxterm_containers::{
    Act, Answer, Container, Done, Engine, Found, Inside, MAX_ANSWER, Place, State, Trouble, What,
};
use myxterm_files::Channels;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The host has this long to answer a list, and this long to start, stop or restart (docker itself waits 10 s for a
/// container to end before it kills it).
const ANSWER: Duration = Duration::from_secs(10);
const ACT: Duration = Duration::from_secs(60);
const WIDTH: f32 = 680.0;
const ROW_H: f32 = 30.0;

pub(super) struct OpenList {
    /// The window it is drawn in.
    pub(super) win: strips::WinId,
    pub(super) panel: Entity<Panel>,
    /// The pane it was opened from: new tabs go to its host, whatever is in front by then.
    view: Entity<TerminalView>,
    _sub: Subscription,
}

pub(super) enum PanelEvent {
    Closed,
    Open(Place),
    Act(Act, Container),
    Stock,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Press {
    Shell,
    Logs,
    Start,
    Restart,
    Stop,
    Refresh,
    /// The images, volumes, networks and projects beside them.
    Stock,
}

/// The buttons for a container in this state, in order.
fn presses(state: State) -> &'static [Press] {
    match state {
        State::Running => &[Press::Shell, Press::Logs, Press::Restart, Press::Stop],
        State::Paused | State::Restarting => &[Press::Logs, Press::Restart, Press::Stop],
        State::Stopped => &[Press::Logs, Press::Start],
    }
}

enum Load {
    Asking,
    Answered(Found),
    Failed(String),
}

/// Where the keyboard is in a question.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum At {
    Name,
    Cancel,
    Do,
}

/// "Stop “nginx”?"
struct Question {
    act: Act,
    /// As the list had it, then as the host says it is now.
    container: Container,
    /// Asked again when the question opened: `None` until the answer, then why it can't be done (CONTAINERS_R1 S2).
    checked: Option<Result<(), String>>,
    at: At,
    shown: Instant,
    typed: Entity<TextInput>,
    _sub: Subscription,
    _look: gpui::Task<()>,
}

pub(super) struct Panel {
    /// "ops@web-1 via bastion", the identity strip's own text.
    host: String,
    env: Option<String>,
    /// Whose PROD state counts, as it is when it is asked for.
    view: Entity<TerminalView>,
    link: Arc<dyn Channels>,
    search: Entity<TextInput>,
    focus: FocusHandle,
    load: Load,
    list: Vec<Container>,
    /// Indexes into `list` that match the search.
    shown: Vec<usize>,
    at: usize,
    /// The button Tab went to, or Enter on a container that isn't running.
    mark: Option<Press>,
    question: Option<Question>,
    /// A start, stop or restart that runs: nothing else is offered meanwhile.
    busy: Option<String>,
    /// How the last one ended (true: it failed).
    said: Option<(bool, String)>,
    scroll: UniformListScrollHandle,
    _sub: Subscription,
    _ask: gpui::Task<()>,
}

/// The button of a container and of a pod's container.
pub(super) fn show_logs() -> &'static str {
    tr!("Show logs")
}

impl EventEmitter<PanelEvent> for Panel {}

impl Focusable for Panel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.question {
            Some(q) if q.at == At::Name => q.typed.focus_handle(cx),
            Some(_) => self.focus.clone(),
            None => self.search.focus_handle(cx),
        }
    }
}

/// What `command` printed on the host.
pub(super) async fn say(
    link: Arc<dyn Channels>,
    command: String,
    most: usize,
    within: Duration,
    exec: gpui::BackgroundExecutor,
) -> Result<Vec<u8>, String> {
    use tokio::io::AsyncReadExt as _;
    let answer = async {
        let io = link.open_exec(command).await?;
        let mut out = Vec::new();
        // One byte more than is read tells the parser that there was more.
        io.take(most as u64 + 1)
            .read_to_end(&mut out)
            .await
            .map_err(|e| e.to_string())?;
        Ok(out)
    };
    futures::pin_mut!(answer);
    match select(answer, exec.timer(within)).await {
        Either::Left((r, _)) => r.map_err(|e: String| myxterm_monitor::proc::clean(&e)),
        Either::Right(_) => Err(silent().to_string()),
    }
}

/// [`say`] waited long enough.
pub(super) fn silent() -> &'static str {
    tr!("The host didn't answer.")
}

pub(super) fn trouble_words(e: Engine, t: &Trouble) -> String {
    let engine = e.program();
    match t {
        Trouble::NoPermission => tr!(
            "{engine}: this account may not use it (no permission for its socket). MyXterm doesn't use sudo.",
            engine = engine
        ),
        Trouble::NotRunning => tr!("{engine}: its service isn't running.", engine = engine),
        Trouble::Elsewhere(host) => tr!(
            "{engine} is set to manage another machine ({host}). Those containers aren't on this host, so it wasn't asked.",
            engine = engine,
            host = host
        ),
        Trouble::Failed(said) if said.is_empty() => {
            tr!("{engine}: it failed without a message.", engine = engine)
        }
        Trouble::Failed(said) => format!("{engine}: {said}"),
    }
}

fn no_answer() -> String {
    tr!("This host doesn't run commands beside the terminal.").to_string()
}

fn matches(c: &Container, query: &str) -> bool {
    let hay = format!("{} {} {} {}", c.name, c.image, c.status, c.ports).to_lowercase();
    (query.to_lowercase().split_whitespace()).all(|w| hay.contains(w))
}

impl Panel {
    fn new(
        host: String,
        env: Option<String>,
        view: Entity<TerminalView>,
        link: Arc<dyn Channels>,
        cx: &mut Context<Self>,
    ) -> Panel {
        let search = cx.new(|cx| {
            TextInput::new(tr!(ctx = "search field", "Search"), "", cx)
                .first_line_paste()
                .max_len(80)
        });
        let sub = cx.subscribe(&search, |p: &mut Panel, _, _: &InputEvent, cx| {
            p.mark = None;
            p.refilter(None, cx);
        });
        let mut p = Panel {
            host,
            env,
            view,
            link,
            search,
            focus: cx.focus_handle(),
            load: Load::Asking,
            list: Vec::new(),
            shown: Vec::new(),
            at: 0,
            mark: None,
            question: None,
            busy: None,
            said: None,
            scroll: UniformListScrollHandle::new(),
            _sub: sub,
            _ask: gpui::Task::ready(()),
        };
        p.refresh(cx);
        p
    }

    fn prod(&self, cx: &App) -> bool {
        self.view.read(cx).link().prod()
            || (self.env.as_deref()).is_some_and(myxterm_sessions::is_prod_env)
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load = Load::Asking;
        let asked = cx.background_spawn(say(
            self.link.clone(),
            myxterm_containers::LIST.to_owned(),
            MAX_ANSWER,
            ANSWER,
            cx.background_executor().clone(),
        ));
        self._ask = cx.spawn(async move |p, cx| {
            let answer = asked.await.map(|out| myxterm_containers::parse(&out));
            let _ = p.update(cx, |p, cx| p.answered(answer, cx));
        });
        cx.notify();
    }

    fn answered(&mut self, answer: Result<Answer, String>, cx: &mut Context<Self>) {
        let keep = self.highlighted().map(|c| c.id.clone());
        self.load = match answer {
            Ok(Answer::Found(mut f)) => {
                self.list = std::mem::take(&mut f.list);
                Load::Answered(f)
            }
            Ok(Answer::NoEngine) => {
                self.list.clear();
                Load::Failed(tr!("This host has neither docker nor podman.").into())
            }
            Ok(Answer::NotUnderstood) => {
                self.list.clear();
                Load::Failed(no_answer())
            }
            // What was listed before may no longer be so.
            Err(e) => {
                self.list.clear();
                Load::Failed(e)
            }
        };
        self.refilter(keep, cx);
    }

    fn refilter(&mut self, keep: Option<myxterm_containers::Id>, cx: &mut Context<Self>) {
        let query = self.search.read(cx).text();
        self.shown = (0..self.list.len())
            .filter(|&i| matches(&self.list[i], &query))
            .collect();
        self.at = keep
            .and_then(|id| self.shown.iter().position(|&i| self.list[i].id == id))
            .unwrap_or(0);
        self.scroll.scroll_to_item(self.at, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn highlighted(&self) -> Option<&Container> {
        self.shown.get(self.at).and_then(|&i| self.list.get(i))
    }

    fn offered(&self) -> &'static [Press] {
        match self.highlighted() {
            Some(c) if self.busy.is_none() => presses(c.state),
            _ => &[],
        }
    }

    fn press(&mut self, press: Press, window: &mut Window, cx: &mut Context<Self>) {
        // A click takes the keyboard to its button: back to the search.
        window.focus(&self.search.focus_handle(cx), cx);
        if press == Press::Refresh {
            self.said = None;
            return self.refresh(cx);
        }
        if press == Press::Stock {
            return cx.emit(PanelEvent::Stock);
        }
        let Some(c) = self
            .highlighted()
            .filter(|_| self.offered().contains(&press))
            .cloned()
        else {
            return;
        };
        let place = |what| Place {
            inside: Inside::Engine(c.engine, c.id.clone()),
            name: c.name.clone(),
            what,
        };
        match press {
            Press::Shell => cx.emit(PanelEvent::Open(place(What::Shell))),
            Press::Logs => cx.emit(PanelEvent::Open(place(What::Logs))),
            Press::Start => self.ask(Act::Start, c, window, cx),
            Press::Restart => self.ask(Act::Restart, c, window, cx),
            Press::Stop => self.ask(Act::Stop, c, window, cx),
            Press::Refresh | Press::Stock => {}
        }
    }

    // ---------------------------------------------------------------- the question

    fn ask(&mut self, act: Act, c: Container, window: &mut Window, cx: &mut Context<Self>) {
        let typed = cx.new(|cx| {
            TextInput::new(&c.name, "", cx)
                .mono()
                .first_line_paste()
                .max_len(200)
        });
        let sub = cx.subscribe(&typed, |_, _, _: &InputEvent, cx| cx.notify());
        let look = cx.background_spawn(say(
            self.link.clone(),
            myxterm_containers::look(c.engine, &c.id),
            MAX_ANSWER,
            ANSWER,
            cx.background_executor().clone(),
        ));
        let task = cx.spawn(async move |p, cx| {
            let answer = look.await.map(|out| myxterm_containers::parse(&out));
            let _ = p.update(cx, |p, cx| p.looked(answer, cx));
        });
        self.said = None;
        let at = if needs_name(act, self.prod(cx)) {
            At::Name
        } else {
            At::Cancel
        };
        self.question = Some(Question {
            act,
            container: c,
            checked: None,
            at,
            shown: cx.background_executor().now(),
            typed,
            _sub: sub,
            _look: task,
        });
        window.focus(&self.focus_handle(cx), cx);
        cx.notify();
    }

    fn looked(&mut self, answer: Result<Answer, String>, cx: &mut Context<Self>) {
        let Some(q) = self.question.as_mut() else {
            return;
        };
        let same = |c: &Container| c.id == q.container.id && c.engine == q.container.engine;
        q.checked = Some(match answer {
            Ok(Answer::Found(f)) => match (f.list.into_iter().find(same), f.troubles.first()) {
                (Some(now), _) if now.name != q.container.name => Err(tr!(
                    "This container is now called \u{201c}{name}\u{201d}. Look at the list again.",
                    name = now.name
                )),
                (Some(now), _) => {
                    q.container = now;
                    Ok(())
                }
                (None, Some((e, t))) => Err(trouble_words(*e, t)),
                (None, None) => {
                    Err(tr!("This container is gone. Look at the list again.").to_string())
                }
            },
            Ok(_) => Err(no_answer()),
            Err(e) => Err(e),
        });
        cx.notify();
    }

    /// Whether the question's action may run now, read fresh: a host that became PROD meanwhile needs the name too.
    fn may_do(&self, cx: &App) -> bool {
        self.question.as_ref().is_some_and(|q| {
            q.checked == Some(Ok(()))
                && (!needs_name(q.act, self.prod(cx))
                    || q.typed.read(cx).text().trim() == q.container.name)
        })
    }

    fn end_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.question = None;
        self.mark = None;
        window.focus(&self.search.focus_handle(cx), cx);
        cx.notify();
    }

    fn answer(&mut self, at: At, window: &mut Window, cx: &mut Context<Self>) {
        let Some(q) = self.question.as_ref() else {
            return;
        };
        // Not by the click or key that was on its way when the question appeared.
        let early =
            (cx.background_executor().now()).saturating_duration_since(q.shown) < TYPE_AHEAD_GRACE;
        match at {
            At::Name => {}
            At::Cancel => self.end_question(window, cx),
            At::Do if !early && self.may_do(cx) => {
                let (act, c) = (q.act, q.container.clone());
                self.busy = Some(match act {
                    Act::Start => tr!("Starting \u{201c}{name}\u{201d}\u{2026}", name = c.name),
                    Act::Stop => tr!("Stopping \u{201c}{name}\u{201d}\u{2026}", name = c.name),
                    Act::Restart => {
                        tr!("Restarting \u{201c}{name}\u{201d}\u{2026}", name = c.name)
                    }
                });
                self.end_question(window, cx);
                cx.emit(PanelEvent::Act(act, c));
            }
            // A click took the keyboard to the button: back to where it was.
            At::Do => {
                window.focus(&self.focus_handle(cx), cx);
                cx.notify();
            }
        }
    }

    fn step(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let prod = self.prod(cx);
        if let Some(q) = self.question.as_mut() {
            let stops: &[At] = if needs_name(q.act, prod) {
                &[At::Name, At::Cancel, At::Do]
            } else {
                &[At::Cancel, At::Do]
            };
            let i = stops.iter().position(|s| *s == q.at).unwrap_or(0);
            q.at = stops[(i + if back { stops.len() - 1 } else { 1 }) % stops.len()];
            window.focus(&self.focus_handle(cx), cx);
        } else {
            // None (the search) is a stop too.
            let stops: Vec<Option<Press>> = std::iter::once(None)
                .chain(self.offered().iter().copied().map(Some))
                .chain([Some(Press::Stock), Some(Press::Refresh)])
                .collect();
            let i = stops.iter().position(|s| *s == self.mark).unwrap_or(0);
            self.mark = stops[(i + if back { stops.len() - 1 } else { 1 }) % stops.len()];
        }
        cx.notify();
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let m = &ev.keystroke.modifiers;
        if m.control || m.alt || m.platform {
            return;
        }
        let asking = self.question.as_ref().map(|q| q.at);
        match (key, asking) {
            ("escape", Some(_)) => self.end_question(window, cx),
            ("escape", None) => cx.emit(PanelEvent::Closed),
            ("tab", _) => self.step(m.shift, window, cx),
            // A held key's repeats press nothing: the Enter that opened the question must not answer it.
            ("enter", _) if ev.is_held => {}
            ("enter", Some(at)) => self.answer(at, window, cx),
            ("left" | "right", Some(At::Cancel | At::Do)) => {
                self.step(key == "left", window, cx);
            }
            ("space", Some(at @ (At::Cancel | At::Do))) if !ev.is_held => {
                self.answer(at, window, cx)
            }
            ("enter", None) => match (self.mark, self.highlighted().map(|c| c.state)) {
                (Some(b), _) => self.press(b, window, cx),
                (None, Some(State::Running)) => self.press(Press::Shell, window, cx),
                // Not running: Enter only goes to "Show logs", and says so; it never starts anything.
                (None, Some(_)) if self.busy.is_none() => {
                    self.mark = Some(Press::Logs);
                    cx.notify();
                }
                _ => {}
            },
            (_, None) => {
                let empty = self.search.read(cx).text().trim().is_empty();
                match moved(key, Some(self.at), self.shown.len(), empty) {
                    Some(at) => {
                        self.at = at;
                        self.mark = None;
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

    /// A start, stop or restart ended while the panel is open.
    fn acted(&mut self, said: (bool, String), cx: &mut Context<Self>) {
        self.busy = None;
        self.said = Some(said);
        self.refresh(cx);
    }

    // ---------------------------------------------------------------- drawing

    /// What there is to say above the list, each with whether it is an error.
    fn notes(&self) -> Vec<(bool, String)> {
        let mut v = Vec::new();
        if let Some(b) = &self.busy {
            v.push((false, b.clone()));
        }
        v.extend(self.said.clone());
        match &self.load {
            Load::Asking => v.push((false, tr!("Asking the host\u{2026}").into())),
            Load::Failed(e) => v.push((true, e.clone())),
            Load::Answered(f) => {
                v.extend((f.troubles.iter()).map(|(e, t)| (true, trouble_words(*e, t))));
                if self.list.is_empty() && !f.engines.is_empty() {
                    v.push((false, tr!("There are no containers.").into()));
                }
                if f.engines.contains(&Engine::Podman)
                    && !self.list.iter().any(|c| c.engine == Engine::Podman)
                {
                    v.push((
                        false,
                        tr!("podman lists only the containers of the account that signed in.")
                            .into(),
                    ));
                }
                if f.more {
                    v.push((
                        false,
                        tr!("There are more containers than this list shows.").into(),
                    ));
                }
            }
        }
        if !self.list.is_empty() && self.shown.is_empty() {
            v.push((false, tr!("Nothing here matches the search.").into()));
        }
        v
    }

    fn rows(&self, range: std::ops::Range<usize>, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let tints = theme::tints();
        let both = matches!(&self.load, Load::Answered(f) if f.engines.len() > 1);
        let cell = |w: f32, text: &str, mono: bool, col: u32| {
            div()
                .w(gpui::relative(w))
                .flex_shrink(1.0)
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(c(col))
                .when(mono, |d| d.font_family(theme::MONO_FONT))
                .child(text.to_string())
        };
        range
            .filter_map(|pos| {
                let ct = self.list.get(*self.shown.get(pos)?)?;
                let on = self.at == pos;
                let col = match ct.state {
                    State::Running => color::OK,
                    State::Paused | State::Restarting => color::WARN,
                    State::Stopped => color::TEXT_TERTIARY,
                };
                let whole = format!(
                    "{}\n{}\n{}\n{}\n{} {}",
                    ct.name,
                    ct.image,
                    ct.status,
                    ct.ports,
                    ct.engine.program(),
                    ct.id.as_str()
                );
                Some(
                    div()
                        .id(("container-row", pos))
                        .debug_selector(move || format!("container-row-{pos}"))
                        // A row takes the width of its text otherwise: a long name pushed the rest out of the panel.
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
                        .tooltip(crate::files_panel::tip(whole, &[]))
                        .on_click(cx.listener(move |p, _, window, cx| {
                            p.at = pos;
                            p.mark = None;
                            window.focus(&p.search.focus_handle(cx), cx);
                            cx.notify();
                        }))
                        .child(
                            // Filled: running. The words of the state are in the row too.
                            div()
                                .size(px(8.0))
                                .flex_none()
                                .rounded_full()
                                .border_1()
                                .border_color(c(col))
                                .when(ct.state == State::Running, |d| d.bg(c(col))),
                        )
                        .child(cell(0.26, &ct.name, true, color::TEXT))
                        .child(cell(0.28, &ct.image, false, color::TEXT_SECONDARY))
                        .child(cell(0.24, &ct.status, false, color::TEXT_SECONDARY))
                        .child(
                            cell(0.22, &ct.ports, false, color::TEXT_SECONDARY)
                                .debug_selector(move || format!("container-ports-{pos}")),
                        )
                        .when(both, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_size(px(size::CAPTION))
                                    .text_color(c(color::TEXT_TERTIARY))
                                    .child(ct.engine.program()),
                            )
                        })
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn list_body(&self, prod: bool, cx: &mut Context<Self>) -> gpui::Div {
        let n = self.shown.len();
        let not_running = self.mark == Some(Press::Logs)
            && self
                .highlighted()
                .is_some_and(|c| c.state != State::Running);
        let button = |p: Press, cx: &mut Context<Self>| {
            let (id, label, kind) = match p {
                Press::Shell => ("containers-shell", tr!("Open a shell"), ButtonKind::Primary),
                Press::Logs => ("containers-logs", show_logs(), ButtonKind::Secondary),
                Press::Start => (
                    "containers-start",
                    tr!(
                        ctx = "button: start a container, asks first",
                        "Start\u{2026}"
                    ),
                    ButtonKind::Secondary,
                ),
                Press::Restart => (
                    "containers-restart",
                    tr!(
                        ctx = "button: restart a container, asks first",
                        "Restart\u{2026}"
                    ),
                    ButtonKind::Secondary,
                ),
                Press::Stop => (
                    "containers-stop",
                    tr!(ctx = "button: stop a container, asks first", "Stop\u{2026}"),
                    ButtonKind::Secondary,
                ),
                Press::Refresh => (
                    "containers-refresh",
                    tr!(ctx = "containers of a host", "Refresh"),
                    ButtonKind::Ghost,
                ),
                Press::Stock => (
                    "containers-stock",
                    tr!("Images and volumes\u{2026}"),
                    ButtonKind::Ghost,
                ),
            };
            Workspace::button_kind(id, "", label, kind)
                .debug_selector(move || id.into())
                .when(self.mark == Some(p), marked)
                .on_click(cx.listener(move |t, _, window, cx| t.press(p, window, cx)))
        };
        let note = |(err, text): (bool, String)| {
            div()
                .px(px(8.0))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(if err {
                    color::WARN
                } else {
                    color::TEXT_SECONDARY
                }))
                .child(text)
        };
        let refresh = button(Press::Refresh, cx);
        let stock = button(Press::Stock, cx);
        let mut buttons = div().flex().flex_wrap().items_center().gap_2();
        for p in self.offered() {
            buttons = buttons.child(button(*p, cx));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .when_some(self.plate(prod), |d, p| d.child(p))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child(tr!("Containers of {host}", host = self.host)),
                    )
                    .child(stock)
                    .child(refresh),
            )
            .child(self.search.clone())
            .children(self.notes().into_iter().map(note))
            .when(n > 0, |d| {
                d.child(crate::page_scroll::tracked_rows(
                    "container-list-bar",
                    div().w_full().min_h_0().flex().flex_col(),
                    &self.scroll,
                    gpui::uniform_list(
                        "container-list",
                        n,
                        cx.processor(|p, range: std::ops::Range<usize>, _, cx| p.rows(range, cx)),
                    )
                    .track_scroll(&self.scroll)
                    .h(px(ROW_H * n.min(VISIBLE_ROWS) as f32))
                    .pr(px(crate::page_scroll::ROOM)),
                ))
            })
            .when(not_running, |d| {
                d.child(note((
                    false,
                    tr!("Not running: \u{21a9} again shows its logs.").into(),
                )))
            })
            .child(
                div()
                    .px(px(8.0))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(buttons)
                    .child(
                        div()
                            .text_size(px(size::CAPTION))
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(tr!(
                                "\u{2191}\u{2193} containers \u{b7} tab buttons \u{b7} esc closes"
                            )),
                    ),
            )
    }

    fn plate(&self, prod: bool) -> Option<gpui::Div> {
        if prod {
            return Some(env_plate("prod", true));
        }
        self.env.as_deref().map(|e| env_plate(e, true))
    }

    fn question_body(&self, q: &Question, prod: bool, cx: &mut Context<Self>) -> gpui::Div {
        let ct = &q.container;
        let name = &ct.name;
        let (title, what, act) = match q.act {
            Act::Start => (
                tr!("Start \u{201c}{name}\u{201d}?", name = name),
                None,
                tr!(
                    button,
                    ctx = "button: {name} is a container",
                    "Start {name}",
                    name = name
                ),
            ),
            Act::Stop => (
                tr!("Stop \u{201c}{name}\u{201d}?", name = name),
                Some(tr!("Programs that use it lose their connection.")),
                tr!(
                    button,
                    ctx = "button: {name} is a container",
                    "Stop {name}",
                    name = name
                ),
            ),
            Act::Restart => (
                tr!("Restart \u{201c}{name}\u{201d}?", name = name),
                Some(tr!("Programs that use it lose their connection.")),
                tr!(
                    button,
                    ctx = "button: {name} is a container",
                    "Restart {name}",
                    name = name
                ),
            ),
        };
        let can = self.may_do(cx);
        let line = |text: String, col: u32| div().text_color(c(col)).child(text);
        let checked = match &q.checked {
            None => Some((color::TEXT_SECONDARY, tr!("Asking the host\u{2026}").into())),
            Some(Err(e)) => Some((color::WARN, e.clone())),
            Some(Ok(())) => None,
        };
        div()
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .when_some(self.plate(prod), |d, p| d.child(p))
                    .child(div().min_w_0().child(title)),
            )
            .child(line(
                tr!(
                    "{engine} container {name} ({id}) on {host}",
                    engine = ct.engine.program(),
                    name = name,
                    id = ct.id.short(),
                    host = self.host
                ),
                color::TEXT,
            ))
            .child(line(
                format!("{} \u{b7} {}", ct.image, ct.status),
                color::TEXT_SECONDARY,
            ))
            .children(what.map(|w| line(w.into(), color::TEXT_SECONDARY)))
            .when(prod, |d| {
                d.child(line(
                    tr!(safety, "This is a PROD host.").into(),
                    color::PROD_TEXT,
                ))
            })
            .children(checked.map(|(col, t)| line(t, col)))
            .when(needs_name(q.act, prod), |d| {
                d.child(line(
                    tr!(
                        safety,
                        "Type the container's name to go on: {name}",
                        name = name
                    ),
                    color::TEXT,
                ))
                .child(q.typed.clone())
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .items_center()
                    .gap_3()
                    .child(
                        Workspace::button(
                            "containers-cancel",
                            "",
                            tr!(button, ctx = "session tree", "Cancel"),
                            false,
                        )
                        .debug_selector(|| "containers-cancel".into())
                        .when(q.at == At::Cancel, marked)
                        .on_click(cx.listener(|p, _, window, cx| p.answer(At::Cancel, window, cx))),
                    )
                    .child(
                        Workspace::button_kind("containers-do", "", act, ButtonKind::Danger)
                            .debug_selector(|| "containers-do".into())
                            .when(prod, |d| d.bg(c(color::PROD)).text_color(c(color::ON_FILL)))
                            .when(!can, |d| d.opacity(0.45))
                            .when(q.at == At::Do, marked)
                            .on_click(cx.listener(|p, ev: &gpui::ClickEvent, window, cx| {
                                // The keyboard answers through `key_down`, which knows a held key.
                                if !ev.is_keyboard() {
                                    p.answer(At::Do, window, cx);
                                }
                            })),
                    ),
            )
    }
}

/// The button that Enter presses: the keyboard ring, inside a button that has no fill of its own (BUG-212).
pub(super) fn marked<E: Styled>(mut button: E) -> E {
    let ring = theme::focus_ring_for(&mut button);
    button.shadow(ring)
}

/// Stop and Restart on a PROD host need the container's name typed (CONTAINERS_R1, question 3).
fn needs_name(act: Act, prod: bool) -> bool {
    prod && act != Act::Start
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prod = self.prod(cx);
        let red = prod && self.question.is_some();
        let body = match &self.question {
            Some(q) => self.question_body(q, prod, cx),
            None => self.list_body(prod, cx),
        };
        let wide = f32::from(window.viewport_size().width);
        div()
            .id("containers")
            .debug_selector(|| "containers".into())
            .track_focus(&self.focus)
            .key_context("Containers")
            .role(gpui::Role::Dialog)
            .aria_label(tr!(ctx = "name of the list", "Containers"))
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down_out(cx.listener(|p, _, window, cx| {
                if p.question.is_some() {
                    p.end_question(window, cx);
                } else {
                    cx.emit(PanelEvent::Closed);
                }
            }))
            .occlude()
            .w(px(WIDTH.min(wide * 0.92)))
            .p(px(8.0))
            .rounded(px(size::R_LG))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(if red { color::PROD } else { color::BORDER }))
            .shadow(theme::elevation(2))
            .text_size(px(size::UI_TEXT))
            .child(body)
    }
}

impl Workspace {
    pub(super) fn containers_link(&self, pane: &Pane) -> Option<Arc<dyn Channels>> {
        #[cfg(test)]
        if let Some(f) = &self.containers_fake {
            return Some(f.clone());
        }
        (pane.link.clone()).map(|l| Arc::new(l) as Arc<dyn Channels>)
    }

    pub(super) fn open_containers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let not_ssh = tr!("Containers can be listed in an SSH tab.");
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_in(window)) else {
            self.banner = Some(not_ssh.to_owned());
            cx.notify();
            return;
        };
        let pane = t.pane();
        let link = self.containers_link(pane);
        let why = tmux_view::unavailable(pane, link.as_deref(), not_ssh, cx);
        let view = pane.view.clone();
        let (Identity::Ssh(target), None, Some(link)) = (view.read(cx).identity(), why, link)
        else {
            self.banner = why.map(str::to_owned);
            cx.notify();
            return;
        };
        // The list is the host's, also when the tab in front is in one of its containers.
        let host = match &target.jump {
            Some(j) => tr!("{target} via {jump}", target = target.label(), jump = j),
            None => target.label(),
        };
        let env = self.pane_env(pane, cx);
        let win = self.strips[self.strip_in(window)].win;
        self.drop_floating_elsewhere(win, cx);
        let panel = cx.new(|cx| Panel::new(host, env, view.clone(), link, cx));
        let sub = self.hub_subscribe(
            &panel,
            cx,
            |ws, panel, ev: &PanelEvent, window, cx| match ev {
                PanelEvent::Closed => {
                    ws.close_containers(window, cx);
                }
                PanelEvent::Open(place) => {
                    if let Some(p) = ws.close_containers(window, cx) {
                        ws.open_container(&p.view, place.clone(), window, cx);
                    }
                }
                PanelEvent::Stock => {
                    if ws.close_containers(window, cx).is_some() {
                        ws.open_stock(window, cx);
                    }
                }
                PanelEvent::Act(act, container) => {
                    ws.act_on_container(panel, *act, container.clone(), cx)
                }
            },
        );
        window.focus(&panel.focus_handle(cx), cx);
        self.containers = Some(OpenList {
            win,
            panel,
            view,
            _sub: sub,
        });
        cx.notify();
    }

    fn close_containers(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<OpenList> {
        let p = self.containers.take()?;
        let had = p.panel.read(cx).focus.contains_focused(window, cx);
        self.list_closed(had, Some(&p.view), window, cx);
        Some(p)
    }

    /// What a tab in the container connects to: the pane's own host, session and connection.
    fn container_target(
        &self,
        view: &Entity<TerminalView>,
        place: Place,
        cx: &App,
    ) -> Option<(
        SshTarget,
        Option<String>,
        Option<myxterm_sshterm::SharedConnection>,
    )> {
        // By identity: tabs may have moved or closed meanwhile.
        let pane = self.tabs.iter().find_map(|t| match t {
            Tab::Terminal(t) => t.panes.iter().find(|q| &q.view == view),
            _ => None,
        })?;
        let Identity::Ssh(target) = pane.view.read(cx).identity() else {
            return None;
        };
        let mut target = target.clone();
        target.container = Some(Box::new(place));
        target.options.remote_command = None;
        let shared = pane.link.as_ref().and_then(|l| l.shared());
        Some((target, pane.session.clone(), shared))
    }

    /// A new tab in the container, on the connection of the pane showing `view`.
    pub(super) fn open_container(
        &mut self,
        view: &Entity<TerminalView>,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((target, session, shared)) = self.container_target(view, place, cx) else {
            return;
        };
        self.open_ssh_with(target, session, shared, window, cx);
    }

    /// Runs what the question was answered for. It goes on when the panel closes; the result is then in the banner.
    fn act_on_container(
        &mut self,
        panel: &Entity<Panel>,
        act: Act,
        container: Container,
        cx: &mut Context<Self>,
    ) {
        let (link, host) = {
            let p = panel.read(cx);
            (p.link.clone(), p.host.clone())
        };
        let ran = cx.background_spawn(say(
            link,
            myxterm_containers::act(act, container.engine, &container.id),
            MAX_ANSWER,
            ACT,
            cx.background_executor().clone(),
        ));
        let panel = panel.downgrade();
        cx.spawn(async move |ws, cx| {
            let done = ran.await.map(|out| myxterm_containers::parse_act(&out));
            let _ = ws.update(cx, |ws, cx| {
                let said = act_words(act, &container, &host, done);
                let open = (ws.containers.as_ref())
                    .map(|p| p.panel.clone())
                    .filter(|p| Some(p.entity_id()) == panel.upgrade().map(|p| p.entity_id()));
                match open {
                    Some(p) => p.update(cx, |p, cx| p.acted(said, cx)),
                    None => ws.banner = Some(said.1),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn containers_box(
        &self,
        win: strips::WinId,
        window: &Window,
    ) -> Option<impl IntoElement + use<>> {
        let p = self.containers.as_ref().filter(|p| p.win == win)?;
        let wide = f32::from(window.viewport_size().width);
        let x = (wide - WIDTH.min(wide * 0.92)) / 2.0;
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(gpui::point(px(x), px(96.0)))
                    .snap_to_window_with_margin(px(8.0))
                    .child(p.panel.clone()),
            )
            .with_priority(2),
        )
    }
}

/// How a start, stop or restart ended, naming container and host; true: it failed, or nobody knows.
fn act_words(
    act: Act,
    container: &Container,
    host: &str,
    done: Result<Done, String>,
) -> (bool, String) {
    let name = &container.name;
    let why = match done {
        Ok(Done::Ok) => {
            let text = match act {
                Act::Start => tr!(
                    "\u{201c}{name}\u{201d} on {host} was started.",
                    name = name,
                    host = host
                ),
                Act::Stop => tr!(
                    "\u{201c}{name}\u{201d} on {host} was stopped.",
                    name = name,
                    host = host
                ),
                Act::Restart => {
                    tr!(
                        "\u{201c}{name}\u{201d} on {host} was restarted.",
                        name = name,
                        host = host
                    )
                }
            };
            return (false, text);
        }
        Ok(Done::Not(t)) => trouble_words(container.engine, &t),
        Ok(Done::NotUnderstood) => no_answer(),
        Err(e) => e,
    };
    let text = match act {
        Act::Start => tr!(
            "Starting \u{201c}{name}\u{201d} on {host} didn't work. {why}",
            name = name,
            host = host,
            why = why
        ),
        Act::Stop => tr!(
            "Stopping \u{201c}{name}\u{201d} on {host} didn't work. {why}",
            name = name,
            host = host,
            why = why
        ),
        Act::Restart => tr!(
            "Restarting \u{201c}{name}\u{201d} on {host} didn't work. {why}",
            name = name,
            host = host,
            why = why
        ),
    };
    (true, text)
}

#[cfg(test)]
#[path = "containers_view_tests.rs"]
mod tests;
