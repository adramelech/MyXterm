//! The app's check of everything the VNC helper reports, against what the app asked for and sent (design gate
//! VNC-ENGINE-R3 §4.4 and round 2 M6). The helper is a separate process that parses hostile bytes; the app does not
//! take its word for the security a connection ended up with. Any event out of order or out of policy is a
//! [`Violation`]: the session wrapper then kills the helper and the tab says the VNC engine stopped.
//!
//! The app's own decisions are made here too, so they are unit-tested: whether the choice is unencrypted
//! ([`Sequence::unencrypted`], the red plate on a direct route), the PROD rule (never `Go` for a choice without TLS
//! unless the path is a loopback literal through a tunnel), the answer to a password request, the epochs of `Visible`, and the one way to build the
//! retry after the user trusted a certificate ([`Sequence::retry_trusting`]). Clipboard text goes out only through
//! [`Sequence::cut_text`], which refuses it outside a connected session or with the clipboard off, and on the
//! extended wire unless the server's caps allow it; a request for the server's text only through
//! [`Sequence::clip_request`], once, after the server said it holds text. Server text, clipboard news and caps are
//! accepted only with the clipboard on (caps at most once), and the "dropped" count only with it off.

use crate::clipboard::{LocalText, Mode, RemoteClip, ServerCaps, Wire};
use crate::policy::{Path, prod_needs_tls};
use crate::proto::{
    Auth, Command, CredentialKind, Event, FailKind, FailPhase, Offered, Request, Secret, Stage,
    allowed, security,
};

/// Why an event or an action was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Violation(pub &'static str);

/// What the app knows about the route (ADR point 5, review VNC-TUNNEL-R1 B1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    /// The session is marked PROD.
    pub prod: bool,
    /// How the connection reaches the server. Only [`Path::TunnelLoopback`] keeps a choice without TLS encrypted
    /// the whole way (the SSH tunnel ends on the VNC server's own machine).
    pub path: Path,
}

impl Route {
    /// PROD on this path never connects without TLS.
    fn tls_only(&self) -> bool {
        prod_needs_tls(self.prod, self.path)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Stages until the helper reports the server's offer.
    AwaitSecurity,
    /// The app decides; only a failure may come.
    AwaitGo,
    /// After `Go`: TLS subtype, certificate, password request, `Connected`.
    Handshaking,
    Connected,
    Ended,
}

pub struct Sequence {
    request: Request,
    route: Route,
    state: State,
    stage: Option<Stage>,
    /// The server's minor version and the choice, from `Security`.
    minor: u8,
    chosen: Option<u8>,
    /// The outer list from `Security` (a VeNCrypt failure's numbers carry the subtypes, not this).
    offered: Option<Offered>,
    /// The failure that ended the session, if one did.
    failed: Option<FailKind>,
    nonce: u64,
    /// The security the connection will have, known after `Go` (VNC auth / None) or `TlsSubtype` (VeNCrypt).
    auth: Option<Auth>,
    verified: Option<[u8; 32]>,
    /// The fingerprint of a certificate the system did not trust (the session ended there).
    untrusted: Option<[u8; 32]>,
    password_nonce: Option<u64>,
    credentials_sent: bool,
    size: (u16, u16),
    /// The newest epoch sent with `Visible { shown: true }` and whether its `Refreshed` came.
    epoch: u32,
    refreshed: bool,
    shown: bool,
    /// The server's extended clipboard caps (at most one `ClipboardCaps`).
    clip_caps: Option<ServerCaps>,
    /// The last clipboard news said the server holds text this tab may ask for, and no request is open for it.
    clip_available: bool,
    clip_requested: bool,
}

impl Sequence {
    pub fn new(request: Request, route: Route) -> Sequence {
        Sequence {
            request,
            route,
            state: State::AwaitSecurity,
            stage: None,
            minor: 0,
            chosen: None,
            offered: None,
            failed: None,
            nonce: 0,
            auth: None,
            verified: None,
            untrusted: None,
            password_nonce: None,
            credentials_sent: false,
            size: (0, 0),
            // A tab starts shown, epoch 0, with nothing to refresh (the first full update is the connection's).
            epoch: 0,
            refreshed: true,
            shown: true,
            clip_caps: None,
            clip_available: false,
            clip_requested: false,
        }
    }

    pub fn request(&self) -> &Request {
        &self.request
    }

    /// Checks one event from the helper.
    pub fn accept(&mut self, e: &Event) -> Result<(), Violation> {
        if self.state == State::Ended {
            return Err(Violation("an event after the session ended"));
        }
        let r = self.check(e);
        if r.is_err() {
            self.state = State::Ended;
        }
        r
    }

