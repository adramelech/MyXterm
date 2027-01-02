//! The Remote Desktop Gateway of a tab (PROTO-106): its part of the sign-in card, its password, its certificate, the
//! message to accept, and what its policy takes away. The helper does the protocol (`engines/rdp-engine/src/gateway.rs`).
//!
//! - The gateway's password goes to the gateway only, and only after its certificate was verified. The computer's
//!   password goes to the gateway too only where the session says "same user", and the card says so.
//! - A saved password is released only if its credential names the gateway itself, as for a proxy or a jump host.
//! - A computer behind a gateway isn't the computer of that name reached directly or through another gateway: its trusted
//!   certificate, its NLA record and the agreement about shared folders are kept for the pair.

use super::*;
use myxterm_rdp::proto::{GatewayLimits, GatewayRequest};
use myxterm_rdp::{FailKind, FailPhase};
use myxterm_sessions::RdpGateway;

/// Gateways' certificates are pinned apart from computers'.
const GATEWAY_PINS: &str = "rdg";

/// Longest message shown (Windows Server takes 32,000 characters). One that is longer can't be accepted: nobody says yes to what they weren't shown.
const MAX_MESSAGE_CHARS: usize = 32 * 1024;
const MAX_MESSAGE_LINES: usize = 500;

/// A gateway's message as the card shows it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Message {
    pub(super) text: String,
    /// Longer than the card shows.
    pub(super) cut: bool,
}

/// Whose certificate a card is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Whose {
    Computer,
    Gateway,
}

/// A trusted certificate.
pub(super) type Pin = Option<[u8; 32]>;

pub(super) struct Gateway {
    /// `None`: the session connects directly, and nothing below is used.
    pub(super) cfg: Option<RdpGateway>,
    pub(super) user: gpui::Entity<TextInput>,
    pub(super) password: gpui::Entity<SecureInput>,
    /// Read it through [`Gateway::login`].
    pub(super) credential: Named,
    /// Whether the session still goes through this gateway and names that credential, asked anew at every use.
    still: myxterm_sshterm::broker::Still,
    /// What `still` said, while the card is being drawn.
    drawing: std::cell::Cell<Option<bool>>,
    pub(super) use_credential: bool,
    pub(super) remember: bool,
    pub(super) credential_focus: FocusHandle,
    pub(super) remember_focus: FocusHandle,
    /// This attempt signs in at the gateway with the gateway's saved credential, or typed text left its field.
    sends_saved: bool,
    typed_sent: bool,
    sent_user: String,
    pending: Option<PendingRemember>,
    task: Option<Task<()>>,
    save: Option<Task<()>>,
    pub(super) limits: GatewayLimits,
}

/// What Tab finds of the gateway on the card.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GatewayShape {
    pub credential: bool,
    pub password: bool,
    pub remember: bool,
}

fn needs_both() -> &'static str {
    tr!("The gateway needs a user name and a password. Nothing was sent.")
}

/// Whether what is known about a computer (certificate, NLA) was learned on the way this session takes.
pub(super) fn new_place(entry: &Entry) -> bool {
    entry.desktop.gateway.as_ref().is_some_and(|g| {
        let host = record_host(entry.host.trim(), Some(g));
        let port = entry.port.unwrap_or(RDP_PORT);
        host_security().is_none_or(|h| h.get(&host, port) == myxterm_rdp::host_security::Seen::None)
    })
}

/// The name under which the NLA record and the folder agreement of a computer are kept. `>` is in no host name.
pub(super) fn record_host(host: &str, gateway: Option<&RdpGateway>) -> String {
    match gateway {
        Some(g) => format!("{}>{host}", g.address()),
        None => host.to_string(),
    }
}

/// The scope of a computer's certificate pin.
pub(super) fn computer_scope(gateway: Option<&RdpGateway>) -> String {
    match gateway {
        Some(g) => format!("{}@{}", myxterm_rdp::PIN_SCOPE, g.address()),
        None => myxterm_rdp::PIN_SCOPE.to_string(),
    }
}

