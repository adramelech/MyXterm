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
//! - `DesktopSize`, `FrameEnd`, `ResizeUnavailable` only while connected.
//! - `Sound` only while connected and only if this connection asked for sound; `Folders` likewise for shared folders.
//! - A server handover (`Stage(Redirecting)` then `Redirected`) only while connected, only after an NLA sign-in, at
//!   most [`MAX_HANDOVERS`] times; during it nothing but `Redirected`, `Failed` (redirection or engine phase) and
//!   `Closed`: no password request, no certificate card, no frames.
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
    /// `Stage(Tls)` seen: the certificate decision is next.
    Tls,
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
        }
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
        matches!(
            (self.step, phase),
            (_, Engine)
                | (Step::Start, Connect | X224)
                | (Step::Tls, Tls)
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
            (Start, Event::Stage(Stage::Tls)) => Tls,
            (Start, Event::Stage(Stage::Connecting)) => Start,
            (Verified(true), Event::Stage(Stage::Authenticating)) => self.step,
            (Verified(_), Event::Stage(Stage::Negotiating)) => self.step,
            (_, Event::Stage(_)) => return Err(OutOfOrder("connection stage out of order")),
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
                | Event::Pointer(_),
            ) => self.step,
            (
                _,
                Event::DesktopSize { .. }
                | Event::FrameEnd
                | Event::ResizeUnavailable
                | Event::Pointer(_),
            ) => {
                return Err(OutOfOrder("desktop update before connecting"));
            }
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
}
