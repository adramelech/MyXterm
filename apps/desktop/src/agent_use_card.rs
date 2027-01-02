//! The question "may this server use a key of your SSH agent?" in a terminal pane, and the AGENT plate (SSH-017, issue
//! #521; review AGENT_FORWARDING_R1).
//!
//! Who is asked, and when nobody is, is decided in `myxterm_ssh::agent_forward`. Here: the card over the grid (it never
//! resizes the terminal) and its keys. It comes up without taking the keyboard, Enter and Space never answer it, and no
//! button works in its first moments. The palette's "Answer SSH agent question" is the way to it from the keyboard.

use super::zmodem_card::button;
use super::{Identity, TerminalView};
use crate::theme::{self, c, color, size};
use gpui::{
    Context, FocusHandle, FontWeight, IntoElement, KeyDownEvent, Window, div, prelude::*, px,
};
use myxterm_l10n::tr;
use myxterm_ssh::agent_forward::rules::{Answer, Refusal};
use myxterm_ssh::agent_forward::serve::{Outcome, Question, What};
use myxterm_sshterm::agent_use::{AgentCard, AgentSeat, AgentState, Toward, Used};
use std::time::{Duration, Instant};

/// No answer counts before this: a click or a key on its way was meant for the terminal.
const DEAD: Duration = Duration::from_millis(700);

#[derive(Default)]
pub(super) struct PaneAgent {
    seat: Option<AgentSeat>,
    state: AgentState,
    /// The system's ssh forwards the whole agent; it reports no use.
    by_system: bool,
    /// A production session with its switch off: the system's ssh got `ForwardAgent=no`.
    off_by_name: bool,
    asked: Option<Asked>,
}

struct Asked {
    /// `None`: nobody waits for the answer any more. It stays only as long as the keyboard is in it, so that a key on its
    /// way to the card doesn't land in the terminal.
    card: Option<AgentCard>,
    title: String,
    lines: Vec<(String, u32)>,
    prod: bool,
    since: Instant,
    /// Where it is on the screen. The server can start and end what takes the top of the pane, and so move the card.
    place: Option<gpui::Bounds<gpui::Pixels>>,
    focus: FocusHandle,
}

/// What the server wants, in words. The user name and the namespace are the server's text, cleaned and cut.
fn wants(q: &Question, toward: &Toward) -> String {
    let key = match q.name.as_str() {
        "" => q.fingerprint.clone(),
        n => format!("\u{201c}{n}\u{201d}"),
    };
    match (&q.what, toward) {
        (What::SignIn { user, .. }, Toward::Known { names, .. }) if !names.is_empty() => tr!(
            safety,
            "Sign in as {user} on {host} with your key {key}.",
            user = user.as_str(),
            host = names.join(", "),
            key = key
        ),
        (What::SignIn { user, .. }, Toward::Known { .. }) => tr!(
            safety,
            "Sign in as {user} with your key {key}, on a host that you know, but whose name is hidden in your known_hosts.",
            user = user.as_str(),
            key = key
        ),
        (What::SignIn { user, .. }, Toward::Unknown(host)) => tr!(
            safety,
            "Sign in as {user} with your key {key}, on a host that MyXterm doesn't know ({host}).",
            user = user.as_str(),
            key = key,
            host = host.as_str()
        ),
        (What::SignIn { user, .. }, Toward::NotSaid) => tr!(
            safety,
            "Sign in as {user} with your key {key}. The request doesn't say on which host.",
            user = user.as_str(),
            key = key
        ),
        (What::Signature { namespace }, _) if namespace.as_str() == "git" => {
            tr!(
                safety,
                "Sign a git commit or tag with your key {key}.",
                key = key
            )
        }
        (What::Signature { namespace }, _) => tr!(
            safety,
            "Sign a file for \u{201c}{purpose}\u{201d} with your key {key}.",
            purpose = namespace.as_str(),
            key = key
        ),
        // Never asked: refused before.
        (What::Unknown, _) => String::new(),
    }
}

