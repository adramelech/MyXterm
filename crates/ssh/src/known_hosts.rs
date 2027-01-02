//! OpenSSH `known_hosts` reading, matching and atomic appending (SSH-008).
//!
//! Supported: plain host patterns with `*` / `?` wildcards and `!` negation, `[host]:port` entries, hashed `|1|salt|hash`
//! entries (HMAC-SHA1, as OpenSSH's `HashKnownHosts`), `#` comments and the `@revoked` / `@cert-authority` markers.
//! A host covered by an `@cert-authority` line is trusted without a question only through a certificate that passes
//! [`KnownHosts::check_certificate`]. Without one its plain key is [`HostKeyCheck::NotCertified`], never "unknown": the
//! question for it warns and has no default, and saving the key is a call of its own (SSH_CERTIFICATES_R1 M1, S4).
//!
//! A line whose host field parses but whose key does not (an `ssh-dss` key this build can't read, a truncated blob, a broken
//! `@revoked` line) still pins its host: such a host is never offered as first use, it is refused as
//! [`HostKeyCheck::Unverifiable`] (SSH_ENGINE_R1 B2). Lines whose host field can't be parsed are skipped and reported.
//! A UTF-8 byte-order mark at the start of a file is ignored.

use crate::certs::{CertProblem, HostCertCheck, HostsLine, check_host_certificate, fingerprint};
use data_encoding::BASE64;
use hmac::{Hmac, KeyInit, Mac};
use russh::keys::ssh_key::public::KeyData;
use russh::keys::ssh_key::{Algorithm, Certificate, HashAlg, PublicKey};
use sha1::Sha1;
use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Serialises every writer of known_hosts files in this process ([`KnownHosts::add`], [`KnownHosts::replace`],
/// [`remove_lines`]). Other MyXterm
/// processes are kept out by an exclusive lock on a **sidecar lock file** next to the real known_hosts file
/// ([`WriteLock`]), never on known_hosts itself: Windows byte-range locks are mandatory, so locking known_hosts made the
/// unlocked connect-path read fail with ERROR_LOCK_VIOLATION (BUG-001, REG-063, KNOWN_HOSTS_LOCK_R1).
///
/// The concurrency contract (each point has a test below):
/// - Readers ([`KnownHosts::load`], [`KnownHostsFile::load`]) take no lock and never block a writer. They see either the
///   old or the new complete file after a removal (temp file + atomic rename), never a partial, empty or missing one.
///   An append by [`KnownHosts::add`] is one short write of one line; it can only ever add a pin, never remove one.
/// - Any read error is returned, never treated as "no hosts known": the connect path then refuses the connection
///   (`Error::KnownHosts`). Only a file that does not exist at all counts as empty, as in OpenSSH.
/// - Writers serialise on the sidecar lock, which is never renamed or deleted, so a waiting `add` always opens the file
///   a finished removal left behind (KEY_MANAGER_R1 B1).
/// - OpenSSH takes no locks. A host line `ssh` appends (accept-new, "yes" to the first-use question) while a removal
///   runs is detected by re-reading the file just before the rename (the removal then refuses, nothing changes); a
///   few-microsecond window between that check and the rename remains, the same window `ssh-keygen -R` has against
///   `ssh`. A line written by another tool inside that window is lost: usually a host line (the host is back to first
///   use), but in principle also a just-added `@revoked` line or a just-made removal by another tool. MyXterm itself
///   never loses a line this way: its own writers serialise on the sidecar lock.
static WRITERS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// How long a writer waits for another process's sidecar lock before it gives up with a clear error.
const LOCK_WAIT: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(1500)
} else {
    std::time::Duration::from_secs(10)
};

/// Hard cap on a known_hosts file we read (bounded everything). 10k hosts with three keys each is about 3 MiB.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// SHA-1 output size, which is also the salt size OpenSSH writes.
const HASH_LEN: usize = 20;

/// A server's public host key.
#[derive(Clone, PartialEq, Eq)]
pub struct HostKey(PublicKey);

impl HostKey {
    pub(crate) fn new(key: PublicKey) -> HostKey {
        // Comments never take part in comparisons or in what we write.
        HostKey(PublicKey::new(key.key_data().clone(), ""))
    }

    pub(crate) fn public(&self) -> &PublicKey {
        &self.0
    }

    /// Parses `"<algorithm> <base64>"` (an optional trailing comment is ignored).
    pub fn from_openssh(text: &str) -> Result<HostKey, String> {
        let mut it = text.split_whitespace();
        let (Some(alg), Some(b64)) = (it.next(), it.next()) else {
            return Err("expected \"<algorithm> <base64>\"".into());
        };
        parse_key(alg, b64).map(HostKey::new)
    }

    /// `SHA256:<base64>`, exactly as OpenSSH prints it.
    pub fn fingerprint(&self) -> String {
        self.0.fingerprint(HashAlg::Sha256).to_string()
    }

    /// Key algorithm name, for example `ssh-ed25519` or `ssh-rsa`.
    pub fn algorithm(&self) -> String {
        self.0.algorithm().as_str().to_string()
    }

    /// `"<algorithm> <base64>"`.
    pub fn to_openssh(&self) -> String {
        self.openssh_text().unwrap_or_default()
    }

    fn openssh_text(&self) -> io::Result<String> {
        self.0
            .to_openssh()
            .map(|s| s.trim().to_string())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
    }
}

/// A pinned host key (AI-agent grants, review R2-M4): the public key itself, compared on key data; the fingerprint is
/// only for display.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HostKeyPin(HostKey);

impl HostKeyPin {
    pub fn new(key: HostKey) -> HostKeyPin {
        HostKeyPin(key)
    }

    /// Parses `"<algorithm> <base64>"`.
    pub fn from_openssh(text: &str) -> Result<HostKeyPin, String> {
        HostKey::from_openssh(text).map(HostKeyPin)
    }

    pub fn key(&self) -> &HostKey {
        &self.0
    }

    pub fn fingerprint(&self) -> String {
        self.0.fingerprint()
    }

    pub(crate) fn matches(&self, presented: &HostKey) -> bool {
        self.0 == *presented
    }

    /// The host-key algorithms to offer for this pin, and nothing else: a server with several keys then presents the
    /// pinned one whatever known_hosts says. RSA: SHA-2 signatures, plus `ssh-rsa` only with the hop's legacy switch.
    pub(crate) fn algorithms(&self, ssh_rsa: bool) -> Vec<Algorithm> {
        match self.0.public().algorithm() {
            Algorithm::Rsa { .. } => {
                let mut v = vec![
                    Algorithm::Rsa {
                        hash: Some(HashAlg::Sha512),
                    },
                    Algorithm::Rsa {
                        hash: Some(HashAlg::Sha256),
                    },
                ];
                if ssh_rsa {
                    v.push(Algorithm::Rsa { hash: None });
                }
                v
            }
            other => vec![other],
        }
    }
}

impl fmt::Debug for HostKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HostKey({} {})", self.algorithm(), self.fingerprint())
    }
}

/// Result of looking a presented host key up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyCheck {
    /// A plain entry for this host carries exactly this key.
    Known,
    /// Nothing is recorded for this host. Carries the presented key's SHA256 fingerprint.
    Unknown(String),
    /// The host has recorded keys and none of them is the presented one. Always refused.
    Changed {
        /// Fingerprint of the recorded key (one of the same algorithm when there is one).
        expected: String,
        /// Type of that recorded key (`ssh-ed25519`).
        algorithm: String,
        /// Fingerprint of the key the server presented.
        got: String,
        /// 1-based line of the recorded key.
        line: usize,
    },
    /// The presented key is listed under `@revoked` for this host. Always refused.
    Revoked(String),
    /// No plain key is recorded, and an `@cert-authority` line covers the host ([`KnownHosts::authority_line`]): it
    /// should have proved itself with a certificate. Not a first use like [`HostKeyCheck::Unknown`]. Carries the presented
    /// key's fingerprint.
    NotCertified(String),
    /// A recorded entry for this host (plain or `@revoked`) has a key this build cannot read, so the presented key cannot
    /// be compared with it. Always refused, like Changed: the host is pinned, it is not a first use.
    Unverifiable {
        /// Fingerprint of the presented key.
        got: String,
        /// 1-based line of the unreadable entry.
        line: usize,
        reason: String,
    },
}

/// What [`KnownHosts::add`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddOutcome {
    /// The line was appended.
    Added,
    /// The exact key is already recorded for this host; nothing was written.
    AlreadyKnown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker {
    None,
    CertAuthority,
    Revoked,
}

#[derive(Debug, Clone)]
struct Pattern {
    negated: bool,
    /// Lower-cased.
    text: String,
}

#[derive(Debug, Clone)]
enum Hosts {
    Patterns(Vec<Pattern>),
    Hashed { salt: Vec<u8>, hash: Vec<u8> },
}

#[derive(Debug, Clone)]
struct Entry {
    /// Index in [`KnownHosts::files`].
    file: usize,
    line: usize,
    marker: Marker,
    hosts: Hosts,
    /// `Err(reason)`: the host field is valid but the key can't be used. The entry still pins its host.
    key: Result<PublicKey, String>,
}

impl Entry {
    fn usable(&self) -> Option<&PublicKey> {
        self.key.as_ref().ok()
    }
}

/// A line that was not used, with the reason (shown in a known-hosts manager; never contains key material).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedLine {
    pub line: usize,
    pub reason: String,
}

/// What an `@revoked` line for the host says.
enum Revocation {
    /// This key (fingerprint) is revoked.
    Key(String),
    Unreadable {
        line: usize,
        reason: String,
    },
}

/// Parsed known_hosts data (possibly from several files, in order).
#[derive(Debug, Clone, Default)]
pub struct KnownHosts {
    entries: Vec<Entry>,
    /// The files the entries came from (empty for parsed text).
    files: Vec<PathBuf>,
    skipped: Vec<SkippedLine>,
}

/// The name OpenSSH looks up: `host` on port 22, `[host]:port` otherwise. Host names compare case-insensitively.
pub fn lookup_name(host: &str, port: u16) -> String {
    let host = host.to_ascii_lowercase();
    if port == 22 {
        host
    } else {
        format!("[{host}]:{port}")
    }
}

/// The names a marker line may cover a host by: its [`lookup_name`] and, on another port than 22, the bare host name too,
/// as OpenSSH looks again "without port identifier". One rule for `@cert-authority` and `@revoked`, everywhere (R1 M1, S5).
/// Plain keys are looked up by the first name only.
fn marker_names(name: &str) -> impl Iterator<Item = &str> + Clone {
    let bare = name
        .strip_prefix('[')
        .and_then(|n| n.rsplit_once("]:"))
        .map(|(host, _)| host);
    std::iter::once(name).chain(bare)
}

fn parse_key(alg: &str, b64: &str) -> Result<PublicKey, String> {
    let key = russh::keys::parse_public_key_base64(b64).map_err(|e| format!("bad key: {e}"))?;
    // The type field must agree with the blob, or a line could claim one algorithm and carry another.
    if key.algorithm().as_str() != alg {
        return Err(format!(
            "key type field `{alg}` does not match the key blob `{}`",
            key.algorithm().as_str()
        ));
    }
    Ok(key)
}

fn parse_hosts(field: &str) -> Result<Hosts, String> {
    if let Some(rest) = field.strip_prefix("|1|") {
        let (salt, hash) = rest.split_once('|').ok_or("hashed entry without hash")?;
        let salt = BASE64
            .decode(salt.as_bytes())
            .map_err(|_| "hashed entry: bad salt")?;
        let hash = BASE64
            .decode(hash.as_bytes())
            .map_err(|_| "hashed entry: bad hash")?;
        if hash.len() != HASH_LEN || salt.is_empty() {
            return Err("hashed entry: wrong length".into());
        }
        return Ok(Hosts::Hashed { salt, hash });
    }
    if field.starts_with('|') {
        return Err("unsupported hash format".into());
    }
    let patterns: Vec<Pattern> = field
        .split(',')
        .filter(|p| !p.is_empty())
        .map(|p| match p.strip_prefix('!') {
            Some(rest) => Pattern {
                negated: true,
                text: rest.to_ascii_lowercase(),
            },
            None => Pattern {
                negated: false,
                text: p.to_ascii_lowercase(),
            },
        })
        .collect();
    if patterns.is_empty() {
        return Err("empty host field".into());
    }
    Ok(Hosts::Patterns(patterns))
}

