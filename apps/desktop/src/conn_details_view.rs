//! "Connection details" (SSH-002): the hops and steps of a tab's last attempts, as rows of text with a thin bar for the
//! time beside each, and Copy for a ticket. It floats over the window of the pane it was opened for, takes the keyboard
//! only because the user asked for it, and gives it back; the terminal under it keeps its size.
//!
//! Every row and control is a real focus stop with its whole text as its name, so the arrow keys, Tab and a screen
//! reader all reach the same things.

use super::*;
use crate::conn_details::{self as words, Line};
use crate::page_scroll::PageScroll;
use gpui::{EventEmitter, WeakEntity};
use myxterm_ssh::timeline::Attempt;

const WIDTH: f32 = 720.0;
const LIST_H: f32 = 380.0;
/// The bar of an attempt's longest step.
const BAR_W: f32 = 90.0;

pub(super) struct OpenDetails {
    /// The window it is drawn in.
    pub(super) win: strips::WinId,
    pub(super) panel: Entity<Panel>,
    view: WeakEntity<TerminalView>,
    _sub: Subscription,
}

pub(super) struct Closed;

/// What the panel knows about the pane's connection.
#[derive(Clone, PartialEq)]
enum What {
    /// The built-in engine's record, newest attempt first.
    Attempts(Vec<Attempt>),
    /// The system's ssh: how it ended, if it did.
    System(Option<String>),
}

pub(super) struct Panel {
    host: String,
    env: Option<String>,
    prod: bool,
    what: What,
    /// What the server did with the forwarded SSH agent (SSH-017).
    agent: Vec<String>,
    /// The attempts whose steps are shown, by the time they began.
    open: Vec<std::time::SystemTime>,
    /// Host and user names go into the copied text. Off every time the panel opens.
    names: bool,
    copied: bool,
    scroll: PageScroll,
    rows: Vec<FocusHandle>,
    /// The check box, Copy, Close.
    controls: [FocusHandle; 3],
    focus: FocusHandle,
    _subs: [Subscription; 2],
}

impl EventEmitter<Closed> for Panel {}

impl Focusable for Panel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.rows.first().unwrap_or(&self.focus).clone()
    }
}

fn known(view: &TerminalView) -> What {
    let attempts = view.attempts();
    if attempts.is_empty() && !view.steps_known() {
        What::System(
            (view.exited())
                .then(|| view.link().reason().map(str::to_owned))
                .flatten(),
        )
    } else {
        What::Attempts(attempts)
    }
}

impl Panel {
    fn new(
        host: String,
        env: Option<String>,
        view: &Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) -> Panel {
        let v = view.read(cx);
        let what = known(v);
        let prod = v.link().prod();
        let agent = v.agent_uses();
        let subs = [
            // The pane repaints when a step's news arrives; nothing here runs by itself.
            cx.observe(view, |p, view, cx| {
                let v = view.read(cx);
                let now = (known(v), v.link().prod());
                let agent = v.agent_uses();
                // A busy terminal draws often; the record rarely changes.
                if now != (p.what.clone(), p.prod) || agent != p.agent {
                    (p.what, p.prod) = now;
                    p.agent = agent;
                    p.fit_rows(cx);
                    cx.notify();
                }
            }),
            cx.observe_release(view, |_, _, cx| cx.emit(Closed)),
        ];
        let open = match &what {
            What::Attempts(a) => a.first().map(|a| a.at).into_iter().collect(),
            What::System(_) => Vec::new(),
        };
        let mut p = Panel {
            host,
            env,
            prod,
            what,
            agent,
            open,
            names: false,
            copied: false,
            scroll: PageScroll::new(),
            rows: Vec::new(),
            controls: std::array::from_fn(|_| cx.focus_handle()),
            focus: cx.focus_handle(),
            _subs: subs,
        };
        p.fit_rows(cx);
        p
    }

    pub(super) fn lines(&self) -> Vec<Line> {
        let mut lines = self.steps();
        lines.extend(self.agent.iter().cloned().map(Line::Note));
        lines
    }

    fn steps(&self) -> Vec<Line> {
        match &self.what {
            What::Attempts(a) => words::lines(a, |i| self.open.contains(&a[i].at)),
            What::System(ended) => {
                let mut v = vec![Line::Note(
                    tr!("This tab uses the system's ssh. MyXterm sees only what ssh prints in the terminal, not its steps or their times.").into(),
                )];
                if let Some(e) = ended {
                    v.push(Line::Note(tr!("It ended: {reason}", reason = e)));
                }
                v
            }
        }
    }

    fn fit_rows(&mut self, cx: &mut Context<Self>) {
        let n = self.lines().len();
        self.rows.resize_with(n, || cx.focus_handle());
    }

    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        let What::Attempts(a) = &self.what else {
            return;
        };
        let Some(at) = a.get(index).map(|a| a.at) else {
            return;
        };
        if self.open.contains(&at) {
            self.open.retain(|t| *t != at);
        } else {
            self.open.push(at);
        }
        self.fit_rows(cx);
        cx.notify();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let text = match &self.what {
            What::Attempts(a) => words::ticket(a, self.names),
            What::System(ended) => words::system_ticket(ended.as_deref()),
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.copied = true;
        cx.notify();
    }

