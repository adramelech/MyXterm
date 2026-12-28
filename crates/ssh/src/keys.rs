//! SSH key inventory and key generation (SSH-014, SSH-111). No UI and no vault: callers show the results and decide
//! where a passphrase goes.
//!
//! Policy (KEY_MANAGER_R1):
//! - **No own crypto.** Keys are generated, encrypted and parsed by `ssh-key` (the crate russh already uses): OpenSSH
//!   private-key format, `aes256-ctr` with `bcrypt-pbkdf` at 24 rounds (the OpenSSH 9.4+ default).
//! - **Private material stays in memory only as long as needed.** The inventory parses the OpenSSH envelope to learn
//!   whether a key is encrypted and what its public half is; the buffer is zeroized and the parsed key dropped at once.
//!   Nothing here returns private material.
//! - **Files are read through one hardened helper** (regular files only, size-capped, no blocking on a FIFO).
//! - **Generation never overwrites**: both files are created with `create_new` (private 0600 on Unix), anything this call
//!   created is removed on failure, and the written key is read back, decrypted and compared before success is reported.
//! - **Strings that came from files are sanitised for display** ([`display_safe`]): control and bidi characters are
//!   replaced and the length is capped.

use russh::keys::ssh_key::private::{EcdsaKeypair, Ed25519Keypair, KeypairData, RsaKeypair};
use russh::keys::ssh_key::public::KeyData;
use russh::keys::ssh_key::{
    Algorithm, Certificate, Cipher, EcdsaCurve, HashAlg, Kdf, LineEnding, PrivateKey, PublicKey,
};
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// Largest key, public-key or certificate file we read (an RSA-16384 private key is about 12 KiB).
pub const MAX_KEY_FILE_BYTES: u64 = 64 * 1024;
/// Directory entries looked at in one scan (bounded everything).
pub const MAX_SCAN_ENTRIES: usize = 512;
/// Agent identities listed at most.
pub const MAX_AGENT_IDENTITIES: usize = 256;
/// Longest string shown from a file (comments, key ids, principals).
const MAX_DISPLAY_CHARS: usize = 200;
/// bcrypt-pbkdf rounds for new encrypted keys: OpenSSH's default since 9.4.
pub const BCRYPT_ROUNDS: u32 = 24;
/// OpenSSH refuses passphrases shorter than five characters.
pub const MIN_PASSPHRASE_CHARS: usize = 5;
/// Longest key comment accepted when generating.
pub const MAX_COMMENT_CHARS: usize = 256;

/// Replaces control characters (C0, DEL, C1) and bidirectional-override/isolate marks with U+FFFD and caps the length.
/// Every string that came from a file, an agent or a server goes through this before it is shown.
pub fn display_safe(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(MAX_DISPLAY_CHARS * 4));
    for (n, c) in s.chars().enumerate() {
        if n == MAX_DISPLAY_CHARS {
            out.push('…');
            break;
        }
        out.push(if unsafe_for_display(c) { '\u{fffd}' } else { c });
    }
    out
}

fn unsafe_for_display(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{2069}'
                | '\u{feff}'
        )
}

/// Reads a small file without following it into a FIFO or device: opened non-blocking on Unix, checked to be a regular
/// file **through the open handle** (no metadata-then-open race), and capped at `max` bytes. The buffer zeroizes on drop.
pub fn read_small_file(path: &Path, max: u64) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    if meta.len() > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file too large"));
    }
    let mut buf = Zeroizing::new(Vec::with_capacity(meta.len() as usize));
    file.take(max + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file too large"));
    }
    Ok(buf)
}

/// Public facts about one key. Never carries private material.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyInfo {
    /// Algorithm name as OpenSSH writes it (`ssh-ed25519`, `ecdsa-sha2-nistp256`, `ssh-rsa` …).
    pub algorithm: String,
    /// Short human name: `Ed25519`, `ECDSA P-256`, `RSA` …
    pub kind: &'static str,
    /// Key size in bits, where it means something.
    pub bits: Option<u32>,
    /// `SHA256:<base64>`, exactly as `ssh-keygen -l` prints it.
    pub sha256: String,
    /// `MD5:aa:bb:…`, as `ssh-keygen -l -E md5` prints it (legacy; some network gear still shows only this).
    pub md5: String,
    /// The key's comment, display-safe.
    pub comment: String,
    key: KeyData,
}

impl fmt::Debug for KeyInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "KeyInfo({} {})", self.algorithm, self.sha256)
    }
}

impl KeyInfo {
    pub fn from_public(key: &PublicKey) -> KeyInfo {
        KeyInfo::from_key_data(key.key_data(), key.comment().as_str_lossy())
    }

    fn from_key_data(data: &KeyData, comment: &str) -> KeyInfo {
        let alg = data.algorithm();
        let (kind, bits) = match (&alg, data) {
            (Algorithm::Ed25519, _) => ("Ed25519", Some(256)),
            (Algorithm::Ecdsa { curve }, _) => match curve {
                EcdsaCurve::NistP256 => ("ECDSA P-256", Some(256)),
                EcdsaCurve::NistP384 => ("ECDSA P-384", Some(384)),
                EcdsaCurve::NistP521 => ("ECDSA P-521", Some(521)),
            },
            (Algorithm::Rsa { .. }, KeyData::Rsa(k)) => ("RSA", Some(k.key_size())),
            (Algorithm::SkEd25519, _) => ("Ed25519-SK (security key)", Some(256)),
            (Algorithm::SkEcdsaSha2NistP256, _) => ("ECDSA-SK P-256 (security key)", Some(256)),
            (Algorithm::Dsa, _) => ("DSA (obsolete)", Some(1024)),
            _ => ("Other", None),
        };
        let blob = data.encode_vec_or_empty();
        let md5 = md5::compute(&blob);
        let mut md5_text = String::from("MD5:");
        for (i, b) in md5.0.iter().enumerate() {
            if i > 0 {
                md5_text.push(':');
            }
            md5_text.push_str(&format!("{b:02x}"));
        }
        KeyInfo {
            algorithm: alg.as_str().to_string(),
            kind,
            bits,
            sha256: data.fingerprint(HashAlg::Sha256).to_string(),
            md5: md5_text,
            comment: display_safe(comment),
            key: data.clone(),
        }
    }

