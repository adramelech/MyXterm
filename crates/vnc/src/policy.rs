//! The app's security decisions for one VNC attempt, as pure functions (ADR-0014 points 5-7 and 14, design review
//! VNC-UI-R4 B1, M2, M5): which choices the request allows and why, what to record afterwards, and which card a
//! failure shows. The view only draws what these return.

use crate::proto::{
    FailKind, MAX_PIXELS, MAX_SIDE, Offered, allowed, engine_error, net_error, protocol_error,
    security, timeout_at, tls_error,
};
use crate::records::Word;

/// How the connection reaches the VNC server (ADR point 5, review VNC-TUNNEL-R1 B1). Only a loopback literal
/// through a tunnel keeps the whole way encrypted without TLS: there the VNC server is on the SSH server itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Path {
    /// The app dials the target itself.
    Direct,
    /// Target is 127.0.0.0/8, ::1 or `localhost`: the VNC server is on the SSH server itself.
    TunnelLoopback,
    /// Target string equals the via session's host string (canonical): same machine by name, resolved over there.
    TunnelSameHost,
    /// Anything else: SSH to the via host, then plain TCP on the far network.
    TunnelOnward,
}

/// The target host is provably the SSH server itself: an IP literal that is loopback (127.0.0.0/8, `::1`) or
/// `localhost` in any case. Nothing else (not `127.1`, `0.0.0.0`, `::ffff:127.0.0.1`, `localhost.`,
/// `localhost.localdomain`, brackets or a zone id): what is not provably loopback gets the stricter rule. Checked on
/// the string the tunnel is opened to, trimmed only, so name resolution on the far side can't matter.
pub fn loopback_literal(host: &str) -> bool {
    let host = host.trim();
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// The path to `target_host`: direct without a via, otherwise by what the target names (`via_host` is the tunnel's
/// SSH session host, without a port).
pub fn path_for(via_host: Option<&str>, target_host: &str) -> Path {
    let Some(via) = via_host else {
        return Path::Direct;
    };
    if loopback_literal(target_host) {
        return Path::TunnelLoopback;
    }
    let canonical = |h: &str| myxterm_tlstrust::pins::canonical_host(h.trim());
    match (canonical(via), canonical(target_host)) {
        (Some(v), Some(t)) if v == t => Path::TunnelSameHost,
        _ => Path::TunnelOnward,
    }
}

/// PROD connects only with TLS, unless the path is a loopback literal through a tunnel (ADR point 5).
pub fn prod_needs_tls(prod: bool, path: Path) -> bool {
    prod && path != Path::TunnelLoopback
}

/// Why the allowed set is narrower than everything MyXterm speaks. All false: every choice is allowed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Narrowed {
    /// PROD on any path but a loopback literal through a tunnel: never without TLS (ADR 5).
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

/// Whether a Mac may be given the name and password of an account (security type 30, PROTO-109). **Off**: a real Mac accepted
/// the sign-in, but none has shown a picture yet, and nobody should give that password away for nothing (review
/// REMOTE_DESKTOPS_2_R2, R2-M1). True only once hand test A1 has shown a real Mac's screen; `docs/user/VNC.md`, `CHANGELOG.md`
/// and PROTO-109 in `docs/features.toml` change with it.
pub const MAC_ACCOUNT_OFFERED: bool = false;

/// The [`allowed`] bits for one attempt and the reasons they are narrowed. The only place the request's set is
/// computed: PROD (unless the path is a loopback literal through a tunnel), Require TLS, a `tls` record and a pin
/// each make it TLS-only. `mac_account`: [`MAC_ACCOUNT_OFFERED`]; only the tests of that way say true.
pub fn allowed_for(
    prod: bool,
    path: Path,
    require_tls: bool,
    record: Option<Word>,
    pinned: bool,
    mac_account: bool,
) -> (u32, Narrowed) {
    let n = Narrowed {
        prod: prod_needs_tls(prod, path),
        require_tls,
        tls_seen: record == Some(Word::Tls),
        pinned,
    };
    let bits = match (n.any(), mac_account) {
        (true, _) => allowed::TLS,
        (false, true) => allowed::ALL,
        (false, false) => allowed::ALL & !allowed::MAC_ACCOUNT,
    };
    (bits, n)
}

/// What to write to the record once an attempt reached the desktop (`tls`: with a verified certificate;
/// `plain_ok_ticked`: the first-unencrypted card's "don't show this again" was ticked; `no_record`: this attempt
/// came from "Connect without TLS…", which never writes a record). Never for PROD; never weaker than what is there;
/// `plain-ok` only on a direct route (a tunnel has no first-unencrypted card, so nothing was ticked).
pub fn record_to_write(
    prod: bool,
    path: Path,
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
    (path == Path::Direct && plain_ok_ticked && current.is_none()).then_some(Word::PlainOk)
}

/// Whether the first-unencrypted card shows before `Go` (a direct route, a choice without TLS, no `plain-ok`). A
/// tunnel never shows it: the route was chosen in the editor, and the plate and the password card say what is
/// encrypted.
pub fn ask_before_unencrypted(path: Path, unencrypted: bool, record: Option<Word>) -> bool {
    path == Path::Direct && unencrypted && record != Some(Word::PlainOk)
}

/// Whether the person has to agree before a Mac gets the password of an account (security type 30): whoever answers can read
/// it. Once for this address; on PROD each time, because the editor offers no way to take a PROD session's word back. Also
/// for the SSH server's own loopback ([`prod_needs_tls`] lets PROD do it there and nowhere else): the host key proves the
/// computer, not which program listens on that port, and any account there may open one.
pub fn mac_account_asks(prod: bool, agreed: bool) -> bool {
    prod || !agreed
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
    /// Open the tunnel's SSH session in a terminal tab (to check and save its host key).
    OpenSshSession,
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
#[derive(Clone, Debug)]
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
    /// A tunnel whose last part is not encrypted ([`Path::TunnelSameHost`], [`Path::TunnelOnward`]): the PROD
    /// refusal names it.
    pub tunnel: Option<TunnelNames>,
    /// The sign-in was with a Mac account.
    pub mac: bool,
}

/// Our names for the security types a server offers.
pub fn type_names(o: &Offered) -> String {
    let names: Vec<String> = (0..=255u8)
        .filter(|&t| o.contains(t))
        .map(|t| match t {
            security::NONE => "None".into(),
            security::VNC_AUTH => "VNC password".into(),
            security::VENCRYPT => "VeNCrypt".into(),
            security::APPLE_DH => "Mac account (macOS Screen Sharing)".into(),
            // Not documented by Apple; MyXterm speaks none of them.
            t @ 31..=36 => format!("Apple type {t}"),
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

/// The way out stated on every PROD "needs encryption" card: what to change, not a button around the stop.
pub const PROD_WAY_OUT: &str = "To use this server: turn on TLS (VeNCrypt with a certificate) on it, or choose \
                                another way to open it in Edit session.";

/// The same for a Mac, whose Screen Sharing has no TLS.
pub const PROD_WAY_OUT_MAC: &str = if MAC_ACCOUNT_OFFERED {
    "To use this Mac: turn on Remote Login on it, save an SSH session to it, and let this session go through that one with the \
     host 127.0.0.1."
} else {
    "To use this Mac: turn on Remote Login on it, save an SSH session to it, and let this session go through that one with the \
     host 127.0.0.1. Set a VNC password on the Mac as well."
};

/// For a Mac that offers only its own sign-ins. The Mac's own words for its setting.
const MAC_NEEDS_VNC_PASSWORD: &str = "On the Mac, turn on \u{201c}VNC viewers may control screen with password\u{201d} \
                                      (System Settings > General > Sharing > Screen Sharing), or use its own Screen \
                                      Sharing app.";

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
    // PROD: never a one-click way around the stop, but not a dead end either (VNC-DEFAULT B1).
    let buttons = if ctx.prod {
        vec![Button::Close, Button::EditSession]
    } else {
        vec![Button::EditSession, Button::Close, Button::SystemClient]
    };
    let mut body = match &ctx.tunnel {
        Some(t) if ctx.narrowed.prod => {
            let mut lower = what.clone();
            if let Some(first) = lower.get(..1) {
                lower.replace_range(..1, &first.to_lowercase());
            }
            prod_tunnel_body(t, &lower)
        }
        _ if why.is_empty() => what,
        _ => format!("{why} {what} MyXterm stopped before sending a password or any input."),
    };
    if ctx.narrowed.prod && ctx.tunnel.is_none() {
        body.push(' ');
        let mac = ctx.offered.is_some_and(|o| o.contains(security::APPLE_DH));
        body.push_str(if mac { PROD_WAY_OUT_MAC } else { PROD_WAY_OUT });
    }
    Card {
        kind: CardKind::Policy,
        title: title.into(),
        body,
        buttons,
    }
}

/// `now`: what the server did this time, as a sentence.
fn downgrade_card(prod: bool, now: &str) -> Card {
    let clear = if prod {
        ""
    } else {
        " If the server was really reconfigured: Edit session > Forget TLS record\u{2026}"
    };
    Card {
        kind: CardKind::Downgrade,
        title: "This server used TLS before".into(),
        body: format!("{now} MyXterm stopped before sending a password or any input.{clear}"),
        // Disconnect first and focused; Reconnect is narrowed the same way and sends nothing more (review F2).
        buttons: vec![Button::Disconnect, Button::Reconnect],
    }
}

/// Review F2: a server below the policy (RFB 3.3, no TLS) refused rather than offering anything, as TigerVNC does
/// for a while after failed or cancelled attempts. Not a downgrade, and nothing here weakens the session.
fn refused_below_policy_card(ctx: &Context, minor: u32) -> Card {
    let still = if ctx.narrowed.had_tls() {
        "This server used TLS before, so MyXterm still connects to it only with TLS."
    } else if ctx.narrowed.prod {
        "PROD never connects without encryption, so MyXterm still connects only with TLS."
    } else if ctx.narrowed.require_tls {
        "This session requires TLS, so MyXterm still connects only with TLS."
    } else {
        "MyXterm still connects to it only with TLS."
    };
    let reason = if ctx.has_detail {
        " The server's reason is under Details."
    } else {
        ""
    };
    Card {
        kind: CardKind::Policy,
        title: "The server refused the connection".into(),
        body: format!(
            "It answered with RFB 3.{minor}, which has no TLS, and refused before offering any sign-in. Some servers \
             (TigerVNC) do this for a while after several failed or cancelled attempts: wait a minute, then \
             Reconnect. {still} No password or input was sent.{reason}"
        ),
        buttons: vec![Button::Reconnect, Button::Close],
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
                downgrade_card(
                    ctx.prod,
                    &format!("It now offers no TLS (RFB 3.{minor}, offers: {offered})."),
                )
            } else if ctx.narrowed.any() {
                policy_card(
                    ctx,
                    format!("The server offers no TLS (RFB 3.{minor}, offers: {offered})."),
                )
            } else {
                let mut body = format!(
                    "The server offers only security MyXterm does not support yet (RFB 3.{minor}, offers: {offered})."
                );
                if kind == FailKind::NoAllowedType
                    && offered_bits(numbers).contains(security::APPLE_DH)
                {
                    body.push(' ');
                    body.push_str(MAC_NEEDS_VNC_PASSWORD);
                }
                ended("Security not supported", body, &[Close, SystemClient])
            }
        }
        FailKind::VeNCryptNoX509 | FailKind::VeNCryptNotStarted => {
            // The refusal and its reason come before any encryption, so MyXterm vouches for no harmless cause
            // (review of #445, S1).
            let (mut what, mut again) = if kind == FailKind::VeNCryptNotStarted {
                (
                    "The server offered TLS with a certificate, then refused to start it. A server without a \
                     certificate does this, but so can someone on the network in between: MyXterm can't tell which."
                        .to_string(),
                    "It offered TLS now too, but refused to start it.".to_string(),
                )
            } else {
                (
                    if numbers[8] == 1 {
                        "The server's VeNCrypt list is empty."
                    } else {
                        "The server's VeNCrypt offers no X.509 certificate."
                    }
                    .to_string(),
                    format!(
                        "It now offers no TLS (RFB 3.{}, offers: VeNCrypt without X.509).",
                        ctx.minor
                    ),
                )
            };
            if ctx.has_detail {
                what.push_str(" The server's reason is under Details.");
                again.push_str(" Its reason is under Details.");
            }
            if ctx.narrowed.had_tls() {
                downgrade_card(ctx.prod, &again)
            } else {
                let mut c = policy_card(ctx, what);
                if ctx.can_retry_without_tls && !ctx.narrowed.any() && !ctx.prod {
                    c.buttons.push(ConnectWithoutTls);
                }
                c
            }
        }
        FailKind::Refused if numbers[0] == 1 => refused_below_policy_card(ctx, numbers[1]),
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
            } else if ctx.mac {
                // Nothing tries again by itself: macOS slows down and locks accounts.
                ended(
                    "The Mac refused the sign-in",
                    "The Mac did not accept this name and password, or this account may not see its screen (System \
                     Settings > General > Sharing > Screen Sharing).",
                    &retry,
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
        FailKind::Protocol if numbers[0] == protocol_error::MAC_NUMBERS => ended(
            "Sign-in not possible",
            format!(
                "The Mac sign-in this server offers can't be used ({} bit key, or numbers no Mac sends). Nothing was sent.",
                numbers[1].saturating_mul(8)
            ),
            &[Close],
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

/// The card when `Sequence::go` refuses (PROD and a choice without TLS on a path that isn't a loopback literal
/// through a tunnel).
pub fn prod_unencrypted_card() -> Card {
    Card {
        kind: CardKind::Policy,
        title: "Not connected: PROD needs encryption".into(),
        body: format!(
            "PROD never connects without encryption, and this server offers no TLS. MyXterm stopped before sending \
             anything. {PROD_WAY_OUT}"
        ),
        buttons: vec![Button::Close, Button::EditSession],
    }
}

/// The names a tunnel card uses: the via session's name, its `host:port`, the VNC `host:port`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TunnelNames {
    pub via: String,
    pub ssh: String,
    pub target: String,
    /// The via session connects through a jump chain (Unix, non-portable only; elsewhere it is refused).
    pub jump: bool,
}

/// Why the SSH server could not be reached (the tunnel ended before sign-in).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshReach {
    NotFound,
    Refused,
    TimedOut,
    NoRoute,
    /// ssh said nothing (Windows: a refused SSH port).
    NoReason,
}

/// How a tunnel that had carried the desktop was lost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelLost {
    StoppedAnswering,
    ClosedByServer,
    Lost,
}

/// Where a jump chain is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JumpRefused {
    Windows,
    Portable,
}

/// Whether the VNC tab refuses a tunnel session with a jump chain (review VNC-TUNNEL-R2 S4): on Windows (the `-J`
/// child is not in a job we can name yet and writes the user's known_hosts) and in the portable layout (the hop would
/// use the user's known_hosts, not MyXterm's). Windows is named first when both hold.
pub fn jump_refused(windows: bool, portable: bool, has_jump: bool) -> Option<JumpRefused> {
    match (has_jump, windows, portable) {
        (false, _, _) => None,
        (true, true, _) => Some(JumpRefused::Windows),
        (true, false, true) => Some(JumpRefused::Portable),
        (true, false, false) => None,
    }
}

/// How a tab tunnel ended or why it could not start (reviews VNC-TUNNEL-R1 M11, VNC-TUNNEL-R2 S1-S4). App-side:
/// no new [`FailKind`] (that set is the helper's).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelEnd {
    HostKeyUnknown,
    HostKeyChanged,
    AuthFailed,
    /// ssh's stream to the target ended before any byte (`stdio forwarding failed`, or status 0 without a byte).
    ForwardClosed,
    SshUnreachable(SshReach),
    /// The app's first-byte timer.
    NoAnswer,
    /// ssh failed after the first server byte.
    Died(TunnelLost),
    SshMissing,
    SshRefusedOptions,
    ViaMissing,
    ViaNotSsh,
    ViaProxied,
    /// The session asks who signs in on every connect (issue #465); a tunnel has nobody to ask.
    ViaAsks,
    /// A session of the team that nobody has opened here yet.
    ViaTeamNew,
    /// The team has moved the session to another place, and nobody has decided yet.
    ViaTeamMoved,
    ViaJump(JumpRefused),
    /// Anything else; `n` is ssh's exit status.
    Other(Option<i32>),
}

