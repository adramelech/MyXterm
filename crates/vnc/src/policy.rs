//! The app's security decisions for one VNC attempt, as pure functions (ADR-0014 points 5-7 and 14, design review
//! VNC-UI-R4 B1, M2, M5): which choices the request allows and why, what to record afterwards, and which card a
//! failure shows. The view only draws what these return.

use crate::proto::{
    FailKind, MAX_PIXELS, MAX_SIDE, Offered, allowed, engine_error, net_error, security,
    timeout_at, tls_error,
};
use crate::records::Word;

/// Why the allowed set is narrower than everything MyXterm speaks. All false: every choice is allowed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Narrowed {
    /// PROD on a direct route: never without TLS (ADR 5).
    pub prod: bool,
    /// The session's Require TLS tick.
    pub require_tls: bool,
    /// The record says this identity used TLS before (ADR 7).
    pub tls_seen: bool,
    /// A certificate is pinned for this identity.
    pub pinned: bool,
}

impl Narrowed {
    pub fn any(&self) -> bool {
        self.prod || self.require_tls || self.tls_seen || self.pinned
    }

    /// A downgrade, not just a policy: the identity had TLS before.
    pub fn had_tls(&self) -> bool {
        self.tls_seen || self.pinned
    }
}

/// The [`allowed`] bits for one attempt and the reasons they are narrowed. The only place the request's set is
/// computed: PROD on a direct route, Require TLS, a `tls` record and a pin each make it TLS-only.
pub fn allowed_for(
    prod: bool,
    tunnelled: bool,
    require_tls: bool,
    record: Option<Word>,
    pinned: bool,
) -> (u32, Narrowed) {
    let n = Narrowed {
        prod: prod && !tunnelled,
        require_tls,
        tls_seen: record == Some(Word::Tls),
        pinned,
    };
    let bits = if n.any() { allowed::TLS } else { allowed::ALL };
    (bits, n)
}

/// What to write to the record once an attempt reached the desktop (`tls`: with a verified certificate;
/// `plain_ok_ticked`: the first-unencrypted card's "don't show this again" was ticked; `no_record`: this attempt
/// came from "Connect without TLS…", which never writes a record). Never for PROD; never weaker than what is there.
pub fn record_to_write(
    prod: bool,
    current: Option<Word>,
    tls: bool,
    plain_ok_ticked: bool,
    no_record: bool,
) -> Option<Word> {
    if prod || no_record || current == Some(Word::Tls) {
        return None;
    }
    if tls {
        return Some(Word::Tls);
    }
    (plain_ok_ticked && current.is_none()).then_some(Word::PlainOk)
}

/// Whether the first-unencrypted card shows before `Go` (a direct route, a choice without TLS, no `plain-ok`).
pub fn ask_before_unencrypted(tunnelled: bool, unencrypted: bool, record: Option<Word>) -> bool {
    !tunnelled && unencrypted && record != Some(Word::PlainOk)
}

/// A failure that means the server stopped waiting while a card waited for the user (VNC-UI-R4 M5): the card stays
/// and the answer starts a new attempt. Not MyXterm's own 5-minute wait for the answer (that ends with its card).
pub fn server_stopped_waiting(kind: FailKind, numbers: &[u32; 10]) -> bool {
    match kind {
        FailKind::Timeout => !matches!(numbers[0], timeout_at::GO_WAIT | timeout_at::PASSWORD_WAIT),
        FailKind::ClosedBeforeConnected | FailKind::UnexpectedData | FailKind::Network => true,
        _ => false,
    }
}

/// What an answer on a card was for. A new attempt is answered by itself only when it asks exactly the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Question {
    pub chosen: u8,
    pub auth: Option<crate::proto::Auth>,
    pub tls: bool,
    pub sha256: Option<[u8; 32]>,
}

