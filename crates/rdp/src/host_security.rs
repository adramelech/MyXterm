//! What each RDP host:port negotiated before (RDP_TLS_GFX_R1 A-1): the app's own record, next to the certificate
//! pins, so a server that falls to TLS without NLA is never accepted silently.
//!
//! The X.224 selection is cleartext and forgeable. Under NLA a party holding the accepted certificate but not the
//! password can't finish CredSSP; on the TLS path the password goes into the Client Info PDU, so whoever holds the
//! accepted certificate gets it. The record makes that trade explicit per host:
//!
//! | record          | server selects NLA        | server selects TLS                                  |
//! |-----------------|---------------------------|-----------------------------------------------------|
//! | none            | proceed, record `nla`     | consent card; on accept record `tls`                |
//! | `nla`           | proceed                   | downgrade card (stronger), explicit accept only     |
//! | `tls`           | proceed, record `nla`     | proceed                                             |
//!
//! Not secret (no names or passwords, only host:port and a word). Format, one line each: `host:port nla|tls`.
//! Rewritten atomically (temp file + rename), like the pin file.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

/// What a host did before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    None,
    /// Signed in with NLA at least once (or has a remembered credential, which only an NLA success stores).
    Nla,
    /// The user accepted TLS without NLA for this host.
    TlsAccepted,
}

/// What the app does when the helper reports TLS without NLA (`NeedPassword { nla: false }`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TlsGate {
    /// Accepted before: read the password (typed or saved) and send it.
    Proceed,
    /// First time this host uses TLS without NLA: ask.
    Consent,
    /// This host used NLA before: something may be interfering. Ask with stronger words.
    Downgrade,
}

/// The gate for a TLS-only answer. `remembered`: the session has a saved credential (seeds `Nla` for hosts recorded
/// before this file existed).
pub fn tls_gate(seen: Seen, remembered: bool) -> TlsGate {
    match (seen, remembered) {
        (Seen::TlsAccepted, _) => TlsGate::Proceed,
        (Seen::Nla, _) | (Seen::None, true) => TlsGate::Downgrade,
        (Seen::None, false) => TlsGate::Consent,
    }
}

#[derive(Debug)]
pub struct HostSecurity {
    path: PathBuf,
    map: BTreeMap<String, Seen>,
}

fn key(host: &str, port: u16) -> Option<String> {
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    Some(format!("{}:{port}", host.to_ascii_lowercase()))
}

