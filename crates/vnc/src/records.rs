//! What each VNC identity negotiated before (ADR-0014 point 7, design review VNC-UI-R4 M2): the app's own record,
//! next to the certificate pins, so a server that used TLS is never accepted later without it.
//!
//! An identity is (the tunnel's SSH session `host:port`, or `-` for a direct route; the target host; port), hosts
//! spelled as the pin store spells them ([`myxterm_tlstrust::pins::canonical_host`]). Not secret: no names or
//! passwords. One line each: `<via> <host>:<port> <word>`.
//!
//! | record     | the choice has TLS                                   | the choice has no TLS (direct route)            |
//! |------------|------------------------------------------------------|-------------------------------------------------|
//! | none       | proceed; after `TlsVerified` + `Connected`: `tls`    | first-unencrypted card; with its tick: `plain-ok` |
//! | `plain-ok` | proceed; after `TlsVerified` + `Connected`: `tls`    | `Go` at once                                    |
//! | `tls`      | proceed                                              | cannot happen: the allowed set is TLS-only      |
//!
//! `tls` is never replaced by `plain-ok`; nothing is written for PROD ([`crate::policy::record_to_write`]).
//!
//! Through an SSH tunnel (review VNC-TUNNEL-R1 B1/B2) there is no first-unencrypted card, so `plain-ok` is never
//! written for a tunnelled identity; `tls` is, keyed by the via. The certificate pin carries the via the same way
//! ([`pin_scope`]): two tunnels to `127.0.0.1:5900` never share a record or a certificate.
//!
//! **Fails closed**, unlike RDP's record: a file that exists but can't be read is an error, and so is a damaged
//! line that could be this identity's (a lost `tls` must not re-allow unencrypted connections). The caller shows the
//! error and dials nothing. Writes are atomic (temp file + rename) and keep damaged lines as they were.

use myxterm_tlstrust::pins::canonical_host;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Larger than any real record file: refused rather than read.
const MAX_FILE: u64 = 4 << 20;

/// What an identity did before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Word {
    /// The user connected without TLS and ticked "don't show this again".
    PlainOk,
    /// A TLS connection with a verified certificate reached the desktop: TLS is required from now on.
    Tls,
}

impl Word {
    fn as_str(self) -> &'static str {
        match self {
            Word::PlainOk => "plain-ok",
            Word::Tls => "tls",
        }
    }
    fn parse(s: &str) -> Option<Word> {
        match s {
            "plain-ok" => Some(Word::PlainOk),
            "tls" => Some(Word::Tls),
            _ => None,
        }
    }
}

/// The record can't say what this identity did before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Damaged {
    /// 1-based line number of the first damaged line that could be this identity's.
    pub line: usize,
}

impl std::fmt::Display for Damaged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "line {} of the VNC security record is damaged",
            self.line
        )
    }
}

/// A tunnel's SSH session `host:port` as every identity key spells it: `<canonical host>:<port>`. `None` for a via
/// that is not `host:port` with a host that can be one word.
fn canonical_via(via: &str) -> Option<String> {
    let (h, p) = via.rsplit_once(':')?;
    Some(format!("{}:{}", canonical_host(h)?, p.parse::<u16>().ok()?))
}

/// `<via> <host>:<port>`, or `None` for names that can't be one word.
fn key(via: Option<&str>, host: &str, port: u16) -> Option<String> {
    let via = match via {
        None => "-".to_string(),
        Some(v) => canonical_via(v)?,
    };
    Some(format!("{via} {}:{port}", canonical_host(host)?))
}

/// The via of a VNC identity: the tunnel's SSH session as `host:port` (an IPv6 host in brackets, so the port is
/// always after the last colon). The one spelling the record, the pin scope and the editor share.
pub fn via_addr(host: &str, port: u16) -> String {
    let host = host.trim();
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// The host of a via `host:port`, without the brackets of an IPv6 literal (what
/// [`crate::policy::path_for`] compares with the target).
pub fn via_host(via: &str) -> &str {
    let host = via.rsplit_once(':').map_or(via, |(h, _)| h);
    host.strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host)
}

/// The certificate pin scope of a VNC identity (review VNC-TUNNEL-R1 B2): exactly [`crate::PIN_SCOPE`] on a direct
/// route, `vnc@<canonical via host>:<port>` through a tunnel. A direct scope has no `@` and a tunnelled one always
/// has, so they never collide, and two tunnels to the same target never share a certificate. `None` for a via that
/// can't be part of a key: the caller connects to nothing rather than fall back to another scope.
pub fn pin_scope(via: Option<&str>) -> Option<String> {
    match via {
        None => Some(crate::PIN_SCOPE.to_string()),
        Some(v) => Some(format!("{}@{}", crate::PIN_SCOPE, canonical_via(v)?)),
    }
}

