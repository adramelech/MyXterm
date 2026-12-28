//! Reads the private keys Xshell keeps in its key store (`SECSH/UserKeys/<name>.pri`) and copies them to `~/.ssh` as
//! OpenSSH keys (SESS-133): [`find_dir`], [`look_up`], [`import`]. The originals are never changed.
//!
//! Format, worked out from key files next to Xshell's own OpenSSH exports of the same keys (there is no public
//! description): text lines `---- BEGIN NSSSH PRIVATE KEY ----`, `Comment: …`, `Key: <lines>, <type>`, then that many
//! base64 lines with the public key as in a `.pub` file, then base64 lines with the private part, and an END line.
//! The private part is close to OpenSSH's own format, in SSH wire encoding:
//!
//! ```text
//! "nsssh-key-v6\0"  string cipher  string kdf  string kdf options  uint32 1  string secret
//! secret: uint32 check, twice; private fields; string comment (left out when empty); padding 1, 2, 3 …
//! private fields: ed25519 = one string, seed and public key; RSA = q, p, d, iqmp
//! ```
//!
//! No own crypto: `ssh-key` derives the key (`bcrypt-pbkdf`) and decrypts. A key counts as read only when a signature
//! made with it verifies with the public key stored beside it, so a misread field can never become a key file.
//! Untrusted input: sizes, line counts and KDF rounds are capped, nothing panics, and errors never quote the file.

use crate::keys::{
    KeyInfo, MAX_KEY_FILE_BYTES, MAX_SCAN_ENTRIES, key_paths, openssh_key, read_small_file,
    save_key, validate_comment, validate_key_name,
};
use data_encoding::BASE64;
use russh::keys::ssh_key::private::{Ed25519Keypair, KeypairData, RsaKeypair, RsaPrivateKey};
use russh::keys::ssh_key::public::KeyData;
use russh::keys::ssh_key::{Cipher, HashAlg, Kdf, Mpint, PrivateKey, PublicKey};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

const BEGIN: &str = concat!("---- BEGIN NSSSH ", "PRIVATE KEY ----");
const END: &str = concat!("---- END NSSSH ", "PRIVATE KEY ----");
const MAGIC: &[u8] = b"nsssh-key-v6\0";
/// Base64 lines of the public part (an RSA-8192 key needs about 22).
const MAX_PUBLIC_LINES: usize = 64;
/// bcrypt-pbkdf rounds accepted. Xshell writes 16; a huge number would keep a core busy for hours.
const MAX_ROUNDS: u32 = 64;
/// RSA sizes that can sign and verify here. Checked before any arithmetic: a made-up key of 150,000 bits would take
/// minutes.
const RSA_BITS: std::ops::RangeInclusive<u32> = 1024..=8192;

/// Why a key could not be read. Never contains anything from the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("this is not an Xshell key file")]
    NotAKey,
    #[error("the key file is damaged")]
    Damaged,
    #[error("this kind of key or encryption is not supported")]
    Unsupported,
    #[error("the key needs its passphrase")]
    NeedsPassphrase,
    #[error("the passphrase is wrong")]
    WrongPassphrase,
}

/// A parsed key file: the public half is known, the private half is still as stored.
pub struct StoredKey {
    public: PublicKey,
    cipher: Cipher,
    kdf: Kdf,
    secret: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for StoredKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredKey")
            .field("algorithm", &self.public.algorithm().as_str())
            .field("encrypted", &self.is_encrypted())
            .finish_non_exhaustive()
    }
}

/// Parses the bytes of a `.pri` file. Read them with [`crate::keys::read_small_file`].
pub fn parse(bytes: &[u8]) -> Result<StoredKey, Error> {
    if bytes.len() as u64 > MAX_KEY_FILE_BYTES {
        return Err(Error::NotAKey);
    }
    // The comment may be in any encoding and is not needed: only the ASCII lines matter.
    let mut lines = bytes.split(|b| *b == b'\n').map(<[u8]>::trim_ascii);
    if lines.next() != Some(BEGIN.as_bytes()) {
        return Err(Error::NotAKey);
    }
    let count = lines
        .by_ref()
        .take(16)
        .find_map(|l| l.strip_prefix(b"Key:"))
        .and_then(|l| std::str::from_utf8(l).ok()?.split_once(','))
        .and_then(|(n, _)| n.trim().parse::<usize>().ok())
        .filter(|n| (1..=MAX_PUBLIC_LINES).contains(n))
        .ok_or(Error::Damaged)?;
    let mut public = Vec::new();
    for _ in 0..count {
        public.extend_from_slice(lines.next().ok_or(Error::Damaged)?);
    }
    let public = BASE64.decode(&public).map_err(|_| Error::Damaged)?;
    let public = PublicKey::from_bytes(&public).map_err(|_| Error::Unsupported)?;
    match public.key_data() {
        KeyData::Ed25519(_) => {}
        KeyData::Rsa(k) if RSA_BITS.contains(&k.key_size()) => {}
        _ => return Err(Error::Unsupported),
    }

    let mut text = Zeroizing::new(Vec::with_capacity(bytes.len()));
    let mut ended = false;
    for l in lines {
        if l == END.as_bytes() {
            ended = true;
            break;
        }
        text.extend_from_slice(l);
    }
    if !ended {
        return Err(Error::Damaged);
    }
    let blob = Zeroizing::new(BASE64.decode(&text).map_err(|_| Error::Damaged)?);
    let mut r = Reader(blob.strip_prefix(MAGIC).ok_or(Error::Unsupported)?);
    let cipher = r.string().ok_or(Error::Damaged)?;
    let kdf = r.string().ok_or(Error::Damaged)?;
    let mut options = Reader(r.string().ok_or(Error::Damaged)?);
    let (cipher, kdf) = match (cipher, kdf) {
        (b"none", b"none") => (Cipher::None, Kdf::None),
        (b"aes256-cbc", b"bcrypt") => {
            let salt = options.string().ok_or(Error::Damaged)?.to_vec();
            let rounds = options.u32().ok_or(Error::Damaged)?;
            if salt.is_empty() || !(1..=MAX_ROUNDS).contains(&rounds) {
                return Err(Error::Unsupported);
            }
            (Cipher::Aes256Cbc, Kdf::Bcrypt { salt, rounds })
        }
        _ => return Err(Error::Unsupported),
    };
    if r.u32() != Some(1) {
        return Err(Error::Unsupported);
    }
    let secret = r.string().ok_or(Error::Damaged)?;
    if !r.0.is_empty() || !secret.len().is_multiple_of(cipher.block_size()) {
        return Err(Error::Damaged);
    }
    Ok(StoredKey {
        public,
        cipher,
        kdf,
        secret: Zeroizing::new(secret.to_vec()),
    })
}

