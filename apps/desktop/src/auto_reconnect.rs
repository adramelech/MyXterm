//! Automatic reconnect in the app (issue #327): the pane's automatic state, what a try's end means, the eligibility
//! facts, the session fingerprint and the words the reconnect bar shows. The decisions themselves (who may, when the
//! next try is, when to stop) are in `myxterm-auto-reconnect`; the workspace keeps its one scheduler and one timer
//! (`workspace_auto.rs`).
//!
//! Rules (Fable review 2026-12-19, M1–M13): off by default; only a lost link of a saved, non-PROD, non-LEGACY
//! built-in-engine session with no startup command that signed in before; keys and the agent only (no card, no
//! stored secret); after it comes back, input is held until the user acknowledges in that pane, and the pane stays
//! out of multi-input until then. The bar shows a fixed time, never a ticking countdown.

use myxterm_auto_reconnect::{Attempt, End, Facts, NotAuto, Stop};
use myxterm_l10n::tr;
use myxterm_sessions::Entry;
use myxterm_ssh::{ErrorKind, PromptKindTag};
use myxterm_sshterm::Failure;
use myxterm_terminal::end::EndKind;

/// Where a pane is in automatic reconnect.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Auto {
    /// Not in automatic mode.
    #[default]
    Off,
    /// The next try starts at this wall-clock time (`HH:MM:SS`).
    Waiting { token: u64, at: String },
    /// A try is running with nobody at the pane.
    Trying { token: u64 },
    /// It came back by itself at `at` (`HH:MM`): input is dropped until the user acknowledges in this pane (M1).
    Held { at: String },
    /// Automatic mode stopped; the bar says why. R works as always.
    Stopped(String),
    /// The pane is not reconnected automatically; the bar says why in a few words (M10).
    Ineligible(String),
}

impl Auto {
    /// A token the workspace's scheduler still knows: waiting for, or in, a try.
    pub fn token(&self) -> Option<u64> {
        match self {
            Auto::Waiting { token, .. } | Auto::Trying { token } => Some(*token),
            _ => None,
        }
    }

    /// Input is dropped: a try is starting or running, or the pane came back and waits for the user (M1).
    pub fn holds_input(&self) -> bool {
        matches!(self, Auto::Trying { .. } | Auto::Held { .. })
    }
}

/// The engine's end, as the schedule counts it (Fable M8).
pub fn end_of(kind: Option<EndKind>) -> End {
    match kind {
        Some(EndKind::Exited) => End::Exited,
        Some(EndKind::ClosedByPeer) => End::ClosedByPeer,
        Some(EndKind::Lost) => End::Lost,
        Some(EndKind::ByUser) => End::ByUser,
        Some(EndKind::Failed) => End::Failed,
        Some(EndKind::Unknown) | None => End::Unknown,
    }
}

/// How an unattended try ended that never came up: from what the sign-in pane recorded, then from the session's
/// end. Anything not known to be "never reached the server" is not retried as unreachable.
pub fn attempt_of(
    needs_user: Option<PromptKindTag>,
    failure: Option<&Failure>,
    end: Option<EndKind>,
) -> Attempt {
    if let Some(tag) = needs_user {
        return match tag {
            PromptKindTag::HostKey => Attempt::HostKey,
            _ => Attempt::NeedsUser,
        };
    }
    match failure {
        Some(Failure::HostKey { .. }) => Attempt::HostKey,
        // Fable code review 4: only a try that never reached a server is tried again; a timeout in key exchange or
        // sign-in, a refused jump channel and a proxy error stop.
        Some(Failure::Other {
            unreachable: true, ..
        }) => Attempt::Unreachable,
        Some(Failure::Other {
            agent_waiting: true,
            ..
        }) => Attempt::AgentWaiting,
        Some(Failure::Other { kind, .. }) => match kind {
            ErrorKind::Network => Attempt::ServerEnded,
            ErrorKind::Auth => Attempt::AuthFailed,
            ErrorKind::HostKey => Attempt::HostKey,
            ErrorKind::Cancelled => Attempt::NeedsUser,
            ErrorKind::Config => Attempt::Refused,
            ErrorKind::Protocol | ErrorKind::Channel => Attempt::ServerEnded,
        },
        None => match end {
            // The shell opened and the link went again before the pane saw it: the network is still bad.
            Some(EndKind::Lost) => Attempt::Unreachable,
            _ => Attempt::ServerEnded,
        },
    }
}

