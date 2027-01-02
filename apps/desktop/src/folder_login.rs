//! What a folder gives its sessions to sign in with (SESS-002), as a person meets it when connecting: the question on the
//! card of a tab that isn't connected yet, the note in a pane that signs in without it, and the lists that name each host.
//! What may be used is decided in `crates/sessions` and asked for through [`crate::place::signs`]; nothing here fills a
//! login into a session.

use super::workspaces_view::{ColdTab, Why};
use super::*;
use crate::who::BurstGuard;
use myxterm_l10n::{Modal, tr, trn};
use myxterm_sessions::{BecomeRoot, Offer, Op, Resolved, SignInWith, Source, State};
use myxterm_vault::ProviderKind;
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;

/// The question on a cold tab's card, for one of its panes.
pub(super) struct Question {
    pub pane: usize,
    /// Exactly what is shown. The answer counts for nothing else ([`Op::Agree`] refuses it when anything has changed).
    offer: Offer,
    lines: Modal<Vec<String>>,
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
    let names: Vec<String> = path.iter().map(|p| teams_words::plain(p)).collect();
    names.join(" / ")
}

/// The names of the saved logins, from one look at their index (never the keychain), taken when the first one is asked for.
/// A list, a form and a sheet keep one: a look per row or per picture would stop the window. Whoever keeps one takes a new
/// one when the logins change ([`Workspace::credentials_changed`]).
#[derive(Default)]
pub(crate) struct Logins(OnceCell<HashMap<String, Listed>>);

struct Listed {
    label: String,
    password: bool,
    /// The password manager its password is in.
    manager: Option<ProviderKind>,
}