/// Whether a certificate is trusted for the computer of `entry`, behind its gateway if it has one.
pub(super) fn computer_pinned(entry: &Entry) -> bool {
    let scope = computer_scope(entry.desktop.gateway.as_ref());
    let port = entry.port.unwrap_or(super::RDP_PORT);
    stored_pin(&scope, entry.host.trim(), port).is_ok_and(|pin| pin.is_some())
}

fn named(g: Option<&RdpGateway>) -> Named {
    crate::ssh_tab::credential_label(&Entry {
        credential: g.and_then(|g| g.credential.clone()),
        ..Entry::default()
    })
}

/// The gateway's message as shown: lines and plain characters, one empty line at most between two others.
fn message_text(text: &str) -> Message {
    let (mut out, mut chars, mut lines, mut cut) = (String::new(), 0, 0, false);
    let mut gap = false;
    for line in text.split('\n') {
        let line: String = (line.chars())
            .filter_map(|c| match c {
                '\t' => Some(' '),
                c if c.is_control() || crate::remote_desktop::invisible(c) => None,
                c => Some(c),
            })
            .collect();
        let line = line.trim_end();
        if line.is_empty() {
            gap = lines > 0;
            continue;
        }
        let room = MAX_MESSAGE_CHARS - chars;
        if lines + usize::from(gap) >= MAX_MESSAGE_LINES || room == 0 {
            cut = true;
            break;
        }
        if lines > 0 {
            out.push('\n');
        }
        if std::mem::take(&mut gap) {
            out.push('\n');
            lines += 1;
        }
        lines += 1;
        let end = line.char_indices().nth(room).map(|(at, _)| at);
        out.push_str(&line[..end.unwrap_or(line.len())]);
        chars += line.chars().count().min(room);
        cut = end.is_some();
        if cut {
            break;
        }
    }
    Message { text: out, cut }
}

fn destination(host: &str, prod: bool) -> myxterm_vault::Destination<'_> {
    myxterm_vault::Destination {
        // Judged in `gateway_request` and `release`: a name with and without its domain can be one account.
        user: None,
        host,
        encrypted: true,
        prod,
        // The credential names this gateway itself: a session edited (or synced) to another one sends nothing.
        exact_scope: true,
        // Connect on the card that names the credential, each time.
        confirmed: true,
        in_band: false,
    }
}

/// Who signs in at the gateway: the name sent, and the one saved with the session (or its gateway).
struct Who {
    sent: String,
    own: Option<String>,
}

impl Who {
    /// Why the saved password of user `of` isn't for this one.
    fn refuses(&self, of: &Option<String>) -> Option<String> {
        other_user(of, &self.own, &self.sent).map(|of| {
            tr!(
                "The saved credential can't be used: {e}",
                e = tr!("it is for user {user}", user = of)
            )
        })
    }
}

/// A saved password for the gateway `host`, as text, unless the session was changed meanwhile. Blocks on the keychain.
fn release(
    id: &str,
    still: &myxterm_sshterm::broker::Still,
    who: &Who,
    host: &str,
    prod: bool,
) -> Result<Zeroizing<String>, String> {
    use myxterm_vault::Error as E;
    let rel = crate::ssh_tab::release_if(id, still, &destination(host, prod)).map_err(|e| match e {
        None => tr!(
            "The saved credential can't be used: {e}",
            e = tr!("the session changed meanwhile")
        ),
        Some(E::ScopeNotExact { .. } | E::HostNotAllowed { .. } | E::AnyHostToProd(_)) => tr!(
            safety,
            "The saved password isn't meant for the gateway {gateway}: nothing was sent. Type the password, or add the gateway to the hosts of that credential in Credentials.",
            gateway = host
        ),
        Some(e) => tr!("The saved credential can't be used: {e}", e = e),
    })?;
    // The tab may have been opened before the record could be read.
    if let Some(said) = who.refuses(&rel.username) {
        return Err(said);
    }
    String::from_utf8(rel.secret.expose().to_vec())
        .map(Zeroizing::new)
        .map_err(|_| tr!("the saved password isn't valid text").to_string())
}