/// One line of the connection details.
fn use_line(u: &Used) -> String {
    let on = match &u.toward {
        Toward::Known { names, .. } if !names.is_empty() => names.join(", "),
        Toward::Known { .. } => tr!("a host whose name is hidden in your known_hosts").into(),
        Toward::Unknown(k) => k.clone(),
        Toward::NotSaid => tr!("a host the request doesn't name").into(),
    };
    let what = match &u.what.what {
        What::SignIn { user, .. } => {
            tr!(
                "sign in as {user} on {host}",
                user = user.as_str(),
                host = on
            )
        }
        What::Signature { namespace } => {
            tr!("signature for {purpose}", purpose = namespace.as_str())
        }
        What::Unknown => tr!("unknown data").into(),
    };
    let outcome = match u.what.outcome {
        Outcome::Signed => tr!(ctx = "SSH agent", "signed"),
        Outcome::Refused => tr!(ctx = "SSH agent", "refused by you, or not answered"),
        Outcome::NotAsked(Refusal::TurnedOff) => {
            tr!("refused: forwarding is off for this connection")
        }
        Outcome::NotAsked(Refusal::Locked) => tr!("refused: MyXterm was locked"),
        Outcome::NotAsked(Refusal::NobodyHere) => {
            tr!("refused: nobody has typed here since the tab reconnected by itself")
        }
        Outcome::NotAsked(Refusal::Sha1) => tr!("refused: an old signature with SHA-1"),
        Outcome::UnknownData => {
            tr!("refused: neither a sign-in nor a signature that MyXterm knows")
        }
        Outcome::NotListed => tr!("refused: a key that isn't forwarded"),
        Outcome::Busy => tr!("refused: too many questions at once"),
        Outcome::Agent => tr!("your agent didn't sign"),
    };
    let time = crate::conn_details::clock(u.what.at);
    let line = match u.what.name.as_str() {
        "" => format!("{time}  {what}: {outcome}"),
        key => format!("{time}  {what} ({key}): {outcome}"),
    };
    match u.times {
        0 | 1 => line,
        n => format!("{line}  ×{n}"),
    }
}

fn lines(q: &Question, toward: &Toward) -> Vec<(String, u32)> {
    let mut l = vec![(wants(q, toward), color::TEXT)];
    let mut warn = |on: bool, s: &str| {
        if on {
            l.push((s.to_string(), color::WARN));
        }
    };
    warn(
        q.agent_near,
        tr!(
            safety,
            "An AI agent is working on this host, so it may be the one who asks."
        ),
    );
    warn(
        q.first_contact,
        tr!(safety, "This is your first connection to this host."),
    );
    warn(
        q.sha1,
        tr!(
            safety,
            "The signature would use SHA-1, which is no longer safe."
        ),
    );
    l.push((
        tr!(
            safety,
            "Allow it only if you have just started this yourself. A server that was taken over can ask like this too."
        )
        .into(),
        color::TEXT_SECONDARY,
    ));
    l
}

/// The plate and its words. `None`: the server can't use the agent.
fn plate(s: &AgentState, by_system: bool) -> Option<(String, String)> {
    let can = tr!(
        safety,
        "The server can use the keys in your SSH agent while you are connected: sign in to other computers as you, sign git commits. It can't copy them. Whoever is root there can do the same."
    );
    if by_system {
        let all = tr!(
            safety,
            "The system's ssh forwards all your keys and asks nothing. That is set in this session or in your ssh config."
        );
        return Some(("AGENT".into(), format!("{can}\n{all}"))); // l10n: not-ui a state plate
    }
    if !s.on || s.off {
        return None;
    }
    Some(match s.signed {
        0 => ("AGENT".into(), can.to_string()), // l10n: not-ui a state plate
        n => (
            format!("AGENT {n}"), // l10n: not-ui a state plate
            format!(
                "{can}\n{}",
                tr!("Signatures in this connection: {n}", n = n)
            ),
        ),
    })
}

