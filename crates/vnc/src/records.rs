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

/// `<via> <host>:<port>`, or `None` for names that can't be one word.
fn key(via: Option<&str>, host: &str, port: u16) -> Option<String> {
    let via = match via {
        None => "-".to_string(),
        Some(v) => {
            let (h, p) = v.rsplit_once(':')?;
            format!("{}:{}", canonical_host(h)?, p.parse::<u16>().ok()?)
        }
    };
    Some(format!("{via} {}:{port}", canonical_host(host)?))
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
}
