//! The "who signs in?" card of a tab that is not connected yet (issue #465). The rules are in `who.rs`; here is what
//! the workspace does with them: which pane asks, the question on the cold tab's card, and the answer.

use super::workspaces_view::{ColdTab, Why};
use super::*;
use crate::who::{self, BurstGuard, Dest, Suggest};
use myxterm_l10n::tr;
use myxterm_sessions::workspaces::{PaneKind, SavedPane, SavedTab};
use std::cell::RefCell;
use std::rc::Rc;

/// What a cold tab knows about its user names.
#[derive(Default)]
pub(super) struct Asking {
    /// The names given for panes that ask, each with the destination it was given for (`None`: OpenSSH decides). Used
    /// by the connect that follows, then gone.
    pub names: std::collections::HashMap<usize, (Dest, Option<String>)>,
    /// The question on the card now.
    pub who: Option<Question>,
    /// A quick connection that waits for its user name.
    pub quick: Option<Quick>,
}

/// A connection that isn't saved, with its whole destination (a saved address has no jump host or key file).
#[derive(Clone)]
pub(super) struct Quick {
    pub target: SshTarget,
    /// "Save and connect": saved with the name that is given.
    pub save: bool,
}

/// The question on a cold tab's card, for one of its panes.
pub(super) struct Question {
    pub pane: usize,
    /// What it was asked for. The session may be edited meanwhile: then it is asked again, never answered for another
    /// host.
    dest: Dest,
    suggest: Suggest,
    input: Entity<TextInput>,
    pub focus: FocusHandle,
    /// Shared with the field, which asks it before any text goes in.
    guard: Rc<RefCell<BurstGuard>>,
    error: Option<String>,
    /// The line under the field names who signs in, as it is typed.
    _typed: gpui::Subscription,
}

impl Question {
    /// The name must be typed (PROD, or none is known).
    pub fn must(&self) -> bool {
        self.suggest == Suggest::Must
    }

    /// The field gets the keyboard again because its tab came to the front: typing may be meant for what was there.
    pub fn restart(&self, now: std::time::Instant) {
        *self.guard.borrow_mut() = BurstGuard::new(now);
    }
}

/// What a pane that asks connects to, as its session is now.
struct Asked {
    target: SshTarget,
    dest: Dest,
    suggest: Suggest,
}

/// "db1:2222, through gw".
fn place(t: &SshTarget) -> String {
    let there = match t.port {
        Some(p) if t.host.contains(':') => format!("[{}]:{p}", t.host),
        Some(p) => format!("{}:{p}", t.host),
        None => t.host.clone(),
    };
    let proxy = t.options.proxy.as_ref();
    let proxy = proxy.map(|p| format!("{}:{}", p.host, p.port));
    let proxy = proxy.or_else(|| t.options.proxy_command.first().cloned());
    let way = t.jump.clone().filter(|j| !j.trim().is_empty()).or(proxy);
    match way {
        Some(way) => tr!("{host}, through {jump}", host = there, jump = way),
        None => there,
    }
}

impl Workspace {
    /// What pane `p` of a cold tab asks before it connects; `None`: it doesn't.
    fn asked(&self, p: &SavedPane, quick: Option<&Quick>) -> Option<Asked> {
        let (target, own) = match p.kind {
            PaneKind::Local => return None,
            PaneKind::Ssh => {
                let target = match quick {
                    Some(q) => q.target.clone(),
                    None => workspaces_view::adhoc_target(p.address.as_deref()?).ok()?,
                };
                if target.user.is_some() || !self.ask_quick_user {
                    return None;
                }
                (target, None)
            }
            PaneKind::Session => {
                let e = self.saved_entry(p.session.as_deref()?)?;
                if e.kind != Kind::Ssh || !e.ssh.ask_sign_in {
                    return None;
                }
                (target_of(e).ok()?, e.user.clone())
            }
        };
        let dest = who::dest(&target);
        // A typed address is PROD when a saved PROD session is there.
        let prod = self.pane_prod(p)
            || crate::ssh_tab::hop_is_prod(
                &target.host,
                target.port.unwrap_or(22),
                self.saved_entries(),
            );
        let suggest = who::suggest(
            prod,
            target.is_builtin(),
            own.as_deref(),
            self.who_names.get(&dest),
            connect::local_user().as_deref(),
        );
        Some(Asked {
            target,
            dest,
            suggest,
        })
    }

