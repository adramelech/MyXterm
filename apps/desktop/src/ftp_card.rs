//! The cards of an FTP or FTPS session in the Commander's remote panel (PROTO-006, issue #474): what
//! [`crate::file_conn::ftp`] asks before it connects, "connecting", and "disconnected". Drawn in place of the file list;
//! nothing here is a dialog and nothing resizes.
//!
//! Keyboard: the card takes it when the user opened the session or pressed something on the card before. A card that
//! appears by itself (a certificate question, a lost connection) never takes it from the local panel, a terminal or
//! another tab ([`CommanderView::sync_ftp`]), and "disconnected" doesn't put it on Reconnect: an Enter meant for the
//! list must not sign in. Tab goes through the card's controls and then to the local panel. The unencrypted, saved
//! password and certificate cards have no default button: Enter does nothing until a button is chosen, and on PROD
//! their button needs a second press (UI_SPEC §5).

use super::{CommanderView, Side};
use crate::file_conn::Conn;
use crate::file_conn::ftp::{FtpAsk, FtpTarget};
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
use myxterm_l10n::tr;
use myxterm_sessions::ftp::FtpMode;
use myxterm_tlstrust::fingerprint_hex;
use myxterm_vault::remember::Offer;

/// What the remote panel shows instead of the list.
#[derive(Clone, PartialEq)]
enum Stage {
    Connecting,
    Ask(Box<FtpAsk>),
    Lost(String),
}

/// The Tab stops of a card, in drawing order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    User,
    Password,
    Remember,
    Unencrypted,
    Yes,
    No,
}

pub(super) struct FtpCards {
    /// The saved session's name: the tab's title.
    pub name: String,
    /// The card itself: has the keyboard while no control of it does.
    root: FocusHandle,
    user: Entity<TextInput>,
    password: Entity<SecureInput>,
    remember_box: FocusHandle,
    unencrypted_box: FocusHandle,
    yes: FocusHandle,
    no: FocusHandle,
    remember: bool,
    unencrypted: bool,
    /// The connection the two ticks were given for ([`CommanderView::sync_ftp`]).
    ticked_for: Option<FtpTarget>,
    /// The card's dangerous button was pressed once (PROD).
    armed: bool,
    /// Why the card didn't go on (nothing typed, …).
    problem: Option<String>,
    stage: Option<Stage>,
    /// Where the listing on screen comes from: another host starts at its own start folder.
    pub listed: Option<FtpTarget>,
    /// The listing of the session's start folder, while it is awaited: if it fails, the login folder is shown.
    pub start: Option<(u64, String)>,
}

impl FtpCards {
    pub(super) fn new(name: String, cx: &mut Context<CommanderView>) -> FtpCards {
        FtpCards {
            name,
            root: cx.focus_handle(),
            user: cx.new(|cx| TextInput::new(tr!(ctx = "sign-in card", "User name"), "", cx)),
            password: cx.new(|cx| SecureInput::new(tr!(ctx = "sign-in card", "Password"), cx)),
            remember_box: cx.focus_handle(),
            unencrypted_box: cx.focus_handle(),
            yes: cx.focus_handle(),
            no: cx.focus_handle(),
            remember: false,
            unencrypted: false,
            ticked_for: None,
            armed: false,
            problem: None,
            stage: None,
            listed: None,
            start: None,
        }
    }
}

/// The transport's plate text and whether it is the warning one: words, never colour alone (Q3).
pub(super) fn transport_plate(mode: FtpMode) -> (&'static str, bool) {
    match mode {
        FtpMode::ExplicitTls => ("FTPS", false), // l10n: not-ui protocol name
        FtpMode::Plain => (tr!(safety, "FTP unencrypted"), true),
    }
}

