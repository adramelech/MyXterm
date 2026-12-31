//! What a folder gives its sessions to sign in with (SESS-002), as a person meets it when connecting: the question on the
//! card of a tab that isn't connected yet, the note in a pane that signs in without it, and the lists that name each host.
//! What may be used is decided in `crates/sessions` and asked for through [`crate::place::signs`]; nothing here fills a
//! login into a session.

use super::workspaces_view::{ColdTab, Why};
use super::*;
use crate::who::BurstGuard;
use myxterm_l10n::{tr, trn};
use myxterm_sessions::{BecomeRoot, Offer, Op, Resolved, SignInWith, Source, State};
use std::cell::RefCell;
use std::collections::HashMap;

/// The question on a cold tab's card, for one of its panes.
pub(super) struct Question {
    pub pane: usize,
    /// Exactly what is shown. The answer counts for nothing else ([`Op::Agree`] refuses it when anything has changed).
    offer: Offer,
    lines: Vec<String>,
    guard: RefCell<BurstGuard>,
    buttons: [FocusHandle; ANSWERS.len()],
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Answer {
    Use,
    /// Not this time: the password is typed.
    NotNow,
    /// The session signs in on its own from now on.
    Never,
}

const ANSWERS: [Answer; 3] = [Answer::Use, Answer::NotNow, Answer::Never];

impl Question {
    /// The tab came to the front again: typing may be meant for what was there.
    pub fn restart(&self, now: std::time::Instant) {
        *self.guard.borrow_mut() = BurstGuard::new(now);
    }

    pub fn has_focus(&self, window: &Window) -> bool {
        self.buttons.iter().any(|b| b.is_focused(window))
    }

