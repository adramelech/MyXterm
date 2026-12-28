//! Certificate pins on disk: one line per `scope host:port`, the trusted certificate's SHA-256.
//!
//! Pins are not secrets (a fingerprint of a public certificate), so they live in a plain file next to the sessions
//! file, not in the keychain (RDP_EMBED research §5). The file is small, read whole (bounded), and rewritten
//! atomically (temp file + rename). A pin is only ever looked up by the exact scope, host and port of one session,
//! so it can't widen to another host.
//!
//! **A file that can't be read is never "no pin"** (BUG-068). [`PinStore::open`] fails when the file exists but
//! can't be read or is larger than a pin file can be, and a line that doesn't parse is remembered as damage instead
//! of being skipped: [`PinStore::lookup`] answers [`Lookup::Damaged`] for the host the line names, and for every
//! host without a pin when the line doesn't say which host it was for. Damaged lines are written back as they
//! were, so saving another host's pin never turns "damaged" into "not pinned".
//!
//! Format (`# comment` lines allowed):
//! ```text
//! rdp win-lab.example.test:3389 AB:CD:…:EF
//! ```

use crate::{CertPin, fingerprint_hex, parse_fingerprint};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// A pin file is never this large (a line is about 130 bytes): past it the file is refused, not read in part.
const MAX_BYTES: u64 = 8 << 20;
/// More lines than this are refused too (never "the first N lines").
const MAX_LINES: usize = 100_000;

/// What the pin file says about one `scope host:port`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lookup {
    /// This certificate is trusted, and only this one.
    Pinned(CertPin),
    /// Nothing is pinned and nothing in the file is unreadable for this host.
    Unpinned,
    /// A line that may have been this host's pin can't be read (line number, from 1): the certificate can't be
    /// checked, so the caller must not connect as if nothing were pinned.
    Damaged { line: usize },
}

/// Let go at once at its end: Windows may take its time with the lock of a file that is only closed.
struct WriteLock(std::fs::File);

impl Drop for WriteLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// How long a writer waits for another one.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// What became of [`PinStore::replace_seen`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Swap {
    Replaced,
    /// The new certificate was the trusted one already; nothing was written.
    AlreadyThis,
    /// Something else is pinned now, or nothing any more; nothing was written.
    Another,
}

/// A line that didn't parse, kept as it was.
#[derive(Debug, Clone)]
struct Damage {
    line: usize,
    /// `scope host:port` when the line still says so; `None`: it could have been any host's.
    key: Option<String>,
    raw: Vec<u8>,
}

/// Pins for one protocol ("rdp", "ftps"): the scope keeps an RDP pin from applying to FTPS on the same port.
#[derive(Debug)]
pub struct PinStore {
    path: PathBuf,
    pins: BTreeMap<String, [u8; 32]>,
    damaged: Vec<Damage>,
}

