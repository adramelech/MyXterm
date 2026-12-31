//! The card of a password that comes from a password manager while signing in (VAULT-102): one card, whose words follow
//! [`myxterm_vault::at_sign_in`]. It never says a program's own words as ours: they are only in a folded frame of their own.

use super::*;
use myxterm_sshterm::ManagerCard;
use myxterm_vault::ProviderKind;
use myxterm_vault::at_sign_in::{Choice, Phase, Stop};

/// The state of a manager's card; `None` for every other card.
pub(super) fn of(ask: &Ask) -> Option<&ManagerCard> {
    match ask {
        Ask::Manager(m) => Some(m),
        _ => None,
    }
}

/// MyXterm only waits for the program: the card is news, not a question.
pub(super) fn only_works(ask: &Ask) -> bool {
    of(ask).is_some_and(|m| !m.at.wants_a_person())
}

/// The name of its masked field, where it has one: the password of a database, or Bitwarden's session key.
pub(super) fn field_name(ask: &Ask) -> Option<&'static str> {
    of(ask).and_then(name_of)
}

fn name_of(m: &ManagerCard) -> Option<&'static str> {
    if matches!(m.at.phase(), Phase::DatabasePassword { .. }) {
        Some(tr!(ctx = "sign-in card", "Password of the database"))
    } else if m.at.takes_session_key() {
        Some(tr!(ctx = "sign-in card", "Session key of Bitwarden"))
    } else {
        None
    }
}

/// What the field's text answers. `None`: it isn't a session key, and goes nowhere.
pub(super) fn typed(ask: &Ask, text: Secret) -> Option<Reply> {
    if of(ask).is_some_and(|m| m.at.takes_session_key()) {
        myxterm_vault::external::session_key(text.expose())?;
        return Some(Reply::SessionKey(text));
    }
    Some(Reply::DatabasePassword(text))
}

fn title(m: &ManagerCard) -> String {
    let manager = m.at.provider().name();
    match m.at.phase() {
        Phase::Stopped(_) => tr!("No password from {manager}", manager = manager),
        _ => tr!("Password from {manager}", manager = manager),
    }
}

