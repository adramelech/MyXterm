//! The order the app accepts helper events in. The helper relays a server's bytes and is untrusted, so the app
//! checks every event against what this connection asked for and what came before; anything out of order ends the
//! connection (the caller kills the helper and shows an error card).
//!
//! Rules (one connection, one [`Sequence`]):
//! - `Stage` only while connecting; `Authenticating` only after `NeedPassword { nla: true }`.
//! - `CertUntrusted` only during the TLS stage and only when the request carried no pin; `CertChanged` only during
//!   the TLS stage, only with a pin, and only naming exactly that pin. Either ends the connection.
//! - `NeedPassword` only during the TLS stage, once, on both paths; `nla: false` is refused when the session
//!   requires NLA.
//! - `Connected` only after `NeedPassword`, once, and its `nla` flag must equal the one `NeedPassword` carried.
//! - `DesktopSize`, `FrameEnd`, `ResizeUnavailable`, `MonitorsUnavailable` only while connected.
//! - `Sound` only while connected and only if this connection asked for sound; `Folders` likewise for shared folders.
//! - A server handover (`Stage(Redirecting)` then `Redirected`) only while connected, only after an NLA sign-in, at
//!   most [`MAX_HANDOVERS`] times; during it nothing but `Redirected`, `Failed` (redirection or engine phase) and
//!   `Closed`: no password request, no certificate card, no frames.
//! - With a gateway, and only then: `Stage(Gateway)`, one certificate card or `NeedGatewayPassword`, at most one
//!   `GatewayConsent`, then `GatewayLimits`; nothing of the computer's (`Stage(Tls)`) before that. The rules for the
//!   gateway's pin are the computer's.
//! - `Failed` / `Closed` at any time before the end; a failure's phase must fit the step (X.224 before TLS,
//!   CredSSP only on the NLA path after the password, graphics and session only once connected). Nothing after
//!   the end.

use crate::proto::{Event, FailPhase, NlaPolicy, Stage};

/// Server handovers followed per connection (GNOME's remote login hands over to the greeter, then to the session).
pub const MAX_HANDOVERS: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// Hello done, TCP / X.224 under way.
    Start,
    /// Connected to the gateway: its certificate decision is next.
    Gateway,
    /// The gateway's certificate is verified and the helper asked for its password.
    GatewayVerified,
    /// The gateway's message is shown.
    GatewayConsent,
    /// The gateway let the user in: its channel, then X.224 with the computer.
    GatewayOpen,
    /// `Stage(Tls)` seen: the certificate decision is next.
    Tls,
    /// `Stage(StandardSecurity)` seen: the profile explicitly selected legacy RDP security.
    StandardSecurity,
    /// The helper asked for the password (certificate verified), for CredSSP (`true`) or Client Info (`false`).
    Verified(bool),
    Connected(bool),
    /// Following a server redirection (after an NLA sign-in).
    Redirecting,
    Ended,
}

#[derive(Debug)]
pub struct Sequence {
    policy: NlaPolicy,
    pin: Option<[u8; 32]>,
    step: Step,
    handovers: u8,
    /// The connection asked for sound.
    sound: bool,
    /// The connection shares folders.
    folders: bool,
    /// The connection goes through a gateway, with this pin for it.
    gateway: Option<Option<[u8; 32]>>,
}

/// Why an event was refused (shown in the error card).
#[derive(Debug, PartialEq, Eq)]
pub struct OutOfOrder(pub &'static str);

impl std::fmt::Display for OutOfOrder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the RDP engine sent an unexpected message ({})", self.0)
    }
}

impl Sequence {
    /// For a connection that requested `policy` with `pin`.
    pub fn new(policy: NlaPolicy, pin: Option<[u8; 32]>) -> Sequence {
        Sequence {
            policy,
            pin,
            step: Step::Start,
            handovers: 0,
            sound: false,
            folders: false,
            gateway: None,
        }
    }