/// What the app knows about the pane's saved session, for [`Facts`].
pub struct SessionFacts<'a> {
    pub entry: Option<&'a Entry>,
    /// The saved session or the pane's bound flag says PROD.
    pub prod: bool,
    /// The jump hosts' own saved sessions.
    pub jumps: &'a [Entry],
    /// The pane's identity is the built-in SSH engine.
    pub builtin_engine: bool,
    /// The pane is in a container (PROTO-104): never opened again by itself, it may be another one by then.
    pub container: bool,
    pub was_up: bool,
}

/// The facts, read fresh (at the drop, and again when the timer fires: Fable M11).
pub fn facts(setting_on: bool, locked_off: bool, s: &SessionFacts) -> Facts {
    let e = s.entry;
    Facts {
        setting_on,
        locked_off,
        session_never: e.is_some_and(|e| e.ssh.no_auto_reconnect),
        saved: e.is_some(),
        prod: s.prod,
        remote_command: s.container
            || e.is_some_and(|e| {
                e.ssh
                    .remote_command
                    .as_deref()
                    .is_some_and(|c| !c.trim().is_empty())
            }),
        legacy: e.is_some_and(|e| !e.ssh.legacy.is_off()),
        knocks: (e.into_iter().chain(s.jumps))
            .any(|e| crate::workspace::knock_first::used(e).is_some()),
        proxy_command: e.is_some_and(|e| !e.ssh.proxy_command.is_empty())
            || s.jumps.iter().any(|j| !j.ssh.proxy_command.is_empty()),
        builtin_engine: s.builtin_engine,
        // Any stored secret on the way, the proxy's and the jump hosts' included (Fable M5): the first step signs in
        // with keys and the agent only.
        stored_password: e.is_some_and(|e| {
            e.credential.is_some() || e.ssh.proxy.as_ref().is_some_and(|p| p.credential.is_some())
        }) || s.jumps.iter().any(|j| j.credential.is_some()),
        passwords_allowed: false,
        was_up: s.was_up,
    }
}

/// A fingerprint of everything a reconnect takes from the saved session and its jump hosts' sessions (Fable M11): a
/// change while the pane waits stops automatic mode. Conservative: any edit counts, a rename included.
pub fn revision(entry: Option<&Entry>, jumps: &[Entry]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    format!("{entry:?}").hash(&mut h);
    for j in jumps {
        format!("{j:?}").hash(&mut h);
    }
    h.finish()
}

/// The destination as the budget counts it: the first hop the app connects to, and the target behind it.
pub fn destination(user: Option<&str>, host: &str, port: u16, jump: Option<&str>) -> String {
    let user = user.unwrap_or("");
    match jump.map(str::trim).filter(|j| !j.is_empty()) {
        Some(j) => format!("{user}@{host}:{port} via {j}"),
        None => format!("{user}@{host}:{port}"),
    }
}

/// The first host the app connects to: the first jump host, or the destination itself (Fable code review 8). Tries
/// through one bastion share its budget, so thirty targets behind a bastion that refuses the key are one failure.
pub fn first_hop(user: Option<&str>, host: &str, port: u16, jump: Option<&str>) -> String {
    match jump
        .and_then(|j| j.split(',').map(str::trim).find(|h| !h.is_empty()))
        .map(str::to_ascii_lowercase)
    {
        Some(h) => format!("hop {h}"),
        None => destination(user, host, port, None),
    }
}