#[cfg(test)]
thread_local! {
    /// How many times the index was read for a [`Logins`].
    pub(crate) static LOGIN_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Logins {
    /// Read now, for what is drawn later.
    pub(crate) fn read() -> Logins {
        let l = Logins::default();
        l.all();
        l
    }

    fn all(&self) -> &HashMap<String, Listed> {
        self.0.get_or_init(|| {
            #[cfg(test)]
            LOGIN_READS.with(|n| n.set(n.get() + 1));
            let Ok(store) = crate::credentials_view::open_store() else {
                return HashMap::new();
            };
            (store.list().iter())
                .map(|c| {
                    let listed = Listed {
                        label: c.label.clone(),
                        password: c.kind == myxterm_vault::Kind::Password,
                        manager: c.provider,
                    };
                    (c.id.clone(), listed)
                })
                .collect()
        })
    }

    /// The label of login `id`; `None`: it no longer exists.
    pub(crate) fn name(&self, id: &str) -> Option<&str> {
        self.all().get(id).map(|l| l.label.as_str())
    }

    /// The password manager that has the password of login `id` (VAULT-102).
    pub(crate) fn manager(&self, id: &str) -> Option<ProviderKind> {
        self.all().get(id)?.manager
    }

    /// The label for a list of what is agreed to: "ops (1Password)".
    pub(crate) fn with_manager(&self, id: &str) -> String {
        match self.manager(id) {
            Some(m) => format!("{} ({})", self.or_deleted(id), m.name()),
            None => self.or_deleted(id),
        }
    }

    /// The same for a list or a field that has to say something.
    pub(crate) fn or_deleted(&self, id: &str) -> String {
        self.name(id)
            .unwrap_or_else(|| tr!("(deleted login)"))
            .to_owned()
    }

    /// Ids and labels of those that sign in with a password, by label.
    pub(crate) fn passwords(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = (self.all().iter())
            .filter(|(_, l)| l.password)
            .map(|(id, l)| (id.clone(), l.label.clone()))
            .collect();
        out.sort_by_cached_key(|(id, label)| (label.to_lowercase(), id.clone()));
        out
    }
}

/// Text of a way to a host, for a question: all of it. What is too long even for that is said, never just cut off.
fn whole(text: &str) -> String {
    const MOST: usize = 1000;
    let more = text.chars().count().saturating_sub(MOST);
    if more == 0 {
        return myxterm_sync::names::plain(text, MOST);
    }
    let start: String = text.chars().take(MOST).collect();
    trn!(
        n = more,
        one = "{text}\u{2026} (and {n} more character)",
        other = "{text}\u{2026} (and {n} more characters)",
        text = myxterm_sync::names::plain(&start, MOST)
    )
}

/// "10.0.0.5, port 22, as ops, through gw1": the machine, who signs in and the whole way to it, for a question or a list.
/// `login`: the one that would sign in, whose user name counts when the session has none. `session` finds the session that a
/// remote desktop goes through.
pub(crate) fn leads_to(
    e: &Entry,
    login: Option<&str>,
    session: &dyn Fn(&str) -> Option<Entry>,
) -> String {
    let system = e.kind == Kind::Ssh && e.ssh.engine() == myxterm_sessions::Engine::System;
    let port = e.port.or(match e.kind {
        Kind::Ssh if !system => Some(22),
        Kind::Rdp => Some(myxterm_sessions::RDP_PORT),
        Kind::Rlogin => Some(e.rlogin.default_port()),
        Kind::Ssh => None,
        Kind::Telnet
        | Kind::Local
        | Kind::Serial
        | Kind::Vnc
        | Kind::Mosh
        | Kind::Web
        | Kind::Ftp
        | Kind::S3 => None,
    });
    let plain = teams_words::plain;
    // All of it: the end of a long name is the part that says whose it is.
    let host = whole(e.host.trim());
    let mut out = match port {
        Some(port) => tr!("{host}, port {port}", host = host, port = port),
        None => tr!("{host}, port from your ssh config", host = host),
    };
    let own = (e.user.as_deref().map(str::trim)).filter(|u| !u.is_empty());
    let read = login.map(crate::vault_io::cached);
    let user = own.map(str::to_owned).or_else(|| read.clone()??.username);
    if let Some(user) = user {
        out = tr!("{place}, as {user}", place = out, user = whole(&user));
    } else if let Some(None) = read {
        out = tr!("{place}, with the login's user name", place = out);
    }
    let mut way: Vec<String> = Vec::new();
    if let Some(id) = e.desktop.tunnel_via.as_deref() {
        way.push(match session(id) {
            Some(s) => format!("{} ({})", plain(&s.name), leads_to(&s, None, &|_| None)),
            None => tr!("a session that no longer exists").to_owned(),
        });
    }
    way.extend((e.desktop.gateway.as_ref()).map(|g| whole(&g.address())));
    way.extend(
        (e.jump.as_deref().map(str::trim))
            .filter(|j| !j.is_empty())
            .map(whole),
    );
    if !e.ssh.proxy_command.is_empty() {
        way.push(whole(&e.ssh.proxy_command.join(" ")));
    } else if let Some(p) = &e.ssh.proxy {
        way.push(format!("{}:{}", whole(&p.host), p.port));
    }
    if !way.is_empty() {
        out = tr!("{place}, through {way}", place = out, way = way.join(", "));
    }
    out
}

/// Why something that the session's folder has isn't used in this pane, as a sentence; `None`: there is nothing to say.
pub(crate) fn unused_text(signs: &Resolved, logins: &Logins) -> Option<String> {
    let name = |id: &str| logins.name(id).unwrap_or(tr!("(deleted)")).to_owned();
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
        && logins.name(id).is_none()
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

/// What a remote desktop says about a folder's login whose password is in a password manager; `None`: it isn't.
pub(crate) fn kept_in_a_manager(signs: &Resolved, logins: &Logins) -> Option<String> {
    let Source::Folder {
        path,
        value: SignInWith::Login(id),
        ..
    } = &signs.sign_in
    else {
        return None;
    };
    let manager = logins.manager(id)?;
    Some(tr!(
        "The password of the login \u{201c}{login}\u{201d} of the folder \u{201c}{folder}\u{201d} is in {manager}. Remote desktops can't get it from there yet: type the password.",
        login = logins.or_deleted(id),
        folder = folder_name(path),
        manager = manager.name()
    ))
}

/// Why the login that a person allowed for session `e` isn't used in a connection on `engine`: it was allowed for the
/// session's own engine ([`crate::place::signs_on`]). `None`: it is used, or there is none.
pub(crate) fn other_engine_text(e: &Entry, engine: myxterm_sessions::Engine) -> Option<String> {
    use myxterm_sessions::Engine;
    if e.kind != Kind::Ssh || e.ssh.engine() == engine {
        return None;
    }
    let Source::Folder {
        path,
        value: SignInWith::Login(id),
        state: State::Given,
    } = crate::place::signs(e).sign_in
    else {
        return None;
    };
    let (login, folder) = (Logins::default().or_deleted(&id), folder_name(&path));
    Some(match engine {
        Engine::Builtin => tr!(
            "The login \u{201c}{login}\u{201d} of the folder \u{201c}{folder}\u{201d} isn't used here: you allowed it for the system's OpenSSH, and this connection uses the built-in SSH engine, which may reach another computer. Type the password, or choose the built-in engine for this session.",
            login = login,
            folder = folder
        ),
        Engine::System => tr!(
            "The login \u{201c}{login}\u{201d} of the folder \u{201c}{folder}\u{201d} isn't used here: you allowed it for the built-in SSH engine, and this tab uses the system's OpenSSH, which may reach another computer. Open the session again to use it.",
            login = login,
            folder = folder
        ),
    })
}

/// Says in a pane that signs in as saved session `e` why its folder's login isn't used.
pub(super) fn add_note(view: &Entity<TerminalView>, e: &Entry, cx: &mut App) {
    if e.ssh.ask_sign_in {
        return;
    }
    // The built-in engine's own connection says it itself, in a tunnel too ([`crate::ssh_tab`]).
    let system = matches!(view.read(cx).identity(), Identity::Ssh(t) if !t.is_builtin());
    let other = system
        .then(|| other_engine_text(e, myxterm_sessions::Engine::System))
        .flatten();
    if let Some(text) = other.or_else(|| unused_text(&crate::place::signs(e), &Logins::default())) {
        view.update(cx, |v, cx| {
            v.add_note(myxterm_sshterm::NoteLevel::Info, text, cx)
        });
    }
}

/// The question in words: what the folder gives, and where it would go. A translation that nobody has reviewed yet comes
/// with its original: the answer decides where a password goes.
pub(crate) fn question(
    e: &Entry,
    offer: &Offer,
    signs: &Resolved,
    prod: bool,
    session: &dyn Fn(&str) -> Option<Entry>,
) -> Modal<Vec<String>> {
    let logins = Logins::default();
    myxterm_l10n::modal(|| question_lines(e, offer, signs, prod, &logins, session))
}

fn question_lines(
    e: &Entry,
    offer: &Offer,
    signs: &Resolved,
    prod: bool,
    logins: &Logins,
    session: &dyn Fn(&str) -> Option<Entry>,
) -> Vec<String> {
    let place = leads_to(e, offer.credential.as_deref(), session);
    let mut out = Vec::new();
    if let (Some(id), Source::Folder { path, .. }) = (&offer.credential, &signs.sign_in) {
        out.push(tr!(
            safety,
            "The folder \u{201c}{folder}\u{201d} gives this session the login \u{201c}{login}\u{201d}.",
            folder = folder_name(path),
            login = logins.or_deleted(id)
        ));
    }
    let root = offer.root.and_then(BecomeRoot::command);
    if let (Some(command), Source::Folder { path, .. }) = (root, &signs.root) {
        out.push(tr!(
            safety,
            "The folder \u{201c}{folder}\u{201d} runs \u{201c}{command}\u{201d} after sign-in, to become root.",
            folder = folder_name(path),
            command = command
        ));
    }
    if prod {
        out.push(tr!(safety, "This is PROD. Check the host before you answer.").to_owned());
    }
    // VAULT-102: the yes starts another program, so the question says where the password comes from.
    let manager = (offer.credential.as_deref()).and_then(|id| logins.manager(id));
    let reach = managers_reach(e);
    if let Some(m) = manager.filter(|_| !reach) {
        out.push(tr!(
            safety,
            "Its password is in {manager}. MyXterm can't get it from there for this session yet: you type it.",
            manager = m.name()
        ));
    }
    out.push(if let Some(m) = manager.filter(|_| reach) {
        tr!(
            safety,
            "Get its password from {manager} and send it to {place}? MyXterm hasn't used it there yet.",
            manager = m.name(),
            place = place
        )
    } else if offer.credential.is_some() {
        tr!(
            safety,
            "Send its password to {place}? MyXterm hasn't used it there yet.",
            place = place
        )
    } else {
        tr!(
            safety,
            "Run it on {place}? MyXterm hasn't done that there yet.",
            place = place
        )
    });
    if by_ssh_config(e) {
        out.push(
            tr!(
                safety,
                "This session uses the system's OpenSSH: your ssh config can lead it elsewhere."
            )
            .to_owned(),
        );
    }
    out
}

/// Whether a sign-in of session `e` can get a password from a password manager: the built-in SSH engine's only so far.
pub(crate) fn managers_reach(e: &Entry) -> bool {
    crate::ssh_tab::managers_work()
        && e.kind == Kind::Ssh
        && e.ssh.engine() == myxterm_sessions::Engine::Builtin
}

/// The system's ssh reads its own config: what the session says may not be where it goes.
fn by_ssh_config(e: &Entry) -> bool {
    e.kind == Kind::Ssh && e.ssh.engine() == myxterm_sessions::Engine::System
}

/// The same warning once above a list, for the sessions in it that it is about.
pub(super) fn ssh_config_line<'a>(listed: impl Iterator<Item = &'a Entry>) -> Option<String> {
    let n = listed.filter(|e| by_ssh_config(e)).count();
    (n > 0).then(|| {
        trn!(
            safety,
            n = n,
            one = "{n} session in the list uses the system's OpenSSH: your ssh config can lead it elsewhere than the list says.",
            other = "{n} sessions in the list use the system's OpenSSH: your ssh config can lead them elsewhere than the list says."
        )
    })
}

pub(super) fn answer_label(a: Answer) -> &'static str {
    match a {
        Answer::Use => tr!(button, ctx = "folder's login", "Use it"),
        Answer::NotNow => tr!(button, ctx = "folder's login", "Not now"),
        Answer::Never => tr!(button, ctx = "folder's login", "Never for this session"),
    }
}