    /// The gateway this connection goes through.
    pub fn with_gateway(mut self, gateway: Option<&crate::proto::GatewayRequest>) -> Sequence {
        self.gateway = gateway.map(|g| g.pin);
        self
    }

    /// Whether this connection asked for the remote computer's sound.
    pub fn with_sound(mut self, sound: bool) -> Sequence {
        self.sound = sound;
        self
    }

    /// Whether this connection shares folders.
    pub fn with_folders(mut self, folders: bool) -> Sequence {
        self.folders = folders;
        self
    }

    pub fn is_ended(&self) -> bool {
        self.step == Step::Ended
    }

    /// Whether the connection signed in with NLA, once `NeedPassword` was accepted (cross-checked with `Connected`).
    pub fn nla(&self) -> Option<bool> {
        match self.step {
            Step::Verified(n) | Step::Connected(n) => Some(n),
            Step::Redirecting => Some(true),
            _ => None,
        }
    }

    /// How many server handovers this connection followed.
    pub fn handovers(&self) -> u8 {
        self.handovers
    }

    fn phase_fits(&self, phase: FailPhase) -> bool {
        use FailPhase::*;
        // Without a gateway X.224 follows the TCP connection; with one it can't.
        if (self.step, phase) == (Step::Start, X224) {
            return self.gateway.is_none();
        }
        matches!(
            (self.step, phase),
            (_, Engine)
                | (Step::Start, Connect)
                | (
                    Step::Gateway
                        | Step::GatewayVerified
                        | Step::GatewayConsent
                        | Step::GatewayOpen,
                    Gateway
                )
                | (Step::GatewayOpen, X224)
                | (Step::Tls, Tls)
                | (Step::StandardSecurity, Capabilities)
                | (Step::Verified(true), CredSsp | Capabilities)
                | (Step::Verified(false), Capabilities)
                | (Step::Connected(_), Gfx | Session | Capabilities)
                | (Step::Redirecting, Redirection)
        )
    }