/// Why the pane is not reconnected automatically, in a few words for the bar. `None` for "the setting is off": the
/// bar then says nothing new, as before this feature.
pub fn not_auto_text(n: NotAuto) -> Option<String> {
    Some(
        match n {
            NotAuto::Off => return None,
            NotAuto::Locked => tr!(
                ctx = "reconnect bar",
                "Not automatic: turned off by policy."
            ),
            NotAuto::SessionNever => {
                tr!(
                    ctx = "reconnect bar",
                    "Not automatic: this session is set to never."
                )
            }
            NotAuto::Prod => tr!(ctx = "reconnect bar", "Not automatic: PROD."),
            NotAuto::Unsaved => tr!(ctx = "reconnect bar", "Not automatic: not a saved session."),
            NotAuto::StartupCommand => tr!(
                ctx = "reconnect bar",
                "Not automatic: this session runs a command on connect."
            ),
            NotAuto::Legacy => {
                tr!(
                    ctx = "reconnect bar",
                    "Not automatic: older algorithms are on."
                )
            }
            NotAuto::ProxyCommand => tr!(
                ctx = "reconnect bar",
                "Not automatic: it connects through a proxy command."
            ),
            NotAuto::Engine => tr!(
                ctx = "reconnect bar",
                "Not automatic: only the built-in SSH engine reconnects by itself."
            ),
            NotAuto::Password => tr!(
                ctx = "reconnect bar",
                "Not automatic: it signs in with a stored password."
            ),
            NotAuto::NeverUp => {
                tr!(
                    ctx = "reconnect bar",
                    "Not automatic: it never signed in here."
                )
            }
        }
        .to_string(),
    )
}

/// Why automatic mode stopped, for the bar. Every case ends with R, which works as always.
pub fn stop_text(s: Stop) -> String {
    match s {
        Stop::Slept => tr!(
            ctx = "reconnect bar",
            "Automatic reconnect stopped: the computer slept. Press R."
        )
        .to_string(),
        Stop::KnockedEnough => tr!(
            ctx = "reconnect bar",
            "Automatic reconnect stopped: more knocking on ports would look like a port scan. Press R."
        )
        .into(),
        Stop::GaveUp => tr!(
            ctx = "reconnect bar",
            "Automatic reconnect stopped: not reachable for 10 minutes. Press R."
        )
        .to_string(),
        Stop::Budget => tr!(
            ctx = "reconnect bar",
            "Automatic reconnect stopped: 3 automatic sign-ins to this server in 10 minutes. Press R."
        )
        .to_string(),
        Stop::TookTooLong => tr!(
            ctx = "reconnect bar",
            "Automatic reconnect stopped: the try took too long. Press R."
        )
        .to_string(),
        Stop::AgentWaiting => attempt_stop_text(Attempt::AgentWaiting),
        Stop::HourlyCap => tr!(
            ctx = "reconnect bar",
            "Automatic reconnect stopped: it came back 10 times this hour. Press R."
        )
        .to_string(),
        Stop::SignIn(a) | Stop::Sibling(a) => attempt_stop_text(a),
        Stop::Edited => tr!(
            ctx = "reconnect bar",
            "Automatic reconnect stopped: the session was edited. Press R."
        )
        .to_string(),
        Stop::Not(n) => not_auto_text(n).unwrap_or_else(|| {
            tr!(
                ctx = "reconnect bar",
                "Automatic reconnect stopped: it was turned off. Press R."
            )
            .to_string()
        }),
    }
}

fn attempt_stop_text(a: Attempt) -> String {
    match a {
        Attempt::HostKey => tr!(
            ctx = "reconnect bar",
            "Automatic reconnect stopped: the host key needs you. Press R."
        ),
        Attempt::NeedsUser => tr!(
            ctx = "reconnect bar",
            "Automatic reconnect stopped: sign-in needs you. Press R."
        ),
        Attempt::AgentWaiting => tr!(
            ctx = "reconnect bar",
            "Automatic reconnect stopped: the SSH agent asks for a confirmation, so no tab reconnects by itself until you sign in. Press R."
        ),
        Attempt::AuthFailed => tr!(
            ctx = "reconnect bar",
            "Automatic reconnect stopped: sign-in was refused. Press R."
        ),
        Attempt::Refused => tr!(
            ctx = "reconnect bar",
            "Automatic reconnect stopped: it can't sign in by itself. Press R."
        ),
        Attempt::ServerEnded | Attempt::Unreachable | Attempt::Up => tr!(
            ctx = "reconnect bar",
            "Automatic reconnect stopped: the server ended the connection. Press R."
        ),
    }
    .to_string()
}

