//! "Hyper-V virtual machines…" (VIRT-001): the Hyper-V machines of the host in front, asked over the tab's own
//! connection; one can be started, shut down or turned off after a question. What is sent and how the answer is read is
//! `crates/virt`'s (`hyperv`); this is the panel, built like the one for containers (`containers_view.rs`).
//!
//! The list belongs to the tab it was opened from: no entry is saved, so none can come to point at another host, and PROD
//! is that session's. The host is asked when the panel opens, on Refresh and after a start, shut down or turn off, never by
//! a timer. An act runs on when the panel closes; its result is then said in the banner. An act whose answer is lost is
//! never repeated: nobody knows whether it was carried out.

use super::containers_view::{marked, say};
use super::*;
use crate::auth_card::TYPE_AHEAD_GRACE;
use crate::list_picker::{VISIBLE_ROWS, moved};
use crate::text_input::{InputEvent, TextInput};
use gpui::{EventEmitter, ScrollStrategy, UniformListScrollHandle};
use myxterm_files::Channels;
use myxterm_virt::hyperv::{self, Act, Guid, MAX_ANSWER, Machine, Machines, State, Trouble};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// PowerShell itself takes seconds to come up.
const ANSWER: Duration = Duration::from_secs(45);
/// A system that is asked to shut down may install updates first.
const ACT: Duration = Duration::from_secs(10 * 60);
const WIDTH: f32 = 680.0;
const ROW_H: f32 = 30.0;

pub(super) struct OpenList {
    /// The window it is drawn in.
    pub(super) win: strips::WinId,
    pub(super) panel: Entity<Panel>,
    /// The pane it was opened from.
    view: Entity<TerminalView>,
    _sub: Subscription,
}

pub(super) enum PanelEvent {
    Closed,
    Act(Act, Machine),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Press {
    Do(Act),
    Copy,
    Refresh,
}

/// What can be done with a machine in this state, in order.
fn acts(state: State) -> &'static [Press] {
    const START: Press = Press::Do(Act::Start);
    const DOWN: Press = Press::Do(Act::Shutdown);
    const OFF: Press = Press::Do(Act::TurnOff);
    match state {
        State::Running | State::Critical { running: true } => &[DOWN, OFF],
        State::Off | State::Saved | State::Critical { running: false } => &[START],
        State::Paused => &[OFF],
        // It is on its way: whatever is done now would hit another state than the one shown.
        State::Changing | State::Other(_) => &[],
    }
}

enum Load {
    Asking,
    Answered,
    Failed(String),
}

/// Where the keyboard is in a question.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum At {
    Name,
    Cancel,
    Do,
}

struct Question {
    act: Act,
    machine: Machine,
    /// Another machine of the host has the same name.
    double: bool,
    at: At,
    shown: Instant,
    typed: Entity<TextInput>,
    _sub: Subscription,
}

impl Question {
    /// What tells this machine from every other of the host, for a PROD host.
    fn to_type(&self) -> String {
        match self.double {
            true => self.machine.id.short(),
            false => self.machine.name.trim().to_string(),
        }
    }
}