/// The identity a remembered VNC password is scoped to (ADR-0014 point 9, amended 2026-12-13): [`pin_scope`], `/`,
/// then the server as `host:port` (host canonical as the pin key spells it, an IPv6 literal in brackets), e.g.
/// `vnc/desk.example:5901` or `vnc@bastion.example:22/127.0.0.1:5900`. A `/` can't occur in a host name, so no host
/// credential matches it, and two tunnels to the same target differ. `None` when the via or the host can't be part of
/// a key: such a session gets no Remember and no saved password. The vault checks its grammar again. Names a bastion
/// and an internal address: never logged or shown.
pub fn password_scope(via: Option<&str>, host: &str, port: u16) -> Option<String> {
    let host = canonical_host(host.trim())?;
    Some(format!("{}/{}", pin_scope(via)?, via_addr(&host, port)))
}

/// The key of a line's first two words, when they have that shape.
fn line_key(via: &str, addr: &str) -> Option<String> {
    let (host, port) = addr.rsplit_once(':')?;
    let port = port.parse::<u16>().ok()?;
    if via == "-" {
        key(None, host, port)
    } else {
        key(Some(via), host, port)
    }
}

#[derive(Debug)]
pub struct Records {
    path: PathBuf,
    map: BTreeMap<String, Word>,
    /// (line, the key when the line still names one, the line as it was)
    damaged: Vec<(usize, Option<String>, String)>,
}