impl TerminalView {
    /// A new connection attempt: nothing of the last one counts.
    pub(super) fn agent_reset(&mut self) {
        self.agent = PaneAgent::default();
    }

    /// Something about the agent changed in the pane's sign-in ([`crate::auth_card::AuthPane`]).
    pub(super) fn agent_changed(&mut self, cx: &mut Context<Self>) {
        let Some(auth) = self.auth.clone() else {
            return;
        };
        let (seat, by_system, card) = auth.update(cx, |a, _| a.take_agent());
        if by_system {
            self.agent_in_config(cx);
        }
        if let Some(s) = seat {
            if self.link.prod() {
                s.became_prod();
            }
            self.agent.state = s.state();
            self.agent.seat = Some(s);
        }
        if let Some(a) = &mut self.agent.asked
            && a.card.as_ref().is_some_and(|c| !c.is_live())
        {
            a.card = None;
        }
        let Some(card) = card.filter(AgentCard::is_live) else {
            return;
        };
        let host = self.identity.default_title();
        // Whoever is still in the last card stays there: a key on its way goes neither to the terminal nor, for the first
        // moments, to an answer.
        let focus = match self.agent.asked.take() {
            Some(old) => old.focus,
            None => cx.focus_handle(),
        };
        self.agent.asked = Some(Asked {
            title: tr!(
                safety,
                "{host} wants to use a key of your SSH agent",
                host = host
            ),
            lines: lines(&card.question, &card.toward),
            prod: card.question.prod || self.link.prod(),
            since: cx.background_executor().now(),
            place: None,
            focus,
            card: Some(card),
        });
        self.agent_dead_for_now(cx);
    }

    /// The card was drawn at `place`. Somewhere else than before (review AGENT_FORWARDING_R2, MUST 2): a click on its way
    /// was meant for what stood there.
    fn agent_placed(&mut self, place: gpui::Bounds<gpui::Pixels>, cx: &mut Context<Self>) {
        let Some(a) = &mut self.agent.asked else {
            return;
        };
        if a.place.replace(place) == Some(place) {
            return;
        }
        a.since = cx.background_executor().now();
        cx.notify();
        self.agent_dead_for_now(cx);
    }