    /// Opens a typed destination. Without a user name it opens as a tab that asks for one first.
    pub(super) fn open_quick(
        &mut self,
        target: SshTarget,
        save: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target.user.is_none() && self.ask_quick_user {
            let pane = SavedPane::ssh(&target.label());
            return self.open_asking(pane, Some(Quick { target, save }), window, cx);
        }
        let mut session = None;
        if save {
            match self.save_target(&target) {
                Ok(id) => session = Some(id),
                Err(e) => self.banner = Some(tr!("Couldn't save the session: {e}", e = e)),
            }
        }
        self.open_ssh(target, session, window, cx);
    }

    /// Opens saved session `e`, which asks who signs in on every connect.
    pub(super) fn open_asking_session(
        &mut self,
        e: &Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = SavedPane::session(&e.id, &e.name, e.environment.as_deref());
        self.open_asking(pane, None, window, cx);
    }

    fn open_asking(
        &mut self,
        pane: SavedPane,
        quick: Option<Quick>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved = SavedTab {
            panes: vec![pane],
            ..SavedTab::default()
        };
        let mut t = self.new_cold(saved, cx);
        t.ask.quick = quick;
        // Cold tabs live in the main window (issue #342). Asked for in a detached one, that window gives the keyboard
        // up at once: what is typed on must not reach the shell shown there.
        if self.strip_in(window) != MAIN_STRIP {
            window.blur(cx);
        }
        let i = self.push_tab(MAIN_STRIP, Tab::Cold(t));
        self.activate(i, window, cx);
        self.connect_cold(i, Why::Asked, window, cx);
        self.tabs_changed(cx);
        cx.notify();
    }

    /// The first pane of cold tab `i` that needs a name it doesn't have yet. `takes`: panes that move here instead of
    /// connecting. A name given for another destination (the session was edited meanwhile) doesn't count.
    pub(super) fn pane_to_ask(
        &self,
        t: &ColdTab,
        connects: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        (0..t.saved.panes.len()).filter(|j| connects(*j)).find(|j| {
            self.asked(&t.saved.panes[*j], t.ask.quick.as_ref())
                .is_some_and(|a| t.ask.names.get(j).is_none_or(|(d, _)| *d != a.dest))
        })
    }

    /// Where pane `j` of `t` connects with the name that was given for it.
    pub(super) fn named_target(&self, t: &ColdTab, j: usize) -> Option<SshTarget> {
        let p = t.saved.panes.get(j)?;
        match (self.asked(p, t.ask.quick.as_ref()), t.ask.names.get(&j)) {
            (Some(a), Some((d, user))) if *d == a.dest => Some(SshTarget {
                user: user.clone(),
                ..a.target
            }),
            (_, _) => t.ask.quick.as_ref().map(|q| q.target.clone()),
        }
    }