impl StoredKey {
    pub fn info(&self) -> KeyInfo {
        KeyInfo::from_public(&self.public)
    }

    pub fn is_encrypted(&self) -> bool {
        self.cipher.is_some()
    }

    /// The private key, decrypted. Slow for an encrypted key (`bcrypt-pbkdf`): call it off the UI thread.
    pub fn open(&self, passphrase: Option<&str>) -> Result<PrivateKey, Error> {
        let mut plain = Zeroizing::new(self.secret.to_vec());
        if self.is_encrypted() {
            let pass = passphrase.ok_or(Error::NeedsPassphrase)?;
            let (key, iv) = self
                .kdf
                .derive_key_and_iv(self.cipher, pass)
                .map_err(|_| Error::WrongPassphrase)?;
            let iv = Zeroizing::new(iv);
            self.cipher
                .decrypt(&key, &iv, &mut plain, None)
                .map_err(|_| Error::Damaged)?;
        }
        // From here on a mismatch means a wrong passphrase if there is one, a damaged file if not.
        let bad = if self.is_encrypted() {
            Error::WrongPassphrase
        } else {
            Error::Damaged
        };
        let mut r = Reader(&plain);
        let check = (r.u32(), r.u32());
        if check.0.is_none() || check.0 != check.1 {
            return Err(bad);
        }
        let data: KeypairData = match self.public.key_data() {
            KeyData::Ed25519(_) => {
                let pair = r.string().and_then(|s| <&[u8; 64]>::try_from(s).ok());
                Ed25519Keypair::from_bytes(pair.ok_or(bad)?)
                    .map_err(|_| Error::Damaged)?
                    .into()
            }
            KeyData::Rsa(public) => {
                // Unsigned numbers, with or without the zero byte in front that SSH writes.
                let mut next = || r.string().ok_or(bad);
                // All four before the first number is built: numbers aren't wiped when a later field is missing.
                let fields = [next()?, next()?, next()?, next()?];
                if fields.iter().any(|f| f.is_empty()) {
                    return Err(bad);
                }
                let [q, p, d, iqmp] = fields.map(Mpint::from_positive_bytes);
                RsaPrivateKey::new(d, iqmp, p, q)
                    .and_then(|private| RsaKeypair::new(public.clone(), private))
                    .and_then(consistent)
                    .map_err(|_| Error::Damaged)?
                    .into()
            }
            _ => return Err(Error::Unsupported),
        };
        let comment = if is_padding(r.0) {
            String::new()
        } else {
            let c = r.string().ok_or(bad)?;
            if !is_padding(r.0) {
                return Err(bad);
            }
            // Not worth refusing a key for: a comment that can't be shown is dropped.
            std::str::from_utf8(c)
                .ok()
                .filter(|c| validate_comment(c).is_ok())
                .unwrap_or_default()
                .to_string()
        };
        let key = PrivateKey::new(data, comment).map_err(|_| Error::Damaged)?;
        self.prove(&key)?;
        Ok(key)
    }

    /// Signs with the private key and verifies with the public key of the file.
    fn prove(&self, key: &PrivateKey) -> Result<(), Error> {
        const WHAT: &str = "myxterm-key-import";
        let signature = key
            .sign(WHAT, HashAlg::Sha512, WHAT.as_bytes())
            .map_err(|_| Error::Damaged)?;
        PublicKey::from(self.public.key_data().clone())
            .verify(WHAT, WHAT.as_bytes(), &signature)
            .map_err(|_| Error::Damaged)
    }
}

/// `pair` if its numbers belong together. The signature test can't see a wrong `iqmp` (the library computes its own),
/// but other programs refuse such a file.
fn consistent(pair: RsaKeypair) -> Result<RsaKeypair, russh::keys::ssh_key::Error> {
    let computed = RsaKeypair::try_from(rsa::PrivateKey::try_from(&pair)?)?;
    let same = computed.private().iqmp().as_bytes() == pair.private().iqmp().as_bytes();
    same.then_some(computed)
        .ok_or(russh::keys::ssh_key::Error::Crypto)
}

/// Folders above `Sessions` (or above the start, if there is none) that may be Xshell's data folder.
const FOLDERS_ABOVE: usize = 2;