    /// Whether two infos describe the same key (comments ignored).
    pub fn same_key(&self, other: &KeyInfo) -> bool {
        self.key == other.key
    }

    /// `"<algorithm> <base64>"`, re-serialised from the parsed key (no comment): the exact line a deploy would send.
    pub fn openssh_public(&self) -> String {
        PublicKey::new(self.key.clone(), "")
            .to_openssh()
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }
}

trait EncodeOrEmpty {
    fn encode_vec_or_empty(&self) -> Vec<u8>;
}

impl EncodeOrEmpty for KeyData {
    fn encode_vec_or_empty(&self) -> Vec<u8> {
        PublicKey::new(self.clone(), "")
            .to_bytes()
            .unwrap_or_default()
    }
}

/// Private-key file formats we recognise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyFormat {
    /// The `BEGIN OPENSSH PRIVATE KEY` armour.
    OpenSsh,
    /// Legacy PEM (`BEGIN RSA/EC/DSA PRIVATE KEY`, PKCS#8).
    Pem,
    /// PuTTY `.ppk`.
    Ppk,
}

impl KeyFormat {
    pub fn label(self) -> &'static str {
        match self {
            KeyFormat::OpenSsh => "OpenSSH",
            KeyFormat::Pem => "PEM",
            KeyFormat::Ppk => "PuTTY PPK",
        }
    }
}

/// A certificate (`<name>-cert.pub`) next to a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertInfo {
    pub path: PathBuf,
    /// Display-safe key id.
    pub key_id: String,
    /// Display-safe principals (at most 16 shown).
    pub principals: Vec<String>,
    /// Seconds since the Unix epoch; `u64::MAX` = forever.
    pub valid_before: u64,
    /// SHA-256 fingerprint of the certified key.
    pub key_sha256: String,
}

/// One key in a directory: a private file, its `.pub`, a certificate, or any combination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyFileEntry {
    /// The file stem (`id_ed25519`), display-safe.
    pub name: String,
    pub private_path: Option<PathBuf>,
    pub public_path: Option<PathBuf>,
    pub format: Option<KeyFormat>,
    /// `None` = could not be told.
    pub encrypted: Option<bool>,
    /// From the `.pub` file, else from the private file's public half.
    pub key: Option<KeyInfo>,
    pub certificate: Option<CertInfo>,
    /// The `.pub` file holds a different key than the private file: `key` is then the private file's public half, and
    /// the `.pub` must not be offered for copying or deploying (KEY_MANAGER_R2 M3).
    pub public_conflict: bool,
    /// `key` was read from the private file itself (OpenSSH envelope, PPK public lines), not only from a `.pub`. Only
    /// such keys are offered for deploying (KEY_MANAGER_R3 M2): a `.pub` next to a PEM key can't be cross-checked.
    pub key_from_private: bool,
    /// Something the user should know (unparseable `.pub`, `.pub` that does not match the private key …).
    pub problems: Vec<String>,
}

/// The result of scanning a directory.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyScan {
    pub entries: Vec<KeyFileEntry>,
    /// More than [`MAX_SCAN_ENTRIES`] directory entries: the list is incomplete.
    pub truncated: bool,
}

#[derive(Default)]
struct Group {
    private: Option<PathBuf>,
    format: Option<KeyFormat>,
    encrypted: Option<bool>,
    private_public: Option<KeyInfo>,
    public: Option<PathBuf>,
    public_key: Option<KeyInfo>,
    cert: Option<CertInfo>,
    problems: Vec<String>,
}