    fn check(&mut self, e: &Event) -> Result<(), Violation> {
        use State::*;
        match (self.state, e) {
            // The supervisor's reader takes the helper's hello and checks its version before any event reaches
            // the app (as for RDP); one that gets here is a second hello.
            (_, Event::HelloAck { .. }) => Err(Violation("a second hello")),
            (_, Event::Failed { phase, kind, .. }) => {
                if !self.phase_fits(*phase) {
                    return Err(Violation("failure phase does not fit"));
                }
                self.failed = Some(*kind);
                self.state = Ended;
                Ok(())
            }
            (AwaitGo, _) => Err(Violation("only a failure may come while the app decides")),
            (AwaitSecurity | Handshaking, Event::Stage(s)) => self.stage(*s),
            (
                AwaitSecurity,
                Event::Security {
                    minor,
                    offered,
                    chosen,
                    nonce,
                },
            ) => {
                if !matches!(minor, 3 | 7 | 8) {
                    return Err(Violation("RFB version"));
                }
                if *minor == 3 && offered.count() != 1 {
                    return Err(Violation("RFB 3.3 offers exactly one type"));
                }
                if !offered.contains(*chosen) {
                    return Err(Violation("chosen type was not offered"));
                }
                let a = self.request.allowed;
                let ok = match *chosen {
                    security::NONE => a & allowed::NONE != 0,
                    security::VNC_AUTH => a & allowed::VNC_AUTH != 0,
                    security::VENCRYPT => a & allowed::TLS != 0 && *minor == 8,
                    _ => false,
                };
                if !ok {
                    return Err(Violation("chosen type is not allowed"));
                }
                self.minor = *minor;
                self.chosen = Some(*chosen);
                self.offered = Some(*offered);
                self.nonce = *nonce;
                self.state = AwaitGo;
                Ok(())
            }
            (Handshaking, Event::TlsSubtype { subtype }) => {
                if self.chosen != Some(security::VENCRYPT) || self.auth.is_some() {
                    return Err(Violation("TLS subtype without VeNCrypt"));
                }
                let auth = Auth::from_subtype(*subtype).ok_or(Violation("unknown subtype"))?;
                if self.request.allowed & auth.bit() == 0 {
                    return Err(Violation("subtype not allowed"));
                }
                self.auth = Some(auth);
                Ok(())
            }
            (Handshaking, Event::CertUntrusted(c)) => {
                self.tls_pending()?;
                if self.request.pin.is_some() {
                    return Err(Violation("untrusted certificate reported with a pin"));
                }
                self.untrusted = Some(c.sha256);
                self.state = Ended;
                Ok(())
            }
            (Handshaking, Event::CertChanged { pinned, .. }) => {
                self.tls_pending()?;
                if self.request.pin != Some(*pinned) {
                    return Err(Violation("changed certificate names another pin"));
                }
                self.state = Ended;
                Ok(())
            }
            (Handshaking, Event::TlsVerified { sha256 }) => {
                self.tls_pending()?;
                if self.request.pin.is_some_and(|p| p != *sha256) {
                    return Err(Violation("verified certificate is not the pinned one"));
                }
                self.verified = Some(*sha256);
                Ok(())
            }
            (Handshaking, Event::NeedPassword { nonce, kind }) => {
                let auth = self
                    .auth
                    .ok_or(Violation("password request before the choice is known"))?;
                if self.password_nonce.is_some() {
                    return Err(Violation("a second password request"));
                }
                if auth.is_tls() && self.verified.is_none() {
                    return Err(Violation("password request before TLS was verified"));
                }
                if auth.credentials() != Some(*kind) {
                    return Err(Violation("password request does not fit the choice"));
                }
                self.password_nonce = Some(*nonce);
                Ok(())
            }
            (
                Handshaking,
                Event::Connected {
                    width,
                    height,
                    tls,
                    auth,
                    ..
                },
            ) => {
                let expected = self
                    .auth
                    .ok_or(Violation("connected before the choice is known"))?;
                if *auth != expected || *tls != expected.is_tls() {
                    return Err(Violation("connected with another security than chosen"));
                }
                if expected.is_tls() && self.verified.is_none() {
                    return Err(Violation(
                        "connected over TLS without a verified certificate",
                    ));
                }
                if expected.credentials().is_some() && !self.credentials_sent {
                    return Err(Violation(
                        "connected without the credentials the server asked for",
                    ));
                }
                self.size_fits(*width, *height)?;
                self.size = (*width, *height);
                self.state = Connected;
                Ok(())
            }
            (Connected, Event::Resize { width, height }) => {
                self.size_fits(*width, *height)?;
                self.size = (*width, *height);
                Ok(())
            }
            (Connected, Event::FrameEnd | Event::Bell) => Ok(()),
            (Connected, Event::CutTextDropped { .. }) if self.request.clipboard == Mode::Off => {
                Ok(())
            }
            (Connected, Event::ClipboardCaps(c)) if self.request.clipboard == Mode::Text => {
                if self.clip_caps.is_some() {
                    return Err(Violation("clipboard caps twice"));
                }
                self.clip_caps = Some(*c);
                Ok(())
            }
            (Connected, Event::CutText(_) | Event::RemoteClipboard(_))
                if self.request.clipboard == Mode::Text =>
            {
                let available = matches!(e, Event::RemoteClipboard(RemoteClip::Available));
                if available && !self.clip_caps.is_some_and(|c| c.has(ServerCaps::REQUEST)) {
                    return Err(Violation(
                        "remote text available without caps that answer a request",
                    ));
                }
                // Any news replaces the last: a request open for older news is answered by it or by nothing.
                self.clip_available = available;
                self.clip_requested = false;
                Ok(())
            }
            (Connected, Event::ClipOfferLapsed) if self.request.clipboard == Mode::Text => Ok(()),
            (
                _,
                Event::CutText(_)
                | Event::CutTextDropped { .. }
                | Event::RemoteClipboard(_)
                | Event::ClipboardCaps(_)
                | Event::ClipOfferLapsed,
            ) => Err(Violation(
                "clipboard news that does not fit the clipboard mode or the state",
            )),
            (Connected, Event::Refreshed { epoch }) => {
                if *epoch > self.epoch || (*epoch == self.epoch && self.refreshed) {
                    return Err(Violation("refreshed for an epoch never sent, or twice"));
                }
                // An older epoch: a refresh that was overtaken by a later show; ignored.
                if *epoch == self.epoch {
                    self.refreshed = true;
                }
                Ok(())
            }
            (Connected, Event::Closed { .. }) => {
                self.state = Ended;
                Ok(())
            }
            _ => Err(Violation("event out of order")),
        }
    }

    fn stage(&mut self, s: Stage) -> Result<(), Violation> {
        if self.stage.is_some_and(|old| s < old) {
            return Err(Violation("stage went back"));
        }
        let after_go = self.state == State::Handshaking;
        let fits = match s {
            Stage::Connecting | Stage::Negotiating => !after_go,
            Stage::Tls => after_go && self.chosen == Some(security::VENCRYPT),
            Stage::Authenticating | Stage::Initializing => after_go,
        };
        if !fits {
            return Err(Violation("stage does not fit"));
        }
        self.stage = Some(s);
        Ok(())
    }

    /// A certificate verdict needs a VeNCrypt subtype and comes once.
    fn tls_pending(&self) -> Result<(), Violation> {
        if !self.auth.is_some_and(Auth::is_tls) || self.verified.is_some() {
            return Err(Violation("certificate verdict out of order"));
        }
        Ok(())
    }

    fn size_fits(&self, w: u16, h: u16) -> Result<(), Violation> {
        if self.request.fits(w, h) {
            Ok(())
        } else {
            Err(Violation("desktop size outside the caps the app sent"))
        }
    }