impl CommanderView {
    fn ftp_target<'a>(&self, cx: &'a App) -> Option<&'a FtpTarget> {
        Some(&self.fc.read(cx).ftp()?.target)
    }

    /// FTPS or plain FTP, for a Commander with a connection of its own.
    pub(super) fn ftp_mode(&self, cx: &App) -> Option<FtpMode> {
        Some(self.ftp_target(cx)?.mode)
    }

    fn ftp_stage(&self) -> Option<Stage> {
        self.ftp.as_ref()?;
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
        self.ftp_target(cx).is_some_and(|t| t.user.is_none())
    }

    fn offers_remember(&self, cx: &App) -> bool {
        self.fc.read(cx).ftp_remember_offer().is_offered()
    }

    /// Whether a remembered password also needs "may be sent unencrypted" (plain FTP).
    fn asks_unencrypted(&self, cx: &App) -> bool {
        self.ftp.as_ref().is_some_and(|f| f.remember)
            && self.fc.read(cx).ftp_remember_offer()
                == Offer::Offered {
                    needs_unencrypted_consent: true,
                }
    }

    fn ftp_stops(&self, cx: &App) -> Vec<Stop> {
        match self.ftp_stage() {
            None => Vec::new(),
            Some(Stage::Connecting) => vec![Stop::No],
            Some(Stage::Lost(_)) => vec![Stop::Yes],
            Some(Stage::Ask(a)) => match *a {
                FtpAsk::Connect { .. } => vec![Stop::Yes],
                FtpAsk::Changed { .. } => vec![Stop::No],
                // The safe choice first.
                FtpAsk::Plain | FtpAsk::Confirm { .. } | FtpAsk::Certificate(_) => {
                    vec![Stop::No, Stop::Yes]
                }
                FtpAsk::Password { .. } => {
                    let mut v = Vec::new();
                    if self.asks_user(cx) {
                        v.push(Stop::User);
                    }
                    v.push(Stop::Password);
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

    fn ftp_handle(&self, s: Stop, cx: &App) -> Option<FocusHandle> {
        let f = self.ftp.as_ref()?;
        Some(match s {
            Stop::User => f.user.focus_handle(cx),
            Stop::Password => f.password.focus_handle(cx),
            Stop::Remember => f.remember_box.clone(),
            Stop::Unencrypted => f.unencrypted_box.clone(),
            Stop::Yes => f.yes.clone(),
            Stop::No => f.no.clone(),
        })
    }

    /// Where the keyboard goes when the user turns to the remote panel while a card is there: the first empty field of
    /// the password card, the Connect or Reconnect button, else the card itself (nothing selected).
    pub(super) fn ftp_focus(&self, cx: &App) -> Option<FocusHandle> {
        let f = self.ftp.as_ref()?;
        let stop = match self.ftp_stage()? {
            Stage::Connecting => None,
            Stage::Lost(_) => Some(Stop::Yes),
            Stage::Ask(a) => match *a {
                FtpAsk::Connect { .. } => Some(Stop::Yes),
                FtpAsk::Plain
                | FtpAsk::Confirm { .. }
                | FtpAsk::Certificate(_)
                | FtpAsk::Changed { .. } => None,
                FtpAsk::Password { .. } => {
                    if self.asks_user(cx) && f.user.read(cx).text().trim().is_empty() {
                        Some(Stop::User)
                    } else {
                        Some(Stop::Password)
                    }
                }
            },
        };
        match stop {
            Some(s) => self.ftp_handle(s, cx),
            None => Some(f.root.clone()),
        }
    }

    fn ftp_card_focused(&self, window: &Window, cx: &App) -> bool {
        let Some(f) = &self.ftp else { return false };
        f.root.is_focused(window)
            || [
                Stop::User,
                Stop::Password,
                Stop::Remember,
                Stop::Unencrypted,
                Stop::Yes,
                Stop::No,
            ]
            .into_iter()
            .filter_map(|s| self.ftp_handle(s, cx))
            .any(|h| h.is_focused(window))
    }

    /// Called before every draw: when the card changed, what was typed on the old one is wiped, nothing stays armed,
    /// and the keyboard follows only if it was on the remote side of this view already. The ticks of the password card
    /// last from that card over "connecting" to the next one for the same server; any other card, or another server, is
    /// another question.
    pub(super) fn sync_ftp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ftp.is_none() {
            return;
        }
        let stage = self.ftp_stage();
        if self.ftp.as_ref().is_some_and(|f| f.stage == stage) {
            return;
        }
        let had = self.ftp_card_focused(window, cx)
            || self.remote.focus.is_focused(window)
            // A card of the queue that went away with the connection.
            || self.card.is_none() && self.card_focus.is_focused(window);
        let target = self.ftp_target(cx).cloned();
        // Nobody pressed for these two: the card has the keyboard, its button only after a Tab.
        let by_itself = match &stage {
            Some(Stage::Lost(_)) => true,
            Some(Stage::Ask(a)) => matches!(**a, FtpAsk::Connect { note: Some(_) }),
            Some(Stage::Connecting) | None => false,
        };
        if let Some(f) = self.ftp.as_mut() {
            let password = |s: &Option<Stage>| matches!(s, Some(Stage::Ask(a)) if matches!(**a, FtpAsk::Password { .. }));
            let connecting = stage == Some(Stage::Connecting) && password(&f.stage);
            let keep = f.ticked_for == target && (connecting || password(&stage));
            if !keep {
                f.remember = false;
                f.unencrypted = false;
            }
            f.ticked_for = target.filter(|_| keep || password(&stage));
            f.stage = stage;
            f.armed = false;
            f.problem = None;
            f.password.update(cx, |p, cx| p.clear(cx));
        }
        if had {
            let h = match &self.ftp {
                Some(f) if by_itself => f.root.clone(),
                _ => self.side_focus(Side::Remote, cx),
            };
            window.focus(&h, cx);
        }
    }

    /// "Remember" and "may be sent unencrypted".
    #[cfg(test)]
    pub(crate) fn ftp_ticks_for_test(&self) -> (bool, bool) {
        self.ftp
            .as_ref()
            .map_or((false, false), |f| (f.remember, f.unencrypted))
    }

    /// Nothing is connected or being asked: the tab waits for Connect or Reconnect.
    pub(crate) fn ftp_idle(&self, cx: &App) -> bool {
        self.ftp.is_some()
            && match &self.fc.read(cx).conn {
                Conn::Asking(a) => matches!(**a, FtpAsk::Connect { .. }),
                Conn::Unavailable(_) => true,
                _ => false,
            }
    }

    /// The user opened the session or asked for it again.
    pub(crate) fn ftp_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active = Side::Remote;
        self.fc.update(cx, |c, cx| c.ftp_connect(cx));
        // The answer to `ftp_connect` is here already (a question, or "connecting"): the events come after this.
        self.sync_state(cx);
        let h = self.side_focus(Side::Remote, cx);
        window.focus(&h, cx);
        cx.notify();
    }

    fn ftp_tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let stops = self.ftp_stops(cx);
        let at = stops
            .iter()
            .position(|&s| self.ftp_handle(s, cx).is_some_and(|h| h.is_focused(window)));
        let to = match (at, back) {
            (None, false) => Some(0),
            (None, true) | (Some(0), true) => None,
            (Some(i), false) => Some(i + 1),
            (Some(i), true) => Some(i - 1),
        };
        match to.and_then(|i| stops.get(i)).copied() {
            Some(s) => {
                if let Some(h) = self.ftp_handle(s, cx) {
                    window.focus(&h, cx);
                }
            }
            // Past either end: the other panel, as Tab does in a list.
            None => self.set_active(Side::Local, window, cx),
        }
        cx.notify();
    }

    /// The card's main button: Connect, Sign in, Trust, Continue without encryption, Reconnect.
    fn ftp_yes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stage) = self.ftp_stage() else {
            return;
        };
        // A press is an answer to the card that was drawn: one that replaced it since (another certificate) isn't
        // answered by it, armed or not.
        if self
            .ftp
            .as_ref()
            .is_none_or(|f| f.stage.as_ref() != Some(&stage))
        {
            return cx.notify();
        }
        let prod = self.is_prod();
        match stage {
            Stage::Connecting => {}
            Stage::Lost(_) => self.ftp_open(window, cx),
            Stage::Ask(a) => match *a {
                FtpAsk::Connect { .. } => self.ftp_open(window, cx),
                FtpAsk::Changed { .. } => {}
                FtpAsk::Plain | FtpAsk::Confirm { .. } | FtpAsk::Certificate(_) => {
                    let Some(f) = self.ftp.as_mut() else { return };
                    if prod && !f.armed {
                        f.armed = true;
                    } else {
                        self.fc.update(cx, |c, cx| match *a {
                            FtpAsk::Certificate(info) => c.ftp_trust(info.sha256, cx),
                            FtpAsk::Confirm { .. } => c.ftp_confirm(cx),
                            _ => c.ftp_agree_plain(cx),
                        });
                    }
                }
                FtpAsk::Password { .. } => self.ftp_submit(cx),
            },
        }
        cx.notify();
    }

    fn ftp_submit(&mut self, cx: &mut Context<Self>) {
        let user = match self.ftp_target(cx).and_then(|t| t.user.clone()) {
            Some(u) => u,
            None => match &self.ftp {
                Some(f) => f.user.read(cx).text().trim().to_string(),
                None => return,
            },
        };
        let unencrypted = self.asks_unencrypted(cx);
        let Some(f) = self.ftp.as_mut() else { return };
        f.problem = if user.is_empty() {
            Some(tr!("Type the user name first.").into())
        } else if user.chars().any(char::is_control) {
            Some(tr!("user can't contain control characters").into())
        } else if let Some(p) = f.password.read(cx).input_problem() {
            Some(crate::secure_input::problem_text(p).into())
        } else if f.password.read(cx).is_empty() {
            Some(tr!("Type the password first.").into())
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
        // Both wipe on drop; the vault's own type is what the engine and the store take.
        let typed = f.password.update(cx, |p, cx| p.take_secret(cx));
        let password = myxterm_vault::Secret::from_slice(typed.expose().as_bytes());
        drop(typed);
        let (remember, may) = (f.remember, f.unencrypted && unencrypted);
        self.fc
            .update(cx, |c, cx| c.ftp_sign_in(user, password, remember, may, cx));
    }

    /// Cancel, "Don't trust", Back: nothing more is sent.
    fn ftp_no(&mut self, cx: &mut Context<Self>) {
        self.fc.update(cx, |c, cx| c.ftp_cancel(None, cx));
        cx.notify();
    }

    fn ftp_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.modified() {
            return;
        }
        let password_card = matches!(self.fc.read(cx).ftp_ask(), Some(FtpAsk::Password { .. }));
        let in_field = |s| {
            self.ftp_handle(s, cx)
                .is_some_and(|h: FocusHandle| h.is_focused(window))
        };
        match k.key.as_str() {
            // Only from the fields: a button is pressed by its own Enter, and the other cards have no default.
            "enter" if password_card && (in_field(Stop::User) || in_field(Stop::Password)) => {
                self.ftp_yes(window, cx)
            }
            "escape" if matches!(self.ftp_stage(), Some(Stage::Connecting | Stage::Ask(_))) => {
                self.ftp_no(cx)
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The remote panel's content while there is no list to show; `None` when there is.
    pub(super) fn ftp_body(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let f = self.ftp.as_ref()?;
        let stage = self.ftp_stage()?;
        let prod = self.is_prod();
        let t = self.ftp_target(cx)?.clone();
        let button = |id: &'static str, label: &str, kind, h: &FocusHandle| {
            Workspace::button_kind(id, "", label.to_string(), kind)
                .debug_selector(move || id.into())
                .track_focus(h)
        };
        let yes = |id: &'static str, label: &str, kind, cx: &mut Context<Self>| {
            button(id, label, kind, &f.yes).on_click(cx.listener(
                |v, ev: &gpui::ClickEvent, window, cx| {
                    // The second half of a double-click is not the second press.
                    if ev.click_count() < 2 || !v.ftp.as_ref().is_some_and(|f| f.armed) {
                        v.ftp_yes(window, cx)
                    }
                },
            ))
        };
        let no = |id: &'static str, label: &str, cx: &mut Context<Self>| {
            button(id, label, ButtonKind::Secondary, &f.no)
                .on_click(cx.listener(|v, _, _, cx| v.ftp_no(cx)))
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
        let scheme = t.mode.scheme();
        let card = match stage {
            Stage::Connecting => card_frame(
                prod,
                tr!("Connecting to {address}\u{2026}", address = t.address()),
                col()
                    .child(note(
                        if t.plain() {
                            tr!(safety, "Without encryption.")
                        } else {
                            tr!("The certificate is checked before the login name or a password is sent.")
                        },
                        if t.plain() { color::WARN } else { color::TEXT_SECONDARY },
                    ))
                    .child(row().child(no(
                        "ftp-stop",
                        tr!(button, ctx = "card button", "Cancel"),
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
                        tr!(button, ctx = "commander", "Reconnect"),
                        ButtonKind::Secondary,
                        cx,
                    ))),
            ),
            Stage::Ask(a) => match *a {
                FtpAsk::Connect { note: why } => card_frame(
                    prod,
                    format!("{} · {}", scheme.to_uppercase(), t.address()),
                    col()
                        .children(why.map(|w| note(w, color::WARN)))
                        .child(note(tr!("Not connected."), color::TEXT_SECONDARY))
                        .child(row().child(yes(
                            "ftp-connect",
                            tr!(button, ctx = "card button", "Connect"),
                            ButtonKind::Primary,
                            cx,
                        ))),
                ),
                FtpAsk::Plain => card_frame(
                    prod,
                    tr!(safety, ctx = "card title", "FTP is not encrypted").into(),
                    col()
                        .child(note(
                            tr!(
                                safety,
                                "The login name, the password and every file cross the network to {address} in clear text. Anyone on the way can read them and change them. Nothing was sent yet.",
                                address = t.address()
                            ),
                            color::WARN,
                        ))
                        .child(note(
                            if prod {
                                tr!(safety, "This is a production host: MyXterm asks before every connection.")
                            } else {
                                tr!("MyXterm asks once for this session on this computer. Use FTPS or SFTP where the server supports it.")
                            },
                            color::TEXT_SECONDARY,
                        ))
                        // No default button: Enter does nothing here (UI_SPEC §5).
                        .child(
                            row()
                                .child(no(
                                    "ftp-plain-no",
                                    tr!(button, ctx = "card button", "Cancel"),
                                    cx,
                                ))
                                .child(yes(
                                    "ftp-plain-yes",
                                    &arm(tr!(safety, "Connect without encryption")),
                                    danger(prod),
                                    cx,
                                )),
                        ),
                ),
                FtpAsk::Confirm { label, imported } => card_frame(
                    prod,
                    tr!(safety, "Send stored password?").into(),
                    col()
                        .child(note(
                            tr!(
                                safety,
                                "\"{credential}\" is sent only when you agree. Send it to {address}?",
                                credential = label,
                                address = self.label()
                            ),
                            color::TEXT_SECONDARY,
                        ))
                        .children(imported.then(|| {
                            note(crate::credentials_view::unproven_text(), color::TEXT_SECONDARY)
                        }))
                        .child(note(
                            if t.plain() {
                                tr!(safety, "It is sent in clear text (plain FTP).")
                            } else {
                                tr!("It is sent only after the server's certificate is verified.")
                            },
                            if t.plain() { color::WARN } else { color::TEXT_TERTIARY },
                        ))
                        .child(
                            row()
                                .child(no(
                                    "ftp-confirm-no",
                                    tr!(button, ctx = "card button", "Cancel"),
                                    cx,
                                ))
                                .child(yes(
                                    "ftp-confirm-yes",
                                    &arm(tr!(button, ctx = "ftp card", "Send it")),
                                    danger(prod),
                                    cx,
                                )),
                        ),
                ),
                FtpAsk::Certificate(info) => card_frame(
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
                                    "ftp-cert-no",
                                    tr!(button, ctx = "card button", "Cancel"),
                                    cx,
                                ))
                                .child(yes(
                                    "ftp-cert-trust",
                                    &arm(tr!(safety, "Trust for this host and port")),
                                    danger(prod),
                                    cx,
                                )),
                        ),
                ),
                FtpAsk::Changed { pinned, presented } => {
                    let file = pins_path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "cert_pins.txt".into());
                    card_frame(
                        prod,
                        tr!(safety, ctx = "card title", "Certificate changed").into(),
                        col()
                            .child(note(
                                tr!(
                                    safety,
                                    "The certificate of {address} is not the one you trusted. MyXterm stopped before sending anything.",
                                    address = t.address()
                                ),
                                color::ERROR,
                            ))
                            .child(
                                note(
                                    tr!(ctx = "changed certificate card", "Trusted:   {fingerprint}",
                                        fingerprint = fingerprint_hex(&pinned)
                                    ),
                                    color::TEXT_SECONDARY,
                                )
                                .font_family(theme::MONO_FONT),
                            )
                            .child(RdpView::cert_lines(&presented))
                            .child(note(
                                tr!(
                                    safety,
                                    "If the server's certificate was replaced on purpose, remove the line “{line}” from {file} and connect again.",
                                    line = t.pin_line(),
                                    file = file
                                ),
                                color::TEXT_TERTIARY,
                            ))
                            .child(row().child(no(
                                "ftp-changed-back",
                                tr!(button, ctx = "changed certificate card", "Back"),
                                cx,
                            ))),
                    )
                }
                FtpAsk::Password { why } => self.ftp_password_card(&t, why, prod, cx),
            },
        };
        Some(
            div()
                .id("cmd-ftp-card")
                .debug_selector(|| "cmd-ftp-card".into())
                .track_focus(&f.root)
                .capture_key_down(cx.listener(|v, ev: &KeyDownEvent, window, cx| {
                    let k = &ev.keystroke;
                    if k.key == "tab" && plain_tab(&k.modifiers) {
                        v.ftp_tab(k.modifiers.shift, window, cx);
                        cx.stop_propagation();
                    }
                }))
                .on_action(cx.listener(|v, _: &crate::FocusNextControl, window, cx| {
                    v.ftp_tab(false, window, cx)
                }))
                .on_action(cx.listener(|v, _: &crate::FocusPrevControl, window, cx| {
                    v.ftp_tab(true, window, cx)
                }))
                .on_key_down(cx.listener(Self::ftp_key))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(12.0))
                .py(px(20.0))
                .flex()
                .flex_col()
                .items_center()
                .child(card.flex_none())
                .into_any_element(),
        )
    }

    fn ftp_password_card(
        &self,
        t: &FtpTarget,
        why: Option<String>,
        prod: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let Some(f) = self.ftp.as_ref() else {
            return div();
        };
        let store = crate::credentials_view::store_name();
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .children(why.map(|w| note(w, color::WARN)));
        body = match &t.user {
            Some(u) => body.child(note(
                tr!("Password for {user}", user = u),
                color::TEXT_SECONDARY,
            )),
            None => body.child(f.user.clone()),
        };
        body = body.child(f.password.clone());
        match self.fc.read(cx).ftp_remember_offer() {
            Offer::Offered { .. } => {
                body = body.child(checkbox(
                    "ftp-remember",
                    &f.remember_box,
                    f.remember,
                    tr!(
                        "Remember this password in the {store} (after a successful sign-in)",
                        store = store
                    ),
                    |v: &mut Self, _| {
                        if let Some(f) = v.ftp.as_mut() {
                            f.remember = !f.remember;
                            f.problem = None;
                        }
                    },
                    cx,
                ));
                if self.asks_unencrypted(cx) {
                    body = body.child(checkbox(
                        "ftp-unencrypted",
                        &f.unencrypted_box,
                        f.unencrypted,
                        tr!(
                            safety,
                            "It may be sent unencrypted to {host} (plain FTP)",
                            host = t.host
                        ),
                        |v: &mut Self, _| {
                            if let Some(f) = v.ftp.as_mut() {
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
                    tr!(
                        "What you type here is used once. The session's saved password is changed in Credentials."
                    ),
                    color::TEXT_TERTIARY,
                ));
            }
            Offer::NotOffered(_) => {}
        }
        body = body.child(note(
            if t.plain() {
                tr!(safety, "It is sent in clear text. It is not written to the sessions file.")
            } else {
                tr!(
                    "It is sent only after the server's certificate is verified. It is not written to the sessions file."
                )
            },
            if t.plain() {
                color::WARN
            } else {
                color::TEXT_TERTIARY
            },
        ));
        if prod {
            body = body.child(note(
                tr!(
                    safety,
                    "PROD: the password is sent to the production host {address}.",
                    address = t.address()
                ),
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
                    "ftp-sign-in",
                    "",
                    tr!(button, ctx = "card button", "Sign in"),
                    ButtonKind::Primary,
                )
                .track_focus(&f.yes)
                .on_click(cx.listener(|v, _, window, cx| v.ftp_yes(window, cx))),
            )
            .child(
                Workspace::button_kind(
                    "ftp-cancel",
                    "",
                    tr!(button, ctx = "card button", "Cancel"),
                    ButtonKind::Secondary,
                )
                .track_focus(&f.no)
                .on_click(cx.listener(|v, _, _, cx| v.ftp_no(cx))),
            );
        card_frame(
            prod,
            format!("{} · {}", t.mode.scheme().to_uppercase(), t.address()),
            body.child(buttons),
        )
    }
}
