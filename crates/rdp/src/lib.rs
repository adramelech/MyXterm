//! MyXterm RDP sessions, app side (PROTO-003, RDP_EMBED_R1, RDP_TLS_GFX_R1).
//!
//! The protocol engine (IronRDP) does **not** run in the app: each session is a `myxterm-rdp-engine` helper process
//! (`engines/rdp-engine`, RDP_EMBED_R1 B1). That is also forced by the dependency graph: IronRDP's sspi/picky pin
//! pre-release `rsa`/`pkcs1` versions that cannot share one lockfile with russh. This crate is what the app links:
//!
//! - [`proto`]: the versioned, length-capped pipe protocol (the helper links it too).
//! - [`negotiation`]: what the X.224 request offers and which server selections are acceptable (helper and tests).
//! - [`host_security`]: the app's per-host record of NLA / accepted TLS, so a fall to TLS is never silent.
//! - [`Client`]: spawns and supervises one helper; frames land in a bounded [`Framebuffer`] with damage.
//! - [`folders`]: the messages for shared folders: file requests to the app, answers to the helper.
//! - [`layout`]: this computer's keyboard layouts by their Windows ids.
//! - [`input`]: GPUI key names and mouse positions → RDP scancodes, Unicode events and absolute pointer moves.
//! - Pin decisions use `myxterm-tlstrust`, shared with FTPS (B2): the helper runs the TLS handshake with MyXterm's
//!   own verifier, so a changed certificate on a pinned host is a hard stop before anything secret is sent.
//!
//! Security invariants: Standard RDP Security is never offered or accepted; a session either requires NLA or
//! offers NLA and TLS (the server picks, NLA when it can); the helper asks for the password only after the
//! certificate is verified, on both paths, and on the TLS path the app releases it only after the user accepted TLS
//! without NLA for that host ([`host_security`]); the app checks the order of everything the helper says
//! ([`Sequence`]); the helper offers no printer or microphone, and drives only for the folders the session shares: it knows
//! their names, and every file request goes to the app ([`folders`], `myxterm-rdp-folders`); without any, the device
//! channel is registered with no device, and only in a session with sound; the clipboard channel only while the session has one, the sound channels (playback)
//! only when it asks for sound. Smart-card sign-in
//! code is in the helper's build (IronRDP's connector enables `sspi`'s `scard` feature) but unreachable: it only
//! runs with smart-card credentials, which the helper never creates.

#![forbid(unsafe_code)]

pub mod client;
pub mod folders;
pub mod framebuffer;
pub mod host_security;
pub mod input;
pub mod layout;
pub mod monitors;
pub mod negotiation;
pub mod proto;
pub mod sequence;

pub use client::{Client, ENGINE_NAME, Update, engine_path};
pub use framebuffer::{Damage, Framebuffer, Rect};
pub use proto::{ConnectRequest, Event, FailKind, FailPhase, NlaPolicy, Stage};
pub use sequence::Sequence;

/// Scope of RDP pins in the shared pin file (`myxterm_tlstrust::pins`).
pub const PIN_SCOPE: &str = "rdp";

/// The session settings a failure card words its advice from: the app's own state, never the helper's text
/// (RDP_TLS_GFX_R1 Q7.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardContext {
    pub policy: NlaPolicy,
    pub legacy_graphics: bool,
}

/// What an error card shows: a plain headline that names the phase and what happened, the next step, and the raw
/// text from the helper (under "Details", never the headline).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailureCard {
    pub summary: String,
    pub details: String,
    /// "Open in system client" is the first button (the tab can't do what this server needs).
    pub system_client_first: bool,
    /// The card offers "Reconnect with legacy graphics" (an explicit action, never automatic).
    pub offer_legacy_graphics: bool,
}

/// The setting names the cards point at (the session editor uses the same words).
pub const REQUIRE_NLA_SETTING: &str = "In a tab: require Network Level Authentication (NLA)";
pub const LEGACY_GRAPHICS_SETTING: &str = "In a tab: legacy bitmap graphics (no GFX)";

/// NTSTATUS codes from CredSSP: logon failure, wrong password, no such user all mean "wrong user name or password"
/// to the user (the server doesn't say which, on purpose).
pub fn wrong_credentials(detail: &str) -> bool {
    let d = detail.to_ascii_lowercase();
    const WRONG_CREDENTIALS: &[&str] = &[
        "status_logon_failure",
        "0xc000006d",
        "status_wrong_password",
        "0xc000006a",
        "status_no_such_user",
        "0xc0000064",
    ];
    WRONG_CREDENTIALS.iter().any(|code| d.contains(code))
}