    fn phase_fits(&self, p: FailPhase) -> bool {
        use State::*;
        match p {
            FailPhase::Engine => true,
            FailPhase::Connect | FailPhase::Version | FailPhase::Negotiate => {
                matches!(self.state, AwaitSecurity | AwaitGo | Handshaking)
            }
            FailPhase::Tls => self.state == Handshaking && self.chosen == Some(security::VENCRYPT),
            FailPhase::Auth | FailPhase::Init => self.state == Handshaking,
            FailPhase::Session => self.state == Connected,
        }
    }

    /// The choice the server and the policy agreed on runs without TLS (None or VNC auth): on a direct route the
    /// plate is red ("UNENCRYPTED") and the app shows that before it sends `Go`.
    pub fn unencrypted(&self) -> bool {
        matches!(self.chosen, Some(security::NONE | security::VNC_AUTH))
    }

    /// The `Go` for the reported choice. Refused for PROD when the choice has no TLS, unless the path is a loopback
    /// literal through a tunnel (ADR point 5), independent of the allowed set the app sent.
    pub fn go(&mut self) -> Result<Command, Violation> {
        if self.state != State::AwaitGo {
            return Err(Violation("nothing to proceed with"));
        }
        if self.route.tls_only() && self.unencrypted() {
            return Err(Violation("PROD never connects without encryption"));
        }
        self.auth = match self.chosen {
            Some(security::NONE) => Some(Auth::None),
            Some(security::VNC_AUTH) => Some(Auth::VncAuth),
            _ => None,
        };
        self.state = State::Handshaking;
        Ok(Command::Go { nonce: self.nonce })
    }

    /// What the server asked for, while the app waits for the user to answer.
    pub fn password_request(&self) -> Option<CredentialKind> {
        if self.credentials_sent || self.state != State::Handshaking {
            return None;
        }
        self.password_nonce
            .and(self.auth.and_then(Auth::credentials))
    }

    /// The answer to the password request, in the shape the server asked for.
    pub fn credentials(
        &mut self,
        user: Option<Secret>,
        password: Secret,
    ) -> Result<Command, Violation> {
        let kind = self
            .password_request()
            .ok_or(Violation("no password was asked for"))?;
        let nonce = self
            .password_nonce
            .ok_or(Violation("no password was asked for"))?;
        if (kind == CredentialKind::UserPassword) != user.is_some() {
            return Err(Violation("the answer does not have the shape asked for"));
        }
        self.credentials_sent = true;
        Ok(Command::Credentials {
            nonce,
            user,
            password,
        })
    }

    /// The tab was shown or hidden. Showing starts a new epoch; input stays off until its `Refreshed`.
    pub fn visible(&mut self, shown: bool) -> Command {
        if shown && !self.shown {
            self.epoch = self.epoch.wrapping_add(1);
            self.refreshed = false;
        }
        self.shown = shown;
        Command::Visible {
            shown,
            epoch: self.epoch,
        }
    }

    /// Keys and the pointer go to the server only when the desktop is connected, shown and up to date.
    pub fn input_allowed(&self) -> bool {
        self.state == State::Connected && self.shown && self.refreshed
    }

    pub fn connected(&self) -> bool {
        self.state == State::Connected
    }

    /// The connection's clipboard mode (from the request).
    pub fn clipboard(&self) -> Mode {
        self.request.clipboard
    }

    /// The server's extended clipboard caps, once they came.
    pub fn clip_caps(&self) -> Option<ServerCaps> {
        self.clip_caps
    }

    /// Clipboard text for the server. Refused before `Connected`, after the end and with the clipboard off, so a
    /// view that asks at the wrong moment sends nothing; on the extended wire also unless the server's caps take it
    /// ([`crate::clipboard::route`]), and on the classic wire unless every character is Latin-1. The server's
    /// clipboard is then this text: news it held text is void.
    pub fn cut_text(&mut self, wire: Wire, text: LocalText) -> Result<Command, Violation> {
        self.clipboard_on()?;
        match wire {
            Wire::Extended => {
                let r = crate::clipboard::route(self.clip_caps, text.wire_size(), true);
                if r.wire() != Some(Wire::Extended) {
                    return Err(Violation(
                        "extended clipboard text the server's caps don't take",
                    ));
                }
            }
            Wire::Classic => {
                if !text.is_latin1() {
                    return Err(Violation("classic clipboard text that is not Latin-1"));
                }
            }
        }
        self.clip_available = false;
        Ok(Command::CutText { wire, text })
    }

    /// Ask the server for the text it said it holds: only while that is the last news, and once.
    pub fn clip_request(&mut self) -> Result<Command, Violation> {
        self.clipboard_on()?;
        if !self.clip_available || self.clip_requested {
            return Err(Violation(
                "a clipboard request without remote text available, or a second one",
            ));
        }
        self.clip_requested = true;
        Ok(Command::ClipRequest)
    }

    fn clipboard_on(&self) -> Result<(), Violation> {
        if self.state != State::Connected {
            return Err(Violation("clipboard outside a connected session"));
        }
        if self.request.clipboard != Mode::Text {
            return Err(Violation("clipboard with the clipboard off"));
        }
        Ok(())
    }

    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    /// The server's outer list of security types, once `Security` came.
    pub fn offered(&self) -> Option<Offered> {
        self.offered
    }

    /// The failure that ended the session.
    pub fn failed(&self) -> Option<FailKind> {
        self.failed
    }

    /// The server's minor RFB version (3, 7 or 8), once `Security` came; 0 before.
    pub fn minor(&self) -> u8 {
        self.minor
    }

    /// The security the connection will have: after `Go` (None, VNC auth) or `TlsSubtype` (VeNCrypt).
    pub fn auth(&self) -> Option<Auth> {
        self.auth
    }

    /// The chosen security type, once `Security` came.
    pub fn chosen(&self) -> Option<u8> {
        self.chosen
    }

    /// After VeNCrypt offered no X.509 subtype and the user chose "Connect without TLS…" (ADR point 6): the next
    /// attempt, which allows only what the server offered outside VeNCrypt and this request allowed. `None` for
    /// PROD (unless the path is a loopback literal through a tunnel), with a pin, when the request was TLS-only (a record, Require TLS) or when the server
    /// offered nothing else usable. The only way to build that request; the new attempt shows the first-unencrypted
    /// card as any other.
    pub fn retry_without_tls(&self) -> Option<Request> {
        if self.failed != Some(FailKind::VeNCryptNoX509)
            || self.request.pin.is_some()
            || self.route.tls_only()
        {
            return None;
        }
        let offered = self.offered?;
        let mut bits = 0;
        if offered.contains(security::NONE) {
            bits |= allowed::NONE;
        }
        if offered.contains(security::VNC_AUTH) {
            bits |= allowed::VNC_AUTH;
        }
        let allowed = self.request.allowed & bits;
        if allowed == 0 {
            return None;
        }
        Some(Request {
            allowed,
            pin: None,
            ..self.request.clone()
        })
    }