/// The bar while the next try waits: a fixed time, never a ticking number (Fable M13: no per-second speech, no
/// re-wrapping, nothing to wake the app between tries).
pub fn waiting_text(at: &str) -> String {
    tr!(
        ctx = "reconnect bar",
        "Reconnecting automatically at {at}. Esc or Stop cancels.",
        at = at
    )
}

/// The notice after it came back by itself (M1, S5). It stays until the user acknowledges in this pane.
pub fn held_text(at: &str) -> String {
    tr!(
        "Reconnected automatically at {at}. New shell: the directory, sudo and nested ssh are gone. Press Enter to type here.",
        at = at
    )
}

/// The wall-clock time `wait` from now, `HH:MM:SS` (local time).
pub fn clock_in(wait: std::time::Duration) -> String {
    let now = jiff::ZonedDateTime::now();
    let at = jiff::SignedDuration::try_from(wait)
        .ok()
        .and_then(|d| now.checked_add(d).ok())
        .unwrap_or(now);
    at.strftime("%H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_sessions::Kind;

    fn entry() -> Entry {
        Entry {
            id: "s1".into(),
            name: "web".into(),
            host: "web1.lab".into(),
            user: Some("ops".into()),
            kind: Kind::Ssh,
            ..Entry::default()
        }
    }

    fn up(e: &Entry) -> Facts {
        facts(
            true,
            false,
            &SessionFacts {
                entry: Some(e),
                prod: false,
                jumps: &[],
                builtin_engine: true,
                container: false,
                was_up: true,
            },
        )
    }

    /// Fable M3, M5, M10, S2: what keeps a session out, read from the saved entry.
    #[test]
    fn the_saved_session_decides_who_may_reconnect_by_itself() {
        use myxterm_auto_reconnect::eligible;
        let e = entry();
        assert_eq!(eligible(&up(&e)), Ok(()));

        let mut cmd = entry();
        cmd.ssh.remote_command = Some("sudo -i".into());
        assert_eq!(eligible(&up(&cmd)), Err(NotAuto::StartupCommand));
        cmd.ssh.remote_command = Some("  ".into());
        assert_eq!(eligible(&up(&cmd)), Ok(()), "a blank command is none");

        let mut never = entry();
        never.ssh.no_auto_reconnect = true;
        assert_eq!(eligible(&up(&never)), Err(NotAuto::SessionNever));

        let mut legacy = entry();
        legacy.ssh.legacy.sha1_kex = true;
        assert_eq!(eligible(&up(&legacy)), Err(NotAuto::Legacy));

        // Fable code review 5: a proxy command never runs with nobody there.
        let mut proxy = entry();
        proxy.ssh.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
        assert_eq!(eligible(&up(&proxy)), Err(NotAuto::ProxyCommand));

        let mut pw = entry();
        pw.credential = Some("cred-1".into());
        assert_eq!(eligible(&up(&pw)), Err(NotAuto::Password));

        let mut jump_pw = entry();
        jump_pw.id = "jump".into();
        jump_pw.credential = Some("cred-2".into());
        let jumps = [jump_pw];
        let f = facts(
            true,
            false,
            &SessionFacts {
                entry: Some(&e),
                prod: false,
                jumps: &jumps,
                builtin_engine: true,
                container: false,
                was_up: true,
            },
        );
        assert_eq!(
            eligible(&f),
            Err(NotAuto::Password),
            "a jump host's stored password"
        );

        let unsaved = facts(
            true,
            false,
            &SessionFacts {
                entry: None,
                prod: false,
                jumps: &[],
                builtin_engine: true,
                container: false,
                was_up: true,
            },
        );
        assert_eq!(eligible(&unsaved), Err(NotAuto::Unsaved));
    }

    /// Fable M8: only local evidence of a lost link is "lost"; a try is unreachable only when it never got there.
    #[test]
    fn ends_and_tries_are_classified_conservatively() {
        assert_eq!(end_of(Some(EndKind::Lost)), End::Lost);
        assert_eq!(end_of(None), End::Unknown);
        assert!(!end_of(Some(EndKind::ClosedByPeer)).may_retry());

        let other = |kind| Failure::Other {
            message: String::new(),
            kind,
            unreachable: false,
            agent_waiting: false,
        };
        let unreachable = Failure::Other {
            message: String::new(),
            kind: ErrorKind::Network,
            unreachable: true,
            agent_waiting: false,
        };
        assert_eq!(
            attempt_of(None, Some(&unreachable), None),
            Attempt::Unreachable
        );
        // Fable recheck R2: the agent held the signature: its own result, which stops every pane.
        let agent = Failure::Other {
            message: String::new(),
            kind: ErrorKind::Cancelled,
            unreachable: false,
            agent_waiting: true,
        };
        assert_eq!(attempt_of(None, Some(&agent), None), Attempt::AgentWaiting);
        assert!(stop_text(Stop::AgentWaiting).contains("SSH agent"));
        // A sign-in timeout, a refused jump channel, a proxy error: something answered, so it stops.
        assert_eq!(
            attempt_of(None, Some(&other(ErrorKind::Network)), None),
            Attempt::ServerEnded
        );
        assert_eq!(
            attempt_of(None, Some(&other(ErrorKind::Auth)), None),
            Attempt::AuthFailed
        );
        assert_eq!(
            attempt_of(
                Some(PromptKindTag::HostKey),
                Some(&other(ErrorKind::Cancelled)),
                None
            ),
            Attempt::HostKey
        );
        assert_eq!(
            attempt_of(Some(PromptKindTag::Password), None, None),
            Attempt::NeedsUser
        );
        assert_eq!(
            attempt_of(None, Some(&other(ErrorKind::Protocol)), None),
            Attempt::ServerEnded
        );
        assert_eq!(
            attempt_of(None, None, Some(EndKind::Unknown)),
            Attempt::ServerEnded
        );
    }

    /// Fable M11: an edit of the session or of a jump host's session changes the fingerprint.
    #[test]
    fn an_edit_changes_the_revision() {
        let e = entry();
        let r = revision(Some(&e), &[]);
        assert_eq!(r, revision(Some(&e), &[]));
        let mut fwd = entry();
        fwd.ssh.agent_forwarding = true;
        assert_ne!(r, revision(Some(&fwd), &[]));
        assert_ne!(r, revision(Some(&e), std::slice::from_ref(&entry())));
    }

    #[test]
    fn the_destination_names_the_first_hop() {
        assert_eq!(destination(Some("ops"), "web1", 22, None), "ops@web1:22");
        assert_eq!(
            destination(Some("ops"), "web1", 22, Some("bastion")),
            "ops@web1:22 via bastion"
        );
        assert_eq!(destination(None, "web1", 2222, Some(" ")), "@web1:2222");
        // Fable code review 8: the budget's hop is the first jump host, shared by every target behind it.
        assert_eq!(
            first_hop(Some("ops"), "db1", 22, Some(" Ops@Bastion:2222 , inner")),
            "hop ops@bastion:2222"
        );
        assert_eq!(
            first_hop(Some("ops"), "db1", 22, Some("ops@bastion:2222")),
            first_hop(Some("dba"), "db2", 22, Some("ops@bastion:2222"))
        );
        assert_eq!(first_hop(Some("ops"), "web1", 22, None), "ops@web1:22");
    }

    /// Every stop names what to do next.
    #[test]
    fn every_stop_says_press_r() {
        use myxterm_auto_reconnect::Stop::*;
        for s in [
            Slept,
            GaveUp,
            KnockedEnough,
            Budget,
            HourlyCap,
            SignIn(Attempt::HostKey),
            SignIn(Attempt::NeedsUser),
            Sibling(Attempt::AuthFailed),
            SignIn(Attempt::Refused),
            SignIn(Attempt::ServerEnded),
            Edited,
            Not(NotAuto::Off),
        ] {
            assert!(
                stop_text(s).ends_with("Press R."),
                "{s:?}: {}",
                stop_text(s)
            );
        }
    }
}