    fn agent_dead_for_now(&self, cx: &mut Context<Self>) {
        // The buttons are drawn dim until they work.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEAD).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// The system's ssh was started for a production session, whose switch is `on`.
    pub(super) fn agent_for_prod(&mut self, prod: bool) {
        let Identity::Ssh(t) = &self.identity else {
            return;
        };
        self.agent.off_by_name = prod && !t.options.agent_forwarding;
    }

    /// The person's ssh config forwards the agent to this host.
    fn agent_in_config(&mut self, cx: &mut Context<Self>) {
        if !self.agent.off_by_name {
            self.agent.by_system = true;
            return cx.notify();
        }
        self.add_note(
            myxterm_sshterm::NoteLevel::Info,
            tr!(
                safety,
                "Your ssh config forwards the SSH agent to this host. MyXterm turned that off for this production session; you can turn it on in the session's Advanced settings."
            )
            .into(),
            cx,
        );
    }

    /// Where nothing else asks `ssh` (Windows, or no sign-in helper): what the terminal's own arguments come to. The
    /// strip never shows less than `ssh` does.
    pub(crate) fn ask_system_agent(
        &mut self,
        prod: bool,
        args: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.agent_for_prod(prod);
        let program = crate::platform::ssh_program();
        let said = cx.background_executor().spawn(async move {
            // Without the switch-off, or the note would never be there.
            let args: Vec<_> = crate::connect::without_no_agent(args);
            myxterm_sshterm::ssh_says::forwards_agent(&program, &args)
        });
        cx.spawn(async move |this, cx| {
            if said.await == Some(true) {
                let _ = this.update(cx, |v, cx| v.agent_in_config(cx));
            }
        })
        .detach();
    }

    /// A person pressed a key in this pane: what was allowed holds on.
    pub(super) fn agent_typed(&self) {
        if let Some(s) = &self.agent.seat {
            s.typed();
        }
    }

    /// The pane has the keyboard: the connection's next question comes here.
    pub(super) fn agent_focused(&self) {
        if let Some(s) = &self.agent.seat {
            s.focused();
        }
    }

    pub(super) fn agent_became_prod(&mut self) {
        if let Some(s) = &self.agent.seat {
            s.became_prod();
        }
        if let Some(a) = &mut self.agent.asked {
            a.prod = true;
        }
    }

    pub(super) fn agent_attention(&self) -> bool {
        (self.agent.asked.as_ref()).is_some_and(|a| a.card.is_some())
    }

    pub(super) fn agent_plate(&self) -> Option<(String, String)> {
        if self.exited {
            return None;
        }
        // By the session's own switch, or by the person's ssh config.
        let switch = match &self.identity {
            Identity::Ssh(t) => {
                !self.built_in && !t.is_builtin() && t.options.agent_forwarding && t.files.is_none()
            }
            _ => false,
        };
        plate(&self.agent.state, switch || self.agent.by_system)
    }

    /// For the connection details: what the server did with the agent, the newest first.
    pub(crate) fn agent_uses(&self) -> Vec<String> {
        let s = &self.agent.state;
        let mut l = Vec::new();
        for (title, list) in [
            (tr!("SSH agent, used by this server:").to_string(), &s.uses),
            (
                tr!(
                    "SSH agent, refused to this server ({n} in all):",
                    n = s.refused_all
                ),
                &s.refused,
            ),
        ] {
            if !list.is_empty() {
                l.push(title);
                l.extend(list.iter().map(use_line));
            }
        }
        l
    }

    /// The palette's way to the card. A person asked for it, so the keyboard goes there.
    pub(super) fn answer_agent(
        &mut self,
        _: &crate::AnswerAgent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &self.agent.asked {
            Some(a) if a.card.is_some() => window.focus(&a.focus.clone(), cx),
            _ => cx.emit(super::TerminalEvent::Log(crate::session_log::Tell::Info(
                tr!("Nothing asks for your SSH agent in this pane.").into(),
            ))),
        }
    }

    fn agent_answer(&mut self, answer: Answer, window: &mut Window, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(a) = &self.agent.asked else { return };
        let yes = !matches!(answer, Answer::Refuse);
        // Too early, or nobody waits any more: then only Esc leads back to the terminal, as the card says.
        if yes && (a.card.is_none() || now.duration_since(a.since) < DEAD) {
            return;
        }
        // An answer is input too (SAFE-002); a no is always possible.
        if yes && self.locked_out(cx) {
            return;
        }
        let Some(a) = self.agent.asked.take() else {
            return;
        };
        if let Some(card) = a.card {
            card.answer(answer);
        }
        if a.focus.is_focused(window) {
            window.focus(&self.focus, cx);
        }
        cx.emit(super::TerminalEvent::Attention);
        cx.notify();
    }

    fn agent_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if crate::held_key::held(ev, cx) || ev.keystroke.modifiers.modified() {
            return;
        }
        let prod = self.agent.asked.as_ref().is_none_or(|a| a.prod);
        let answer = match ev.keystroke.key.as_str() {
            "1" => Answer::Once,
            "2" => Answer::TenMinutes,
            "3" if !prod => Answer::Connection,
            "escape" => Answer::Refuse,
            _ => return,
        };
        self.agent_answer(answer, window, cx);
    }