/// Lists the keys in `dir` (normally `~/.ssh`). A missing directory is an empty list. Reads only files up to
/// [`MAX_KEY_FILE_BYTES`]; never returns private material.
pub fn scan_key_dir(dir: &Path) -> io::Result<KeyScan> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(KeyScan::default()),
        Err(e) => return Err(e),
    };
    let mut scan = KeyScan::default();
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for (n, ent) in rd.enumerate() {
        if n == MAX_SCAN_ENTRIES {
            scan.truncated = true;
            break;
        }
        let Ok(ent) = ent else { continue };
        let Ok(name) = ent.file_name().into_string() else {
            continue;
        };
        // Cheap pre-filter on the entry (the real regular-file check happens on the open handle).
        let Ok(ft) = ent.file_type() else { continue };
        if ft.is_dir() {
            continue;
        }
        let path = ent.path();
        if let Some(stem) = name.strip_suffix("-cert.pub") {
            let g = groups.entry(stem.to_string()).or_default();
            match read_text(&path).and_then(|t| {
                Certificate::from_openssh(t.trim())
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
            }) {
                Ok(cert) => {
                    g.cert = Some(CertInfo {
                        path,
                        key_id: display_safe(cert.key_id()),
                        principals: cert
                            .valid_principals()
                            .iter()
                            .take(16)
                            .map(|p| display_safe(p))
                            .collect(),
                        valid_before: cert.valid_before(),
                        key_sha256: cert.public_key().fingerprint(HashAlg::Sha256).to_string(),
                    })
                }
                Err(e) => g.problems.push(format!(
                    "{}: not a readable certificate ({})",
                    display_safe(&name),
                    display_safe(&e.to_string())
                )),
            }
        } else if let Some(stem) = name.strip_suffix(".pub") {
            let g = groups.entry(stem.to_string()).or_default();
            g.public = Some(path.clone());
            match read_text(&path).and_then(|t| {
                PublicKey::from_openssh(t.trim())
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
            }) {
                Ok(k) => g.public_key = Some(KeyInfo::from_public(&k)),
                Err(e) => g.problems.push(format!(
                    "{}: not a readable public key ({e})",
                    display_safe(&name)
                )),
            }
        } else {
            let Ok(meta) = ent.metadata() else { continue };
            if meta.len() > MAX_KEY_FILE_BYTES {
                continue;
            }
            let Ok(bytes) = read_small_file(&path, MAX_KEY_FILE_BYTES) else {
                continue;
            };
            let Some(found) = inspect_private(&bytes) else {
                continue;
            };
            drop(bytes);
            let g = groups.entry(name.clone()).or_default();
            g.private = Some(path);
            g.format = Some(found.format);
            g.encrypted = found.encrypted;
            g.private_public = found.public;
            if let Some(p) = found.problem {
                g.problems.push(p);
            }
        }
    }
    for (stem, g) in groups {
        let mut problems = g.problems;
        let public_conflict =
            matches!((&g.public_key, &g.private_public), (Some(a), Some(b)) if !a.same_key(b));
        if let (Some(a), Some(b)) = (&g.public_key, &g.private_public)
            && !a.same_key(b)
        {
            problems.push(format!(
                "{}.pub does not match the private key {} (the .pub says {}, the key file is {})",
                display_safe(&stem),
                display_safe(&stem),
                a.sha256,
                b.sha256
            ));
        }
        if let (Some(c), Some(k)) = (&g.cert, g.public_key.as_ref().or(g.private_public.as_ref()))
            && c.key_sha256 != k.sha256
        {
            problems.push("the certificate is for a different key".into());
        }
        scan.entries.push(KeyFileEntry {
            name: display_safe(&stem),
            private_path: g.private,
            public_path: g.public,
            format: g.format,
            encrypted: g.encrypted,
            public_conflict,
            key_from_private: g.private_public.is_some(),
            // The private file's own public half wins over a possibly planted `.pub` (KEY_MANAGER_R2 M3).
            key: g.private_public.or(g.public_key),
            certificate: g.cert,
            problems,
        });
    }
    Ok(scan)
}

fn read_text(path: &Path) -> io::Result<String> {
    let bytes = read_small_file(path, MAX_KEY_FILE_BYTES)?;
    std::str::from_utf8(&bytes)
        .map(str::to_string)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8"))
}

// The armour lines are split so secret scanners don't read this source as a key (they match the whole armour).
const OPENSSH_ARMOUR: &str = concat!("-----BEGIN OPENSSH ", "PRIVATE KEY-----");
const PKCS8_ENCRYPTED_ARMOUR: &str = concat!("-----BEGIN ENCRYPTED ", "PRIVATE KEY-----");

struct PrivateFacts {
    format: KeyFormat,
    encrypted: Option<bool>,
    public: Option<KeyInfo>,
    problem: Option<String>,
}

/// Recognises a private-key file by its header. Returns `None` for anything that is not a key.
fn inspect_private(bytes: &[u8]) -> Option<PrivateFacts> {
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let head = text.trim_start();
    if head.starts_with(OPENSSH_ARMOUR) {
        // Parses the envelope only: the public half and the cipher name are in the clear; an encrypted key is not
        // decrypted. For an unencrypted key this does decode the private key, which is dropped right here.
        return Some(match PrivateKey::from_openssh(head) {
            Ok(k) => PrivateFacts {
                format: KeyFormat::OpenSsh,
                encrypted: Some(k.is_encrypted()),
                public: Some(KeyInfo::from_public(k.public_key())),
                problem: None,
            },
            Err(e) => PrivateFacts {
                format: KeyFormat::OpenSsh,
                encrypted: None,
                public: None,
                problem: Some(format!("the key file could not be read ({e})")),
            },
        });
    }
    if head.starts_with(PKCS8_ENCRYPTED_ARMOUR) {
        return Some(PrivateFacts {
            format: KeyFormat::Pem,
            encrypted: Some(true),
            public: None,
            problem: None,
        });
    }
    if head.starts_with("-----BEGIN ")
        && head
            .lines()
            .next()
            .is_some_and(|l| l.ends_with("PRIVATE KEY-----"))
    {
        let encrypted = head
            .lines()
            .take(4)
            .any(|l| l.trim() == "Proc-Type: 4,ENCRYPTED");
        return Some(PrivateFacts {
            format: KeyFormat::Pem,
            encrypted: Some(encrypted),
            public: None,
            problem: None,
        });
    }
    if head.starts_with("PuTTY-User-Key-File-") {
        let mut encrypted = None;
        let mut public = None;
        let mut lines = head.lines();
        while let Some(l) = lines.next() {
            if let Some(v) = l.strip_prefix("Encryption:") {
                encrypted = Some(v.trim() != "none");
            } else if let Some(n) = l.strip_prefix("Public-Lines:") {
                let n: usize = n.trim().parse().ok().filter(|n| *n <= 64)?;
                let b64: String = lines.by_ref().take(n).map(str::trim).collect();
                public = russh::keys::parse_public_key_base64(&b64)
                    .ok()
                    .map(|k| KeyInfo::from_public(&k));
            }
        }
        return Some(PrivateFacts {
            format: KeyFormat::Ppk,
            encrypted,
            public,
            problem: None,
        });
    }
    None
}

/// The most memory (KiB) and work (KiB × passes) a `.ppk` file may ask of Argon2: 1 GiB, 64 GiB in all. PuTTYgen
/// writes 8 MiB and a few dozen passes; a damaged number must not take the computer's memory.
const PPK_MAX_MEMORY_KIB: u64 = 1024 * 1024;
const PPK_MAX_WORK_KIB: u64 = 64 * PPK_MAX_MEMORY_KIB;