/// Lines that name each session with its host, port and route, one login after another: what "Use the login for these" is
/// about. The place comes first: a name may come from somebody else and look like one.
pub(super) fn list_lines(store: &Store, offers: &[Offer], logins: &Logins) -> Vec<String> {
    let by_id: HashMap<&str, &Entry> = (store.entries().iter())
        .map(|e| (e.id.as_str(), e))
        .collect();
    let session = |id: &str| by_id.get(id).map(|e| (*e).clone());
    let listed = || offers.iter().filter_map(|o| by_id.get(o.id.as_str()));
    let mut groups: Vec<(Option<String>, Vec<String>)> = Vec::new();
    for o in offers {
        let Some(e) = by_id.get(o.id.as_str()) else {
            continue;
        };
        let mut place = leads_to(e, o.credential.as_deref(), &session);
        if let Some(command) = o.root.and_then(BecomeRoot::command) {
            place = tr!(
                "{session}, then {command}",
                session = place,
                command = command
            );
        }
        let line = tr!(
            "{place} (session \u{201c}{name}\u{201d})",
            place = place,
            name = teams_words::plain(&e.name)
        );
        match groups.iter_mut().find(|(l, _)| *l == o.credential) {
            Some((_, lines)) => lines.push(line),
            None => groups.push((o.credential.clone(), vec![line])),
        }
    }
    let mut out: Vec<String> = ssh_config_line(listed().copied()).into_iter().collect();
    for (login, lines) in groups {
        out.push(match login {
            Some(id) => trn!(
                n = lines.len(),
                one = "The login \u{201c}{login}\u{201d} of its folder hasn't been used for {n} session yet:",
                other = "The login \u{201c}{login}\u{201d} of their folder hasn't been used for {n} sessions yet:",
                login = logins.with_manager(&id)
            ),
            None => tr!("Become root as the folder says, not done there yet:").to_owned(),
        });
        out.extend(lines);
    }
    out
}