impl Gateway {
    pub(super) fn new(entry: &Entry, cx: &mut Context<RdpView>) -> Gateway {
        let mut g = Gateway {
            cfg: None,
            user: cx
                .new(|cx| TextInput::new(tr!("User name (DOMAIN\\user or user@domain)"), "", cx)),
            password: cx.new(|cx| SecureInput::new(tr!(ctx = "sign-in card", "Password"), cx)),
            credential: None,
            still: Default::default(),
            drawing: Default::default(),
            use_credential: false,
            remember: false,
            credential_focus: cx.focus_handle().tab_stop(true),
            remember_focus: cx.focus_handle().tab_stop(true),
            sends_saved: false,
            typed_sent: false,
            sent_user: String::new(),
            pending: None,
            task: None,
            save: None,
            limits: GatewayLimits::default(),
        };
        g.set(entry, cx);
        g
    }

    /// Takes over the session's gateway. What was typed or ticked for another one is gone.
    pub(super) fn set(&mut self, entry: &Entry, cx: &mut Context<RdpView>) {
        let new = entry.desktop.gateway.clone();
        if self.cfg == new {
            // The computer behind it may be another one now.
            self.follow(entry);
            return;
        }
        self.credential = named(new.as_ref());
        self.follow(entry);
        let refused = (self.credential.as_ref()).is_some_and(|c| crate::ssh_tab::is_rejected(&c.0));
        self.use_credential = self.credential.is_some() && !refused;
        self.remember = false;
        let user = (new.as_ref().and_then(|g| g.user.clone()))
            .or_else(|| self.credential.as_ref().and_then(|c| c.2.clone()))
            .unwrap_or_default();
        self.user.update(cx, |u, cx| u.set_text(&user, cx));
        self.password.update(cx, |p, cx| p.clear(cx));
        self.cfg = new;
    }

    /// `still` for the credential held now.
    fn follow(&mut self, entry: &Entry) {
        self.still = (self.credential.as_ref()).map_or_else(Default::default, |c| {
            crate::place::still_gateway(entry, &c.0)
        });
    }

    /// The saved credential, as long as the session goes through this gateway and names it (as `RdpView::login`).
    pub(super) fn login(&self) -> Option<&(String, String, Option<String>)> {
        (self.credential.as_ref())
            .filter(|_| self.drawing.get().unwrap_or_else(|| self.still.holds()))
    }

    /// The card is being drawn (or no longer): the sessions file is asked once per drawing.
    pub(super) fn draw(&self, now: bool) {
        self.drawing.set(now.then(|| self.still.holds()));
    }

    /// Its own user name and password are asked on the card.
    pub(super) fn asks(&self) -> bool {
        self.cfg.as_ref().is_some_and(|g| !g.same_user)
    }

    pub(super) fn uses_saved(&self) -> bool {
        self.use_credential && self.login().is_some()
    }

    fn refused(&self) -> Option<(String, String)> {
        self.login()
            .filter(|c| crate::ssh_tab::is_rejected(&c.0))
            .map(|(id, label, _)| (id.clone(), label.clone()))
    }

    /// Nothing of the attempt that ended goes on.
    pub(super) fn end(&mut self) {
        self.task = None;
        self.pending = None;
    }
}

impl RdpView {
    pub(super) fn gw(&self) -> Option<&RdpGateway> {
        self.gateway.cfg.as_ref()
    }

    /// The computer's name in the NLA record and the agreements about folders.
    pub(super) fn record_host(&self) -> String {
        match self.ssh.key() {
            Some(way) => format!("{way}>{}", self.host),
            None => record_host(&self.host, self.gw()),
        }
    }

    /// Where a certificate is kept: scope, host, port.
    pub(super) fn pin_place(&self, whose: Whose) -> (String, String, u16) {
        match (whose, self.gw()) {
            (Whose::Gateway, Some(g)) => (GATEWAY_PINS.into(), g.host.trim().into(), g.port()),
            (_, g) => {
                let scope = match self.ssh.key() {
                    Some(way) => format!("{}@{way}", myxterm_rdp::PIN_SCOPE),
                    None => computer_scope(g),
                };
                (scope, self.host.clone(), self.port)
            }
        }
    }

    /// `host:port` of whose certificate it is; a computer behind a gateway is named with it.
    pub(super) fn cert_address(&self, whose: Whose) -> String {
        match (whose, self.gw()) {
            (Whose::Gateway, Some(g)) => g.address(),
            _ => self.address(),
        }
    }