/// The label of ssh's lines under Details.
pub const SSH_DETAILS_LABEL: &str = "From ssh (may include text from the SSH server)";
/// Characters of ssh's lines shown under Details.
pub const SSH_DETAILS_CAP: usize = 300;

/// ssh's last lines for Details only (never the strip, the tab title, a notice or a log): escaped like server text
/// (control, bidi and zero-width characters) and capped at [`SSH_DETAILS_CAP`] characters.
pub fn ssh_details(lines: &[String]) -> String {
    let joined = lines
        .iter()
        .map(|l| myxterm_tlstrust::escape(l.as_bytes()))
        .collect::<Vec<_>>()
        .join("\n");
    if joined.chars().count() > SSH_DETAILS_CAP {
        joined.chars().take(SSH_DETAILS_CAP).collect::<String>() + "\u{2026}"
    } else {
        joined
    }
}

/// The card for a tunnel end. First button is the default.
pub fn tunnel_card(end: TunnelEnd, n: &TunnelNames) -> Card {
    use Button::*;
    let (via, ssh, target) = (&n.via, &n.ssh, &n.target);
    let cant = |body: String| ended("Tunnel can't be used", body, &[EditSession, Close]);
    match end {
        TunnelEnd::HostKeyUnknown => ended(
            "SSH host key not trusted yet",
            format!(
                "MyXterm has no saved host key for \u{201c}{via}\u{201d} ({ssh}){}, and a tunnel never accepts a \
                 new key by itself. Open that SSH session once, check the fingerprint and choose Trust and save, \
                 then reconnect here. Nothing was sent to the VNC server.",
                if n.jump {
                    " or for one of its jump hosts"
                } else {
                    ""
                }
            ),
            &[OpenSshSession, Reconnect, Close],
        ),
        TunnelEnd::HostKeyChanged => ended(
            "SSH host key changed",
            format!(
                "\u{201c}{via}\u{201d} ({ssh}) presented a different host key than the one saved. This can mean an \
                 attack. MyXterm stopped; nothing was sent to the VNC server. Check with the server's owner before \
                 changing the saved key (Keys > Known hosts)."
            ),
            &[Close],
        ),
        TunnelEnd::AuthFailed => ended(
            "SSH sign-in failed",
            format!(
                "\u{201c}{via}\u{201d} accepted none of your SSH keys. A tunnel signs in with keys from the SSH \
                 agent or the session's key file only; it never asks for a password or passphrase. Load the key \
                 into the agent, then reconnect."
            ),
            &[Reconnect, Close],
        ),
        TunnelEnd::ForwardClosed => ended(
            "The tunnel reached no VNC server",
            format!(
                "The SSH connection through \u{201c}{via}\u{201d} worked, but the connection on to {target} ended \
                 before anything arrived. Nothing accepts connections there (is the VNC server running? are host \
                 and port right?), the SSH server can't reach it, or the SSH server does not allow forwarding to it \
                 (AllowTcpForwarding, PermitOpen). The name is looked up on the SSH server."
            ),
            &[Reconnect, EditSession, Close],
        ),
        TunnelEnd::SshUnreachable(r) => ended(
            "SSH tunnel could not connect",
            match r {
                SshReach::NoReason => format!(
                    "The SSH connection to \u{201c}{via}\u{201d} ({ssh}) failed and ssh gave no reason. Most often \
                     the SSH server is not running or can't be reached."
                ),
                r => format!(
                    "The SSH server \u{201c}{via}\u{201d} ({ssh}) {}.",
                    match r {
                        SshReach::NotFound => "could not be found",
                        SshReach::Refused => "refused the connection",
                        SshReach::TimedOut => "did not answer",
                        SshReach::NoRoute | SshReach::NoReason => "can't be reached",
                    }
                ),
            },
            &[Reconnect, Close],
        ),
        TunnelEnd::NoAnswer => ended(
            "Nothing answered through the tunnel",
            format!(
                "For 30 s nothing arrived from {target} through \u{201c}{via}\u{201d}. The SSH server may be unable \
                 to reach that address (a firewall that drops instead of refusing), the SSH sign-in may not have \
                 finished, or that port is not a VNC server."
            ),
            &[Reconnect, EditSession, Close],
        ),
        TunnelEnd::Died(how) => ended(
            "SSH tunnel closed",
            format!(
                "The SSH connection through \u{201c}{via}\u{201d} {}. The remote desktop was disconnected.",
                match how {
                    TunnelLost::StoppedAnswering => "stopped answering",
                    TunnelLost::ClosedByServer => "was closed by the SSH server",
                    TunnelLost::Lost => "was lost",
                }
            ),
            &[Reconnect, Close],
        ),
        TunnelEnd::SshMissing => ended(
            "SSH client not found",
            "Tunnels use the system's OpenSSH client, which is not installed. (Windows: Settings > System > \
             Optional features > OpenSSH Client.)",
            &[Close],
        ),
        TunnelEnd::SshRefusedOptions => ended(
            "SSH client too old",
            "This computer's ssh did not accept MyXterm's settings. Details show its message.",
            &[Close],
        ),
        TunnelEnd::ViaMissing => {
            cant("The SSH session for this tunnel no longer exists. Edit the session.".into())
        }
        TunnelEnd::ViaNotSsh => cant(format!(
            "\u{201c}{via}\u{201d} is not an SSH session. Edit the session."
        )),
        TunnelEnd::ViaProxied => cant(format!(
            "\u{201c}{via}\u{201d} goes through a proxy, and tunnels can't use proxies yet. Edit the session."
        )),
        TunnelEnd::ViaAsks => cant(format!(
            "\u{201c}{via}\u{201d} asks who signs in on every connect, so a tunnel can't use it. Edit the session."
        )),
        TunnelEnd::ViaTeamNew => cant(format!(
            "\u{201c}{via}\u{201d} is new from your team: open that SSH session once by hand first."
        )),
        TunnelEnd::ViaTeamMoved => cant(format!(
            "Your team has moved \u{201c}{via}\u{201d} to another place: open that SSH session by hand to decide."
        )),
        TunnelEnd::ViaJump(w) => cant(format!(
            "\u{201c}{via}\u{201d} connects through a jump host, and the VNC tab {} can't use jump hosts yet. \
             Choose an SSH session without one.",
            match w {
                JumpRefused::Windows => "on Windows",
                JumpRefused::Portable => "in a portable install",
            }
        )),
        TunnelEnd::Other(status) => ended(
            "SSH tunnel failed",
            match status {
                Some(s) => format!("ssh ended with status {s}. Details show its last message."),
                None => "ssh ended without a status. Details show its last message.".into(),
            },
            &[Reconnect, Close],
        ),
    }
}

