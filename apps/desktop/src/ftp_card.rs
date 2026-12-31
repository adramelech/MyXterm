//! The cards of a files-only session (FTP and FTPS: PROTO-006, issue #474; S3: PROTO-007) in the Commander's remote
//! panel: what [`myxterm_file_login`] asks before it connects, "connecting", and "disconnected". Drawn in place of the
//! file list; nothing here is a dialog and nothing resizes.
//!
//! Keyboard: the card takes it when the user opened the session or pressed something on the card before. A card that
//! appears by itself (a certificate question, a lost connection) never takes it from the local panel, a terminal or
//! another tab ([`CommanderView::sync_login`]), and "disconnected" doesn't put it on Reconnect: an Enter meant for the
//! list must not sign in. Tab goes through the card's controls and then to the local panel. The unencrypted, saved
//! password and certificate cards have no default button: Enter does nothing until a button is chosen, and on PROD
//! their button needs a second press (UI_SPEC §5).

use super::{CommanderView, Side};
use crate::cert_replace::{CertReplace, CertReplaceEvent, Changed};
use crate::file_conn::Conn;
use crate::file_conn::own::s3_problem_text;
use crate::rdp_view::{RdpView, checkbox, pins_path};
use crate::remote_view::capture::plain_tab;
use crate::remote_view::chrome::{card_frame, note};
use crate::secure_input::SecureInput;
use crate::text_input::TextInput;
use crate::theme::{self, color};
use crate::workspace::{ButtonKind, Workspace};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, KeyDownEvent, Window, div, prelude::*, px,
};
use myxterm_file_login::{Ask, Note, Retyped, Target, Transport, Typed, Why};
use myxterm_l10n::tr;
use myxterm_tlstrust::fingerprint_hex;
use myxterm_vault::remember::Offer;

/// What the remote panel shows instead of the list.
#[derive(Clone, PartialEq)]
enum Stage {
    Connecting,
    Ask(Box<Ask>),
    Lost(String),
}

/// The Tab stops of a card, in drawing order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    User,
    Password,
    Token,
    Remember,
    Unencrypted,
    Bucket,
    Yes,
    No,
}

const STOPS: [Stop; 8] = [
    Stop::User,
    Stop::Password,
    Stop::Token,
    Stop::Remember,
    Stop::Unencrypted,
    Stop::Bucket,
    Stop::Yes,
    Stop::No,
];

/// The fields of the sign-in card, named as the protocol names them.
struct Fields {
    s3: bool,
    /// Login name; access key ID.
    user: Entity<TextInput>,
    /// Password; secret access key.
    password: Entity<SecureInput>,
    /// S3, for temporary keys.
    token: Entity<SecureInput>,
    bucket: Entity<TextInput>,
}

impl Fields {
    fn new(s3: bool, cx: &mut Context<CommanderView>) -> Fields {
        let (user, password) = if s3 {
            (
                tr!(ctx = "sign-in card", "Access key ID"),
                tr!(ctx = "sign-in card", "Secret access key"),
            )
        } else {
            (
                tr!(ctx = "sign-in card", "User name"),
                tr!(ctx = "sign-in card", "Password"),
            )
        };
        let token = tr!("Session token (only for temporary keys)");
        Fields {
            s3,
            user: cx.new(|cx| TextInput::new(user, "", cx)),
            password: cx.new(|cx| SecureInput::new(password, cx)),
            token: cx.new(|cx| SecureInput::new(token, cx).long()),
            bucket: cx.new(|cx| TextInput::new(tr!("Bucket name"), "", cx)),
        }
    }
}

pub(super) struct LoginCards {
    /// The saved session's name: the tab's title.
    pub name: String,
    /// The session as it was edited to lead elsewhere: its name is this tab's once the tab is there too.
    pub moved: Option<Box<myxterm_sessions::Entry>>,
    /// The card itself: has the keyboard while no control of it does.
    root: FocusHandle,
    fields: Fields,
    remember_box: FocusHandle,
    unencrypted_box: FocusHandle,
    yes: FocusHandle,
    no: FocusHandle,
    remember: bool,
    unencrypted: bool,
    /// The connection the two ticks were given for ([`CommanderView::sync_login`]).
    ticked_for: Option<Target>,
    /// The target the bucket and the user name were typed for.
    typed_for: Option<Target>,
    /// The card's dangerous button was pressed once (PROD).
    armed: bool,
    /// The changed certificate, while it may be replaced.
    changed: Option<(Entity<CertReplace>, gpui::Subscription)>,
    /// When a new certificate was trusted: a press right after it is still that answer, not Connect.
    pressed_through: Option<std::time::Instant>,
    /// Why the card didn't go on (nothing typed, …).
    problem: Option<String>,
    stage: Option<Stage>,
    /// Where the listing on screen comes from: another host starts at its own start folder.
    pub listed: Option<Target>,
    /// The listing of the session's start folder, while it is awaited: if it fails, the login folder is shown.
    pub start: Option<(u64, String)>,
}

impl LoginCards {
    pub(super) fn new(name: String, s3: bool, cx: &mut Context<CommanderView>) -> LoginCards {
        LoginCards {
            name,
            moved: None,
            root: cx.focus_handle(),
            fields: Fields::new(s3, cx),
            remember_box: cx.focus_handle(),
            unencrypted_box: cx.focus_handle(),
            yes: cx.focus_handle(),
            no: cx.focus_handle(),
            remember: false,
            unencrypted: false,
            ticked_for: None,
            typed_for: None,
            armed: false,
            changed: None,
            pressed_through: None,
            problem: None,
            stage: None,
            listed: None,
            start: None,
        }
    }
}

/// The transport's plate text and whether it is the warning one: words, never colour alone (Q3).
pub(super) fn transport_plate(t: Transport) -> (&'static str, bool) {
    match (t.s3, t.plain) {
        (false, false) => ("FTPS", false), // l10n: not-ui protocol name
        (false, true) => (tr!(safety, "FTP unencrypted"), true),
        (true, false) => ("S3", false), // l10n: not-ui protocol name
        (true, true) => (tr!(safety, "S3 over http, unencrypted"), true),
    }
}