/// Xshell's key folder near `sessions`, the folder the sessions are read from: `SECSH/UserKeys` in it or above it, as the
/// data folder has for `Xshell/Sessions` and everything below. Not up to the root of the drive: a key folder found there
/// belongs to someone else.
pub fn find_dir(sessions: &Path) -> Option<PathBuf> {
    let named = |d: &&Path| {
        d.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("Sessions"))
    };
    let depth = sessions.ancestors().count();
    let up_to = sessions.ancestors().filter(named).last();
    let up_to = up_to.map_or(0, |top| depth - top.ancestors().count());
    sessions
        .ancestors()
        .take(up_to + 1 + FOLDERS_ABOVE)
        .map(|d| d.join("SECSH").join("UserKeys"))
        .find(|d| d.is_dir())
}

/// Names tried for one copy: `lab`, `lab-2`, `lab-3` …
const MAX_NUMBER: usize = 99;

/// The file name for a copy of Xshell key `name`: as it is if a key file may have it, else as close as possible.
/// `Work key` becomes `Work-key`. Never one that starts with `id`: SSH offers `id_rsa` and its like to every server, as
/// MyXterm does ([`crate::default_identity_files`]), and `ssh-copy-id` installs the newest `id*.pub`.
fn copy_name(name: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let name: String = (name.trim().chars())
        .map(|c| if plain(c) { c } else { '-' })
        .collect();
    let name = name
        .trim_start_matches(['.', '-'])
        .trim_end_matches(['.', '-']);
    // Room for what is put before and behind it.
    let name = &name[..name.len().min(48)];
    let fine =
        |n: &String| validate_key_name(n).is_ok() && !n.to_ascii_lowercase().starts_with("id");
    // The last one for endings that key files don't get (`old.bak`).
    [
        name.to_string(),
        format!("xshell-{name}"),
        format!("xshell-{name}-key"),
    ]
    .into_iter()
    .find(|n| !name.is_empty() && fine(n))
    .unwrap_or_else(|| "xshell-key".into())
}

/// What [`look_up`] found for one key name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// A readable key file; `encrypted`: it needs its passphrase. `file`: the name its copy gets in `~/.ssh`.
    Ready {
        path: PathBuf,
        encrypted: bool,
        file: String,
    },
    /// `~/.ssh` has this very key already, in this file.
    InPlace(String),
    Missing,
    /// There is a file, but no key can be taken from it.
    Unusable(String),
}

/// Looks for `<name>.pri` in `dir` for each name, and for a copy in `dest`. A name in another case counts when only
/// one file has it, as on Windows. Names come from session files: they are compared with the folder's own file names
/// and never joined to a path. Reads the files, decrypts nothing. Blocking: call it off the UI thread.
pub fn look_up(dir: &Path, dest: &Path, names: &[String]) -> io::Result<Vec<Found>> {
    // More than one file for a name: none is picked.
    let mut files: HashMap<String, Vec<PathBuf>> = HashMap::new();
    let mut any_case: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for e in std::fs::read_dir(dir)?.take(MAX_SCAN_ENTRIES) {
        let path = e?.path();
        let is_pri = path
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("pri"));
        if let (true, Some(stem)) = (is_pri, path.file_stem().and_then(|s| s.to_str())) {
            let lower = any_case.entry(stem.to_lowercase()).or_default();
            lower.push(path.clone());
            files.entry(stem.to_string()).or_default().push(path);
        }
    }
    let mut promised = HashSet::new();
    let mut one = |name: &String| {
        let any_case = || any_case.get(&name.to_lowercase());
        let candidates = files.get(name).or_else(any_case);
        let path = match candidates.map(Vec::as_slice) {
            Some([only]) => only,
            Some(_) => return Found::Unusable("several key files have this name".into()),
            None => return Found::Missing,
        };
        let stored = read_small_file(path, MAX_KEY_FILE_BYTES)
            .map_err(|e| e.to_string())
            .and_then(|b| parse(&b).map_err(|e| e.to_string()));
        match stored {
            Err(why) => Found::Unusable(why),
            Ok(k) => match place(dest, name, &k, &promised) {
                Some((file, true)) => Found::InPlace(file),
                Some((file, false)) => {
                    promised.insert(file.to_ascii_lowercase());
                    Found::Ready {
                        path: path.clone(),
                        encrypted: k.is_encrypted(),
                        file,
                    }
                }
                None => Found::Unusable(NO_NAME.into()),
            },
        }
    };
    Ok(names.iter().map(&mut one).collect())
}

const NO_NAME: &str = "every name for its copy is taken";

/// Where `key`, named `name` in Xshell, is or goes in `dest`: the file name, and whether it is there already. A name
/// that anything else has is never used, nor one `promised` (lower-case) to another key.
fn place(
    dest: &Path,
    name: &str,
    key: &StoredKey,
    promised: &HashSet<String>,
) -> Option<(String, bool)> {
    let there = |p: &Path| std::fs::symlink_metadata(p).is_ok();
    let same =
        |file: &str| openssh_key(&dest.join(file)).is_some_and(|found| found.same_key(&key.info()));
    // The user's own `id_…` may be the key that was once imported into Xshell: no second copy of it.
    if validate_key_name(name).is_ok() && same(name) {
        return Some((name.to_string(), true));
    }
    let copy = copy_name(name);
    let more = (2..=MAX_NUMBER).map(|n| format!("{copy}-{n}"));
    for file in std::iter::once(copy.clone()).chain(more) {
        if same(&file) {
            return Some((file, true));
        }
        let (private, public) = key_paths(dest, &file);
        let taken = there(&private) || there(&public);
        if !taken && !promised.contains(&file.to_ascii_lowercase()) {
            return Some((file, false));
        }
    }
    None
}

