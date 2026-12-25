//! Hosts whose changed key the user replaced on the card (HOST_KEY_REPLACE_R1 M3, R2 MF1). Every connection to such a
//! host (the tab's own reconnect, another tab, a tunnel) takes the host into
//! [`Target::replaced`](crate::Target::replaced), so its key counts as trusted just now. Two holds, ended separately:
//!
//! - **Stored secrets**: none goes to the host by itself until a person's answer was sent to that very hop (a password,
//!   keyboard-interactive answers, "send the stored password: yes") on a connection that got through. A server that
//!   lets anyone in (`none`, any key) never ends it, nor does a key file's passphrase, which stays on this machine: for
//!   a session that only uses keys it lasts until the app exits. Connections that don't go through the engine's broker (AI
//!   agents, "Run on hosts", tabs on the system OpenSSH) ask [`holds_secrets`]; none of them ends it.
//! - **What the session does by itself** (remote command, X11, remote forwards): withheld on the first connection
//!   somebody was there for that got through, unless such an answer went to the target; the next one does it.
//!
//! Memory only: one entry per host.

use crate::Target;
use myxterm_ssh::{HopInfo, HostKeyStatus, ReplacedHost};
use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard};

struct Pending {
    host: ReplacedHost,
    /// A connection to it (not through it) that somebody was there for got through since the replace: only the
    /// stored-secret hold is left.
    used: bool,
}

static PENDING: Mutex<Vec<Pending>> = Mutex::new(Vec::new());

fn pending() -> MutexGuard<'static, Vec<Pending>> {
    PENDING.lock().unwrap_or_else(|p| p.into_inner())
}

/// The key of `host:port` is being replaced. Call it before the file is written; returns whether the host is new here
/// ([`withdraw`] it if the write fails).
pub fn note(host: &str, port: u16) -> bool {
    let mut p = pending();
    if let Some(e) = p.iter_mut().find(|e| e.host.is(host, port)) {
        // Replaced again: this key is new too.
        e.used = false;
        return false;
    }
    p.push(Pending {
        host: ReplacedHost {
            host: host.to_string(),
            port,
        },
        used: false,
    });
    true
}

/// The replace noted for `host:port` didn't happen.
pub fn withdraw(host: &str, port: u16) {
    pending().retain(|e| !e.host.is(host, port));
}

/// The hops of `t` (its jumps and its target) whose replaced key no stored secret may go to yet: for
/// [`Target::replaced`].
pub fn pending_for(t: &Target) -> Vec<ReplacedHost> {
    pending()
        .iter()
        .map(|e| &e.host)
        .filter(|r| {
            t.jumps
                .iter()
                .chain(std::iter::once(&t.hop))
                .any(|h| r.is(&h.host, h.port))
        })
        .cloned()
        .collect()
}

/// Whether no stored secret may go to `host:port` yet. For connections that take the replaced key as a known one: an AI
/// agent's, which verifies it against the grant's pin (HOST_KEY_REPLACE_R3 N2), a "Run on hosts" job's and the system
/// OpenSSH's, which read it from known_hosts.
pub fn holds_secrets(host: &str, port: u16) -> bool {
    pending().iter().any(|e| e.host.is(host, port))
}

/// A connection somebody was there for got through `hops`; `answered` are the indexes of the hops a person's answer
/// was sent to on it. Only the hops that took the replaced key as trusted just now count.
pub(crate) fn connected(hops: &[HopInfo], answered: &HashSet<usize>) {
    pending().retain_mut(|e| {
        let carried = |h: &HopInfo| {
            h.host_key_status == HostKeyStatus::JustReplaced
                && e.host.is(&h.label.host, h.label.port)
        };
        let used = hops.last().is_some_and(carried);
        let answered = hops
            .iter()
            .any(|h| carried(h) && answered.contains(&h.label.index));
        e.used |= used;
        !answered
    });
}

/// Whether a connection holds back what the session does by itself, and whether the next one by hand does it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Withheld {
    No,
    /// Somebody was there: the hold ends with this connection.
    UntilReconnect,
    /// Nobody was there, so the next connection by hand is still the first.
    NobodyHere,
}

/// Whether a connection somebody was there for got through to `host:port` since its key was replaced.
pub(crate) fn used(host: &str, port: u16) -> bool {
    pending().iter().any(|e| e.used && e.host.is(host, port))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Hop;
    use myxterm_ssh::{HopLabel, HostKey};

    const KEY: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";

    fn hop(host: &str, port: u16, status: HostKeyStatus) -> HopInfo {
        HopInfo {
            label: HopLabel {
                index: 0,
                count: 1,
                host: host.into(),
                port,
                user: "ops".into(),
            },
            host_key: HostKey::from_openssh(KEY).unwrap(),
            host_key_status: status,
            banner: None,
            negotiated: None,
            authenticated_with: "password",
            legacy_used: vec![],
            peer_addr: None,
            host_certificate: None,
            user_certificate: None,
        }
    }

    /// A replaced host stays pending until a person's answer went to that very hop on a connection that carried it,
    /// whatever else connects; another port of the same host is another host key.
    #[test]
    fn only_an_answered_card_for_that_hop_ends_the_stored_secret_hold() {
        const HOST: &str = "replaced-a.lab.example";
        let none = HashSet::new();
        let t = Target::new(Hop::new(HOST, 2222, "ops"), vec![]);
        let other = Target::new(Hop::new(HOST, 22, "ops"), vec![]);
        assert!(note("Replaced-A.lab.example", 2222));
        assert!(!note(HOST, 2222));
        assert_eq!(pending_for(&t).len(), 1);
        assert!(pending_for(&other).is_empty());
        let mut via = other.clone();
        via.jumps = vec![t.hop.clone()];
        assert_eq!(pending_for(&via).len(), 1, "as a jump host too");
        assert!(holds_secrets("REPLACED-a.lab.example", 2222));
        assert!(!holds_secrets(HOST, 22));
        connected(
            &[hop(HOST, 2222, HostKeyStatus::Known)],
            &HashSet::from([0]),
        );
        assert_eq!(pending_for(&t).len(), 1, "that connection didn't carry it");
        assert!(!used(HOST, 2222));

        let carried = [hop(HOST, 2222, HostKeyStatus::JustReplaced)];
        connected(&carried, &none);
        assert_eq!(pending_for(&t).len(), 1, "nobody answered anything");
        assert!(used(HOST, 2222), "the first use is over");
        connected(&carried, &HashSet::from([1]));
        assert_eq!(pending_for(&t).len(), 1, "another hop's card");
        assert!(!note(HOST, 2222));
        assert!(!used(HOST, 2222), "replaced again: a new first use");
        connected(&carried, &HashSet::from([0]));
        assert!(pending_for(&t).is_empty());
        assert!(!holds_secrets(HOST, 2222));
        assert!(!used(HOST, 2222));
        assert!(note(HOST, 2222));
        withdraw(HOST, 2222);
        assert!(pending_for(&t).is_empty());
    }
}
