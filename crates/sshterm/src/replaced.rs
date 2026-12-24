//! Hosts whose changed key the user replaced on the card and that no connection has signed in to since
//! (HOST_KEY_REPLACE_R1 M3). Every connection a person can start to such a host (the tab's own reconnect, another tab,
//! a tunnel) takes the host into [`Target::replaced`](crate::Target::replaced), so its key counts as trusted just now
//! and no stored secret goes to it by itself. The first connection somebody was there for that got through ends it.
//! Memory only: one entry per replace the user confirmed.

use crate::Target;
use myxterm_ssh::{HopInfo, HostKeyStatus, ReplacedHost};
use std::sync::{Mutex, MutexGuard};

static PENDING: Mutex<Vec<ReplacedHost>> = Mutex::new(Vec::new());

fn pending() -> MutexGuard<'static, Vec<ReplacedHost>> {
    PENDING.lock().unwrap_or_else(|p| p.into_inner())
}

/// The key of `host:port` is being replaced. Call it before the file is written; returns whether the host is new here
/// ([`withdraw`] it if the write fails).
pub fn note(host: &str, port: u16) -> bool {
    let mut p = pending();
    let new = !p.iter().any(|r| r.is(host, port));
    if new {
        p.push(ReplacedHost {
            host: host.to_string(),
            port,
        });
    }
    new
}

/// The replace noted for `host:port` didn't happen.
pub fn withdraw(host: &str, port: u16) {
    pending().retain(|r| !r.is(host, port));
}

/// The hops of `t` (its jumps and its target) whose key was replaced and not used yet: for [`Target::replaced`].
pub fn pending_for(t: &Target) -> Vec<ReplacedHost> {
    pending()
        .iter()
        .filter(|r| {
            t.jumps
                .iter()
                .chain(std::iter::once(&t.hop))
                .any(|h| r.is(&h.host, h.port))
        })
        .cloned()
        .collect()
}

/// A connection somebody was there for signed in through `hops`: the replaced ones among them were the first use.
pub(crate) fn connected(hops: &[HopInfo]) {
    let mut p = pending();
    if p.is_empty() {
        return;
    }
    p.retain(|r| {
        !hops.iter().any(|h| {
            h.host_key_status == HostKeyStatus::JustReplaced && r.is(&h.label.host, h.label.port)
        })
    });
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
        }
    }

    /// A replaced host stays pending until a connection that carried it is through, whatever else connects; another
    /// port of the same host is another host key.
    #[test]
    fn a_replaced_host_is_pending_until_its_first_connection_is_through() {
        let t = Target::new(Hop::new("replaced-a.lab.example", 2222, "ops"), vec![]);
        let other = Target::new(Hop::new("replaced-a.lab.example", 22, "ops"), vec![]);
        assert!(note("Replaced-A.lab.example", 2222));
        assert!(!note("replaced-a.lab.example", 2222));
        assert_eq!(pending_for(&t).len(), 1);
        assert!(pending_for(&other).is_empty());
        let mut via = other.clone();
        via.jumps = vec![t.hop.clone()];
        assert_eq!(pending_for(&via).len(), 1, "as a jump host too");
        connected(&[hop("replaced-a.lab.example", 2222, HostKeyStatus::Known)]);
        assert_eq!(pending_for(&t).len(), 1, "that connection didn't carry it");
        connected(&[hop(
            "replaced-a.lab.example",
            2222,
            HostKeyStatus::JustReplaced,
        )]);
        assert!(pending_for(&t).is_empty());
        assert!(note("replaced-a.lab.example", 2222));
        withdraw("replaced-a.lab.example", 2222);
        assert!(pending_for(&t).is_empty());
    }
}
