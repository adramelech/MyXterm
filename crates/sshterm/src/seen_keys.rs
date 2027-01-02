//! Host keys verified on the wire in a human's connection during this run of the app (MCP-001, step-3 review M4).
//!
//! An AI agent's grant pins each hop's host key, and the only acceptable source of that key is a connection the human
//! made: a key the known_hosts check accepted, or one the human trusted on the card. Never a file (the agent can write
//! known_hosts), never an agent connection (its keys are pinned, not learned). Written only from the terminal's
//! connect path; memory only, bounded, gone when the app quits.

use myxterm_ssh::{HopInfo, HostKey};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// Hops remembered at most; a full registry takes no new hop (the human connects again after a restart).
pub const MAX: usize = 4096;

#[derive(Default)]
struct Seen {
    keys: HashMap<(String, u16), HostKey>,
}

impl Seen {
    fn record(&mut self, hops: &[HopInfo]) {
        for h in hops {
            // Never a pinned key (an agent connection's), nor one known_hosts speaks against.
            if !h.host_key_status.may_be_pinned() {
                continue;
            }
            let at = (h.label.host.to_ascii_lowercase(), h.label.port);
            if self.keys.len() >= MAX && !self.keys.contains_key(&at) {
                continue;
            }
            self.keys.insert(at, h.host_key.clone());
        }
    }

    fn get(&self, host: &str, port: u16) -> Option<HostKey> {
        self.keys.get(&(host.to_ascii_lowercase(), port)).cloned()
    }
}

fn seen() -> MutexGuard<'static, Seen> {
    static SEEN: OnceLock<Mutex<Seen>> = OnceLock::new();
    SEEN.get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

/// A human's connection is up: remember the key each of its hops presented and passed the host-key check with.
pub(crate) fn record(hops: &[HopInfo]) {
    seen().record(hops);
}

/// UI tests only (the `test-cards` feature, never in a shipped build): as if a human's connection to `host:port` had
/// verified `key`.
#[cfg(feature = "test-cards")]
pub fn seed_for_tests(host: &str, port: u16, key: HostKey) {
    seen().keys.insert((host.to_ascii_lowercase(), port), key);
}

/// The key `host:port` presented in a human's connection in this run, if any. The last one seen wins.
pub fn get(host: &str, port: u16) -> Option<HostKey> {
    seen().get(host, port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_ssh::{HopLabel, HostKeyStatus};

    const KEY_A: &str =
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
            host_key: HostKey::from_openssh(KEY_A).expect("key"),
            host_key_status: status,
            banner: None,
            negotiated: None,
            authenticated_with: "publickey",
            legacy_used: vec![],
            peer_addr: None,
            host_certificate: None,
            user_certificate: None,
            user_key: None,
        }
    }

    #[test]
    fn only_keys_a_human_connection_verified_are_kept() {
        let mut s = Seen::default();
        s.record(&[
            hop("Web1.Lab", 22, HostKeyStatus::Known),
            hop("jump.lab", 2222, HostKeyStatus::AcceptedFirstUse),
            hop("agent.lab", 22, HostKeyStatus::Pinned),
            hop("cert.lab", 22, HostKeyStatus::Certified),
            hop("other.lab", 22, HostKeyStatus::CertifiedUnproven),
        ]);
        assert_eq!(
            s.get("web1.lab", 22).map(|k| k.to_openssh()),
            Some(KEY_A.to_string())
        );
        assert!(s.get("jump.lab", 2222).is_some());
        assert!(s.get("cert.lab", 22).is_some());
        assert!(
            s.get("other.lab", 22).is_none(),
            "a certified key known_hosts speaks against is no pin"
        );
        assert!(s.get("jump.lab", 22).is_none(), "the port is part of it");
        assert!(
            s.get("agent.lab", 22).is_none(),
            "never from an agent connection"
        );
    }

    #[test]
    fn a_full_registry_takes_no_new_hop() {
        let mut s = Seen::default();
        for i in 0..MAX {
            s.record(&[hop(&format!("h{i}.lab"), 22, HostKeyStatus::Known)]);
        }
        s.record(&[hop("late.lab", 22, HostKeyStatus::Known)]);
        assert!(s.get("late.lab", 22).is_none());
        assert_eq!(s.keys.len(), MAX);
        // A hop already known is still updated.
        s.record(&[hop("h0.lab", 22, HostKeyStatus::Known)]);
        assert!(s.get("h0.lab", 22).is_some());
    }
}