/// What an unsupported gateway needs, told by the helper's own sentence, and what to do. The sentence itself stays under
/// Details.
fn gateway_needs(detail: &str) -> (&'static str, &'static str) {
    let has = |words: &[&str]| words.iter().any(|w| detail.contains(w));
    if has(&["answers without WebSocket"]) {
        (
            "the gateway offers only an older kind of connection, which MyXterm can't use",
            "MyXterm connects through WebSocket. Ask the gateway's administrator whether it can be switched on, or \
             open it in the system client.",
        )
    } else if has(&["with WebSocket at this address"]) {
        (
            "there is no gateway at this address that MyXterm can use",
            "Check the gateway's address and port. An older gateway without WebSocket answers like this too: that one \
             opens in the system client.",
        )
    } else if has(&["NTLM", "Kerberos"]) {
        (
            "the gateway takes no NTLM sign-in, probably only Kerberos",
            "MyXterm signs in to a gateway with a user name and a password (NTLM). Ask the gateway's administrator \
             whether NTLM can be allowed, or open it in the system client.",
        )
    } else if has(&["Entra ID", "cookie"]) {
        (
            "the gateway wants a sign-in in the browser, with a smart card or with a second factor",
            "MyXterm can't do that. Open it in the system client.",
        )
    } else {
        (
            "the gateway needs something MyXterm can't do (named under Details)",
            "MyXterm signs in with a user name and a password (NTLM) over WebSocket only. Open it in the system \
             client.",
        )
    }
}

/// The helper's sentences for a gateway that ended the connection instead of answering; the card knows them.
pub const GATEWAY_LEFT_USER: &str =
    "the gateway ended the connection when it was asked to let this user in";
pub const GATEWAY_LEFT_COMPUTER: &str =
    "the gateway ended the connection when it was asked for this computer";