/// Copies one Xshell key to `dest` as an OpenSSH key pair and gives the file's name there, or that of the file that has
/// this key already. The copy is protected as the original is: `passphrase` opens an encrypted key and stays its
/// passphrase, an unencrypted one stays unencrypted. The original is not touched and nothing is overwritten. Slow with a
/// passphrase: off the UI thread.
pub fn import(
    path: &Path,
    name: &str,
    dest: &Path,
    passphrase: Option<&Zeroizing<String>>,
) -> Result<String, String> {
    let bytes = read_small_file(path, MAX_KEY_FILE_BYTES).map_err(|e| e.to_string())?;
    let stored = parse(&bytes).map_err(|e| e.to_string())?;
    drop(bytes);
    let file = match place(dest, name, &stored, &HashSet::new()) {
        Some((file, false)) => file,
        Some((file, true)) => return Ok(file),
        None => return Err(NO_NAME.into()),
    };
    let key = stored
        .open(passphrase.map(|p| p.as_str()))
        .map_err(|e| e.to_string())?;
    let passphrase = passphrase.filter(|_| stored.is_encrypted());
    save_key(dest, &file, key, passphrase).map(|_| file)
}

/// The bytes 1, 2, 3 …, fewer than a cipher block of them (none is fine).
fn is_padding(b: &[u8]) -> bool {
    b.len() < 16 && b.iter().zip(1u8..).all(|(b, n)| *b == n)
}