/// OpenSSH `match_pattern`: `*` matches any run (including empty), `?` exactly one character. Inputs are lower-cased.
pub(crate) fn wildcard_match(name: &[u8], pattern: &[u8]) -> bool {
    let (mut n, mut p) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, n));
                p += 1;
            }
            Some(&c) if c == b'?' || c == name[n] => {
                n += 1;
                p += 1;
            }
            _ => match star {
                Some((sp, sn)) => {
                    p = sp + 1;
                    n = sn + 1;
                    star = Some((sp, sn + 1));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

fn hashed_match(name: &str, salt: &[u8], hash: &[u8]) -> bool {
    let Ok(mut mac) = <Hmac<Sha1> as KeyInit>::new_from_slice(salt) else {
        return false;
    };
    mac.update(name.as_bytes());
    // Constant-time comparison.
    mac.verify_slice(hash).is_ok()
}

impl Hosts {
    /// OpenSSH `match_hostname` semantics: a matching negated pattern excludes the line even if another pattern matches.
    fn matches(&self, name: &str) -> bool {
        match self {
            Hosts::Hashed { salt, hash } => hashed_match(name, salt, hash),
            Hosts::Patterns(patterns) => {
                let mut positive = false;
                for p in patterns {
                    if wildcard_match(name.as_bytes(), p.text.as_bytes()) {
                        if p.negated {
                            return false;
                        }
                        positive = true;
                    }
                }
                positive
            }
        }
    }
}

impl KnownHosts {
    /// Parses known_hosts text. Never fails: unusable lines are listed in [`KnownHosts::skipped_lines`].
    pub fn parse(text: &str) -> KnownHosts {
        let mut kh = KnownHosts::default();
        kh.extend_from(text, 0);
        kh
    }

    fn extend_from(&mut self, text: &str, file: usize) {
        // Notepad writes a BOM; `trim` does not remove U+FEFF, and the first host would then never match.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        for (idx, raw) in text.lines().enumerate() {
            let line = idx + 1;
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            match Self::parse_line(trimmed, line) {
                Ok(mut entry) => {
                    entry.file = file;
                    if let Err(reason) = &entry.key {
                        self.skipped.push(SkippedLine {
                            line,
                            reason: format!("{reason} (the host stays pinned)"),
                        });
                    }
                    self.entries.push(entry);
                }
                Err(reason) => self.skipped.push(SkippedLine { line, reason }),
            }
        }
    }

    fn parse_line(text: &str, line: usize) -> Result<Entry, String> {
        let mut fields = text.split_whitespace();
        let mut first = fields.next().ok_or("empty line")?;
        let marker = if first.starts_with('@') {
            let m = match first {
                "@cert-authority" => Marker::CertAuthority,
                "@revoked" => Marker::Revoked,
                other => return Err(format!("unknown marker `{other}`")),
            };
            first = fields.next().ok_or("marker without host field")?;
            m
        } else {
            Marker::None
        };
        let hosts = parse_hosts(first)?;
        let key = match (fields.next(), fields.next()) {
            (Some(alg), Some(b64)) => parse_key(alg, b64),
            (Some(_), None) => Err("missing key".to_string()),
            _ => Err("missing key type".to_string()),
        };
        Ok(Entry {
            file: 0,
            line,
            marker,
            hosts,
            key,
        })
    }

    /// Loads and concatenates the given files in order. A missing file counts as empty; any other I/O error is returned.
    pub fn load(paths: &[PathBuf]) -> io::Result<KnownHosts> {
        let mut kh = KnownHosts::default();
        for (file, path) in paths.iter().enumerate() {
            kh.files.push(path.clone());
            match read_bounded(path) {
                Ok(text) => kh.extend_from(&text, file),
                Err(e) if truly_absent(path, &e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(kh)
    }

    /// Lines that were skipped (malformed, unsupported key types, unknown markers).
    pub fn skipped_lines(&self) -> &[SkippedLine] {
        &self.skipped
    }

    /// Number of entries with a usable key.
    pub fn len(&self) -> usize {
        self.entries.iter().filter(|e| e.usable().is_some()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Looks the presented key up for `host:port`.
    pub fn check(&self, host: &str, port: u16, key: &HostKey) -> HostKeyCheck {
        self.check_name(&lookup_name(host, port), key)
    }

    /// [`KnownHosts::check`] for a name already in [`lookup_name`] form.
    fn check_name(&self, name: &str, key: &HostKey) -> HostKeyCheck {
        let got = key.fingerprint();
        let presented = key.public().key_data();
        let same = |e: &&Entry| e.usable().is_some_and(|k| k.key_data() == presented);
        match self.revoked(name, &[presented]) {
            Some(Revocation::Key(_)) => return HostKeyCheck::Revoked(got),
            Some(Revocation::Unreadable { line, reason }) => {
                return HostKeyCheck::Unverifiable { got, line, reason };
            }
            None => {}
        }
        let plain: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| e.marker == Marker::None && e.hosts.matches(name))
            .collect();
        if plain.iter().any(same) {
            return HostKeyCheck::Known;
        }
        // Any recorded plain key for this host that differs is a change, whatever its algorithm: a MITM must not be able to
        // turn a hard stop into a first-use question by presenting another key type. Callers order host-key algorithms so
        // that a genuine server presents a type we already know (see `known_algorithms`), as OpenSSH does.
        let usable: Vec<(&&Entry, &PublicKey)> = plain
            .iter()
            .filter_map(|e| e.usable().map(|k| (e, k)))
            .collect();
        let same_alg = usable
            .iter()
            .find(|(_, k)| k.algorithm().as_str() == key.public().algorithm().as_str());
        if let Some((e, k)) = same_alg.or(usable.first()) {
            return HostKeyCheck::Changed {
                expected: HostKey::new((*k).clone()).fingerprint(),
                algorithm: k.algorithm().as_str().to_string(),
                got,
                line: e.line,
            };
        }
        if let Some(e) = plain.iter().find(|e| e.usable().is_none()) {
            return HostKeyCheck::Unverifiable {
                got,
                line: e.line,
                reason: e.key.clone().err().unwrap_or_default(),
            };
        }
        if self.marked(Marker::CertAuthority, name).next().is_some() {
            return HostKeyCheck::NotCertified(got);
        }
        HostKeyCheck::Unknown(got)
    }

    /// The marker lines that cover the host `name` stands for ([`marker_names`]).
    fn marked<'a>(&'a self, marker: Marker, name: &'a str) -> impl Iterator<Item = &'a Entry> {
        let names = marker_names(name);
        self.entries
            .iter()
            .filter(move |e| e.marker == marker && names.clone().any(|n| e.hosts.matches(n)))
    }

    /// Whether one of `keys` is `@revoked` for the host. An unreadable `@revoked` line might be revoking exactly one of
    /// them: the caller fails closed.
    fn revoked(&self, name: &str, keys: &[&KeyData]) -> Option<Revocation> {
        let mut unreadable = None;
        for e in self.marked(Marker::Revoked, name) {
            match &e.key {
                Ok(k) => {
                    if let Some(hit) = keys.iter().find(|x| **x == k.key_data()) {
                        return Some(Revocation::Key(fingerprint(hit)));
                    }
                }
                Err(reason) => {
                    unreadable.get_or_insert(Revocation::Unreadable {
                        line: e.line,
                        reason: reason.clone(),
                    });
                }
            }
        }
        unreadable
    }

    fn at(&self, e: &Entry) -> HostsLine {
        HostsLine {
            path: self.files.get(e.file).cloned().unwrap_or_default(),
            line: e.line,
        }
    }

    /// The `@cert-authority` line that covers `host:port`, if any, and whether its key can be read: a readable one before
    /// an unreadable one. **The** rule for "this host is under an authority" (R1 M1).
    pub fn authority_line(&self, host: &str, port: u16) -> Option<(HostsLine, bool)> {
        let name = lookup_name(host, port);
        let lines: Vec<&Entry> = self.marked(Marker::CertAuthority, &name).collect();
        lines
            .iter()
            .find(|e| e.usable().is_some())
            .map(|e| (self.at(e), true))
            .or_else(|| lines.first().map(|e| (self.at(e), false)))
    }

    /// Whether `cert`, presented by `host:port`, proves the host at the time `now` (seconds since 1970). In this order,
    /// the first that fails decides: nothing `@revoked` (the certified key or the authority's), an `@cert-authority` line
    /// for the host with exactly the signing key, then the certificate itself ([`check_host_certificate`]). A signature
    /// that is wrong or can't be checked refuses only for an authority named here (R1 M5).
    pub(crate) fn check_certificate(
        &self,
        host: &str,
        port: u16,
        cert: &Certificate,
        now: u64,
    ) -> HostCertCheck {
        let name = lookup_name(host, port);
        let ca = cert.signature_key();
        match self.revoked(&name, &[cert.public_key(), ca]) {
            Some(Revocation::Key(fp)) => return HostCertCheck::Revoked(fp),
            Some(Revocation::Unreadable { line, reason }) => {
                return HostCertCheck::Unverifiable { line, reason };
            }
            None => {}
        }
        let Some(line) = self
            .marked(Marker::CertAuthority, &name)
            .find(|e| e.usable().is_some_and(|k| k.key_data() == ca))
        else {
            return HostCertCheck::Unusable(CertProblem::OtherAuthority {
                fingerprint: fingerprint(ca),
            });
        };
        match check_host_certificate(cert, host, now) {
            Ok(exact_name) => HostCertCheck::Trusted {
                line: self.at(line),
                exact_name,
            },
            Err(why) => why,
        }
    }

    /// Algorithms of the plain keys recorded for `host:port`, in file order, without duplicates.
    pub fn known_algorithms(&self, host: &str, port: u16) -> Vec<Algorithm> {
        let name = lookup_name(host, port);
        let mut out: Vec<Algorithm> = Vec::new();
        for e in &self.entries {
            if e.marker == Marker::None
                && let Some(k) = e.usable()
                && e.hosts.matches(&name)
            {
                let alg = k.algorithm();
                if !out.contains(&alg) {
                    out.push(alg);
                }
            }
        }
        out
    }

    /// Records `host:port key` in the known_hosts file at `path`, the way OpenSSH does: one appended line (the file is
    /// opened for append, so a symlinked file is followed and its other lines, owner and ACLs are untouched), then fsync.
    /// With `hashed`, the host is written as `|1|salt|hash`. Creates the file (mode 0600 on Unix) if missing; the parent
    /// directory must exist.
    ///
    /// Refuses unless the host is currently **unknown** for this key, re-checked under the writers' lock: a recorded
    /// different key (Changed), `@revoked`, `@cert-authority` ([`KnownHosts::add_under_authority`] is the other call) or
    /// an unreadable entry for the host is an error, so this can
    /// never turn a hard stop into Known. The exact key already recorded is [`AddOutcome::AlreadyKnown`]. Writers in this
    /// process are serialised, and other MyXterm processes wait on the sidecar lock file (OpenSSH itself does not lock).
    /// known_hosts itself is never locked, so readers are never blocked.
    ///
    /// This is a separate, explicit call on purpose: connecting never writes to known_hosts by itself. Replacing a changed
    /// key is a different operation: [`KnownHosts::replace`].
    pub fn add(
        path: &Path,
        host: &str,
        port: u16,
        key: &HostKey,
        hashed: bool,
    ) -> io::Result<AddOutcome> {
        Self::append(path, host, port, key, hashed, false)
    }

    /// [`KnownHosts::add`] for a host under an `@cert-authority` line that didn't present a certificate of it. From then on
    /// the plain key alone vouches for this host. Only after a person read the warning and chose to save
    /// ([`crate::AuthorityGap`], R1 S4); every other refusal of `add` stays.
    pub fn add_under_authority(
        path: &Path,
        host: &str,
        port: u16,
        key: &HostKey,
        hashed: bool,
    ) -> io::Result<AddOutcome> {
        Self::append(path, host, port, key, hashed, true)
    }

    fn append(
        path: &Path,
        host: &str,
        port: u16,
        key: &HostKey,
        hashed: bool,
        under_authority: bool,
    ) -> io::Result<AddOutcome> {
        validate_host_for_entry(host)?;
        let name = lookup_name(host, port);
        let entry = format!("{}\n", entry_text(name, key, hashed)?);

        let real = resolve_target(path)?;
        let _lock = WriteLock::acquire(&real)?;
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = opts.open(&real)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "known_hosts is not a regular file",
            ));
        }
        let existing = read_text(&mut file)?;
        match KnownHosts::parse(&existing).check(host, port, key) {
            HostKeyCheck::Unknown(_) => {}
            HostKeyCheck::NotCertified(_) if under_authority => {}
            HostKeyCheck::Known => return Ok(AddOutcome::AlreadyKnown),
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("refusing to add: the host is not unknown ({other:?})"),
                ));
            }
        }
        let mut line = String::with_capacity(entry.len() + 1);
        if !existing.is_empty() && !existing.ends_with('\n') {
            line.push('\n');
        }
        line.push_str(&entry);
        // One write of one short line, as OpenSSH does; O_APPEND puts it at the current end even if another writer ran.
        file.write_all(line.as_bytes())?;
        file.sync_all()?;
        Ok(AddOutcome::Added)
    }
}

/// What [`KnownHosts::bring_over`] did, in lines of the other file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BroughtOver {
    pub added: usize,
    /// Added, too: `@cert-authority` lines. One of them speaks for every host it names, often for all.
    pub authorities: usize,
    /// The same line is here already.
    pub already: usize,
    /// This file has another key for the host, or the two can't be compared (hashed names). Not taken.
    pub left_out: usize,
    /// Not a line this build can use.
    pub unusable: usize,
}

impl KnownHosts {
    /// Adds the lines of another known_hosts file, which the user picked, to the one at `path` (MAS-001, review M9: a
    /// new MyXterm must not ask about every host again, or people learn to say yes without looking).
    ///
    /// It never changes what is recorded here: a host that has another key in this file stays as it is and is counted.
    /// `@revoked` and `@cert-authority` lines come over like the others. Same lock and same single append as
    /// [`KnownHosts::add`].
    pub fn bring_over(path: &Path, other: &Path) -> io::Result<BroughtOver> {
        let text = read_bounded(other)?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let real = resolve_target(path)?;
        let _lock = WriteLock::acquire(&real)?;
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = opts.open(&real)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "known_hosts is not a regular file",
            ));
        }
        let existing = read_text(&mut file)?;
        let here = KnownHosts::parse(&existing);
        // Marker, hosts and key; the comment at the end says nothing.
        let same = |l: &str| {
            let n = if l.starts_with('@') { 4 } else { 3 };
            (l.split_whitespace().take(n).collect::<Vec<_>>()).join(" ")
        };
        let mut lines: std::collections::HashSet<String> =
            existing.lines().map(|l| same(l.trim())).collect();
        let mut done = BroughtOver::default();
        let mut out = String::new();
        if !existing.is_empty() && !existing.ends_with('\n') {
            out.push('\n');
        }
        for (i, raw) in text.lines().enumerate() {
            let raw = raw.trim();
            if raw.is_empty() || raw.starts_with('#') {
                continue;
            }
            let entry = match Self::parse_line(raw, i + 1) {
                Ok(e) if e.usable().is_some() => e,
                _ => {
                    done.unusable += 1;
                    continue;
                }
            };
            if !lines.insert(same(raw)) {
                done.already += 1;
            } else if entry.marker == Marker::None && here.entries.iter().any(|e| e.clashes(&entry))
            {
                done.left_out += 1;
            } else {
                out.push_str(raw);
                out.push('\n');
                match entry.marker {
                    Marker::CertAuthority => done.authorities += 1,
                    Marker::None | Marker::Revoked => done.added += 1,
                }
            }
        }
        if done.added + done.authorities > 0 {
            file.write_all(out.as_bytes())?;
            file.sync_all()?;
        }
        Ok(done)
    }
}

impl Entry {
    /// Could a host that this entry pins get a second, different key from `other`? Yes also when that can't be known.
    fn clashes(&self, other: &Entry) -> bool {
        if self.marker == Marker::CertAuthority || self.usable() == other.usable() {
            return false;
        }
        let literal = |h: &Hosts| match h {
            Hosts::Patterns(p) if p.iter().all(|p| !p.negated && !p.text.contains(['*', '?'])) => {
                Some(p.iter().map(|p| p.text.clone()).collect::<Vec<_>>())
            }
            _ => None,
        };
        match (literal(&self.hosts), literal(&other.hosts)) {
            (Some(names), _) if names.iter().any(|n| other.hosts.matches(n)) => true,
            (_, Some(names)) if names.iter().any(|n| self.hosts.matches(n)) => true,
            (None, None) => true,
            _ => false,
        }
    }
}

/// `<host field> <algorithm> <base64>`, without a line end; the host field is hashed on request.
fn entry_text(name: String, key: &HostKey, hashed: bool) -> io::Result<String> {
    let host_field = if hashed {
        let mut salt = [0u8; HASH_LEN];
        getrandom::fill(&mut salt).map_err(|e| io::Error::other(e.to_string()))?;
        let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(&salt)
            .map_err(|e| io::Error::other(e.to_string()))?;
        mac.update(name.as_bytes());
        let hash = mac.finalize().into_bytes();
        format!("|1|{}|{}", BASE64.encode(&salt), BASE64.encode(&hash))
    } else {
        name
    };
    Ok(format!("{host_field} {}", key.openssh_text()?))
}

// ---------------------------------------------------------------------------------------------------------------------
// Replacing a changed host key (SSH-004, HOST_KEY_REPLACE_R1 M1)
// ---------------------------------------------------------------------------------------------------------------------

/// Why a changed key can't be replaced here. The card shows it before the user confirms anything; the file is untouched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplaceRefusal {
    /// The host name can't be written as a literal known_hosts entry.
    InvalidHost,
    /// A line with a marker (`@cert-authority`, `@revoked` or one this build doesn't know) applies to the host: a plain
    /// key under it would undo an administrator's decision.
    Marker { path: PathBuf, line: usize },
    /// A line that matches the host has a wildcard or a negation: it speaks for hosts nobody looked at.
    Pattern { path: PathBuf, line: usize },
    /// The recorded keys are in more than one file, or in one that isn't the file MyXterm writes.
    OtherFile { path: PathBuf, line: usize },
    /// The file, or its folder, can't be written (or its owner can't be kept).
    ReadOnly { path: PathBuf },
    /// The recorded lines for the host aren't the ones that were shown any more.
    FileChanged,
    /// The host's check for this key isn't `Changed` (any more): there is nothing to replace.
    NotChanged,
}