/// How sure a write onto a name is on this S3 server ([`crate::file_conn::FileConn::write_guard`]): the words of the
/// strip, and what they mean. A fact about the connection, so it isn't repeated for every file.
pub(super) fn guard_text(guarded: bool) -> (&'static str, &'static str) {
    if guarded {
        (
            tr!("writes guarded"),
            tr!(
                "For the uploads so far, this server refuses to write onto a file that appeared or changed after MyXterm looked at it."
            ),
        )
    } else {
        (
            tr!("writes checked before"),
            tr!(
                "For at least one upload, MyXterm could only look at the name right before it wrote. This server hasn't shown that it refuses a write onto a file that changed in that moment, so another program's change could be replaced."
            ),
        )
    }
}

/// What the overwrite question says for S3. In one place, so that it can go when the engine carries them over.
pub(super) fn replacement_loses() -> &'static str {
    tr!(
        safety,
        "Replacing keeps the content type, metadata and encryption settings of the old file, but not its tags."
    )
}

fn note_text(n: &Note, t: &Target) -> String {
    let (host, port) = t.host_port();
    let file = || pins_path().unwrap_or_else(|| "cert_pins.txt".into());
    match n {
        Note::SessionChanged => {
            tr!("The session was changed. Connect uses the new settings.").into()
        }
        Note::NowProd => tr!(
            safety,
            "This session is PROD now: nothing more was sent. Connect starts again."
        )
        .into(),
        Note::PinsUnreadable { error } => {
            crate::rdp_view::pins_unreadable_text(&file(), error, &host, port)
        }
        Note::PinsDamaged { line } => {
            crate::rdp_view::pin_damaged_text(&file(), *line, &host, port)
        }
        Note::AlreadyPinned => tr!(
            safety,
            "A certificate is already trusted for {address}. MyXterm doesn't replace it from here: connect again, and if the certificate changed, follow the changed-certificate card.",
            address = t.address()
        ),
        Note::PinReplaced => tr!(
            safety,
            "The new certificate of {address} is trusted now. Press Connect.",
            address = t.address()
        ),
        Note::Expired => tr!(
            "Nobody answered for a while, so what was typed was forgotten. Connect starts again."
        )
        .into(),
        Note::PinNotSaved { error } => {
            let none = || tr!(ctx = "data folder", "no data folder").to_string();
            let e = error.clone().unwrap_or_else(none);
            tr!(safety, "Couldn't save the trusted certificate: {e}", e = e)
        }
    }
}

fn changed_lead(address: &str, before: bool) -> String {
    if before {
        tr!(
            safety,
            "The certificate of {address} is not the one you trusted. MyXterm stopped before sending anything more.",
            address = address
        )
    } else {
        tr!(
            safety,
            "The certificate of {address} is not the one you trusted. MyXterm stopped before sending anything.",
            address = address
        )
    }
}

fn why_text(w: &Why, s3: bool) -> String {
    match (w, s3) {
        (
            Why::Refused {
                reason,
                saved: true,
            },
            false,
        ) => tr!(
            "The server refused the saved password ({reason}). It isn't sent again until you update it in Credentials.",
            reason = reason
        ),
        (
            Why::Refused {
                reason,
                saved: true,
            },
            true,
        ) => tr!(
            "The server refused the saved key ({reason}). The key is marked and isn't used again until you update it in Credentials.",
            reason = reason
        ),
        (Why::Refused { reason, .. }, false) => {
            tr!("The server refused the login: {reason}", reason = reason)
        }
        (Why::Refused { reason, .. }, true) => {
            tr!("The server refused the key: {reason}", reason = reason)
        }
        (Why::Vault { reason }, _) => tr!(
            "The saved credential can't be used here, and nothing was sent: {reason}",
            reason = reason
        ),
    }
}

/// Both wipe on drop; the vault's own type is what the engine and the store take. `s3`: keys and tokens have no space
/// in them, so one at the end came with the paste.
fn take_secret(field: &Entity<SecureInput>, s3: bool, cx: &mut App) -> myxterm_vault::Secret {
    let typed = field.update(cx, |p, cx| p.take_secret(cx));
    let bytes = typed.expose().as_bytes();
    myxterm_vault::Secret::from_slice(if s3 { bytes.trim_ascii() } else { bytes })
}

/// `FTPS · host:21`, `S3 · host:9000`.
fn card_title(t: &Target) -> String {
    let scheme = match (t.is_s3(), t.plain()) {
        (true, false) => "S3",       // l10n: not-ui protocol name
        (true, true) => "S3 (http)", // l10n: not-ui protocol name
        (false, false) => "FTPS",    // l10n: not-ui protocol name
        (false, true) => "FTP",      // l10n: not-ui protocol name
    };
    format!("{scheme} \u{b7} {}", t.address())
}