    /// The trusted certificates of the computer and of the gateway.
    pub(super) fn stored_pins(&self) -> Result<(Pin, Pin), String> {
        let pin = |whose| {
            let (scope, host, port) = self.pin_place(whose);
            stored_pin(&scope, &host, port)
        };
        let gateway = match self.gw() {
            Some(_) => pin(Whose::Gateway)?,
            None => None,
        };
        Ok((pin(Whose::Computer)?, gateway))
    }

    /// The gateway part of a connection, from the card. `user`: who signs in to the computer. Reads no password.
    pub(super) fn gateway_request(
        &mut self,
        user: &str,
        pin: Pin,
        cx: &mut Context<Self>,
    ) -> Result<Option<GatewayRequest>, String> {
        self.gateway.end();
        self.gateway.limits = GatewayLimits::default();
        self.gateway.typed_sent = false;
        self.gateway.sends_saved = false;
        let Some(g) = self.gateway.cfg.clone() else {
            return Ok(None);
        };
        if g.validate().is_err() {
            return Err(tr!("The gateway's address, port or user name can't be used.").into());
        }
        let who = if g.same_user {
            let typed = self.source() == Source::Typed;
            if self.signs_in_blank() || typed && self.password.read(cx).is_empty() {
                return Err(needs_both().into());
            }
            user.to_string()
        } else {
            if self.gateway.uses_saved() && self.gateway.refused().is_some() {
                self.gateway.use_credential = false;
            }
            let saved = self.gateway.uses_saved();
            let field = self.gateway.password.read(cx);
            if !saved && let Some(why) = field.input_problem() {
                return Err(crate::secure_input::problem_text(why).into());
            }
            if !saved && field.is_empty() {
                return Err(needs_both().into());
            }
            self.gateway.sends_saved = saved;
            let typed = self.gateway.user.read(cx).text().trim().to_string();
            let login = self.gateway.login().filter(|_| saved).cloned();
            match login {
                Some((_, _, Some(u))) if typed.is_empty() => u,
                Some((_, label, of)) if let Some(of) = other_user(&of, &g.user, &typed) => {
                    self.gateway.use_credential = false;
                    self.gateway.sends_saved = false;
                    return Err(other_user_text(&label, &of, &typed));
                }
                _ => typed,
            }
        };
        if who.is_empty() {
            return Err(needs_both().into());
        }
        self.gateway.sent_user = who.clone();
        let (domain, username) = split_domain(&who);
        Ok(Some(GatewayRequest {
            host: g.host.trim().to_string(),
            port: g.port(),
            target_port: self.port,
            pin,
            username,
            domain,
        }))
    }