    /// The stops of Tab: the row the keyboard was on (the first one, coming from a control), then the controls.
    fn tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let skip = usize::from(matches!(self.what, What::System(_)));
        let mut stops: Vec<&FocusHandle> = self.controls[skip..].iter().collect();
        let row = self.rows.iter().find(|r| r.is_focused(window));
        stops.insert(0, row.or(self.rows.first()).unwrap_or(&self.focus));
        let at = stops.iter().position(|h| h.is_focused(window)).unwrap_or(0);
        let next = (at + if back { stops.len() - 1 } else { 1 }) % stops.len();
        window.focus(stops[next], cx);
        cx.notify();
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        if m.control || m.alt || m.platform {
            return;
        }
        let row = self.rows.iter().position(|r| r.is_focused(window));
        match ev.keystroke.key.as_str() {
            "escape" => cx.emit(Closed),
            "tab" => self.tab(m.shift, window, cx),
            key => {
                let Some(to) = crate::list_picker::moved(key, row, self.rows.len(), true) else {
                    return;
                };
                // From a control the arrows go to the list's first row, not past it.
                let to = if row.is_none() { 0 } else { to };
                window.focus(&self.rows[to], cx);
                self.scroll.handle.scroll_to_item(to);
                cx.notify();
            }
        }
        cx.stop_propagation();
    }

    fn row(&self, i: usize, line: &Line, cx: &mut Context<Self>) -> gpui::AnyElement {
        let base = focusable_flat(div().id(("conn-row", i)))
            .debug_selector(move || format!("conn-row-{i}"))
            .track_focus(&self.rows[i])
            .aria_label(line.spoken())
            .w_full()
            .flex_none()
            .min_h(px(24.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(size::R_SM));
        let text = |t: &str, col: u32| div().min_w_0().text_color(c(col)).child(t.to_string());
        let state_col = |failed: bool| {
            if failed {
                color::ERROR
            } else {
                color::TEXT_SECONDARY
            }
        };
        match line {
            Line::Attempt {
                index,
                time,
                text: what,
                open,
                failed,
            } => {
                let index = *index;
                base.role(gpui::Role::Button)
                    .aria_expanded(*open)
                    .cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .on_click(cx.listener(move |p, _, _, cx| p.toggle(index, cx)))
                    .child(icon(
                        if *open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        12.0,
                        color::TEXT_TERTIARY,
                    ))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child(time.clone()),
                    )
                    .child(text(what, state_col(*failed)).flex_1())
                    .into_any_element()
            }
            Line::Hop(t) => base
                .role(gpui::Role::ListItem)
                .pl(px(28.0))
                .child(text(t, color::TEXT).font_weight(FontWeight::MEDIUM))
                .into_any_element(),
            Line::Note(t) => base
                .role(gpui::Role::ListItem)
                .when(matches!(self.what, What::Attempts(_)), |d| d.pl(px(44.0)))
                .child(text(t, color::TEXT_SECONDARY))
                .into_any_element(),
            Line::Step {
                name,
                share,
                time,
                state,
                failed,
            } => base
                .role(gpui::Role::ListItem)
                .pl(px(44.0))
                .child(text(name, color::TEXT).w(gpui::relative(0.32)).flex_none())
                .child(
                    // For the eye only: the time is beside it as text.
                    div().w(px(BAR_W)).flex_none().child(
                        div()
                            .debug_selector(move || format!("conn-bar-{i}"))
                            .h(px(4.0))
                            .w(px((BAR_W * share).max(2.0)))
                            .rounded(px(2.0))
                            .bg(c(if *failed { color::ERROR } else { color::ACCENT })),
                    ),
                )
                .child(
                    text(time, color::TEXT)
                        .w(px(64.0))
                        .flex_none()
                        .text_align(gpui::TextAlign::Right),
                )
                .child(text(state, state_col(*failed)).flex_1())
                .into_any_element(),
        }
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = window.viewport_size();
        let (wide, high) = (f32::from(view.width), f32::from(view.height));
        let lines = self.lines();
        let rows: Vec<_> = (lines.iter().enumerate())
            .map(|(i, l)| self.row(i, l, cx))
            .collect();
        let plate = if self.prod {
            Some(env_plate("prod", true))
        } else {
            self.env.as_deref().map(|e| env_plate(e, true))
        };
        let attempts = matches!(self.what, What::Attempts(_));
        let button = |id: &'static str, label: &'static str, focus: &FocusHandle| {
            Self::control(id, label).track_focus(focus)
        };
        div()
            .id("conn-details")
            .debug_selector(|| "conn-details".into())
            .track_focus(&self.focus)
            .key_context("ConnectionDetails")
            .role(gpui::Role::Dialog)
            .aria_label(tr!(ctx = "command and its list", "Connection details"))
            .on_key_down(cx.listener(Self::key_down))
            // Tab on a control arrives as the workspace's actions.
            .on_action(cx.listener(|p, _: &FocusNextControl, window, cx| p.tab(false, window, cx)))
            .on_action(cx.listener(|p, _: &FocusPrevControl, window, cx| p.tab(true, window, cx)))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(Closed)))
            .occlude()
            .w(px(WIDTH.min(wide * 0.92)))
            .p(px(8.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .rounded(px(size::R_LG))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(2))
            .text_size(px(size::UI_TEXT))
            .child(
                div()
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .gap_2()
                    .children(plate)
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(color::TEXT))
                            .child(tr!(ctx = "command and its list", "Connection details")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(self.host.clone()),
                    ),
            )
            .child(
                self.scroll.wrap_in(
                    div().w_full().flex_none().max_h(px(LIST_H.min(high * 0.6))),
                    div()
                        .id("conn-list")
                        .role(gpui::Role::List)
                        .w_full()
                        .max_h(px(LIST_H.min(high * 0.6)))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(rows),
                ),
            )
            .child(
                div()
                    .px(px(8.0))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .when(attempts, |d| {
                        d.child(crate::rdp_view::checkbox(
                            "conn-names",
                            &self.controls[0],
                            self.names,
                            tr!("Copy host and user names too").into(),
                            |p: &mut Panel, _| {
                                p.names = !p.names;
                                p.copied = false;
                            },
                            cx,
                        ))
                    })
                    .child(div().flex_1())
                    .when(self.copied, |d| {
                        d.child(
                            div()
                                .id("conn-copied")
                                .role(gpui::Role::Status)
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(tr!(ctx = "after a copy", "Copied")),
                        )
                    })
                    .child(
                        button(
                            "conn-copy",
                            tr!(ctx = "connection details", "Copy"),
                            &self.controls[1],
                        )
                        .on_click(cx.listener(|p, _, _, cx| p.copy(cx))),
                    )
                    .child(
                        button(
                            "conn-close",
                            tr!(ctx = "reconnect bar", "Close"),
                            &self.controls[2],
                        )
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    ),
            )
    }
}