/// The sessions that an operation of the tree moves, as they were before it: what a move changes about signing in is said.
pub(super) struct Moved {
    ids: Vec<String>,
    offers: Vec<Offer>,
    logins: usize,
}

impl Moved {
    /// `None`: it moves nothing, or no folder has a sign-in.
    pub(super) fn before(op: &Op, store: &Store) -> Option<Moved> {
        fn ids(op: &Op, store: &Store, out: &mut Vec<String>) {
            match op {
                Op::Move { ids, .. } | Op::Arrange { ids, .. } => out.extend(ids.iter().cloned()),
                Op::MoveFolder { path, .. } | Op::Ungroup(path) => {
                    out.extend(store.in_folder(path));
                }
                Op::Batch(ops) => ops.iter().for_each(|op| ids_of(op, store, out)),
                _ => {}
            }
        }
        use ids as ids_of;
        if store.folder_sign_ins().is_empty() {
            return None;
        }
        let mut found = Vec::new();
        ids(op, store, &mut found);
        if found.is_empty() {
            return None;
        }
        Some(Moved {
            offers: store.offers_of(found.iter().map(String::as_str)),
            logins: Self::logins(&found, store),
            ids: found,
        })
    }

    /// How many get a login from a folder, allowed or not.
    fn logins(ids: &[String], store: &Store) -> usize {
        let ids: std::collections::HashSet<&str> = ids.iter().map(String::as_str).collect();
        (store.entries().iter())
            .filter(|e| ids.contains(e.id.as_str()))
            .filter(|e| {
                let from = store.resolve(e).sign_in;
                matches!(
                    from,
                    Source::Folder {
                        value: SignInWith::Login(_),
                        ..
                    }
                )
            })
            .count()
    }