/// What the card says.
pub(super) fn text(m: &ManagerCard) -> String {
    let kind = m.at.provider();
    let (manager, user, host) = (kind.name(), &m.hop.user, &m.hop.host);
    let program = || {
        m.program
            .as_ref()
            .map_or_else(|| kind.cli_name().into(), |p| p.display().to_string())
    };
    let database = || m.database.clone().unwrap_or_default();
    match m.at.phase() {
        Phase::Consent => tr!(
            safety,
            "Get the password of {user}@{host} from {manager} and send it to this server?",
            user = user,
            host = host,
            manager = manager
        ),
        Phase::DatabasePassword { .. } => tr!(
            safety,
            "Password of the database {file}. It goes to {program} once and is not kept. MyXterm then gets the password of {user}@{host} from the database and sends it to this server.",
            file = database(),
            program = program(),
            user = user,
            host = host
        ),
        Phase::Working | Phase::Done => tr!(
            "Getting the password of {user}@{host} from {manager}…",
            user = user,
            host = host,
            manager = manager
        ),
        Phase::Slow if kind == ProviderKind::OnePassword && cfg!(target_os = "macos") => {
            tr!("1Password may be asking for Touch ID in its own window.").into()
        }
        Phase::Slow if kind == ProviderKind::OnePassword => {
            tr!("1Password may be asking you in its own window.").into()
        }
        Phase::Slow => tr!(
            "{manager} hasn't answered yet. MyXterm waits up to a minute.",
            manager = manager
        ),
        Phase::Holding => {
            tr!("Another tab tries the same password first, so that a wrong one is sent only once.")
                .into()
        }
        Phase::Stopped(why) => match why {
            Stop::TooSlow => tr!(
                "{manager} didn't answer in {n} seconds. Nothing was sent.",
                manager = manager,
                n = myxterm_vault::external::DEFAULT_TIMEOUT.as_secs()
            ),
            Stop::Locked if kind == ProviderKind::Bitwarden => tr!(
                safety,
                "Bitwarden is locked. Run `bw unlock --raw` in a terminal and paste here what it prints. This session key unlocks your whole vault: MyXterm keeps it in memory until it quits and gives it only to Bitwarden's program."
            )
            .into(),
            Stop::Locked => tr!(
                "{manager} is locked. Unlock it, then try again.",
                manager = manager
            ),
            Stop::NotSignedIn if kind == ProviderKind::Bitwarden => tr!(
                safety,
                "Nobody is signed in to Bitwarden's program. Run `bw login`, then `bw unlock --raw`, in a terminal and paste here what the second one prints. This session key unlocks your whole vault: MyXterm keeps it in memory until it quits and gives it only to Bitwarden's program."
            )
            .into(),
            Stop::NotSignedIn if kind == ProviderKind::OnePassword => tr!(
                "1Password's program has no account to ask. In the 1Password app, turn on Settings > Developer > Integrate with 1Password CLI, then try again."
            )
            .into(),
            Stop::NotSignedIn => tr!(
                "Nobody is signed in to {manager}. Sign in there, then try again.",
                manager = manager
            ),
            Stop::Denied => tr!(
                "{manager} was told not to give the password. Nothing was sent.",
                manager = manager
            ),
            Stop::WrongPassword => tr!(
                "That isn't the password of the database {file}, or the database needs a key file as well, which MyXterm can't use yet. Nothing was sent.",
                file = database()
            ),
            Stop::ProgramMissing => tr!(
                "The program of {manager} isn't on this computer: {program}.",
                manager = manager,
                program = kind.cli_name()
            ),
            Stop::NotTrusted => tr!(
                safety,
                "MyXterm hasn't been told to trust {program}, or it changed since. It wasn't run. Look at it in Credentials.",
                program = program()
            ),
            Stop::NoItem => tr!(
                "{manager} has no such item. Nothing was sent.",
                manager = manager
            ),
            Stop::NotAPassword => tr!(
                "{manager} has no usable password for this login: it is empty, too long or has several lines.",
                manager = manager
            ),
            Stop::Changed => tr!(
                safety,
                "\u{201c}{login}\u{201d} wasn't sent: it was changed or deleted after this sign-in began.",
                login = m.login
            ),
            Stop::QueueFull => {
                tr!("Too many passwords are being fetched at once. Try again in a moment.").into()
            }
            Stop::Refused => tr!(
                "The server refused the password from {manager}. If it was changed there, get it again.",
                manager = manager
            ),
            Stop::RefusedElsewhere => tr!(
                "A server refused this password from {manager} a while ago, so it wasn't sent again. If it was changed there, get it again.",
                manager = manager
            ),
            Stop::Unanswered => tr!(
                "Another tab sent this password from {manager} and its server never said whether it is right, so it wasn't sent again. If you are sure of it, get it again.",
                manager = manager
            ),
            Stop::AppClosed => tr!(
                "The {manager} app isn't running. Start it, then try again.",
                manager = manager
            ),
            Stop::Unavailable => tr!(
                "MyXterm can't ask {manager} on this computer.",
                manager = manager
            ),
            Stop::Failed => tr!(
                "The program of {manager} ended with an error. Nothing was sent.",
                manager = manager
            ),
        },
    }
}

fn hint_text(m: &ManagerCard) -> &'static str {
    match m.at.phase() {
        _ if m.at.takes_session_key() => {
            tr!("Enter: use the key · Esc: cancel this connection")
        }
        Phase::DatabasePassword { .. } => tr!("Enter: unlock · Esc: cancel this connection"),
        Phase::Working | Phase::Holding | Phase::Done => {
            tr!("The password is not shown and not kept.")
        }
        _ => tr!(
            "No default: click a button, or Tab to one and press Enter · Esc: cancel this connection"
        ),
    }
}