impl fmt::Display for ReplaceRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReplaceRefusal::InvalidHost => {
                write!(f, "host name is not a literal host for a known_hosts entry")
            }
            ReplaceRefusal::Marker { path, line } => write!(
                f,
                "{} line {line} is a marker line (@cert-authority, @revoked) for this host",
                path.display()
            ),
            ReplaceRefusal::Pattern { path, line } => write!(
                f,
                "{} line {line} matches this host with a wildcard or a negation",
                path.display()
            ),
            ReplaceRefusal::OtherFile { path, line } => write!(
                f,
                "{} line {line} also records this host, and MyXterm doesn't write that file",
                path.display()
            ),
            ReplaceRefusal::ReadOnly { path } => {
                write!(f, "{} can't be written", path.display())
            }
            ReplaceRefusal::FileChanged => {
                write!(
                    f,
                    "known_hosts changed since it was shown; nothing was replaced"
                )
            }
            ReplaceRefusal::NotChanged => {
                write!(f, "the host's recorded key is not a changed one")
            }
        }
    }
}

/// A failed [`KnownHosts::replace`] or [`KnownHosts::plan_replace`]. known_hosts holds what it held before.
#[derive(Debug, thiserror::Error)]
pub enum ReplaceError {
    #[error("{0}")]
    Refused(ReplaceRefusal),
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl From<ReplaceRefusal> for ReplaceError {
    fn from(r: ReplaceRefusal) -> ReplaceError {
        ReplaceError::Refused(r)
    }
}

/// What [`KnownHosts::replace`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceOutcome {
    /// The old lines are gone and the presented key is recorded.
    Replaced,
    /// Exactly this key is already recorded for the host (another tab replaced it first); nothing was written.
    AlreadyKnown,
}

/// One recorded line for the host, as the card shows it before a replace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplaceLine {
    /// 1-based.
    pub line: usize,
    /// Key algorithm and SHA-256 fingerprint, or why the key can't be read.
    pub key: Result<(String, String), String>,
    pub hashed: bool,
    /// The other names on the line (display-safe). They stay, with this line's key.
    pub others: Vec<String>,
}

/// What a replace would do, found by reading only (HOST_KEY_REPLACE_R1 M8): shown on the card before the user confirms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacePlan {
    /// The file that is rewritten.
    pub path: PathBuf,
    /// Lines that go completely.
    pub removed: Vec<ReplaceLine>,
    /// Lines that lose only this host's name.
    pub rewritten: Vec<ReplaceLine>,
    /// Lines for this host whose key can't be read: not touched.
    pub kept: Vec<ReplaceLine>,
    /// Exactly the lines [`KnownHosts::replace`] may change (`removed` and `rewritten`).
    pub seen: Vec<LineRef>,
}

/// The lines of one file that apply to a host, checked against the replace rules.
struct HostLines {
    /// Plain lines with a readable key: 1-based line, the entry's index in the parsed file.
    readable: Vec<LineRef>,
    entries: Vec<Entry>,
    kept: Vec<Entry>,
}

fn is_pattern(p: &Pattern) -> bool {
    p.negated || p.text.contains(['*', '?'])
}

fn body_of(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// The lines of `text` that apply to `name`, or why no key may be replaced under them: any marker line for the host
/// (unknown markers included), any wildcard or negation line that matches it.
fn host_lines(text: &str, path: &Path, name: &str) -> Result<HostLines, ReplaceRefusal> {
    let raw: Vec<&str> = body_of(text).lines().collect();
    for (i, l) in raw.iter().enumerate() {
        let l = l.trim();
        if l.starts_with('@')
            && let Some(field) = l.split_whitespace().nth(1)
            && parse_hosts(field).is_ok_and(|h| marker_names(name).any(|n| h.matches(n)))
        {
            return Err(ReplaceRefusal::Marker {
                path: path.to_path_buf(),
                line: i + 1,
            });
        }
    }
    let mut out = HostLines {
        readable: Vec::new(),
        entries: Vec::new(),
        kept: Vec::new(),
    };
    for e in KnownHosts::parse(text).entries {
        if !e.hosts.matches(name) {
            continue;
        }
        if matches!(&e.hosts, Hosts::Patterns(p) if p.iter().any(is_pattern)) {
            return Err(ReplaceRefusal::Pattern {
                path: path.to_path_buf(),
                line: e.line,
            });
        }
        if e.usable().is_some() {
            out.readable.push(LineRef {
                line: e.line,
                text: raw
                    .get(e.line - 1)
                    .map(|l| l.trim().to_string())
                    .unwrap_or_default(),
            });
            out.entries.push(e);
        } else {
            out.kept.push(e);
        }
    }
    Ok(out)
}

/// `seg` (one line with its line end) without the name `name` in its host field; every other byte is kept. `None`: no
/// other name is on the line, so the whole line goes.
fn without_name(seg: &str, name: &str) -> Option<String> {
    let start = seg.len() - seg.trim_start().len();
    let field = seg[start..].split_whitespace().next()?;
    if field.starts_with('|') {
        return None;
    }
    let rest: Vec<&str> = field
        .split(',')
        .filter(|t| t.to_ascii_lowercase() != name)
        .collect();
    if rest.iter().all(|t| t.is_empty()) {
        return None;
    }
    Some(format!(
        "{}{}{}",
        &seg[..start],
        rest.join(","),
        &seg[start + field.len()..]
    ))
}

/// The same verdict, whatever line it was found on (line numbers move when a line goes).
fn same_verdict(a: &HostKeyCheck, b: &HostKeyCheck) -> bool {
    use HostKeyCheck::*;
    match (a, b) {
        (
            Changed {
                expected: x,
                got: g,
                ..
            },
            Changed {
                expected: y,
                got: h,
                ..
            },
        ) => x == y && g == h,
        (
            Unverifiable {
                got: g, reason: r, ..
            },
            Unverifiable {
                got: h, reason: s, ..
            },
        ) => g == h && r == s,
        _ => a == b,
    }
}

/// The new file content, checked before anything is written (M1): the presented key is Known, every old key is not,
/// only the `seen` lines differ plus one new line, and every other name on a rewritten line keeps its verdict.
fn replaced_text(
    text: &str,
    name: &str,
    lines: &HostLines,
    key: &HostKey,
    hashed: bool,
) -> Result<String, ReplaceError> {
    let internal = |what: &str| {
        ReplaceError::Io(io::Error::other(format!(
            "replacing the host key would {what}; nothing was changed"
        )))
    };
    let body = body_of(text);
    let bom = &text[..text.len() - body.len()];
    let segments: Vec<&str> = body.split_inclusive('\n').collect();
    let hashed = hashed
        || lines
            .entries
            .iter()
            .any(|e| matches!(e.hosts, Hosts::Hashed { .. }));
    let entry = entry_text(name.to_string(), key, hashed)?;
    let first = lines.readable.first().ok_or(ReplaceRefusal::NotChanged)?;
    let eol_of = |seg: &str| {
        if seg.ends_with("\r\n") {
            "\r\n"
        } else if seg.ends_with('\n') {
            "\n"
        } else {
            ""
        }
    };
    let mut out = String::with_capacity(text.len() + entry.len() + 2);
    out.push_str(bom);
    let mut changed: Vec<String> = Vec::new();
    for (i, seg) in segments.iter().enumerate() {
        if !lines.readable.iter().any(|r| r.line == i + 1) {
            out.push_str(seg);
            continue;
        }
        let rest = without_name(seg, name);
        if first.line == i + 1 {
            // The new line stands where the first old one stood, with the same line end.
            let eol = match (eol_of(seg), &rest) {
                ("", Some(_)) => segments.first().map_or("\n", |s| match eol_of(s) {
                    "" => "\n",
                    e => e,
                }),
                (e, _) => e,
            };
            let line = format!("{entry}{eol}");
            out.push_str(&line);
            changed.push(line);
        }
        if let Some(rest) = rest {
            // What is left must still be a plain line of names: never a comment, a marker or a hash by accident.
            if rest.trim_start().starts_with(['#', '@', '|']) {
                return Err(internal("change the meaning of another line"));
            }
            out.push_str(&rest);
            changed.push(rest);
        }
    }

    let (old, new) = (KnownHosts::parse(text), KnownHosts::parse(&out));
    if new.check_name(name, key) != HostKeyCheck::Known {
        return Err(internal("not make the new key known"));
    }
    for e in &lines.entries {
        let Some(k) = e.usable() else { continue };
        let k = HostKey::new(k.clone());
        if !matches!(new.check_name(name, &k), HostKeyCheck::Changed { .. }) {
            return Err(internal("leave an old key trusted"));
        }
        if let Hosts::Patterns(names) = &e.hosts {
            for other in names.iter().filter(|p| p.text != name) {
                if !same_verdict(
                    &old.check_name(&other.text, &k),
                    &new.check_name(&other.text, &k),
                ) {
                    return Err(internal("change another host"));
                }
            }
        }
    }
    let mut untouched = segments
        .iter()
        .enumerate()
        .filter(|(i, _)| !lines.readable.iter().any(|r| r.line == i + 1))
        .map(|(_, s)| *s)
        .peekable();
    let mut changed = changed.iter().peekable();
    for seg in body_of(&out).split_inclusive('\n') {
        if changed.peek().is_some_and(|c| *c == seg) {
            changed.next();
        } else if untouched.peek() == Some(&seg) {
            untouched.next();
        } else {
            return Err(internal("change another line"));
        }
    }
    if changed.next().is_some() || untouched.next().is_some() {
        return Err(internal("lose a line"));
    }
    Ok(out)
}

/// Whether `real` can be rewritten beside itself with its owner kept: tried with an empty temporary file, removed at
/// once, so a read-only file or folder is found before the user confirms.
fn check_writable(real: &Path) -> Result<(), ReplaceError> {
    let refused = |_| {
        ReplaceError::Refused(ReplaceRefusal::ReadOnly {
            path: real.to_path_buf(),
        })
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(real)
        .map_err(refused)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(refused(io::Error::other("not a file")));
    }
    let (tmp, f) = create_temp(real).map_err(refused)?;
    let kept = keep_owner(&f, &meta);
    drop(f);
    let _ = std::fs::remove_file(&tmp);
    kept.map_err(refused)
}

impl KnownHosts {
    /// What replacing the changed key of `host:port` by `key` would do to `files` (the files the connection consulted;
    /// MyXterm writes only the first), or why it is refused. Reads only (besides a probe that the file can be written).
    /// Slow for large files: call it off the UI thread.
    pub fn plan_replace(
        files: &[PathBuf],
        host: &str,
        port: u16,
        key: &HostKey,
    ) -> Result<ReplacePlan, ReplaceError> {
        validate_host_for_entry(host).map_err(|_| ReplaceRefusal::InvalidHost)?;
        let name = lookup_name(host, port);
        let Some(path) = files.first() else {
            return Err(ReplaceRefusal::NotChanged.into());
        };
        // Every file's own rules first: a marker or a pattern anywhere refuses.
        let mut found = Vec::new();
        let mut own = String::new();
        for (i, f) in files.iter().enumerate() {
            let text = match read_bounded(f) {
                Ok(t) => t,
                Err(e) if truly_absent(f, &e) => String::new(),
                Err(e) => return Err(e.into()),
            };
            found.push((f, host_lines(&text, f, &name)?));
            if i == 0 {
                own = text;
            }
        }
        if !matches!(
            KnownHosts::load(files)?.check(host, port, key),
            HostKeyCheck::Changed { .. }
        ) {
            return Err(ReplaceRefusal::NotChanged.into());
        }
        for (f, lines) in &found[1..] {
            if let Some(l) = lines.readable.first() {
                return Err(ReplaceRefusal::OtherFile {
                    path: f.to_path_buf(),
                    line: l.line,
                }
                .into());
            }
        }
        check_writable(&std::fs::canonicalize(path)?)?;
        let lines = found.swap_remove(0).1;
        // What `replace` would write, thrown away: whatever it refuses is said now, not after the user confirmed
        // (HOST_KEY_REPLACE_R2 F1).
        replaced_text(&own, &name, &lines, key, false)?;
        let view = |e: &Entry| ReplaceLine {
            line: e.line,
            key: e
                .key
                .as_ref()
                .map(|k| {
                    (
                        k.algorithm().as_str().to_string(),
                        k.fingerprint(HashAlg::Sha256).to_string(),
                    )
                })
                .map_err(|r| crate::keys::display_safe(r)),
            hashed: matches!(e.hosts, Hosts::Hashed { .. }),
            others: match &e.hosts {
                Hosts::Hashed { .. } => Vec::new(),
                Hosts::Patterns(p) => p
                    .iter()
                    .filter(|p| p.text != name)
                    .map(|p| crate::keys::display_safe(&p.text))
                    .collect(),
            },
        };
        let (rewritten, removed) = lines
            .entries
            .iter()
            .map(view)
            .partition(|l| !l.others.is_empty());
        Ok(ReplacePlan {
            path: path.clone(),
            removed,
            rewritten,
            kept: lines.kept.iter().map(view).collect(),
            seen: lines.readable,
        })
    }

    /// Replaces every readable plain key recorded for `host:port` by `key`, in one atomic write (HOST_KEY_REPLACE_R1
    /// M1). **The only function that may take a host out of `Changed`**, and only for the very key a failed handshake
    /// presented ([`crate::Error::HostKeyChanged`]), after a person compared and confirmed it.
    ///
    /// Everything is decided on a fresh read under the writers' lock. Nothing is written, and an error returned, unless:
    /// - the host's check for `key` is `Changed` (`Known`: [`ReplaceOutcome::AlreadyKnown`], nothing written);
    /// - no marker line of any kind and no wildcard or negation line matches the host;
    /// - the readable plain lines for the host are **exactly** `seen` (same numbers, same text): one added, removed or
    ///   edited since the user looked refuses;
    /// - the new content, parsed again, does what was shown and nothing else ([`replaced_text`]).
    ///
    /// A line with other names loses only this host's name; a line of its own goes. Lines whose key can't be read stay.
    /// The new line stands where the first old one stood, hashed if `hashed` or if a replaced line was. The previous
    /// content is saved as `<name>.old`, then the file is replaced as in [`remove_lines`].
    pub fn replace(
        path: &Path,
        host: &str,
        port: u16,
        seen: &[LineRef],
        key: &HostKey,
        hashed: bool,
    ) -> Result<ReplaceOutcome, ReplaceError> {
        validate_host_for_entry(host).map_err(|_| ReplaceRefusal::InvalidHost)?;
        let name = lookup_name(host, port);
        let real = std::fs::canonicalize(path)?;
        let _lock = WriteLock::acquire(&real)?;
        // Opened for writing too, though it is never written through: a read-only known_hosts stays untouched.
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&real)
            .map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                    ReplaceError::Refused(ReplaceRefusal::ReadOnly {
                        path: path.to_path_buf(),
                    })
                }
                _ => ReplaceError::Io(e),
            })?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "known_hosts is not a regular file",
            )
            .into());
        }
        let text = read_text(&mut file)?;
        drop(file);
        match KnownHosts::parse(&text).check_name(&name, key) {
            HostKeyCheck::Changed { .. } => {}
            HostKeyCheck::Known => return Ok(ReplaceOutcome::AlreadyKnown),
            HostKeyCheck::Unknown(_)
            | HostKeyCheck::Revoked(_)
            | HostKeyCheck::NotCertified(_)
            | HostKeyCheck::Unverifiable { .. } => return Err(ReplaceRefusal::NotChanged.into()),
        }
        let lines = host_lines(&text, path, &name)?;
        let mut seen = seen.to_vec();
        seen.sort_by_key(|l| l.line);
        if seen != lines.readable {
            return Err(ReplaceRefusal::FileChanged.into());
        }
        let out = replaced_text(&text, &name, &lines, key, hashed)?;
        replace_file(&real, &meta, text.as_bytes(), out.as_bytes()).map_err(|e| {
            // Only its last look at the file (OpenSSH appended a line meanwhile) reports this kind.
            if e.kind() == io::ErrorKind::InvalidData {
                ReplaceError::Refused(ReplaceRefusal::FileChanged)
            } else {
                ReplaceError::Io(e)
            }
        })?;
        Ok(ReplaceOutcome::Replaced)
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Known-hosts manager view and removal (SSH-014)
// ---------------------------------------------------------------------------------------------------------------------