/// The PROD refusal for a connection without TLS, worded for the path (review VNC-TUNNEL-R1 B1): on a tunnel whose
/// last part is not encrypted it says which part and how to avoid it.
pub fn prod_unencrypted_card_for(tunnel: Option<&TunnelNames>) -> Card {
    match tunnel {
        None => prod_unencrypted_card(),
        Some(t) => Card {
            body: prod_tunnel_body(t, "the server offers no TLS."),
            ..prod_unencrypted_card()
        },
    }
}

fn prod_tunnel_body(t: &TunnelNames, what: &str) -> String {
    format!(
        "PROD never connects without encryption. Through this tunnel the part from \u{201c}{}\u{201d} to {} is not \
         encrypted, and {what} If the VNC server runs on the SSH server itself, set the host to 127.0.0.1. MyXterm \
         stopped before sending a password or any input. {PROD_WAY_OUT}",
        t.via, t.target
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATHS: [Path; 4] = [
        Path::Direct,
        Path::TunnelLoopback,
        Path::TunnelSameHost,
        Path::TunnelOnward,
    ];

    #[test]
    fn the_allowed_set_names_every_reason() {
        let d = Path::Direct;
        assert_eq!(
            allowed_for(false, d, false, None, false, true),
            (allowed::ALL, Narrowed::default())
        );
        let (bits, n) = allowed_for(true, d, false, None, false, true);
        assert_eq!(bits, allowed::TLS);
        assert!(n.prod && !n.had_tls());
        let (bits, n) = allowed_for(true, Path::TunnelLoopback, false, None, false, true);
        assert_eq!(
            bits,
            allowed::ALL,
            "PROD to a loopback literal through a tunnel"
        );
        assert!(!n.any());
        for path in [Path::TunnelSameHost, Path::TunnelOnward] {
            let (bits, n) = allowed_for(true, path, false, None, false, true);
            assert_eq!(bits, allowed::TLS, "PROD past the SSH server: {path:?}");
            assert!(n.prod);
        }
        assert_eq!(
            allowed_for(false, d, true, None, false, true).0,
            allowed::TLS
        );
        let (bits, n) = allowed_for(false, d, false, Some(Word::Tls), false, true);
        assert_eq!(bits, allowed::TLS);
        assert!(n.tls_seen && n.had_tls());
        assert_eq!(
            allowed_for(false, d, false, Some(Word::PlainOk), false, true).0,
            allowed::ALL
        );
        let (bits, n) = allowed_for(false, d, false, None, true, true);
        assert_eq!(bits, allowed::TLS);
        assert!(n.pinned && n.had_tls());
    }

    /// Review VNC-TUNNEL-R1 B1: every combination of PROD, path, Require TLS, record and pin. The set is TLS-only
    /// exactly when one reason holds, and PROD is a reason on every path but a loopback literal through a tunnel.
    #[test]
    fn the_allowed_set_over_prod_path_require_tls_record_and_pin() {
        for prod in [false, true] {
            for path in PATHS {
                for require_tls in [false, true] {
                    for record in [None, Some(Word::PlainOk), Some(Word::Tls)] {
                        for pinned in [false, true] {
                            let (bits, n) =
                                allowed_for(prod, path, require_tls, record, pinned, true);
                            let prod_reason = prod && path != Path::TunnelLoopback;
                            let want = Narrowed {
                                prod: prod_reason,
                                require_tls,
                                tls_seen: record == Some(Word::Tls),
                                pinned,
                            };
                            let case = format!("{prod} {path:?} {require_tls} {record:?} {pinned}");
                            assert_eq!(n, want, "{case}");
                            let tls_only =
                                prod_reason || require_tls || record == Some(Word::Tls) || pinned;
                            assert_eq!(
                                bits,
                                if tls_only { allowed::TLS } else { allowed::ALL },
                                "{case}"
                            );
                            assert_eq!(prod_needs_tls(prod, path), prod_reason, "{case}");
                        }
                    }
                }
            }
        }
    }

    /// Review VNC-TUNNEL-R1 B1: only provable loopback literals; everything else is the stricter side.
    #[test]
    fn the_loopback_table() {
        for host in [
            "127.0.0.1",
            "127.0.0.2",
            "127.255.255.254",
            "::1",
            "0:0:0:0:0:0:0:1",
            "localhost",
            "LOCALHOST",
            "LocalHost",
            " 127.0.0.1 ",
            "\tlocalhost\n",
        ] {
            assert!(loopback_literal(host), "{host:?}");
        }
        for host in [
            "",
            "127.1",
            "127.0.1",
            "0.0.0.0",
            "::",
            "::ffff:127.0.0.1",
            "[::1]",
            "::1%lo",
            "fe80::1%eth0",
            "localhost.",
            "localhost.localdomain",
            "localhost6",
            "ip6-localhost",
            "127.0.0.1.nip.io",
            "128.0.0.1",
            "10.0.0.1",
            "lab.example.test",
        ] {
            assert!(!loopback_literal(host), "{host:?}");
        }
    }

    #[test]
    fn the_path_follows_the_via_and_the_target() {
        assert_eq!(path_for(None, "127.0.0.1"), Path::Direct);
        assert_eq!(path_for(None, "db1.corp"), Path::Direct);
        assert_eq!(path_for(Some("kvm.lab"), "127.0.0.1"), Path::TunnelLoopback);
        assert_eq!(path_for(Some("kvm.lab"), "::1"), Path::TunnelLoopback);
        assert_eq!(path_for(Some("kvm.lab"), "localhost"), Path::TunnelLoopback);
        assert_eq!(path_for(Some("KVM.lab"), "kvm.LAB"), Path::TunnelSameHost);
        assert_eq!(path_for(Some("kvm.lab"), " kvm.lab "), Path::TunnelSameHost);
        assert_eq!(
            path_for(Some("192.0.2.7"), "192.0.2.7"),
            Path::TunnelSameHost
        );
        assert_eq!(path_for(Some("bastion"), "db1.corp"), Path::TunnelOnward);
        assert_eq!(path_for(Some("bastion"), "127.1"), Path::TunnelOnward);
        assert_eq!(
            path_for(Some(""), ""),
            Path::TunnelOnward,
            "nothing to compare"
        );
        // The via is a loopback name too: only the target decides.
        assert_eq!(path_for(Some("localhost"), "db1.corp"), Path::TunnelOnward);
    }

    #[test]
    fn the_record_table() {
        // (prod, current, tls, ticked) -> write, on a direct route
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
        let d = Path::Direct;
        // "Connect without TLS…" never writes, not even plain-ok.
        assert_eq!(record_to_write(false, d, None, false, true, true), None);
        assert_eq!(record_to_write(false, d, None, true, false, true), None);
        for (prod, cur, tls, tick, want) in cases {
            assert_eq!(
                record_to_write(prod, d, cur, tls, tick, false),
                want,
                "{prod} {cur:?} {tls} {tick}"
            );
        }
        // Through a tunnel: `tls` as on a direct route, `plain-ok` never.
        for path in [
            Path::TunnelLoopback,
            Path::TunnelSameHost,
            Path::TunnelOnward,
        ] {
            for (prod, cur, tls, tick, want) in cases {
                let want = want.filter(|w| *w == Word::Tls);
                assert_eq!(
                    record_to_write(prod, path, cur, tls, tick, false),
                    want,
                    "{path:?} {prod} {cur:?} {tls} {tick}"
                );
            }
        }
        assert!(ask_before_unencrypted(d, true, None));
        assert!(!ask_before_unencrypted(d, true, Some(Word::PlainOk)));
        assert!(!ask_before_unencrypted(d, false, None), "TLS");
        for path in [
            Path::TunnelLoopback,
            Path::TunnelSameHost,
            Path::TunnelOnward,
        ] {
            assert!(!ask_before_unencrypted(path, true, None), "{path:?}");
        }
    }

    fn ctx(prod: bool, n: Narrowed) -> Context {
        Context {
            prod,
            narrowed: n,
            offered: Some(Offered::from_types(&[1, 2])),
            can_retry_without_tls: false,
            minor: 8,
            has_detail: false,
            tunnel: None,
            mac: false,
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
    fn a_server_that_had_tls_gets_the_downgrade_stop_with_disconnect_first() {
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
                (FailKind::VeNCryptNotStarted, [0; 10]),
            ] {
                let c = card_for(kind, &nums, &ctx(n.prod, n));
                assert_eq!(c.kind, CardKind::Downgrade, "{kind:?} {n:?}");
                assert_eq!(c.buttons, [Button::Disconnect, Button::Reconnect]);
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

    /// Review F2: a refusal below the policy (RFB 3.3, a lockout) is its own card for every narrowing: it says the
    /// answer had no TLS, keeps the session TLS-only, and offers nothing that weakens it.
    #[test]
    fn a_refusal_below_the_policy_keeps_tls_and_offers_no_way_around() {
        let cases = [
            (
                Narrowed {
                    tls_seen: true,
                    ..Default::default()
                },
                "This server used TLS before",
            ),
            (
                Narrowed {
                    pinned: true,
                    ..Default::default()
                },
                "This server used TLS before",
            ),
            (
                Narrowed {
                    require_tls: true,
                    ..Default::default()
                },
                "This session requires TLS",
            ),
            (
                Narrowed {
                    prod: true,
                    ..Default::default()
                },
                "PROD never connects without encryption",
            ),
        ];
        for (n, still) in cases {
            for detail in [false, true] {
                let mut c = ctx(n.prod, n);
                c.has_detail = detail;
                let card = card_for(FailKind::Refused, &[1, 3, 0, 0, 0, 0, 0, 0, 0, 0], &c);
                assert_eq!(card.title, "The server refused the connection");
                assert_eq!(card.kind, CardKind::Policy, "{n:?}");
                assert_eq!(card.buttons, [Button::Reconnect, Button::Close], "{n:?}");
                assert!(
                    card.body.contains("RFB 3.3, which has no TLS"),
                    "{}",
                    card.body
                );
                assert!(card.body.contains(still), "{}", card.body);
                assert!(card.body.contains("No password or input was sent."));
                assert!(!card.body.contains("Forget"), "{}", card.body);
                assert_eq!(
                    card.body.contains("The server's reason is under Details."),
                    detail
                );
            }
        }
        // A plain refusal (everything allowed) keeps its own card.
        let plain = card_for(
            FailKind::Refused,
            &[0; 10],
            &ctx(false, Narrowed::default()),
        );
        assert_eq!(plain.kind, CardKind::Ended);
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
        assert_eq!(c.buttons, [Button::Close, Button::EditSession]);
        assert!(
            c.body
                .starts_with("PROD never connects without encryption.")
        );
        assert!(c.body.ends_with(PROD_WAY_OUT), "{}", c.body);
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
        assert_eq!(
            prod_unencrypted_card().buttons,
            [Button::Close, Button::EditSession]
        );
        assert!(prod_unencrypted_card().body.ends_with(PROD_WAY_OUT));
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

    /// Issue #445: a TurboVNC server without a certificate. Plain words, the server's reason, and "Connect without
    /// TLS…" under the same conditions as a server without X.509: never for PROD or Require TLS.
    #[test]
    fn a_server_that_cannot_start_tls_is_explained() {
        let card = |prod: bool, n: Narrowed| {
            let mut c = ctx(prod, n);
            c.can_retry_without_tls = true;
            c.has_detail = true;
            card_for(FailKind::VeNCryptNotStarted, &[0; 10], &c)
        };
        let c = card(false, Narrowed::default());
        assert_eq!(c.kind, CardKind::Policy);
        assert!(c.body.contains("refused to start it"), "{}", c.body);
        assert!(c.body.contains("can't tell which"), "{}", c.body);
        assert!(c.body.contains("under Details"), "{}", c.body);
        assert_ne!(c.buttons.first(), Some(&Button::ConnectWithoutTls));
        assert_eq!(c.buttons.last(), Some(&Button::ConnectWithoutTls));
        for (prod, n) in [
            (
                true,
                Narrowed {
                    prod: true,
                    ..Default::default()
                },
            ),
            (
                false,
                Narrowed {
                    require_tls: true,
                    ..Default::default()
                },
            ),
            (true, Narrowed::default()),
        ] {
            let c = card(prod, n);
            assert!(!c.buttons.contains(&Button::ConnectWithoutTls), "{n:?}");
        }
    }

    #[test]
    fn an_unsupported_only_server_is_not_a_policy_refusal() {
        let c = card_for(
            FailKind::NoAllowedType,
            &no_allowed(8, &[33, 35]),
            &ctx(false, Narrowed::default()),
        );
        assert_eq!(c.kind, CardKind::Ended);
        assert!(
            c.body.contains("Apple type 33, Apple type 35"),
            "{}",
            c.body
        );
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

    /// Reviews MAC_HYPERV_XDMCP_R1 and MAC_SIGN_IN_HYPERV_R1: PROD gives a Mac's password only to the SSH server itself,
    /// and is asked each time; elsewhere the person agrees once.
    #[test]
    fn where_a_mac_account_may_go() {
        assert!(mac_account_asks(false, false) && !mac_account_asks(false, true));
        assert!(mac_account_asks(true, false) && mac_account_asks(true, true));
        for path in PATHS {
            let own = path == Path::TunnelLoopback;
            let bits = |prod, tls, word| allowed_for(prod, path, tls, word, false, true).0;
            assert_eq!(bits(true, false, None) & allowed::MAC_ACCOUNT != 0, own);
            assert_ne!(bits(false, false, None) & allowed::MAC_ACCOUNT, 0);
            assert_eq!(bits(false, true, None) & allowed::MAC_ACCOUNT, 0);
            assert_eq!(
                bits(false, false, Some(Word::Tls)) & allowed::MAC_ACCOUNT,
                0
            );
        }
    }

    /// Review REMOTE_DESKTOPS_2_R2, R2-M1: as long as no real Mac has shown a picture, no attempt may give it an account.
    #[test]
    fn a_mac_account_is_not_offered_yet() {
        const { assert!(!MAC_ACCOUNT_OFFERED) };
        for path in PATHS {
            for prod in [false, true] {
                for record in [None, Some(Word::PlainOk), Some(Word::MacAccount)] {
                    let (on, n) = allowed_for(prod, path, false, record, false, true);
                    let (off, same) =
                        allowed_for(prod, path, false, record, false, MAC_ACCOUNT_OFFERED);
                    assert_eq!(off & allowed::MAC_ACCOUNT, 0, "{prod} {path:?} {record:?}");
                    assert_eq!(off, on & !allowed::MAC_ACCOUNT, "nothing else changes");
                    assert_eq!(n, same);
                }
            }
        }
        // The card of a Mac that offers nothing else names the way that is there.
        let c = card_for(
            FailKind::NoAllowedType,
            &no_allowed(8, &[30, 33, 36, 35]),
            &ctx(false, Narrowed::default()),
        );
        assert!(c.body.contains("VNC viewers may control"), "{}", c.body);
        assert!(PROD_WAY_OUT_MAC.contains("VNC password"));
    }

    #[test]
    fn cards_of_a_mac() {
        let mut c = ctx(false, Narrowed::default());
        c.mac = true;
        let failed = |c: &Context, kind, numbers| card_for(kind, &numbers, c);
        let wrong = failed(&c, FailKind::AuthFailed, [0; 10]);
        assert_eq!(wrong.title, "The Mac refused the sign-in");
        assert!(wrong.body.contains("Screen Sharing"));
        let mut n = [0; 10];
        n[0] = protocol_error::MAC_NUMBERS;
        n[1] = 64;
        let short = failed(&c, FailKind::Protocol, n);
        assert!(short.body.contains("512 bit"), "{}", short.body);
        assert!(short.body.ends_with("Nothing was sent."));
    }

    #[test]
    fn type_names_are_ours() {
        assert_eq!(type_names(&Offered::from_types(&[])), "nothing");
        assert_eq!(
            type_names(&Offered::from_types(&[2, 19, 77])),
            "VNC password, VeNCrypt, type 77"
        );
    }

    fn names(jump: bool) -> TunnelNames {
        TunnelNames {
            via: "gateway".into(),
            ssh: "198.51.100.7:22".into(),
            target: "192.0.2.20:5900".into(),
            jump,
        }
    }

    /// Reviews VNC-TUNNEL-R1 M11 and VNC-TUNNEL-R2 S1-S4: every tunnel end has its card, its first button and no
    /// system VNC app.
    #[test]
    fn every_tunnel_end_has_its_card() {
        use Button::*;
        let n = names(false);
        let cases: Vec<(TunnelEnd, &str, Vec<Button>)> = vec![
            (
                TunnelEnd::HostKeyUnknown,
                "SSH host key not trusted yet",
                vec![OpenSshSession, Reconnect, Close],
            ),
            (
                TunnelEnd::HostKeyChanged,
                "SSH host key changed",
                vec![Close],
            ),
            (
                TunnelEnd::AuthFailed,
                "SSH sign-in failed",
                vec![Reconnect, Close],
            ),
            (
                TunnelEnd::ForwardClosed,
                "The tunnel reached no VNC server",
                vec![Reconnect, EditSession, Close],
            ),
            (
                TunnelEnd::SshUnreachable(SshReach::Refused),
                "SSH tunnel could not connect",
                vec![Reconnect, Close],
            ),
            (
                TunnelEnd::NoAnswer,
                "Nothing answered through the tunnel",
                vec![Reconnect, EditSession, Close],
            ),
            (
                TunnelEnd::Died(TunnelLost::ClosedByServer),
                "SSH tunnel closed",
                vec![Reconnect, Close],
            ),
            (TunnelEnd::SshMissing, "SSH client not found", vec![Close]),
            (
                TunnelEnd::SshRefusedOptions,
                "SSH client too old",
                vec![Close],
            ),
            (
                TunnelEnd::ViaMissing,
                "Tunnel can't be used",
                vec![EditSession, Close],
            ),
            (
                TunnelEnd::ViaNotSsh,
                "Tunnel can't be used",
                vec![EditSession, Close],
            ),
            (
                TunnelEnd::ViaProxied,
                "Tunnel can't be used",
                vec![EditSession, Close],
            ),
            (
                TunnelEnd::ViaAsks,
                "Tunnel can't be used",
                vec![EditSession, Close],
            ),
            (
                TunnelEnd::ViaTeamNew,
                "Tunnel can't be used",
                vec![EditSession, Close],
            ),
            (
                TunnelEnd::ViaTeamMoved,
                "Tunnel can't be used",
                vec![EditSession, Close],
            ),
            (
                TunnelEnd::ViaJump(JumpRefused::Windows),
                "Tunnel can't be used",
                vec![EditSession, Close],
            ),
            (
                TunnelEnd::Other(Some(1)),
                "SSH tunnel failed",
                vec![Reconnect, Close],
            ),
        ];
        for (end, title, buttons) in cases {
            let c = tunnel_card(end, &n);
            assert_eq!(c.kind, CardKind::Ended);
            assert_eq!(c.title, title, "{end:?}");
            assert_eq!(c.buttons, buttons, "{end:?}");
            assert!(!c.buttons.contains(&SystemClient));
        }
        let body = |e| tunnel_card(e, &n).body;
        assert!(
            body(TunnelEnd::ForwardClosed)
                .contains("on to 192.0.2.20:5900 ended before anything arrived")
        );
        assert!(
            body(TunnelEnd::NoAnswer)
                .starts_with("For 30 s nothing arrived from 192.0.2.20:5900 through")
        );
        assert_eq!(
            body(TunnelEnd::SshUnreachable(SshReach::NoReason)),
            "The SSH connection to \u{201c}gateway\u{201d} (198.51.100.7:22) failed and ssh gave no reason. Most \
             often the SSH server is not running or can't be reached."
        );
        assert_eq!(
            body(TunnelEnd::SshUnreachable(SshReach::TimedOut)),
            "The SSH server \u{201c}gateway\u{201d} (198.51.100.7:22) did not answer."
        );
        assert!(
            body(TunnelEnd::ViaJump(JumpRefused::Portable))
                .contains("in a portable install can't use jump hosts")
        );
        assert!(!body(TunnelEnd::HostKeyUnknown).contains("jump"));
        assert!(
            tunnel_card(TunnelEnd::HostKeyUnknown, &names(true))
                .body
                .contains(
                    "(198.51.100.7:22) or for one of its jump hosts, and a tunnel never accepts"
                )
        );
    }

    /// Review VNC-TUNNEL-R2 S4: a jump chain is refused on Windows and in the portable layout, allowed elsewhere.
    #[test]
    fn a_jump_chain_is_refused_on_windows_and_portable_only() {
        assert_eq!(jump_refused(false, false, true), None, "Unix, installed");
        assert_eq!(jump_refused(true, false, true), Some(JumpRefused::Windows));
        assert_eq!(jump_refused(false, true, true), Some(JumpRefused::Portable));
        assert_eq!(jump_refused(true, true, true), Some(JumpRefused::Windows));
        for (w, p) in [(false, false), (true, false), (false, true), (true, true)] {
            assert_eq!(jump_refused(w, p, false), None, "no jump host");
        }
    }

    /// Review VNC-TUNNEL-R1 M10: ssh's lines are server text: escaped and capped, for Details only.
    #[test]
    fn ssh_lines_are_escaped_and_capped_for_details() {
        let d = ssh_details(&["evil \u{202e}txt\u{1b}[2J".into(), "x".repeat(400)]);
        assert!(d.starts_with("evil \\u{202e}txt\\u{1b}[2J\n"), "{d}");
        assert_eq!(d.chars().count(), SSH_DETAILS_CAP + 1);
        assert!(d.ends_with('\u{2026}'));
    }

    /// Review VNC-TUNNEL-R1 §5: PROD on a tunnel whose last part is not encrypted says which part and how to avoid
    /// it.
    #[test]
    fn the_prod_refusal_names_the_unencrypted_part_of_a_tunnel() {
        let mut c = ctx(
            true,
            Narrowed {
                prod: true,
                ..Narrowed::default()
            },
        );
        c.tunnel = Some(names(false));
        let card = card_for(FailKind::NoAllowedType, &no_allowed(8, &[2]), &c);
        assert_eq!(card.title, "Not connected: PROD needs encryption");
        assert!(
            card.body.starts_with(
                "PROD never connects without encryption. Through this tunnel the part from \u{201c}gateway\u{201d} \
                 to 192.0.2.20:5900 is not encrypted, and the server offers no TLS (RFB 3.8"
            ),
            "{}",
            card.body
        );
        assert!(card.body.ends_with(&format!(
            "If the VNC server runs on the SSH server itself, set the host to 127.0.0.1. MyXterm stopped before \
             sending a password or any input. {PROD_WAY_OUT}"
        )));
        assert_eq!(card.buttons, [Button::Close, Button::EditSession]);
        let p = prod_unencrypted_card_for(Some(&names(false)));
        assert!(p.body.contains("Through this tunnel the part from"));
        assert!(p.body.ends_with(PROD_WAY_OUT));
        assert_eq!(p.buttons, [Button::Close, Button::EditSession]);
        assert_eq!(prod_unencrypted_card_for(None), prod_unencrypted_card());
    }
}