    /// The gateway's certificate is verified and it asks for the password: read it now and send it there.
    pub(super) fn gateway_password_requested(&mut self, nonce: u64, cx: &mut Context<Self>) {
        let Some(g) = self.gateway.cfg.clone() else {
            return;
        };
        let (by_vault, saved, still) = if g.same_user {
            let by_vault = self.gate.source() == Source::Credential;
            (by_vault, self.login().cloned(), self.still.clone())
        } else {
            let still = self.gateway.still.clone();
            (
                self.gateway.sends_saved,
                self.gateway.login().cloned(),
                still,
            )
        };
        if by_vault {
            let Some((id, _, _)) = saved else {
                // Edited since Connect.
                return self.back_to_card(Some(tr!("the saved credential is gone").into()), cx);
            };
            let (host, prod) = (g.host.trim().to_string(), self.prod);
            let who = Who {
                sent: self.gateway.sent_user.clone(),
                own: if g.same_user {
                    self.entry.user.clone()
                } else {
                    g.user.clone()
                },
            };
            let generation = self.gate.generation();
            let read = cx
                .background_executor()
                .spawn(async move { release(&id, &still, &who, &host, prod) });
            self.gateway.task = Some(cx.spawn(async move |this, cx| {
                let result = read.await;
                let _ = this.update(cx, |v, cx| {
                    // Read for an attempt that has ended: wiped.
                    if v.gate.generation() != generation || v.client.is_none() {
                        return;
                    }
                    match result {
                        Ok(password) => v.send_gateway_password(nonce, password, cx),
                        Err(e) => v.back_to_card(Some(e), cx),
                    }
                });
            }));
            return;
        }
        // A copy: the attempt may still stop at the computer's certificate, and what was typed is then still there
        // for the next Connect. `wipe_gateway_typed` ends that.
        let field = if g.same_user {
            self.password.read(cx)
        } else {
            self.gateway.password.read(cx)
        };
        if let Some(why) = field.input_problem() {
            let why = crate::secure_input::problem_text(why);
            return self.back_to_card(Some(why.into()), cx);
        }
        let password = field.copy_zeroizing();
        if password.is_empty() {
            return self.back_to_card(Some(needs_both().into()), cx);
        }
        self.gateway.typed_sent = true;
        if !g.same_user && self.saved && self.gateway.remember {
            let (update, sent) = (self.gateway.refused(), self.gateway.sent_user.clone());
            let of = self.gateway.login().and_then(|c| c.2.clone());
            match &update {
                Some((_, label)) if let Some(of) = other_user(&of, &g.user, &sent) => {
                    self.notice = Some((other_user_text(label, &of, &sent), false));
                }
                _ => {
                    self.gateway.pending = Some(PendingRemember {
                        username: sent,
                        password: password.clone(),
                        update,
                        gateway: None,
                    });
                }
            }
        }
        self.send_gateway_password(nonce, password, cx);
    }

    fn send_gateway_password(
        &mut self,
        nonce: u64,
        password: Zeroizing<String>,
        cx: &mut Context<Self>,
    ) {
        if password.len() > myxterm_rdp::proto::MAX_PASSWORD {
            let max = myxterm_rdp::proto::MAX_PASSWORD;
            return self.vault_failed(
                tr!(
                    "The password is longer than {max} bytes, which MyXterm doesn't send (it would be cut). Nothing was sent.",
                    max = max
                ),
                cx,
            );
        }
        let answer = Command::GatewayPassword {
            nonce,
            secret: SecretText(password),
        };
        if !self.hand_over(&answer) {
            let text = tr!("Couldn't hand the password to the RDP engine.");
            self.vault_failed(text.into(), cx);
        }
    }

    /// What was typed for the gateway goes, unless the next Connect needs it: a certificate card is up, or the
    /// connection is still on its way.
    pub(super) fn wipe_gateway_typed(&mut self, now: bool, cx: &mut Context<Self>) {
        let keep = matches!(
            self.phase,
            Phase::Connecting(_)
                | Phase::GatewayConsent { .. }
                | Phase::TlsConsent { .. }
                | Phase::Trust(..)
                | Phase::Changed { .. }
        );
        if keep && !now {
            return;
        }
        if !self.gateway.typed_sent {
            // An attempt that ended before the gateway asked: nothing is left in a hidden field.
            if self.gateway.asks() && matches!(self.phase, Phase::Ended { .. }) {
                self.gateway.password.update(cx, |p, cx| p.clear(cx));
            }
            return;
        }
        self.gateway.typed_sent = false;
        self.gateway.password.update(cx, |p, cx| p.clear(cx));
        if !self.gateway.asks() {
            self.password.update(cx, |p, cx| p.clear(cx));
        }
    }