/// `Some` for a PuTTY `.ppk` file that needs its passphrase, with the SHA256 fingerprint its public lines give (`None`
/// inside when they can't be read). An error says why its passphrase can't be used.
pub(crate) fn locked_ppk(text: &str) -> Result<Option<Option<String>>, &'static str> {
    if !text.trim_start().starts_with("PuTTY-User-Key-File-") {
        return Ok(None);
    }
    let Some(facts) = inspect_private(text.as_bytes()).filter(|f| f.encrypted == Some(true)) else {
        return Ok(None);
    };
    let number = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name))
            .map(|v| v.trim().parse::<u64>().unwrap_or(u64::MAX))
    };
    let memory = number("Argon2-Memory:").unwrap_or(0);
    let passes = number("Argon2-Passes:").unwrap_or(0);
    if memory > PPK_MAX_MEMORY_KIB || memory.saturating_mul(passes) > PPK_MAX_WORK_KIB {
        return Err("its passphrase settings need too much memory or time");
    }
    Ok(Some(facts.public.map(|k| k.sha256)))
}

/// Why a private key file that isn't waiting for a passphrase can't be used.
pub(crate) fn unsupported_phrase(text: &str) -> String {
    let cipher = text
        .lines()
        .take(6)
        .find_map(|l| l.strip_prefix("DEK-Info:"))
        .and_then(|v| v.split(',').next())
        .map(str::trim)
        .filter(|c| c.len() <= 32 && c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    match cipher {
        Some(c) => format!(
            "encrypted with {c}, which isn't supported; `ssh-keygen -p -f` on a copy converts it"
        ),
        None => "unsupported format".into(),
    }
}

/// The key in the OpenSSH private-key file `path`. Nothing for other formats: OpenSSH can't load a PuTTY file, and a PEM
/// file doesn't say which key it is (a `.pub` beside it proves nothing: KEY_MANAGER_R3 M2).
pub(crate) fn openssh_key(path: &Path) -> Option<KeyInfo> {
    let bytes = read_small_file(path, MAX_KEY_FILE_BYTES).ok()?;
    inspect_private(&bytes)
        .filter(|f| f.format == KeyFormat::OpenSsh)?
        .public
}

// ---------------------------------------------------------------------------------------------------------------------
// Generation
// ---------------------------------------------------------------------------------------------------------------------

/// Key types offered for generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyType {
    #[default]
    Ed25519,
    EcdsaP256,
    EcdsaP384,
    Rsa3072,
    Rsa4096,
}

impl KeyType {
    pub const ALL: [KeyType; 5] = [
        KeyType::Ed25519,
        KeyType::EcdsaP256,
        KeyType::EcdsaP384,
        KeyType::Rsa3072,
        KeyType::Rsa4096,
    ];

    pub fn label(self) -> &'static str {
        match self {
            KeyType::Ed25519 => "Ed25519",
            KeyType::EcdsaP256 => "ECDSA P-256",
            KeyType::EcdsaP384 => "ECDSA P-384",
            KeyType::Rsa3072 => "RSA 3072",
            KeyType::Rsa4096 => "RSA 4096",
        }
    }

    /// The file name `ssh-keygen` would pick.
    pub fn default_file_name(self) -> &'static str {
        match self {
            KeyType::Ed25519 => "id_ed25519",
            KeyType::EcdsaP256 | KeyType::EcdsaP384 => "id_ecdsa",
            KeyType::Rsa3072 | KeyType::Rsa4096 => "id_rsa",
        }
    }
}

/// Names that already mean something in `~/.ssh`, or that Windows reserves.
const RESERVED_NAMES: [&str; 9] = [
    "known_hosts",
    "known_hosts2",
    "known_hosts.old",
    "authorized_keys",
    "authorized_keys2",
    "config",
    "environment",
    "rc",
    "allowed_signers",
];
const WINDOWS_DEVICES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// A key file name must be a plain name inside the key directory: 1–64 of `A–Z a–z 0–9 . _ -`, not starting with `.`
/// or `-`, not ending in `.pub` or `.`, not an OpenSSH control file and not a Windows device name.
pub fn validate_key_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err("Use 1 to 64 characters.".into());
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err("Use only letters, digits, dot, underscore and hyphen.".into());
    }
    if name.starts_with(['.', '-']) || name.ends_with('.') {
        return Err("The name cannot start with a dot or hyphen or end with a dot.".into());
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".pub") {
        return Err("Leave out .pub: it is added for the public key.".into());
    }
    if ["-cert", ".old", ".tmp", ".bak", ".lock"]
        .iter()
        .any(|s| lower.ends_with(s))
        || lower.contains(".tmp-")
    {
        return Err("That ending is used for certificates, backups or temporary files.".into());
    }
    let base = lower.split('.').next().unwrap_or("");
    if RESERVED_NAMES.contains(&lower.as_str()) || WINDOWS_DEVICES.contains(&base) {
        return Err(format!("\"{name}\" is a reserved name."));
    }
    Ok(())
}

/// A comment is one line of printable text, at most [`MAX_COMMENT_CHARS`] characters.
pub fn validate_comment(comment: &str) -> Result<(), String> {
    if comment.chars().count() > MAX_COMMENT_CHARS {
        return Err(format!(
            "Use at most {MAX_COMMENT_CHARS} characters in the comment."
        ));
    }
    if comment.chars().any(unsafe_for_display) {
        return Err("The comment cannot contain control or direction characters.".into());
    }
    Ok(())
}