/// The buttons a card can carry, in the order shown; the first is focused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Disconnect,
    Close,
    Reconnect,
    /// Reconnect once with the largest desktop MyXterm allows.
    ReconnectLarger,
    EditSession,
    /// "Connect without TLS…": a new attempt without TLS, which shows the first-unencrypted card.
    ConnectWithoutTls,
    /// Open in the system VNC app ("MyXterm cannot check that app's encryption").
    SystemClient,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardKind {
    /// The identity had TLS and now offers none: Disconnect only.
    Downgrade,
    /// The session's policy refuses what the server offers.
    Policy,
    /// Anything else that ended the attempt or the session.
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub kind: CardKind,
    pub title: String,
    /// MyXterm's own sentences. Server text (a reason, the desktop name) only goes under Details, never here.
    pub body: String,
    pub buttons: Vec<Button>,
}

/// What the view knows besides the failure.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    pub prod: bool,
    pub narrowed: Narrowed,
    /// The outer list from this attempt's `Security`, when it came.
    pub offered: Option<Offered>,
    /// [`crate::sequence::Sequence::retry_without_tls`] has a request.
    pub can_retry_without_tls: bool,
    /// The server's minor RFB version from `Security` (0 before).
    pub minor: u8,
    /// The failure carries server text (shown under Details).
    pub has_detail: bool,
}

/// Our names for the security types a server offers.
pub fn type_names(o: &Offered) -> String {
    let names: Vec<String> = (0..=255u8)
        .filter(|&t| o.contains(t))
        .map(|t| match t {
            security::NONE => "None".into(),
            security::VNC_AUTH => "VNC password".into(),
            security::VENCRYPT => "VeNCrypt".into(),
            security::APPLE_DH => "Apple (macOS Screen Sharing)".into(),
            5 => "RA2".into(),
            16 => "Tight".into(),
            18 => "TLS (anonymous)".into(),
            t => format!("type {t}"),
        })
        .collect();
    if names.is_empty() {
        "nothing".into()
    } else {
        names.join(", ")
    }
}

fn offered_bits(n: &[u32; 10]) -> Offered {
    let mut b = [0u8; 32];
    for (i, w) in n[..8].iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    Offered(b)
}

fn ended(title: &str, body: impl Into<String>, buttons: &[Button]) -> Card {
    Card {
        kind: CardKind::Ended,
        title: title.into(),
        body: body.into(),
        buttons: buttons.to_vec(),
    }
}

/// The policy refusal for a choice-less server, worded by the strongest reason.
fn policy_card(ctx: &Context, what: String) -> Card {
    let (title, why) = if ctx.narrowed.prod {
        (
            "Not connected: PROD needs encryption",
            "PROD never connects without encryption.",
        )
    } else if ctx.narrowed.require_tls {
        (
            "Not connected: TLS required",
            "This session requires TLS (Require TLS is on).",
        )
    } else {
        ("Not connected", "")
    };
    let mut buttons = vec![Button::Close];
    if !ctx.prod {
        buttons.insert(0, Button::EditSession);
        buttons.push(Button::SystemClient);
    }
    Card {
        kind: CardKind::Policy,
        title: title.into(),
        body: if why.is_empty() {
            what
        } else {
            format!("{why} {what} MyXterm stopped before sending a password or any input.")
        },
        buttons,
    }
}

fn downgrade_card(prod: bool, minor: u32, offered: &str) -> Card {
    let clear = if prod {
        ""
    } else {
        " If the server was really reconfigured: Edit session > Forget TLS record\u{2026}"
    };
    Card {
        kind: CardKind::Downgrade,
        title: "This server used TLS before".into(),
        body: format!(
            "It now offers no TLS (RFB 3.{minor}, offers: {offered}). MyXterm stopped before sending a password or \
             any input.{clear}"
        ),
        buttons: vec![Button::Disconnect],
    }
}