    /// Checks `ev` and advances. An `Err` means the connection must end now.
    pub fn check(&mut self, ev: &Event) -> Result<(), OutOfOrder> {
        use Step::*;
        let next = match (self.step, ev) {
            (Ended, _) => return Err(OutOfOrder("message after the end")),
            (_, Event::Failed { phase, .. }) => {
                if !self.phase_fits(*phase) {
                    return Err(OutOfOrder("failure reported for a phase not under way"));
                }
                Ended
            }
            (_, Event::Closed { .. }) => Ended,
            (_, Event::HelloAck { .. }) => return Err(OutOfOrder("second hello")),
            (Connected(true), Event::Stage(Stage::Redirecting))
                if self.handovers < MAX_HANDOVERS =>
            {
                self.handovers += 1;
                Redirecting
            }
            (Redirecting, Event::Redirected { .. }) => Connected(true),
            (_, Event::Redirected { .. }) => {
                return Err(OutOfOrder("handover finished without one under way"));
            }
            (Start, Event::Stage(Stage::Tls))
                if self.gateway.is_none() && self.policy != NlaPolicy::Standard =>
            {
                Tls
            }
            (GatewayOpen, Event::Stage(Stage::Tls)) if self.policy != NlaPolicy::Standard => Tls,
            (Start, Event::Stage(Stage::StandardSecurity))
                if self.gateway.is_none() && self.policy == NlaPolicy::Standard =>
            {
                StandardSecurity
            }
            (GatewayOpen, Event::Stage(Stage::StandardSecurity))
                if self.policy == NlaPolicy::Standard =>
            {
                StandardSecurity
            }
            (Start, Event::Stage(Stage::Gateway)) if self.gateway.is_some() => Gateway,
            (Start, Event::Stage(Stage::Connecting)) => Start,
            (Verified(true), Event::Stage(Stage::Authenticating)) => self.step,
            (Verified(_), Event::Stage(Stage::Negotiating)) => self.step,
            (_, Event::Stage(_)) => return Err(OutOfOrder("connection stage out of order")),
            (Gateway, Event::GatewayCertUntrusted(_)) if self.gateway == Some(None) => Ended,
            (Gateway, Event::GatewayCertChanged { pinned, .. })
                if self.gateway == Some(Some(*pinned)) =>
            {
                Ended
            }
            (Gateway, Event::NeedGatewayPassword { .. }) => GatewayVerified,
            (GatewayVerified, Event::GatewayConsent { .. }) => GatewayConsent,
            (GatewayVerified | GatewayConsent, Event::GatewayLimits(_)) => GatewayOpen,
            (
                _,
                Event::GatewayCertUntrusted(_)
                | Event::GatewayCertChanged { .. }
                | Event::NeedGatewayPassword { .. }
                | Event::GatewayConsent { .. }
                | Event::GatewayLimits(_),
            ) => {
                return Err(OutOfOrder("a gateway's message out of order"));
            }
            (Tls, Event::CertUntrusted(_)) if self.pin.is_none() => Ended,
            (_, Event::CertUntrusted(_)) => {
                return Err(OutOfOrder("certificate card outside the TLS check"));
            }
            (Tls, Event::CertChanged { pinned, .. }) if self.pin == Some(*pinned) => Ended,
            (_, Event::CertChanged { .. }) => {
                return Err(OutOfOrder(
                    "changed-certificate report that doesn't match the pin",
                ));
            }
            (Tls, Event::NeedPassword { nla: false, .. }) if self.policy == NlaPolicy::Require => {
                return Err(OutOfOrder(
                    "a sign-in without NLA on a session that requires NLA",
                ));
            }
            (Tls, Event::NeedPassword { nla, .. }) => Verified(*nla),
            (StandardSecurity, Event::NeedPassword { nla: false, .. })
                if self.policy == NlaPolicy::Standard =>
            {
                Verified(false)
            }
            (_, Event::NeedPassword { .. }) => {
                return Err(OutOfOrder("password request out of order"));
            }
            (Verified(asked), Event::Connected { nla, .. }) if asked == *nla => Connected(asked),
            (_, Event::Connected { .. }) => {
                return Err(OutOfOrder(
                    "connected out of order or with the wrong security",
                ));
            }
            (
                Connected(_),
                Event::DesktopSize { .. }
                | Event::FrameEnd
                | Event::ResizeUnavailable
                | Event::MonitorsUnavailable
                | Event::Pointer(_),
            ) => self.step,
            (
                _,
                Event::DesktopSize { .. }
                | Event::FrameEnd
                | Event::ResizeUnavailable
                | Event::MonitorsUnavailable
                | Event::Pointer(_),
            ) => {
                return Err(OutOfOrder("desktop update before connecting"));
            }
            // Only something to show, about whichever connection just got its TLS.
            (_, Event::OldCipher) => self.step,
            (Connected(_), Event::Sound(_)) if self.sound => self.step,
            (_, Event::Sound(_)) => {
                return Err(OutOfOrder("sound that wasn't asked for or out of order"));
            }
            (Connected(_), Event::Folders(_)) if self.folders => self.step,
            (_, Event::Folders(_)) => {
                return Err(OutOfOrder(
                    "shared folders that weren't asked for or out of order",
                ));
            }
            // Clipboard traffic only exists in a connected session: a server can't push text into the local
            // clipboard during sign-in or a handover.
            (
                Connected(_),
                Event::ClipboardReady
                | Event::RemoteText(_)
                | Event::RemoteTextTooLarge
                | Event::NeedText { .. }
                | Event::RemoteFiles { .. }
                | Event::RemoteFilesRefused { .. }
                | Event::RemoteChunk { .. }
                | Event::ChunkFailed
                | Event::NeedChunk { .. }
                | Event::ServeRefused { .. },
            ) => self.step,
            (
                _,
                Event::ClipboardReady
                | Event::RemoteText(_)
                | Event::RemoteTextTooLarge
                | Event::NeedText { .. }
                | Event::RemoteFiles { .. }
                | Event::RemoteFilesRefused { .. }
                | Event::RemoteChunk { .. }
                | Event::ChunkFailed
                | Event::NeedChunk { .. }
                | Event::ServeRefused { .. },
            ) => {
                return Err(OutOfOrder("clipboard before connecting"));
            }
            (_, Event::Rect { .. }) => return Err(OutOfOrder("rect as an event")),
        };
        self.step = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FailKind;
    use myxterm_tlstrust::CertInfo;

    fn cert() -> Box<CertInfo> {
        Box::new(CertInfo {
            subject: String::new(),
            issuer: String::new(),
            sans: vec![],
            not_before: None,
            not_after: None,
            sha256: [7; 32],
            error: String::new(),
        })
    }

    fn run(seq: &mut Sequence, evs: &[Event]) -> Result<(), OutOfOrder> {
        for e in evs {
            seq.check(e)?;
        }
        Ok(())
    }

    fn connected(nla: bool) -> Event {
        Event::Connected {
            width: 800,
            height: 600,
            nla,
        }
    }

    fn failed(phase: FailPhase) -> Event {
        Event::Failed {
            kind: FailKind::Protocol,
            phase,
            message: String::new(),
        }
    }

    const REQUIRE: NlaPolicy = NlaPolicy::Require;
    const PREFER: NlaPolicy = NlaPolicy::Prefer;

    #[test]
    fn the_normal_sequences_pass() {
        for policy in [REQUIRE, PREFER] {
            let mut s = Sequence::new(policy, Some([1; 32]));
            run(
                &mut s,
                &[
                    Event::Stage(Stage::Connecting),
                    Event::Stage(Stage::Tls),
                    Event::OldCipher,
                    Event::NeedPassword {
                        nonce: 1,
                        nla: true,
                    },
                    Event::Stage(Stage::Authenticating),
                    connected(true),
                    Event::FrameEnd,
                    Event::DesktopSize {
                        width: 1024,
                        height: 768,
                    },
                    Event::Closed {
                        reason: String::new(),
                    },
                ],
            )
            .unwrap();
            assert!(s.is_ended());
        }
        // TLS without NLA, on a session that allows it: the password request comes on this path too.
        let mut s = Sequence::new(PREFER, None);
        run(
            &mut s,
            &[
                Event::Stage(Stage::Connecting),
                Event::Stage(Stage::Tls),
                Event::NeedPassword {
                    nonce: 1,
                    nla: false,
                },
                Event::Stage(Stage::Negotiating),
                connected(false),
            ],
        )
        .unwrap();
        assert_eq!(s.nla(), Some(false));
        // First use: the card ends the connection.
        let mut s = Sequence::new(REQUIRE, None);
        run(
            &mut s,
            &[Event::Stage(Stage::Tls), Event::CertUntrusted(cert())],
        )
        .unwrap();
        assert!(s.is_ended());

        let mut failed_sequence = Sequence::new(NlaPolicy::Standard, None);
        failed_sequence
            .check(&Event::Stage(Stage::StandardSecurity))
            .unwrap();
        failed_sequence
            .check(&failed(FailPhase::Capabilities))
            .unwrap();
    }

    #[test]
    fn a_certificate_card_mid_session_is_refused() {
        let mut s = Sequence::new(REQUIRE, Some([1; 32]));
        run(
            &mut s,
            &[
                Event::Stage(Stage::Tls),
                Event::NeedPassword {
                    nonce: 1,
                    nla: true,
                },
                connected(true),
            ],
        )
        .unwrap();
        assert!(s.check(&Event::CertUntrusted(cert())).is_err());
        // A pinned connection never gets a first-use card, even during TLS.
        let mut s = Sequence::new(REQUIRE, Some([1; 32]));
        s.check(&Event::Stage(Stage::Tls)).unwrap();
        assert!(s.check(&Event::CertUntrusted(cert())).is_err());
    }

    #[test]
    fn a_changed_report_must_name_the_pin_we_sent() {
        let mut s = Sequence::new(REQUIRE, Some([1; 32]));
        s.check(&Event::Stage(Stage::Tls)).unwrap();
        assert!(
            s.check(&Event::CertChanged {
                pinned: [2; 32],
                presented: cert()
            })
            .is_err()
        );
        let mut s = Sequence::new(REQUIRE, None);
        s.check(&Event::Stage(Stage::Tls)).unwrap();
        assert!(
            s.check(&Event::CertChanged {
                pinned: [1; 32],
                presented: cert()
            })
            .is_err()
        );
    }

    #[test]
    fn password_requests_and_security_are_checked() {
        // Before the TLS stage.
        let mut s = Sequence::new(REQUIRE, None);
        assert!(
            s.check(&Event::NeedPassword {
                nonce: 1,
                nla: true
            })
            .is_err()
        );
        // TLS without NLA on a session that requires NLA.
        let mut s = Sequence::new(REQUIRE, None);
        s.check(&Event::Stage(Stage::Tls)).unwrap();
        assert!(
            s.check(&Event::NeedPassword {
                nonce: 1,
                nla: false
            })
            .is_err()
        );
        // Twice.
        let mut s = Sequence::new(PREFER, None);
        s.check(&Event::Stage(Stage::Tls)).unwrap();
        s.check(&Event::NeedPassword {
            nonce: 1,
            nla: true,
        })
        .unwrap();
        assert!(
            s.check(&Event::NeedPassword {
                nonce: 2,
                nla: true
            })
            .is_err()
        );
        // Connected with another security than the password request said (the strip would lie).
        for (asked, claimed) in [(false, true), (true, false)] {
            let mut s = Sequence::new(PREFER, None);
            s.check(&Event::Stage(Stage::Tls)).unwrap();
            s.check(&Event::NeedPassword {
                nonce: 1,
                nla: asked,
            })
            .unwrap();
            assert!(s.check(&connected(claimed)).is_err(), "{asked} {claimed}");
        }
        // Connected without ever asking for a password, on either path.
        for (policy, nla) in [(REQUIRE, true), (PREFER, false), (PREFER, true)] {
            let mut s = Sequence::new(policy, None);
            s.check(&Event::Stage(Stage::Tls)).unwrap();
            assert!(s.check(&connected(nla)).is_err());
        }
        // "Authenticating" (CredSSP) on the TLS path.
        let mut s = Sequence::new(PREFER, None);
        s.check(&Event::Stage(Stage::Tls)).unwrap();
        s.check(&Event::NeedPassword {
            nonce: 1,
            nla: false,
        })
        .unwrap();
        assert!(s.check(&Event::Stage(Stage::Authenticating)).is_err());
    }

    #[test]
    fn explicit_standard_security_sequence_passes_and_is_separate_from_tls() {
        let mut s = Sequence::new(NlaPolicy::Standard, None);
        run(
            &mut s,
            &[
                Event::Stage(Stage::Connecting),
                Event::Stage(Stage::StandardSecurity),
                Event::NeedPassword {
                    nonce: 1,
                    nla: false,
                },
                Event::Stage(Stage::Negotiating),
                connected(false),
                Event::FrameEnd,
            ],
        )
        .unwrap();
        assert_eq!(s.nla(), Some(false));
        assert!(!s.is_ended(), "a frame doesn't end the session");
        s.check(&Event::Closed {
            reason: String::new(),
        })
        .unwrap();
        assert!(s.is_ended());
    }

    #[test]
    fn failure_phases_must_fit_the_step() {
        // (events before, phase, accepted)
        let tls = || Event::Stage(Stage::Tls);
        let ask = |nla| Event::NeedPassword { nonce: 1, nla };
        let cases: Vec<(Vec<Event>, FailPhase, bool)> = vec![
            (vec![], FailPhase::Connect, true),
            (vec![], FailPhase::X224, true),
            (vec![], FailPhase::Tls, false),
            (vec![], FailPhase::CredSsp, false),
            (vec![], FailPhase::Gfx, false),
            (vec![], FailPhase::Engine, true),
            (vec![tls()], FailPhase::Tls, true),
            (vec![tls()], FailPhase::X224, false),
            (vec![tls()], FailPhase::CredSsp, false),
            (vec![tls(), ask(true)], FailPhase::CredSsp, true),
            (vec![tls(), ask(true)], FailPhase::Capabilities, true),
            (vec![tls(), ask(false)], FailPhase::CredSsp, false),
            (vec![tls(), ask(false)], FailPhase::Capabilities, true),
            (vec![tls(), ask(false)], FailPhase::Gfx, false),
            (
                vec![tls(), ask(false), connected(false)],
                FailPhase::Gfx,
                true,
            ),
            (
                vec![tls(), ask(true), connected(true)],
                FailPhase::Session,
                true,
            ),
            (
                vec![tls(), ask(true), connected(true)],
                FailPhase::X224,
                false,
            ),
            (
                vec![tls(), ask(true), connected(true)],
                FailPhase::Engine,
                true,
            ),
        ];
        for (before, phase, ok) in cases {
            let mut s = Sequence::new(PREFER, None);
            run(&mut s, &before).unwrap();
            assert_eq!(
                s.check(&failed(phase)).is_ok(),
                ok,
                "{phase:?} after {before:?}"
            );
        }
    }

    fn nla_connected() -> Sequence {
        let mut s = Sequence::new(PREFER, None);
        run(
            &mut s,
            &[
                Event::Stage(Stage::Tls),
                Event::NeedPassword {
                    nonce: 1,
                    nla: true,
                },
                connected(true),
            ],
        )
        .unwrap();
        s
    }

    #[test]
    fn a_handover_follows_an_nla_sign_in_at_most_twice() {
        let mut s = nla_connected();
        let redirected = Event::Redirected {
            width: 1024,
            height: 768,
        };
        for _ in 0..MAX_HANDOVERS {
            s.check(&Event::Stage(Stage::Redirecting)).unwrap();
            // Nothing secret or visual during it.
            let mut probe = nla_connected();
            probe.check(&Event::Stage(Stage::Redirecting)).unwrap();
            for bad in [
                Event::NeedPassword {
                    nonce: 2,
                    nla: true,
                },
                Event::CertUntrusted(cert()),
                Event::FrameEnd,
                Event::DesktopSize {
                    width: 1,
                    height: 1,
                },
                connected(true),
                failed(FailPhase::Session),
            ] {
                let mut p = nla_connected();
                p.check(&Event::Stage(Stage::Redirecting)).unwrap();
                assert!(p.check(&bad).is_err(), "{bad:?} during a handover");
            }
            s.check(&redirected).unwrap();
            s.check(&Event::FrameEnd).unwrap();
        }
        assert_eq!(s.handovers(), MAX_HANDOVERS);
        assert!(
            s.check(&Event::Stage(Stage::Redirecting)).is_err(),
            "a third handover"
        );
        // A redirection failure has its phase.
        let mut s = nla_connected();
        s.check(&Event::Stage(Stage::Redirecting)).unwrap();
        s.check(&failed(FailPhase::Redirection)).unwrap();
        // No handover after a sign-in without NLA, none before connecting, no stray Redirected.
        let mut s = Sequence::new(PREFER, None);
        run(
            &mut s,
            &[
                Event::Stage(Stage::Tls),
                Event::NeedPassword {
                    nonce: 1,
                    nla: false,
                },
                connected(false),
            ],
        )
        .unwrap();
        assert!(s.check(&Event::Stage(Stage::Redirecting)).is_err());
        let mut s = Sequence::new(PREFER, None);
        assert!(s.check(&Event::Stage(Stage::Redirecting)).is_err());
        let mut s = nla_connected();
        assert!(s.check(&redirected).is_err());
        let mut s = nla_connected();
        assert!(s.check(&failed(FailPhase::Redirection)).is_err());
    }

    #[test]
    fn pointer_shapes_only_in_a_connected_session() {
        let shape = Event::Pointer(crate::proto::PointerShape::ResizeLeftRight);
        assert!(Sequence::new(REQUIRE, None).check(&shape).is_err());
        let mut s = nla_connected();
        s.check(&shape).unwrap();
        s.check(&Event::Pointer(crate::proto::PointerShape::Hidden))
            .unwrap();
    }

    #[test]
    fn sound_only_when_asked_for_and_connected() {
        use crate::proto::SoundState;
        let sound = Event::Sound(SoundState::Ready);
        assert!(nla_connected().check(&sound).is_err(), "not asked for");
        assert!(
            Sequence::new(REQUIRE, None)
                .with_sound(true)
                .check(&sound)
                .is_err()
        );
        let mut s = nla_connected().with_sound(true);
        s.check(&sound).unwrap();
        s.check(&Event::Sound(SoundState::NoDevice)).unwrap();
        s.check(&Event::Stage(Stage::Redirecting)).unwrap();
        assert!(s.check(&sound).is_err(), "not during a handover");
    }

    /// PROTO-107: a session that shares nothing never hears of folders, and none are spoken of before a desktop.
    #[test]
    fn folders_only_when_shared_and_connected() {
        use crate::proto::FolderState;
        let ev = Event::Folders(FolderState::Shared);
        assert!(nla_connected().check(&ev).is_err(), "nothing shared");
        assert!(
            Sequence::new(REQUIRE, None)
                .with_folders(true)
                .check(&ev)
                .is_err()
        );
        let mut s = nla_connected().with_folders(true);
        s.check(&ev).unwrap();
        s.check(&Event::Stage(Stage::Redirecting)).unwrap();
        assert!(s.check(&ev).is_err(), "not during a handover");
    }

    #[test]
    fn clipboard_only_in_a_connected_session() {
        let mut s = Sequence::new(REQUIRE, None);
        assert!(s.check(&Event::RemoteText("x".into())).is_err());
        let mut s = Sequence::new(REQUIRE, None);
        assert!(s.check(&Event::ClipboardReady).is_err());
        let mut s = nla_connected();
        s.check(&Event::ClipboardReady).unwrap();
        s.check(&Event::RemoteText("x".into())).unwrap();
        s.check(&Event::RemoteTextTooLarge).unwrap();
        s.check(&Event::NeedText { id: 1 }).unwrap();
        let mut s = Sequence::new(REQUIRE, None);
        assert!(s.check(&Event::NeedText { id: 1 }).is_err());
    }

    #[test]
    fn nothing_after_the_end_and_no_frames_before_connecting() {
        let mut s = Sequence::new(REQUIRE, None);
        assert!(s.check(&Event::FrameEnd).is_err());
        let mut s = Sequence::new(REQUIRE, None);
        s.check(&failed(FailPhase::Connect)).unwrap();
        assert!(s.check(&Event::Stage(Stage::Tls)).is_err());
        assert!(
            s.check(&Event::Closed {
                reason: String::new()
            })
            .is_err()
        );
    }

    fn gateway(pin: Option<[u8; 32]>) -> crate::proto::GatewayRequest {
        crate::proto::GatewayRequest {
            host: String::new(),
            port: 443,
            target_port: 3389,
            pin,
            username: String::new(),
            domain: String::new(),
        }
    }

    const ASK_GATEWAY: Event = Event::NeedGatewayPassword { nonce: 1 };
    const LIMITS: Event = Event::GatewayLimits(crate::proto::GatewayLimits {
        no_clipboard: false,
        no_folders: false,
        idle_minutes: 0,
    });

    fn consent() -> Event {
        Event::GatewayConsent {
            nonce: 2,
            text: "x".into(),
        }
    }

    /// PROTO-106: a gateway's steps come first, whole and in order, and only in a connection that has a gateway.
    #[test]
    fn a_gateways_steps_come_before_the_computers() {
        let new = |pin| Sequence::new(REQUIRE, None).with_gateway(Some(&gateway(pin)));
        let ask = Event::NeedPassword {
            nonce: 3,
            nla: true,
        };
        for with_consent in [false, true] {
            let mut s = new(None);
            let mut evs = vec![
                Event::Stage(Stage::Connecting),
                Event::Stage(Stage::Gateway),
                ASK_GATEWAY,
            ];
            if with_consent {
                evs.push(consent());
            }
            evs.extend([
                LIMITS,
                Event::Stage(Stage::Tls),
                Event::NeedPassword {
                    nonce: 3,
                    nla: true,
                },
                connected(true),
            ]);
            run(&mut s, &evs).unwrap();
        }
        let at = |evs: &[Event]| {
            let mut s = new(None);
            run(&mut s, evs).unwrap();
            s
        };
        let start = Event::Stage(Stage::Gateway);
        // The computer's part can't begin before the gateway let the user in.
        assert!(at(&[]).check(&Event::Stage(Stage::Tls)).is_err());
        assert!(at(&[]).check(&ASK_GATEWAY).is_err());
        assert!(at(&[]).check(&failed(FailPhase::X224)).is_err());
        let started = std::slice::from_ref(&start);
        for e in [&ask, &LIMITS, &consent(), &Event::Stage(Stage::Tls)] {
            assert!(at(started).check(e).is_err(), "{e:?}");
        }
        assert!(at(started).check(&failed(FailPhase::Gateway)).is_ok());
        assert!(at(started).check(&failed(FailPhase::CredSsp)).is_err());
        let mut s = at(&[start, ASK_GATEWAY]);
        assert!(s.check(&ASK_GATEWAY).is_err(), "asked once");
        assert!(s.check(&Event::GatewayCertUntrusted(cert())).is_err());
        s.check(&consent()).unwrap();
        assert!(s.check(&consent()).is_err(), "one message");
        s.check(&LIMITS).unwrap();
        assert!(s.check(&LIMITS).is_err());
        assert!(s.check(&ASK_GATEWAY).is_err());

        // Without a gateway nothing of it is accepted.
        for e in [
            Event::Stage(Stage::Gateway),
            ASK_GATEWAY,
            LIMITS,
            consent(),
            Event::GatewayCertUntrusted(cert()),
            failed(FailPhase::Gateway),
        ] {
            assert!(Sequence::new(REQUIRE, None).check(&e).is_err(), "{e:?}");
        }
    }

    /// The gateway's pin and the computer's never answer for each other.
    #[test]
    fn a_gateways_certificate_card_matches_the_gateways_pin() {
        let changed = |pinned| Event::GatewayCertChanged {
            pinned,
            presented: cert(),
        };
        let at = |pin| {
            let mut s = Sequence::new(REQUIRE, Some([1; 32])).with_gateway(Some(&gateway(pin)));
            s.check(&Event::Stage(Stage::Gateway)).unwrap();
            s
        };
        let first = Event::GatewayCertUntrusted(cert());
        assert!(at(None).check(&first).is_ok());
        assert!(at(None).check(&changed([1; 32])).is_err());
        assert!(at(Some([2; 32])).check(&first).is_err());
        assert!(at(Some([2; 32])).check(&changed([1; 32])).is_err());
        let mut s = at(Some([2; 32]));
        s.check(&changed([2; 32])).unwrap();
        assert!(s.is_ended());
    }
}