/// What to generate.
pub struct KeyGenRequest {
    pub key_type: KeyType,
    /// The directory (created 0700 if missing; an existing one is not changed).
    pub dir: PathBuf,
    /// Validated with [`validate_key_name`].
    pub name: String,
    pub comment: String,
    /// `None` = no passphrase (an explicit choice in the UI). Otherwise at least [`MIN_PASSPHRASE_CHARS`] characters.
    pub passphrase: Option<Zeroizing<String>>,
}

impl fmt::Debug for KeyGenRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyGenRequest")
            .field("key_type", &self.key_type)
            .field("dir", &self.dir)
            .field("name", &self.name)
            .field("passphrase", &self.passphrase.as_ref().map(|_| "<set>"))
            .finish()
    }
}

/// The files written and the new key's public facts.
#[derive(Debug, Clone)]
pub struct GeneratedKey {
    pub private_path: PathBuf,
    pub public_path: PathBuf,
    pub info: KeyInfo,
    pub encrypted: bool,
}

/// Paths a request would write: `(private, public)`.
pub fn key_paths(dir: &Path, name: &str) -> (PathBuf, PathBuf) {
    (dir.join(name), dir.join(format!("{name}.pub")))
}

/// Generates a key and writes it. Slow for RSA (seconds): call it off the UI thread.
pub fn generate_key(req: &KeyGenRequest) -> Result<GeneratedKey, String> {
    validate_key_name(&req.name)?;
    validate_comment(&req.comment)?;
    if let Some(p) = &req.passphrase
        && p.chars().count() < MIN_PASSPHRASE_CHARS
    {
        return Err(format!(
            "Use a passphrase of at least {MIN_PASSPHRASE_CHARS} characters, or choose no passphrase."
        ));
    }
    check_target(&req.dir, &req.name)?;

    // `UnwrapErr` panics only if the operating system's random source fails; that becomes an error here, not a crash.
    let made = std::panic::catch_unwind(|| make_key(req))
        .map_err(|_| "The system random number generator failed.".to_string())??;
    save_key(&req.dir, &req.name, made, req.passphrase.as_ref())
}

/// What a new key file needs before anything slow starts: a plain name and no file in the way.
fn check_target(dir: &Path, name: &str) -> Result<(), String> {
    validate_key_name(name)?;
    let (private_path, public_path) = key_paths(dir, name);
    for p in [&private_path, &public_path] {
        if std::fs::symlink_metadata(p).is_ok() {
            return Err(format!(
                "{} already exists. Choose another name: existing keys are never overwritten.",
                p.display()
            ));
        }
    }
    Ok(())
}

/// Writes an unencrypted `key` as an OpenSSH key pair, encrypted with `passphrase` if there is one, and reads it back.
/// Never overwrites a file; whatever this call created is removed on failure.
pub(crate) fn save_key(
    dir: &Path,
    name: &str,
    key: PrivateKey,
    passphrase: Option<&Zeroizing<String>>,
) -> Result<GeneratedKey, String> {
    check_target(dir, name)?;
    let made = match passphrase {
        Some(p) => {
            let locked =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| encrypt(&key, p)))
                    .map_err(|_| "The system random number generator failed.".to_string())??;
            drop(key);
            locked
        }
        None => key,
    };
    let (private_path, public_path) = key_paths(dir, name);
    ensure_dir(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    remove_leftovers(dir, std::time::SystemTime::now());
    let private_text = made
        .to_openssh(LineEnding::LF)
        .map_err(|e| format!("Could not encode the key: {e}"))?;
    let public_text = made
        .public_key()
        .to_openssh()
        .map_err(|e| format!("Could not encode the public key: {e}"))?;
    let info = KeyInfo::from_public(made.public_key());
    let encrypted = made.is_encrypted();
    drop(made);

    write_new(&private_path, private_text.as_bytes(), true)
        .map_err(|e| format!("Could not write {}: {e}", private_path.display()))?;
    drop(private_text);
    if let Err(e) = write_new(&public_path, format!("{public_text}\n").as_bytes(), false) {
        let _ = std::fs::remove_file(&private_path);
        return Err(format!("Could not write {}: {e}", public_path.display()));
    }
    sync_dir(dir);

    if let Err(e) = self_check(passphrase, &private_path, &public_path, &info) {
        let _ = std::fs::remove_file(&private_path);
        let _ = std::fs::remove_file(&public_path);
        return Err(format!(
            "The written key did not read back correctly ({e}); both files were removed."
        ));
    }
    Ok(GeneratedKey {
        private_path,
        public_path,
        info,
        encrypted,
    })
}

fn make_key(req: &KeyGenRequest) -> Result<PrivateKey, String> {
    use getrandom::rand_core::UnwrapErr;
    let mut rng = UnwrapErr(getrandom::SysRng);
    let data: KeypairData = match req.key_type {
        KeyType::Ed25519 => Ed25519Keypair::random(&mut rng).into(),
        KeyType::EcdsaP256 => EcdsaKeypair::random(&mut rng, EcdsaCurve::NistP256)
            .map_err(|e| e.to_string())?
            .into(),
        KeyType::EcdsaP384 => EcdsaKeypair::random(&mut rng, EcdsaCurve::NistP384)
            .map_err(|e| e.to_string())?
            .into(),
        KeyType::Rsa3072 => RsaKeypair::random(&mut rng, 3072)
            .map_err(|e| e.to_string())?
            .into(),
        KeyType::Rsa4096 => RsaKeypair::random(&mut rng, 4096)
            .map_err(|e| e.to_string())?
            .into(),
    };
    PrivateKey::new(data, req.comment.as_str()).map_err(|e| e.to_string())
}