    /// The gateway let the user in: a password to remember is right.
    pub(super) fn gateway_open(&mut self, limits: GatewayLimits, cx: &mut Context<Self>) {
        self.gateway.limits = limits;
        if limits.no_clipboard {
            self.clip_files = false;
        }
        if limits.no_folders {
            self.shares.end();
        }
        if self.gateway.sends_saved
            && let Some((id, _, _)) = self.gateway.login().cloned()
        {
            cx.background_executor()
                .spawn(async move { crate::ssh_tab::credential_accepted(&id) })
                .detach();
        }
        let (Some(p), Some(g)) = (self.gateway.pending.take(), self.gateway.cfg.clone()) else {
            return;
        };
        let made_for = crate::place::of(&self.entry);
        let still = self.gateway.still.clone();
        let write = cx.background_executor().spawn(async move {
            // Off the UI thread, serialized with every other credential write (BUG-019).
            let _one_at_a_time = crate::vault_io::write_lock();
            let saved = if p.update.is_some() && !still.holds() {
                Err(tr!("the session changed meanwhile").to_owned())
            } else {
                crate::credentials_view::open_store()
            };
            let saved = saved.and_then(|mut store| save_gateway_password(&mut store, &g, &p));
            if p.update.is_some()
                && let Ok((id, _)) = &saved
            {
                crate::ssh_tab::clear_rejected(id);
            }
            (saved, g, p.username.clone())
        });
        self.gateway.save = Some(cx.spawn(async move |this, cx| {
            let (saved, g, username) = write.await;
            let _ = this.update(cx, |v, cx| {
                let connected = matches!(v.phase, Phase::Connected);
                v.notice = Some(remember_notice(&saved, connected));
                if let Ok((id, label)) = saved {
                    let same = v.gw().is_some_and(|now| now.user == g.user);
                    if same && crate::place::of(&v.entry) == made_for {
                        v.gateway.credential = Some((id.clone(), label.clone(), Some(username)));
                        v.gateway.follow(&v.entry);
                        v.gateway.use_credential = true;
                        v.gateway.remember = false;
                    }
                    cx.emit(RdpEvent::AssignCredential {
                        session: v.entry.id.clone(),
                        made_for,
                        credential: id,
                        label,
                        gateway: Some(g.address()),
                    });
                }
                cx.notify();
            });
        }));
    }

    /// The gateway refused the sign-in: what it refused is not sent again by itself. What the ended card adds.
    pub(super) fn gateway_refused(&mut self, kind: FailKind, phase: FailPhase) -> Option<String> {
        if (kind, phase) != (FailKind::Authentication, FailPhase::Gateway) {
            return None;
        }
        let same = !self.gateway.asks();
        let saved = if same {
            (self.credential.as_ref()).filter(|_| self.gate.source() == Source::Credential)
        } else {
            (self.gateway.credential.as_ref()).filter(|_| self.gateway.sends_saved)
        };
        let (id, label, _) = saved.cloned()?;
        if same {
            // The computer hasn't judged its password: a gateway that doesn't know this user, or a hostile one, must not
            // switch the credential off for other sessions, nor lead anybody to overwrite it. Only this tab asks again.
            self.use_credential = false;
            return Some(tr!(
                "The gateway refused this user, so the saved credential “{label}” isn't ticked now. It is unchanged. The gateway may need its own user name: Edit session, under Remote Desktop Gateway.",
                label = label
            ));
        }
        crate::ssh_tab::mark_rejected(&id);
        self.gateway.use_credential = false;
        Some(tr!(
            "The gateway rejected the saved credential “{label}”: it won't be used again until it is updated. Reconnect and type the new password.",
            label = label
        ))
    }

    /// The answer to the gateway's message.
    pub(super) fn answer_gateway(&mut self, accept: bool, cx: &mut Context<Self>) {
        let Phase::GatewayConsent { nonce, message } = &self.phase else {
            return;
        };
        let nonce = *nonce;
        if !accept || message.cut {
            return self.cancel(cx);
        }
        self.phase = Phase::Connecting(Stage::Gateway);
        let answer = Command::GatewayConsent { nonce, accept };
        if !self.hand_over(&answer) {
            let text = tr!("The RDP engine doesn't take the answer.");
            self.vault_failed(text.into(), cx);
        }
        cx.notify();
    }