    /// What to add to the operation's own sentence, and the sessions that can use what their new folder has.
    pub(super) fn after(self, store: &Store) -> (String, Vec<String>) {
        let new: Vec<String> = (store.offers_of(self.ids.iter().map(String::as_str)))
            .into_iter()
            .filter(|o| !self.offers.contains(o))
            .map(|o| o.id)
            .collect();
        let gone = self.logins.saturating_sub(Self::logins(&self.ids, store));
        let mut hint = String::new();
        if !new.is_empty() {
            hint.push(' ');
            hint += &trn!(
                n = new.len(),
                one = "{n} session can sign in with what its new folder has. MyXterm asks before the first use.",
                other = "{n} sessions can sign in with what their new folder has. MyXterm asks before the first use."
            );
        }
        if gone > 0 {
            hint.push(' ');
            hint += &trn!(
                n = gone,
                one = "{n} session no longer gets a login from its folder.",
                other = "{n} sessions no longer get a login from their folder."
            );
        }
        (hint, new)
    }
}

impl Workspace {
    /// The toast of a move, with the way to the list of what may be allowed for these sessions.
    pub(super) fn offer_in_toast(&mut self, toast: u64, seq: u64, ids: Vec<String>) {
        if let Some(t) = self.toasts.iter_mut().find(|t| t.id == toast) {
            t.actions.push(toasts::ToastAction::UseFolders(seq));
            self.tree.moved_in = (seq, ids);
        }
    }

    /// What "Open all" can ask about at once: never PROD nor what leads to a PROD session's machine, which ask in their own
    /// tabs, no login that was deleted, and no host that a login's own list leaves out, as far as it was read in this run (the broker refuses those anyway).
    pub(super) fn offers_to_list(&self, ids: &[String]) -> Vec<Offer> {
        let Some(store) = &self.store else {
            return Vec::new();
        };
        let offers = store.offers_of(ids.iter().map(String::as_str));
        if offers.is_empty() {
            return offers;
        }
        let logins = Logins::default();
        let prod = crate::place::ProdPlaces::of(store.entries());
        let session = |id: &str| store.get(id).cloned();
        (offers.into_iter())
            .filter(|o| !o.prod)
            .filter(|o| !(store.get(&o.id)).is_some_and(|e| prod.leads(e, &session)))
            .filter(|o| {
                let login = (o.credential.as_deref()).and_then(crate::vault_io::cached);
                login.is_none_or(|c| {
                    (store.get(&o.id)).is_some_and(|e| c.allows_host(e.host.trim()))
                })
            })
            .filter(|o| (o.credential.as_deref()).is_none_or(|id| logins.name(id).is_some()))
            .collect()
    }

    /// "Use it and open": the tabs open only when the agreement is saved.
    pub(super) fn open_with_login(
        &mut self,
        ids: &[String],
        offers: Vec<Offer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.folder_agree(offers, false) {
            Ok(()) => self.open_many(ids, window, cx),
            Err(why) => {
                self.banner = Some(tr!("Nothing was opened: {why}", why = why));
                cx.notify();
            }
        }
    }

    /// What signs a saved session in, from the list this window shows: for display, and to decide what waits for a person.
    /// Whatever connects asks [`crate::place::signs`].
    pub(super) fn signs_shown(&self, e: &Entry) -> Resolved {
        self.store
            .as_ref()
            .map_or_else(|| Resolved::own(e), |s| s.resolve(e))
    }