/// The card for a failure. Exhaustive over [`FailKind`]: a new kind does not compile until it has a card.
pub fn card_for(kind: FailKind, numbers: &[u32; 10], ctx: &Context) -> Card {
    use Button::*;
    let retry = [Reconnect, Close];
    match kind {
        FailKind::Network => ended(
            "Could not connect",
            match numbers[0] {
                net_error::RESOLVE => "The host name could not be found.",
                net_error::REFUSED => {
                    "Nothing accepts connections on that port: is the VNC server running?"
                }
                net_error::UNREACHABLE => "The network can't reach the host.",
                net_error::RESET => "The connection was reset.",
                net_error::TIMED_OUT => "The host did not answer.",
                _ => "A network error ended the connection.",
            },
            &retry,
        ),
        FailKind::Timeout => ended(
            "Timed out",
            match numbers[0] {
                timeout_at::GO_WAIT | timeout_at::PASSWORD_WAIT => {
                    "No answer for 5 minutes. Nothing was sent."
                }
                timeout_at::CONNECT => "The host did not answer.",
                timeout_at::WRITE => "The server stopped reading what MyXterm sends.",
                _ => "The server did not answer in time.",
            },
            &retry,
        ),
        FailKind::NotRfb => ended(
            "Not a VNC server",
            if numbers[0] == 1 {
                "This port answers like an SSH server, not a VNC server. Check the port."
            } else {
                "This port does not answer like a VNC server. Check the port."
            },
            &[Close, EditSession],
        ),
        FailKind::UnsupportedVersion => {
            let (major, minor) = (numbers[0], numbers[1]);
            let body = if major == 0 && minor == 0 {
                "This is a VNC repeater, which MyXterm does not support.".to_string()
            } else if major > 3 {
                format!(
                    "This server speaks its own protocol version ({major}.{minor}, as RealVNC 4 and later do), which \
                     MyXterm does not support."
                )
            } else {
                format!("This server speaks RFB {major}.{minor}, which MyXterm does not support.")
            };
            ended("Version not supported", body, &[Close, SystemClient])
        }
        FailKind::VersionCannotMeetPolicy | FailKind::NoAllowedType => {
            let (minor, offered) = if kind == FailKind::NoAllowedType {
                (numbers[8], type_names(&offered_bits(numbers)))
            } else {
                (
                    numbers[0],
                    ctx.offered
                        .map_or("nothing MyXterm may use".into(), |o| type_names(&o)),
                )
            };
            if ctx.narrowed.had_tls() {
                downgrade_card(ctx.prod, minor, &offered)
            } else if ctx.narrowed.any() {
                policy_card(
                    ctx,
                    format!("The server offers no TLS (RFB 3.{minor}, offers: {offered})."),
                )
            } else {
                ended(
                    "Security not supported",
                    format!(
                        "The server offers only security MyXterm does not support yet (RFB 3.{minor}, offers: \
                         {offered})."
                    ),
                    &[Close, SystemClient],
                )
            }
        }
        FailKind::VeNCryptNoX509 => {
            let what = if numbers[8] == 1 {
                "The server's VeNCrypt list is empty.".to_string()
            } else {
                "The server's VeNCrypt offers no X.509 certificate.".to_string()
            };
            if ctx.narrowed.had_tls() {
                downgrade_card(ctx.prod, u32::from(ctx.minor), "VeNCrypt without X.509")
            } else {
                let mut c = policy_card(ctx, what);
                if ctx.can_retry_without_tls && !ctx.narrowed.any() && !ctx.prod {
                    c.buttons.push(ConnectWithoutTls);
                }
                c
            }
        }
        FailKind::Refused => ended(
            "The server refused the connection",
            if ctx.has_detail {
                "The server gave a reason (see Details)."
            } else {
                "The server gave no reason."
            },
            &retry,
        ),
        FailKind::AuthFailed => {
            if numbers[0] == 1 {
                ended(
                    "Sign-in locked",
                    "The server refuses sign-ins for now (too many failed attempts). Wait before trying again.",
                    &[Close, Reconnect],
                )
            } else {
                ended(
                    "Wrong password",
                    "The server did not accept the password.",
                    &retry,
                )
            }
        }
        FailKind::BytesBeforeTls => ended(
            "TLS did not start",
            "The server sent unencrypted data where TLS should start. MyXterm stopped; nothing was sent.",
            &[Close, Reconnect],
        ),
        FailKind::Tls => ended(
            "TLS failed",
            match numbers[0] {
                tls_error::NAME => "The host name can't be used to check a certificate.",
                tls_error::PROTOCOL_VERSION => "The server's TLS version is too old.",
                tls_error::HANDSHAKE => "The TLS handshake failed.",
                _ => "TLS failed.",
            },
            &retry,
        ),
        FailKind::DesktopTooLarge => {
            let (w, h) = (numbers[0], numbers[1]);
            let fits = w <= u32::from(MAX_SIDE)
                && h <= u32::from(MAX_SIDE)
                && w.saturating_mul(h) <= MAX_PIXELS;
            ended(
                "Desktop too large",
                format!("The desktop is {w}×{h}, larger than MyXterm allows by default."),
                if fits {
                    &[ReconnectLarger, Close]
                } else {
                    &[Close]
                },
            )
        }
        FailKind::DesktopEmpty => ended(
            "No desktop",
            "The server reported a desktop of 0 pixels.",
            &retry,
        ),
        FailKind::Protocol => ended(
            "Protocol error",
            format!(
                "The server sent something MyXterm can't read (error {}).",
                numbers[0]
            ),
            &retry,
        ),
        FailKind::RefreshTimeout => ended(
            "No picture",
            "The server sent nothing for 10 s after this tab was shown again. The connection is probably dead.",
            &retry,
        ),
        FailKind::Stalled => ended(
            "Connection stalled",
            "The server stopped reading what MyXterm sends.",
            &retry,
        ),
        FailKind::MemoryLimit => ended(
            "Memory limit",
            format!(
                "The VNC engine reached its memory limit ({} MiB) and stopped.",
                numbers[0]
            ),
            &retry,
        ),
        FailKind::CredentialShape => ended(
            "Sign-in not possible",
            "The server asked for a sign-in MyXterm could not answer.",
            &[Close],
        ),
        FailKind::Engine => ended(
            "VNC engine error",
            match numbers[0] {
                engine_error::BAD_REQUEST => {
                    "The VNC engine refused the connection request.".to_string()
                }
                engine_error::RANDOM => "The VNC engine could not get random numbers.".to_string(),
                engine_error::NONCE => {
                    "The VNC engine got an answer that was not for its question.".to_string()
                }
                n => format!("The VNC engine stopped (error {n})."),
            },
            &retry,
        ),
        FailKind::UnexpectedData => ended(
            "Server spoke out of turn",
            "The server sent data while MyXterm waited for you. MyXterm stopped; nothing was sent.",
            &retry,
        ),
        FailKind::ClosedBeforeConnected => ended(
            "Connection closed",
            match numbers[0] {
                0 => "The server closed the connection at once.",
                1 => "The server closed the connection while agreeing on security.",
                2 => "The server closed the connection during TLS.",
                3 => "The server closed the connection during sign-in.",
                _ => "The server closed the connection before showing the desktop.",
            },
            &retry,
        ),
        FailKind::TooManyResizes => ended(
            "Desktop size changes",
            "The server changed the desktop size too often.",
            &retry,
        ),
    }
}