impl Records {
    /// Reads `path`. Only a missing file is an empty record; any other error is returned.
    pub fn open(path: &Path) -> std::io::Result<Records> {
        let mut r = Records {
            path: path.to_path_buf(),
            map: BTreeMap::new(),
            damaged: Vec::new(),
        };
        let bytes = match std::fs::metadata(path) {
            Ok(m) if m.len() > MAX_FILE => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "the VNC security record is too large",
                ));
            }
            Ok(_) => std::fs::read(path)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(r),
            Err(e) => return Err(e),
        };
        for (i, raw) in bytes.split(|&b| b == b'\n').enumerate() {
            let n = i + 1;
            let Ok(text) = std::str::from_utf8(raw) else {
                r.damaged
                    .push((n, None, String::from_utf8_lossy(raw).into_owned()));
                continue;
            };
            let t = text.trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            let mut parts = t.split_whitespace();
            let k = match (parts.next(), parts.next()) {
                (Some(via), Some(addr)) => line_key(via, addr),
                _ => None,
            };
            match (&k, parts.next().and_then(Word::parse), parts.next()) {
                (Some(k), Some(w), None) => {
                    // Two lines for one identity: the stronger word counts.
                    let e = r.map.entry(k.clone()).or_insert(w);
                    if w == Word::Tls {
                        *e = Word::Tls;
                    }
                }
                _ => r.damaged.push((n, k, text.to_string())),
            }
        }
        Ok(r)
    }

    /// What `(via, host, port)` did before. An error when a damaged line could be this identity's.
    pub fn lookup(
        &self,
        via: Option<&str>,
        host: &str,
        port: u16,
    ) -> Result<Option<Word>, Damaged> {
        let k = key(via, host, port);
        if let Some((line, ..)) = self
            .damaged
            .iter()
            .find(|(_, dk, _)| dk.is_none() || *dk == k)
        {
            return Err(Damaged { line: *line });
        }
        Ok(k.and_then(|k| self.map.get(&k).copied()))
    }

    /// Writes `word` for the identity. `tls` is never replaced by `plain-ok`. Writes only on a change; re-reads the
    /// file first (another window may have written since).
    pub fn record(
        &mut self,
        via: Option<&str>,
        host: &str,
        port: u16,
        word: Word,
    ) -> std::io::Result<()> {
        let k = key(via, host, port)
            .ok_or_else(|| std::io::Error::other("a VNC record needs plain host names"))?;
        *self = Records::open(&self.path)?;
        match (self.map.get(&k), word) {
            (Some(Word::Tls), _) => return Ok(()),
            (Some(w), _) if *w == word => return Ok(()),
            _ => {}
        }
        self.map.insert(k, word);
        self.save()
    }

    /// Forgets the identity ("Forget TLS record…"): its word and every damaged line naming it. True when anything
    /// was removed.
    pub fn forget(&mut self, via: Option<&str>, host: &str, port: u16) -> std::io::Result<bool> {
        let Some(k) = key(via, host, port) else {
            return Ok(false);
        };
        *self = Records::open(&self.path)?;
        let before = self.damaged.len();
        self.damaged.retain(|(_, dk, _)| dk.as_ref() != Some(&k));
        let removed = self.map.remove(&k).is_some() || self.damaged.len() != before;
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    fn save(&self) -> std::io::Result<()> {
        let mut text = String::from(
            "# MyXterm: how each VNC host connected before (tls = TLS required from now on; plain-ok = connecting \
             without TLS was accepted). Not secret.\n",
        );
        for (k, w) in &self.map {
            text.push_str(k);
            text.push(' ');
            text.push_str(w.as_str());
            text.push('\n');
        }
        for (_, _, raw) in &self.damaged {
            text.push_str(raw);
            text.push('\n');
        }
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = self
            .path
            .with_extension(format!("tmp.{}.{n}", std::process::id()));
        let written = (|| {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, &self.path)
        })();
        if written.is_err() {
            // No temp file left behind on a full disk or a failed rename.
            let _ = std::fs::remove_file(&tmp);
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("myxterm-vncrec-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join("vnc_security")
    }

    #[test]
    fn a_missing_file_is_empty_and_records_round_trip() {
        let p = dir("roundtrip");
        let mut r = Records::open(&p).unwrap();
        assert_eq!(r.lookup(None, "Lab.Example.TEST", 5901), Ok(None));
        r.record(None, "Lab.Example.TEST", 5901, Word::PlainOk)
            .unwrap();
        r.record(Some("Jump.example.test:22"), "127.0.0.1", 5900, Word::Tls)
            .unwrap();
        let r = Records::open(&p).unwrap();
        assert_eq!(
            r.lookup(None, "lab.example.test", 5901),
            Ok(Some(Word::PlainOk))
        );
        assert_eq!(
            r.lookup(None, "lab.example.test", 5902),
            Ok(None),
            "the port is part of it"
        );
        assert_eq!(
            r.lookup(Some("jump.example.test:22"), "127.0.0.1", 5900),
            Ok(Some(Word::Tls))
        );
        assert_eq!(
            r.lookup(None, "127.0.0.1", 5900),
            Ok(None),
            "the route is part of it"
        );
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(
            text.contains("- lab.example.test:5901 plain-ok\n"),
            "{text}"
        );
        assert!(
            text.contains("jump.example.test:22 127.0.0.1:5900 tls\n"),
            "{text}"
        );
    }

    #[test]
    fn tls_is_never_replaced_by_plain_ok() {
        let p = dir("monotone");
        let mut r = Records::open(&p).unwrap();
        r.record(None, "h.test", 5900, Word::PlainOk).unwrap();
        r.record(None, "h.test", 5900, Word::Tls).unwrap();
        r.record(None, "h.test", 5900, Word::PlainOk).unwrap();
        assert_eq!(
            Records::open(&p).unwrap().lookup(None, "h.test", 5900),
            Ok(Some(Word::Tls))
        );
        // Two lines for one identity (hand-edited): the stronger one counts.
        std::fs::write(&p, "- h.test:5900 tls\n- h.test:5900 plain-ok\n").unwrap();
        assert_eq!(
            Records::open(&p).unwrap().lookup(None, "h.test", 5900),
            Ok(Some(Word::Tls))
        );
    }

    #[test]
    fn damage_fails_closed_for_the_identity_it_could_be() {
        let p = dir("damage");
        std::fs::write(&p, "- a.test:5900 tls\n- b.test:5900 tsl\n").unwrap();
        let r = Records::open(&p).unwrap();
        assert_eq!(r.lookup(None, "a.test", 5900), Ok(Some(Word::Tls)));
        assert_eq!(r.lookup(None, "b.test", 5900), Err(Damaged { line: 2 }));
        // A line that names no identity could be anyone's.
        std::fs::write(&p, "- a.test:5900 tls\ngarbage\n").unwrap();
        let r = Records::open(&p).unwrap();
        assert_eq!(r.lookup(None, "a.test", 5900), Err(Damaged { line: 2 }));
        assert_eq!(r.lookup(None, "c.test", 5900), Err(Damaged { line: 2 }));
        // Not UTF-8.
        std::fs::write(&p, b"- a.test:5900 tls\n\xff\xfe\n").unwrap();
        assert!(
            Records::open(&p)
                .unwrap()
                .lookup(None, "c.test", 1)
                .is_err()
        );
    }

    #[test]
    fn writes_keep_damaged_lines_and_forget_clears_the_identity() {
        let p = dir("keep");
        std::fs::write(&p, "- b.test:5900 tsl\n").unwrap();
        let mut r = Records::open(&p).unwrap();
        r.record(None, "a.test", 5900, Word::Tls).unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("- b.test:5900 tsl"), "{text}");
        assert!(
            r.forget(None, "b.test", 5900).unwrap(),
            "the damaged line goes"
        );
        let r2 = Records::open(&p).unwrap();
        assert_eq!(r2.lookup(None, "b.test", 5900), Ok(None));
        let mut r2 = r2;
        assert!(r2.forget(None, "a.test", 5900).unwrap());
        assert!(!r2.forget(None, "a.test", 5900).unwrap());
        assert_eq!(
            Records::open(&p).unwrap().lookup(None, "a.test", 5900),
            Ok(None)
        );
    }

    #[test]
    fn an_unreadable_or_oversized_file_is_an_error() {
        let p = dir("unreadable");
        std::fs::create_dir_all(&p).unwrap(); // a directory where the file should be
        assert!(Records::open(&p).is_err());
        let p = dir("huge");
        let f = std::fs::File::create(&p).unwrap();
        f.set_len(MAX_FILE + 1).unwrap();
        assert!(Records::open(&p).is_err());
    }

    #[test]
    fn the_pin_scope_carries_the_via() {
        assert_eq!(pin_scope(None).as_deref(), Some("vnc"));
        assert_eq!(
            pin_scope(Some("Jump.Example.TEST:22")).as_deref(),
            Some("vnc@jump.example.test:22")
        );
        assert_eq!(
            pin_scope(Some("[2001:DB8::7]:2222")).as_deref(),
            Some("vnc@[2001:db8::7]:2222")
        );
        // A via that can't be part of a key has no scope (never the direct one).
        for bad in [
            "nojumpport",
            "jump:",
            "jump:99999",
            ":22",
            "a b:22",
            "jump:x",
        ] {
            assert_eq!(pin_scope(Some(bad)), None, "{bad}");
        }
        assert_eq!(via_addr(" Jump.example ", 22), "Jump.example:22");
        assert_eq!(via_addr("2001:db8::7", 2222), "[2001:db8::7]:2222");
        assert_eq!(via_addr("[2001:db8::7]", 22), "[2001:db8::7]:22");
        assert_eq!(via_host("jump.example:22"), "jump.example");
        assert_eq!(via_host("[2001:db8::7]:22"), "2001:db8::7");
        // The record and the pin spell the via alike.
        let p = dir("spelling");
        let mut r = Records::open(&p).unwrap();
        r.record(
            Some(&via_addr("2001:DB8::7", 22)),
            "127.0.0.1",
            5900,
            Word::Tls,
        )
        .unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(
            text.contains("[2001:db8::7]:22 127.0.0.1:5900 tls\n"),
            "{text}"
        );
        assert_eq!(
            pin_scope(Some(&via_addr("2001:DB8::7", 22))).as_deref(),
            Some("vnc@[2001:db8::7]:22")
        );
    }

    /// Review VNC-TUNNEL-R1 B2: one target through two tunnels is two identities. Each has its own pin and record,
    /// neither is the direct identity, editing the via host makes a new identity, and forgetting one leaves the
    /// other.
    #[test]
    fn two_vias_to_one_target_keep_their_own_pins_and_records() {
        use myxterm_tlstrust::CertPin;
        use myxterm_tlstrust::pins::{Lookup, PinStore};
        let recs = dir("vias");
        let pins = recs.with_file_name("cert_pins.txt");
        let (a, b) = (via_addr("kvm-a.lab", 22), via_addr("kvm-b.lab", 22));
        let scope = |via: Option<&str>| pin_scope(via).unwrap();
        let mut store = PinStore::open(&pins).unwrap();
        assert!(
            store
                .insert_new(&scope(Some(&a)), "127.0.0.1", 5900, CertPin([1; 32]))
                .unwrap()
        );
        assert!(
            store
                .insert_new(&scope(Some(&b)), "127.0.0.1", 5900, CertPin([2; 32]))
                .unwrap(),
            "a second host's certificate is a first use, not a changed certificate"
        );
        let mut r = Records::open(&recs).unwrap();
        r.record(Some(&a), "127.0.0.1", 5900, Word::Tls).unwrap();

        let store = PinStore::open(&pins).unwrap();
        let pin = |via: Option<&str>| store.lookup(&scope(via), "127.0.0.1", 5900);
        assert_eq!(pin(Some(&a)), Lookup::Pinned(CertPin([1; 32])));
        assert_eq!(pin(Some(&b)), Lookup::Pinned(CertPin([2; 32])));
        assert_eq!(
            pin(None),
            Lookup::Unpinned,
            "the direct identity is another one"
        );
        let r = Records::open(&recs).unwrap();
        assert_eq!(r.lookup(Some(&a), "127.0.0.1", 5900), Ok(Some(Word::Tls)));
        assert_eq!(r.lookup(Some(&b), "127.0.0.1", 5900), Ok(None));
        assert_eq!(r.lookup(None, "127.0.0.1", 5900), Ok(None));

        // The via session's host was edited (or its port): a new identity, nothing carried over.
        for edited in [via_addr("kvm-a2.lab", 22), via_addr("kvm-a.lab", 2222)] {
            assert_eq!(pin(Some(&edited)), Lookup::Unpinned, "{edited}");
            assert_eq!(
                r.lookup(Some(&edited), "127.0.0.1", 5900),
                Ok(None),
                "{edited}"
            );
        }
        // Case is not a new identity.
        assert_eq!(pin(Some("KVM-A.lab:22")), Lookup::Pinned(CertPin([1; 32])));

        // Forgetting one leaves the other.
        let mut store = PinStore::open(&pins).unwrap();
        store.remove(&scope(Some(&a)), "127.0.0.1", 5900).unwrap();
        let mut r = Records::open(&recs).unwrap();
        r.record(Some(&b), "127.0.0.1", 5900, Word::Tls).unwrap();
        assert!(r.forget(Some(&a), "127.0.0.1", 5900).unwrap());
        let store = PinStore::open(&pins).unwrap();
        assert_eq!(
            store.lookup(&scope(Some(&a)), "127.0.0.1", 5900),
            Lookup::Unpinned
        );
        assert_eq!(
            store.lookup(&scope(Some(&b)), "127.0.0.1", 5900),
            Lookup::Pinned(CertPin([2; 32]))
        );
        let r = Records::open(&recs).unwrap();
        assert_eq!(r.lookup(Some(&a), "127.0.0.1", 5900), Ok(None));
        assert_eq!(r.lookup(Some(&b), "127.0.0.1", 5900), Ok(Some(Word::Tls)));
    }

    #[test]
    fn names_that_are_not_one_word_are_never_written() {
        let p = dir("names");
        let mut r = Records::open(&p).unwrap();
        assert!(r.record(None, "a b", 5900, Word::Tls).is_err());
        assert!(
            r.record(Some("nojumpport"), "a.test", 5900, Word::Tls)
                .is_err()
        );
        assert_eq!(r.lookup(None, "a b", 5900), Ok(None));
    }

    /// VNC Remember blocking test 2 (the string): the direct and the tunnelled form, two tunnels to the same
    /// loopback console differ, a via that can't be a key gives none. (Its round trip through the vault's grammar is
    /// tested where both crates meet, in the app.)
    #[test]
    fn the_password_scope_is_the_pin_scope_plus_the_server() {
        assert_eq!(
            password_scope(None, " Desk.Example ", 5901).as_deref(),
            Some("vnc/desk.example:5901")
        );
        assert_eq!(
            password_scope(Some("Bastion.Example:22"), "127.0.0.1", 5900).as_deref(),
            Some("vnc@bastion.example:22/127.0.0.1:5900")
        );
        assert_ne!(
            password_scope(Some("bastion-a.example:22"), "127.0.0.1", 5900),
            password_scope(Some("bastion-b.example:22"), "127.0.0.1", 5900)
        );
        assert_ne!(
            password_scope(Some("bastion.example:22"), "127.0.0.1", 5900),
            password_scope(None, "127.0.0.1", 5900)
        );
        assert_eq!(
            password_scope(Some(&via_addr("2001:DB8::7", 22)), "2001:db8::9", 5900).as_deref(),
            Some("vnc@[2001:db8::7]:22/[2001:db8::9]:5900")
        );
        for bad_via in [
            "bastion example:22",
            "bastion.example",
            "bastion.example:x",
            "",
        ] {
            assert_eq!(
                password_scope(Some(bad_via), "desk.example", 5900),
                None,
                "{bad_via:?}"
            );
        }
        assert_eq!(password_scope(None, "desk example", 5900), None);
        assert_eq!(password_scope(None, "", 5900), None);
    }
}