/// The host side of a line, for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostsView {
    /// `|1|salt|hash`: the name can't be shown, only tested.
    Hashed,
    /// The patterns as written (lower-cased, display-safe, `!` kept for negations).
    Names(Vec<String>),
}

/// One usable line of a known_hosts file, as the manager lists it. Never contains anything secret.
#[derive(Debug, Clone)]
pub struct KnownHostLine {
    /// 1-based line number in its file.
    pub line: usize,
    /// `None`, `Some("@revoked")` or `Some("@cert-authority")`.
    pub marker: Option<&'static str>,
    pub hosts: HostsView,
    /// Key algorithm and SHA-256 fingerprint, or why the key can't be read (the line still pins its host).
    pub key: Result<(String, String), String>,
    /// `Err(reason)`: the manager offers no removal for this line.
    pub removable: Result<(), &'static str>,
    /// The line's text (trimmed), used to check that it did not change before removal. Not for display.
    text: String,
    matcher: Hosts,
}

impl KnownHostLine {
    /// Whether this line applies to `host` on `port` (hashed lines are tested by hashing the name, as OpenSSH does).
    pub fn matches(&self, host: &str, port: u16) -> bool {
        self.matcher.matches(&lookup_name(host, port))
    }

    /// Whether any written pattern contains `needle` (case-insensitive). Hashed lines never match a substring.
    pub fn contains(&self, needle: &str) -> bool {
        let needle = needle.to_ascii_lowercase();
        match &self.hosts {
            HostsView::Hashed => false,
            HostsView::Names(n) => n.iter().any(|h| h.contains(&needle)),
        }
    }

    /// What [`remove_lines`] needs to remove this line safely.
    pub fn removal(&self) -> LineRef {
        LineRef {
            line: self.line,
            text: self.text.clone(),
        }
    }
}

/// A line to remove, with the text it must still have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineRef {
    pub line: usize,
    text: String,
}

/// One known_hosts file as the manager shows it.
#[derive(Debug, Clone, Default)]
pub struct KnownHostsFile {
    pub path: PathBuf,
    pub lines: Vec<KnownHostLine>,
    /// Lines that could not be used at all (bad host field, unknown marker).
    pub skipped: Vec<SkippedLine>,
}

impl KnownHostsFile {
    /// Reads one file for the manager. A missing file is empty. Slow for large files (32 MiB cap): call it off the UI
    /// thread.
    pub fn load(path: &Path) -> io::Result<KnownHostsFile> {
        let text = match read_bounded(path) {
            Ok(t) => t,
            Err(e) if truly_absent(path, &e) => String::new(),
            Err(e) => return Err(e),
        };
        let kh = KnownHosts::parse(&text);
        let raw: Vec<&str> = text
            .strip_prefix('\u{feff}')
            .unwrap_or(&text)
            .lines()
            .collect();
        let lines = kh
            .entries
            .into_iter()
            .map(|e| {
                let marker = match e.marker {
                    Marker::None => None,
                    Marker::CertAuthority => Some("@cert-authority"),
                    Marker::Revoked => Some("@revoked"),
                };
                let hosts = match &e.hosts {
                    Hosts::Hashed { .. } => HostsView::Hashed,
                    Hosts::Patterns(p) => HostsView::Names(
                        p.iter()
                            .map(|p| {
                                let t = crate::keys::display_safe(&p.text);
                                if p.negated { format!("!{t}") } else { t }
                            })
                            .collect(),
                    ),
                };
                let removable = match e.marker {
                    Marker::None => Ok(()),
                    Marker::Revoked => Err("@revoked lines are edited by hand only"),
                    Marker::CertAuthority => Err("@cert-authority lines are edited by hand only"),
                };
                KnownHostLine {
                    line: e.line,
                    marker,
                    hosts,
                    key: e
                        .key
                        .as_ref()
                        .map(|k| {
                            (
                                k.algorithm().as_str().to_string(),
                                k.fingerprint(HashAlg::Sha256).to_string(),
                            )
                        })
                        .map_err(|r| crate::keys::display_safe(r)),
                    removable,
                    text: raw
                        .get(e.line - 1)
                        .map(|l| l.trim().to_string())
                        .unwrap_or_default(),
                    matcher: e.hosts,
                }
            })
            .collect();
        Ok(KnownHostsFile {
            path: path.to_path_buf(),
            lines,
            skipped: kh.skipped,
        })
    }

    /// The removable lines for `host:port`, as `ssh-keygen -R` would remove them (every plain line that applies).
    pub fn lines_for_host(&self, host: &str, port: u16) -> Vec<&KnownHostLine> {
        self.lines
            .iter()
            .filter(|l| l.removable.is_ok() && l.matches(host, port))
            .collect()
    }
}

/// `SHA256:…` of a key as SSH sends it; empty if it isn't one.
pub fn key_blob_fingerprint(blob: &[u8]) -> String {
    PublicKey::from_bytes(blob)
        .map(|k| k.fingerprint(HashAlg::Sha256).to_string())
        .unwrap_or_default()
}

/// What the person's own known_hosts files call the server with this key, as SSH sends keys (`blob`): the written names,
/// at most `max`, and whether there are hashed lines with it, whose name can't be read. Reads the files: not on the UI
/// thread.
pub fn names_of_key(paths: &[PathBuf], blob: &[u8], max: usize) -> (Vec<String>, bool) {
    let mut names = Vec::new();
    let mut hashed = false;
    let Ok(key) = PublicKey::from_bytes(blob) else {
        return (names, hashed);
    };
    let known = KnownHosts::load(paths).unwrap_or_default();
    let same = |e: &&Entry| {
        matches!(e.marker, Marker::None)
            && e.usable().is_some_and(|k| k.key_data() == key.key_data())
    };
    for e in known.entries.iter().filter(same) {
        match &e.hosts {
            Hosts::Hashed { .. } => hashed = true,
            Hosts::Patterns(p) => {
                for p in p.iter().filter(|p| !p.negated) {
                    let name = crate::keys::display_safe(&p.text);
                    if names.len() < max && !names.contains(&name) {
                        names.push(name);
                    }
                }
            }
        }
    }
    (names, hashed)
}

/// Removes the given lines from a known_hosts file.
///
/// Safety rules (KEY_MANAGER_R1 B1/B2): only plain lines (never `@revoked` or `@cert-authority`); every target line must
/// still have the text the caller saw (else nothing is changed: the file changed meanwhile); all other bytes are kept
/// exactly (BOM, CRLF, comments, a missing final newline). The previous content is saved as `<name>.old` first (the undo,
/// as OpenSSH does).
///
/// The new content goes to a fresh temporary file beside the real file, is flushed, and is renamed over it, under the
/// writers' sidecar lock (BUG-001): a reader opens either the old or the new complete file, never a partial, empty or
/// missing one, and known_hosts itself is never locked, so readers on Windows are never refused. A symlinked known_hosts
/// is resolved and its **target** is replaced (the link stays a link). The new file gets the old one's permission bits,
/// owner and group on Unix (if the owner can't be kept, nothing is changed); on Windows it gets the folder's inherited
/// ACL, as with `ssh-keygen -R`. Other hard links to the old file keep the old content. A read-only file is refused.
pub fn remove_lines(path: &Path, targets: &[LineRef]) -> io::Result<usize> {
    if targets.is_empty() {
        return Ok(0);
    }
    let real = std::fs::canonicalize(path)?;
    let _lock = WriteLock::acquire(&real)?;
    // Opened for writing too, though it is never written through: a read-only known_hosts stays untouched, as before.
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&real)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "known_hosts is not a regular file",
        ));
    }
    let text = read_text(&mut file)?;
    drop(file);
    let (bom, body) = match text.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", text.as_str()),
    };
    let segments: Vec<&str> = body.split_inclusive('\n').collect();
    for t in targets {
        let Some(seg) = t.line.checked_sub(1).and_then(|i| segments.get(i)) else {
            return Err(changed_error());
        };
        let seg = seg.trim();
        if seg != t.text || seg.is_empty() {
            return Err(changed_error());
        }
        if seg.starts_with('@') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "marker lines (@revoked, @cert-authority) are not removed here",
            ));
        }
    }
    let mut out = String::with_capacity(text.len());
    out.push_str(bom);
    let mut removed = 0;
    for (i, seg) in segments.iter().enumerate() {
        if targets.iter().any(|t| t.line == i + 1) {
            removed += 1;
        } else {
            out.push_str(seg);
        }
    }
    replace_file(&real, &meta, text.as_bytes(), out.as_bytes())?;
    Ok(removed)
}

fn changed_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "known_hosts changed since it was listed; nothing was removed (reload and try again)",
    )
}

/// The file a writer works on: `path` with every symlink resolved, so a symlinked known_hosts and its target share one
/// lock and the target is what gets written. A path that does not exist yet (the first `add`) resolves through its
/// folder; a dangling symlink is refused rather than guessed at.
fn resolve_target(path: &Path) -> io::Result<PathBuf> {
    match std::fs::canonicalize(path) {
        Ok(p) => Ok(p),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(path).is_ok() {
                // Either a dangling link, or the file appeared since (another writer's first add): resolve again.
                return match std::fs::canonicalize(path) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "known_hosts is a link to a file that does not exist",
                    )),
                    other => other,
                };
            }
            let name = path
                .file_name()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
            let dir = match path.parent() {
                Some(d) if !d.as_os_str().is_empty() => d,
                _ => Path::new("."),
            };
            Ok(std::fs::canonicalize(dir)?.join(name))
        }
        Err(e) => Err(e),
    }
}

/// `<dir>/<name>` with `suffix` appended to the name.
fn sibling(real: &Path, prefix: &str, suffix: &str) -> io::Result<PathBuf> {
    let name = real
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let mut s = std::ffi::OsString::from(prefix);
    s.push(name);
    s.push(suffix);
    Ok(real.parent().unwrap_or(Path::new(".")).join(s))
}

/// The writers' lock for one known_hosts file: the in-process [`WRITERS`] mutex plus an exclusive OS lock on
/// `.<name>.myxterm-lock` beside the real file. The lock file is created once (0600 on Unix) and never renamed or
/// deleted (deleting it would let two writers lock two different files). It holds no data. Released on drop.
struct WriteLock {
    _file: std::fs::File,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl WriteLock {
    fn acquire(real: &Path) -> io::Result<WriteLock> {
        let guard = WRITERS.lock().unwrap_or_else(|p| p.into_inner());
        let lock_path = sibling(real, ".", ".myxterm-lock")?;
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file = opts.open(&lock_path).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!(
                    "can't open the known_hosts lock file {}: {e}",
                    lock_path.display()
                ),
            )
        })?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the known_hosts lock file is not a regular file",
            ));
        }
        // Bounded wait (R1 K2): a stuck peer process must not freeze every save and removal in this process, which
        // waits here holding WRITERS.
        let deadline = std::time::Instant::now() + LOCK_WAIT;
        let mut delay = std::time::Duration::from_millis(5);
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(delay);
                    delay = (delay * 2).min(std::time::Duration::from_millis(100));
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "another MyXterm window is still writing known_hosts; nothing was changed (try again)",
                    ));
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            }
        }
        Ok(WriteLock {
            _file: file,
            _guard: guard,
        })
    }
}

/// A fresh, uniquely named temporary file beside `real` (`create_new`, 0600 on Unix: never follows a planted link).
fn create_temp(real: &Path) -> io::Result<(PathBuf, std::fs::File)> {
    let mut salt = [0u8; 8];
    getrandom::fill(&mut salt).map_err(|e| io::Error::other(e.to_string()))?;
    let tmp = sibling(
        real,
        "",
        &format!(".tmp-{}", data_encoding::HEXLOWER.encode(&salt)),
    )?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let f = opts.open(&tmp)?;
    Ok((tmp, f))
}

/// Gives the temporary file `f` the owner, group and permission bits of the file it will replace (Unix).
fn keep_owner(f: &std::fs::File, meta: &std::fs::Metadata) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mine = f.metadata()?;
        // The owner must be kept. The group only matters when the mode gives it access (R1 S6): a 0600 file
        // whose group can't be kept (e.g. a setgid folder) is still rewritten.
        let group_matters = meta.mode() & 0o070 != 0;
        if mine.uid() != meta.uid() || (group_matters && mine.gid() != meta.gid()) {
            std::os::unix::fs::fchown(f, Some(meta.uid()), Some(meta.gid())).map_err(|e| {
                io::Error::new(
                    e.kind(),
                    format!("known_hosts belongs to another user or group and can't be rewritten keeping it ({e}); nothing was changed"),
                )
            })?;
        } else if mine.gid() != meta.gid() {
            let _ = std::os::unix::fs::fchown(f, None, Some(meta.gid()));
        }
        // Plain permission bits only: never carry setuid/setgid/sticky onto the new file.
        f.set_permissions(std::fs::Permissions::from_mode(meta.mode() & 0o777))?;
    }
    #[cfg(not(unix))]
    let _ = (f, meta);
    Ok(())
}

/// Replaces `real` (whose metadata is `meta` and whose content was `old`) with `new`: temp file, fsync, the old file's
/// mode/owner/group on Unix, a last check that `real` still holds `old` (OpenSSH may have appended a line meanwhile:
/// then nothing is changed), atomic rename, fsync of the folder. On any failure the temp file is removed and `real` is
/// untouched.
///
/// `old` is kept as `<file>.old` beside `real` (the resolved file, so a symlinked known_hosts keeps it beside
/// its target), 0600. It is written out first but takes that name only after the last check, so a refused write leaves
/// the previous `.old` as it was (HOST_KEY_REPLACE_R2 F9).
fn replace_file(real: &Path, meta: &std::fs::Metadata, old: &[u8], new: &[u8]) -> io::Result<()> {
    let (kept, mut f) = create_temp(real)?;
    let written = f.write_all(old).and_then(|()| f.sync_all());
    drop(f);
    let res = written.and_then(|()| replace_checked(real, meta, old, new, &kept));
    if res.is_err() {
        // Gone already if it became `.old` before the failure.
        let _ = std::fs::remove_file(&kept);
    }
    res
}