    /// Whether `e` is PROD, or a PROD session is on its machine or on its way: then it is asked about by itself.
    pub(super) fn leads_to_prod(&self, e: &Entry) -> bool {
        let session = |id: &str| self.saved_entry(id).cloned();
        crate::place::ProdPlaces::of(self.saved_entries()).leads(e, &session)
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
        e.kind == Kind::Ssh && self.offer_to_show(&e.id, &Logins::default()).is_some()
    }

    /// Reads the records of the logins in `offers` that nobody has read in this run, away from this thread, then calls `then`.
    /// They say whose name signs in and which hosts a login is for; no secret is among it. A question is on screen before
    /// that and says what it doesn't know yet. When they can't be read, it stays as it is.
    pub(super) fn read_offered<'a>(
        &self,
        offers: impl Iterator<Item = &'a Offer>,
        window: &Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let mut ids: Vec<String> = offers
            .filter_map(|o| o.credential.clone())
            .filter(|id| !crate::vault_io::is_cached(id))
            .collect();
        ids.sort();
        ids.dedup();
        if ids.is_empty() {
            return;
        }
        let read = crate::vault_io::spawn(move || crate::vault_io::read_details_blocking(&ids));
        // Answered in the window it was asked in, or in the main one when that has closed.
        let win = self.strips[self.strip_in(window)].win;
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(())) = read.await {
                let _ = this.update(cx, |ws, cx| ws.in_strip(win, cx, then));
            }
        })
        .detach();
    }

    /// The words of `offer`'s question, from the state it was made from.
    fn folder_lines(&self, offer: &Offer) -> Option<Modal<Vec<String>>> {
        let e = self.saved_entry(&offer.id)?;
        let session = |id: &str| self.saved_entry(id).cloned();
        let (prod, signs) = (self.leads_to_prod(e), self.signs_shown(e));
        Some(question(e, offer, &signs, prod, &session))
    }

    /// The login's record was read: the question of tab `key` names the user.
    fn folder_lines_again(&mut self, key: u64, cx: &mut Context<Self>) {
        let asked = |ws: &Self| match ws.tab_index(key).and_then(|i| ws.tabs.get(i)) {
            Some(Tab::Cold(t)) => t.ask.folder.as_ref().map(|q| q.offer.clone()),
            _ => None,
        };
        // Of something that has changed since, the words stay: the answer is refused.
        let lines = asked(self)
            .filter(|o| self.folder_offer(&o.id).as_ref() == Some(o))
            .and_then(|o| self.folder_lines(&o));
        if let Some(lines) = lines
            && let Some(Tab::Cold(t)) = self.tab_index(key).and_then(|i| self.tabs.get_mut(i))
            && let Some(q) = &mut t.ask.folder
        {
            q.lines = lines;
            cx.notify();
        }
    }

    /// An offer that can be answered: a login that was deleted can't, its pane says so.
    pub(super) fn offer_to_show(&self, id: &str, logins: &Logins) -> Option<Offer> {
        self.folder_offer(id).filter(|o| {
            o.credential
                .as_deref()
                .is_none_or(|c| logins.name(c).is_some())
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
        let logins = Logins::default();
        let found = t.saved.panes.iter().enumerate().find_map(|(j, p)| {
            let id = p
                .session
                .as_deref()
                .filter(|id| !t.moves.contains_key(*id))?;
            self.saved_entry(id).filter(|e| e.kind == Kind::Ssh)?;
            let offer = self.offer_to_show(id, &logins)?;
            if t.ask.not_now.get(&j) == Some(&offer) {
                return None;
            }
            let lines = self.folder_lines(&offer)?;
            Some((j, offer, lines))
        });
        let Some((pane, offer, lines)) = found else {
            return false;
        };
        let key = t.uid;
        self.read_offered(std::iter::once(&offer), window, cx, move |ws, _, cx| {
            ws.folder_lines_again(key, cx)
        });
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
                    .when(on, |d| d.shadow(theme::focus_ring_inside()))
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
                .children(q.lines.text.iter().cloned().map(line))
                .children((q.lines.original.clone()).map(|o| lang::original_block(None, o)))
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