    /// Tab from the card or one of the buttons: `None` is the card itself.
    pub fn next(&self, back: bool, window: &Window) -> Option<FocusHandle> {
        let n = self.buttons.len() + 1;
        let at = (self.buttons.iter())
            .position(|b| b.is_focused(window))
            .map_or(0, |i| i + 1);
        let to = if back { at + n - 1 } else { at + 1 } % n;
        to.checked_sub(1).map(|i| self.buttons[i].clone())
    }
}

/// A folder's name in a sentence.
pub(crate) fn folder_name(path: &[String]) -> String {
    path.join(" / ")
}

/// The label of a saved login; `None`: it no longer exists. Reads the index only.
pub(crate) fn login_name(id: &str) -> Option<String> {
    let store = crate::credentials_view::open_store().ok()?;
    store.get(id).map(|c| c.label.clone())
}

/// "10.0.0.5, port 22, through gw1": the machine and the whole way to it, for a question or a list. `sessions` finds the
/// session that a remote desktop goes through.
pub(crate) fn leads_to(e: &Entry, session: &dyn Fn(&str) -> Option<Entry>) -> String {
    let system = e.kind == Kind::Ssh && e.ssh.engine() == myxterm_sessions::Engine::System;
    let port = e.port.or(match e.kind {
        Kind::Ssh if !system => Some(22),
        Kind::Rdp => Some(myxterm_sessions::RDP_PORT),
        _ => None,
    });
    let plain = teams_words::plain;
    // All of it: the end of a long name is the part that says whose it is.
    let host = myxterm_sync::names::plain(e.host.trim(), 255);
    let mut out = match port {
        Some(port) => tr!("{host}, port {port}", host = host, port = port),
        None => tr!("{host}, port from your ssh config", host = host),
    };
    let mut way: Vec<String> = Vec::new();
    if let Some(id) = e.desktop.tunnel_via.as_deref() {
        way.push(match session(id) {
            Some(s) => format!("{} ({})", plain(&s.name), leads_to(&s, &|_| None)),
            None => tr!("a session that no longer exists").to_owned(),
        });
    }
    way.extend((e.desktop.gateway.as_ref()).map(|g| plain(&g.address())));
    way.extend(
        (e.jump.as_deref().map(str::trim))
            .filter(|j| !j.is_empty())
            .map(plain),
    );
    if !e.ssh.proxy_command.is_empty() {
        way.push(plain(&e.ssh.proxy_command.join(" ")));
    } else if let Some(p) = &e.ssh.proxy {
        way.push(format!("{}:{}", plain(&p.host), p.port));
    }
    if !way.is_empty() {
        out = tr!("{place}, through {way}", place = out, way = way.join(", "));
    }
    out
}

/// Why something that the session's folder has isn't used in this pane, as a sentence; `None`: there is nothing to say.
pub(crate) fn unused_text(signs: &Resolved) -> Option<String> {
    let name = |id: &str| login_name(id).unwrap_or_else(|| tr!("(deleted)").to_owned());
    if let Some((path, id, state)) = signs.unused_login() {
        let (login, folder) = (name(id), folder_name(path));
        return Some(match state {
            State::TeamFirst => tr!(
                "The login \u{201c}{login}\u{201d} of the folder \u{201c}{folder}\u{201d} isn't used: your team's question about this session has to be answered first.",
                login = login,
                folder = folder
            ),
            State::SharedWithGateway => tr!(
                "The login \u{201c}{login}\u{201d} of the folder \u{201c}{folder}\u{201d} isn't used: this session gives its password to its Remote Desktop Gateway as well.",
                login = login,
                folder = folder
            ),
            State::Waits | State::Given => tr!(
                "The login \u{201c}{login}\u{201d} of the folder \u{201c}{folder}\u{201d} isn't used: you haven't allowed it for this host yet. Open the session from Hosts to be asked.",
                login = login,
                folder = folder
            ),
        });
    }
    if let Source::Folder {
        path,
        value: SignInWith::Login(id),
        ..
    } = &signs.sign_in
        && login_name(id).is_none()
    {
        return Some(tr!(
            "The login of the folder \u{201c}{folder}\u{201d} no longer exists. Type the password.",
            folder = folder_name(path)
        ));
    }
    match &signs.root {
        Source::Folder { path, value, state } if *state != State::Given => {
            value.command().map(|command| {
                tr!(
                    "\u{201c}{command}\u{201d} of the folder \u{201c}{folder}\u{201d} isn't run: you haven't allowed it for this host yet.",
                    command = command,
                    folder = folder_name(path)
                )
            })
        }
        _ => None,
    }
}

/// Says in a pane that signs in as saved session `e` why its folder's login isn't used.
pub(super) fn add_note(view: &Entity<TerminalView>, e: &Entry, cx: &mut App) {
    if e.ssh.ask_sign_in {
        return;
    }
    if let Some(text) = unused_text(&crate::place::signs(e)) {
        view.update(cx, |v, cx| {
            v.add_note(myxterm_sshterm::NoteLevel::Info, text, cx)
        });
    }
}

/// The question in words: what the folder gives, and where it would go.
pub(crate) fn question(e: &Entry, offer: &Offer, signs: &Resolved, place: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let (Some(id), Source::Folder { path, .. }) = (&offer.credential, &signs.sign_in) {
        out.push(tr!(
            "The folder \u{201c}{folder}\u{201d} gives this session the login \u{201c}{login}\u{201d}.",
            folder = folder_name(path),
            login = login_name(id).unwrap_or_default()
        ));
    }
    let root = offer.root.and_then(BecomeRoot::command);
    if let (Some(command), Source::Folder { path, .. }) = (root, &signs.root) {
        out.push(tr!(
            "The folder \u{201c}{folder}\u{201d} runs \u{201c}{command}\u{201d} after sign-in, to become root.",
            folder = folder_name(path),
            command = command
        ));
    }
    out.push(if offer.credential.is_some() {
        tr!(
            "Send its password to {place}? MyXterm hasn't used it there yet.",
            place = place
        )
    } else {
        tr!(
            "Run it on {place}? MyXterm hasn't done that there yet.",
            place = place
        )
    });
    if e.kind == Kind::Ssh && e.ssh.engine() == myxterm_sessions::Engine::System {
        out.push(
            tr!("This session uses the system's OpenSSH: your ssh config can lead it elsewhere.")
                .to_owned(),
        );
    }
    out
}

pub(super) fn answer_label(a: Answer) -> &'static str {
    match a {
        Answer::Use => tr!(button, ctx = "folder's login", "Use it"),
        Answer::NotNow => tr!(button, ctx = "folder's login", "Not now"),
        Answer::Never => tr!(button, ctx = "folder's login", "Never for this session"),
    }
}

/// Lines that name each session with its host, port and route, one login after another: what "Use the login for these" is
/// about.
pub(super) fn list_lines(store: &Store, offers: &[Offer]) -> Vec<String> {
    let session = |id: &str| store.get(id).cloned();
    let mut logins: Vec<(Option<String>, Vec<String>)> = Vec::new();
    for o in offers {
        let Some(e) = store.get(&o.id) else { continue };
        let mut line = format!(
            "{} \u{b7} {}",
            teams_words::plain(&e.name),
            leads_to(e, &session)
        ); // l10n: not-ui a name and its place
        if let Some(command) = o.root.and_then(BecomeRoot::command) {
            line = tr!(
                "{session}, then {command}",
                session = line,
                command = command
            );
        }
        match logins.iter_mut().find(|(l, _)| *l == o.credential) {
            Some((_, lines)) => lines.push(line),
            None => logins.push((o.credential.clone(), vec![line])),
        }
    }
    let mut out = Vec::new();
    for (login, lines) in logins {
        out.push(match login {
            Some(id) => trn!(
                n = lines.len(),
                one = "The login \u{201c}{login}\u{201d} of its folder hasn't been used for {n} session yet:",
                other = "The login \u{201c}{login}\u{201d} of their folder hasn't been used for {n} sessions yet:",
                login = login_name(&id).unwrap_or_default()
            ),
            None => tr!("Become root as the folder says, not done there yet:").to_owned(),
        });
        out.extend(lines);
    }
    out
}