impl HostSecurity {
    /// Reads `path` (a missing file is an empty record). Lines that don't parse are dropped.
    pub fn open(path: &Path) -> std::io::Result<HostSecurity> {
        let mut map = BTreeMap::new();
        match std::fs::read_to_string(path) {
            Ok(text) => {
                for line in text.lines().take(100_000) {
                    let line = line.trim();
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    let mut parts = line.split_whitespace();
                    let (Some(addr), Some(word), None) = (parts.next(), parts.next(), parts.next())
                    else {
                        continue;
                    };
                    let seen = match word {
                        "nla" => Seen::Nla,
                        "tls" => Seen::TlsAccepted,
                        _ => continue,
                    };
                    map.insert(addr.to_ascii_lowercase(), seen);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(HostSecurity {
            path: path.to_path_buf(),
            map,
        })
    }

    pub fn get(&self, host: &str, port: u16) -> Seen {
        key(host, port)
            .and_then(|k| self.map.get(&k).copied())
            .unwrap_or(Seen::None)
    }

    /// The computer is known through an SSH server only: without it the same name may be another one.
    pub fn only_through_ssh(&self, host: &str, port: u16) -> bool {
        let Some(k) = key(host, port) else {
            return false;
        };
        let behind = |known: &str| {
            known.starts_with("ssh:") && known.rsplit_once('>').is_some_and(|(_, at)| at == k)
        };
        !self.map.contains_key(&k) && self.map.keys().any(|known| behind(known))
    }

    /// An NLA sign-in completed: the host is `nla` from now on (monotone upgrade from any state). Writes only on a
    /// change.
    pub fn record_nla(&mut self, host: &str, port: u16) -> std::io::Result<()> {
        self.set(host, port, Seen::Nla)
    }

    /// The user accepted TLS without NLA for this host (on the consent or the downgrade card).
    pub fn accept_tls(&mut self, host: &str, port: u16) -> std::io::Result<()> {
        self.set(host, port, Seen::TlsAccepted)
    }

    /// Forgets the host (with its certificate pin).
    pub fn remove(&mut self, host: &str, port: u16) -> std::io::Result<()> {
        let Some(k) = key(host, port) else {
            return Ok(());
        };
        let fresh = HostSecurity::open(&self.path)?;
        self.map = fresh.map;
        if self.map.remove(&k).is_some() {
            self.save()?;
        }
        Ok(())
    }

    fn set(&mut self, host: &str, port: u16, seen: Seen) -> std::io::Result<()> {
        let k = key(host, port)
            .ok_or_else(|| std::io::Error::other("a host record needs a plain host name"))?;
        // Re-read first: another window may have written since.
        let fresh = HostSecurity::open(&self.path)?;
        self.map = fresh.map;
        if self.map.get(&k) == Some(&seen) {
            return Ok(());
        }
        self.map.insert(k, seen);
        self.save()
    }

    fn save(&self) -> std::io::Result<()> {
        let mut text = String::from(
            "# MyXterm: how each RDP host signed in before (nla, or tls = TLS without NLA accepted). Not secret.\n",
        );
        for (k, v) in &self.map {
            text.push_str(k);
            text.push_str(match v {
                Seen::Nla => " nla\n",
                Seen::TlsAccepted => " tls\n",
                Seen::None => continue,
            });
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = self
            .path
            .with_extension(format!("tmp.{}.{n}", std::process::id()));
        {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("myxterm-hostsec-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.join("rdp_security.txt")
    }

    #[test]
    fn the_gate_follows_the_table() {
        assert_eq!(tls_gate(Seen::None, false), TlsGate::Consent);
        assert_eq!(tls_gate(Seen::None, true), TlsGate::Downgrade);
        assert_eq!(tls_gate(Seen::Nla, false), TlsGate::Downgrade);
        assert_eq!(tls_gate(Seen::Nla, true), TlsGate::Downgrade);
        assert_eq!(tls_gate(Seen::TlsAccepted, false), TlsGate::Proceed);
        assert_eq!(tls_gate(Seen::TlsAccepted, true), TlsGate::Proceed);
    }

    #[test]
    fn records_are_per_host_and_port_and_survive_a_reopen() {
        let p = tmp("rt");
        let mut s = HostSecurity::open(&p).unwrap();
        assert_eq!(s.get("srv.example.test", 3389), Seen::None);
        s.accept_tls("srv.example.test", 3392).unwrap();
        s.record_nla("SRV.example.test", 3389).unwrap();
        let s2 = HostSecurity::open(&p).unwrap();
        assert_eq!(s2.get("srv.example.test", 3389), Seen::Nla);
        assert_eq!(s2.get("srv.example.test", 3392), Seen::TlsAccepted);
        assert_eq!(s2.get("srv.example.test", 3390), Seen::None);
        assert_eq!(s2.get("other.example.test", 3392), Seen::None);
    }

    #[test]
    fn nla_upgrades_an_accepted_tls_host_and_remove_forgets_it() {
        let p = tmp("up");
        let mut s = HostSecurity::open(&p).unwrap();
        s.accept_tls("h.example.test", 3392).unwrap();
        s.record_nla("h.example.test", 3392).unwrap();
        assert_eq!(s.get("h.example.test", 3392), Seen::Nla);
        s.remove("h.example.test", 3392).unwrap();
        assert_eq!(
            HostSecurity::open(&p).unwrap().get("h.example.test", 3392),
            Seen::None
        );
    }

    #[test]
    fn a_computer_behind_an_ssh_server_is_not_the_one_here() {
        let p = tmp("behind");
        let mut h = HostSecurity::open(&p).unwrap();
        assert!(!h.only_through_ssh("Desk", 3389));
        h.record_nla("gw.example.test:443>desk", 3389).unwrap();
        assert!(!h.only_through_ssh("desk", 3389), "a gateway");
        h.record_nla("ssh:gate.example.test:22>desk", 3389).unwrap();
        assert!(h.only_through_ssh("Desk", 3389));
        assert!(!h.only_through_ssh("desk", 3390) && !h.only_through_ssh("esk", 3389));
        h.record_nla("desk", 3389).unwrap();
        assert!(!h.only_through_ssh("desk", 3389));
    }

    #[test]
    fn garbage_lines_and_bad_names_are_ignored() {
        let p = tmp("junk");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            "# c\nh.example.test:1 nla\nbad line here extra\nh2:2 maybe\nh3:3 tls\n",
        )
        .unwrap();
        let mut s = HostSecurity::open(&p).unwrap();
        assert_eq!(s.get("h.example.test", 1), Seen::Nla);
        assert_eq!(s.get("h2", 2), Seen::None);
        assert_eq!(s.get("h3", 3), Seen::TlsAccepted);
        assert!(s.accept_tls("bad host", 1).is_err());
        assert_eq!(s.get("bad host", 1), Seen::None);
    }
}