/// Makes a rename in `real`'s folder durable. The rename has happened, so a failure is not an error (R1 K3): it can only
/// mean a crash right now might bring the previous file back, never a torn one.
fn sync_folder(real: &Path) {
    #[cfg(unix)]
    if let Ok(dir) = std::fs::File::open(real.parent().unwrap_or(Path::new("."))) {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = real;
}

/// [`replace_file`] with the backup already written to `kept`.
fn replace_checked(
    real: &Path,
    meta: &std::fs::Metadata,
    old: &[u8],
    new: &[u8],
    kept: &Path,
) -> io::Result<()> {
    let (tmp, mut f) = create_temp(real)?;
    let res = (|| {
        f.write_all(new)?;
        keep_owner(&f, meta)?;
        f.sync_all()?;
        drop(f);
        // Last check before the swap: a line OpenSSH appended since we read would be lost by the rename.
        let mut now = open_for_reading(real)?;
        let mut current = Vec::with_capacity(old.len());
        (&mut now)
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut current)?;
        drop(now);
        if current != old {
            return Err(changed_error());
        }
        // The backup is durable before the live file is replaced.
        rename_replacing(kept, &sibling(real, "", ".old")?)?;
        sync_folder(real);
        rename_replacing(&tmp, real)
    })();
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    sync_folder(real);
    Ok(())
}

/// Atomic rename over an existing file. On Windows `std::fs::rename` replaces the target in one step (POSIX semantics
/// where the file system offers them, else `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`), and a reader that holds the target
/// open without delete sharing (OpenSSH's `fopen`) makes it fail with a sharing or access error: retried for up to about
/// two seconds, then reported. The target keeps its name throughout, so no reader ever finds it missing.
#[cfg(windows)]
fn rename_replacing(from: &Path, to: &Path) -> io::Result<()> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    let mut delay = std::time::Duration::from_millis(5);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(ACCESS_DENIED | SHARING_VIOLATION | LOCK_VIOLATION)
                ) && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(delay);
                delay = (delay * 2).min(std::time::Duration::from_millis(100));
            }
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("can't replace known_hosts (another program may have it open): {e}"),
                ));
            }
        }
    }
}

#[cfg(not(windows))]
fn rename_replacing(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

/// A host written into a known_hosts entry must be a single literal name: no pattern characters (a `*` would trust the key
/// for every host), no separators, no markers, no whitespace or control characters.
fn validate_host_for_entry(host: &str) -> io::Result<()> {
    let bad = host.is_empty()
        || host.len() > 255
        || host.starts_with(['@', '|', '#', '!'])
        || host.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, '*' | '?' | ',' | '[' | ']')
        });
    if bad {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "host name is not a literal host for a known_hosts entry",
        ));
    }
    Ok(())
}

/// "This file does not exist" in the narrow sense (ENOENT; on Windows only ERROR_FILE_NOT_FOUND / ERROR_PATH_NOT_FOUND,
/// not an offline share or a missing drive that std may also map to `NotFound`).
fn is_plain_not_found(e: &io::Error) -> bool {
    let os_ok = if cfg!(windows) {
        matches!(e.raw_os_error(), Some(2 | 3))
    } else {
        true
    };
    e.kind() == io::ErrorKind::NotFound && os_ok
}

/// Whether the read error `e` on `path` means the file really is absent, so it may count as empty (as in OpenSSH).
/// Anything else fails closed (KNOWN_HOSTS_LOCK_R1 K1): a dangling link anywhere on the path (a known_hosts or `.ssh`
/// linked to an unmounted volume) is "can't read", not "no hosts known". The walk stops at the first existing
/// ancestor, which must resolve to a folder; a user with no `.ssh` folder at all still connects (first use).
fn truly_absent(path: &Path, e: &io::Error) -> bool {
    if !is_plain_not_found(e) {
        return false;
    }
    let mut p = path;
    loop {
        match std::fs::symlink_metadata(p) {
            Ok(_) if p == path => return false,
            Ok(_) => return std::fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false),
            Err(e) if is_plain_not_found(&e) => {}
            Err(_) => return false,
        }
        match p.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => p = parent,
            _ => return true,
        }
    }
}

/// Opens known_hosts for reading. On Windows a rename by a writer (ours or `ssh-keygen -R`) can make an open fail for
/// a moment with a sharing or access error (seen on Windows CI as ERROR_ACCESS_DENIED mid-rename); that is retried for
/// up to about 250 ms before it is reported (R1 S2). A file that really is unreadable is refused 250 ms later.
fn open_for_reading(path: &Path) -> io::Result<std::fs::File> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    // Plain code on every OS (only the error numbers are Windows'), so the macOS build checks what Windows runs.
    let transient = |e: &io::Error| {
        cfg!(windows) && matches!(e.raw_os_error(), Some(ACCESS_DENIED | SHARING_VIOLATION))
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
    loop {
        match std::fs::File::open(path) {
            Err(e) if transient(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            other => return other,
        }
    }
}

fn read_bounded(path: &Path) -> io::Result<String> {
    let mut file = open_for_reading(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "known_hosts is not a regular file",
        ));
    }
    read_text(&mut file)
}