/// SSH wire encoding: big-endian `uint32`, and strings with their length in front.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn u32(&mut self) -> Option<u32> {
        let (n, rest) = self.0.split_first_chunk::<4>()?;
        self.0 = rest;
        Some(u32::from_be_bytes(*n))
    }

    fn string(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.u32()?).ok()?;
        let (s, rest) = self.0.split_at_checked(n)?;
        self.0 = rest;
        Some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASS: &str = "made-up passphrase";

    fn put(out: &mut Vec<u8>, s: &[u8]) {
        out.extend((s.len() as u32).to_be_bytes());
        out.extend(s);
    }

    /// Writes `key` the way Xshell does. Keys are made on the spot: no key text in the source.
    fn pri(key: &PrivateKey, pass: Option<&str>) -> String {
        let mut plain = [7u8, 7, 7, 7, 7, 7, 7, 7].to_vec();
        match key.key_data() {
            KeypairData::Ed25519(k) => put(&mut plain, &k.to_bytes()),
            KeypairData::Rsa(k) => {
                let k = k.private();
                for n in [k.q(), k.p(), k.d(), k.iqmp()] {
                    put(&mut plain, n.as_bytes());
                }
            }
            _ => unreachable!(),
        }
        let comment = key.comment().to_string();
        if !comment.is_empty() {
            put(&mut plain, comment.as_bytes());
        }
        let block = if pass.is_some() { 16 } else { 8 };
        for n in 1u8.. {
            if plain.len().is_multiple_of(block) {
                break;
            }
            plain.push(n);
        }
        let mut blob = MAGIC.to_vec();
        if let Some(p) = pass {
            let kdf = Kdf::Bcrypt {
                salt: vec![9; 16],
                rounds: 16,
            };
            let (k, iv) = kdf.derive_key_and_iv(Cipher::Aes256Cbc, p).unwrap();
            Cipher::Aes256Cbc.encrypt(&k, &iv, &mut plain).unwrap();
            put(&mut blob, b"aes256-cbc");
            put(&mut blob, b"bcrypt");
            let mut options = Vec::new();
            put(&mut options, &[9; 16]);
            options.extend(16u32.to_be_bytes());
            put(&mut blob, &options);
        } else {
            put(&mut blob, b"none");
            put(&mut blob, b"none");
            put(&mut blob, b"");
        }
        blob.extend(1u32.to_be_bytes());
        put(&mut blob, &plain);
        let wrap = |b: &[u8]| -> Vec<String> {
            let text = BASE64.encode(b);
            let lines = text.as_bytes().chunks(64);
            lines
                .map(|l| String::from_utf8(l.to_vec()).unwrap())
                .collect()
        };
        let public = wrap(&key.public_key().to_bytes().unwrap());
        format!(
            "{BEGIN}\r\nComment: {comment}\r\nKey: {}, {}\r\n{}\r\n{}\r\n{END}",
            public.len(),
            key.algorithm().as_str(),
            public.join("\r\n"),
            wrap(&blob).join("\r\n"),
        )
    }

    fn ed25519(comment: &str) -> PrivateKey {
        let pair = Ed25519Keypair::from_seed(&[42; 32]);
        PrivateKey::new(pair.into(), comment).unwrap()
    }

    fn rsa() -> PrivateKey {
        use getrandom::rand_core::UnwrapErr;
        let pair = RsaKeypair::random(&mut UnwrapErr(getrandom::SysRng), 2048).unwrap();
        PrivateKey::new(pair.into(), "rsa key").unwrap()
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("myxterm-nsssh-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn keys_come_out_as_they_went_in() {
        // Comment lengths move the padding through every case, the left-out empty comment included.
        for comment in ["", "a", "ab", "abc", "abcd", "ops@lab", "longer comment 1"] {
            let key = ed25519(comment);
            for pass in [None, Some(PASS)] {
                let stored = parse(pri(&key, pass).as_bytes()).unwrap();
                assert_eq!(stored.is_encrypted(), pass.is_some());
                assert_eq!(
                    stored.info().openssh_public(),
                    KeyInfo::from_public(key.public_key()).openssh_public()
                );
                let got = stored.open(pass).unwrap();
                assert!(got.key_data() == key.key_data(), "{comment:?}");
                assert_eq!(got.comment().to_string(), comment);
            }
        }
        let key = rsa();
        for pass in [None, Some(PASS)] {
            let got = parse(pri(&key, pass).as_bytes())
                .unwrap()
                .open(pass)
                .unwrap();
            assert!(got.key_data() == key.key_data());
            assert_eq!(numbers(&got), numbers(&key));
        }
    }

    #[test]
    fn a_wrong_or_missing_passphrase_is_told_apart() {
        let stored = parse(pri(&ed25519("x"), Some(PASS)).as_bytes()).unwrap();
        assert_eq!(stored.open(None).unwrap_err(), Error::NeedsPassphrase);
        assert_eq!(
            stored.open(Some("nope")).unwrap_err(),
            Error::WrongPassphrase
        );
        assert_eq!(stored.open(Some("")).unwrap_err(), Error::WrongPassphrase);
    }

    #[test]
    fn a_private_key_that_does_not_fit_its_public_key_is_refused() {
        let other = PrivateKey::new(Ed25519Keypair::from_seed(&[1; 32]).into(), "x").unwrap();
        let (a, b) = (pri(&ed25519("x"), None), pri(&other, None));
        // The public lines of one file with the private lines of the other.
        let (a, b): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
        let mixed = [&a[..5], &b[5..]].concat().join("\n");
        assert_eq!(
            parse(mixed.as_bytes()).unwrap().open(None).unwrap_err(),
            Error::Damaged
        );
        // RSA with two fields swapped: right public key, wrong private numbers.
        let key = rsa();
        let k = key.key_data().rsa().unwrap();
        let (public, k) = (k.public().clone(), k.private());
        let swapped = RsaPrivateKey::new(
            k.iqmp().clone(),
            k.d().clone(),
            k.p().clone(),
            k.q().clone(),
        );
        let bad = PrivateKey::new(
            RsaKeypair::new(public, swapped.unwrap()).unwrap().into(),
            "x",
        );
        let stored = parse(pri(&bad.unwrap(), None).as_bytes()).unwrap();
        assert_eq!(stored.open(None).unwrap_err(), Error::Damaged);
    }

    #[test]
    fn other_files_and_other_encryption_are_refused() {
        assert_eq!(parse(b"").unwrap_err(), Error::NotAKey);
        assert_eq!(parse(b"ssh-ed25519 AAAA x").unwrap_err(), Error::NotAKey);
        assert_eq!(
            parse(&vec![b'x'; MAX_KEY_FILE_BYTES as usize + 1]).unwrap_err(),
            Error::NotAKey
        );
        let text = pri(&ed25519("x"), None);
        let count = |n: &str| parse(text.replace("Key: 2,", n).as_bytes()).unwrap_err();
        for n in ["Key: 0,", "Key: 9999999,", "Key: -1,", "Key 2,"] {
            assert_eq!(count(n), Error::Damaged, "{n}");
        }
        assert!(matches!(
            count("Key: 1,"),
            Error::Damaged | Error::Unsupported
        ));
    }

    #[test]
    fn a_huge_round_count_is_refused_before_any_work() {
        let text = pri(&ed25519("x"), Some(PASS));
        let lines: Vec<&str> = text.lines().collect();
        let blob = BASE64
            .decode(lines[5..lines.len() - 1].concat().as_bytes())
            .unwrap();
        let at = blob
            .windows(4)
            .position(|w| w == 16u32.to_be_bytes())
            .unwrap();
        // The first 16 is the salt's length; the rounds follow the salt.
        let at = at + 4 + 16;
        assert_eq!(blob[at..at + 4], 16u32.to_be_bytes());
        let mut blob = blob;
        blob[at..at + 4].copy_from_slice(&u32::MAX.to_be_bytes());
        let text = format!("{}\n{}\n{END}", lines[..5].join("\n"), BASE64.encode(&blob));
        assert_eq!(parse(text.as_bytes()).unwrap_err(), Error::Unsupported);
    }

    #[test]
    fn cut_or_changed_files_never_panic_and_never_give_another_key() {
        let key = ed25519("ops");
        let text = pri(&key, None).into_bytes();
        for i in 0..text.len() {
            assert!(parse(&text[..i]).is_err(), "cut at {i}");
            let mut t = text.clone();
            t[i] ^= 1;
            if let Ok(k) = parse(&t).and_then(|s| s.open(None)) {
                // Only the comment or a line ending can have changed.
                assert!(k.key_data() == key.key_data(), "changed at {i}");
            }
        }
    }

    #[test]
    fn debug_shows_no_key() {
        let s = format!(
            "{:?}",
            parse(pri(&ed25519("ops"), None).as_bytes()).unwrap()
        );
        assert_eq!(
            s,
            r#"StoredKey { algorithm: "ssh-ed25519", encrypted: false, .. }"#
        );
    }

    #[test]
    fn a_saved_key_is_private_never_overwrites_and_opens_again() {
        let d = tmpdir("save");
        let open = |pass: Option<&str>| {
            parse(pri(&ed25519("ops"), pass).as_bytes())
                .unwrap()
                .open(pass)
                .unwrap()
        };
        let made = save_key(&d, "lab", open(None), None).unwrap();
        assert!(!made.encrypted);
        let new = Zeroizing::new("another passphrase".to_string());
        let made2 = save_key(&d, "lab2", open(Some(PASS)), Some(&new)).unwrap();
        assert!(made2.encrypted);
        let bytes = read_small_file(&made2.private_path, MAX_KEY_FILE_BYTES).unwrap();
        let back = PrivateKey::from_openssh(&*bytes)
            .unwrap()
            .decrypt(new.as_bytes())
            .unwrap();
        assert!(back.key_data() == ed25519("").key_data());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&made.private_path, &made2.private_path] {
                assert_eq!(
                    std::fs::metadata(p).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        }
        let before = std::fs::read(&made.private_path).unwrap();
        assert!(
            save_key(&d, "lab", rsa(), None)
                .unwrap_err()
                .contains("already exists")
        );
        assert_eq!(std::fs::read(&made.private_path).unwrap(), before);
        assert!(save_key(&d, "../out", open(None), None).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_key_folder_is_found_from_any_folder_of_the_data_folder() {
        let d = tmpdir("find");
        let keys = d.join("SECSH/UserKeys");
        let sessions = d.join("Xshell/Sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        assert_eq!(find_dir(&sessions), None);
        std::fs::create_dir_all(&keys).unwrap();
        for from in [&d, &d.join("Xshell"), &sessions] {
            assert_eq!(find_dir(from).as_ref(), Some(&keys));
        }
        let deep = sessions.join("A/B/C/D/E");
        std::fs::create_dir_all(&deep).unwrap();
        assert_eq!(find_dir(&deep).as_ref(), Some(&keys));
        // Not from far above: that folder is not this data folder's.
        let other = d.join("a/b/c/d/Sessions");
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(find_dir(&other), None);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// All private numbers of an RSA key: the library's `==` leaves `iqmp` out.
    fn numbers(key: &PrivateKey) -> Vec<Vec<u8>> {
        let k = key.key_data().rsa().unwrap().private();
        [k.q(), k.p(), k.d(), k.iqmp()]
            .map(|n| n.as_bytes().to_vec())
            .to_vec()
    }

    fn rsa_with(key: &PrivateKey, q: Mpint, p: Mpint, d: Mpint, iqmp: Mpint) -> Vec<u8> {
        let public = key.key_data().rsa().unwrap().public().clone();
        let private = RsaPrivateKey::new(d, iqmp, p, q).unwrap();
        let pair = RsaKeypair::new(public, private).unwrap();
        pri(&PrivateKey::new(pair.into(), "x").unwrap(), None).into_bytes()
    }

    #[test]
    fn rsa_numbers_that_do_not_belong_together_are_refused() {
        let key = rsa();
        let k = key.key_data().rsa().unwrap().private();
        let (q, p, d, iqmp) = (
            k.q().clone(),
            k.p().clone(),
            k.d().clone(),
            k.iqmp().clone(),
        );
        let open = |b: Vec<u8>| parse(&b).unwrap().open(None);
        let good = open(rsa_with(
            &key,
            q.clone(),
            p.clone(),
            d.clone(),
            iqmp.clone(),
        ))
        .unwrap();
        assert_eq!(numbers(&good), numbers(&key));
        // A wrong iqmp signs correctly here, but OpenSSL refuses the file.
        let mut flipped = iqmp.as_bytes().to_vec();
        *flipped.last_mut().unwrap() ^= 1;
        let one = Mpint::from_positive_bytes(&[1]);
        for bad in [Mpint::from_positive_bytes(&flipped), one] {
            let bytes = rsa_with(&key, q.clone(), p.clone(), d.clone(), bad);
            assert_eq!(open(bytes).unwrap_err(), Error::Damaged);
        }
        assert_eq!(
            open(rsa_with(&key, p, q, d, iqmp)).unwrap_err(),
            Error::Damaged
        );
    }

    /// The private numbers as Xshell might write them without the sign byte SSH puts in front.
    #[test]
    fn rsa_numbers_without_a_leading_zero_are_read() {
        let key = rsa();
        let text = pri(&key, None);
        let lines: Vec<&str> = text.lines().collect();
        let at = lines
            .iter()
            .position(|l| l.starts_with("bnNzc2gta2V5"))
            .unwrap();
        let blob = BASE64
            .decode(lines[at..lines.len() - 1].concat().as_bytes())
            .unwrap();
        let mut plain = vec![7u8; 8];
        for n in numbers(&key) {
            put(&mut plain, n.strip_prefix(&[0]).unwrap_or(&n));
        }
        put(&mut plain, b"rsa key");
        for n in 1u8.. {
            if plain.len().is_multiple_of(8) {
                break;
            }
            plain.push(n);
        }
        // Everything up to the secret part: magic, "none", "none", "", count.
        let head = MAGIC.len() + 8 + 8 + 4 + 4;
        let mut blob = blob[..head].to_vec();
        put(&mut blob, &plain);
        let text = format!(
            "{}\n{}\n{END}",
            lines[..at].join("\n"),
            BASE64.encode(&blob)
        );
        let got = parse(text.as_bytes()).unwrap().open(None).unwrap();
        assert_eq!(numbers(&got), numbers(&key));
    }

    #[test]
    fn keys_that_can_not_be_used_are_refused_before_any_work() {
        use russh::keys::ssh_key::public::{KeyData, RsaPublicKey};
        use russh::keys::ssh_key::{EcdsaCurve, private::EcdsaKeypair};
        let file = |public: &PublicKey| {
            let b = BASE64.encode(&public.to_bytes().unwrap());
            let secret = BASE64.encode(b"nsssh-key-v6\0");
            format!("{BEGIN}\nComment: x\nKey: 1, x\n{b}\n{secret}\n{END}")
        };
        let e = Mpint::from_positive_bytes(&[1, 0, 1]);
        for bits in [512, 1016, 8200, 65_536, 152_000] {
            let mut n = vec![0xff; bits / 8];
            n[0] = 0x80;
            let n = Mpint::from_positive_bytes(&n);
            let key = PublicKey::from(KeyData::Rsa(RsaPublicKey::new(e.clone(), n).unwrap()));
            let start = std::time::Instant::now();
            assert_eq!(
                parse(file(&key).as_bytes()).unwrap_err(),
                Error::Unsupported,
                "{bits}"
            );
            assert!(
                start.elapsed() < std::time::Duration::from_secs(1),
                "{bits}"
            );
        }
        let mut rng = getrandom::rand_core::UnwrapErr(getrandom::SysRng);
        let ecdsa = EcdsaKeypair::random(&mut rng, EcdsaCurve::NistP256).unwrap();
        let ecdsa = PrivateKey::new(ecdsa.into(), "x").unwrap();
        let err = parse(file(ecdsa.public_key()).as_bytes()).unwrap_err();
        assert_eq!(err, Error::Unsupported);
    }

    #[test]
    fn a_copy_gets_a_name_a_key_file_may_have() {
        for (name, copy) in [
            ("lab", "lab"),
            ("my_id", "my_id"),
            ("Work key", "Work-key"),
            ("B\u{fc}ro", "B-ro"),
            (" ..\\..\\x ", "x"),
            ("id_rsa", "xshell-id_rsa"),
            ("id_rsa_2048", "xshell-id_rsa_2048"),
            ("ID_ed25519", "xshell-ID_ed25519"),
            ("con", "xshell-con"),
            ("old.bak", "xshell-old.bak-key"),
            ("\u{43a}\u{43b}\u{44e}\u{447}", "xshell-key"),
            ("a.tmp-b", "xshell-key"),
            ("", "xshell-key"),
        ] {
            assert_eq!(copy_name(name), copy, "{name:?}");
        }
        let long = copy_name(&"x".repeat(300));
        assert!(validate_key_name(&format!("{long}-{MAX_NUMBER}")).is_ok());
        for own in crate::default_identity_files() {
            let own = own.file_name().and_then(|n| n.to_str()).expect("a name");
            assert_ne!(copy_name(own), own);
        }
    }

    /// A folder with key files and an empty one for the copies.
    fn folders(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let d = tmpdir(tag);
        let (from, dest) = (d.join("UserKeys"), d.join("ssh"));
        std::fs::create_dir_all(&from).unwrap();
        (d, from, dest)
    }

    fn in_place_as(file: &str) -> Found {
        Found::InPlace(file.into())
    }

    fn found(from: &Path, dest: &Path, name: &str) -> Found {
        look_up(from, dest, &[name.to_string()]).unwrap().remove(0)
    }

    #[test]
    fn keys_are_looked_up_by_name_and_copied_once() {
        let (d, from, dest) = folders("import");
        let save = |name: &str, text: String| std::fs::write(from.join(name), text).unwrap();
        save("Lab.pri", pri(&ed25519("ops"), None));
        save("safe.PRI", pri(&ed25519("ops"), Some(PASS)));
        save("junk.pri", "hello".into());
        save("a b.pri", pri(&ed25519("ops"), None));
        save("id_rsa.pri", pri(&ed25519("ops"), None));
        std::fs::write(d.join("outside.pri"), pri(&ed25519("ops"), None)).unwrap();
        let path = |name: &str| match found(&from, &dest, name) {
            Found::Ready { path, .. } => path,
            other => panic!("{name}: {other:?}"),
        };
        let ready = |name: &str, locked: bool| {
            let f = found(&from, &dest, name);
            assert!(
                matches!(f, Found::Ready { encrypted, .. } if encrypted == locked),
                "{f:?}"
            );
        };
        ready("lab", false);
        ready("safe", true);
        assert!(matches!(found(&from, &dest, "junk"), Found::Unusable(_)));
        for name in ["../outside", "gone", ""] {
            assert_eq!(found(&from, &dest, name), Found::Missing, "{name}");
        }
        assert!(look_up(&d.join("nowhere"), &dest, &["lab".into()]).is_err());

        let pass = Zeroizing::new(PASS.to_string());
        assert_eq!(import(&path("lab"), "lab", &dest, None), Ok("lab".into()));
        // It is there now: never written again.
        assert_eq!(found(&from, &dest, "lab"), in_place_as("lab"));
        let again = import(&from.join("Lab.pri"), "lab", &dest, None);
        assert_eq!(again, Ok("lab".into()));
        // An encrypted key: not without its passphrase, and never saved without one.
        let safe = path("safe");
        for wrong in [None, Some(Zeroizing::new("nope".to_string()))] {
            let err = import(&safe, "safe", &dest, wrong.as_ref()).unwrap_err();
            assert!(err.contains("passphrase"), "{err}");
            assert!(!dest.join("safe").exists());
        }
        assert_eq!(import(&safe, "safe", &dest, Some(&pass)), Ok("safe".into()));
        assert_eq!(found(&from, &dest, "safe"), in_place_as("safe"));
        let bytes = read_small_file(&dest.join("safe"), MAX_KEY_FILE_BYTES).unwrap();
        let key = PrivateKey::from_openssh(&*bytes).unwrap();
        assert!(key.decrypt(PASS.as_bytes()).is_ok());
        // An open key doesn't get the passphrase that was typed for the others.
        assert_eq!(
            import(&path("id_rsa"), "id_rsa", &dest, Some(&pass)),
            Ok("xshell-id_rsa".into())
        );
        assert!(!dest.join("id_rsa").exists() && !dest.join("id_rsa.pub").exists());
        assert_eq!(found(&from, &dest, "id_rsa"), in_place_as("xshell-id_rsa"));
        // A name is never a path.
        std::fs::remove_file(dest.join("safe")).unwrap();
        std::fs::remove_file(dest.join("safe.pub")).unwrap();
        assert_eq!(import(&safe, "../x", &dest, Some(&pass)), Ok("x".into()));
        assert!(dest.join("x").exists() && !d.join("x").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The user's own `id_…` is the key Xshell has under the same name: used, not copied next to itself.
    #[test]
    fn the_users_own_default_key_is_not_copied_again() {
        let (d, from, dest) = folders("own");
        let pass = Zeroizing::new("already protected".to_string());
        save_key(&dest, "id_ed25519", ed25519("me"), Some(&pass)).unwrap();
        let path = from.join("id_ed25519.pri");
        std::fs::write(&path, pri(&ed25519("me"), None)).unwrap();
        let own = in_place_as("id_ed25519");
        assert_eq!(found(&from, &dest, "id_ed25519"), own);
        let done = import(&path, "id_ed25519", &dest, None);
        assert_eq!(done, Ok("id_ed25519".into()));
        assert!(!dest.join("xshell-id_ed25519").exists());
        // Another key under that name in Xshell: the copy gets its own name.
        let other = PrivateKey::new(Ed25519Keypair::from_seed(&[1; 32]).into(), "x").unwrap();
        std::fs::write(&path, pri(&other, None)).unwrap();
        assert!(matches!(
            found(&from, &dest, "id_ed25519"),
            Found::Ready { .. }
        ));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_name_in_use_by_anything_else_is_left_alone() {
        let (d, from, dest) = folders("taken");
        std::fs::create_dir_all(&dest).unwrap();
        let key = ed25519("ops");
        for name in ["other", "pem", "half", "public"] {
            std::fs::write(from.join(format!("{name}.pri")), pri(&key, None)).unwrap();
        }
        let other = PrivateKey::new(Ed25519Keypair::from_seed(&[1; 32]).into(), "x").unwrap();
        save_key(&dest, "other", other, None).unwrap();
        // A PEM file says nothing about its public half, and the .pub beside it may belong to another key.
        let public = key.public_key().to_openssh().unwrap();
        let pem = format!(
            "-----BEGIN RSA {0}-----\nAAAA\n-----END RSA {0}-----\n",
            "PRIVATE KEY"
        );
        std::fs::write(dest.join("pem"), pem).unwrap();
        std::fs::write(dest.join("pem.pub"), &public).unwrap();
        std::fs::write(dest.join("half"), "").unwrap();
        std::fs::write(dest.join("public.pub"), &public).unwrap();
        let all = || -> Vec<(PathBuf, Vec<u8>)> {
            let files = std::fs::read_dir(&dest).unwrap().map(|e| e.unwrap().path());
            let mut v: Vec<_> = files
                .map(|p| (p.clone(), std::fs::read(p).unwrap()))
                .collect();
            v.sort();
            v
        };
        let before = all();
        for name in ["other", "pem", "half", "public"] {
            let next = format!("{name}-2");
            let f = found(&from, &dest, name);
            assert!(
                matches!(&f, Found::Ready { file, .. } if *file == next),
                "{f:?}"
            );
            let path = from.join(format!("{name}.pri"));
            assert_eq!(import(&path, name, &dest, None), Ok(next.clone()));
            assert_eq!(found(&from, &dest, name), in_place_as(&next));
        }
        let after = all();
        assert!(
            before.iter().all(|f| after.contains(f)),
            "nothing was changed"
        );
        assert_eq!(after.len(), before.len() + 8);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn two_keys_never_share_a_name() {
        let (d, from, dest) = folders("clean");
        let other = PrivateKey::new(Ed25519Keypair::from_seed(&[1; 32]).into(), "x").unwrap();
        std::fs::write(from.join("Work key.pri"), pri(&ed25519("a"), None)).unwrap();
        std::fs::write(from.join("Work-key.pri"), pri(&other, None)).unwrap();
        let names = ["Work key".to_string(), "Work-key".into()];
        let files: Vec<String> = (look_up(&from, &dest, &names).unwrap().into_iter())
            .map(|f| match f {
                Found::Ready { file, .. } => file,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(files, ["Work-key", "Work-key-2"]);
        for (name, file) in names.iter().zip(&files) {
            let path = from.join(format!("{name}.pri"));
            assert_eq!(import(&path, name, &dest, None).as_ref(), Ok(file));
        }
        let copied = openssh_key(&dest.join("Work-key-2")).unwrap();
        assert!(copied.same_key(&KeyInfo::from_public(other.public_key())));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Only where the file system tells the cases apart.
    #[cfg(target_os = "linux")]
    #[test]
    fn names_that_differ_only_in_case_are_never_mixed_up() {
        let (d, from, dest) = folders("case");
        let several = Found::Unusable("several key files have this name".into());
        for (i, name) in ["Lab", "lab"].iter().enumerate() {
            let pair = Ed25519Keypair::from_seed(&[i as u8 + 1; 32]);
            let key = PrivateKey::new(pair.into(), "x").unwrap();
            std::fs::write(from.join(format!("{name}.pri")), pri(&key, None)).unwrap();
        }
        for name in ["Lab", "lab"] {
            let f = found(&from, &dest, name);
            let file = from.join(format!("{name}.pri"));
            assert!(
                matches!(&f, Found::Ready { path, .. } if *path == file),
                "{f:?}"
            );
        }
        assert_eq!(
            found(&from, &dest, "LAB"),
            several.clone(),
            "two candidates"
        );
        std::fs::write(from.join("Lab.PRI"), "x").unwrap();
        assert_eq!(found(&from, &dest, "Lab"), several, "two files of one name");
        std::fs::remove_dir_all(&d).unwrap();
    }
}