/// The card for a typed failure from the helper.
pub fn failure_card(
    kind: FailKind,
    phase: FailPhase,
    detail: &str,
    ctx: CardContext,
) -> FailureCard {
    let require = ctx.policy == NlaPolicy::Require;
    let interference = "A Windows server normally supports NLA: if this one should, don't change the setting, \
                        because something on the network may be interfering.";
    // The same kinds of failure on the way through a gateway name the gateway, not the computer.
    let at_gateway = phase == FailPhase::Gateway;
    let (what, next): (String, String) = match kind {
        FailKind::Network if at_gateway => (
            "the connection to the gateway broke before the computer was reached".into(),
            "Check the gateway's address and port in the session's settings, then reconnect.".into(),
        ),
        FailKind::Authentication if at_gateway => (
            "the gateway refused the user name or password".into(),
            "This is the sign-in for the gateway, not for the computer. Check the user name (DOMAIN\\user), the \
             keyboard layout and Caps Lock. A gateway that takes no NTLM sign-in refuses every password here."
                .into(),
        ),
        FailKind::Protocol | FailKind::Tls if at_gateway => (
            "MyXterm and the gateway couldn't agree on the connection (named under Details)".into(),
            "Check that the address is a Remote Desktop Gateway's, or open it in the system client.".into(),
        ),
        FailKind::GatewayUnsupported => {
            let (what, next) = gateway_needs(detail);
            (what.into(), next.into())
        }
        FailKind::GatewayDenied => (
            "the gateway's policy refused the connection (named under Details)".into(),
            "Ask the gateway's administrator whether your user may connect to this computer through it.".into(),
        ),
        FailKind::GatewayTarget => (
            "the gateway couldn't reach the computer".into(),
            "The gateway looks the name up in its own network: check the computer's name and port, and that it is on."
                .into(),
        ),
        FailKind::GatewayIdle => (
            "the session ended because nothing was typed for the time the gateway allows".into(),
            "Reconnect to continue: the programs on the computer are usually still open.".into(),
        ),
        FailKind::GatewayEnded if detail.contains(GATEWAY_LEFT_USER) => (
            "the gateway accepted the password, then ended the connection".into(),
            "Usually its policy doesn't let this user in. Ask the gateway's administrator.".into(),
        ),
        FailKind::GatewayEnded if detail.contains(GATEWAY_LEFT_COMPUTER) => (
            "the gateway let you in, but ended the connection when it was asked for this computer".into(),
            "Usually its policy doesn't allow this computer for your user, or it can't reach it. Check the computer's \
             name (the gateway may know only the full or only the short one), or ask the gateway's administrator."
                .into(),
        ),
        FailKind::GatewayEnded => (
            "the gateway ended the connection (its reason is under Details)".into(),
            "Reconnect, or ask the gateway's administrator if it happens again.".into(),
        ),
        FailKind::Network => (
            "couldn't reach the computer".into(),
            "Check the address, the port and that the computer is on and reachable.".into(),
        ),
        FailKind::NlaNotOffered => (
            "the server selected TLS without NLA (PROTOCOL_SSL), but this session requires NLA. No password was \
             sent"
                .into(),
            format!(
                "{interference} If this server really has no NLA (xrdp, for example), untick \u{201c}{REQUIRE_NLA_SETTING}\u{201d} in the session's settings."
            ),
        ),
        FailKind::StandardSecurityOnly => {
            let base = "the server selected Standard RDP Security (PROTOCOL_RDP), which MyXterm refuses: it \
                        doesn't authenticate the server and would expose the password. No password was sent";
            let next = if require {
                format!(
                    "This session requires NLA, so it offered only NLA, and a server without NLA (xrdp, for \
                     example) then falls back to Standard RDP Security. {interference} If this server has no NLA, \
                     untick \u{201c}{REQUIRE_NLA_SETTING}\u{201d} so MyXterm also offers TLS."
                )
            } else {
                "On the server, allow TLS: for xrdp set security_layer=tls or negotiate in xrdp.ini; on Windows \
                 set the RDP security layer to SSL (TLS) or Negotiate."
                    .into()
            };
            (base.into(), next)
        }
        FailKind::UnsupportedSecurity => (
            "the server selected a security protocol MyXterm didn't offer or can't use (named under Details). No \
             password was sent"
                .into(),
            "Open it in the system client, or check the server's security settings.".into(),
        ),
        FailKind::Authentication if phase == FailPhase::Redirection => (
            "the server refused the handover sign-in (RDSTLS)".into(),
            "Reconnect to sign in again; the one-time handover credentials are not reused.".into(),
        ),
        FailKind::Authentication if wrong_credentials(detail) => (
            "wrong user name or password".into(),
            "Check the keyboard layout and Caps Lock, then reconnect.".into(),
        ),
        FailKind::Authentication => (
            "the server refused the sign-in".into(),
            "Details say why (a locked or expired account, or no permission to sign in remotely).".into(),
        ),
        FailKind::Tls => (
            "the secure connection failed".into(),
            "Details say why. Reconnect; if it keeps failing, the server's TLS settings may not fit MyXterm's (TLS \
             1.2 or newer)."
                .into(),
        ),
        FailKind::Protocol => (
            "the server sent something MyXterm can't use".into(),
            "Open it in the system client. Details show what went wrong.".into(),
        ),
        FailKind::Engine => (
            "the RDP engine failed".into(),
            "Reconnect. Details show what went wrong.".into(),
        ),
        FailKind::GraphicsPipelineRequired => (
            "the server ended the connection: it requires the RDP graphics pipeline (GFX), which is turned off \
             for this session"
                .into(),
            format!(
                "Untick \u{201c}{LEGACY_GRAPHICS_SETTING}\u{201d} in the session's settings, or open it in the system client."
            ),
        ),
        FailKind::GraphicsPipeline => (
            "the server's graphics broke a rule MyXterm enforces (named under Details)".into(),
            "Reconnect with legacy graphics (Windows servers support it), or open it in the system client.".into(),
        ),
        FailKind::MemoryLimit => (
            "the RDP engine reached its memory limit and ended the session".into(),
            "Use a smaller window, reconnect with legacy graphics, or open it in the system client.".into(),
        ),
        FailKind::RedirectRefused => (
            "the server asked to continue the session elsewhere, which MyXterm doesn't follow (named under \
             Details). Nothing secret was sent"
                .into(),
            "MyXterm follows only a handover to the same computer after an NLA sign-in (GNOME's remote login). \
             Open it in the system client, or connect to the target directly."
                .into(),
        ),
    };
    let offer_legacy_graphics =
        !ctx.legacy_graphics && matches!(kind, FailKind::GraphicsPipeline | FailKind::MemoryLimit);
    let details = if detail.is_empty() {
        format!("{}: {what}.", phase.label())
    } else {
        format!("{}: {detail}", phase.label())
    };
    FailureCard {
        summary: format!("{}: {what}. {next}", phase.label()),
        details,
        system_client_first: matches!(
            kind,
            FailKind::GraphicsPipelineRequired
                | FailKind::UnsupportedSecurity
                | FailKind::RedirectRefused
                | FailKind::GatewayUnsupported
        ),
        offer_legacy_graphics,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFER: CardContext = CardContext {
        policy: NlaPolicy::Prefer,
        legacy_graphics: false,
    };
    const REQUIRE: CardContext = CardContext {
        policy: NlaPolicy::Require,
        legacy_graphics: false,
    };

    #[test]
    fn wrong_credentials_get_a_plain_line() {
        let detail = "[CredSSP] server error: STATUS_LOGON_FAILURE [0xc000006d]";
        let c = failure_card(
            FailKind::Authentication,
            FailPhase::CredSsp,
            detail,
            REQUIRE,
        );
        assert_eq!(
            c.summary,
            "NLA sign-in (CredSSP): wrong user name or password. Check the keyboard layout and Caps Lock, then \
             reconnect."
        );
        assert_eq!(c.details, format!("NLA sign-in (CredSSP): {detail}"));
        for d in [
            "error 0xC000006D",
            "status_logon_failure",
            "STATUS_WRONG_PASSWORD [0xc000006a]",
            "STATUS_NO_SUCH_USER",
        ] {
            assert!(
                failure_card(FailKind::Authentication, FailPhase::CredSsp, d, REQUIRE)
                    .summary
                    .contains("wrong user name or password"),
                "{d}"
            );
        }
    }

    #[test]
    fn other_failures_keep_only_their_own_text() {
        // Locked or expired accounts are not "wrong password": no misleading hint.
        for d in [
            "STATUS_ACCOUNT_LOCKED_OUT [0xc0000234]",
            "STATUS_PASSWORD_EXPIRED [0xc0000071]",
            "access denied",
            "",
        ] {
            let c = failure_card(FailKind::Authentication, FailPhase::CredSsp, d, REQUIRE);
            assert!(!c.summary.contains("wrong user name"), "{d}");
            assert!(!c.system_client_first);
        }
        // The same words under another kind (a network error quoting a code) are not a sign-in verdict.
        let c = failure_card(
            FailKind::Network,
            FailPhase::Connect,
            "STATUS_LOGON_FAILURE",
            REQUIRE,
        );
        assert!(!c.summary.contains("wrong user name"));
    }

    /// Every card names its phase first, then what happened, then the next step, and never shows the raw
    /// text as the headline.
    #[test]
    fn every_card_names_the_phase_and_a_next_step() {
        let raw = "decode_send_data_indication: received disconnect provider ultimatum";
        for kind in [
            FailKind::Network,
            FailKind::NlaNotOffered,
            FailKind::StandardSecurityOnly,
            FailKind::Authentication,
            FailKind::Tls,
            FailKind::Protocol,
            FailKind::Engine,
            FailKind::GraphicsPipelineRequired,
            FailKind::UnsupportedSecurity,
            FailKind::GraphicsPipeline,
            FailKind::MemoryLimit,
            FailKind::RedirectRefused,
            FailKind::GatewayUnsupported,
            FailKind::GatewayDenied,
            FailKind::GatewayTarget,
            FailKind::GatewayIdle,
            FailKind::GatewayEnded,
        ] {
            for phase in [
                FailPhase::X224,
                FailPhase::Gfx,
                FailPhase::Redirection,
                FailPhase::Gateway,
            ] {
                let c = failure_card(kind, phase, raw, PREFER);
                assert!(c.summary.starts_with(phase.label()), "{kind:?}");
                assert!(
                    !c.summary.contains(raw),
                    "{kind:?}: raw text in the headline"
                );
                assert!(c.details.contains(raw));
                // Headline: "<phase>: <what>. <next step>." at least two sentences.
                assert!(
                    c.summary.matches(". ").count() >= 1,
                    "{kind:?}: {}",
                    c.summary
                );
            }
        }
    }

    /// PROTO-106: the usual gateways that don't work say so in the headline. The sentences are the helper's
    /// (engines/rdp-engine/src/gateway.rs).
    #[test]
    fn an_unsupported_gateway_says_what_it_needs() {
        for (detail, want) in [
            (
                "the gateway answers without WebSocket; the older transports are not supported (HTTP 200)",
                "older kind of connection",
            ),
            (
                "there is no Remote Desktop Gateway with WebSocket at this address (HTTP 404)",
                "address and port",
            ),
            (
                "the gateway takes no NTLM sign-in (only Kerberos, perhaps)",
                "only Kerberos",
            ),
            (
                "the gateway closes the connection as soon as NTLM is offered; NTLM is probably switched off there",
                "only Kerberos",
            ),
            (
                "the gateway takes only these sign-ins: Kerberos",
                "only Kerberos",
            ),
            (
                "the gateway sends the browser elsewhere to sign in (Entra ID, MFA or a web portal)",
                "in the browser",
            ),
            (
                "the gateway takes only these sign-ins: Bearer",
                "under Details",
            ),
        ] {
            let c = failure_card(
                FailKind::GatewayUnsupported,
                FailPhase::Gateway,
                detail,
                PREFER,
            );
            assert!(c.summary.contains(want), "{detail}: {}", c.summary);
            assert!(c.details.contains(detail));
        }
        for (said, want) in [
            (GATEWAY_LEFT_USER, "doesn't let this user in"),
            (GATEWAY_LEFT_COMPUTER, "doesn't allow this computer"),
        ] {
            let detail = format!("{said} (reset)");
            let c = failure_card(FailKind::GatewayEnded, FailPhase::Gateway, &detail, PREFER);
            assert!(c.summary.contains(want), "{}", c.summary);
            assert!(!c.summary.contains("under Details") && c.details.contains(&detail));
        }
    }

    #[test]
    fn the_lab_failures_name_what_the_server_selected_and_the_setting() {
        // xrdp, session requiring NLA: xrdp falls back to Standard RDP Security.
        let c = failure_card(FailKind::StandardSecurityOnly, FailPhase::X224, "", REQUIRE);
        assert!(c.summary.starts_with("Security negotiation (X.224): "));
        assert!(c.summary.contains("PROTOCOL_RDP"));
        assert!(c.summary.contains(REQUIRE_NLA_SETTING));
        assert!(
            c.summary
                .contains("something on the network may be interfering")
        );
        // The same server when the session already offers TLS: advice is for the server, not the setting.
        let c = failure_card(FailKind::StandardSecurityOnly, FailPhase::X224, "", PREFER);
        assert!(!c.summary.contains(REQUIRE_NLA_SETTING));
        assert!(c.summary.contains("security_layer"));
        // NLA required, the server selected TLS.
        let c = failure_card(FailKind::NlaNotOffered, FailPhase::X224, "", REQUIRE);
        assert!(c.summary.contains("PROTOCOL_SSL"));
        assert!(c.summary.contains(REQUIRE_NLA_SETTING));
        assert!(c.summary.contains("interfering"));
    }

    #[test]
    fn redirection_cards_name_the_phase_and_never_say_wrong_password() {
        let c = failure_card(
            FailKind::Authentication,
            FailPhase::Redirection,
            "RDSTLS result 0x0000052e",
            PREFER,
        );
        assert!(c.summary.starts_with("Server redirection (RDSTLS): "));
        assert!(!c.summary.contains("wrong user name"));
        let c = failure_card(
            FailKind::RedirectRefused,
            FailPhase::Redirection,
            "",
            PREFER,
        );
        assert!(c.system_client_first);
        assert!(c.summary.contains("same computer"));
    }

    #[test]
    fn graphics_failures_offer_legacy_graphics_or_the_system_client() {
        let c = failure_card(FailKind::GraphicsPipeline, FailPhase::Gfx, "x", PREFER);
        assert!(c.offer_legacy_graphics);
        assert!(c.summary.starts_with("Graphics pipeline (GFX): "));
        // Already legacy: no such offer; a server that needs GFX sends you to the setting / system client.
        let legacy = CardContext {
            legacy_graphics: true,
            ..PREFER
        };
        let c = failure_card(FailKind::GraphicsPipeline, FailPhase::Gfx, "x", legacy);
        assert!(!c.offer_legacy_graphics);
        let c = failure_card(
            FailKind::GraphicsPipelineRequired,
            FailPhase::Capabilities,
            "ultimatum",
            legacy,
        );
        assert!(c.system_client_first);
        assert!(c.summary.contains(LEGACY_GRAPHICS_SETTING));
        assert!(
            !failure_card(FailKind::Protocol, FailPhase::Session, "", PREFER).system_client_first
        );
    }
}