/// Reads at most [`MAX_FILE_BYTES`] through the open handle (no second open, no size race).
fn read_text(file: &mut std::fs::File) -> io::Result<String> {
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "known_hosts file is larger than 32 MiB",
        ));
    }
    String::from_utf8(bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "known_hosts is not UTF-8 (a UTF-16 file, e.g. from PowerShell redirection, must be re-saved as UTF-8)",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pin_offers_only_its_own_algorithms() {
        let ed = HostKeyPin::from_openssh(
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl",
        )
        .unwrap();
        assert_eq!(ed.algorithms(true), vec![Algorithm::Ed25519]);
        // A throwaway 1024-bit public key (only its algorithm matters here).
        let rsa = HostKeyPin::from_openssh(
            "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAAAgQC1WjGghEwUwaQc1Q7tOJARmnS6QJpJsAjKfJnhTdqhVrvfg9NvKqwpp073TwTSrA5QOPIVNv+uap6xDfz8Ss+pMY46xOO3YgaHFSsmMvX2ldxn9Py1jHYafINSCwK5isc1S7YjnziousnCh7WDrNvdguSUyLv5nNI4kegRX/gUkQ==",
        )
        .unwrap();
        let modern = rsa.algorithms(false);
        assert_eq!(
            modern,
            vec![
                Algorithm::Rsa {
                    hash: Some(HashAlg::Sha512)
                },
                Algorithm::Rsa {
                    hash: Some(HashAlg::Sha256)
                }
            ]
        );
        assert_eq!(
            rsa.algorithms(true).last(),
            Some(&Algorithm::Rsa { hash: None })
        );
        assert!(rsa.matches(rsa.key()) && !rsa.matches(ed.key()));
    }

    // Throwaway public keys generated for these tests only.
    const ED_A: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIIM8/1OxuVJfoJwfOegTJmVYKog1p11Ojnp0PmCJDhdF";
    const ED_B: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPOIg36O6MaZxjR3Cg5nLT8tYqCOGpDJB9EDUZIMaiIo";

    const RSA: &str = "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABAQCiquW1kVP+2c5r3qPwHEnMZoSOemKj80hWf7dIfm2ktPge3Tw0lHMS7ESoWwsdClZpOAhux7mPpGiK9T/dV+e5SSqcM13otNSiV2PX+XGsi64eGzFMh1nUGCDpBl/myLyxGE1jDbL28GOqoYQ/LjonCvCgCYFlvomStFPi5kf4k4QGbqXbg+U4iLQNovtK2/H1Pgo9Ihh0Y6SCt4C7S8KSLfVKBihHZepb9VfmzbPZvdNDnvl/iRUkKi1Gz2TkMLNS2YZaQfCEVFeVxR9Lsm5kWz/6vuGpSnx3zXCuViltlWrs1oOQAp0btS6QId0HuYxYOYqx0MizcweBjjFkOsWp";

    fn key(s: &str) -> HostKey {
        HostKey::from_openssh(s).expect("test key parses")
    }

    /// File names in `dir`, sorted, without the writers' lock file (which is created once and kept on purpose).
    fn dir_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| !n.ends_with(".myxterm-lock"))
            .collect();
        names.sort();
        names
    }

    fn hashed_field(name: &str, salt: &[u8]) -> String {
        let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(salt).unwrap();
        mac.update(name.as_bytes());
        format!(
            "|1|{}|{}",
            BASE64.encode(salt),
            BASE64.encode(&mac.finalize().into_bytes())
        )
    }

    #[test]
    fn wildcard_semantics() {
        assert!(wildcard_match(b"host.example.com", b"*.example.com"));
        assert!(wildcard_match(b"a", b"?"));
        assert!(!wildcard_match(b"ab", b"?"));
        assert!(wildcard_match(b"", b"*"));
        assert!(wildcard_match(b"[10.0.0.1]:2222", b"[10.0.0.?]:2222"));
        assert!(!wildcard_match(b"example.com", b"*.example.com"));
        assert!(wildcard_match(b"aXbXc", b"a*b*c"));
        assert!(!wildcard_match(b"aXbXd", b"a*b*c"));
    }

    #[test]
    fn plain_entry_known_unknown_changed() {
        let kh = KnownHosts::parse(&format!("server1,192.0.2.10 {ED_A} comment here\n"));
        assert_eq!(kh.check("server1", 22, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("SERVER1", 22, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("192.0.2.10", 22, &key(ED_A)), HostKeyCheck::Known);
        match kh.check("server1", 22, &key(ED_B)) {
            HostKeyCheck::Changed {
                expected,
                algorithm,
                got,
                line,
            } => {
                assert_eq!(expected, key(ED_A).fingerprint());
                assert_eq!(algorithm, "ssh-ed25519");
                assert_eq!(got, key(ED_B).fingerprint());
                assert_eq!(line, 1);
            }
            other => panic!("expected Changed, got {other:?}"),
        }
        assert_eq!(
            kh.check("server2", 22, &key(ED_A)),
            HostKeyCheck::Unknown(key(ED_A).fingerprint())
        );
    }

    #[test]
    fn ports_use_bracket_form() {
        let kh = KnownHosts::parse(&format!("[server1]:2222 {ED_A}\nserver1 {ED_B}\n"));
        assert_eq!(kh.check("server1", 2222, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("server1", 22, &key(ED_B)), HostKeyCheck::Known);
        // The port-22 entry does not cover port 2222 and vice versa.
        assert!(matches!(
            kh.check("server1", 2222, &key(ED_B)),
            HostKeyCheck::Changed { .. }
        ));
        assert!(matches!(
            kh.check("server2", 2222, &key(ED_A)),
            HostKeyCheck::Unknown(_)
        ));
    }

    #[test]
    fn hashed_entries_plain_and_port() {
        let salt = [7u8; 20];
        let text = format!(
            "{} {ED_A}\n{} {ED_B}\n",
            hashed_field("server1", &salt),
            hashed_field("[server1]:2201", &salt)
        );
        let kh = KnownHosts::parse(&text);
        assert!(kh.skipped_lines().is_empty(), "{:?}", kh.skipped_lines());
        assert_eq!(kh.check("server1", 22, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("Server1", 22, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("server1", 2201, &key(ED_B)), HostKeyCheck::Known);
        assert!(matches!(
            kh.check("server1", 22, &key(ED_B)),
            HostKeyCheck::Changed { .. }
        ));
        assert!(matches!(
            kh.check("server9", 22, &key(ED_A)),
            HostKeyCheck::Unknown(_)
        ));
    }

    #[test]
    fn wildcards_and_negation() {
        let kh = KnownHosts::parse(&format!("*.lab.example,!bad.lab.example {ED_A}\n"));
        assert_eq!(
            kh.check("db1.lab.example", 22, &key(ED_A)),
            HostKeyCheck::Known
        );
        // Negated: the line does not apply at all.
        assert!(matches!(
            kh.check("bad.lab.example", 22, &key(ED_A)),
            HostKeyCheck::Unknown(_)
        ));
        assert!(matches!(
            kh.check("db1.lab.example", 22, &key(ED_B)),
            HostKeyCheck::Changed { .. }
        ));
    }

    #[test]
    fn revoked_wins_over_known() {
        let kh = KnownHosts::parse(&format!("server1 {ED_A}\n@revoked * {ED_A}\n"));
        assert_eq!(
            kh.check("server1", 22, &key(ED_A)),
            HostKeyCheck::Revoked(key(ED_A).fingerprint())
        );
        // A different key for another host is unaffected.
        assert!(matches!(
            kh.check("other", 22, &key(ED_B)),
            HostKeyCheck::Unknown(_)
        ));
    }

    #[test]
    fn cert_authority_is_refused_not_tofu() {
        let kh = KnownHosts::parse(&format!("@cert-authority *.corp.example {ED_A}\n"));
        assert_eq!(
            kh.check("web.corp.example", 22, &key(ED_B)),
            HostKeyCheck::NotCertified(key(ED_B).fingerprint())
        );
        // The CA key itself is not a host key for the host either.
        assert!(matches!(
            kh.check("web.corp.example", 22, &key(ED_A)),
            HostKeyCheck::NotCertified(_)
        ));
        assert!(matches!(
            kh.check("elsewhere", 22, &key(ED_B)),
            HostKeyCheck::Unknown(_)
        ));
    }

    #[test]
    fn changed_regardless_of_algorithm() {
        // Only an RSA key is recorded; an ed25519 key from the same host is a change, not a first use.
        let kh = KnownHosts::parse(&format!("server1 {RSA}\n"));
        assert!(kh.skipped_lines().is_empty(), "{:?}", kh.skipped_lines());
        assert!(matches!(
            kh.check("server1", 22, &key(ED_A)),
            HostKeyCheck::Changed { .. }
        ));
        assert_eq!(kh.check("server1", 22, &key(RSA)), HostKeyCheck::Known);
        assert_eq!(kh.known_algorithms("server1", 22).len(), 1);
    }

    #[test]
    fn malformed_lines_are_skipped_not_fatal() {
        let text = format!(
            "# comment\n\n@bogus host {ED_A}\nhost-only\nhost ssh-ed25519 !!!notbase64\nhost ssh-rsa {}\n|1|onlysalt {ED_A}\n|2|x|y {ED_A}\n  server1 {ED_A}\n",
            ED_A.split_whitespace().nth(1).unwrap()
        );
        let kh = KnownHosts::parse(&text);
        assert_eq!(kh.len(), 1);
        let lines: Vec<usize> = kh.skipped_lines().iter().map(|s| s.line).collect();
        assert_eq!(lines, vec![3, 4, 5, 6, 7, 8]);
        assert_eq!(kh.check("server1", 22, &key(ED_A)), HostKeyCheck::Known);
    }

    #[test]
    fn known_algorithms_listed() {
        let kh = KnownHosts::parse(&format!("server1 {ED_A}\nserver1 {ED_B}\n"));
        assert_eq!(kh.known_algorithms("server1", 22), vec![Algorithm::Ed25519]);
        assert!(kh.known_algorithms("server2", 22).is_empty());
    }

    /// REG-303, review M9: keys come over from another file, and what is recorded here is never changed or joined by a
    /// second key.
    #[test]
    fn keys_come_over_from_another_file_and_change_nothing_here() {
        let dir = tempfile::tempdir().unwrap();
        let (path, other) = (dir.path().join("known_hosts"), dir.path().join("old"));
        let hashed = |host: &str, k: &str| entry_text(host.into(), &key(k), true).unwrap();
        // Into an empty place: everything usable, hashed names, markers and a BOM included.
        let old = format!(
            "\u{feff}# mine\na {ED_A} me@home\n{}\n@revoked * {ED_B}\nbroken line\n",
            hashed("b", ED_A)
        );
        std::fs::write(&other, &old).unwrap();
        let did = KnownHosts::bring_over(&path, &other).unwrap();
        assert_eq!(
            (did.added, did.already, did.left_out, did.unusable),
            (3, 0, 0, 1)
        );
        let kh = KnownHosts::load(std::slice::from_ref(&path)).unwrap();
        assert_eq!(kh.check("a", 22, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("b", 22, &key(ED_A)), HostKeyCheck::Known);
        assert!(matches!(
            kh.check("a", 22, &key(ED_B)),
            HostKeyCheck::Revoked(_)
        ));
        let again = KnownHosts::bring_over(&path, &other).unwrap();
        assert_eq!((again.added, again.already, again.unusable), (0, 3, 1));

        // Another key for a host that is here, under a plain, a listed, a wildcard or a hashed name: left out.
        std::fs::write(&path, format!("a {ED_A}\n[c]:2222 {ED_A}\n")).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &other,
            format!(
                "A {ED_B}\nx,a {ED_B}\n* {ED_B}\n{}\n[c]:2222 {ED_B}",
                hashed("a", ED_B)
            ),
        )
        .unwrap();
        let did = KnownHosts::bring_over(&path, &other).unwrap();
        assert_eq!((did.added, did.left_out), (0, 5));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        // The same host on another port, and a new host: fine. The file had no line end.
        std::fs::write(&path, before.trim_end()).unwrap();
        std::fs::write(&other, format!("c {ED_B}\nd {ED_B}")).unwrap();
        assert_eq!(KnownHosts::bring_over(&path, &other).unwrap().added, 2);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("{before}c {ED_B}\nd {ED_B}\n")
        );
        assert!(KnownHosts::bring_over(&path, &dir.path().join("none")).is_err());
        // An authority isn't one more server (review MAS code R1, M6).
        std::fs::write(&other, format!("@cert-authority * {ED_A}\ne {ED_A}\n")).unwrap();
        let did = KnownHosts::bring_over(&path, &other).unwrap();
        assert_eq!((did.added, did.authorities), (1, 1));
        assert_eq!(KnownHosts::bring_over(&path, &other).unwrap().already, 2);
    }

    #[test]
    fn add_plain_and_hashed_round_trip_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("existing {ED_B}")).unwrap(); // no trailing newline
        KnownHosts::add(&path, "Server1", 2201, &key(ED_A), false).unwrap();
        KnownHosts::add(&path, "server2", 22, &key(ED_A), true).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], format!("existing {ED_B}"));
        assert_eq!(lines[1], format!("[server1]:2201 {ED_A}"));
        assert!(lines[2].starts_with("|1|"));
        let kh = KnownHosts::load(std::slice::from_ref(&path)).unwrap();
        assert_eq!(kh.check("server1", 2201, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("server2", 22, &key(ED_A)), HostKeyCheck::Known);
        assert_eq!(kh.check("existing", 22, &key(ED_B)), HostKeyCheck::Known);
        // No temporary files left behind (the writers' lock file stays, by design).
        assert_eq!(dir_names(dir.path()), ["known_hosts"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let p2 = dir.path().join("fresh");
            KnownHosts::add(&p2, "h", 22, &key(ED_A), false).unwrap();
            let mode = std::fs::metadata(&p2).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn add_refuses_patterns_and_injection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        for bad in [
            "*",
            "a*",
            "h?",
            "a,b",
            "a b",
            "a\nb",
            "@cert-authority",
            "|1|x",
            "!h",
            "",
            "[h]:22",
        ] {
            assert!(
                KnownHosts::add(&path, bad, 22, &key(ED_A), false).is_err(),
                "{bad:?}"
            );
        }
        assert!(!path.exists());
    }

    #[test]
    fn missing_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let kh = KnownHosts::load(&[dir.path().join("nope")]).unwrap();
        assert!(kh.is_empty());
    }

    #[test]
    fn host_key_text_round_trip() {
        let k = key(&format!("{ED_A} some comment"));
        assert_eq!(k.to_openssh(), ED_A);
        assert_eq!(k.algorithm(), "ssh-ed25519");
        assert!(k.fingerprint().starts_with("SHA256:"));
        assert!(
            HostKey::from_openssh(
                "ssh-rsa AAAAC3NzaC1lZDI1NTE5AAAAIIM8/1OxuVJfoJwfOegTJmVYKog1p11Ojnp0PmCJDhdF"
            )
            .is_err()
        );
    }

    // A syntactically valid DSA public key blob (p, q, g, y as small mpints): this build has no DSA support, so it parses as
    // "unsupported", which is what an old network device's `ssh-dss` entry looks like to us.
    fn dss_line(host: &str) -> String {
        let mut blob = Vec::new();
        for part in [&b"ssh-dss"[..], &[0x01], &[0x01], &[0x01], &[0x01]] {
            blob.extend_from_slice(&(part.len() as u32).to_be_bytes());
            blob.extend_from_slice(part);
        }
        format!("{host} ssh-dss {}", BASE64.encode(&blob))
    }

    #[test]
    fn unreadable_key_still_pins_its_host() {
        // `ssh-dss` (old network gear): the key blob is readable even without DSA support, so the host is pinned and a
        // different key is a hard stop. It must never be a first use.
        let kh = KnownHosts::parse(&format!("{}\n", dss_line("oldswitch")));
        assert!(
            matches!(
                kh.check("oldswitch", 22, &key(ED_A)),
                HostKeyCheck::Changed { .. } | HostKeyCheck::Unverifiable { .. }
            ),
            "{:?}",
            kh.check("oldswitch", 22, &key(ED_A))
        );
        // An unknown key type and a corrupt blob can't be read at all: still pinned, as Unverifiable.
        let kh = KnownHosts::parse("oldswitch ssh-future-alg AAAAD3NzaC1mdXR1cmUtYWxn\n");
        assert_eq!(kh.len(), 0);
        assert_eq!(kh.skipped_lines().len(), 1);
        match kh.check("oldswitch", 22, &key(ED_A)) {
            HostKeyCheck::Unverifiable { line, got, .. } => {
                assert_eq!(line, 1);
                assert_eq!(got, key(ED_A).fingerprint());
            }
            other => panic!("a pinned host must not be first use: {other:?}"),
        }
        // Truncated blob and missing key type pin too.
        let kh = KnownHosts::parse("h1 ssh-ed25519 AAAA\nh2\n");
        assert!(matches!(
            kh.check("h1", 22, &key(ED_A)),
            HostKeyCheck::Unverifiable { .. }
        ));
        assert!(matches!(
            kh.check("h2", 22, &key(ED_A)),
            HostKeyCheck::Unverifiable { .. }
        ));
        // A usable matching key still wins; other hosts are unaffected.
        let kh = KnownHosts::parse(&format!("{}\noldswitch {ED_A}\n", dss_line("oldswitch")));
        assert_eq!(kh.check("oldswitch", 22, &key(ED_A)), HostKeyCheck::Known);
        assert!(matches!(
            kh.check("other", 22, &key(ED_A)),
            HostKeyCheck::Unknown(_)
        ));
    }

    #[test]
    fn broken_revoked_line_fails_closed() {
        let kh = KnownHosts::parse(&format!(
            "server1 {ED_A}\n@revoked server1 ssh-ed25519 AAAA\n"
        ));
        assert!(matches!(
            kh.check("server1", 22, &key(ED_A)),
            HostKeyCheck::Unverifiable { line: 2, .. }
        ));
    }

    #[test]
    fn bom_is_ignored() {
        let kh = KnownHosts::parse(&format!("\u{feff}server1 {ED_A}\n"));
        assert_eq!(kh.check("server1", 22, &key(ED_A)), HostKeyCheck::Known);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("\u{feff}server1 {ED_A}\r\n")).unwrap();
        let kh = KnownHosts::load(std::slice::from_ref(&path)).unwrap();
        assert_eq!(kh.check("server1", 22, &key(ED_A)), HostKeyCheck::Known);
    }

    #[test]
    fn add_refuses_anything_but_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        assert_eq!(
            KnownHosts::add(&path, "server1", 22, &key(ED_A), false).unwrap(),
            AddOutcome::Added
        );
        // Same key again: no-op, no duplicate line.
        assert_eq!(
            KnownHosts::add(&path, "server1", 22, &key(ED_A), true).unwrap(),
            AddOutcome::AlreadyKnown
        );
        // A different key for a recorded host would turn Changed into Known: refused.
        assert!(KnownHosts::add(&path, "server1", 22, &key(ED_B), false).is_err());
        std::fs::write(
            &path,
            format!("{}\n@revoked * {ED_B}\n", dss_line("pinned")),
        )
        .unwrap();
        assert!(KnownHosts::add(&path, "pinned", 22, &key(ED_A), false).is_err());
        assert!(
            KnownHosts::add(&path, "fresh", 22, &key(ED_B), false).is_err(),
            "revoked key"
        );
        assert_eq!(
            KnownHosts::add(&path, "fresh", 22, &key(ED_A), false).unwrap(),
            AddOutcome::Added
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn add_appends_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("dotfiles_known_hosts");
        std::fs::write(&real, format!("existing {ED_B}\n")).unwrap();
        let link = dir.path().join("known_hosts");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        KnownHosts::add(&link, "server1", 22, &key(ED_A), false).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        let text = std::fs::read_to_string(&real).unwrap();
        assert_eq!(text, format!("existing {ED_B}\nserver1 {ED_A}\n"));
    }

    #[test]
    fn concurrent_adds_lose_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let threads: Vec<_> = (0..16)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    KnownHosts::add(&path, &format!("host{i}"), 22, &key(ED_A), i % 2 == 0).unwrap()
                })
            })
            .collect();
        for t in threads {
            assert_eq!(t.join().unwrap(), AddOutcome::Added);
        }
        let kh = KnownHosts::load(&[path]).unwrap();
        assert_eq!(kh.len(), 16);
        for i in 0..16 {
            assert_eq!(
                kh.check(&format!("host{i}"), 22, &key(ED_A)),
                HostKeyCheck::Known
            );
        }
    }

    #[test]
    fn non_utf8_file_is_an_error_with_advice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, [0xFFu8, 0xFE, b'h', 0]).unwrap();
        let e = KnownHosts::load(&[path]).unwrap_err();
        assert!(e.to_string().contains("UTF-16"));
    }

    #[test]
    fn manager_lists_lines_and_removes_byte_exact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let salt = [7u8; 20];
        let text = format!(
            "\u{feff}# comment\r\nalpha.example,10.0.0.1 {ED_A}\r\n{} {ED_B}\r\n@revoked beta {ED_B}\r\n\r\n*.lab {RSA}\r\ngamma {ED_A}",
            hashed_field("hidden.example", &salt)
        );
        std::fs::write(&path, &text).unwrap();
        let f = KnownHostsFile::load(&path).unwrap();
        assert_eq!(f.lines.len(), 5);
        assert_eq!(
            f.lines[0].hosts,
            HostsView::Names(vec!["alpha.example".into(), "10.0.0.1".into()])
        );
        assert_eq!(f.lines[1].hosts, HostsView::Hashed);
        assert!(f.lines[1].matches("hidden.example", 22));
        assert!(!f.lines[1].matches("hidden.example", 2222));
        assert!(!f.lines[1].contains("hidden"));
        assert_eq!(f.lines[2].marker, Some("@revoked"));
        assert!(f.lines[2].removable.is_err());
        assert!(f.lines[3].matches("x.lab", 22));
        // ssh-keygen -R semantics: every plain line that applies, never the @revoked one.
        let hits: Vec<usize> = f
            .lines_for_host("hidden.example", 22)
            .iter()
            .map(|l| l.line)
            .collect();
        assert_eq!(hits, vec![3]);

        let n = remove_lines(&path, &[f.lines[1].removal(), f.lines[4].removal()]).unwrap();
        assert_eq!(n, 2);
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after,
            format!(
                "\u{feff}# comment\r\nalpha.example,10.0.0.1 {ED_A}\r\n@revoked beta {ED_B}\r\n\r\n*.lab {RSA}\r\n"
            )
        );
        // The previous content is the undo.
        assert_eq!(
            std::fs::read_to_string(dir.path().join("known_hosts.old")).unwrap(),
            text
        );
        // The removed host is a first use again.
        let kh = KnownHosts::load(std::slice::from_ref(&path)).unwrap();
        assert!(matches!(
            kh.check("hidden.example", 22, &key(ED_B)),
            HostKeyCheck::Unknown(_)
        ));
        // No temporary files left behind.
        assert_eq!(dir_names(dir.path()), ["known_hosts", "known_hosts.old"]);
    }

    #[test]
    fn removal_refuses_a_changed_file_and_markers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("a {ED_A}\n@revoked b {ED_B}\n")).unwrap();
        let f = KnownHostsFile::load(&path).unwrap();
        // The file changes after listing: line 1 is now a different key.
        std::fs::write(&path, format!("a {ED_B}\n@revoked b {ED_B}\n")).unwrap();
        assert!(remove_lines(&path, &[f.lines[0].removal()]).is_err());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("a {ED_B}\n@revoked b {ED_B}\n")
        );
        let f = KnownHostsFile::load(&path).unwrap();
        assert!(remove_lines(&path, &[f.lines[1].removal()]).is_err());
        assert!(!dir.path().join("known_hosts.old").exists());
    }

    #[cfg(unix)]
    #[test]
    fn removal_writes_through_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real_kh");
        std::fs::write(&real, format!("a {ED_A}\nb {ED_B}\n")).unwrap();
        let link = dir.path().join("known_hosts");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let f = KnownHostsFile::load(&link).unwrap();
        remove_lines(&link, &[f.lines[0].removal()]).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read_to_string(&real).unwrap(),
            format!("b {ED_B}\n")
        );
        assert!(dir.path().join("real_kh.old").exists());
    }

    #[test]
    fn concurrent_add_and_remove_lose_no_added_host() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let filler: String = (0..60).map(|i| format!("filler{i} {ED_A}\n")).collect();
        std::fs::write(&path, format!("pinned {ED_A}\n{filler}")).unwrap();
        // An unlocked reader (like the connect path) must never fail and never see the pinned host unpinned. Writers
        // never lock known_hosts itself (BUG-001: on Windows the read failed with ERROR_LOCK_VIOLATION).
        let reader = {
            let path = path.clone();
            BackgroundReader::start(move || {
                let kh = KnownHosts::load(std::slice::from_ref(&path)).unwrap();
                assert!(
                    !matches!(kh.check("pinned", 22, &key(ED_B)), HostKeyCheck::Unknown(_)),
                    "pinned host seen as first use"
                );
            })
        };
        let remover = {
            let path = path.clone();
            std::thread::spawn(move || {
                for _ in 0..50 {
                    let f = KnownHostsFile::load(&path).unwrap();
                    if let Some(l) = f.lines.iter().find(|l| l.contains("filler")) {
                        // A concurrent add may change the file between load and remove: that is a refusal, not a
                        // loss. Any other error fails the test (R1 S7).
                        match remove_lines(&path, &[l.removal()]) {
                            Ok(_) => {}
                            Err(e) => assert!(e.to_string().contains("changed"), "{e}"),
                        }
                    }
                }
            })
        };
        for i in 0..50 {
            KnownHosts::add(&path, &format!("added{i}"), 22, &key(ED_B), false).unwrap();
        }
        remover.join().unwrap();
        reader.finish();
        // With the writers quiet, a removal must go through.
        let f = KnownHostsFile::load(&path).unwrap();
        let l = f.lines.iter().find(|l| l.contains("filler")).unwrap();
        assert_eq!(remove_lines(&path, &[l.removal()]).unwrap(), 1);
        let kh = KnownHosts::load(&[path]).unwrap();
        for i in 0..50 {
            assert_eq!(
                kh.check(&format!("added{i}"), 22, &key(ED_B)),
                HostKeyCheck::Known,
                "added{i}"
            );
        }
    }

    /// Runs `body` in a loop on its own thread until [`BackgroundReader::finish`] (which re-raises its panic) or drop
    /// (which stops and joins it first, so a failing test never lets the reader run on into a deleted temp folder and
    /// report a misleading second failure, as the original BUG-001 run did).
    struct BackgroundReader {
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        handle: Option<std::thread::JoinHandle<u64>>,
    }

    impl BackgroundReader {
        fn start(body: impl Fn() + Send + 'static) -> BackgroundReader {
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let s = stop.clone();
            let handle = std::thread::spawn(move || {
                let mut rounds = 0u64;
                while !s.load(std::sync::atomic::Ordering::Relaxed) {
                    body();
                    rounds += 1;
                }
                rounds
            });
            BackgroundReader {
                stop,
                handle: Some(handle),
            }
        }

        /// Stops the reader and returns how many rounds it ran; panics if the reader panicked.
        fn finish(mut self) -> u64 {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            match self.handle.take().unwrap().join() {
                Ok(n) => n,
                Err(p) => std::panic::resume_unwind(p),
            }
        }
    }

    impl Drop for BackgroundReader {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    /// REG-063: a reader racing removals sees exactly the old or the new complete file at every instant: never a
    /// partial, empty or missing one (temp file + atomic rename).
    #[test]
    fn reader_racing_rewrites_sees_only_complete_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let lines: Vec<String> = std::iter::once(format!("pinned {ED_A}\n"))
            .chain((0..40).map(|i| format!("filler{i} {RSA}\n")))
            .collect();
        // Fillers are removed in order, so the only valid states are "pinned + filler k.." for k in 0..=40.
        let states: std::collections::HashSet<String> = (0..=40)
            .map(|k| {
                let mut s = lines[0].clone();
                s.extend(lines[1 + k..].iter().cloned());
                s
            })
            .collect();
        std::fs::write(&path, lines.concat()).unwrap();
        let readers: Vec<BackgroundReader> = (0..3)
            .map(|_| {
                let (path, states) = (path.clone(), states.clone());
                BackgroundReader::start(move || {
                    // The connect path's own read (on Windows it rides out the moment a rename refuses opens).
                    let text = read_bounded(&path).expect("a read never fails");
                    assert!(
                        states.contains(&text),
                        "partial known_hosts seen: {} bytes",
                        text.len()
                    );
                })
            })
            .collect();
        for i in 0..40 {
            let f = KnownHostsFile::load(&path).unwrap();
            let l = f
                .lines
                .iter()
                .find(|l| l.contains(&format!("filler{i}")))
                .unwrap();
            assert_eq!(remove_lines(&path, &[l.removal()]).unwrap(), 1);
        }
        let rounds: u64 = readers.into_iter().map(BackgroundReader::finish).sum();
        assert!(rounds > 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), lines[0]);
        assert_eq!(dir_names(dir.path()), ["known_hosts", "known_hosts.old"]);
    }

    /// REG-063: a known_hosts that exists but can't be read is an error, never "no hosts known" (which would turn a
    /// changed key into a first-use question). Only a file that does not exist counts as empty.
    #[test]
    fn a_read_failure_is_an_error_not_an_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        // A folder where the file should be.
        let folder = dir.path().join("known_hosts_dir");
        std::fs::create_dir(&folder).unwrap();
        assert!(KnownHosts::load(std::slice::from_ref(&folder)).is_err());
        // Undecodable bytes, after a perfectly good file: the whole load fails, it does not drop the bad file.
        let good = dir.path().join("good");
        std::fs::write(&good, format!("other {ED_A}\n")).unwrap();
        let bad = dir.path().join("bad");
        std::fs::write(&bad, b"pinned \xff\xfe\n").unwrap();
        assert!(KnownHosts::load(&[good.clone(), bad]).is_err());
        // Larger than the cap.
        let big = dir.path().join("big");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        assert!(KnownHosts::load(&[big]).is_err());
        // The manager reports the same errors instead of showing an empty list.
        assert!(KnownHostsFile::load(&folder).is_err());
        // Missing is empty (OpenSSH's behaviour too).
        assert!(
            KnownHosts::load(&[dir.path().join("missing"), good])
                .unwrap()
                .len()
                == 1
        );
    }

    /// BUG-001: while a writer holds the writers' lock (another MyXterm window saving a host, the key manager removing
    /// one), readers still read: known_hosts itself is never locked.
    #[test]
    fn readers_are_never_blocked_by_the_writers_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("pinned {ED_A}\n")).unwrap();
        let real = std::fs::canonicalize(&path).unwrap();
        let held = WriteLock::acquire(&real).unwrap();
        let reader = {
            let path = path.clone();
            std::thread::spawn(move || {
                let kh = KnownHosts::load(std::slice::from_ref(&path)).unwrap();
                kh.check("pinned", 22, &key(ED_A))
            })
        };
        assert_eq!(reader.join().unwrap(), HostKeyCheck::Known);
        drop(held);
        // The lock file sits beside the real file and holds nothing.
        let lock = dir.path().join(".known_hosts.myxterm-lock");
        assert_eq!(std::fs::metadata(&lock).unwrap().len(), 0);
    }

    /// A line OpenSSH appended after the removal read the file (ssh takes no lock) is not overwritten: the replace
    /// refuses and leaves the file and the previous `.old` as they are, with no temp file behind.
    #[test]
    fn replace_refuses_when_the_file_changed_after_reading() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let before = format!("a {ED_A}\nb {ED_B}\n");
        std::fs::write(&path, &before).unwrap();
        let real = std::fs::canonicalize(&path).unwrap();
        let meta = std::fs::metadata(&real).unwrap();
        // ssh appends meanwhile.
        let appended = format!("{before}c {ED_A}\n");
        std::fs::write(&path, &appended).unwrap();
        std::fs::write(dir.path().join("known_hosts.old"), "previous\n").unwrap();
        let e = replace_file(
            &real,
            &meta,
            before.as_bytes(),
            format!("a {ED_A}\n").as_bytes(),
        )
        .unwrap_err();
        assert!(e.to_string().contains("changed"), "{e}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), appended);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("known_hosts.old")).unwrap(),
            "previous\n"
        );
        let mut names = dir_names(dir.path());
        names.sort();
        assert_eq!(names, ["known_hosts", "known_hosts.old"]);
    }

    #[cfg(unix)]
    #[test]
    fn removal_keeps_the_permission_bits() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("a {ED_A}\nb {ED_B}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let f = KnownHostsFile::load(&path).unwrap();
        remove_lines(&path, &[f.lines[0].removal()]).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o644);
        // A read-only known_hosts is left alone, as before (the folder is writable, so a rename alone would succeed).
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        let f = KnownHostsFile::load(&path).unwrap();
        assert!(remove_lines(&path, &[f.lines[0].removal()]).is_err());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("b {ED_B}\n")
        );
    }

    #[cfg(unix)]
    #[test]
    fn add_refuses_a_dangling_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("known_hosts");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &link).unwrap();
        assert!(KnownHosts::add(&link, "h", 22, &key(ED_A), false).is_err());
        assert!(!dir.path().join("nowhere").exists());
    }

    /// R1 K1: only a file that really does not exist reads as empty. A known_hosts (or `.ssh` folder) linked to
    /// something that is not there (an unmounted volume) is a read error, so the connect path refuses instead of
    /// treating every pinned host as first use.
    #[cfg(unix)]
    #[test]
    fn a_dangling_link_is_a_read_error_not_an_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("known_hosts");
        std::os::unix::fs::symlink(dir.path().join("unmounted/known_hosts"), &link).unwrap();
        assert!(KnownHosts::load(std::slice::from_ref(&link)).is_err());
        assert!(KnownHostsFile::load(&link).is_err());
        let ssh_dir = dir.path().join("dot_ssh");
        std::os::unix::fs::symlink(dir.path().join("unmounted"), &ssh_dir).unwrap();
        assert!(KnownHosts::load(&[ssh_dir.join("known_hosts")]).is_err());
    }

    /// No `.ssh` folder at all (a new user) is still "no hosts known": first use, not a refusal.
    #[test]
    fn a_missing_folder_reads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dot_ssh").join("known_hosts");
        assert!(
            KnownHosts::load(std::slice::from_ref(&path))
                .unwrap()
                .is_empty()
        );
        assert!(KnownHostsFile::load(&path).unwrap().lines.is_empty());
    }

    /// R1 K2: the sidecar lock is a real OS lock (held here through a second handle, as another MyXterm process would
    /// hold it), writers wait for it, and a lock that is never released fails with a clear error instead of hanging.
    #[test]
    fn writers_wait_a_bounded_time_for_another_process_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("a {ED_A}\nb {ED_B}\n")).unwrap();
        let real = std::fs::canonicalize(&path).unwrap();
        let lock_path = sibling(&real, ".", ".myxterm-lock").unwrap();
        let other = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .unwrap();
        other.lock().unwrap();
        let started = std::time::Instant::now();
        let e = KnownHosts::add(&path, "c", 22, &key(ED_A), false).unwrap_err();
        assert!(e.to_string().contains("still writing"), "{e}");
        assert!(started.elapsed() >= LOCK_WAIT);
        let f = KnownHostsFile::load(&path).unwrap();
        assert!(remove_lines(&path, &[f.lines[0].removal()]).is_err());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("a {ED_A}\nb {ED_B}\n")
        );
        // Released while a writer waits: the writer goes ahead.
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(other);
        });
        KnownHosts::add(&path, "c", 22, &key(ED_A), false).unwrap();
        release.join().unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("\nc "));
    }

    /// OpenSSH for Windows opens known_hosts without delete sharing while it reads it; the rename then fails with a
    /// sharing error until ssh closes the file. The removal waits briefly instead of failing at once.
    #[cfg(windows)]
    #[test]
    fn removal_waits_for_a_reader_without_delete_sharing() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_WRITE: u32 = 2;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("a {ED_A}\nb {ED_B}\n")).unwrap();
        let f = KnownHostsFile::load(&path).unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&path)
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(held);
        });
        assert_eq!(remove_lines(&path, &[f.lines[0].removal()]).unwrap(), 1);
        release.join().unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("b {ED_B}\n")
        );
        assert_eq!(dir_names(dir.path()), ["known_hosts", "known_hosts.old"]);
    }

    // ---- Replacing a changed key (HOST_KEY_REPLACE_R1, tests 1-7) ----

    const EC: &str = "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBE67A/3mAb5jNClfrLJl3GoNXotUm0VwaEg5k4SnIosZmIPwYu4NskP7WGTcaNioFsJwaTYBPVDWv+pzt52Ph/o=";

    fn seen(path: &Path, host: &str, port: u16) -> Vec<LineRef> {
        KnownHostsFile::load(path)
            .unwrap()
            .lines_for_host(host, port)
            .iter()
            .filter(|l| l.key.is_ok())
            .map(|l| l.removal())
            .collect()
    }

    fn refusal<T: fmt::Debug>(r: Result<T, ReplaceError>) -> ReplaceRefusal {
        match r.unwrap_err() {
            ReplaceError::Refused(r) => r,
            ReplaceError::Io(e) => panic!("expected a refusal, got {e}"),
        }
    }

    #[test]
    fn replace_changes_one_line_and_keeps_every_other_byte() {
        for eol in ["\n", "\r\n"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("known_hosts");
            let before = format!("\u{feff}# my hosts{eol}a {ED_B}  a comment{eol}{eol}");
            let after = format!("*.lab {RSA}{eol}  zz.lab,yy.lab {ED_B}");
            let old = format!("{before}db {ED_A} old box{eol}{after}");
            std::fs::write(&path, &old).unwrap();
            let files = [path.clone()];
            let plan = KnownHosts::plan_replace(&files, "DB", 22, &key(ED_B)).unwrap();
            assert_eq!(plan.path, path);
            assert_eq!(plan.removed.len(), 1);
            assert_eq!(plan.removed[0].line, 4);
            assert!(plan.rewritten.is_empty() && plan.kept.is_empty());
            assert_eq!(plan.seen, seen(&path, "db", 22));
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                old,
                "planning only reads"
            );
            assert_eq!(
                KnownHosts::replace(&path, "DB", 22, &plan.seen, &key(ED_B), false).unwrap(),
                ReplaceOutcome::Replaced
            );
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                format!("{before}db {ED_B}{eol}{after}")
            );
            assert_eq!(
                std::fs::read_to_string(dir.path().join("known_hosts.old")).unwrap(),
                old
            );
            let kh = KnownHosts::load(&files).unwrap();
            assert_eq!(kh.check("db", 22, &key(ED_B)), HostKeyCheck::Known);
            assert!(matches!(
                kh.check("db", 22, &key(ED_A)),
                HostKeyCheck::Changed { .. }
            ));
        }
        // The replaced line is the last one, without a final newline: still none.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        std::fs::write(&path, format!("a {ED_B}\ndb {ED_A}")).unwrap();
        let s = seen(&path, "db", 22);
        KnownHosts::replace(&path, "db", 22, &s, &key(ED_B), false).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("a {ED_B}\ndb {ED_B}")
        );
    }

    #[test]
    fn replace_refuses_and_leaves_the_file_byte_identical() {
        let marker = |r: &ReplaceRefusal| matches!(r, ReplaceRefusal::Marker { .. });
        let pattern = |r: &ReplaceRefusal| matches!(r, ReplaceRefusal::Pattern { .. });
        let not_changed = |r: &ReplaceRefusal| *r == ReplaceRefusal::NotChanged;
        type Want<'a> = &'a dyn Fn(&ReplaceRefusal) -> bool;
        let db = format!("db {ED_A}\n");
        let cases: Vec<(&str, String, Want, Want)> = vec![
            (
                "CA for the host",
                format!("{db}@cert-authority db {RSA}\n"),
                &marker,
                &marker,
            ),
            (
                "CA by wildcard",
                format!("@cert-authority * {RSA}\n{db}"),
                &marker,
                &marker,
            ),
            (
                "CA not readable",
                format!("{db}@cert-authority db ssh-dss AAAA\n"),
                &marker,
                &marker,
            ),
            (
                "a marker of tomorrow",
                format!("{db}@future-thing d? {RSA}\n"),
                &marker,
                &marker,
            ),
            // `check` already says Revoked (or can't tell): nothing to replace; the plan names the line.
            (
                "revoked, same key",
                format!("{db}@revoked db {ED_B}\n"),
                &marker,
                &not_changed,
            ),
            (
                "revoked, other key",
                format!("{db}@revoked db {RSA}\n"),
                &marker,
                &marker,
            ),
            (
                "revoked, unreadable",
                format!("{db}@revoked db ssh-ed25519 AAAA\n"),
                &marker,
                &not_changed,
            ),
            ("wildcard", format!("{db}d* {RSA}\n"), &pattern, &pattern),
            (
                "wildcard beside the name",
                format!("db,*.lab {ED_A}\n"),
                &pattern,
                &pattern,
            ),
            (
                "negation",
                format!("db,!old.lab {ED_A}\n"),
                &pattern,
                &pattern,
            ),
            (
                "already known",
                format!("{db}db {ED_B}\n"),
                &not_changed,
                &|_| false,
            ),
            (
                "unknown",
                format!("other {ED_A}\n"),
                &not_changed,
                &not_changed,
            ),
            (
                "only unreadable",
                "db ssh-ed25519 AAAA\n".into(),
                &not_changed,
                &not_changed,
            ),
        ];
        for (what, text, want_plan, want) in cases {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("known_hosts");
            std::fs::write(&path, &text).unwrap();
            let r = refusal(KnownHosts::plan_replace(
                std::slice::from_ref(&path),
                "db",
                22,
                &key(ED_B),
            ));
            assert!(want_plan(&r), "{what}: plan says {r:?}");
            let s = seen(&path, "db", 22);
            match KnownHosts::replace(&path, "db", 22, &s, &key(ED_B), false) {
                Ok(o) => assert_eq!((what, o), ("already known", ReplaceOutcome::AlreadyKnown)),
                e => {
                    let r = refusal(e);
                    assert!(want(&r), "{what}: replace says {r:?}");
                }
            }
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "{what}");
            assert!(!dir.path().join("known_hosts.old").exists(), "{what}");
        }
    }

    #[test]
    fn replace_needs_exactly_the_lines_that_were_shown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let listed = format!("db {ED_A}\nx {ED_B}\ndb {RSA}\n");
        std::fs::write(&path, &listed).unwrap();
        let shown = seen(&path, "db", 22);
        assert_eq!(shown.len(), 2);
        let check = |what: &str, text: &str, seen: &[LineRef]| {
            std::fs::write(&path, text).unwrap();
            assert_eq!(
                refusal(KnownHosts::replace(
                    &path,
                    "db",
                    22,
                    seen,
                    &key(ED_B),
                    false
                )),
                ReplaceRefusal::FileChanged,
                "{what}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "{what}");
            assert!(!dir.path().join("known_hosts.old").exists(), "{what}");
        };
        check("a line missing from what was shown", &listed, &shown[..1]);
        check("nothing shown", &listed, &[]);
        let edited = format!("db {ED_A} edited\nx {ED_B}\ndb {RSA}\n");
        check("changed text", &edited, &shown);
        let appended = format!("{listed}db {EC}\n");
        check("a line appended after listing", &appended, &shown);
        let moved = format!("# new\n{listed}");
        check("lines moved", &moved, &shown);
        check("a line gone", &format!("db {ED_A}\nx {ED_B}\n"), &shown);
        // In the order given or not: the same set.
        std::fs::write(&path, &listed).unwrap();
        let reversed: Vec<LineRef> = shown.iter().rev().cloned().collect();
        KnownHosts::replace(&path, "db", 22, &reversed, &key(ED_B), false).unwrap();
    }

    #[test]
    fn replace_refuses_bad_names_read_only_files_and_a_second_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let text = format!("db {ED_A}\n");
        std::fs::write(&path, &text).unwrap();
        let s = seen(&path, "db", 22);
        for bad in ["*", "db,x", "", "a b", "!db", "@revoked", "#db", "[db]"] {
            assert_eq!(
                refusal(KnownHosts::replace(&path, bad, 22, &s, &key(ED_B), false)),
                ReplaceRefusal::InvalidHost,
                "{bad:?}"
            );
            assert_eq!(
                refusal(KnownHosts::plan_replace(
                    std::slice::from_ref(&path),
                    bad,
                    22,
                    &key(ED_B)
                )),
                ReplaceRefusal::InvalidHost
            );
        }
        // The host is also recorded in a file MyXterm doesn't write.
        let second = dir.path().join("known_hosts2");
        std::fs::write(&second, format!("# x\ndb {RSA}\n")).unwrap();
        assert_eq!(
            refusal(KnownHosts::plan_replace(
                &[path.clone(), second.clone()],
                "db",
                22,
                &key(ED_B)
            )),
            ReplaceRefusal::OtherFile {
                path: second.clone(),
                line: 2
            }
        );
        std::fs::write(&second, format!("@cert-authority *b {RSA}\n")).unwrap();
        assert!(matches!(
            refusal(KnownHosts::plan_replace(
                &[path.clone(), second],
                "db",
                22,
                &key(ED_B)
            )),
            ReplaceRefusal::Marker { line: 1, .. }
        ));
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&path, perms.clone()).unwrap();
        let writable_anyway = std::fs::OpenOptions::new().write(true).open(&path).is_ok();
        if !writable_anyway {
            // (root ignores the permission bits)
            for r in [
                KnownHosts::plan_replace(std::slice::from_ref(&path), "db", 22, &key(ED_B))
                    .map(|_| ()),
                KnownHosts::replace(&path, "db", 22, &s, &key(ED_B), false).map(|_| ()),
            ] {
                assert!(matches!(refusal(r), ReplaceRefusal::ReadOnly { .. }));
            }
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert!(!dir.path().join("known_hosts.old").exists());
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        std::fs::set_permissions(&path, perms).unwrap();
    }

    /// A folder that can't be written (no temporary file, no lock file) is found by the plan, before any confirmation.
    #[cfg(unix)]
    #[test]
    fn a_read_only_folder_is_refused_by_the_plan() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("ssh");
        std::fs::create_dir(&sub).unwrap();
        let path = sub.join("known_hosts");
        std::fs::write(&path, format!("db {ED_A}\n")).unwrap();
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o500)).unwrap();
        let root = std::fs::write(sub.join("probe"), "").is_ok();
        let r = KnownHosts::plan_replace(std::slice::from_ref(&path), "db", 22, &key(ED_B));
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o700)).unwrap();
        if !root {
            assert!(matches!(refusal(r), ReplaceRefusal::ReadOnly { .. }));
        }
        assert_eq!(
            KnownHosts::plan_replace(std::slice::from_ref(&path), "db", 22, &key(ED_B))
                .map(|p| p.removed.len())
                .unwrap(),
            1
        );
        assert!(
            !dir_names(&sub).iter().any(|n| n.contains(".tmp-")),
            "the probe is removed"
        );
    }

    #[test]
    fn a_line_with_other_names_loses_only_this_host() {
        for (line, host, port, rest) in [
            (format!("a,b,[c]:2222 {ED_A} note"), "b", 22, "a,[c]:2222"),
            (format!("a,b,[c]:2222 {ED_A} note"), "c", 2222, "a,b"),
            (format!("a,b,B,[c]:2222 {ED_A} note"), "B", 22, "a,[c]:2222"),
            (
                format!("db.lab,10.0.0.5 {ED_A} note"),
                "db.lab",
                22,
                "10.0.0.5",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("known_hosts");
            std::fs::write(&path, format!("# top\n\t{line}\nz {ED_B}\n")).unwrap();
            let files = [path.clone()];
            let old = KnownHosts::load(&files).unwrap();
            let plan = KnownHosts::plan_replace(&files, host, port, &key(ED_B)).unwrap();
            assert!(plan.removed.is_empty());
            assert_eq!(plan.rewritten[0].others.join(","), rest);
            KnownHosts::replace(&path, host, port, &plan.seen, &key(ED_B), false).unwrap();
            let name = lookup_name(host, port);
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                format!("# top\n{name} {ED_B}\n\t{rest} {ED_A} note\nz {ED_B}\n")
            );
            let new = KnownHosts::load(&files).unwrap();
            for (h, p) in [
                ("a", 22),
                ("b", 22),
                ("c", 2222),
                ("db.lab", 22),
                ("10.0.0.5", 22),
            ] {
                if lookup_name(h, p) == name {
                    continue;
                }
                for k in [ED_A, ED_B, RSA] {
                    assert!(
                        same_verdict(&old.check(h, p, &key(k)), &new.check(h, p, &key(k))),
                        "{h}:{p} changed for {k}"
                    );
                }
            }
        }
        // What would be left must stay a plain line: a comment or a marker by accident refuses.
        for rest in ["#a", "@revoked"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("known_hosts");
            let text = format!("db,{rest} {ED_A}\n");
            std::fs::write(&path, &text).unwrap();
            let s = seen(&path, "db", 22);
            let refused = KnownHosts::replace(&path, "db", 22, &s, &key(ED_B), false).unwrap_err();
            // The same words before anything is confirmed.
            let planned =
                KnownHosts::plan_replace(std::slice::from_ref(&path), "db", 22, &key(ED_B))
                    .unwrap_err();
            assert_eq!(planned.to_string(), refused.to_string());
            assert!(planned.to_string().contains("another line"), "{planned}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
            assert!(!dir.path().join("known_hosts.old").exists());
        }
    }

    #[test]
    fn every_recorded_key_type_goes_and_one_line_comes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let broken = "db ssh-ed25519 AAAA";
        std::fs::write(
            &path,
            format!("db {RSA}\nx {ED_A}\ndb {ED_A}\ndb {EC}\n{broken}\n"),
        )
        .unwrap();
        let files = [path.clone()];
        let plan = KnownHosts::plan_replace(&files, "db", 22, &key(ED_B)).unwrap();
        assert_eq!(
            plan.removed.iter().map(|l| l.line).collect::<Vec<_>>(),
            [1, 3, 4]
        );
        assert_eq!(
            plan.kept.len(),
            1,
            "the unreadable line is listed, and stays"
        );
        assert!(plan.kept[0].key.is_err());
        KnownHosts::replace(&path, "db", 22, &plan.seen, &key(ED_B), false).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("db {ED_B}\nx {ED_A}\n{broken}\n")
        );
        let kh = KnownHosts::load(&files).unwrap();
        for k in [RSA, ED_A, EC] {
            assert!(
                matches!(kh.check("db", 22, &key(k)), HostKeyCheck::Changed { .. }),
                "an old key is never trusted again"
            );
        }
    }

    #[test]
    fn hashed_lines_and_other_ports_are_replaced_in_kind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let mine = hashed_field("[db]:2222", &[7; 20]);
        let other = hashed_field("db", &[8; 20]);
        std::fs::write(&path, format!("{mine} {ED_A}\n{other} {ED_A}\n")).unwrap();
        let files = [path.clone()];
        let plan = KnownHosts::plan_replace(&files, "db", 2222, &key(ED_B)).unwrap();
        assert_eq!(plan.removed.len(), 1);
        assert!(plan.removed[0].hashed);
        // Asked for in clear text: the replaced line was hashed, so the new one is too.
        KnownHosts::replace(&path, "db", 2222, &plan.seen, &key(ED_B), false).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        // "[db]", not "db": the random salt in Base64 may well have a "db" in it.
        assert!(text.starts_with("|1|") && !text.contains("[db]"), "{text}");
        assert!(!text.contains(&mine));
        assert!(text.ends_with(&format!("\n{other} {ED_A}\n")));
        let kh = KnownHosts::load(&files).unwrap();
        assert_eq!(kh.check("db", 2222, &key(ED_B)), HostKeyCheck::Known);
        assert_eq!(kh.check("db", 22, &key(ED_A)), HostKeyCheck::Known);
        // In clear text, port form; and hashed when the setting asks for it.
        std::fs::write(&path, format!("[db]:2222 {ED_A}\ndb {ED_A}\n")).unwrap();
        let s = seen(&path, "db", 2222);
        KnownHosts::replace(&path, "db", 2222, &s, &key(ED_B), false).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!("[db]:2222 {ED_B}\ndb {ED_A}\n")
        );
        let s = seen(&path, "db", 2222);
        KnownHosts::replace(&path, "db", 2222, &s, &key(RSA), true).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().starts_with("|1|"));
    }

    #[test]
    fn of_two_writers_one_wins_and_the_other_refuses() {
        for round in 0..12 {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("known_hosts");
            std::fs::write(&path, format!("db {ED_A}\n")).unwrap();
            let s = seen(&path, "db", 22);
            let barrier = std::sync::Barrier::new(2);
            // Two replaces with different keys, then a replace against the first-use add of another host.
            let two = round % 2 == 0;
            let (a, b) = std::thread::scope(|t| {
                let a = t.spawn(|| {
                    barrier.wait();
                    KnownHosts::replace(&path, "db", 22, &s, &key(ED_B), false)
                        .is_ok_and(|o| o == ReplaceOutcome::Replaced)
                });
                let b = t.spawn(|| {
                    barrier.wait();
                    if two {
                        KnownHosts::replace(&path, "db", 22, &s, &key(RSA), false)
                            .is_ok_and(|o| o == ReplaceOutcome::Replaced)
                    } else {
                        KnownHosts::add(&path, "new", 22, &key(RSA), false).is_ok()
                    }
                });
                (a.join().unwrap(), b.join().unwrap())
            });
            let text = std::fs::read_to_string(&path).unwrap();
            if two {
                assert!(a != b, "exactly one replace wins");
                assert_eq!(text, format!("db {}\n", if a { ED_B } else { RSA }));
            } else {
                assert!(a && b, "both are written, whoever comes first");
                assert_eq!(text, format!("db {ED_B}\nnew {RSA}\n"));
            }
        }
    }

    /// Crash points: a temporary file left behind is never read as known_hosts, and a reader sees the old or the new
    /// file at every moment, never a partial one.
    #[test]
    fn a_crashed_or_running_replace_never_shows_a_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let old = format!("db {ED_A}\nx {RSA}\n");
        std::fs::write(&path, &old).unwrap();
        // Killed after writing half of the new content, before the rename.
        let real = std::fs::canonicalize(&path).unwrap();
        let (tmp, mut f) = create_temp(&real).unwrap();
        f.write_all(format!("db {}", &ED_B[..30]).as_bytes())
            .unwrap();
        drop(f);
        let files = [path.clone()];
        let kh = KnownHosts::load(&files).unwrap();
        assert_eq!(kh.check("db", 22, &key(ED_A)), HostKeyCheck::Known);
        assert!(matches!(
            kh.check("db", 22, &key(ED_B)),
            HostKeyCheck::Changed { .. }
        ));
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|t| {
            t.spawn(|| {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let kh = KnownHosts::load(&files).unwrap();
                    let known = [ED_A, ED_B]
                        .iter()
                        .filter(|k| kh.check("db", 22, &key(k)) == HostKeyCheck::Known)
                        .count();
                    assert_eq!(known, 1, "one of the two keys at every moment");
                    assert_eq!(kh.check("x", 22, &key(RSA)), HostKeyCheck::Known);
                }
            });
            for i in 0..30 {
                let next = if i % 2 == 0 { ED_B } else { ED_A };
                let s = seen(&path, "db", 22);
                KnownHosts::replace(&path, "db", 22, &s, &key(next), false).unwrap();
            }
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        assert!(tmp.exists(), "another writer's leftover is not touched");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
    }
}