    /// After the system did not trust the certificate and the user chose to trust it: the next attempt, which only
    /// accepts TLS and pins exactly that certificate. The only way to build that request.
    pub fn retry_trusting(&self) -> Option<Request> {
        let sha = self.untrusted?;
        let allowed = self.request.allowed & allowed::TLS;
        if allowed == 0 {
            return None;
        }
        Some(Request {
            allowed,
            pin: Some(sha),
            ..self.request.clone()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::tests::request;
    use crate::proto::{CloseReason, FailKind, Offered, VERSION, connected_frame};
    use myxterm_tlstrust::CertInfo;
    use zeroize::Zeroizing;

    const DIRECT: Route = Route {
        prod: false,
        path: Path::Direct,
    };

    fn secret(s: &str) -> Secret {
        Secret::new(Zeroizing::new(s.to_string())).unwrap()
    }

    fn connected(w: u16, h: u16, auth: Auth) -> Event {
        let f = connected_frame(w, h, auth, b"desk");
        Event::decode(f[4], &f[5..]).unwrap()
    }

    fn security(minor: u8, offered: &[u8], chosen: u8) -> Event {
        Event::Security {
            minor,
            offered: Offered::from_types(offered),
            chosen,
            nonce: 77,
        }
    }

    fn cert(sha: [u8; 32]) -> Box<CertInfo> {
        Box::new(CertInfo {
            subject: String::new(),
            issuer: String::new(),
            sans: vec![],
            not_before: None,
            not_after: None,
            sha256: sha,
            error: String::new(),
        })
    }

    fn failed(phase: FailPhase) -> Event {
        let f = crate::proto::failed_frame(phase, FailKind::Engine, [0; 10], b"");
        Event::decode(f[4], &f[5..]).unwrap()
    }

    fn ok(s: &mut Sequence, events: &[Event]) {
        for e in events {
            s.accept(e).unwrap_or_else(|v| panic!("{e:?}: {v:?}"));
        }
    }

    fn start(req: Request) -> Sequence {
        let mut s = Sequence::new(req, DIRECT);
        ok(
            &mut s,
            &[
                Event::Stage(Stage::Connecting),
                Event::Stage(Stage::Negotiating),
            ],
        );
        s
    }

    #[test]
    fn a_plain_vnc_auth_session() {
        let mut s = start(request());
        ok(&mut s, &[security(8, &[2, 19], 2)]);
        assert!(s.unencrypted());
        assert_eq!(
            s.accept(&Event::Stage(Stage::Authenticating)),
            Err(Violation("only a failure may come while the app decides"))
        );
        let mut s = start(request());
        ok(&mut s, &[security(8, &[2, 19], 2)]);
        assert_eq!(s.go().unwrap(), Command::Go { nonce: 77 });
        ok(
            &mut s,
            &[
                Event::Stage(Stage::Authenticating),
                Event::NeedPassword {
                    nonce: 5,
                    kind: CredentialKind::Password,
                },
            ],
        );
        assert_eq!(s.password_request(), Some(CredentialKind::Password));
        assert!(
            s.credentials(Some(secret("u")), secret("p")).is_err(),
            "no user for VNC auth"
        );
        assert!(matches!(
            s.credentials(None, secret("p")).unwrap(),
            Command::Credentials {
                nonce: 5,
                user: None,
                ..
            }
        ));
        assert!(s.credentials(None, secret("p")).is_err(), "answered once");
        ok(
            &mut s,
            &[
                Event::Stage(Stage::Initializing),
                connected(1920, 1080, Auth::VncAuth),
            ],
        );
        assert!(s.input_allowed());
        ok(
            &mut s,
            &[
                Event::Resize {
                    width: 800,
                    height: 600,
                },
                Event::Bell,
                Event::FrameEnd,
                Event::Closed {
                    reason: CloseReason::Server,
                },
            ],
        );
        assert!(s.accept(&Event::FrameEnd).is_err(), "nothing after the end");
    }

    fn text(t: &str) -> LocalText {
        match crate::clipboard::local_text(t) {
            crate::clipboard::Outgoing::Send { text, .. } => text,
            o => panic!("{o:?}"),
        }
    }

    fn remote(t: &[u8]) -> Event {
        Event::CutText(crate::clipboard::RemoteText::from_latin1(t).unwrap())
    }

    /// Blocking test 5: clipboard text goes out only while connected and with the clipboard on: refused before
    /// `Connected` (at every step of the handshake), after the end, and with the mode Off.
    #[test]
    fn clipboard_text_only_while_connected_with_the_clipboard_on() {
        let mut s = start(request());
        assert!(
            s.cut_text(Wire::Classic, text("a")).is_err(),
            "before Security"
        );
        ok(&mut s, &[security(8, &[1], 1)]);
        assert!(
            s.cut_text(Wire::Classic, text("a")).is_err(),
            "while the app decides"
        );
        s.go().unwrap();
        assert!(s.cut_text(Wire::Classic, text("a")).is_err(), "handshaking");
        ok(&mut s, &[connected(800, 600, Auth::None)]);
        assert_eq!(s.clipboard(), Mode::Text);
        assert_eq!(
            s.cut_text(Wire::Classic, text("a")).unwrap(),
            Command::CutText {
                wire: Wire::Classic,
                text: text("a")
            }
        );
        // Server text is taken while connected; a dropped count is not (it only comes with the clipboard off).
        ok(&mut s, &[remote(b"copied")]);
        assert!(
            s.accept(&Event::CutTextDropped { count: 1, bytes: 1 })
                .is_err()
        );
        let mut s = start(request());
        ok(&mut s, &[security(8, &[1], 1)]);
        s.go().unwrap();
        ok(
            &mut s,
            &[
                connected(800, 600, Auth::None),
                Event::Closed {
                    reason: CloseReason::Server,
                },
            ],
        );
        assert!(
            s.cut_text(Wire::Classic, text("a")).is_err(),
            "after the end"
        );
        // Mode Off: never sent, server text refused, the dropped count taken.
        let mut s = start(Request {
            clipboard: Mode::Off,
            ..request()
        });
        ok(&mut s, &[security(8, &[1], 1)]);
        s.go().unwrap();
        ok(&mut s, &[connected(800, 600, Auth::None)]);
        assert!(
            s.cut_text(Wire::Classic, text("a")).is_err(),
            "clipboard off"
        );
        ok(&mut s, &[Event::CutTextDropped { count: 1, bytes: 6 }]);
        assert!(
            s.accept(&remote(b"copied")).is_err(),
            "server text with the clipboard off"
        );
        // Server text before Connected is out of order.
        let mut s = start(request());
        assert!(s.accept(&remote(b"early")).is_err());
    }

    fn connected_text() -> Sequence {
        let mut s = start(request());
        ok(&mut s, &[security(8, &[1], 1)]);
        s.go().unwrap();
        ok(&mut s, &[connected(800, 600, Auth::None)]);
        s
    }

    fn caps(flags: u8, direct_max: u32) -> Event {
        Event::ClipboardCaps(ServerCaps { flags, direct_max })
    }

    const AVAILABLE: Event = Event::RemoteClipboard(RemoteClip::Available);

    /// Blocking test 16: every rule for the extended clipboard, each with the case it refuses.
    #[test]
    fn extended_clipboard_rules() {
        let all = ServerCaps::ALL;
        // News, caps and a lapsed offer only while connected with the clipboard on.
        for e in [
            caps(all, 100),
            AVAILABLE,
            Event::RemoteClipboard(RemoteClip::NoText),
            Event::RemoteClipboard(RemoteClip::TooLarge),
            Event::ClipOfferLapsed,
        ] {
            let mut s = start(request());
            assert!(s.accept(&e).is_err(), "{e:?} before Connected");
            let mut s = start(Request {
                clipboard: Mode::Off,
                ..request()
            });
            ok(&mut s, &[security(8, &[1], 1)]);
            s.go().unwrap();
            ok(&mut s, &[connected(800, 600, Auth::None)]);
            assert!(s.accept(&e).is_err(), "{e:?} with the clipboard off");
        }
        let mut s = connected_text();
        ok(
            &mut s,
            &[
                Event::RemoteClipboard(RemoteClip::NoText),
                Event::RemoteClipboard(RemoteClip::TooLarge),
                Event::ClipOfferLapsed,
            ],
        );
        // Available only after caps with the request bit.
        assert!(s.accept(&AVAILABLE).is_err(), "before caps");
        let mut s = connected_text();
        ok(
            &mut s,
            &[caps(ServerCaps::PROVIDE | ServerCaps::NOTIFY, 100)],
        );
        assert!(s.accept(&AVAILABLE).is_err(), "caps without request");
        // Caps at most once.
        let mut s = connected_text();
        assert_eq!(s.clip_caps(), None);
        ok(&mut s, &[caps(all, 100)]);
        assert_eq!(
            s.clip_caps(),
            Some(ServerCaps {
                flags: all,
                direct_max: 100
            })
        );
        assert!(s.accept(&caps(all, 100)).is_err(), "caps twice");
        // A request only while the last news is Available, and one at a time.
        let mut s = connected_text();
        assert!(s.clip_request().is_err(), "no news");
        ok(&mut s, &[caps(all, 100), AVAILABLE]);
        assert_eq!(s.clip_request().unwrap(), Command::ClipRequest);
        assert!(s.clip_request().is_err(), "one open already");
        ok(&mut s, &[AVAILABLE]);
        assert!(s.clip_request().is_ok(), "new news, a new request");
        ok(
            &mut s,
            &[Event::CutText(
                crate::clipboard::RemoteText::from_latin1(b"t").unwrap(),
            )],
        );
        assert!(s.clip_request().is_err(), "the last news is text");
        ok(&mut s, &[AVAILABLE]);
        ok(&mut s, &[Event::RemoteClipboard(RemoteClip::NoText)]);
        assert!(s.clip_request().is_err(), "the last news is a clear");
        // Sending text voids the news: the server's clipboard is ours now.
        ok(&mut s, &[AVAILABLE]);
        s.cut_text(Wire::Extended, text("mine")).unwrap();
        assert!(s.clip_request().is_err(), "after our own text");
        // Extended text only after caps that take it (the shared table), classic only Latin-1.
        let mut s = connected_text();
        assert!(s.cut_text(Wire::Extended, text("я")).is_err(), "no caps");
        assert!(s.cut_text(Wire::Classic, text("я")).is_err(), "not Latin-1");
        assert!(s.cut_text(Wire::Classic, text("\u{e9}")).is_ok());
        ok(&mut s, &[caps(ServerCaps::REQUEST, 1000)]);
        assert!(
            s.cut_text(Wire::Extended, text("я")).is_err(),
            "caps without provide or notify"
        );
        let mut s = connected_text();
        ok(&mut s, &[caps(ServerCaps::PROVIDE, 3)]);
        assert!(
            s.cut_text(Wire::Extended, text("я")).is_ok(),
            "2 bytes and the NUL"
        );
        assert!(
            s.cut_text(Wire::Extended, text("яя")).is_err(),
            "over the server's size, and no notify"
        );
        let mut s = connected_text();
        ok(&mut s, &[caps(ServerCaps::NOTIFY, 0)]);
        assert!(s.cut_text(Wire::Extended, text("яя")).is_ok(), "by notify");
        // Not after the end.
        ok(
            &mut s,
            &[Event::Closed {
                reason: CloseReason::Server,
            }],
        );
        assert!(s.cut_text(Wire::Extended, text("я")).is_err());
        assert!(s.clip_request().is_err());
    }

    #[test]
    fn a_vencrypt_session_with_a_pin() {
        let req = Request {
            allowed: allowed::X509_PLAIN | allowed::X509_VNC,
            pin: Some([4; 32]),
            ..request()
        };
        let mut s = start(req);
        ok(&mut s, &[security(8, &[2, 19], 19)]);
        assert!(!s.unencrypted());
        s.go().unwrap();
        ok(
            &mut s,
            &[
                Event::TlsSubtype {
                    subtype: security::X509_PLAIN,
                },
                Event::Stage(Stage::Tls),
                Event::TlsVerified { sha256: [4; 32] },
            ],
        );
        ok(
            &mut s,
            &[Event::NeedPassword {
                nonce: 8,
                kind: CredentialKind::UserPassword,
            }],
        );
        assert!(
            s.credentials(None, secret("p")).is_err(),
            "X509Plain needs a user"
        );
        s.credentials(Some(secret("u")), secret("p")).unwrap();
        ok(&mut s, &[connected(1024, 768, Auth::X509Plain)]);
    }

    #[test]
    fn the_security_report_is_checked_against_the_policy() {
        let refused = |req: Request, e: Event| {
            let mut s = start(req);
            s.accept(&e).is_err()
        };
        // Not allowed, not offered, unknown types, VeNCrypt below 3.8, 3.3 with a list, bad versions.
        assert!(refused(
            Request {
                allowed: allowed::TLS,
                ..request()
            },
            security(8, &[1, 19], 1)
        ));
        assert!(refused(request(), security(8, &[2], 1)));
        assert!(refused(request(), security(8, &[30], 30)));
        assert!(refused(request(), security(7, &[19], 19)));
        assert!(refused(request(), security(3, &[1, 2], 2)));
        assert!(refused(request(), security(5, &[2], 2)));
        assert!(!refused(request(), security(3, &[2], 2)));
    }

    const PATHS: [Path; 4] = [
        Path::Direct,
        Path::TunnelLoopback,
        Path::TunnelSameHost,
        Path::TunnelOnward,
    ];

    /// Review VNC-TUNNEL-R1 B1: PROD sends `Go` for None or VNC auth only to a loopback literal through a tunnel;
    /// on a direct route, to the SSH server by name or onward from it, never. TLS goes everywhere.
    #[test]
    fn prod_never_sends_go_without_encryption_past_the_ssh_server() {
        for path in PATHS {
            for chosen in [1, 2] {
                for prod in [false, true] {
                    let mut s = Sequence::new(request(), Route { prod, path });
                    ok(&mut s, &[security(8, &[1, 2, 19], chosen)]);
                    let allowed = !prod || path == Path::TunnelLoopback;
                    assert_eq!(
                        s.go().is_ok(),
                        allowed,
                        "prod {prod}, {path:?}, chosen {chosen}"
                    );
                }
            }
            let mut s = Sequence::new(request(), Route { prod: true, path });
            ok(&mut s, &[security(8, &[19], 19)]);
            assert!(s.go().is_ok(), "TLS on {path:?}");
        }
    }

    #[test]
    fn tls_events_need_vencrypt_and_come_in_order() {
        let tls_start = |req: Request| {
            let mut s = start(req);
            ok(&mut s, &[security(8, &[19], 19)]);
            s.go().unwrap();
            s
        };
        // Subtype not allowed; verdict before the subtype; password before the verdict; a second verdict.
        let mut s = tls_start(Request {
            allowed: allowed::X509_VNC,
            ..request()
        });
        assert!(
            s.accept(&Event::TlsSubtype {
                subtype: security::X509_NONE
            })
            .is_err()
        );
        let mut s = tls_start(request());
        assert!(s.accept(&Event::TlsVerified { sha256: [1; 32] }).is_err());
        let mut s = tls_start(request());
        ok(
            &mut s,
            &[Event::TlsSubtype {
                subtype: security::X509_VNC,
            }],
        );
        assert!(
            s.accept(&Event::NeedPassword {
                nonce: 1,
                kind: CredentialKind::Password
            })
            .is_err()
        );
        let mut s = tls_start(request());
        ok(
            &mut s,
            &[
                Event::TlsSubtype {
                    subtype: security::X509_VNC,
                },
                Event::TlsVerified { sha256: [1; 32] },
            ],
        );
        assert!(s.accept(&Event::TlsVerified { sha256: [1; 32] }).is_err());
        // Connected over TLS without a verdict; with another auth; X509None needs no password.
        let mut s = tls_start(request());
        ok(
            &mut s,
            &[Event::TlsSubtype {
                subtype: security::X509_NONE,
            }],
        );
        assert!(s.accept(&connected(10, 10, Auth::X509None)).is_err());
        let mut s = tls_start(request());
        ok(
            &mut s,
            &[
                Event::TlsSubtype {
                    subtype: security::X509_NONE,
                },
                Event::TlsVerified { sha256: [1; 32] },
            ],
        );
        assert!(s.accept(&connected(10, 10, Auth::None)).is_err());
        let mut s = tls_start(request());
        ok(
            &mut s,
            &[
                Event::TlsSubtype {
                    subtype: security::X509_NONE,
                },
                Event::TlsVerified { sha256: [1; 32] },
            ],
        );
        assert!(
            s.accept(&Event::NeedPassword {
                nonce: 1,
                kind: CredentialKind::Password
            })
            .is_err()
        );
        let mut s = tls_start(request());
        ok(
            &mut s,
            &[
                Event::TlsSubtype {
                    subtype: security::X509_NONE,
                },
                Event::TlsVerified { sha256: [1; 32] },
                connected(10, 10, Auth::X509None),
            ],
        );
        // No TLS stage or events for a choice without VeNCrypt.
        let mut s = start(request());
        ok(&mut s, &[security(8, &[2, 19], 2)]);
        s.go().unwrap();
        assert!(s.accept(&Event::Stage(Stage::Tls)).is_err());
        let mut s = start(request());
        ok(&mut s, &[security(8, &[2, 19], 2)]);
        s.go().unwrap();
        assert!(
            s.accept(&Event::TlsSubtype {
                subtype: security::X509_VNC
            })
            .is_err()
        );
    }

    #[test]
    fn certificate_verdicts_follow_the_pin_rules_and_the_retry_narrows_to_tls() {
        let tls = |req: Request| {
            let mut s = start(req);
            ok(&mut s, &[security(8, &[2, 19], 19)]);
            s.go().unwrap();
            ok(
                &mut s,
                &[Event::TlsSubtype {
                    subtype: security::X509_VNC,
                }],
            );
            s
        };
        // No pin: untrusted ends the session; the retry is TLS-only and pins exactly that certificate.
        let mut s = tls(request());
        assert!(
            s.accept(&Event::CertChanged {
                pinned: [1; 32],
                presented: cert([2; 32])
            })
            .is_err(),
            "no pin to change"
        );
        let mut s = tls(request());
        ok(&mut s, &[Event::CertUntrusted(cert([3; 32]))]);
        let retry = s.retry_trusting().unwrap();
        assert_eq!(retry.allowed, allowed::TLS);
        assert_eq!(retry.pin, Some([3; 32]));
        assert_eq!(retry.check(), Ok(()));
        assert_eq!(
            Request {
                allowed: request().allowed,
                pin: None,
                ..retry
            },
            request()
        );
        assert!(s.accept(&Event::Bell).is_err(), "untrusted is terminal");
        // With a pin: untrusted is a violation; changed must name exactly the pin; verified must be the pin.
        let pinned = Request {
            allowed: allowed::X509_VNC,
            pin: Some([5; 32]),
            ..request()
        };
        let mut s = tls(pinned.clone());
        assert!(s.accept(&Event::CertUntrusted(cert([3; 32]))).is_err());
        let mut s = tls(pinned.clone());
        assert!(
            s.accept(&Event::CertChanged {
                pinned: [6; 32],
                presented: cert([7; 32])
            })
            .is_err()
        );
        let mut s = tls(pinned.clone());
        ok(
            &mut s,
            &[Event::CertChanged {
                pinned: [5; 32],
                presented: cert([7; 32]),
            }],
        );
        assert_eq!(
            s.retry_trusting(),
            None,
            "no retry builder for a changed certificate"
        );
        let mut s = tls(pinned);
        assert!(s.accept(&Event::TlsVerified { sha256: [6; 32] }).is_err());
        // A connection that allowed no TLS has no retry.
        let s = Sequence::new(
            Request {
                allowed: allowed::VNC_AUTH,
                ..request()
            },
            DIRECT,
        );
        assert_eq!(s.retry_trusting(), None);
    }

    #[test]
    fn passwords_need_the_question_and_the_answer() {
        // Connected for VNC auth without credentials sent.
        let mut s = start(request());
        ok(&mut s, &[security(8, &[2], 2)]);
        s.go().unwrap();
        assert!(s.accept(&connected(10, 10, Auth::VncAuth)).is_err());
        // No password request for None; a second request; a request before Go.
        let mut s = start(request());
        ok(&mut s, &[security(8, &[1], 1)]);
        s.go().unwrap();
        assert!(
            s.accept(&Event::NeedPassword {
                nonce: 1,
                kind: CredentialKind::Password
            })
            .is_err()
        );
        let mut s = start(request());
        ok(&mut s, &[security(8, &[2], 2)]);
        s.go().unwrap();
        ok(
            &mut s,
            &[Event::NeedPassword {
                nonce: 1,
                kind: CredentialKind::Password,
            }],
        );
        assert!(
            s.accept(&Event::NeedPassword {
                nonce: 2,
                kind: CredentialKind::Password
            })
            .is_err()
        );
        let mut s = start(request());
        assert!(
            s.accept(&Event::NeedPassword {
                nonce: 1,
                kind: CredentialKind::Password
            })
            .is_err()
        );
        // Answer without a question.
        let mut s = start(request());
        assert!(s.credentials(None, secret("p")).is_err());
    }

    #[test]
    fn sizes_are_checked_against_the_request() {
        let req = Request {
            max_width: 4000,
            max_height: 3000,
            max_pixels: 3840 * 2160,
            ..request()
        };
        let conn = |w, h| {
            let mut s = start(req.clone());
            ok(&mut s, &[security(8, &[1], 1)]);
            s.go().unwrap();
            s.accept(&connected(w, h, Auth::None))
        };
        assert!(conn(3840, 2160).is_ok());
        assert!(conn(4001, 100).is_err());
        assert!(conn(3900, 2160).is_err());
        assert!(conn(0, 10).is_err());
        let mut s = start(req.clone());
        ok(&mut s, &[security(8, &[1], 1)]);
        s.go().unwrap();
        ok(&mut s, &[connected(800, 600, Auth::None)]);
        assert!(
            s.accept(&Event::Resize {
                width: 3000,
                height: 3000
            })
            .is_err()
        );
    }

    #[test]
    fn epochs_tolerate_a_fast_tab_switch() {
        let mut s = start(request());
        ok(&mut s, &[security(8, &[1], 1)]);
        s.go().unwrap();
        ok(&mut s, &[connected(800, 600, Auth::None)]);
        assert!(s.input_allowed());
        assert_eq!(
            s.visible(false),
            Command::Visible {
                shown: false,
                epoch: 0
            }
        );
        assert!(!s.input_allowed());
        assert_eq!(
            s.visible(true),
            Command::Visible {
                shown: true,
                epoch: 1
            }
        );
        assert!(!s.input_allowed(), "until the refresh");
        s.visible(false);
        assert_eq!(
            s.visible(true),
            Command::Visible {
                shown: true,
                epoch: 2
            }
        );
        ok(&mut s, &[Event::Refreshed { epoch: 1 }]);
        assert!(!s.input_allowed(), "a stale epoch does not end the refresh");
        ok(&mut s, &[Event::Refreshed { epoch: 2 }]);
        assert!(s.input_allowed());
        assert!(s.accept(&Event::Refreshed { epoch: 2 }).is_err(), "twice");
        let mut s2 = start(request());
        ok(&mut s2, &[security(8, &[1], 1)]);
        s2.go().unwrap();
        ok(&mut s2, &[connected(800, 600, Auth::None)]);
        assert!(
            s2.accept(&Event::Refreshed { epoch: 5 }).is_err(),
            "never sent"
        );
        let mut s3 = start(request());
        ok(&mut s3, &[security(8, &[1], 1)]);
        s3.go().unwrap();
        ok(&mut s3, &[connected(800, 600, Auth::None)]);
        assert!(
            s3.accept(&Event::Refreshed { epoch: 0 }).is_err(),
            "epoch 0 has nothing to refresh"
        );
    }

    #[test]
    fn failures_must_fit_the_state() {
        let mut s = start(request());
        assert!(s.accept(&failed(FailPhase::Session)).is_err());
        let mut s = start(request());
        ok(&mut s, &[failed(FailPhase::Negotiate)]);
        let mut s = start(request());
        ok(&mut s, &[security(8, &[2], 2)]);
        ok(&mut s, &[failed(FailPhase::Connect)]);
        let mut s = start(request());
        ok(&mut s, &[security(8, &[2], 2)]);
        s.go().unwrap();
        assert!(
            s.accept(&failed(FailPhase::Tls)).is_err(),
            "no TLS for VNC auth"
        );
        // The reader has taken the hello: a refused dial is the first event, and a hello here is a second one.
        let mut s = Sequence::new(request(), DIRECT);
        ok(&mut s, &[failed(FailPhase::Connect)]);
        let mut s = Sequence::new(request(), DIRECT);
        assert!(
            s.accept(&Event::HelloAck { version: VERSION }).is_err(),
            "the reader takes the only hello"
        );
    }

    /// Property: no sequence of events reaches `Connected` without `Security`, then `Go`, and, for a TLS choice,
    /// `TlsVerified`; and every refused event ends the sequence.
    #[test]
    fn random_event_sequences_never_connect_without_the_handshake() {
        let pool = || -> Vec<Event> {
            vec![
                Event::Stage(Stage::Negotiating),
                Event::Stage(Stage::Tls),
                security(8, &[1, 2, 19], 19),
                security(8, &[1, 2, 19], 2),
                Event::TlsSubtype {
                    subtype: security::X509_VNC,
                },
                Event::TlsVerified { sha256: [1; 32] },
                Event::NeedPassword {
                    nonce: 1,
                    kind: CredentialKind::Password,
                },
                connected(10, 10, Auth::X509Vnc),
                connected(10, 10, Auth::VncAuth),
                connected(10, 10, Auth::None),
                Event::Bell,
                Event::FrameEnd,
            ]
        };
        let mut rng: u64 = 0x9E37_79B9_7F4A_7C15;
        for _ in 0..20_000 {
            let mut s = Sequence::new(request(), DIRECT);
            let (mut saw_security, mut went, mut verified) = (false, false, false);
            for _ in 0..12 {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let p = pool();
                let e = &p[(rng % p.len() as u64) as usize];
                // Sometimes the app acts.
                if rng.is_multiple_of(5) && s.go().is_ok() {
                    went = true;
                }
                if rng.is_multiple_of(7) {
                    let _ = s.credentials(None, secret("p"));
                }
                let before = s.connected();
                match s.accept(e) {
                    Ok(()) => {
                        saw_security |= matches!(e, Event::Security { .. });
                        verified |= matches!(e, Event::TlsVerified { .. });
                        if !before && s.connected() {
                            assert!(saw_security && went, "{e:?}");
                            if let Event::Connected { auth, .. } = e
                                && auth.is_tls()
                            {
                                assert!(verified);
                            }
                        }
                    }
                    Err(_) => {
                        assert!(
                            s.accept(&Event::Bell).is_err(),
                            "a violation ends the sequence"
                        );
                        break;
                    }
                }
            }
        }
    }

    fn vencrypt_failed(request: Request, route: Route, offered: &[u8]) -> Sequence {
        let mut s = Sequence::new(request, route);
        s.accept(&security(8, offered, 19)).unwrap();
        s.go().unwrap();
        let mut numbers = [0u32; 10];
        numbers[0] = 1 << 7; // subtype 263 (some non-X.509 subtype) offered
        let f = crate::proto::failed_frame(
            FailPhase::Negotiate,
            FailKind::VeNCryptNoX509,
            numbers,
            b"",
        );
        s.accept(&Event::decode(f[4], &f[5..]).unwrap()).unwrap();
        s
    }

    /// Review VNC-TUNNEL-R1 M1: a retry of a tunnelled attempt is relayed again, never a direct dial.
    #[test]
    fn both_retries_keep_a_relayed_request_relayed() {
        use crate::proto::Transport;
        let relay = Request {
            transport: Transport::Relay,
            host: String::new(),
            port: 0,
            ..request()
        };
        let route = Route {
            prod: false,
            path: Path::TunnelSameHost,
        };
        let s = vencrypt_failed(relay.clone(), route, &[2, 19]);
        let r = s.retry_without_tls().expect("a retry");
        assert_eq!(r.transport, Transport::Relay);
        assert_eq!((r.host.as_str(), r.port), ("", 0));
        assert_eq!(r.check(), Ok(()));
        let mut s = start(relay);
        ok(&mut s, &[security(8, &[2, 19], 19)]);
        s.go().unwrap();
        ok(
            &mut s,
            &[
                Event::TlsSubtype {
                    subtype: security::X509_VNC,
                },
                Event::CertUntrusted(cert([3; 32])),
            ],
        );
        let r = s.retry_trusting().expect("a retry");
        assert_eq!(r.transport, Transport::Relay);
        assert_eq!((r.host.as_str(), r.port), ("", 0));
        assert_eq!(r.check(), Ok(()));
    }

    #[test]
    fn connect_without_tls_keeps_only_what_the_server_offered_and_the_request_allowed() {
        let s = vencrypt_failed(request(), DIRECT, &[2, 19]);
        assert_eq!(s.offered(), Some(Offered::from_types(&[2, 19])));
        assert_eq!(s.failed(), Some(FailKind::VeNCryptNoX509));
        let r = s.retry_without_tls().expect("a retry");
        assert_eq!(
            r.allowed,
            allowed::VNC_AUTH,
            "only VNC auth: None was not offered"
        );
        assert_eq!(r.pin, None);
        // PROD on any path but a loopback literal through a tunnel, a pin, or a TLS-only request: no retry.
        for path in PATHS {
            let prod = Route { prod: true, path };
            assert_eq!(
                vencrypt_failed(request(), prod, &[1, 19])
                    .retry_without_tls()
                    .is_some(),
                path == Path::TunnelLoopback,
                "PROD on {path:?}"
            );
            let other = Route { prod: false, path };
            assert!(
                vencrypt_failed(request(), other, &[1, 19])
                    .retry_without_tls()
                    .is_some(),
                "not PROD on {path:?}"
            );
        }
        let tls_only = Request {
            allowed: allowed::TLS,
            ..request()
        };
        assert!(
            vencrypt_failed(tls_only, DIRECT, &[1, 2, 19])
                .retry_without_tls()
                .is_none()
        );
        // Nothing else offered.
        assert!(
            vencrypt_failed(request(), DIRECT, &[19])
                .retry_without_tls()
                .is_none()
        );
        // Any other failure: no retry.
        let mut s = Sequence::new(request(), DIRECT);
        s.accept(&security(8, &[1, 19], 19)).unwrap();
        assert!(s.retry_without_tls().is_none());
    }
}