impl AuthPane {
    /// The card in its three parts.
    pub(super) fn manager_parts(
        &self,
        m: &ManagerCard,
        field: Option<gpui::AnyElement>,
        cx: &mut Context<Self>,
    ) -> CardParts {
        // The cards whose answer sends the password say which login it is.
        let consent = matches!(
            m.at.phase(),
            Phase::Consent | Phase::DatabasePassword { .. }
        );
        let wrong = m.at.phase() == Phase::DatabasePassword { again: true };
        let mut parts = CardParts::new(header("key", title(m), Some(&m.hop), self.prod))
            .body(said(text(m)))
            .body_some(wrong.then(|| {
                note_line(tr!(
                    "That password was wrong, or the database needs a key file as well."
                ))
            }))
            .body_some(self.no_key.then(|| {
                note_line(tr!(
                    "That is no session key of Bitwarden, so it went nowhere. Paste what `bw unlock --raw` prints."
                ))
            }));
        if consent {
            parts = parts.body(
                kv(
                    32,
                    tr!(ctx = "password manager card", "Login"),
                    m.login.clone(),
                    color::TEXT,
                )
                .debug_selector(|| "pm-login".into()),
            );
        }
        // Which item: also while it is fetched, so that the manager's own window can be compared with it.
        if !matches!(m.at.phase(), Phase::Stopped(_) | Phase::Holding) {
            parts = parts.body_some(m.item.clone().map(|item| {
                kv(
                    33,
                    tr!(ctx = "password manager card", "Item"),
                    item,
                    color::TEXT,
                )
            }));
        }
        parts = parts.field(field);
        if let Some(printed) = &m.said {
            parts = parts.body(self.printed_toggle(cx));
            if self.printed_open {
                parts = parts.body(framed(
                    tr!(safety, "FROM THE PROGRAM · NOT CHECKED"),
                    "manager-said",
                    vec![printed.clone()],
                    Vec::new(),
                ));
            }
        }
        parts
            .footer(self.manager_buttons(m, cx))
            .footer(hint(hint_text(m).into()))
    }