    /// Puts the question for pane `j` on cold tab `i`'s card. Nothing has connected and nothing does until it is
    /// answered. The keyboard moves to the field only when `focus`.
    pub(super) fn ask_who(
        &mut self,
        i: usize,
        j: usize,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Tab::Cold(t)) = self.tabs.get(i) else {
            return;
        };
        let Some(a) = t
            .saved
            .panes
            .get(j)
            .and_then(|p| self.asked(p, t.ask.quick.as_ref()))
        else {
            return;
        };
        let hint = match &a.suggest {
            Suggest::Name(n) => n.clone(),
            Suggest::Must | Suggest::OpenSsh => String::new(),
        };
        let about = place(&a.target);
        let guard = Rc::new(RefCell::new(BurstGuard::new(
            cx.background_executor().now(),
        )));
        let gate = guard.clone();
        let input = cx.new(|cx| {
            TextInput::new(&hint, "", cx)
                .mono()
                .first_line_paste()
                .max_len(256)
                .gated(move |cx| gate.borrow_mut().lets_in(cx.background_executor().now()))
                .accessible(tr!(ctx = "session editor", "Username"), about)
        });
        let question = Question {
            pane: j,
            dest: a.dest,
            suggest: a.suggest,
            focus: input.focus_handle(cx),
            guard,
            error: None,
            _typed: cx.observe(&input, |_, _, cx| cx.notify()),
            input,
        };
        if focus {
            window.focus(&question.focus, cx);
        }
        if let Some(Tab::Cold(t)) = self.tabs.get_mut(i) {
            t.ask.who = Some(question);
        }
        cx.notify();
    }

    /// Enter in the field, or Connect: takes the answer and goes on connecting.
    pub(super) fn answer_who(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.tab_index(key) else { return };
        let Some(Tab::Cold(t)) = self.tabs.get(i) else {
            return;
        };
        let Some(q) = &t.ask.who else { return };
        let j = q.pane;
        let now = t
            .saved
            .panes
            .get(j)
            .and_then(|p| self.asked(p, t.ask.quick.as_ref()));
        let Some(now) = now else {
            // The session doesn't ask any more: the card shows what it connects to, and Connect is pressed again.
            return self.drop_question(key, window, cx);
        };
        if now.dest != q.dest || now.suggest != q.suggest {
            return self.ask_who(i, j, true, window, cx);
        }
        let answer = who::answer(&q.input.read(cx).text(), &q.suggest);
        let user = match answer {
            Ok(user) => user,
            Err(e) => {
                if let Some(Tab::Cold(t)) = self.tabs.get_mut(i)
                    && let Some(q) = &mut t.ask.who
                {
                    q.error = Some(e);
                    window.focus(&q.focus, cx);
                }
                return cx.notify();
            }
        };
        let save = t.ask.quick.as_ref().is_some_and(|q| q.save);
        let saved = save.then(|| {
            let mut target = now.target.clone();
            target.user = user.clone();
            self.save_target(&target)
                .map(|id| SavedPane::session(&id, &target.label(), None))
        });
        let Some(Tab::Cold(t)) = self.tabs.get_mut(i) else {
            return;
        };
        t.ask.who = None;
        match saved {
            // From here it is that saved session, name included.
            Some(Ok(pane)) => {
                t.saved.panes[j] = pane;
                t.ask.quick = None;
            }
            other => {
                t.ask.names.insert(j, (now.dest, user));
                if let Some(quick) = &mut t.ask.quick {
                    quick.save = false;
                }
                if let Some(Err(e)) = other {
                    self.banner = Some(tr!("Couldn't save the session: {e}", e = e));
                }
            }
        }
        self.connect_cold(i, Why::Asked, window, cx);
    }

    /// Esc: back to the card of a tab that is not connected. Names already given for the other panes go too.
    fn drop_question(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.tab_index(key) else { return };
        if let Some(Tab::Cold(t)) = self.tabs.get_mut(i) {
            t.ask.who = None;
            t.ask.names.clear();
            t.ready_asked = false;
            window.focus(&t.connect_focus, cx);
        }
        cx.notify();
    }

    /// Capture phase on the card: typing meant for a shell never fills the field or presses Connect.
    pub(super) fn who_key(
        &mut self,
        key: u64,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = &ev.keystroke;
        let now = cx.background_executor().now();
        let Some(Tab::Cold(t)) = self.tab_index(key).and_then(|i| self.tabs.get(i)) else {
            return;
        };
        let Some(q) = &t.ask.who else { return };
        let mut guard = q.guard.borrow_mut();
        if k.modifiers.platform || k.modifiers.control {
            // An app shortcut goes its way. With a character it is AltGr on Windows: the field's gate decides.
            if k.key_char.is_none() {
                guard.chord(now);
            }
            return;
        }
        let was = guard.paused;
        let passes = guard.key(now, &k.key, ev.is_held);
        if guard.paused != was {
            cx.notify();
        }
        drop(guard);
        if !passes {
            window.prevent_default();
            cx.stop_propagation();
        } else if k.key == "escape" && !k.modifiers.modified() {
            self.drop_question(key, window, cx);
            cx.stop_propagation();
        }
    }

    /// The card's Connect was clicked. With a question up it gives the answer, and a click that may have been aimed at
    /// what was there before does nothing (the keyboard's Enter comes through the key handler).
    pub(super) fn cold_connect_clicked(
        &mut self,
        key: u64,
        ev: &gpui::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.who_takes_click(key, ev, cx) {
            self.press_cold_connect(key, window, cx);
        }
    }

    /// Whether a click on one of the card's Connect buttons counts (see [`Self::cold_connect_clicked`]).
    pub(super) fn who_takes_click(&self, key: u64, ev: &gpui::ClickEvent, cx: &App) -> bool {
        let now = cx.background_executor().now();
        match self.tab_index(key).and_then(|i| self.tabs.get(i)) {
            Some(Tab::Cold(t)) => t.ask.who.as_ref().is_none_or(|q| {
                !matches!(ev, gpui::ClickEvent::Keyboard(_)) && q.guard.borrow().click(now)
            }),
            _ => false,
        }
    }

    /// Connect on the card: the answer when a question is up, else the tab connects.
    pub(super) fn press_cold_connect(
        &mut self,
        key: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self.tab_index(key) else { return };
        let Some(Tab::Cold(t)) = self.tabs.get_mut(i) else {
            return;
        };
        // Plain Connect drops shared input, also when its question was put by the other button.
        t.ready_asked = false;
        if t.ask.who.is_some() {
            self.answer_who(key, window, cx);
        } else {
            self.connect_cold(i, Why::Asked, window, cx);
        }
    }

    /// The question under pane `j`'s row of the card.
    pub(super) fn who_row(
        &self,
        t: &ColdTab,
        j: usize,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let q = t.ask.who.as_ref().filter(|q| q.pane == j)?;
        let key = t.uid;
        let target = self
            .asked(t.saved.panes.get(j)?, t.ask.quick.as_ref())
            .map(|a| place(&a.target))?;
        let typed = q.input.read(cx).text();
        let line = match who::answer(&typed, &q.suggest) {
            Ok(Some(user)) => tr!(
                "Signs in as {user} on {place}.",
                user = user,
                place = target
            ),
            Ok(None) => tr!(
                "OpenSSH picks the name for {place}: User in your ssh config, else your local name.",
                place = target
            ),
            Err(_) => tr!("Type the user name for {place}.", place = target),
        };
        let small = |text: String, colour: u32| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(colour))
                .child(text)
        };
        Some(
            div()
                .debug_selector(|| "who-row".into())
                .pt_2()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .on_key_down(cx.listener(move |ws, ev: &KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "enter" && !ev.keystroke.modifiers.modified() {
                        ws.answer_who(key, window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(small(tr!(ctx = "session editor", "Username").to_owned(), color::TEXT_SECONDARY))
                .child(q.input.clone())
                .child(
                    small(line, color::TEXT_SECONDARY)
                        .debug_selector(|| "who-line".into()),
                )
                .when_some(q.error.clone(), |d, e| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon("warning", 14.0, color::WARN))
                            .child(small(e, color::TEXT)),
                    )
                })
                .when(q.guard.borrow().paused, |d| {
                    d.child(small(
                        tr!(safety, "Typing was paused for a moment when this card appeared: nothing typed was sent.").to_owned(),
                        color::TEXT_SECONDARY,
                    ))
                }),
        )
    }

    /// After a sign-in: the name is suggested the next time this destination asks. Never PROD, memory only.
    pub(super) fn note_signed_in(&mut self, view: &Entity<TerminalView>, cx: &App) {
        let v = view.read(cx);
        let Identity::Ssh(t) = v.identity() else {
            return;
        };
        let Some(user) = t.user.clone().filter(|_| v.was_up()) else {
            return;
        };
        let dest = who::dest(t);
        if self.who_names.get(&dest) == Some(user.as_str()) {
            return;
        }
        let session = self.tab_of_view(view).and_then(|i| match &self.tabs[i] {
            Tab::Terminal(t) => t
                .panes
                .iter()
                .find(|p| p.view == *view)
                .and_then(|p| p.session.as_deref()),
            _ => None,
        });
        // A saved session's own name says nothing about who types an address by hand.
        let counts = match session.map(|id| self.entry_by_id(id)) {
            None => !crate::ssh_tab::hop_is_prod(&dest.0, dest.1, self.saved_entries()),
            Some(Some(e)) => e.ssh.ask_sign_in && !e.is_prod(),
            Some(None) => false,
        };
        if counts {
            self.who_names.put(dest, user);
        }
    }
}