    /// The message a gateway shows before it lets anybody through. No default button: Enter accepts nothing.
    pub(super) fn gateway_message_card(&self, m: &Message, cx: &mut Context<Self>) -> gpui::Div {
        let button =
            |id, text: &'static str| crate::workspace::Workspace::button(id, "", text, false);
        let accept = (!m.cut).then(|| {
            button("rdp-gateway-accept", tr!("Accept and continue"))
                .debug_selector(|| "rdp-gateway-accept".into())
                .on_click(cx.listener(|this, _, _, cx| this.answer_gateway(true, cx)))
        });
        let cut = m.cut.then(|| {
            Self::note(
                tr!("The message is longer than MyXterm shows, so it can't be accepted here. Open the session in the system app instead."),
                color::WARN,
            )
        });
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Self::note(
                tr!(
                    "{gateway} shows this message before it connects you. MyXterm didn't write it:",
                    gateway = self.cert_address(Whose::Gateway)
                ),
                color::TEXT_SECONDARY,
            ))
            .child(crate::page_scroll::block(
                "rdp-gateway-message-bar",
                div().w_full().min_h_0().flex().flex_col(),
                div()
                    .id("rdp-gateway-message")
                    .debug_selector(|| "rdp-gateway-message".into())
                    .max_h(px(280.0))
                    .overflow_y_scroll()
                    // One block of text, however many lines the gateway sent.
                    .child(Self::note(m.text.clone(), color::TEXT)),
            ))
            .children(cut)
            .child(
                div().flex().flex_wrap().gap_2().children(accept).child(
                    button(
                        "rdp-gateway-decline",
                        tr!(button, ctx = "card button", "Cancel"),
                    )
                    .debug_selector(|| "rdp-gateway-decline".into())
                    .on_click(cx.listener(|this, _, _, cx| this.answer_gateway(false, cx))),
                ),
            );
        self.card_frame(tr!("Message from the gateway").into(), body)
    }

    pub(super) fn show_gateway_message(&mut self, nonce: u64, text: &str) {
        self.phase = Phase::GatewayConsent {
            nonce,
            message: message_text(text),
        };
    }

    /// The gateway's half of the sign-in card, above the computer's.
    pub(super) fn gateway_fields(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let g = self.gw()?;
        let gateway = g.shown();
        let mut d = div().flex().flex_col().gap_2();
        if g.same_user {
            return Some(d.child(Self::note(
                tr!(
                    safety,
                    "This user name and password go to two places: first to the gateway {gateway}, then to {host}. Each gets them only after its certificate is verified.",
                    gateway = gateway,
                    host = self.host
                ),
                color::WARN,
            )));
        }
        d = d
            .child(Self::note(
                tr!("Remote Desktop Gateway {gateway}", gateway = gateway),
                color::TEXT,
            ))
            .child(self.gateway.user.clone());
        let refused = self.gateway.refused();
        if refused.is_some() {
            let who = self.gateway.user.read(cx).text();
            let text = myxterm_vault::remember::refused_text(&who);
            d = d.child(Self::note(text, color::WARN));
        } else if let Some((_, label, _)) = self.gateway.login() {
            d = d.child(checkbox(
                "rdp-gateway-use-cred",
                &self.gateway.credential_focus,
                self.gateway.use_credential,
                tr!("Use the saved credential “{label}”", label = label),
                |this: &mut Self, _| {
                    this.gateway.use_credential = !this.gateway.use_credential;
                    this.disarm();
                },
                cx,
            ));
        }
        if !self.gateway.uses_saved() {
            d = d.child(self.gateway.password.clone());
            if self.saved {
                let store = crate::credentials_view::store_name();
                let text = match &refused {
                    Some((_, label)) => tr!(
                        "Update the saved password “{label}” in the {store} (after a successful sign-in)",
                        label = label,
                        store = store
                    ),
                    None => tr!(
                        "Remember this password in the {store} (after a successful sign-in)",
                        store = store
                    ),
                };
                d = d.child(checkbox(
                    "rdp-gateway-remember",
                    &self.gateway.remember_focus,
                    self.gateway.remember,
                    text,
                    |this: &mut Self, _| this.gateway.remember = !this.gateway.remember,
                    cx,
                ));
            }
        }
        Some(
            d.child(Self::note(
                tr!(
                    safety,
                    "This password goes only to the gateway, after its certificate is verified."
                ),
                color::TEXT_TERTIARY,
            ))
            .child(Self::note(
                tr!("Computer {host}", host = self.host),
                color::TEXT,
            )),
        )
    }

    pub(super) fn gateway_shape(&self) -> Option<GatewayShape> {
        self.gateway.asks().then(|| GatewayShape {
            credential: self.gateway.login().is_some() && self.gateway.refused().is_none(),
            password: !self.gateway.uses_saved(),
            remember: !self.gateway.uses_saved() && self.saved,
        })
    }

    /// The field of the gateway to fill in next.
    pub(super) fn gateway_next_field(&self, cx: &App) -> Option<FocusHandle> {
        if !self.gateway.asks() || self.gateway.uses_saved() {
            return None;
        }
        if self.gateway.user.read(cx).text().trim().is_empty() {
            return Some(self.gateway.user.read(cx).focus_handle(cx));
        }
        let password = self.gateway.password.read(cx);
        password.is_empty().then(|| password.focus_handle(cx))
    }

    /// What the gateway's policy takes away, on the strip for as long as the desktop is up.
    pub(super) fn gateway_marks(&self) -> Vec<gpui::AnyElement> {
        let l = self.gateway.limits;
        if !matches!(self.phase, Phase::Connected) {
            return Vec::new();
        }
        let mark = |id: &'static str, label: String, why: String| {
            crate::workspace::plate(label, color::TEXT_TERTIARY, false)
                .id(id)
                .debug_selector(move || id.into())
                .tooltip(crate::files_panel::tip(why, &[]))
                .into_any_element()
        };
        let policy = || {
            tr!("The policy of the gateway says so. Its administrator can change it.").to_string()
        };
        let mut v = Vec::new();
        if l.no_folders && !self.shares.wanted.is_empty() {
            v.push(mark(
                "rdp-gateway-no-folders",
                tr!("The gateway doesn't allow shared folders").into(),
                policy(),
            ));
        }
        if l.no_clipboard {
            v.push(mark(
                "rdp-gateway-no-clipboard",
                tr!("The gateway doesn't allow the clipboard").into(),
                policy(),
            ));
        }
        if l.idle_minutes > 0 {
            v.push(mark(
                "rdp-gateway-idle",
                tr!("ends after {m} min without input", m = l.idle_minutes),
                tr!("The gateway ends a session in which nothing was typed or clicked for that long. The session's own keep-alive is off for that reason.").into(),
            ));
        }
        v
    }

    /// The session's keep-alive, unless the gateway wants idle sessions to end.
    pub(super) fn keep_alive_now(&self) -> Option<u16> {
        self.keep_alive
            .filter(|_| self.gateway.limits.idle_minutes == 0)
    }
}