    /// `under`: another card has the top of the pane.
    pub(super) fn agent_overlay(
        &self,
        under: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let a = self.agent.asked.as_ref()?;
        let here = a.focus.is_focused(window);
        let over = a.card.is_none();
        if over && !here {
            return None;
        }
        let live = !over && cx.background_executor().now().duration_since(a.since) >= DEAD;
        let mut answers = vec![
            (
                "agent-once",
                tr!(button, ctx = "SSH agent question", "Allow once"),
                Answer::Once,
            ),
            (
                "agent-ten",
                tr!(button, ctx = "SSH agent question", "Allow for 10 minutes"),
                Answer::TenMinutes,
            ),
        ];
        if !a.prod {
            answers.push((
                "agent-connection",
                tr!(
                    button,
                    ctx = "SSH agent question",
                    "Allow for this connection"
                ),
                Answer::Connection,
            ));
        }
        answers.push((
            "agent-refuse",
            tr!(button, ctx = "SSH agent question", "Refuse"),
            Answer::Refuse,
        ));
        let hint = if over {
            tr!("Nobody waits for the answer any more. Esc: back to the terminal")
        } else if !here {
            tr!(
                "No answer for a minute is a no. From the keyboard: \u{201c}Answer SSH agent question\u{201d} in the command palette"
            )
        } else if a.prod {
            tr!("1: allow once   ·   2: allow for 10 minutes   ·   Esc: refuse")
        } else {
            tr!(
                "1: allow once   ·   2: allow for 10 minutes   ·   3: allow for this connection   ·   Esc: refuse"
            )
        };
        let buttons = answers
            .into_iter()
            .filter(|_| !over)
            .map(|(id, label, answer)| {
                let no = answer == Answer::Refuse;
                button(id, label, no)
                    .debug_selector(move || id.into())
                    .when(!live && !no, |b| b.opacity(0.5))
                    .on_click(cx.listener(move |v, ev: &gpui::ClickEvent, window, cx| {
                        if !matches!(ev, gpui::ClickEvent::Keyboard(_)) {
                            v.agent_answer(answer, window, cx);
                        }
                    }))
            });
        let parts = [div()
            .font_weight(FontWeight::SEMIBOLD)
            .child(a.title.clone())
            .into_any_element()]
        .into_iter()
        .chain(a.lines.iter().map(|(s, col)| {
            div()
                .text_color(c(*col))
                .child(s.clone())
                .into_any_element()
        }))
        .chain([
            div()
                .pt_1()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(buttons)
                .into_any_element(),
            div()
                .pt_1()
                .text_color(c(color::TEXT_TERTIARY))
                .text_size(px(size::UI_SECONDARY))
                .child(hint)
                .into_any_element(),
        ])
        .map(|p| div().flex_none().child(p));
        let gap = if self.short_for_card() { 4.0 } else { 12.0 };
        Some(
            div()
                .absolute()
                .top(px(gap))
                .bottom(px(gap))
                .left(px(12.0))
                .right(px(12.0))
                .flex()
                .justify_center()
                .map(|d| {
                    if under {
                        d.items_end()
                    } else {
                        d.items_start()
                    }
                })
                .child(crate::page_scroll::block(
                    "agent-card-bar",
                    div()
                        // Pointer events on it never reach the program underneath.
                        .occlude()
                        .debug_selector(|| "agent-card".into())
                        .track_focus(&a.focus)
                        .on_key_down(cx.listener(Self::agent_key))
                        .child(
                            gpui::canvas(
                                {
                                    let (last, me) = (a.place, cx.weak_entity());
                                    move |b, _, cx| {
                                        if last != Some(b) {
                                            // Before the next click or key: this runs at the end of the drawing.
                                            cx.defer(move |cx| {
                                                let _ =
                                                    me.update(cx, |v, cx| v.agent_placed(b, cx));
                                            });
                                        }
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .min_w_0()
                        .max_h_full()
                        .flex()
                        .flex_col()
                        .max_w(px(560.0))
                        .bg(c(color::RAISED))
                        .border_1()
                        .border_color(c(if here { color::ACCENT } else { color::BORDER }))
                        .rounded(px(6.0))
                        .shadow(theme::elevation(2)),
                    div()
                        .id("agent-card-body")
                        .min_h_0()
                        .overflow_y_scroll()
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_size(px(size::UI_TEXT))
                        .text_color(c(color::TEXT))
                        .children(parts),
                )),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal_view::type_ahead_tests::{connected, pane, settle};
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use myxterm_ssh::Unverified;
    use myxterm_sshterm::Request;
    use tokio::sync::oneshot::{Receiver, error::TryRecvError};

    fn question(prod: bool) -> Question {
        Question {
            what: What::SignIn {
                user: Unverified::line("deploy"),
                host_key: None,
            },
            fingerprint: "SHA256:test".into(),
            name: "work".into(),
            sha1: false,
            prod,
            first_contact: false,
            agent_near: false,
        }
    }

    type Queue = tokio::sync::mpsc::Sender<Request>;

    fn ask(tx: &Queue, prod: bool, cx: &mut VisualTestContext) -> Receiver<Answer> {
        let (card, reply) = AgentCard::for_test(question(prod), Toward::NotSaid);
        tx.try_send(Request::Agent(card)).expect("queue");
        settle(cx);
        reply
    }

    fn go_there(term: &Entity<TerminalView>, cx: &mut VisualTestContext) {
        term.update_in(cx, |t, window, cx| {
            t.answer_agent(&crate::AnswerAgent, window, cx)
        });
        cx.run_until_parked();
    }

    fn wait(ms: u64, cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    }

    /// AGENT_FORWARDING_R1: the card comes without the keyboard, so what is typed goes to the terminal, also "1" and
    /// Enter, and answers nothing.
    #[gpui::test]
    fn typing_in_the_terminal_never_answers(cx: &mut TestAppContext) {
        let (term, wire, tx, cx) = pane(cx);
        cx.update(|window, _| window.activate_window());
        tx.try_send(connected()).expect("queue");
        settle(cx);
        let mut reply = ask(&tx, false, cx);
        assert!(cx.debug_bounds("agent-card").is_some(), "the card is up");
        wait(1_000, cx);
        cx.simulate_keystrokes("1 enter");
        settle(cx);
        assert_eq!(reply.try_recv(), Err(TryRecvError::Empty));
        assert_eq!(wire.text(), "1\r");
        assert!(term.read_with(cx, |t, _| t.agent_attention()));
    }

    /// From the keyboard only after going there, only with its own keys, and not in the first moments.
    #[gpui::test]
    fn its_keys_answer_after_a_moment(cx: &mut TestAppContext) {
        let (term, wire, tx, cx) = pane(cx);
        cx.update(|window, _| window.activate_window());
        tx.try_send(connected()).expect("queue");
        settle(cx);
        let mut reply = ask(&tx, false, cx);
        go_there(&term, cx);
        cx.simulate_keystrokes("1");
        assert_eq!(reply.try_recv(), Err(TryRecvError::Empty), "too early");
        wait(1_000, cx);
        cx.simulate_keystrokes("enter space");
        assert_eq!(reply.try_recv(), Err(TryRecvError::Empty));
        cx.simulate_keystrokes("2");
        assert_eq!(reply.try_recv(), Ok(Answer::TenMinutes));
        // The keyboard is back in the terminal.
        cx.simulate_keystrokes("x");
        settle(cx);
        assert_eq!(wire.text(), "x");
        assert!(cx.debug_bounds("agent-card").is_none());

        let mut reply = ask(&tx, false, cx);
        go_there(&term, cx);
        cx.simulate_keystrokes("escape");
        assert_eq!(reply.try_recv(), Ok(Answer::Refuse), "a no is never early");
    }

    /// AGENT_FORWARDING_R2, MUST 2: another card comes and goes, by the server's will, and this one moves under the
    /// pointer. A click on its way counts only after a moment.
    #[gpui::test]
    fn a_card_that_moved_takes_no_click_for_a_moment(cx: &mut TestAppContext) {
        let (term, _wire, tx, cx) = pane(cx);
        cx.update(|window, _| window.activate_window());
        tx.try_send(connected()).expect("queue");
        settle(cx);
        let mut reply = ask(&tx, false, cx);
        wait(1_000, cx);
        let mut last = cx.debug_bounds("agent-once").expect("up").center();
        for other in [true, false] {
            term.update(cx, |t, cx| {
                t.x_offer = other;
                cx.notify();
            });
            cx.run_until_parked();
            let now = cx.debug_bounds("agent-once").expect("still up").center();
            assert_ne!(now, last, "it moved");
            last = now;
            cx.simulate_click(now, gpui::Modifiers::none());
            wait(600, cx);
            cx.simulate_click(now, gpui::Modifiers::none());
            assert_eq!(reply.try_recv(), Err(TryRecvError::Empty), "{other}");
            wait(200, cx);
        }
        // Drawn again at the same place it stays alive.
        term.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        cx.simulate_click(last, gpui::Modifiers::none());
        assert_eq!(reply.try_recv(), Ok(Answer::Once));
    }

    /// On PROD nothing holds for the whole connection; the same after the session was marked PROD while the card was up.
    #[gpui::test]
    fn prod_has_no_yes_for_the_whole_connection(cx: &mut TestAppContext) {
        let (term, _wire, tx, cx) = pane(cx);
        cx.update(|window, _| window.activate_window());
        tx.try_send(connected()).expect("queue");
        settle(cx);
        for marked in [false, true] {
            let mut reply = ask(&tx, !marked, cx);
            if marked {
                assert!(cx.debug_bounds("agent-connection").is_some());
                term.update(cx, |t, cx| t.rebind_safety(true, Some("PROD".into()), cx));
                cx.run_until_parked();
            }
            assert!(cx.debug_bounds("agent-connection").is_none());
            go_there(&term, cx);
            wait(1_000, cx);
            cx.simulate_keystrokes("3");
            assert_eq!(reply.try_recv(), Err(TryRecvError::Empty));
            cx.simulate_keystrokes("escape");
            assert_eq!(reply.try_recv(), Ok(Answer::Refuse));
        }
    }

    /// A question that nobody waits for is gone, except under the fingers of whoever is answering it: then the next key
    /// doesn't reach the terminal.
    #[gpui::test]
    fn a_question_that_ended_swallows_the_key_on_its_way(cx: &mut TestAppContext) {
        let (term, wire, tx, cx) = pane(cx);
        cx.update(|window, _| window.activate_window());
        tx.try_send(connected()).expect("queue");
        settle(cx);
        let reply = ask(&tx, false, cx);
        go_there(&term, cx);
        wait(1_000, cx);
        drop(reply);
        term.update(cx, |t, cx| {
            t.agent_changed(cx);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(!term.read_with(cx, |t, _| t.agent_attention()));
        cx.simulate_keystrokes("1");
        settle(cx);
        assert_eq!(wire.text(), "");
        cx.simulate_keystrokes("escape x");
        settle(cx);
        assert_eq!(wire.text(), "x");
    }

    #[test]
    fn the_plate_says_whether_the_server_can_use_the_agent() {
        let words = |on, off, signed, system| {
            let s = AgentState {
                on,
                off,
                signed,
                ..AgentState::default()
            };
            plate(&s, system).map(|p| p.0)
        };
        assert_eq!(words(false, false, 0, false), None);
        assert_eq!(words(true, true, 3, false), None, "turned off");
        assert_eq!(words(true, false, 0, false).as_deref(), Some("AGENT"));
        assert_eq!(words(true, false, 2, false).as_deref(), Some("AGENT 2"));
        assert_eq!(words(false, false, 0, true).as_deref(), Some("AGENT"));
    }

    /// The server's own words can't break the sentence or turn it around.
    #[test]
    fn the_servers_words_are_cleaned() {
        let mut q = question(false);
        q.what = What::SignIn {
            user: Unverified::line("root\n on \u{202e}safe"),
            host_key: None,
        };
        let text = wants(&q, &Toward::NotSaid);
        assert!(!text.contains(['\n', '\u{202e}']), "{text:?}");
    }
}