/// The question as a user meets it, in the real workspace with a throw-away profile. Every destination is port 1 of
/// this computer, which refuses the connection.
#[cfg(test)]
mod tests {
    use super::super::hosts_ui_tests::{in_profile, open};
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use std::time::Duration;

    /// The last tab: `None` while it isn't connected, else the user name of its (first) pane.
    fn user_of_last(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Option<String>> {
        ws.read_with(cx, |ws, cx| match ws.tabs.last() {
            Some(Tab::Terminal(t)) => match t.panes[0].view.read(cx).identity() {
                Identity::Ssh(t) => Some(t.user.clone()),
                _ => panic!("not an SSH pane"),
            },
            _ => None,
        })
    }

    fn typed(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
        ws.read_with(cx, |ws, cx| match ws.tabs.last() {
            Some(Tab::Cold(t)) => t.ask.who.as_ref().map(|q| q.input.read(cx).text()),
            _ => None,
        })
    }

    fn pause(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }

    fn session(
        ws: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        name: &str,
        environment: Option<&str>,
    ) -> String {
        let mut e = Entry {
            name: name.into(),
            host: "127.0.0.1".into(),
            port: Some(1),
            user: Some("root".into()),
            kind: Kind::Ssh,
            environment: environment.map(str::to_string),
            ..Entry::default()
        };
        e.ssh.engine = Some(myxterm_sessions::Engine::Builtin);
        e.ssh.ask_sign_in = true;
        ws.update(cx, |ws, _| {
            ws.store.as_mut().expect("store").add(e).expect("add")
        })
    }

    fn open_saved(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) {
        ws.update_in(cx, |ws, window, cx| {
            let e = ws.entry_by_id(id).cloned().expect("entry");
            ws.open_entry(&e, false, window, cx);
        });
        cx.run_until_parked();
    }

    #[test]
    fn a_quick_connection_asks_first() {
        in_profile("workspace::who_view::tests::quick_asks");
    }

    /// Issue #465: a typed address without a user asks on a tab that has connected to nothing. What was typed on for
    /// a shell, its Enter included, neither fills the field nor answers.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_quick_connection_asks_first"]
    fn quick_asks(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 1);
        cx.update(|window, _| window.activate_window());
        let quick = |ws: &Entity<Workspace>, cx: &mut VisualTestContext, text: &str| {
            let target = connect::parse(text).expect("target");
            ws.update_in(cx, |ws, window, cx| {
                ws.open_quick(target, false, window, cx)
            });
            cx.run_until_parked();
        };
        quick(&ws, cx, "127.0.0.1:1");
        assert_eq!(typed(&ws, cx).as_deref(), Some(""), "asks");
        assert!(cx.debug_bounds("who-row").is_some(), "drawn");
        cx.simulate_keystrokes("r e b o o t enter");
        cx.run_until_parked();
        assert_eq!(
            typed(&ws, cx).as_deref(),
            Some(""),
            "typing ahead is dropped"
        );
        pause(cx);
        cx.simulate_keystrokes("b o b");
        assert_eq!(typed(&ws, cx).as_deref(), Some("bob"));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(user_of_last(&ws, cx), Some(Some("bob".into())));

        // A name in the address is an answer already; Esc leaves a tab that is not connected.
        quick(&ws, cx, "amy@127.0.0.1:1");
        assert_eq!(user_of_last(&ws, cx), Some(Some("amy".into())));
        quick(&ws, cx, "127.0.0.1:1");
        pause(cx);
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(typed(&ws, cx), None);
        assert_eq!(user_of_last(&ws, cx), None, "still not connected");

        // With the setting off it connects at once, as before.
        ws.update(cx, |ws, _| ws.ask_quick_user = false);
        quick(&ws, cx, "127.0.0.1:1");
        assert!(user_of_last(&ws, cx).is_some());
    }