    fn printed_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.printed_open;
        Workspace::button_kind(
            "manager-said-toggle",
            if open {
                "chevron-down"
            } else {
                "chevron-right"
            },
            tr!(button, "What the program printed"),
            crate::workspace::ButtonKind::Secondary,
        )
        .h(px(24.0))
        .track_focus(&self.printed_focus)
        .aria_expanded(open)
        .debug_selector(|| "manager-said-toggle".into())
        .on_click(Self::press(cx, |p, _, cx| {
            p.printed_open = !p.printed_open;
            cx.notify();
        }))
    }

    pub(super) fn manager_buttons(&self, m: &ManagerCard, cx: &mut Context<Self>) -> gpui::Div {
        let typed = name_of(m).is_some();
        let mut row = div().flex().flex_wrap().justify_end().gap_2().pt_1();
        for (i, choice) in m.at.choices().iter().copied().enumerate() {
            let (id, icon_name, label) = match choice {
                Choice::Allow => ("pm-allow", "key", tr!(button, "Get the password")),
                Choice::Unlock => ("pm-unlock", "key", tr!(button, "Unlock and sign in")),
                Choice::UseKey => ("pm-use-key", "key", tr!(button, "Use this key")),
                Choice::TryAgain => (
                    "pm-again",
                    "refresh",
                    tr!(button, ctx = "sign-in card", "Try again"),
                ),
                Choice::GetAgain => ("pm-get-again", "refresh", tr!(button, "Get it again")),
                Choice::OpenCredentials => {
                    ("pm-credentials", "key", tr!(button, "Open Credentials"))
                }
                Choice::TypePassword => (
                    "pm-type",
                    "lock",
                    tr!(button, ctx = "sign-in card", "Type the password"),
                ),
                Choice::Cancel => (
                    "pm-cancel",
                    "close",
                    tr!(button, ctx = "sign-in card", "Cancel"),
                ),
            };
            // Only the field's own button is what Enter does.
            let primary = typed && matches!(choice, Choice::Unlock | Choice::UseKey);
            row = row.child(
                Workspace::button(id, icon_name, label, primary)
                    .h(px(26.0))
                    .track_focus(&self.button_focus[i.min(self.button_focus.len() - 1)])
                    .debug_selector(move || id.to_string())
                    .on_click(Self::press(cx, move |p, w, cx| p.choose(choice, w, cx))),
            );
        }
        row
    }

    fn choose(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        match choice {
            Choice::Unlock | Choice::UseKey => self.submit(Some(window), cx),
            Choice::Cancel => self.cancel(Some(window), cx),
            // The card stays: its program may be confirmed there, then "Try again" goes on here.
            Choice::OpenCredentials => cx.emit(AuthEvent::OpenCredentials),
            Choice::Allow | Choice::TryAgain | Choice::GetAgain | Choice::TypePassword => {
                self.finish(Reply::Manager(choice), Some(window), cx)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use myxterm_vault::at_sign_in::{AtSignIn, Event};

    fn card(at: AtSignIn) -> ManagerCard {
        ManagerCard {
            hop: HopLabel {
                index: 0,
                count: 1,
                host: "db1".into(),
                port: 22,
                user: "ops".into(),
            },
            login: "Databases".into(),
            at,
            item: Some("op://Lab/db/password".into()),
            program: Some("/opt/homebrew/bin/op".into()),
            database: Some("servers.kdbx".into()),
            said: Some("words of the program".into()),
        }
    }

    fn states() -> Vec<AtSignIn> {
        let mut all = Vec::new();
        for kind in ProviderKind::ALL {
            all.extend([AtSignIn::new(kind, true), AtSignIn::new(kind, false)]);
            let mut slow = AtSignIn::new(ProviderKind::OnePassword, false);
            assert!(slow.on(Event::Slow));
            let mut holding = slow.clone();
            assert!(holding.on(Event::Fetched { first: false }));
            all.extend([slow, holding]);
            all.extend(Stop::ALL.map(|why| AtSignIn::stopped(kind, why)));
        }
        all
    }

    #[test]
    fn every_state_has_its_words_and_none_are_the_programs() {
        let mut stops = std::collections::HashSet::new();
        for at in states() {
            let phase = at.phase();
            let one = at.provider() == ProviderKind::OnePassword;
            let t = text(&card(at));
            assert!(!t.is_empty() && !t.contains("words of the program"), "{t}");
            if one && matches!(phase, Phase::Stopped(_)) {
                assert!(stops.insert(t.clone()), "said twice: {t}");
            }
        }
        assert_eq!(stops.len(), Stop::ALL.len());
    }

    fn shown(
        at: AtSignIn,
        cx: &mut TestAppContext,
    ) -> (
        Entity<AuthPane>,
        tokio::sync::oneshot::Receiver<Reply>,
        &mut gpui::VisualTestContext,
    ) {
        super::super::ui_tests::open(cx, false, Ask::Manager(Box::new(card(at))))
    }

    #[gpui::test]
    fn every_state_draws_its_buttons(cx: &mut TestAppContext) {
        for at in states() {
            let ids: Vec<&'static str> = (at.choices().iter())
                .map(|c| match c {
                    Choice::Allow => "pm-allow",
                    Choice::Unlock => "pm-unlock",
                    Choice::UseKey => "pm-use-key",
                    Choice::TryAgain => "pm-again",
                    Choice::GetAgain => "pm-get-again",
                    Choice::OpenCredentials => "pm-credentials",
                    Choice::TypePassword => "pm-type",
                    Choice::Cancel => "pm-cancel",
                })
                .collect();
            let phase = at.phase();
            let wants = at.wants_a_person();
            let (pane, _rx, cx) = shown(at, cx);
            cx.run_until_parked();
            for id in ids {
                assert!(cx.debug_bounds(id).is_some(), "{phase:?}: {id}");
            }
            assert!(cx.debug_bounds("manager-said").is_none(), "folded");
            pane.read_with(cx, |p, cx| {
                assert_eq!(p.needs_attention(), wants, "{phase:?}");
                // News doesn't take the keyboard from the terminal; a question may.
                assert_eq!(p.focus_target(cx).is_some(), wants, "{phase:?}");
            });
        }
    }

    #[gpui::test]
    fn an_answer_goes_back_and_credentials_leaves_the_card(cx: &mut TestAppContext) {
        let at = AtSignIn::stopped(ProviderKind::OnePassword, Stop::NotTrusted);
        let (pane, mut rx, cx) = shown(at, cx);
        cx.run_until_parked();
        pane.update_in(cx, |p, w, cx| p.choose(Choice::OpenCredentials, w, cx));
        assert!(pane.read_with(cx, |p, _| p.active.is_some()));
        assert!(rx.try_recv().is_err());
        pane.update_in(cx, |p, w, cx| p.choose(Choice::TryAgain, w, cx));
        assert!(matches!(
            rx.try_recv(),
            Ok(Reply::Manager(Choice::TryAgain))
        ));

        // Esc ends the connection, it never falls through to another card.
        let (pane, mut rx, cx) = shown(AtSignIn::new(ProviderKind::OnePassword, true), cx);
        pane.update_in(cx, |p, w, cx| p.cancel(Some(w), cx));
        assert!(matches!(rx.try_recv(), Ok(Reply::Manager(Choice::Cancel))));
    }

    #[gpui::test]
    fn the_database_password_leaves_the_field_as_a_secret(cx: &mut TestAppContext) {
        let at = AtSignIn::new(ProviderKind::KeePassXc, false);
        let (pane, mut rx, cx) = shown(at, cx);
        // Nothing typed: nothing goes.
        pane.update_in(cx, |p, w, cx| p.submit(Some(w), cx));
        assert!(rx.try_recv().is_err());
        pane.update(cx, |p, cx| {
            let Some(Field::Secret(f)) = p.active.as_ref().and_then(|a| a.fields.first()) else {
                panic!("a masked field");
            };
            f.update(cx, |f, cx| f.set_for_test("typed-canary", cx));
        });
        pane.update_in(cx, |p, w, cx| p.submit(Some(w), cx));
        match rx.try_recv() {
            Ok(Reply::DatabasePassword(s)) => assert_eq!(s.expose(), "typed-canary"),
            other => panic!("{other:?}"),
        }
    }
    /// PASSWORD_MANAGERS_CODE_R1, S5: typing it is the consent, so the card says what is sent where, and for which login.
    #[gpui::test]
    fn the_database_card_says_where_the_password_goes(cx: &mut TestAppContext) {
        let m = card(AtSignIn::new(ProviderKind::KeePassXc, true));
        let t = text(&m);
        assert!(t.contains("servers.kdbx") && t.contains("ops@db1"), "{t}");
        assert!(t.contains("sends it to this server"), "{t}");
        let (_pane, _rx, cx) = shown(m.at, cx);
        cx.run_until_parked();
        assert!(cx.debug_bounds("pm-login").is_some());
    }

    /// PASSWORD_MANAGERS_CODE_R1, S8.
    #[gpui::test]
    fn a_session_key_is_pasted_masked_and_nothing_else_leaves_the_card(cx: &mut TestAppContext) {
        let key = "aB3+/x9Z".repeat(11);
        for why in [Stop::Locked, Stop::NotSignedIn] {
            let at = AtSignIn::stopped(ProviderKind::Bitwarden, why);
            assert!(!text(&card(at.clone())).contains("start MyXterm"));
            let (pane, mut rx, cx) = shown(at, cx);
            cx.run_until_parked();
            assert!(cx.debug_bounds("pm-use-key").is_some());
            let put = |t: &str, cx: &mut gpui::VisualTestContext| {
                pane.update(cx, |p, cx| {
                    let Some(Field::Secret(f)) = p.active.as_ref().and_then(|a| a.fields.first())
                    else {
                        panic!("a masked field");
                    };
                    f.update(cx, |f, cx| f.set_for_test(t, cx));
                });
                pane.update_in(cx, |p, w, cx| p.submit(Some(w), cx));
            };
            // A master password typed by mistake goes nowhere, and the card says so.
            put("my master password", cx);
            assert!(rx.try_recv().is_err());
            pane.read_with(cx, |p, cx| {
                assert!(p.no_key);
                let a = p.active.as_ref().expect("the card stays");
                assert!(a.fields[0].is_empty(cx), "wiped");
            });
            put(&format!("export BW_SESSION=\"{key}\""), cx);
            match rx.try_recv() {
                Ok(Reply::SessionKey(s)) => assert!(s.expose().contains(&key)),
                other => panic!("{other:?}"),
            }
        }
    }
}