impl Panel {
    fn control(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
        Workspace::button_kind(id, "", label, ButtonKind::Secondary)
            .debug_selector(move || id.into())
            .role(gpui::Role::Button)
            .aria_label(label)
    }

    #[cfg(test)]
    pub(super) fn keyboard_on(&self, window: &Window) -> Option<String> {
        let row = self.rows.iter().position(|r| r.is_focused(window));
        let control = self.controls.iter().position(|r| r.is_focused(window));
        row.map(|i| self.lines()[i].spoken())
            .or(control.map(|i| ["names", "copy", "close"][i].into()))
    }
}

impl Workspace {
    /// The palette's "Connection details": of the pane in front.
    pub(super) fn open_conn_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = match self.tabs.get(self.active_in(window)) {
            Some(Tab::Terminal(t)) => Some(t.pane().view.clone()),
            _ => None,
        };
        match view.filter(|v| matches!(v.read(cx).identity(), Identity::Ssh(_))) {
            Some(v) => self.open_conn_details_of(&v, window, cx),
            None => {
                self.banner = Some(tr!("Connection details are there for SSH tabs.").to_owned());
                cx.notify();
            }
        }
    }

    pub(super) fn open_conn_details_of(
        &mut self,
        view: &Entity<TerminalView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // What the pane itself enforces.
        let env = view.read(cx).environment().map(str::to_string);
        let Identity::Ssh(target) = view.read(cx).identity() else {
            return;
        };
        let host = target.label();
        let win = self.strips[self.strip_in(window)].win;
        self.drop_floating_elsewhere(win, cx);
        let panel = cx.new(|cx| Panel::new(host, env, view, cx));
        let sub = self.hub_subscribe(&panel, cx, |ws, _, _: &Closed, window, cx| {
            ws.close_conn_details(window, cx)
        });
        window.focus(&panel.focus_handle(cx), cx);
        self.conn_details = Some(OpenDetails {
            win,
            panel,
            view: view.downgrade(),
            _sub: sub,
        });
        cx.notify();
    }

    fn close_conn_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.conn_details.take() else {
            return;
        };
        match p.view.upgrade() {
            Some(v) => window.focus(&v.focus_handle(cx), cx),
            None => self.refocus_active(window, cx),
        }
        cx.notify();
    }

    pub(super) fn conn_details_box(
        &self,
        win: strips::WinId,
        window: &Window,
    ) -> Option<impl IntoElement + use<>> {
        let p = self.conn_details.as_ref().filter(|p| p.win == win)?;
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

#[cfg(test)]
#[path = "conn_details_view_tests.rs"]
mod tests;