impl CommanderView {
    fn login_target<'a>(&self, cx: &'a App) -> Option<&'a Target> {
        Some(self.fc.read(cx).login()?.target())
    }

    /// The protocol and its protection, for a Commander with a connection of its own.
    pub(super) fn transport(&self, cx: &App) -> Option<Transport> {
        Some(self.login_target(cx)?.transport())
    }

    /// The second line of the identity strip: what belongs to the identity (the region requests are signed for, a
    /// certificate the user trusted), and what is good to know.
    pub(super) fn own_connection_line(&self, cx: &App) -> (String, String) {
        let fc = self.fc.read(cx);
        let mut facts = Vec::new();
        if let Some(l) = fc.login() {
            if let Some(region) =
                (l.region(&self.remote.list.path)).filter(|_| fc.conn == Conn::Ready)
            {
                facts.push(tr!("region {region}", region = region));
            }
            if l.pinned() {
                facts.push(tr!("certificate trusted by you").to_string());
            }
        }
        let mut rest = vec![tr!("own connection")];
        rest.extend(fc.write_guard().map(|g| guard_text(g).0));
        (facts.join(" \u{b7} "), rest.join(" \u{b7} "))
    }

    /// The identity strip in full, with nothing shortened: for hovering and for screen readers.
    pub(super) fn own_connection_whole(&self, cx: &App) -> String {
        let (facts, rest) = self.own_connection_line(cx);
        let mut all = vec![self.label.clone()];
        all.extend((self.transport(cx)).map(|t| transport_plate(t).0.to_string()));
        all.extend((self.environment.as_deref()).map(crate::workspace::env_label));
        all.extend([facts, rest].into_iter().filter(|s| !s.is_empty()));
        let line = all.join(" \u{b7} ");
        match self.fc.read(cx).write_guard() {
            Some(g) => format!("{line}. {}", guard_text(g).1),
            None => line,
        }
    }

    fn login_stage(&self) -> Option<Stage> {
        self.login.as_ref()?;
        match &self.conn {
            Conn::Ready => None,
            Conn::Starting | Conn::Waiting => Some(Stage::Connecting),
            Conn::Asking(a) => Some(Stage::Ask(a.clone())),
            Conn::Unavailable(m) | Conn::NoSftp(m) | Conn::Scp(m) | Conn::Unsupported(m) => {
                Some(Stage::Lost(m.clone()))
            }
        }
    }

    /// The login name is asked too when the session has none.
    fn asks_user(&self, cx: &App) -> bool {
        self.login_target(cx).is_some_and(|t| t.user.is_none())
    }

    /// The bucket card asks for the access key ID only where nobody has said it: the saved credential has it.
    fn retype_asks_user(&self, cx: &App) -> bool {
        (self.fc.read(cx).login()).is_some_and(|l| !l.knows_user())
    }

    fn offers_remember(&self, cx: &App) -> bool {
        self.offer(cx).is_offered()
    }

    fn offer(&self, cx: &App) -> Offer {
        self.login_target(cx)
            .map_or(Offer::NotOffered(""), |t| t.remember_offer(self.is_prod()))
    }

    /// Whether a remembered secret also needs "may be sent unencrypted" (plain FTP, http).
    fn asks_unencrypted(&self, cx: &App) -> bool {
        self.login.as_ref().is_some_and(|f| f.remember)
            && self.offer(cx)
                == Offer::Offered {
                    needs_unencrypted_consent: true,
                }
    }

    pub(super) fn is_s3(&self, cx: &App) -> bool {
        self.login_target(cx).is_some_and(Target::is_s3)
    }

    /// Whether an unknown certificate can be trusted at all.
    fn can_pin(&self, cx: &App) -> bool {
        self.login_target(cx).is_some_and(Target::can_pin)
    }

    fn login_stops(&self, cx: &App) -> Vec<Stop> {
        match self.login_stage() {
            None => Vec::new(),
            Some(Stage::Connecting) => vec![Stop::No],
            Some(Stage::Lost(_)) => vec![Stop::Yes],
            Some(Stage::Ask(a)) => match *a {
                Ask::Connect { .. } => vec![Stop::Yes],
                Ask::Changed { .. } => vec![Stop::No],
                Ask::Certificate { before: true, .. } => vec![Stop::No],
                // The safe choice first.
                Ask::Certificate { .. } if !self.can_pin(cx) => vec![Stop::No],
                Ask::Plain | Ask::Confirm { .. } | Ask::Certificate { .. } => {
                    vec![Stop::No, Stop::Yes]
                }
                Ask::Bucket { .. } => {
                    let mut v = vec![Stop::Bucket];
                    if self.retype_asks_user(cx) {
                        v.push(Stop::User);
                    }
                    v.extend([Stop::Password, Stop::Yes, Stop::No]);
                    v
                }
                Ask::Secret { .. } => {
                    let mut v = Vec::new();
                    if self.asks_user(cx) {
                        v.push(Stop::User);
                    }
                    v.push(Stop::Password);
                    if self.is_s3(cx) {
                        v.push(Stop::Token);
                    }
                    if self.offers_remember(cx) {
                        v.push(Stop::Remember);
                    }
                    if self.asks_unencrypted(cx) {
                        v.push(Stop::Unencrypted);
                    }
                    v.extend([Stop::Yes, Stop::No]);
                    v
                }
            },
        }
    }

    fn login_handle(&self, s: Stop, cx: &App) -> Option<FocusHandle> {
        let f = self.login.as_ref()?;
        Some(match s {
            Stop::User => f.fields.user.focus_handle(cx),
            Stop::Password => f.fields.password.focus_handle(cx),
            Stop::Token => f.fields.token.focus_handle(cx),
            Stop::Bucket => f.fields.bucket.focus_handle(cx),
            Stop::Remember => f.remember_box.clone(),
            Stop::Unencrypted => f.unencrypted_box.clone(),
            Stop::Yes => f.yes.clone(),
            Stop::No => f.no.clone(),
        })
    }

    /// Where the keyboard goes when the user turns to the remote panel while a card is there: the first empty field of
    /// the password card, the Connect or Reconnect button, else the card itself (nothing selected).
    pub(super) fn login_focus(&self, cx: &App) -> Option<FocusHandle> {
        let f = self.login.as_ref()?;
        if let Some((card, _)) = &f.changed {
            return Some(card.focus_handle(cx));
        }
        let stop = match self.login_stage()? {
            Stage::Connecting => None,
            Stage::Lost(_) => Some(Stop::Yes),
            Stage::Ask(a) => match *a {
                Ask::Connect { .. } => Some(Stop::Yes),
                Ask::Plain
                | Ask::Confirm { .. }
                | Ask::Certificate { .. }
                | Ask::Changed { .. } => None,
                Ask::Bucket { .. } => Some(Stop::Bucket),
                Ask::Secret { .. } => {
                    if self.asks_user(cx) && f.fields.user.read(cx).text().trim().is_empty() {
                        Some(Stop::User)
                    } else {
                        Some(Stop::Password)
                    }
                }
            },
        };
        match stop {
            Some(s) => self.login_handle(s, cx),
            None => Some(f.root.clone()),
        }
    }

    fn login_card_focused(&self, window: &Window, cx: &App) -> bool {
        let Some(f) = &self.login else { return false };
        f.root.is_focused(window)
            || (f.changed.as_ref())
                .is_some_and(|(card, _)| card.focus_handle(cx).contains_focused(window, cx))
            || STOPS
                .into_iter()
                .filter_map(|s| self.login_handle(s, cx))
                .any(|h| h.is_focused(window))
    }

    /// Called before every draw: when the card changed, what was typed on the old one is wiped, nothing stays armed,
    /// and the keyboard follows only if it was on the remote side of this view already. The ticks of the password card
    /// last from that card over "connecting" to the next one for the same server; any other card, or another server, is
    /// another question.
    pub(super) fn sync_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.login.is_none() {
            return;
        }
        let stage = self.login_stage();
        if self.login.as_ref().is_some_and(|f| f.stage == stage) {
            return;
        }
        let had = self.login_card_focused(window, cx)
            || self.remote.focus.is_focused(window)
            // A card of the queue that went away with the connection.
            || self.card.is_none() && self.card_focus.is_focused(window);
        let target = self.login_target(cx).cloned();
        let s3 = self.is_s3(cx);
        let changed = self.changed_card(&stage, cx);
        // Nobody pressed for these: the card has the keyboard, its fields and buttons only after a Tab, so that letters
        // meant for the list don't go into a hidden field.
        let ended = (self.fc.read(cx).login()).is_some_and(|l| l.ended_by_itself());
        let by_itself = match &stage {
            Some(Stage::Lost(_)) => true,
            Some(Stage::Ask(a)) => ended || matches!(**a, Ask::Connect { note: Some(_) }),
            Some(Stage::Connecting) | None => false,
        };
        if let Some(f) = self.login.as_mut() {
            let password = |s: &Option<Stage>| matches!(s, Some(Stage::Ask(a)) if matches!(**a, Ask::Secret { .. }));
            let connecting = stage == Some(Stage::Connecting) && password(&f.stage);
            let keep = f.ticked_for == target && (connecting || password(&stage));
            if !keep {
                f.remember = false;
                f.unencrypted = false;
            }
            // A name typed for another server, or another session, isn't offered here.
            let same = |t: &Target| {
                target
                    .as_ref()
                    .is_some_and(|n| n.place == t.place && n.user == t.user)
            };
            if !f.typed_for.as_ref().is_some_and(same) {
                for text in [&f.fields.bucket, &f.fields.user] {
                    text.update(cx, |b, cx| b.set_text("", cx));
                }
            }
            f.typed_for = target.clone();
            f.ticked_for = target.filter(|_| keep || password(&stage));
            f.stage = stage;
            f.changed = changed;
            f.armed = false;
            f.problem = None;
            for secret in [&f.fields.password, &f.fields.token] {
                secret.update(cx, |p, cx| p.clear(cx));
            }
            // The session was changed to the other protocol.
            if f.fields.s3 != s3 {
                f.fields = Fields::new(s3, cx);
            }
        }
        if had {
            let h = match &self.login {
                Some(f) if by_itself && f.changed.is_none() => f.root.clone(),
                _ => self.side_focus(Side::Remote, cx),
            };
            window.focus(&h, cx);
        }
    }

    /// The card that compares the two certificates and can replace the trusted one ([`crate::cert_replace`]); `None`
    /// where there is nothing to replace.
    fn changed_card(
        &self,
        stage: &Option<Stage>,
        cx: &mut Context<Self>,
    ) -> Option<(Entity<CertReplace>, gpui::Subscription)> {
        let Some(Stage::Ask(ask)) = stage else {
            return None;
        };
        let Ask::Changed {
            pinned,
            presented,
            before,
            ..
        } = &**ask
        else {
            return None;
        };
        let login = self.fc.read(cx).login().filter(|l| l.can_replace())?;
        let t = login.target();
        let (host, port) = t.host_port();
        let (address, before) = (t.address(), *before);
        let what = Changed {
            scope: t.pin_scope().into(),
            host,
            port,
            file: pins_path(),
            address: address.clone(),
            pinned: *pinned,
            presented: presented.clone(),
            prod: self.is_prod(),
            lead: Box::new(move || changed_lead(&address, before)),
            windows: false,
        };
        let card = cx.new(|cx| CertReplace::new(what, cx));
        let events = cx.subscribe(&card, |v, _, ev, cx| {
            let note = matches!(ev, CertReplaceEvent::Replaced).then_some(Note::PinReplaced);
            if note.is_some()
                && let Some(f) = v.login.as_mut()
            {
                f.pressed_through = Some(cx.background_executor().now());
            }
            v.fc.update(cx, |c, cx| c.login_cancel(note, cx));
            cx.notify();
        });
        Some((card, events))
    }

    /// "Remember" and "may be sent unencrypted".
    #[cfg(test)]
    pub(crate) fn login_ticks_for_test(&self) -> (bool, bool) {
        self.login
            .as_ref()
            .map_or((false, false), |f| (f.remember, f.unencrypted))
    }

    #[cfg(test)]
    pub(crate) fn set_bucket_for_test(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(f) = &self.login {
            f.fields.bucket.update(cx, |b, cx| b.set_text(name, cx));
        }
    }

    /// Nothing is connected or being asked: the tab waits for Connect or Reconnect.
    pub(crate) fn login_idle(&self, cx: &App) -> bool {
        self.login.is_some()
            && match &self.fc.read(cx).conn {
                Conn::Asking(a) => matches!(**a, Ask::Connect { .. }),
                Conn::Unavailable(_) => true,
                _ => false,
            }
    }

    /// The user opened the session or asked for it again.
    pub(crate) fn login_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active = Side::Remote;
        self.fc.update(cx, |c, cx| c.login_connect(cx));
        // The answer to `login_connect` is here already (a question, or "connecting"): the events come after this.
        self.sync_state(cx);
        let h = self.side_focus(Side::Remote, cx);
        window.focus(&h, cx);
        cx.notify();
    }

    fn login_tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((card, _)) = self.login.as_ref().and_then(|f| f.changed.as_ref()) {
            return card.clone().update(cx, |c, cx| c.tab(back, window, cx));
        }
        let stops = self.login_stops(cx);
        let at = stops.iter().position(|&s| {
            self.login_handle(s, cx)
                .is_some_and(|h| h.is_focused(window))
        });
        let to = match (at, back) {
            (None, false) => Some(0),
            (None, true) | (Some(0), true) => None,
            (Some(i), false) => Some(i + 1),
            (Some(i), true) => Some(i - 1),
        };
        match to.and_then(|i| stops.get(i)).copied() {
            Some(s) => {
                if let Some(h) = self.login_handle(s, cx) {
                    window.focus(&h, cx);
                }
            }
            // Past either end: the other panel, as Tab does in a list.
            None => self.set_active(Side::Local, window, cx),
        }
        cx.notify();
    }

    /// The card's main button: Connect, Sign in, Trust, Continue without encryption, Reconnect.
    fn login_yes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stage) = self.login_stage() else {
            return;
        };
        // A press is an answer to the card that was drawn: one that replaced it since (another certificate) isn't
        // answered by it, armed or not.
        if self
            .login
            .as_ref()
            .is_none_or(|f| f.stage.as_ref() != Some(&stage))
        {
            return cx.notify();
        }
        let now = cx.background_executor().now();
        if let Some(f) = self.login.as_mut()
            && f.pressed_through.is_some_and(|t| {
                now.saturating_duration_since(t) < crate::auth_card::TYPE_AHEAD_GRACE
            })
        {
            // Pressed again and again: each press is still the same answer.
            f.pressed_through = Some(now);
            return;
        }
        let prod = self.is_prod();
        match stage {
            Stage::Connecting => {}
            Stage::Lost(_) => self.login_open(window, cx),
            Stage::Ask(a) => match *a {
                Ask::Connect { .. } => self.login_open(window, cx),
                Ask::Changed { .. } => {}
                Ask::Plain | Ask::Confirm { .. } | Ask::Certificate { .. } => {
                    let Some(f) = self.login.as_mut() else { return };
                    if prod && !f.armed {
                        f.armed = true;
                    } else {
                        self.fc.update(cx, |c, cx| match *a {
                            Ask::Certificate { info, .. } => c.login_trust(info.sha256, cx),
                            Ask::Confirm { .. } => c.login_confirm(cx),
                            _ => c.login_agree_plain(cx),
                        });
                    }
                }
                Ask::Secret { .. } => self.login_submit(cx),
                Ask::Bucket { .. } => self.bucket_submit(cx),
            },
        }
        cx.notify();
    }

    fn login_submit(&mut self, cx: &mut Context<Self>) {
        let s3 = self.is_s3(cx);
        let user = match self.login_target(cx).and_then(|t| t.user.clone()) {
            Some(u) => u,
            None => match &self.login {
                Some(f) => f.fields.user.read(cx).text().trim().to_string(),
                None => return,
            },
        };
        let unencrypted = self.asks_unencrypted(cx);
        let Some(f) = self.login.as_mut() else { return };
        f.problem = if user.is_empty() {
            Some(if s3 {
                tr!("Type the access key ID first.").into()
            } else {
                tr!("Type the user name first.").into()
            })
        } else if user.chars().any(char::is_control) {
            Some(tr!("user can't contain control characters").into())
        } else if let Some(p) =
            (f.fields.password.read(cx).input_problem()).or(f.fields.token.read(cx).input_problem())
        {
            Some(crate::secure_input::problem_text(p).into())
        } else if f.fields.password.read(cx).is_empty() {
            Some(if s3 {
                tr!("Type the secret access key first.").into()
            } else {
                tr!("Type the password first.").into()
            })
        } else if f.remember && !f.fields.token.read(cx).is_empty() {
            Some(
                tr!(
                    "Temporary keys aren't remembered: untick Remember, or clear the session token."
                )
                .into(),
            )
        } else if f.remember && unencrypted && !f.unencrypted && s3 {
            Some(
                tr!(
                    safety,
                    "To remember it for an http server, tick that it may be used unencrypted, or untick Remember."
                )
                .into(),
            )
        } else if f.remember && unencrypted && !f.unencrypted {
            // Without it the vault would refuse to send what was saved: said here, before anything is sent.
            Some(
                tr!(
                    safety,
                    "To remember it for plain FTP, tick that it may be sent unencrypted, or untick Remember."
                )
                .into(),
            )
        } else {
            None
        };
        if f.problem.is_some() {
            return;
        }
        let secret = take_secret(&f.fields.password, s3, cx);
        if secret.expose().is_empty() {
            // Only spaces.
            f.problem = Some(tr!("Type the secret access key first.").into());
            return;
        }
        let token =
            Some(take_secret(&f.fields.token, s3, cx)).filter(|t| s3 && !t.expose().is_empty());
        let typed = Typed {
            user,
            secret,
            token,
            remember: f.remember,
            allow_unencrypted: f.unencrypted && unencrypted,
        };
        self.fc.update(cx, |c, cx| c.login_typed(typed, cx));
    }

    /// The bucket's name, and the secret key if it was typed again.
    fn bucket_submit(&mut self, cx: &mut Context<Self>) {
        let asks_user = self.retype_asks_user(cx);
        let Some(f) = self.login.as_mut() else { return };
        let name = myxterm_s3::BucketName::new(f.fields.bucket.read(cx).text().trim());
        let user = f.fields.user.read(cx).text().trim().to_string();
        let retyped = !f.fields.password.read(cx).is_empty();
        f.problem = if name.is_err() {
            Some(s3_problem_text(myxterm_sessions::s3::S3Problem::Bucket).into())
        } else if let Some(p) = f.fields.password.read(cx).input_problem() {
            Some(crate::secure_input::problem_text(p).into())
        } else if retyped && asks_user && user.is_empty() {
            Some(tr!("Type the access key ID first.").into())
        } else if user.chars().any(char::is_control) {
            Some(tr!("user can't contain control characters").into())
        } else {
            None
        };
        let (Ok(name), None) = (name, &f.problem) else {
            return;
        };
        let key = retyped.then(|| Retyped {
            user: asks_user.then_some(user),
            secret: take_secret(&f.fields.password, true, cx),
        });
        if key.as_ref().is_some_and(|k| k.secret.expose().is_empty()) {
            f.problem = Some(tr!("Type the secret access key first.").into());
            return;
        }
        self.fc.update(cx, |c, cx| c.login_bucket(name, key, cx));
    }

    /// Cancel, "Don't trust", Back: nothing more is sent.
    fn login_no(&mut self, cx: &mut Context<Self>) {
        self.fc.update(cx, |c, cx| c.login_cancel(None, cx));
        cx.notify();
    }

    fn login_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.modified() {
            return;
        }
        let fields = matches!(
            self.fc.read(cx).login_ask(),
            Some(Ask::Secret { .. } | Ask::Bucket { .. })
        );
        let in_field = |s| {
            self.login_handle(s, cx)
                .is_some_and(|h: FocusHandle| h.is_focused(window))
        };
        match k.key.as_str() {
            // Only from the fields: a button is pressed by its own Enter, and the other cards have no default.
            "enter"
                if fields
                    && [Stop::User, Stop::Password, Stop::Token, Stop::Bucket]
                        .into_iter()
                        .any(in_field) =>
            {
                self.login_yes(window, cx)
            }
            "escape" if matches!(self.login_stage(), Some(Stage::Connecting | Stage::Ask(_))) => {
                self.login_no(cx)
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The remote panel's content while there is no list to show; `None` when there is.
    pub(super) fn login_body(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let f = self.login.as_ref()?;
        let stage = self.login_stage()?;
        let prod = self.is_prod();
        let t = self.login_target(cx)?.clone();
        let button = |id: &'static str, label: &str, kind, h: &FocusHandle| {
            Workspace::button_kind(id, "", label.to_string(), kind)
                .debug_selector(move || id.into())
                .track_focus(h)
        };
        let yes = |id: &'static str, label: &str, kind, cx: &mut Context<Self>| {
            button(id, label, kind, &f.yes).on_click(cx.listener(
                |v, ev: &gpui::ClickEvent, window, cx| {
                    // The second half of a double-click is not the second press.
                    if ev.click_count() < 2 || !v.login.as_ref().is_some_and(|f| f.armed) {
                        v.login_yes(window, cx)
                    }
                },
            ))
        };
        let no = |id: &'static str, label: &str, cx: &mut Context<Self>| {
            button(id, label, ButtonKind::Secondary, &f.no)
                .on_click(cx.listener(|v, _, _, cx| v.login_no(cx)))
        };
        let row = || div().pt(px(4.0)).flex().flex_wrap().gap_2();
        let col = || div().flex().flex_col().gap_2();
        // A dangerous button names the second press (PROD).
        let arm = |label: &'static str| -> String {
            if f.armed {
                tr!(button, "Press again: {label} on PROD", label = label)
            } else {
                label.into()
            }
        };
        let danger = |prod| {
            if prod {
                ButtonKind::Danger
            } else {
                ButtonKind::Secondary
            }
        };
        let s3 = t.is_s3();
        let title = card_title(&t);
        let changed = f.changed.as_ref().map(|(card, _)| card.clone());
        let card = match stage {
            Stage::Ask(_) if changed.is_some() => div().children(changed),
            Stage::Connecting => card_frame(
                prod,
                tr!("Connecting to {address}\u{2026}", address = t.address()),
                col()
                    .child(note(
                        if t.plain() {
                            tr!(safety, "Without encryption.")
                        } else if s3 {
                            tr!("The certificate is checked before the key is used.")
                        } else {
                            tr!("The certificate is checked before the login name or a password is sent.")
                        },
                        if t.plain() { color::WARN } else { color::TEXT_SECONDARY },
                    ))
                    .child(row().child(no(
                        "login-stop",
                        tr!(ctx = "connecting card", "Cancel"),
                        cx,
                    ))),
            ),
            Stage::Lost(reason) => card_frame(
                prod,
                tr!(ctx = "commander", "Disconnected").into(),
                col()
                    .child(note(reason, color::TEXT_SECONDARY))
                    .child(note(
                        tr!("Transfers that were running failed; the queue below says what became of each. MyXterm doesn't connect again by itself."),
                        color::TEXT_TERTIARY,
                    ))
                    .child(row().child(yes(
                        "cmd-reconnect",
                        tr!(button, ctx = "card button", "Reconnect"),
                        ButtonKind::Secondary,
                        cx,
                    ))),
            ),
            Stage::Ask(a) => match *a {
                Ask::Connect { note: why } => card_frame(
                    prod,
                    title,
                    col()
                        .children(why.map(|w| note(note_text(&w, &t), color::WARN)))
                        .child(note(tr!("Not connected."), color::TEXT_SECONDARY))
                        .child(row().child(yes(
                            "login-connect",
                            tr!(button, ctx = "card button", "Connect"),
                            ButtonKind::Primary,
                            cx,
                        ))),
                ),
                Ask::Plain => card_frame(
                    prod,
                    if s3 {
                        tr!(safety, ctx = "card title", "http is not encrypted").into()
                    } else {
                        tr!(safety, ctx = "card title", "FTP is not encrypted").into()
                    },
                    col()
                        .child(note(
                            if s3 {
                                tr!(
                                    safety,
                                    "Every file, its name, the access key ID and any session token cross the network to {address} in clear text. Anyone on the way can read them and change what you see. The secret key itself is never sent. Nothing was sent yet.",
                                    address = t.address()
                                )
                            } else {
                                tr!(
                                safety,
                                "The login name, the password and every file cross the network to {address} in clear text. Anyone on the way can read them and change them. Nothing was sent yet.",
                                address = t.address()
                            )
                            },
                            color::WARN,
                        ))
                        .child(note(
                            if prod {
                                tr!(safety, "This is a production host: MyXterm asks before every connection.")
                            } else if s3 {
                                tr!("MyXterm asks once for this session on this computer. Use https where the server supports it.")
                            } else {
                                tr!("MyXterm asks once for this session on this computer. Use FTPS or SFTP where the server supports it.")
                            },
                            color::TEXT_SECONDARY,
                        ))
                        // No default button: Enter does nothing here (UI_SPEC §5).
                        .child(
                            row()
                                .child(no(
                                    "login-plain-no",
                                    tr!(button, ctx = "card button", "Cancel"),
                                    cx,
                                ))
                                .child(yes(
                                    "login-plain-yes",
                                    &arm(tr!(safety, "Connect without encryption")),
                                    danger(prod),
                                    cx,
                                )),
                        ),
                ),
                Ask::Confirm { label, imported } => card_frame(
                    prod,
                    if s3 {
                        tr!(safety, "Use the stored key?").into()
                    } else {
                        tr!(safety, "Send stored password?").into()
                    },
                    col()
                        .child(note(
                            if s3 {
                                tr!(
                                    safety,
                                    "\"{credential}\" is used only when you agree. Sign in to {address} with it?",
                                    credential = label,
                                    address = self.label()
                                )
                            } else {
                                tr!(
                                safety,
                                "\"{credential}\" is sent only when you agree. Send it to {address}?",
                                credential = label,
                                address = self.label()
                            )
                            },
                            color::TEXT_SECONDARY,
                        ))
                        .children(imported.then(|| {
                            note(crate::credentials_view::unproven_text(), color::TEXT_SECONDARY)
                        }))
                        .child(note(
                            if s3 && t.plain() {
                                tr!(safety, "The secret isn't sent, but files and names cross the network in clear text (http).")
                            } else if s3 {
                                tr!("It signs every request until you disconnect. The secret itself is never sent.")
                            } else if t.plain() {
                                tr!(safety, "It is sent in clear text (plain FTP).")
                            } else {
                                tr!("It is sent only after the server's certificate is verified.")
                            },
                            if t.plain() { color::WARN } else { color::TEXT_TERTIARY },
                        ))
                        .child(
                            row()
                                .child(no(
                                    "login-confirm-no",
                                    tr!(button, ctx = "card button", "Cancel"),
                                    cx,
                                ))
                                .child(yes(
                                    "login-confirm-yes",
                                    &arm(if s3 {
                                        tr!(button, ctx = "s3 card", "Use it")
                                    } else {
                                        tr!(button, ctx = "ftp card", "Send it")
                                    }),
                                    danger(prod),
                                    cx,
                                )),
                        ),
                ),
                // Trusting it isn't possible: the bucket is part of the host name (or it is AWS itself).
                Ask::Certificate {
                    host,
                    info,
                    before: false,
                } if !t.can_pin() => card_frame(
                    prod,
                    tr!(safety, ctx = "card title", "Untrusted certificate").into(),
                    col()
                        .child(note(
                            tr!(
                                safety,
                                "This computer doesn't trust the certificate {address} presented. Nothing was sent.",
                                address = host
                            ),
                            color::ERROR,
                        ))
                        .child(RdpView::cert_lines(&info))
                        .child(note(
                            if t.port_is_chosen() {
                                tr!(
                                    safety,
                                    "MyXterm can remember a certificate only for one server name. Here the bucket is part of the name: switch the session to \"bucket in the path\", or have this computer trust the server's certificate authority."
                                )
                            } else {
                                tr!(
                                    safety,
                                    "Every computer trusts the certificates of AWS, so something on the way may be answering in its place: a proxy that inspects https, or somebody else. Ask your network's administrator."
                                )
                            },
                            color::WARN,
                        ))
                        .child(row().child(no(
                            "login-cert-no",
                            tr!(button, ctx = "card button", "Cancel"),
                            cx,
                        ))),
                ),
                // It worked with another certificate until now: that isn't how one is met for the first time.
                Ask::Certificate {
                    info, before: true, ..
                } => card_frame(
                    prod,
                    tr!(safety, ctx = "card title", "Untrusted certificate").into(),
                    col()
                        .child(note(
                            tr!(
                                safety,
                                "This server's certificate was trusted until now. {address} now presents one that this computer doesn't trust, so MyXterm stopped the connection and sent nothing more.",
                                address = t.address()
                            ),
                            color::ERROR,
                        ))
                        .child(RdpView::cert_lines(&info))
                        .child(note(
                            tr!(
                                safety,
                                "The server may have a new certificate, or somebody on the way answers in its place. Ask its administrator before you connect again."
                            ),
                            color::WARN,
                        ))
                        .child(row().child(no(
                            "login-cert-no",
                            tr!(button, ctx = "card button", "Cancel"),
                            cx,
                        ))),
                ),
                Ask::Certificate { info, .. } => card_frame(
                    prod,
                    tr!(safety, ctx = "card title", "Untrusted certificate").into(),
                    col()
                        .child(note(
                            tr!(
                                safety,
                                "This computer doesn't trust the certificate {address} presented. Nothing was sent.",
                                address = t.address()
                            ),
                            color::TEXT_SECONDARY,
                        ))
                        .child(RdpView::cert_lines(&info))
                        .child(note(
                            tr!(
                                safety,
                                "If you trust it, the login and your files will be sent to this server. Compare the SHA-256 with the one its administrator sees. It is remembered for exactly this host and port."
                            ),
                            color::WARN,
                        ))
                        .child(
                            row()
                                .child(no(
                                    "login-cert-no",
                                    tr!(button, ctx = "card button", "Cancel"),
                                    cx,
                                ))
                                .child(yes(
                                    "login-cert-trust",
                                    &arm(tr!(safety, "Trust for this host and port")),
                                    danger(prod),
                                    cx,
                                )),
                        ),
                ),
                Ask::Changed {
                    pinned,
                    presented,
                    before,
                    ..
                } => {
                    let file = pins_path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "cert_pins.txt".into());
                    card_frame(
                        prod,
                        tr!(safety, ctx = "card title", "Certificate changed").into(),
                        col()
                            .child(note(
                                changed_lead(&t.address(), before),
                                color::ERROR,
                            ))
                            .child(
                                note("", color::TEXT_SECONDARY).child(crate::rdp_view::fingerprint_text(
                                    &tr!(ctx = "changed certificate card", "Trusted:   {fingerprint}",
                                        fingerprint = fingerprint_hex(&pinned)
                                    ),
                                ))
                                .font_family(theme::MONO_FONT),
                            )
                            .child(RdpView::cert_lines(&presented))
                            .child(note(
                                if before && t.can_pin() {
                                    tr!(
                                        safety,
                                        "The server may have a new certificate, or somebody on the way answers in its place. Ask its administrator before you connect again."
                                    )
                                    .into()
                                } else {
                                    tr!(
                                    safety,
                                    "If the server's certificate was replaced on purpose, remove the line “{line}” from {file} and connect again.",
                                    line = t.pin_line(),
                                    file = file
                                )
                                },
                                color::TEXT_TERTIARY,
                            ))
                            .child(row().child(no(
                                "login-changed-back",
                                tr!(button, ctx = "changed certificate card", "Back"),
                                cx,
                            ))),
                    )
                }
                Ask::Secret { why } => {
                    let why = why.map(|w| why_text(&w, s3));
                    self.secret_card(&t, why, prod, cx)
                }
                Ask::Bucket { why } => card_frame(
                    prod,
                    tr!(ctx = "card title", "Which bucket?").into(),
                    col()
                        .child(note(
                            tr!(
                                "The key may not list the buckets of {address}, or it is wrong: some servers answer the same to both. Type the name of the bucket the key is for.",
                                address = t.address()
                            ),
                            color::TEXT_SECONDARY,
                        ))
                        .children(why.map(|w| note(w, color::WARN)))
                        .child(f.fields.bucket.clone())
                        .child(note(
                            tr!("It is used in this tab. Add it to the session to keep it."),
                            color::TEXT_TERTIARY,
                        ))
                        .children(self.retype_asks_user(cx).then(|| f.fields.user.clone()))
                        .child(f.fields.password.clone())
                        .child(note(
                            tr!("Type the secret key again only if it may be wrong. Empty: the one from before."),
                            color::TEXT_TERTIARY,
                        ))
                        .children(f.problem.clone().map(|p| note(p, color::WARN)))
                        .child(
                            row()
                                .child(yes(
                                    "login-bucket-yes",
                                    tr!(button, ctx = "s3 card", "Open"),
                                    ButtonKind::Primary,
                                    cx,
                                ))
                                .child(no(
                                    "login-bucket-no",
                                    tr!(button, ctx = "card button", "Cancel"),
                                    cx,
                                )),
                        ),
                ),
            },
        };
        Some(
            crate::page_scroll::block(
                "cmd-login-card-bar",
                div().flex_1().min_h_0().flex().flex_col(),
                div()
                    .id("cmd-login-card")
                    .debug_selector(|| "cmd-login-card".into())
                    .track_focus(&f.root)
                    .capture_key_down(cx.listener(|v, ev: &KeyDownEvent, window, cx| {
                        if let Some((card, _)) = v.login.as_ref().and_then(|f| f.changed.as_ref()) {
                            return card.clone().update(cx, |c, cx| c.key(ev, window, cx));
                        }
                        let k = &ev.keystroke;
                        if k.key == "tab" && plain_tab(&k.modifiers) {
                            v.login_tab(k.modifiers.shift, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_action(cx.listener(|v, _: &crate::FocusNextControl, window, cx| {
                        v.login_tab(false, window, cx)
                    }))
                    .on_action(cx.listener(|v, _: &crate::FocusPrevControl, window, cx| {
                        v.login_tab(true, window, cx)
                    }))
                    .on_key_down(cx.listener(Self::login_key))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(12.0))
                    .py(px(20.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(card.flex_none()),
            )
            .into_any_element(),
        )
    }

    fn secret_card(
        &self,
        t: &Target,
        why: Option<String>,
        prod: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let Some(f) = self.login.as_ref() else {
            return div();
        };
        let store = crate::credentials_view::store_name();
        let s3 = t.is_s3();
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .children(why.map(|w| note(w, color::WARN)));
        body = match &t.user {
            Some(u) => body.child(note(
                if s3 {
                    tr!("Secret access key for {user}", user = u)
                } else {
                    tr!("Password for {user}", user = u)
                },
                color::TEXT_SECONDARY,
            )),
            None => body.child(f.fields.user.clone()),
        };
        body = body.child(f.fields.password.clone());
        if s3 {
            body = body.child(f.fields.token.clone());
        }
        match self.offer(cx) {
            Offer::Offered { .. } => {
                body = body.child(checkbox(
                    "login-remember",
                    &f.remember_box,
                    f.remember,
                    if s3 {
                        tr!(
                            "Remember this key in the {store} (after a successful sign-in)",
                            store = store
                        )
                    } else {
                        tr!(
                            "Remember this password in the {store} (after a successful sign-in)",
                            store = store
                        )
                    },
                    |v: &mut Self, _| {
                        if let Some(f) = v.login.as_mut() {
                            f.remember = !f.remember;
                            f.problem = None;
                        }
                    },
                    cx,
                ));
                if self.asks_unencrypted(cx) {
                    body = body.child(checkbox(
                        "login-unencrypted",
                        &f.unencrypted_box,
                        f.unencrypted,
                        if s3 {
                            tr!(
                                safety,
                                "It may be used without encryption with {host} (http)",
                                host = t.host_port().0
                            )
                        } else {
                            tr!(
                                safety,
                                "It may be sent unencrypted to {host} (plain FTP)",
                                host = t.host_port().0
                            )
                        },
                        |v: &mut Self, _| {
                            if let Some(f) = v.login.as_mut() {
                                f.unencrypted = !f.unencrypted;
                                f.problem = None;
                            }
                        },
                        cx,
                    ));
                }
            }
            Offer::NotOffered(_) if t.credential.is_some() => {
                body = body.child(note(
                    if s3 {
                        tr!(
                            "What you type here is used once. The session's saved key is changed in Credentials."
                        )
                    } else {
                        tr!(
                            "What you type here is used once. The session's saved password is changed in Credentials."
                        )
                    },
                    color::TEXT_TERTIARY,
                ));
            }
            Offer::NotOffered(_) => {}
        }
        body = body.child(note(
            if s3 {
                tr!(
                    "The secret key and the token are not written to the sessions file. The secret key signs each request and is never sent."
                )
            } else if t.plain() {
                tr!(safety, "It is sent in clear text. It is not written to the sessions file.")
            } else {
                tr!(
                    "It is sent only after the server's certificate is verified. It is not written to the sessions file."
                )
            },
            if t.plain() && !s3 {
                color::WARN
            } else {
                color::TEXT_TERTIARY
            },
        ));
        if s3 && t.plain() {
            body = body.child(note(
                tr!(
                    safety,
                    "http: files, names and a session token are sent in clear text."
                ),
                color::WARN,
            ));
        }
        if prod {
            body = body.child(note(
                if s3 {
                    tr!(
                        safety,
                        "PROD: you sign in to the production server {address}.",
                        address = t.address()
                    )
                } else {
                    tr!(
                        safety,
                        "PROD: the password is sent to the production host {address}.",
                        address = t.address()
                    )
                },
                color::PROD_TEXT,
            ));
        }
        body = body.children(f.problem.clone().map(|p| note(p, color::WARN)));
        let buttons = div()
            .pt(px(4.0))
            .flex()
            .flex_wrap()
            .gap_2()
            .child(
                Workspace::button_kind(
                    "login-sign-in",
                    "",
                    tr!(button, ctx = "card button", "Sign in"),
                    ButtonKind::Primary,
                )
                .track_focus(&f.yes)
                .on_click(cx.listener(|v, _, window, cx| v.login_yes(window, cx))),
            )
            .child(
                Workspace::button_kind(
                    "login-cancel",
                    "",
                    tr!(button, ctx = "card button", "Cancel"),
                    ButtonKind::Secondary,
                )
                .debug_selector(|| "login-cancel".into())
                .track_focus(&f.no)
                .on_click(cx.listener(|v, _, _, cx| v.login_no(cx))),
            );
        card_frame(prod, card_title(t), body.child(buttons))
    }
}