/// Usable as one word of a pin or record line: not empty, no whitespace or control characters.
fn plain_word(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// The host as pin keys (and other per-host records that must agree with them) spell it: ASCII lower case. `None`
/// for a host that can't be one word of a line.
pub fn canonical_host(host: &str) -> Option<String> {
    plain_word(host).then(|| host.to_ascii_lowercase())
}

fn key(scope: &str, host: &str, port: u16) -> Option<String> {
    if !plain_word(scope) {
        return None;
    }
    Some(format!("{scope} {}:{port}", canonical_host(host)?))
}

/// `scope host:port` of a line's first two words, when they have that shape.
fn line_key(scope: &str, addr: &str) -> Option<String> {
    let (host, port) = addr.rsplit_once(':')?;
    key(scope, host, port.parse::<u16>().ok()?)
}

enum Line {
    Blank,
    Pin(String, [u8; 32]),
    Damaged(Option<String>),
}

fn parse_line(raw: &[u8]) -> Line {
    let Ok(text) = std::str::from_utf8(raw) else {
        return Line::Damaged(None);
    };
    let text = text.trim();
    if text.is_empty() || text.starts_with('#') {
        return Line::Blank;
    }
    let mut parts = text.split_whitespace();
    let (Some(scope), Some(addr)) = (parts.next(), parts.next()) else {
        return Line::Damaged(None);
    };
    let Some(k) = line_key(scope, addr) else {
        return Line::Damaged(None);
    };
    match (parts.next().and_then(parse_fingerprint), parts.next()) {
        (Some(fp), None) => Line::Pin(k, fp),
        _ => Line::Damaged(Some(k)),
    }
}

fn invalid(msg: &'static str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, msg)
}

impl PinStore {
    /// Reads `path`. Only a file that does not exist is an empty store: any other read error, or a file too large
    /// to be a pin file, is an error (the caller can't tell what is pinned, and must not go on as if nothing were).
    pub fn open(path: &Path) -> std::io::Result<PinStore> {
        let mut pins = BTreeMap::new();
        let mut damaged = Vec::new();
        match std::fs::File::open(path) {
            Ok(f) => {
                let mut bytes = Vec::new();
                f.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
                if bytes.len() as u64 > MAX_BYTES {
                    return Err(invalid("it is too large to be a list of certificates"));
                }
                for (i, raw) in bytes.split(|b| *b == b'\n').enumerate() {
                    if i >= MAX_LINES {
                        return Err(invalid(
                            "it has too many lines to be a list of certificates",
                        ));
                    }
                    let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
                    match parse_line(raw) {
                        Line::Blank => {}
                        Line::Pin(k, fp) => match pins.get(&k) {
                            None => {
                                pins.insert(k, fp);
                            }
                            Some(have) if *have == fp => {}
                            // Two different certificates for one host: which one is trusted can't be told.
                            Some(_) => damaged.push(Damage {
                                line: i + 1,
                                key: Some(k),
                                raw: raw.to_vec(),
                            }),
                        },
                        Line::Damaged(key) => damaged.push(Damage {
                            line: i + 1,
                            key,
                            raw: raw.to_vec(),
                        }),
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(PinStore {
            path: path.to_path_buf(),
            pins,
            damaged,
        })
    }

    /// What is known about `scope host:port`: the answer every trust decision uses. A damaged line naming this host
    /// wins over a readable pin for it; a damaged line that names no host stops every host without a pin (a host
    /// with a readable pin is still held to exactly that certificate).
    pub fn lookup(&self, scope: &str, host: &str, port: u16) -> Lookup {
        if let Some(k) = key(scope, host, port) {
            if let Some(d) = self.damaged.iter().find(|d| d.key.as_ref() == Some(&k)) {
                return Lookup::Damaged { line: d.line };
            }
            if let Some(fp) = self.pins.get(&k) {
                return Lookup::Pinned(CertPin(*fp));
            }
        }
        match self.damaged.iter().find(|d| d.key.is_none()) {
            Some(d) => Lookup::Damaged { line: d.line },
            None => Lookup::Unpinned,
        }
    }

    /// An error when a damaged line may have been the pin of `k`.
    fn refuse_damaged(&self, k: &str) -> std::io::Result<()> {
        match self
            .damaged
            .iter()
            .find(|d| d.key.as_deref().is_none_or(|dk| dk == k))
        {
            Some(d) => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("line {} of the file can't be read", d.line),
            )),
            None => Ok(()),
        }
    }

    /// Re-reads the file: another window may have written since.
    fn reload(&mut self) -> std::io::Result<()> {
        let fresh = PinStore::open(&self.path)?;
        self.pins = fresh.pins;
        self.damaged = fresh.damaged;
        Ok(())
    }

    /// The readable pin for `scope host:port`, if any. **Not for trust decisions**: `None` is also the answer when
    /// the host's line is damaged. Use [`PinStore::lookup`] to decide whether to connect.
    pub fn get(&self, scope: &str, host: &str, port: u16) -> Option<CertPin> {
        self.pins
            .get(&key(scope, host, port)?)
            .copied()
            .map(CertPin)
    }

    /// First-use trust: pins `pin` for exactly `scope host:port` and saves the file, **only if nothing is pinned
    /// there yet** (re-read from disk first, so another window's pin counts). An existing pin is never replaced here:
    /// a changed certificate stays a hard stop that only [`PinStore::replace_seen`] (an explicit, separate user action)
    /// can change. `Ok(false)`: something is already pinned (the same certificate or another one).
    pub fn insert_new(
        &mut self,
        scope: &str,
        host: &str,
        port: u16,
        pin: CertPin,
    ) -> std::io::Result<bool> {
        let k = key(scope, host, port)
            .ok_or_else(|| std::io::Error::other("a pin needs a plain host name"))?;
        let _lock = self.lock()?;
        self.reload()?;
        // Never a first-use pin over a line that may have been this host's pin.
        self.refuse_damaged(&k)?;
        if self.pins.contains_key(&k) {
            return Ok(false);
        }
        self.pins.insert(k, pin.0);
        self.save()?;
        Ok(true)
    }

    /// The user's explicit "replace the trusted certificate" (never the first-use card): pins `new` for exactly
    /// `scope host:port`, **only while `seen` is still what is pinned there** (re-read from disk first), so nothing the
    /// user wasn't shown is ever overwritten. A damaged line that may have been this host's refuses.
    pub fn replace_seen(
        &mut self,
        scope: &str,
        host: &str,
        port: u16,
        seen: CertPin,
        new: CertPin,
    ) -> std::io::Result<Swap> {
        let k = key(scope, host, port)
            .ok_or_else(|| std::io::Error::other("a pin needs a plain host name"))?;
        let _lock = self.lock()?;
        self.reload()?;
        self.refuse_damaged(&k)?;
        match self.pins.get(&k) {
            Some(have) if *have == new.0 => return Ok(Swap::AlreadyThis),
            Some(have) if *have == seen.0 => {}
            _ => return Ok(Swap::Another),
        }
        self.pins.insert(k, new.0);
        self.save()?;
        Ok(Swap::Replaced)
    }

    /// Forgets `scope host:port`: its pin and any damaged line naming it.
    pub fn remove(&mut self, scope: &str, host: &str, port: u16) -> std::io::Result<()> {
        let Some(k) = key(scope, host, port) else {
            return Ok(());
        };
        let _lock = self.lock()?;
        self.reload()?;
        let before = self.damaged.len();
        self.damaged.retain(|d| d.key.as_ref() != Some(&k));
        if self.pins.remove(&k).is_some() || self.damaged.len() != before {
            return self.save();
        }
        Ok(())
    }

    /// One writer at a time, from reading the file to replacing it, across windows and processes: a stale whole-file save
    /// would bring back a pin that another one just replaced. Held on a file beside it (Windows' locks would refuse
    /// readers of the pin file itself), and given up after [`LOCK_WAIT`] with an error, never written without.
    fn lock(&self) -> std::io::Result<WriteLock> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path.with_extension("txt.lock"))?;
        let until = std::time::Instant::now() + LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(WriteLock(file)),
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
                Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() >= until => {
                    return Err(std::io::Error::other(
                        "another MyXterm is writing the trusted certificates",
                    ));
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    std::thread::sleep(std::time::Duration::from_millis(10))
                }
            }
        }
    }

    fn save(&self) -> std::io::Result<()> {
        let mut text =
            String::from("# MyXterm trusted server certificates (SHA-256). Not secret.\n");
        for (k, fp) in &self.pins {
            text.push_str(k);
            text.push(' ');
            text.push_str(&fingerprint_hex(fp));
            text.push('\n');
        }
        // Damaged lines stay, as they were: dropping one would turn "can't tell" into "not pinned".
        let mut text = text.into_bytes();
        for d in &self.damaged {
            text.extend_from_slice(&d.raw);
            text.push(b'\n');
        }
        // A name of our own: two windows saving at once never write the same temp file.
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = self
            .path
            .with_extension(format!("tmp.{}.{n}", std::process::id()));
        let written = std::fs::File::create(&tmp)
            .and_then(|mut f| f.write_all(&text).and_then(|()| f.sync_all()))
            .and_then(|()| std::fs::rename(&tmp, &self.path));
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("myxterm-pins-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.join("cert_pins.txt")
    }

    #[test]
    fn pins_are_per_scope_host_and_port() {
        let p = tmp("scope");
        let mut s = PinStore::open(&p).unwrap();
        assert!(s.get("rdp", "Host.Example", 3389).is_none());
        assert!(
            s.insert_new("rdp", "Host.Example", 3389, CertPin([7; 32]))
                .unwrap()
        );
        let s = PinStore::open(&p).unwrap();
        assert_eq!(s.get("rdp", "host.example", 3389), Some(CertPin([7; 32])));
        assert!(s.get("rdp", "host.example", 3390).is_none());
        assert!(s.get("ftps", "host.example", 3389).is_none());
        assert!(s.get("rdp", "other.example", 3389).is_none());
    }

    /// A scope may carry a tunnel's SSH host and port (VNC: `vnc@<host>:<port>`, review VNC-TUNNEL-R1 B2): `@`,
    /// `:`, `.`, brackets and digits are one word, the line reads back under exactly that scope, and it never
    /// answers for the plain scope or another tunnel.
    #[test]
    fn a_scope_can_carry_a_tunnel_host_and_port() {
        let p = tmp("via-scope");
        let mut s = PinStore::open(&p).unwrap();
        for scope in [
            "vnc@jump.example:22",
            "vnc@[2001:db8::7]:2222",
            "vnc@192.0.2.7:22",
        ] {
            assert!(
                s.insert_new(scope, "127.0.0.1", 5900, CertPin([9; 32]))
                    .unwrap(),
                "{scope}"
            );
        }
        let s = PinStore::open(&p).unwrap();
        for scope in [
            "vnc@jump.example:22",
            "vnc@[2001:db8::7]:2222",
            "vnc@192.0.2.7:22",
        ] {
            assert_eq!(
                s.lookup(scope, "127.0.0.1", 5900),
                Lookup::Pinned(CertPin([9; 32])),
                "{scope}"
            );
        }
        assert_eq!(s.lookup("vnc", "127.0.0.1", 5900), Lookup::Unpinned);
        assert_eq!(
            s.lookup("vnc@jump.example:2222", "127.0.0.1", 5900),
            Lookup::Unpinned
        );
        assert!(s.get("vnc@other.example:22", "127.0.0.1", 5900).is_none());
    }

    #[test]
    fn first_use_trust_never_replaces_an_existing_pin() {
        let p = tmp("no-overwrite");
        let mut a = PinStore::open(&p).unwrap();
        // Another window (another store on the same file) pins first.
        let mut b = PinStore::open(&p).unwrap();
        assert!(b.insert_new("rdp", "h", 3389, CertPin([1; 32])).unwrap());
        // A stale store can't overwrite it with an attacker's certificate.
        assert!(!a.insert_new("rdp", "h", 3389, CertPin([2; 32])).unwrap());
        assert_eq!(
            PinStore::open(&p).unwrap().get("rdp", "h", 3389),
            Some(CertPin([1; 32]))
        );
        // Only the explicit replace changes it.
        let pin = |n: u8| CertPin([n; 32]);
        assert_eq!(
            a.replace_seen("rdp", "h", 3389, pin(1), pin(2)).unwrap(),
            Swap::Replaced
        );
        // Never over one the user wasn't shown, or where nothing is pinned (any more).
        assert_eq!(
            b.replace_seen("rdp", "h", 3389, pin(1), pin(3)).unwrap(),
            Swap::Another
        );
        assert_eq!(
            b.replace_seen("rdp", "h", 3389, pin(1), pin(2)).unwrap(),
            Swap::AlreadyThis
        );
        assert_eq!(
            b.replace_seen("rdp", "h", 3390, pin(1), pin(2)).unwrap(),
            Swap::Another
        );
        assert_eq!(
            PinStore::open(&p).unwrap().get("rdp", "h", 3389),
            Some(CertPin([2; 32]))
        );
        // Saving leaves no temp file behind.
        let left: Vec<_> = std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(left.is_empty());
    }

    /// Many windows at once, each with a store read long ago: no pin is lost, and one certificate is replaced once.
    #[test]
    fn writers_at_the_same_time_lose_nothing() {
        let p = tmp("writers");
        let mut s = PinStore::open(&p).unwrap();
        assert!(s.insert_new("rdp", "h", 3389, CertPin([1; 32])).unwrap());
        let replaced: usize = std::thread::scope(|t| {
            let all: Vec<_> = (0..8u16)
                .map(|i| {
                    let p = &p;
                    t.spawn(move || {
                        let mut s = PinStore::open(p).unwrap();
                        let new = CertPin([10 + i as u8; 32]);
                        let swap = s.replace_seen("rdp", "h", 3389, CertPin([1; 32]), new);
                        for n in 0..5 {
                            assert!(s.insert_new("rdp", "x", 100 * i + n + 1, new).unwrap());
                        }
                        usize::from(swap.unwrap() == Swap::Replaced)
                    })
                })
                .collect();
            all.into_iter().map(|t| t.join().unwrap()).sum()
        });
        assert_eq!((replaced, PinStore::open(&p).unwrap().pins.len()), (1, 41));
    }

    #[test]
    fn bad_lines_never_become_pins_and_names_with_spaces_are_refused() {
        let p = tmp("bad");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            "# c\nrdp a:1 nothex\nrdp b:2 AB\nrdp c:3 x y z w\n\nrdp ok:3389 ".to_string()
                + &fingerprint_hex(&[1; 32])
                + "\n",
        )
        .unwrap();
        let mut s = PinStore::open(&p).unwrap();
        assert_eq!(s.get("rdp", "ok", 3389), Some(CertPin([1; 32])));
        assert!(s.get("rdp", "a", 1).is_none());
        assert!(
            s.insert_new("rdp", "two words", 1, CertPin([0; 32]))
                .is_err()
        );
        s.remove("rdp", "ok", 3389).unwrap();
        assert!(PinStore::open(&p).unwrap().get("rdp", "ok", 3389).is_none());
    }

    fn write(p: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    fn line(host: &str, fp: u8) -> String {
        format!("rdp {host}:3389 {}\n", fingerprint_hex(&[fp; 32]))
    }

    /// BUG-068: a damaged line for a host is "can't verify" for that host, never "nothing pinned"; other hosts are
    /// not affected; first-use trust can't write over it; the line survives another host's save.
    #[test]
    fn a_damaged_line_for_a_host_is_not_no_pin() {
        let p = tmp("damaged-host");
        let mut text = line("good.example.test", 1);
        // One flipped character in the fingerprint, a cut-off line, and an extra word.
        text += &line("flip.example.test", 2).replacen("02", "0Z", 1);
        text += "rdp cut.example.test:3389 AB:CD\n";
        text += &line("extra.example.test", 3).replace('\n', " x\n");
        write(&p, text.as_bytes());

        let mut s = PinStore::open(&p).unwrap();
        assert_eq!(
            s.lookup("rdp", "good.example.test", 3389),
            Lookup::Pinned(CertPin([1; 32]))
        );
        assert_eq!(
            s.lookup("rdp", "FLIP.example.test", 3389),
            Lookup::Damaged { line: 2 }
        );
        assert_eq!(
            s.lookup("rdp", "cut.example.test", 3389),
            Lookup::Damaged { line: 3 }
        );
        assert_eq!(
            s.lookup("rdp", "extra.example.test", 3389),
            Lookup::Damaged { line: 4 }
        );
        // The damage names its host: a host never seen before, another port and another scope are untouched.
        assert_eq!(s.lookup("rdp", "new.example.test", 3389), Lookup::Unpinned);
        assert_eq!(s.lookup("rdp", "cut.example.test", 3390), Lookup::Unpinned);
        assert_eq!(s.lookup("ftps", "cut.example.test", 3389), Lookup::Unpinned);

        // First-use trust never replaces the damaged line with whatever the server presents now.
        let e = s
            .insert_new("rdp", "cut.example.test", 3389, CertPin([9; 32]))
            .unwrap_err();
        assert!(e.to_string().contains("line 3"), "{e}");
        // Another host's first-use pin is saved, and the damage is still there afterwards.
        assert!(
            s.insert_new("rdp", "new.example.test", 3389, CertPin([4; 32]))
                .unwrap()
        );
        let s = PinStore::open(&p).unwrap();
        assert_eq!(
            s.lookup("rdp", "new.example.test", 3389),
            Lookup::Pinned(CertPin([4; 32]))
        );
        for h in [
            "flip.example.test",
            "cut.example.test",
            "extra.example.test",
        ] {
            assert!(
                matches!(s.lookup("rdp", h, 3389), Lookup::Damaged { .. }),
                "{h}"
            );
        }
    }

    /// A line that doesn't say which host it was for (garbage, not UTF-8, one word) may have been anyone's pin:
    /// hosts with a readable pin are still held to it, every other host can't be verified.
    #[test]
    fn damage_that_names_no_host_stops_every_unpinned_host() {
        for (name, junk) in [
            ("garbage", &b"\x00\x13\x37 junk\n"[..]),
            ("not-utf8", &b"rdp h\xff\xfe:3389 AB\n"[..]),
            ("one-word", &b"rdp\n"[..]),
            ("no-port", &b"rdp host-without-port AB:CD\n"[..]),
        ] {
            let p = tmp(name);
            let mut bytes = line("good.example.test", 1).into_bytes();
            bytes.extend_from_slice(junk);
            write(&p, &bytes);
            let mut s = PinStore::open(&p).unwrap();
            assert_eq!(
                s.lookup("rdp", "good.example.test", 3389),
                Lookup::Pinned(CertPin([1; 32])),
                "{name}"
            );
            assert_eq!(
                s.lookup("rdp", "other.example.test", 3389),
                Lookup::Damaged { line: 2 },
                "{name}"
            );
            assert!(
                s.insert_new("rdp", "other.example.test", 3389, CertPin([9; 32]))
                    .is_err(),
                "{name}"
            );
            // Nothing was written: the junk is still there, byte for byte.
            assert_eq!(std::fs::read(&p).unwrap(), bytes, "{name}");
        }
    }

    /// Two different certificates for one host (a hand edit that added a line instead of replacing one): which one
    /// is trusted can't be told. The same line twice is harmless.
    #[test]
    fn conflicting_pins_for_one_host_are_damage() {
        let p = tmp("conflict");
        let text = line("a.example.test", 1)
            + &line("a.example.test", 2)
            + &line("b.example.test", 3)
            + &line("b.example.test", 3);
        write(&p, text.as_bytes());
        let mut s = PinStore::open(&p).unwrap();
        assert_eq!(
            s.lookup("rdp", "a.example.test", 3389),
            Lookup::Damaged { line: 2 }
        );
        assert_eq!(
            s.lookup("rdp", "b.example.test", 3389),
            Lookup::Pinned(CertPin([3; 32]))
        );
        // The user's replace compares with what is recorded, and that can't be read: only forgetting the host settles it.
        let pin = CertPin([2; 32]);
        assert!(
            s.replace_seen("rdp", "a.example.test", 3389, pin, pin)
                .is_err()
        );
        s.remove("rdp", "a.example.test", 3389).unwrap();
        assert!(s.insert_new("rdp", "a.example.test", 3389, pin).unwrap());
        assert_eq!(
            PinStore::open(&p)
                .unwrap()
                .lookup("rdp", "a.example.test", 3389),
            Lookup::Pinned(CertPin([2; 32]))
        );
    }

    /// Removing a host is the way out of a damaged line that names it.
    #[test]
    fn removing_a_host_clears_its_damaged_line() {
        let p = tmp("remove-damaged");
        write(&p, b"rdp cut.example.test:3389 AB:CD\n");
        let mut s = PinStore::open(&p).unwrap();
        s.remove("rdp", "cut.example.test", 3389).unwrap();
        let mut s = PinStore::open(&p).unwrap();
        assert_eq!(s.lookup("rdp", "cut.example.test", 3389), Lookup::Unpinned);
        assert!(
            s.insert_new("rdp", "cut.example.test", 3389, CertPin([5; 32]))
                .unwrap()
        );
    }

    /// A file that exists but can't be read, or is too large to be a pin file, is an error, never an empty store.
    #[test]
    fn an_unreadable_or_oversized_file_is_an_error() {
        // A directory where the file should be: reading it fails on every platform.
        let p = tmp("is-a-dir");
        std::fs::create_dir_all(&p).unwrap();
        assert!(PinStore::open(&p).is_err());

        let p = tmp("too-many-lines");
        write(&p, "\n".repeat(MAX_LINES + 1).as_bytes());
        let e = PinStore::open(&p).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);

        let p = tmp("too-large");
        write(&p, &vec![b'#'; MAX_BYTES as usize + 1]);
        let e = PinStore::open(&p).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData);

        // Missing is still the empty store (first use works).
        let p = tmp("missing");
        let mut s = PinStore::open(&p).unwrap();
        assert_eq!(s.lookup("rdp", "h.example.test", 3389), Lookup::Unpinned);
        assert!(
            s.insert_new("rdp", "h.example.test", 3389, CertPin([6; 32]))
                .unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_without_read_permission_is_an_error() {
        use std::os::unix::fs::PermissionsExt;
        let p = tmp("no-read");
        write(&p, line("good.example.test", 1).as_bytes());
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
        let r = PinStore::open(&p);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        // Root reads anything (CI containers): then the file is simply read.
        match r {
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied),
            Ok(s) => assert_eq!(
                s.lookup("rdp", "good.example.test", 3389),
                Lookup::Pinned(CertPin([1; 32]))
            ),
        }
    }
}