pub(super) struct Panel {
    /// "ops@hv-1 via bastion", the identity strip's own text.
    host: String,
    env: Option<String>,
    /// Whose PROD state counts, as it is when it is asked for.
    view: Entity<TerminalView>,
    link: Arc<dyn Channels>,
    search: Entity<TextInput>,
    focus: FocusHandle,
    load: Load,
    all: Machines,
    /// Indexes into `all.list` that match the search.
    shown: Vec<usize>,
    at: usize,
    /// The button Tab went to.
    mark: Option<Press>,
    question: Option<Question>,
    /// An act that runs: nothing else is offered meanwhile.
    busy: Option<String>,
    /// How the last one ended (true: it failed, or nobody knows).
    said: Option<(bool, String)>,
    scroll: UniformListScrollHandle,
    _sub: Subscription,
    _ask: gpui::Task<()>,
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

fn trouble_words(t: &Trouble) -> String {
    match t {
        Trouble::NotUnderstood => {
            tr!("This host didn't answer as Windows PowerShell does.").to_string()
        }
        Trouble::NoHyperV => {
            tr!("This Windows has no Hyper-V, or its PowerShell module isn't installed.")
                .to_string()
        }
        Trouble::NotAllowed => tr!(
            "This account may not manage Hyper-V. An administrator can add it to the group \u{201c}Hyper-V Administrators\u{201d} on the host; it counts from the next sign-in."
        )
        .to_string(),
        Trouble::NotTheSame => tr!(
            "This machine is gone or has another name now. Nothing was done. Look at the list again."
        )
        .to_string(),
        Trouble::OtherState => tr!(
            "This machine isn't in the state any more that the list showed. Nothing was done. Look at the list again."
        )
        .to_string(),
        Trouble::CantBeAsked => tr!(
            "Hyper-V had a question first, so nothing was done: the system in the machine can't be asked to shut down, or somebody is working in it."
        ).into(),
        Trouble::Failed(said) if said.is_empty() => {
            tr!("Hyper-V failed without a message.").to_string()
        }
        Trouble::Failed(said) => said.clone(),
    }
}

fn state_word(s: State) -> String {
    match s {
        State::Running => tr!(ctx = "a virtual machine", "running").into(),
        State::Off => tr!(ctx = "a virtual machine", "off").into(),
        State::Saved => tr!(ctx = "a virtual machine", "saved").into(),
        State::Paused => tr!(ctx = "a virtual machine", "paused").into(),
        State::Changing => tr!(ctx = "a virtual machine", "changing").into(),
        State::Critical { .. } => tr!(ctx = "a virtual machine", "in trouble").into(),
        State::Other(_) => tr!(ctx = "a virtual machine", "unknown").into(),
    }
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / f64::from(1 << 30))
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
            all: Machines::default(),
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
            hyperv::list(),
            MAX_ANSWER,
            ANSWER,
            cx.background_executor().clone(),
        ));
        self._ask = cx.spawn(async move |p, cx| {
            let answer =
                (asked.await).and_then(|out| hyperv::parse(&out).map_err(|t| trouble_words(&t)));
            let _ = p.update(cx, |p, cx| {
                let keep = p.highlighted().map(|m| m.id);
                // Without an answer, what was listed before may no longer be so.
                (p.all, p.load) = match answer {
                    Ok(all) => (all, Load::Answered),
                    Err(e) => (Machines::default(), Load::Failed(e)),
                };
                p.refilter(keep, cx);
            });
        });
        cx.notify();
    }

    fn refilter(&mut self, keep: Option<Guid>, cx: &mut Context<Self>) {
        let query = self.search.read(cx).text().to_lowercase();
        self.shown = (self.all.list.iter().enumerate())
            .filter(|(_, m)| {
                let mut hay = format!("{} {} {}", m.name, m.id, state_word(m.state));
                for a in &m.addresses {
                    hay.push_str(&format!(" {}", a.ip));
                }
                let hay = hay.to_lowercase();
                query.split_whitespace().all(|w| hay.contains(w))
            })
            .map(|(i, _)| i)
            .collect();
        self.at = keep
            .and_then(|id| (self.shown.iter()).position(|&i| self.all.list[i].id == id))
            .unwrap_or(0);
        self.scroll.scroll_to_item(self.at, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn highlighted(&self) -> Option<&Machine> {
        (self.shown.get(self.at)).and_then(|&i| self.all.list.get(i))
    }

    fn offered(&self) -> Vec<Press> {
        // While the host is asked again the list is the old one.
        let still = self.busy.is_none() && matches!(self.load, Load::Answered);
        let Some(m) = self.highlighted().filter(|_| still) else {
            return Vec::new();
        };
        let copy = (!m.addresses.is_empty()).then_some(Press::Copy);
        acts(m.state).iter().copied().chain(copy).collect()
    }

    fn press(&mut self, press: Press, window: &mut Window, cx: &mut Context<Self>) {
        // A click takes the keyboard to its button: back to the search.
        window.focus(&self.search.focus_handle(cx), cx);
        if press == Press::Refresh {
            self.said = None;
            return self.refresh(cx);
        }
        let Some(m) = (self.highlighted())
            .filter(|_| self.offered().contains(&press))
            .cloned()
        else {
            return;
        };
        match press {
            Press::Do(act) => self.ask(act, m, window, cx),
            Press::Copy => {
                if let Some(a) = m.addresses.first() {
                    let ip = a.ip.to_string();
                    self.said = Some((false, tr!("Copied: {text}", text = ip)));
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(ip));
                    cx.notify();
                }
            }
            Press::Refresh => {}
        }
    }

    fn ask(&mut self, act: Act, machine: Machine, window: &mut Window, cx: &mut Context<Self>) {
        let double = self.all.is_double(&machine);
        let hint = match double {
            true => machine.id.short(),
            false => machine.name.clone(),
        };
        let typed = cx.new(|cx| {
            TextInput::new(&hint, "", cx)
                .mono()
                .first_line_paste()
                .max_len(400)
        });
        let sub = cx.subscribe(&typed, |_, _, _: &InputEvent, cx| cx.notify());
        self.said = None;
        self.question = Some(Question {
            act,
            machine,
            double,
            at: if self.prod(cx) { At::Name } else { At::Cancel },
            shown: cx.background_executor().now(),
            typed,
            _sub: sub,
        });
        window.focus(&self.focus_handle(cx), cx);
        cx.notify();
    }

    /// Whether the question's act may run now, read fresh: a host that became PROD meanwhile needs the name too.
    fn may_do(&self, cx: &App) -> bool {
        (self.question.as_ref())
            .is_some_and(|q| !self.prod(cx) || q.typed.read(cx).text().trim() == q.to_type())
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
                let (act, m) = (q.act, q.machine.clone());
                self.busy = Some(match act {
                    Act::Start => tr!(
                        ctx = "a virtual machine",
                        "Starting \u{201c}{name}\u{201d}\u{2026}",
                        name = m.name
                    ),
                    Act::Shutdown => tr!(
                        "Shutting down \u{201c}{name}\u{201d}\u{2026} This can take minutes.",
                        name = m.name
                    ),
                    Act::TurnOff => {
                        tr!("Turning off \u{201c}{name}\u{201d}\u{2026}", name = m.name)
                    }
                });
                self.end_question(window, cx);
                cx.emit(PanelEvent::Act(act, m));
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
            let stops: &[At] = match prod {
                true => &[At::Name, At::Cancel, At::Do],
                false => &[At::Cancel, At::Do],
            };
            let i = stops.iter().position(|s| *s == q.at).unwrap_or(0);
            q.at = stops[(i + if back { stops.len() - 1 } else { 1 }) % stops.len()];
            window.focus(&self.focus_handle(cx), cx);
        } else {
            // None (the search) is a stop too.
            let stops: Vec<Option<Press>> = std::iter::once(None)
                .chain(self.offered().into_iter().map(Some))
                .chain([Some(Press::Refresh)])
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
            // Without a button Enter does nothing: every button here but one changes a machine.
            ("enter", None) => {
                if let Some(b) = self.mark {
                    self.press(b, window, cx);
                }
            }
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

    /// An act ended while the panel is open.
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
            Load::Answered if self.all.list.is_empty() => v.push((
                false,
                tr!("Hyper-V shows this account no virtual machines on this host.").into(),
            )),
            Load::Answered if self.all.more => v.push((
                false,
                tr!("There are more virtual machines than this list shows.").into(),
            )),
            Load::Answered => {}
        }
        if !self.all.list.is_empty() && self.shown.is_empty() {
            v.push((false, tr!("Nothing here matches the search.").into()));
        }
        v
    }

    fn rows(&self, range: std::ops::Range<usize>, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let tints = theme::tints();
        let cell = |w: f32, text: String, mono: bool, col: u32| {
            div()
                .w(gpui::relative(w))
                .flex_shrink(1.0)
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(c(col))
                .when(mono, |d| d.font_family(theme::MONO_FONT))
                .child(text)
        };
        range
            .filter_map(|pos| {
                let m = self.all.list.get(*self.shown.get(pos)?)?;
                let on = self.at == pos;
                let col = match m.state {
                    State::Running => color::OK,
                    State::Off | State::Saved => color::TEXT_TERTIARY,
                    _ => color::WARN,
                };
                let runs = m.memory > 0;
                let size = match runs {
                    true => format!("{} vCPU \u{b7} {}", m.processors, gib(m.memory)),
                    false => format!("{} vCPU", m.processors),
                };
                let ips: Vec<String> = m.addresses.iter().map(|a| a.ip.to_string()).collect();
                let name = match self.all.is_double(m) {
                    true => format!("{} ({})", m.name, m.id.short()),
                    false => m.name.clone(),
                };
                let whole = format!(
                    "{}\n{}\n{}\n{size}\n{}",
                    m.name,
                    m.id,
                    state_word(m.state),
                    ips.join("\n")
                );
                Some(
                    div()
                        .id(("hyperv-row", pos))
                        .debug_selector(move || format!("hyperv-row-{pos}"))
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
                            // Filled: running. The word of the state is in the row too.
                            div()
                                .size(px(8.0))
                                .flex_none()
                                .rounded_full()
                                .border_1()
                                .border_color(c(col))
                                .when(m.state == State::Running, |d| d.bg(c(col))),
                        )
                        .child(cell(0.36, name, true, color::TEXT))
                        .child(cell(
                            0.14,
                            state_word(m.state),
                            false,
                            color::TEXT_SECONDARY,
                        ))
                        .child(cell(0.24, size, false, color::TEXT_SECONDARY))
                        .child(
                            cell(0.26, ips.join(", "), true, color::TEXT_SECONDARY)
                                .debug_selector(move || format!("hyperv-address-{pos}")),
                        )
                        .into_any_element(),
                )
            })
            .collect()
    }

    fn list_body(&self, prod: bool, cx: &mut Context<Self>) -> gpui::Div {
        let n = self.shown.len();
        let button = |p: Press, cx: &mut Context<Self>| {
            let (id, label, kind) = match p {
                Press::Do(Act::Start) => (
                    "hyperv-start",
                    tr!(
                        ctx = "button: a virtual machine, asks first",
                        "Start\u{2026}"
                    ),
                    ButtonKind::Secondary,
                ),
                Press::Do(Act::Shutdown) => (
                    "hyperv-shutdown",
                    tr!(
                        ctx = "button: a virtual machine, asks first",
                        "Shut down\u{2026}"
                    ),
                    ButtonKind::Secondary,
                ),
                Press::Do(Act::TurnOff) => (
                    "hyperv-off",
                    tr!(
                        ctx = "button: cut the power of a virtual machine, asks first",
                        "Turn off\u{2026}"
                    ),
                    ButtonKind::Secondary,
                ),
                Press::Copy => ("hyperv-copy", tr!("Copy address"), ButtonKind::Secondary),
                Press::Refresh => (
                    "hyperv-refresh",
                    tr!(ctx = "virtual machines of a host", "Refresh"),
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
        let mut buttons = div().flex().flex_wrap().items_center().gap_2();
        for p in self.offered() {
            buttons = buttons.child(button(p, cx));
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
                            .child(tr!("Virtual machines of {host}", host = self.host)),
                    )
                    .child(refresh),
            )
            .child(self.search.clone())
            .children(self.notes().into_iter().map(note))
            .when(n > 0, |d| {
                d.child(crate::page_scroll::tracked_rows(
                    "hyperv-list-bar",
                    div().w_full().min_h_0().flex().flex_col(),
                    &self.scroll,
                    gpui::uniform_list(
                        "hyperv-list",
                        n,
                        cx.processor(|p, range: std::ops::Range<usize>, _, cx| p.rows(range, cx)),
                    )
                    .track_scroll(&self.scroll)
                    .h(px(ROW_H * n.min(VISIBLE_ROWS) as f32))
                    .pr(px(crate::page_scroll::ROOM)),
                ))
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
                                "\u{2191}\u{2193} machines \u{b7} tab buttons \u{b7} esc closes"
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
        let m = &q.machine;
        let name = &m.name;
        let (title, what, act) = match q.act {
            Act::Start => (
                tr!(
                    ctx = "a virtual machine",
                    "Start \u{201c}{name}\u{201d}?",
                    name = name
                ),
                None,
                tr!(
                    button,
                    ctx = "button: a virtual machine",
                    "Start {name}",
                    name = name
                ),
            ),
            Act::Shutdown => (
                tr!("Shut down \u{201c}{name}\u{201d}?", name = name),
                Some(tr!(
                    "The system in the machine is asked to shut down. If it refuses or can't be asked, nothing happens and you are told."
                )),
                tr!(
                    button,
                    ctx = "button: a virtual machine",
                    "Shut down {name}",
                    name = name
                ),
            ),
            Act::TurnOff => (
                tr!("Turn off \u{201c}{name}\u{201d}?", name = name),
                Some(tr!(
                    safety,
                    "This is like pulling the plug: unsaved work in the machine is lost, and its files may be damaged."
                )),
                tr!(
                    button,
                    ctx = "button: a virtual machine",
                    "Turn off {name}",
                    name = name
                ),
            ),
        };
        let can = self.may_do(cx);
        let line = |text: String, col: u32| div().text_color(c(col)).child(text);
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
                    "Virtual machine {name} ({id}) on {host}",
                    name = name,
                    id = m.id.short(),
                    host = self.host
                ),
                color::TEXT,
            ))
            .children(what.map(|w| line(w.into(), color::TEXT_SECONDARY)))
            .child(line(
                tr!("The host is sent: {cmdlet}", cmdlet = q.act.cmdlet()),
                color::TEXT_SECONDARY,
            ))
            .when(q.double, |d| {
                d.child(line(
                    tr!(safety, "This host has more than one machine of this name.").into(),
                    color::WARN,
                ))
            })
            .when(prod, |d| {
                let ask = match q.double {
                    true => tr!(
                        safety,
                        "Type the start of the machine's ID to go on: {id}",
                        id = q.to_type()
                    ),
                    false => tr!(
                        safety,
                        "Type the machine's name to go on: {name}",
                        name = name
                    ),
                };
                d.child(line(
                    tr!(safety, "This is a PROD host.").into(),
                    color::PROD_TEXT,
                ))
                .child(line(ask, color::TEXT))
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
                            "hyperv-cancel",
                            "",
                            tr!(button, ctx = "session tree", "Cancel"),
                            false,
                        )
                        .debug_selector(|| "hyperv-cancel".into())
                        .when(q.at == At::Cancel, marked)
                        .on_click(cx.listener(|p, _, window, cx| p.answer(At::Cancel, window, cx))),
                    )
                    .child(
                        Workspace::button_kind("hyperv-do", "", act, ButtonKind::Danger)
                            .debug_selector(|| "hyperv-do".into())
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
            .id("hyperv")
            .debug_selector(|| "hyperv".into())
            .track_focus(&self.focus)
            .key_context("HyperV")
            .role(gpui::Role::Dialog)
            .aria_label(tr!(ctx = "name of the list", "Virtual machines"))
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
    pub(super) fn open_hyperv(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let not_ssh = tr!("The virtual machines of a Windows host can be listed in an SSH tab.");
        let Some(Tab::Terminal(t)) = self.tabs.get(self.active_in(window)) else {
            self.banner = Some(not_ssh.to_owned());
            cx.notify();
            return;
        };
        let pane = t.pane();
        let link = self.containers_link(pane);
        let why = tmux_view::not_now(pane, link.as_deref(), not_ssh, cx).or_else(|| {
            // Other systems and network devices are never sent this.
            let software = link.as_ref()?.server_software().unwrap_or_default();
            (!software
                .to_ascii_lowercase()
                .contains("openssh_for_windows"))
            .then_some(tr!(
                "Not supported: this host doesn't run OpenSSH for Windows. Nothing was sent."
            ))
        });
        let view = pane.view.clone();
        let (Identity::Ssh(target), None, Some(link)) = (view.read(cx).identity(), why, link)
        else {
            self.banner = why.map(str::to_owned);
            cx.notify();
            return;
        };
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
                    if let Some(p) = ws.hyperv.take() {
                        window.focus(&p.view.focus_handle(cx), cx);
                        cx.notify();
                    }
                }
                PanelEvent::Act(act, m) => ws.act_on_machine(panel, *act, m.clone(), cx),
            },
        );
        window.focus(&panel.focus_handle(cx), cx);
        self.hyperv = Some(OpenList {
            win,
            panel,
            view,
            _sub: sub,
        });
        cx.notify();
    }

    /// Runs what the question was answered for, once. It goes on when the panel closes; the result is then in the banner.
    fn act_on_machine(
        &mut self,
        panel: &Entity<Panel>,
        act: Act,
        m: Machine,
        cx: &mut Context<Self>,
    ) {
        let (link, host) = {
            let p = panel.read(cx);
            (p.link.clone(), p.host.clone())
        };
        let ran = cx.background_spawn(say(
            link,
            hyperv::act(act, &m),
            MAX_ANSWER,
            ACT,
            cx.background_executor().clone(),
        ));
        let panel = panel.downgrade();
        cx.spawn(async move |ws, cx| {
            let done = ran.await.map(|out| hyperv::parse_act(&out));
            let _ = ws.update(cx, |ws, cx| {
                let said = act_words(act, &m, &host, done);
                let open = (ws.hyperv.as_ref())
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

    pub(super) fn hyperv_box(
        &self,
        win: strips::WinId,
        window: &Window,
    ) -> Option<impl IntoElement + use<>> {
        let p = self.hyperv.as_ref().filter(|p| p.win == win)?;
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

/// How an act ended, naming machine and host; true: it failed, or nobody knows.
fn act_words(
    act: Act,
    m: &Machine,
    host: &str,
    done: Result<Result<(), Trouble>, String>,
) -> (bool, String) {
    let name = &m.name;
    let why = match done {
        Ok(Ok(())) => {
            let text = match act {
                Act::Start => tr!(
                    "\u{201c}{name}\u{201d} on {host} was started.",
                    name = name,
                    host = host
                ),
                Act::Shutdown => tr!(
                    "\u{201c}{name}\u{201d} on {host} was shut down.",
                    name = name,
                    host = host
                ),
                Act::TurnOff => tr!(
                    "\u{201c}{name}\u{201d} on {host} was turned off.",
                    name = name,
                    host = host
                ),
            };
            return (false, text);
        }
        // No answer, or half of one: the channel was cut while the host was at it.
        Err(_) | Ok(Err(Trouble::NotUnderstood)) => {
            let e = match done {
                Err(e) => e,
                _ => trouble_words(&Trouble::NotUnderstood),
            };
            return (
                true,
                tr!(
                    safety,
                    "The answer about \u{201c}{name}\u{201d} on {host} was lost ({why}), so nobody knows whether it was done. MyXterm doesn't try again. Look at the list.",
                    name = name,
                    host = host,
                    why = e.trim_end_matches('.')
                ),
            );
        }
        Ok(Err(t)) => trouble_words(&t),
    };
    let text = match act {
        Act::Start => tr!(
            "Starting \u{201c}{name}\u{201d} on {host} didn't work. {why}",
            name = name,
            host = host,
            why = why
        ),
        Act::Shutdown => tr!(
            "Shutting down \u{201c}{name}\u{201d} on {host} didn't work. {why}",
            name = name,
            host = host,
            why = why
        ),
        Act::TurnOff => tr!(
            "Turning off \u{201c}{name}\u{201d} on {host} didn't work. {why}",
            name = name,
            host = host,
            why = why
        ),
    };
    (true, text)
}

#[cfg(test)]
#[path = "hyperv_view_tests.rs"]
mod tests;