    #[test]
    fn a_saved_session_that_asks() {
        in_profile("workspace::who_view::tests::saved_asks");
    }

    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_saved_session_that_asks"]
    fn saved_asks(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 1);
        cx.update(|window, _| window.activate_window());
        // PROD: Enter in the empty field takes nothing, the name must be typed.
        let prod = session(&ws, cx, "db-prod", Some("PROD"));
        open_saved(&ws, cx, &prod);
        pause(cx);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            typed(&ws, cx).as_deref(),
            Some(""),
            "not taken from Username"
        );
        cx.simulate_keystrokes("o p s enter");
        cx.run_until_parked();
        assert_eq!(user_of_last(&ws, cx), Some(Some("ops".into())));

        // Elsewhere the session's Username is what Enter means; the tab keeps the name that was given.
        let lab = session(&ws, cx, "lab", None);
        open_saved(&ws, cx, &lab);
        pause(cx);
        cx.simulate_keystrokes("a n n enter");
        cx.run_until_parked();
        assert_eq!(user_of_last(&ws, cx), Some(Some("ann".into())));
        let i = ws.read_with(cx, |ws, _| ws.tabs.len() - 1);
        ws.update_in(cx, |ws, window, cx| {
            ws.duplicate_tab_with(i, false, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(
            user_of_last(&ws, cx),
            Some(Some("ann".into())),
            "Duplicate doesn't ask"
        );
        // Reconnect: the same tab, the same name, though the session says root.
        let view = ws.read_with(cx, |ws, _| match &ws.tabs[i] {
            Tab::Terminal(t) => t.panes[0].view.clone(),
            _ => panic!("terminal"),
        });
        // Both of them: opening the session goes to a pane that is still connecting before it reconnects one.
        let all_down = |ws: &Workspace, cx: &App| {
            ws.tabs[i..].iter().all(|t| match t {
                Tab::Terminal(t) => t.panes[0].view.read(cx).link().is_down(),
                _ => true,
            })
        };
        let start = std::time::Instant::now();
        while !ws.read_with(cx, all_down) {
            assert!(start.elapsed() < Duration::from_secs(20), "refused");
            std::thread::sleep(Duration::from_millis(20));
            cx.run_until_parked();
        }
        open_saved(&ws, cx, &lab);
        view.read_with(cx, |v, _| {
            assert_eq!(v.link().attempts(), 1, "reconnected in place");
            assert!(matches!(v.identity(), Identity::Ssh(t) if t.user.as_deref() == Some("ann")));
        });
    }

    #[test]
    fn nothing_connects_it_in_bulk() {
        in_profile("workspace::who_view::tests::bulk");
    }

    /// "Open all" adds the tab and leaves it: no question comes up behind the user's back. A session edited while its
    /// question is up is asked for again, not answered for the other host.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by nothing_connects_it_in_bulk"]
    fn bulk(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 1);
        cx.update(|window, _| window.activate_window());
        let id = session(&ws, cx, "lab", None);
        ws.update_in(cx, |ws, window, cx| {
            ws.open_many(std::slice::from_ref(&id), window, cx)
        });
        cx.run_until_parked();
        assert_eq!(user_of_last(&ws, cx), None);
        assert_eq!(typed(&ws, cx), None, "no question until Connect");
        open_saved(&ws, cx, &id);
        assert_eq!(typed(&ws, cx).as_deref(), Some(""), "opened by hand: asks");
        pause(cx);
        cx.simulate_keystrokes("e v e");
        ws.update(cx, |ws, _| {
            let store = ws.store.as_mut().expect("store");
            let mut e = store.get(&id).cloned().expect("entry");
            e.port = Some(2);
            store.update(e).expect("update");
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(user_of_last(&ws, cx), None);
        assert_eq!(typed(&ws, cx).as_deref(), Some(""), "asked again");
    }

    #[test]
    fn a_paste_or_a_tab_switch_never_answers() {
        in_profile("workspace::who_view::tests::held");
    }

    /// Review ASK_USER_465 R2 M1, S1, S3: a paste inside the grace and the Enter after it do nothing; a question met
    /// again by switching tabs holds typing back again; a typed address of a PROD session is PROD.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_paste_or_a_tab_switch_never_answers"]
    fn held(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 1);
        cx.update(|window, cx| {
            crate::text_input::bind_keys(cx);
            window.activate_window();
        });
        let paste = crate::platform::key("cmd-v", "ctrl-v");
        let wait = |cx: &mut VisualTestContext, ms: u64| {
            cx.executor().advance_clock(Duration::from_millis(ms));
            cx.run_until_parked();
        };
        let quick = |save: bool, text: &str, cx: &mut VisualTestContext| {
            let target = connect::parse(text).expect("target");
            ws.update_in(cx, |ws, window, cx| ws.open_quick(target, save, window, cx));
            cx.run_until_parked();
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("hunter2".into()));
        quick(false, "127.0.0.1:1", cx);
        wait(cx, 400);
        cx.simulate_keystrokes(paste);
        assert_eq!(typed(&ws, cx).as_deref(), Some(""), "held");
        wait(cx, 300);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(user_of_last(&ws, cx), None, "nothing connected");
        assert_eq!(typed(&ws, cx).as_deref(), Some(""));
        wait(cx, 600);
        cx.simulate_keystrokes(paste);
        assert_eq!(
            typed(&ws, cx).as_deref(),
            Some("hunter2"),
            "on a quiet card"
        );

        // Away and back: the keys right after belong to what was there.
        ws.update_in(cx, |ws, window, cx| {
            let i = ws.tabs.len() - 1;
            ws.activate(0, window, cx);
            ws.activate(i, window, cx);
        });
        cx.simulate_keystrokes("l s enter");
        cx.run_until_parked();
        assert_eq!(typed(&ws, cx).as_deref(), Some("hunter2"));
        assert_eq!(user_of_last(&ws, cx), None);
        cx.simulate_keystrokes("escape");
        wait(cx, 600);

        // "Save and connect": saved with the name that is given; Esc saves nothing.
        let saved = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.saved_entries().len());
        let before = saved(cx);
        quick(true, "127.0.0.1:1", cx);
        wait(cx, 600);
        cx.simulate_keystrokes("escape");
        assert_eq!(saved(cx), before);
        quick(true, "127.0.0.1:1", cx);
        wait(cx, 600);
        cx.simulate_keystrokes("s u e enter");
        cx.run_until_parked();
        assert_eq!(user_of_last(&ws, cx), Some(Some("sue".into())));
        ws.read_with(cx, |ws, _| {
            let e = ws.saved_entries().last().expect("saved");
            assert_eq!((e.user.as_deref(), e.port), (Some("sue"), Some(1)));
        });
        assert_eq!(saved(cx), before + 1);

        // The address of a saved PROD session: Enter in the empty field takes nothing.
        session(&ws, cx, "db-prod", Some("PROD"));
        quick(false, "127.0.0.1:1", cx);
        wait(cx, 600);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(user_of_last(&ws, cx), None);
        assert_eq!(typed(&ws, cx).as_deref(), Some(""));
    }

    #[test]
    fn a_way_that_cannot_be_saved_is_kept_or_said() {
        in_profile("workspace::who_view::tests::way_kept");
    }

    /// BUG-219: an unsaved connection through a jump host is left out of a saved workspace, which says so, and Reopen
    /// closed tab brings it back with its jump host. Two sessions that ask in one tab are asked one after the other.
    #[gpui::test]
    #[ignore = "runs in a throw-away profile, started by a_way_that_cannot_be_saved_is_kept_or_said"]
    fn way_kept(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (ws, cx) = open(cx, 1);
        cx.update(|window, _| window.activate_window());
        let target = connect::parse("ssh -J bob@127.0.0.1:2 amy@127.0.0.1:1").expect("target");
        assert!(target.jump.is_some());
        ws.update_in(cx, |ws, window, cx| {
            ws.open_quick(target.clone(), false, window, cx)
        });
        cx.run_until_parked();
        assert_eq!(user_of_last(&ws, cx), Some(Some("amy".into())));
        let tab = |ws: &Workspace| ws.tabs.len() - 1;
        for closed_cold in [false, true] {
            ws.update_in(cx, |ws, window, cx| {
                let i = tab(ws);
                assert!(ws.saved_tab_of(&ws.tabs[i], true, cx).is_none());
                assert_eq!(ws.left_out(cx), if closed_cold { 2 } else { 1 });
                ws.remember_closed_tab(i, cx);
                ws.reopen_closed_tab(window, cx);
                match &ws.tabs[tab(ws)] {
                    Tab::Cold(t) => {
                        let q = t.ask.quick.as_ref().expect("the whole way");
                        assert_eq!(q.target.jump, target.jump, "{closed_cold}");
                        assert_eq!(q.target.user, target.user);
                    }
                    _ => panic!("comes back waiting"),
                }
            });
        }

        let two = [session(&ws, cx, "one", None), session(&ws, cx, "two", None)];
        ws.update_in(cx, |ws, window, cx| {
            let saved = SavedTab {
                panes: two
                    .iter()
                    .map(|id| SavedPane::session(id, "", None))
                    .collect(),
                ..SavedTab::default()
            };
            let t = ws.new_cold(saved, cx);
            let i = ws.push_tab(MAIN_STRIP, Tab::Cold(t));
            ws.activate(i, window, cx);
            ws.connect_cold(i, Why::Asked, window, cx);
        });
        let pane = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |ws, _| match ws.tabs.last() {
                Some(Tab::Cold(t)) => t.ask.who.as_ref().map(|q| q.pane),
                _ => None,
            })
        };
        assert_eq!(pane(cx), Some(0));
        pause(cx);
        cx.simulate_keystrokes("a n n enter");
        assert_eq!(pane(cx), Some(1));
        assert_eq!(user_of_last(&ws, cx), None, "nothing until both are known");
        // The first session is edited meanwhile: it is asked again after the second answer.
        ws.update(cx, |ws, _| {
            let store = ws.store.as_mut().expect("store");
            let mut e = store.get(&two[0]).cloned().expect("entry");
            e.port = Some(2);
            store.update(e).expect("update");
        });
        pause(cx);
        cx.simulate_keystrokes("b o b enter");
        assert_eq!(pane(cx), Some(0));
        pause(cx);
        cx.simulate_keystrokes("e v e enter");
        cx.run_until_parked();
        assert_eq!(user_of_last(&ws, cx), Some(Some("eve".into())));
    }
}