/// The card when `Sequence::go` refuses (PROD and a choice without TLS on a direct route).
pub fn prod_unencrypted_card() -> Card {
    Card {
        kind: CardKind::Policy,
        title: "Not connected: PROD needs encryption".into(),
        body: "PROD never connects without encryption, and this server offers no TLS. MyXterm stopped before \
               sending anything."
            .into(),
        buttons: vec![Button::Close],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_allowed_set_names_every_reason() {
        assert_eq!(
            allowed_for(false, false, false, None, false),
            (allowed::ALL, Narrowed::default())
        );
        let (bits, n) = allowed_for(true, false, false, None, false);
        assert_eq!(bits, allowed::TLS);
        assert!(n.prod && !n.had_tls());
        let (bits, n) = allowed_for(true, true, false, None, false);
        assert_eq!(bits, allowed::ALL, "PROD through a tunnel");
        assert!(!n.any());
        assert_eq!(allowed_for(false, false, true, None, false).0, allowed::TLS);
        let (bits, n) = allowed_for(false, false, false, Some(Word::Tls), false);
        assert_eq!(bits, allowed::TLS);
        assert!(n.tls_seen && n.had_tls());
        assert_eq!(
            allowed_for(false, false, false, Some(Word::PlainOk), false).0,
            allowed::ALL
        );
        let (bits, n) = allowed_for(false, false, false, None, true);
        assert_eq!(bits, allowed::TLS);
        assert!(n.pinned && n.had_tls());
    }

    #[test]
    fn the_record_table() {
        // (prod, current, tls, ticked) -> write
        let cases = [
            (false, None, true, false, Some(Word::Tls)),
            (false, None, false, true, Some(Word::PlainOk)),
            (false, None, false, false, None),
            (false, Some(Word::PlainOk), true, false, Some(Word::Tls)),
            (false, Some(Word::PlainOk), false, true, None),
            (false, Some(Word::Tls), true, false, None),
            (false, Some(Word::Tls), false, true, None),
            (true, None, true, false, None),
            (true, None, false, true, None),
        ];
        // "Connect without TLS…" never writes, not even plain-ok.
        assert_eq!(record_to_write(false, None, false, true, true), None);
        assert_eq!(record_to_write(false, None, true, false, true), None);
        for (prod, cur, tls, tick, want) in cases {
            assert_eq!(
                record_to_write(prod, cur, tls, tick, false),
                want,
                "{prod} {cur:?} {tls} {tick}"
            );
        }
        assert!(ask_before_unencrypted(false, true, None));
        assert!(!ask_before_unencrypted(false, true, Some(Word::PlainOk)));
        assert!(!ask_before_unencrypted(true, true, None), "a tunnel");
        assert!(!ask_before_unencrypted(false, false, None), "TLS");
    }

    fn ctx(prod: bool, n: Narrowed) -> Context {
        Context {
            prod,
            narrowed: n,
            offered: Some(Offered::from_types(&[1, 2])),
            can_retry_without_tls: false,
            minor: 8,
            has_detail: false,
        }
    }

    fn no_allowed(minor: u32, types: &[u8]) -> [u32; 10] {
        let o = Offered::from_types(types);
        let mut n = [0u32; 10];
        for i in 0..8 {
            n[i] = u32::from_le_bytes(o.0[i * 4..i * 4 + 4].try_into().unwrap());
        }
        n[8] = minor;
        n
    }

    #[test]
    fn a_server_that_had_tls_gets_the_downgrade_stop_with_disconnect_only() {
        for n in [
            Narrowed {
                tls_seen: true,
                ..Default::default()
            },
            Narrowed {
                pinned: true,
                ..Default::default()
            },
            Narrowed {
                pinned: true,
                prod: true,
                ..Default::default()
            },
        ] {
            for (kind, nums) in [
                (FailKind::NoAllowedType, no_allowed(8, &[1, 2])),
                (
                    FailKind::VersionCannotMeetPolicy,
                    [3, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                ),
                (FailKind::VeNCryptNoX509, [0; 10]),
            ] {
                let c = card_for(kind, &nums, &ctx(n.prod, n));
                assert_eq!(c.kind, CardKind::Downgrade, "{kind:?} {n:?}");
                assert_eq!(c.buttons, [Button::Disconnect]);
                assert_eq!(
                    c.body.contains("Forget TLS record"),
                    !n.prod,
                    "never offered for PROD"
                );
            }
        }
        let c = card_for(
            FailKind::NoAllowedType,
            &no_allowed(8, &[1, 2]),
            &ctx(
                false,
                Narrowed {
                    tls_seen: true,
                    ..Default::default()
                },
            ),
        );
        assert!(
            c.body.contains("RFB 3.8, offers: None, VNC password"),
            "{}",
            c.body
        );
    }

    #[test]
    fn policy_refusals_never_offer_a_way_around_for_prod() {
        let prod = Narrowed {
            prod: true,
            ..Default::default()
        };
        let c = card_for(
            FailKind::NoAllowedType,
            &no_allowed(8, &[1]),
            &ctx(true, prod),
        );
        assert_eq!(c.kind, CardKind::Policy);
        assert_eq!(c.buttons, [Button::Close]);
        assert!(
            c.body
                .starts_with("PROD never connects without encryption.")
        );
        let req = Narrowed {
            require_tls: true,
            ..Default::default()
        };
        let c = card_for(
            FailKind::NoAllowedType,
            &no_allowed(8, &[1]),
            &ctx(false, req),
        );
        assert_eq!(
            c.buttons,
            [Button::EditSession, Button::Close, Button::SystemClient]
        );
        assert!(c.body.contains("Require TLS is on"));
        assert_eq!(prod_unencrypted_card().buttons, [Button::Close]);
    }

    #[test]
    fn connect_without_tls_is_offered_only_when_nothing_narrowed_the_set() {
        let mut c0 = ctx(false, Narrowed::default());
        c0.can_retry_without_tls = true;
        let c = card_for(FailKind::VeNCryptNoX509, &[0; 10], &c0);
        assert_eq!(c.kind, CardKind::Policy);
        assert_eq!(
            c.buttons.first(),
            Some(&Button::EditSession),
            "not the default"
        );
        assert_eq!(c.buttons.last(), Some(&Button::ConnectWithoutTls));
        let mut c1 = ctx(
            false,
            Narrowed {
                require_tls: true,
                ..Default::default()
            },
        );
        c1.can_retry_without_tls = true;
        assert!(
            !card_for(FailKind::VeNCryptNoX509, &[0; 10], &c1)
                .buttons
                .contains(&Button::ConnectWithoutTls)
        );
        let c2 = ctx(false, Narrowed::default());
        assert!(
            !card_for(FailKind::VeNCryptNoX509, &[0; 10], &c2)
                .buttons
                .contains(&Button::ConnectWithoutTls)
        );
    }

    #[test]
    fn an_unsupported_only_server_is_not_a_policy_refusal() {
        let c = card_for(
            FailKind::NoAllowedType,
            &no_allowed(8, &[30]),
            &ctx(false, Narrowed::default()),
        );
        assert_eq!(c.kind, CardKind::Ended);
        assert!(c.body.contains("Apple (macOS Screen Sharing)"));
        assert_eq!(c.buttons, [Button::Close, Button::SystemClient]);
    }

    #[test]
    fn ended_cards_lead_with_our_words_and_the_right_default() {
        let c0 = ctx(false, Narrowed::default());
        let lock = card_for(FailKind::AuthFailed, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0], &c0);
        assert_eq!(
            lock.buttons[0],
            Button::Close,
            "no Reconnect as default after a lockout"
        );
        assert_eq!(
            card_for(FailKind::AuthFailed, &[0; 10], &c0).buttons[0],
            Button::Reconnect
        );
        let mut big = [0u32; 10];
        big[0] = 5120;
        big[1] = 2880;
        assert_eq!(
            card_for(FailKind::DesktopTooLarge, &big, &c0).buttons[0],
            Button::ReconnectLarger
        );
        big[0] = 9000;
        assert_eq!(
            card_for(FailKind::DesktopTooLarge, &big, &c0).buttons,
            [Button::Close]
        );
        let mut t = [0u32; 10];
        t[0] = timeout_at::PASSWORD_WAIT;
        assert!(
            card_for(FailKind::Timeout, &t, &c0)
                .body
                .contains("Nothing was sent")
        );
        assert!(
            card_for(FailKind::RefreshTimeout, &[0; 10], &c0)
                .body
                .contains("10 s")
        );
    }

    #[test]
    fn which_failures_keep_a_waiting_card() {
        let n = [0u32; 10];
        assert!(server_stopped_waiting(FailKind::ClosedBeforeConnected, &n));
        assert!(server_stopped_waiting(FailKind::Timeout, &n));
        let mut own = [0u32; 10];
        own[0] = timeout_at::PASSWORD_WAIT;
        assert!(
            !server_stopped_waiting(FailKind::Timeout, &own),
            "MyXterm's own wait"
        );
        own[0] = timeout_at::GO_WAIT;
        assert!(!server_stopped_waiting(FailKind::Timeout, &own));
        assert!(!server_stopped_waiting(FailKind::AuthFailed, &n));
        assert!(!server_stopped_waiting(FailKind::NoAllowedType, &n));
        let q = Question {
            chosen: 2,
            auth: Some(crate::proto::Auth::VncAuth),
            tls: false,
            sha256: None,
        };
        assert_eq!(q, q);
        assert_ne!(
            q,
            Question {
                chosen: 1,
                auth: Some(crate::proto::Auth::None),
                ..q
            }
        );
    }

    #[test]
    fn type_names_are_ours() {
        assert_eq!(type_names(&Offered::from_types(&[])), "nothing");
        assert_eq!(
            type_names(&Offered::from_types(&[2, 19, 77])),
            "VNC password, VeNCrypt, type 77"
        );
    }
}