fn encrypt(key: &PrivateKey, pass: &Zeroizing<String>) -> Result<PrivateKey, String> {
    use getrandom::rand_core::{Rng, UnwrapErr};
    let mut rng = UnwrapErr(getrandom::SysRng);
    let mut salt = vec![0u8; 16];
    rng.fill_bytes(&mut salt);
    key.encrypt_with(
        Cipher::Aes256Ctr,
        Kdf::Bcrypt {
            salt,
            rounds: BCRYPT_ROUNDS,
        },
        rng.next_u32(),
        pass.as_bytes(),
    )
    .map_err(|e| format!("Could not encrypt the key: {e}"))
}

/// Reads both files back: the private key parses, decrypts with the passphrase (if any) and matches the public key.
fn self_check(
    passphrase: Option<&Zeroizing<String>>,
    private_path: &Path,
    public_path: &Path,
    info: &KeyInfo,
) -> Result<(), String> {
    let bytes = read_small_file(private_path, MAX_KEY_FILE_BYTES).map_err(|e| e.to_string())?;
    let key = PrivateKey::from_openssh(&*bytes).map_err(|e| e.to_string())?;
    drop(bytes);
    let key = match passphrase {
        Some(p) => {
            if !key.is_encrypted() {
                return Err("the key is not encrypted".into());
            }
            key.decrypt(p.as_bytes()).map_err(|e| e.to_string())?
        }
        None => key,
    };
    if key.public_key().key_data() != &info.key {
        return Err("the private key does not match".into());
    }
    drop(key);
    let public = PublicKey::from_openssh(read_text(public_path).map_err(|e| e.to_string())?.trim())
        .map_err(|e| e.to_string())?;
    if public.key_data() != &info.key {
        return Err("the public key does not match".into());
    }
    Ok(())
}