/// Stores a password a gateway accepted: in place of the one it refused, else as a new credential for this gateway only.
pub(super) fn save_gateway_password<S: myxterm_vault::SecretStore>(
    store: &mut myxterm_vault::CredentialStore<S>,
    g: &RdpGateway,
    p: &PendingRemember,
) -> Result<(String, String), String> {
    if let Some((id, label)) = &p.update {
        // The record may name a user this tab didn't know of.
        let of = store.details(id).map_err(|e| e.to_string())?.username;
        if let Some(of) = other_user(&of, &g.user, &p.username) {
            return Err(other_user_text(label, &of, &p.username));
        }
        return save_held(store, "", "", p);
    }
    // l10n: not-ui the name of a credential, as "RDP <session>"
    let label = format!("RD Gateway {}", g.shown());
    save_credential(
        store,
        &label,
        vec![g.host.trim().to_string()],
        &p.username,
        &p.password,
    )
}

/// Points the gateway of saved session `session` at a credential, if the session still leads where it led when the
/// password was asked for (`made_for`), and that is through the gateway `at` that took it.
pub(crate) fn assign_gateway_credential(
    store: &mut myxterm_sessions::Store,
    session: &str,
    made_for: &str,
    credential: &str,
    at: &str,
) -> Result<(), crate::workspace::NotAssigned> {
    use crate::workspace::NotAssigned;
    let mut e = (store.get(session).cloned())
        .ok_or_else(|| NotAssigned::Failed(tr!("the session no longer exists").to_string()))?;
    if crate::place::of(&e) != made_for {
        return Err(NotAssigned::Moved);
    }
    let g = (e.desktop.gateway.as_mut())
        .filter(|g| g.address() == at && !g.same_user)
        .ok_or(NotAssigned::Moved)?;
    g.credential = Some(credential.to_string());
    (store.update(e).map(|_| ())).map_err(|e| NotAssigned::Failed(e.to_string()))
}

#[cfg(test)]
mod tests;