impl Workspace {
    /// What signs a saved session in, from the list this window shows: for display, and to decide what waits for a person.
    /// Whatever connects asks [`crate::place::signs`].
    pub(super) fn signs_shown(&self, e: &Entry) -> Resolved {
        self.store
            .as_ref()
            .map_or_else(|| Resolved::own(e), |s| s.resolve(e))
    }

    /// What the person has to agree to before session `id` takes it from its folder.
    pub(super) fn folder_offer(&self, id: &str) -> Option<Offer> {
        self.store.as_ref()?.offer(id)
    }

    /// Keeps the person's yes. `Ok` only when it is on disk; anything that changed since `offers` was shown refuses all of it.
    pub(super) fn folder_agree(&mut self, offers: Vec<Offer>, prod: bool) -> Result<(), String> {
        let store = (self.store.as_mut())
            .ok_or_else(|| tr!("Saved sessions are unavailable").to_owned())?;
        (store.apply(Op::Agree { offers, prod }))
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// "Never for this session": it signs in on its own from now on, whatever its folder has.
    pub(super) fn folder_never(&mut self, offer: &Offer) -> Result<(), String> {
        let store = (self.store.as_mut())
            .ok_or_else(|| tr!("Saved sessions are unavailable").to_owned())?;
        let mut e = store
            .get(&offer.id)
            .cloned()
            .ok_or_else(|| tr!("the session no longer exists").to_owned())?;
        e.own.sign_in |= offer.credential.is_some();
        e.own.root |= offer.root.is_some();
        store.update(e).map(|_| ()).map_err(|e| e.to_string())
    }

    /// Whether an SSH session has something to ask before it opens. A remote desktop asks on its own sign-in card.
    pub(super) fn folder_asks(&self, e: &Entry) -> bool {
        e.kind == Kind::Ssh && self.offer_to_show(&e.id).is_some()
    }

    /// An offer that can be answered: a login that was deleted can't, its pane says so.
    pub(super) fn offer_to_show(&self, id: &str) -> Option<Offer> {
        self.folder_offer(id).filter(|o| {
            o.credential
                .as_deref()
                .is_none_or(|c| login_name(c).is_some())
        })
    }

    /// Puts the first open question of cold tab `i` on its card. Nothing has connected and nothing does until it is
    /// answered. Only for a person who asked to connect.
    pub(super) fn ask_folder(
        &mut self,
        i: usize,
        focus: bool,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(Tab::Cold(t)) = self.tabs.get(i) else {
            return false;
        };
        let found = t.saved.panes.iter().enumerate().find_map(|(j, p)| {
            let id = p
                .session
                .as_deref()
                .filter(|id| !t.moves.contains_key(*id))?;
            let e = self.saved_entry(id).filter(|e| e.kind == Kind::Ssh)?;
            let offer = self.offer_to_show(id)?;
            (t.ask.not_now.get(&j) != Some(&offer)).then(|| {
                // From the state the offer was made from.
                let place = leads_to(e, &|id| self.saved_entry(id).cloned());
                let lines = question(e, &offer, &self.signs_shown(e), &place);
                (j, offer, lines)
            })
        });
        let Some((pane, offer, lines)) = found else {
            return false;
        };
        let question = Question {
            pane,
            offer,
            lines,
            guard: RefCell::new(BurstGuard::new(cx.background_executor().now())),
            buttons: ANSWERS.map(|_| cx.focus_handle()),
            error,
        };
        if let Some(Tab::Cold(t)) = self.tabs.get_mut(i) {
            t.ask.folder = Some(question);
            if focus {
                // On the card, not on an answer: none is chosen for the person.
                window.focus(&t.body_focus, cx);
            }
        }
        cx.notify();
        true
    }

    pub(super) fn answer_folder(
        &mut self,
        key: u64,
        answer: Answer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(i) = self.tab_index(key) else { return };
        let Some(Tab::Cold(t)) = self.tabs.get_mut(i) else {
            return;
        };
        let Some(q) = t.ask.folder.take() else { return };
        cx.notify();
        let done = if self.folder_offer(&q.offer.id).as_ref() != Some(&q.offer) {
            Err(tr!(
                "The session has changed since you were asked, so nothing was saved. Look again."
            )
            .to_owned())
        } else {
            match answer {
                Answer::Use => {
                    let prod = q.offer.prod;
                    self.folder_agree(vec![q.offer.clone()], prod)
                }
                Answer::Never => self.folder_never(&q.offer),
                Answer::NotNow => Ok(()),
            }
        };
        if let Err(why) = done {
            if !self.ask_folder(i, true, Some(why.clone()), window, cx) {
                // There is nothing to ask any more: Connect is pressed again.
                if let Some(Tab::Cold(t)) = self.tabs.get_mut(i) {
                    if let Some(e) = t.errors.get_mut(q.pane) {
                        *e = Some(why);
                    }
                    t.ready_asked = false;
                    window.focus(&t.connect_focus, cx);
                }
            }
            return;
        }
        if let Some(Tab::Cold(t)) = self.tabs.get_mut(i) {
            if answer == Answer::NotNow {
                t.ask.not_now.insert(q.pane, q.offer);
            }
            // The login wasn't among the records read before.
            t.logins_read = false;
        }
        self.connect_cold(i, Why::Asked, window, cx);
        // As after the "shared input" button: only a question carries it on.
        if let Some(Tab::Cold(t)) = self.tab_index(key).and_then(|i| self.tabs.get_mut(i))
            && t.ask.who.is_none()
            && t.ask.folder.is_none()
        {
            t.ready_asked = false;
        }
    }

    /// Capture phase on the card, with a question up: typing meant for a shell never presses an answer.
    pub(super) fn folder_key(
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
        let Some(q) = &t.ask.folder else { return };
        if k.modifiers.platform || k.modifiers.control {
            q.guard.borrow_mut().chord(now);
            return;
        }
        if !q.guard.borrow_mut().key(now, &k.key, ev.is_held) {
            window.prevent_default();
            cx.stop_propagation();
        } else if k.key == "escape" && !k.modifiers.modified() {
            if let Some(Tab::Cold(t)) = self.tab_index(key).and_then(|i| self.tabs.get_mut(i)) {
                t.ask.folder = None;
                t.ask.not_now.clear();
                t.ready_asked = false;
                window.focus(&t.connect_focus, cx);
            }
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// The question under its pane's row of the card.
    pub(super) fn folder_question_row(
        &self,
        t: &ColdTab,
        j: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let q = t.ask.folder.as_ref().filter(|q| q.pane == j)?;
        let key = t.uid;
        let mut buttons = div().pt_1().flex().flex_wrap().gap_2();
        for (i, a) in ANSWERS.into_iter().enumerate() {
            let focus = &q.buttons[i];
            let on = focus.is_focused(window);
            let id = ["folder-use", "folder-not-now", "folder-never"][i];
            buttons = buttons.child(
                Self::button_kind(id, "", answer_label(a), ButtonKind::Secondary)
                    .debug_selector(move || id.into())
                    .track_focus(focus)
                    .when(on, |d| d.shadow(theme::focus_ring()))
                    .on_click(cx.listener(move |ws, ev: &gpui::ClickEvent, window, cx| {
                        // The keyboard answers below, and a click may be aimed at what was there before.
                        let now = cx.background_executor().now();
                        let counts = matches!(
                            ws.tab_index(key).and_then(|i| ws.tabs.get(i)),
                            Some(Tab::Cold(t)) if (t.ask.folder.as_ref())
                                .is_some_and(|q| !ev.is_keyboard() && q.guard.borrow().click(now))
                        );
                        if counts {
                            ws.answer_folder(key, a, window, cx);
                        }
                    }))
                    .on_key_down(cx.listener(move |ws, ev: &KeyDownEvent, window, cx| {
                        if matches!(ev.keystroke.key.as_str(), "enter" | "space")
                            && !ev.keystroke.modifiers.modified()
                            && !ev.is_held
                        {
                            ws.answer_folder(key, a, window, cx);
                            cx.stop_propagation();
                        }
                    })),
            );
        }
        let line = |text: String| {
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .child(text)
        };
        Some(
            div()
                .debug_selector(|| "folder-row".into())
                .pt_2()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .children(q.lines.iter().cloned().map(line))
                .when_some(q.error.clone(), |d, e| {
                    d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon("warning", 14.0, color::WARN))
                            .child(div().flex_1().min_w_0().child(line(e))),
                    )
                })
                .child(buttons),
        )
    }
}

/// What a cold tab's panes were told "not now" about, for the connect that follows.
pub(super) type NotNow = HashMap<usize, Offer>;

#[cfg(test)]
#[path = "folder_login_tests.rs"]
mod tests;