/// Creates the key directory (0700 on Unix) if it is missing. An existing directory is left as it is.
fn ensure_dir(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// Writes a new file and never replaces anything, including a symlink planted at the path. It gets its name when it is
/// complete and on the disk: a crash leaves no cut key under a name that is used, only a `….tmp-…` file, which the next new
/// key removes ([`remove_leftovers`]).
fn write_new(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let mut unique = [0u8; 8];
    getrandom::fill(&mut unique).map_err(io::Error::other)?;
    let mut temp = path.as_os_str().to_owned();
    temp.push(format!(".tmp-{}", data_encoding::HEXLOWER.encode(&unique)));
    let temp = PathBuf::from(temp);
    create_new(&temp, bytes, private)?;
    let named = match std::fs::hard_link(&temp, path) {
        // No hard links here (exFAT, some network shares): written in place. A rename could replace a file that
        // appeared meanwhile.
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => create_new(path, bytes, private),
        named => named,
    };
    let _ = std::fs::remove_file(&temp);
    named
}

/// Removes what [`write_new`] left in `dir` when the computer or the program stopped in the middle of it: a whole or a
/// cut private key that nobody knows of. Only plain files with exactly such a name, and none from the last hour: another
/// MyXterm may be writing it.
fn remove_leftovers(dir: &Path, now: std::time::SystemTime) {
    let ours = |name: &str| {
        name.rsplit_once(".tmp-").is_some_and(|(key, unique)| {
            let key = key.strip_suffix(".pub").unwrap_or(key);
            let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
            unique.len() == 16 && unique.bytes().all(hex) && validate_key_name(key).is_ok()
        })
    };
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if !e.file_name().to_str().is_some_and(ours) {
            continue;
        }
        // Of the entry itself: a link is no plain file.
        let old = e.metadata().is_ok_and(|m| {
            let age = m.modified().ok().and_then(|t| now.duration_since(t).ok());
            m.is_file() && age.is_some_and(|a| a.as_secs() > 3600)
        });
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// A new file that must not exist: mode 0600 for a private key and 0644 for a public key on Unix (on Windows it has the
/// rights of its folder), flushed to disk. A partly written file is removed.
fn create_new(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(if private { 0o600 } else { 0o644 });
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut file = opts.open(path)?;
    let res = file.write_all(bytes).and_then(|()| file.sync_all());
    if res.is_err() {
        drop(file);
        let _ = std::fs::remove_file(path);
    }
    res
}

fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key file gets its name when it is complete. What is in the way stays, and no temporary file is left.
    #[test]
    fn a_new_file_appears_whole_or_not_at_all() {
        let d = std::env::temp_dir().join(format!("myxterm-write-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("k");
        write_new(&path, b"key", true).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"key");
        let again = write_new(&path, b"other", true).unwrap_err();
        assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"key");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, symlink};
            let meta = std::fs::metadata(&path).unwrap();
            assert_eq!((meta.mode() & 0o777, meta.nlink()), (0o600, 1));
            symlink(d.join("nowhere"), d.join("planted")).unwrap();
            assert!(write_new(&d.join("planted"), b"key", true).is_err());
            assert!(!d.join("nowhere").exists());
        }
        std::fs::remove_dir_all(&d).unwrap();
        // Never written under the final name: a crash would leave a cut key there.
        let code = include_str!("keys.rs");
        let body = code.split("fn write_new(").nth(1).unwrap();
        let body = body.split("\nfn ").next().unwrap();
        let (temp, named) = (
            body.find("create_new(&temp"),
            body.find("hard_link(&temp, path)"),
        );
        assert!(temp.unwrap() < named.unwrap());
    }

    #[test]
    fn what_a_crash_left_is_removed_and_nothing_else() {
        let d = std::env::temp_dir().join(format!("myxterm-leftovers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let ours = ["lab.tmp-0123456789abcdef", "lab.pub.tmp-0123456789abcdef"];
        let others = [
            "lab",
            "lab.tmp-0123456789abcde",
            "lab.tmp-0123456789ABCDEF",
            "known_hosts.tmp-0123456789abcdef",
            ".x.tmp-0123456789abcdef",
        ];
        for name in ours.iter().chain(&others) {
            std::fs::write(d.join(name), "x").unwrap();
        }
        let names = || {
            let all = std::fs::read_dir(&d).unwrap();
            let mut all: Vec<_> = all.map(|e| e.unwrap().file_name()).collect();
            all.sort();
            all
        };
        let now = std::time::SystemTime::now();
        remove_leftovers(&d, now);
        assert_eq!(names().len(), 7, "one that is being written stays");
        remove_leftovers(&d, now + std::time::Duration::from_secs(4000));
        let mut kept = others.map(std::ffi::OsString::from);
        kept.sort();
        assert_eq!(names(), kept);
        std::fs::remove_dir_all(&d).unwrap();
    }

    fn req(dir: &Path, t: KeyType, pass: Option<&str>) -> KeyGenRequest {
        KeyGenRequest {
            key_type: t,
            dir: dir.to_path_buf(),
            name: t.default_file_name().to_string(),
            comment: "test@myxterm".into(),
            passphrase: pass.map(|p| Zeroizing::new(p.to_string())),
        }
    }

    /// A damaged or hostile `.ppk` can't ask Argon2 for the computer's memory, and an old PEM cipher is named.
    #[test]
    fn ppk_costs_are_bounded_and_pem_ciphers_named() {
        let ppk = include_str!("../tests/ppk/id_ed25519_enc.ppk");
        assert!(matches!(locked_ppk(ppk), Ok(Some(Some(f))) if f.starts_with("SHA256:")));
        assert_eq!(locked_ppk("-----BEGIN"), Ok(None));
        for (from, to) in [
            ("Argon2-Memory: 8192", "Argon2-Memory: 4294967295"),
            ("Argon2-Passes: 34", "Argon2-Passes: 4294967295"),
        ] {
            assert!(ppk.contains(from));
            assert!(locked_ppk(&ppk.replace(from, to)).is_err(), "{to}");
        }
        let pem = "x\nProc-Type: 4,ENCRYPTED\nDEK-Info: DES-EDE3-CBC,00\n";
        assert!(unsupported_phrase(pem).contains("DES-EDE3-CBC"));
        assert_eq!(unsupported_phrase("x"), "unsupported format");
    }

    #[test]
    fn display_safe_strips_controls_and_bidi() {
        assert_eq!(display_safe("a\u{1b}[31mb"), "a\u{fffd}[31mb");
        assert_eq!(display_safe("x\u{202e}y\u{2066}"), "x\u{fffd}y\u{fffd}");
        assert_eq!(display_safe("é ok"), "é ok");
        assert_eq!(display_safe("a\u{2028}b\u{200b}"), "a\u{fffd}b\u{fffd}");
        let long = "a".repeat(500);
        assert_eq!(display_safe(&long).chars().count(), MAX_DISPLAY_CHARS + 1);
    }

    #[test]
    fn key_names_are_plain() {
        for ok in ["id_ed25519", "work-2026.key", "a"] {
            assert!(validate_key_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "../x",
            "a/b",
            "a\\b",
            ".hidden",
            "-x",
            "x.pub",
            "X.PUB",
            "id-cert",
            "key.old",
            "known_hosts.tmp-1a",
            "known_hosts",
            "config",
            "authorized_keys",
            "CON",
            "con.txt",
            "lpt1",
            "a:b",
            "a b",
            "x.",
            "é",
        ] {
            assert!(validate_key_name(bad).is_err(), "{bad}");
        }
        assert!(validate_key_name(&"a".repeat(65)).is_err());
        assert!(validate_comment("me@host").is_ok());
        assert!(validate_comment("a\nb").is_err());
        assert!(validate_comment("a\u{202e}b").is_err());
    }

    #[test]
    fn ed25519_round_trip_unencrypted() {
        let dir = tempfile::tempdir().unwrap();
        let g = generate_key(&req(dir.path(), KeyType::Ed25519, None)).unwrap();
        assert!(!g.encrypted);
        assert_eq!(g.info.kind, "Ed25519");
        assert!(g.info.sha256.starts_with("SHA256:"));
        let scan = scan_key_dir(dir.path()).unwrap();
        assert_eq!(scan.entries.len(), 1);
        let e = &scan.entries[0];
        assert_eq!(e.encrypted, Some(false));
        assert_eq!(e.format, Some(KeyFormat::OpenSsh));
        assert_eq!(e.key.as_ref().unwrap().sha256, g.info.sha256);
        assert_eq!(e.key.as_ref().unwrap().comment, "test@myxterm");
        assert!(e.problems.is_empty(), "{:?}", e.problems);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&g.private_path)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
            let mode = std::fs::metadata(&g.public_path)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o644);
        }
    }

    #[test]
    fn encrypted_key_needs_the_passphrase() {
        let dir = tempfile::tempdir().unwrap();
        let g = generate_key(&req(dir.path(), KeyType::EcdsaP256, Some("correct horse"))).unwrap();
        assert!(g.encrypted);
        let text = std::fs::read_to_string(&g.private_path).unwrap();
        let k = PrivateKey::from_openssh(&text).unwrap();
        assert!(k.is_encrypted());
        assert!(matches!(k.kdf(), Kdf::Bcrypt { rounds, .. } if *rounds == BCRYPT_ROUNDS));
        assert!(k.decrypt("wrong pass").is_err());
        assert!(russh::keys::decode_secret_key(&text, None).is_err());
        let ok = russh::keys::decode_secret_key(&text, Some("correct horse")).unwrap();
        assert_eq!(
            ok.public_key().fingerprint(HashAlg::Sha256).to_string(),
            g.info.sha256
        );
        let scan = scan_key_dir(dir.path()).unwrap();
        assert_eq!(scan.entries[0].encrypted, Some(true));
        assert_eq!(scan.entries[0].key.as_ref().unwrap().bits, Some(256));
    }

    #[test]
    fn short_passphrase_and_existing_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(generate_key(&req(dir.path(), KeyType::Ed25519, Some("abcd"))).is_err());
        assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
        // An existing .pub alone blocks generation, and nothing is touched.
        std::fs::write(dir.path().join("id_ed25519.pub"), "keep me").unwrap();
        let err = generate_key(&req(dir.path(), KeyType::Ed25519, None)).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        assert!(!dir.path().join("id_ed25519").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("id_ed25519.pub")).unwrap(),
            "keep me"
        );
        // A second generation never overwrites the first.
        let other = tempfile::tempdir().unwrap();
        let first = generate_key(&req(other.path(), KeyType::Ed25519, None)).unwrap();
        let before = std::fs::read(&first.private_path).unwrap();
        assert!(generate_key(&req(other.path(), KeyType::Ed25519, None)).is_err());
        assert_eq!(std::fs::read(&first.private_path).unwrap(), before);
    }

    #[test]
    fn missing_directory_is_created_private() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("new").join(".ssh");
        generate_key(&req(&sub, KeyType::Ed25519, None)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&sub).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[test]
    fn rsa_sizes() {
        for (t, bits) in [(KeyType::Rsa3072, 3072), (KeyType::Rsa4096, 4096)] {
            let dir = tempfile::tempdir().unwrap();
            let g = generate_key(&req(dir.path(), t, None)).unwrap();
            assert_eq!(g.info.bits, Some(bits));
            assert_eq!(g.info.algorithm, "ssh-rsa");
        }
    }

    #[test]
    fn matches_ssh_keygen_when_available() {
        let Ok(out) = std::process::Command::new("ssh-keygen").arg("-V").output() else {
            // CI runners all have OpenSSH: there the oracle must run, not skip (KEY_MANAGER_R2 S9).
            assert!(
                std::env::var_os("CI").is_none(),
                "ssh-keygen is required in CI"
            );
            eprintln!("ssh-keygen not installed: oracle skipped");
            return;
        };
        let _ = out;
        let dir = tempfile::tempdir().unwrap();
        for (t, pass) in [
            (KeyType::Ed25519, Some("secret phrase")),
            (KeyType::EcdsaP384, None),
            (KeyType::Rsa3072, Some("rsa passphrase")),
        ] {
            let mut r = req(dir.path(), t, pass);
            r.name = format!("k_{}", t.default_file_name());
            let g = generate_key(&r).unwrap();
            for (flag, want) in [("sha256", &g.info.sha256), ("md5", &g.info.md5)] {
                let out = std::process::Command::new("ssh-keygen")
                    .args(["-l", "-E", flag, "-f"])
                    .arg(&g.public_path)
                    .output()
                    .unwrap();
                let text = String::from_utf8_lossy(&out.stdout);
                assert!(text.contains(want.as_str()), "{flag}: {text} vs {want}");
            }
            // ssh-keygen reads our private key (with the passphrase) and derives the same public key.
            let mut cmd = std::process::Command::new("ssh-keygen");
            cmd.arg("-y")
                .arg("-P")
                .arg(pass.unwrap_or(""))
                .arg("-f")
                .arg(&g.private_path);
            let out = cmd.output().unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let derived =
                PublicKey::from_openssh(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
            assert_eq!(KeyInfo::from_public(&derived).sha256, g.info.sha256);
        }
    }

    #[test]
    fn scan_reports_formats_and_mismatches() {
        let dir = tempfile::tempdir().unwrap();
        let a = generate_key(&KeyGenRequest {
            name: "a".into(),
            ..req(dir.path(), KeyType::Ed25519, None)
        })
        .unwrap();
        let b = generate_key(&KeyGenRequest {
            name: "b".into(),
            ..req(dir.path(), KeyType::Ed25519, None)
        })
        .unwrap();
        // a.pub now holds b's key: flagged.
        std::fs::remove_file(&a.public_path).unwrap();
        std::fs::copy(&b.public_path, &a.public_path).unwrap();
        std::fs::write(
            dir.path().join("legacy"),
            // A fake legacy PEM header (no key inside), armour split for secret scanners.
            format!(
                "-----BEGIN RSA {pk}-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nAAAA\n-----END RSA {pk}-----\n",
                pk = "PRIVATE KEY"
            ),
        )
        .unwrap();
        std::fs::write(dir.path().join("known_hosts"), "host ssh-ed25519 AAAA\n").unwrap();
        std::fs::write(dir.path().join("broken.pub"), "ssh-ed25519 !!!\n").unwrap();
        let scan = scan_key_dir(dir.path()).unwrap();
        let by = |n: &str| scan.entries.iter().find(|e| e.name == n).unwrap();
        assert!(
            by("a")
                .problems
                .iter()
                .any(|p| p.contains("does not match"))
        );
        assert!(by("b").problems.is_empty());
        // The private key's own public half is shown, never the planted .pub.
        assert!(by("a").public_conflict);
        assert_eq!(by("a").key.as_ref().unwrap().sha256, a.info.sha256);
        assert!(!by("b").public_conflict);
        assert!(by("b").key_from_private);
        // A PEM key's public half can't be read without decrypting: its .pub is not trusted for deploying.
        assert!(!by("legacy").key_from_private);
        assert_eq!(by("legacy").format, Some(KeyFormat::Pem));
        assert_eq!(by("legacy").encrypted, Some(true));
        assert!(!by("broken").problems.is_empty());
        assert!(scan.entries.iter().all(|e| e.name != "known_hosts"));
    }

    #[cfg(unix)]
    #[test]
    fn fifo_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("id_fifo");
        let ok = std::process::Command::new("mkfifo").arg(&fifo).status();
        if !ok.is_ok_and(|s| s.success()) {
            return;
        }
        assert!(read_small_file(&fifo, 1024).is_err());
        assert!(scan_key_dir(dir.path()).unwrap().entries.is_empty());
    }
}
