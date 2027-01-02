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
    KeyInfo, MAX_KEY_FILE_BYTES, MAX_SCAN_ENTRIES, NotRemoved, NotSaved, check_passphrase,
    key_paths, openssh_key, read_small_file, save_key, validate_comment, validate_key_name,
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

/// Why no copy of a key can be made, or was made. Never contains anything from the key file.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Problem {
    #[error("the key file could not be read: {0}")]
    Unreadable(String),
    #[error(transparent)]
    Key(#[from] Error),
    #[error("several key files have this name")]
    SeveralFiles,
    #[error("every name for its copy is taken")]
    NoFreeName,
    /// The file no longer holds the key that was shown, or its passphrase was set or taken off.
    #[error("the key file has changed since it was shown")]
    AnotherKey,
    /// The name that was shown for the copy is in use by now.
    #[error("the name of the copy is taken by now")]
    NameTaken,
    #[error("the new passphrase is too short")]
    ShortPassphrase,
    #[error("{0}")]
    NotSaved(String),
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
        KeyData::Rsa(k) if RSA_BITS.contains(&bits(k.n())) => {}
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

    /// The private key, decrypted. The passphrase counts as UTF-8; no file from Xshell with letters beyond ASCII in it was
    /// tried. Slow for an encrypted key (`bcrypt-pbkdf`): call it off the UI thread.
    pub fn open(&self, passphrase: Option<&str>) -> Result<PrivateKey, Error> {
        caught(|| self.read_private(passphrase))
    }

    fn read_private(&self, passphrase: Option<&str>) -> Result<PrivateKey, Error> {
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
        let mut r = Reader(&plain);
        let check = (r.u32(), r.u32());
        if check.0.is_none() || check.0 != check.1 {
            return Err(if self.is_encrypted() {
                Error::WrongPassphrase
            } else {
                Error::Damaged
            });
        }
        // The passphrase was right: from here on the file is damaged.
        let bad = Error::Damaged;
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
                let pair = RsaPrivateKey::new(d, iqmp, p, q)
                    .and_then(|private| RsaKeypair::new(public.clone(), private))
                    .map_err(|_| Error::Damaged)?;
                consistent(&pair)?.into()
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

/// What `f` says. A panic in a library, over numbers nobody has thought of, is a damaged file and not a crash.
fn caught<T>(f: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(Err(Error::Damaged))
}

/// `pair` if its numbers belong together. The signature test can't see a wrong `iqmp` (the library computes its own),
/// but other programs refuse such a file. `rsa` checks the rest.
fn consistent(pair: &RsaKeypair) -> Result<RsaKeypair, Error> {
    let computed = match rsa::PrivateKey::try_from(pair) {
        Ok(key) => RsaKeypair::try_from(key).map_err(|_| Error::Damaged)?,
        Err(_) if primes_of_unequal_size(pair) => return Err(Error::Unsupported),
        Err(_) => return Err(Error::Damaged),
    };
    let same = computed.private().iqmp().as_bytes() == pair.private().iqmp().as_bytes();
    same.then_some(computed).ok_or(Error::Damaged)
}

/// Whether one prime has more than half of the modulus' bits, and the other so many fewer. `rsa` refuses such a key.
fn primes_of_unequal_size(pair: &RsaKeypair) -> bool {
    let n = bits(pair.public().n());
    let (p, q) = (bits(pair.private().p()), bits(pair.private().q()));
    p.max(q) > n.div_ceil(2) && (n..=n + 1).contains(&(p + q))
}

fn bits(n: &Mpint) -> u32 {
    let bytes = n.as_positive_bytes().unwrap_or_default();
    let unused = bytes.first().map_or(0, |b| b.leading_zeros());
    u32::try_from(bytes.len() * 8).map_or(u32::MAX, |n| n - unused)
}

/// Folders above `Sessions` (or above the start, if there is none) that may be Xshell's data folder.
const FOLDERS_ABOVE: usize = 2;

/// Why [`find_dir`] found no key folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotFound {
    /// There is none where Xshell has it.
    Nowhere,
    /// The search ended at this folder: neither it nor anything above it was looked into.
    StoppedAt(PathBuf, Stop),
}

/// Why a folder isn't searched for keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// It is the root of a drive, a network share or another file system.
    Root,
    /// It belongs to someone else. On Windows only asked outside the user's profile folder.
    SomebodyElses,
    /// Its owner says nothing: on a drive that keeps none, as sticks with FAT or exFAT and disks of which macOS ignores the
    /// ownership, or in a network folder of the desktop (GNOME, KDE), where everything seems to be the user's.
    NoOwner,
    /// Others may write there: everybody or a group that isn't the user's private one (Unix), or somebody on the access
    /// list (Windows, outside the user's profile folder).
    WritableByOthers,
    /// Whose it is could not be found out.
    Unknown,
}

/// Xshell's key folder near `sessions`, the folder (or file) the sessions are read from: `SECSH/UserKeys` in it or above
/// it, as the data folder has for `Xshell/Sessions` and everything below.
///
/// A key that somebody else put there would become the session's key. So the search goes up the real path, links
/// resolved, only through folders that are the user's own, and never looks in the root of a drive. The key folder must be
/// the user's own, too, also where a link leads to it. The path that comes back is the resolved one (`\\?\C:\…` on
/// Windows).
///
/// On a second drive Windows lets every user of the computer change files by default, also in the user's own folder: such a
/// folder isn't searched either.
pub fn find_dir(sessions: &Path) -> Result<PathBuf, NotFound> {
    find_dir_by(sessions, &judge)
}

fn find_dir_by(
    sessions: &Path,
    judge: &dyn Fn(&Path) -> Result<(), Stop>,
) -> Result<PathBuf, NotFound> {
    let stopped = |at: &Path, why| NotFound::StoppedAt(at.to_path_buf(), why);
    let real = std::fs::canonicalize(sessions).map_err(|_| stopped(sessions, Stop::Unknown))?;
    let start = if real.is_dir() {
        &real
    } else {
        real.parent().ok_or(NotFound::Nowhere)?
    };
    let named = |d: &&Path| {
        d.file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("Sessions"))
    };
    let depth = start.ancestors().count();
    let up_to = start.ancestors().filter(named).last();
    let up_to = up_to.map_or(0, |top| depth - top.ancestors().count());
    for dir in start.ancestors().take(up_to + 1 + FOLDERS_ABOVE) {
        judge(dir).map_err(|why| stopped(dir, why))?;
        let secsh = dir.join("SECSH");
        let keys = secsh.join("UserKeys");
        if keys.is_dir() {
            // Each may be a link: judged is what it leads to.
            for d in [secsh, keys.clone()] {
                let real = std::fs::canonicalize(&d).map_err(|_| stopped(&d, Stop::Unknown))?;
                judge(&real).map_err(|why| stopped(&real, why))?;
            }
            return std::fs::canonicalize(&keys).map_err(|_| stopped(&keys, Stop::Unknown));
        }
    }
    Err(NotFound::Nowhere)
}

/// Whether nobody but the user can have put a key into the folder `dir`, a resolved path.
fn judge(dir: &Path) -> Result<(), Stop> {
    match dir.parent() {
        _ if in_desktop_mount(dir) => Err(Stop::NoOwner),
        Some(above) if !other_file_system(dir, above)? => own(dir),
        _ => Err(Stop::Root),
    }
}

/// Whether `dir` is where GNOME (gvfs) or KDE (kio-fuse) show network folders.
fn in_desktop_mount(dir: &Path) -> bool {
    let mount =
        |n: &std::ffi::OsStr| n == "gvfs" || n.to_str().is_some_and(|n| n.starts_with("kio-fuse-"));
    let run = dir.strip_prefix("/run/user").ok();
    run.and_then(|rest| rest.iter().nth(1)).is_some_and(mount) || dir.iter().any(|n| n == ".gvfs")
}

/// Whether `dir` is where another file system begins: a stick below `/media`.
#[cfg(unix)]
fn other_file_system(dir: &Path, above: &Path) -> Result<bool, Stop> {
    use std::os::unix::fs::MetadataExt;
    let device = |p: &Path| {
        std::fs::metadata(p)
            .map(|m| m.dev())
            .map_err(|_| Stop::Unknown)
    };
    Ok(device(dir)? != device(above)?)
}

/// Drives and network shares have no parent folder here.
#[cfg(not(unix))]
fn other_file_system(_dir: &Path, _above: &Path) -> Result<bool, Stop> {
    Ok(false)
}

#[cfg(unix)]
fn own(dir: &Path) -> Result<(), Stop> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(dir).map_err(|_| Stop::Unknown)?;
    if !keeps_owners(&rustix::fs::statfs(dir).map_err(|_| Stop::Unknown)?) {
        return Err(Stop::NoOwner);
    }
    if meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(Stop::SomebodyElses);
    }
    let ids = (
        rustix::process::geteuid().as_raw(),
        rustix::process::getegid().as_raw(),
    );
    // With an access list the group's bits stand for everybody on it.
    let listed = meta.mode() & 0o020 != 0 && has_access_list(dir)?;
    if others_may_write(meta.mode(), meta.gid(), ids, listed) {
        return Err(Stop::WritableByOthers);
    }
    Ok(())
}

/// Whether the file system knows whose a file is. One in user space (NTFS through FUSE) isn't recognised.
#[cfg(target_os = "linux")]
fn keeps_owners(fs: &rustix::fs::StatFs) -> bool {
    const MSDOS: u32 = 0x4d44;
    const EXFAT: u32 = 0x2011_bab0;
    !matches!(fs.f_type as u32, MSDOS | EXFAT)
}

/// "Ignore ownership on this volume", which FAT and exFAT have, too.
#[cfg(target_os = "macos")]
fn keeps_owners(fs: &rustix::fs::StatFs) -> bool {
    fs.f_flags & libc::MNT_IGNORE_OWNERSHIP as u32 == 0
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn keeps_owners(_fs: &rustix::fs::StatFs) -> bool {
    true
}

#[cfg(target_os = "linux")]
fn has_access_list(dir: &Path) -> Result<bool, Stop> {
    access_list(rustix::fs::getxattr_query(dir, "system.posix_acl_access"))
}

/// Only these two answers mean that there is none.
#[cfg(target_os = "linux")]
fn access_list(answer: rustix::io::Result<usize>) -> Result<bool, Stop> {
    use rustix::io::Errno;
    match answer {
        Ok(_) => Ok(true),
        Err(Errno::NODATA | Errno::NOTSUP) => Ok(false),
        Err(_) => Err(Stop::Unknown),
    }
}

/// Not asked elsewhere: so no group counts as private there.
#[cfg(all(unix, not(target_os = "linux")))]
fn has_access_list(_dir: &Path) -> Result<bool, Stop> {
    Ok(true)
}

/// Whether more than the user, `(uid, gid)`, may write to a folder of this mode and group. The user's private group is
/// the user: Debian and Ubuntu give each user one with the same number, and new folders are writable for it (umask 002).
/// The number is no proof, since somebody can be added to that group, but not by chance.
#[cfg(unix)]
fn others_may_write(mode: u32, group: u32, (uid, gid): (u32, u32), listed: bool) -> bool {
    let private = group == uid && group == gid && !listed;
    mode & 0o002 != 0 || (mode & 0o020 != 0 && !private)
}

#[cfg(windows)]
fn own(dir: &Path) -> Result<(), Stop> {
    use myxterm_elevation::folder::{self, Whose};
    // The profile folder itself often belongs to the system.
    let profile = myxterm_paths::home_dir().and_then(|h| std::fs::canonicalize(h).ok());
    if profile.is_some_and(|p| p.parent().is_some() && dir.starts_with(p)) {
        return Ok(());
    }
    let me = myxterm_elevation::this_user_sid().map_err(|_| Stop::Unknown)?;
    let sec = folder::security(dir).map_err(|_| Stop::Unknown)?;
    let administrator = myxterm_elevation::this_user_is_administrator();
    match folder::whose(&sec.owner, &me, administrator) {
        Whose::Own if folder::others_may_change(&sec, &me) => Err(Stop::WritableByOthers),
        Whose::Own => Ok(()),
        Whose::SomebodyElses => Err(Stop::SomebodyElses),
        Whose::Nobodys => Err(Stop::NoOwner),
    }
}

/// Whether others may be able to change `path`, a folder that the user chose or a key file in it: they can, or nobody can
/// tell. Blocking.
pub fn others_may_change(path: &Path) -> bool {
    own(path).is_err()
}

#[cfg(not(any(unix, windows)))]
fn own(_dir: &Path) -> Result<(), Stop> {
    Err(Stop::Unknown)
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

/// A readable key file, and its copy: the one that [`import`] will make, or that is there already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ready {
    pub path: PathBuf,
    /// Type, size and fingerprint.
    pub key: KeyInfo,
    /// The original needs its passphrase; for a key that is there already, its file in `~/.ssh` does.
    pub encrypted: bool,
    /// The copy's name in `~/.ssh`.
    pub file: String,
}

/// What [`look_up`] found for one key name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    Ready(Box<Ready>),
    /// `~/.ssh` has this very key already.
    InPlace(Box<Ready>),
    Missing,
    /// There is a file, but no key can be taken from it.
    Unusable(Problem),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookUp {
    /// One for each name, in the same order.
    pub found: Vec<Found>,
    /// Not all of the folder was seen, because it has more than [`MAX_SCAN_ENTRIES`] entries or one could not be read: a
    /// [`Found::Missing`] may be among the others.
    pub truncated: bool,
}

/// Looks for `<name>.pri` in `dir` for each name, and for a copy in `dest`. A name in another case counts when only
/// one file has it, as on Windows; names that mean one file get one answer. Names come from session files: they are
/// compared with the folder's own file names and never joined to a path. Reads the files, decrypts nothing. Always off the
/// UI thread.
pub fn look_up(dir: &Path, dest: &Path, names: &[String]) -> io::Result<LookUp> {
    // More than one file for a name: none is picked.
    let mut files: HashMap<String, Vec<PathBuf>> = HashMap::new();
    let mut any_case: HashMap<String, Vec<PathBuf>> = HashMap::new();
    let (paths, truncated) = listed(std::fs::read_dir(dir)?.map(|e| e.map(|e| e.path())));
    for path in paths {
        if let Some(stem) = xshell_name(&path) {
            let lower = any_case.entry(stem.to_lowercase()).or_default();
            lower.push(path.clone());
            files.entry(stem.to_string()).or_default().push(path);
        }
    }
    let mut promised = HashSet::new();
    let it = |path: &Path, k: &StoredKey, file, encrypted| {
        Box::new(Ready {
            path: path.to_path_buf(),
            key: k.info(),
            encrypted,
            file,
        })
    };
    let mut read = |path: &Path| match read_key(path) {
        Err(why) => Found::Unusable(why),
        Ok(k) => match place(dest, xshell_name(path).unwrap_or_default(), &k, &promised) {
            Some((file, Some(encrypted))) => Found::InPlace(it(path, &k, file, encrypted)),
            Some((file, None)) => {
                promised.insert(file.to_ascii_lowercase());
                Found::Ready(it(path, &k, file, k.is_encrypted()))
            }
            None => Found::Unusable(Problem::NoFreeName),
        },
    };
    let mut done: HashMap<&Path, Found> = HashMap::new();
    let mut found = Vec::with_capacity(names.len());
    for name in names {
        let any_case = || any_case.get(&name.to_lowercase());
        found.push(match files.get(name).or_else(any_case).map(Vec::as_slice) {
            Some([only]) => done.entry(only).or_insert_with(|| read(only)).clone(),
            Some(_) => Found::Unusable(Problem::SeveralFiles),
            None => Found::Missing,
        });
    }
    Ok(LookUp { found, truncated })
}

/// The first [`MAX_SCAN_ENTRIES`] of `entries` that can be read, and whether there may be more: one that can't be read
/// hides a key, and can be the end of the list.
fn listed(mut entries: impl Iterator<Item = io::Result<PathBuf>>) -> (Vec<PathBuf>, bool) {
    let mut missed = false;
    let mut paths = Vec::new();
    for e in entries.by_ref().take(MAX_SCAN_ENTRIES) {
        match e {
            Ok(path) => paths.push(path),
            Err(_) => missed = true,
        }
    }
    (paths, missed || entries.next().is_some())
}

/// The key's name in Xshell, if `path` is one of its key files.
fn xshell_name(path: &Path) -> Option<&str> {
    let pri = path.extension()?.eq_ignore_ascii_case("pri");
    path.file_stem()?.to_str().filter(|_| pri)
}

fn read_key(path: &Path) -> Result<StoredKey, Problem> {
    let bytes = read_small_file(path, MAX_KEY_FILE_BYTES)
        .map_err(|e| Problem::Unreadable(e.to_string()))?;
    Ok(parse(&bytes)?)
}

/// Whether `dest` has a key file `file`, or only its public half.
fn taken(dest: &Path, file: &str) -> bool {
    let (private, public) = key_paths(dest, file);
    [private, public]
        .iter()
        .any(|p| std::fs::symlink_metadata(p).is_ok())
}

/// If `file` in `dest` is `key`: whether it is encrypted.
fn same_key(dest: &Path, file: &str, key: &KeyInfo) -> Option<bool> {
    let (found, encrypted) = openssh_key(&dest.join(file))?;
    found.same_key(key).then_some(encrypted)
}

/// Where `key`, named `name` in Xshell, is or goes in `dest`: the file name, and if it is there already whether that file
/// is encrypted. A name that anything else has is never used, nor one `promised` (lower-case) to another key.
fn place(
    dest: &Path,
    name: &str,
    key: &StoredKey,
    promised: &HashSet<String>,
) -> Option<(String, Option<bool>)> {
    let info = key.info();
    let same = |file: &str| same_key(dest, file, &info);
    // The user's own `id_…` may be the key that was once imported into Xshell: no second copy of it.
    if validate_key_name(name).is_ok()
        && let Some(encrypted) = same(name)
    {
        return Some((name.to_string(), Some(encrypted)));
    }
    let copy = copy_name(name);
    let more = (2..=MAX_NUMBER).map(|n| format!("{copy}-{n}"));
    for file in std::iter::once(copy.clone()).chain(more) {
        if let Some(encrypted) = same(&file) {
            return Some((file, Some(encrypted)));
        }
        if !taken(dest, &file) && !promised.contains(&file.to_ascii_lowercase()) {
            return Some((file, None));
        }
    }
    None
}

/// Whether the key that [`look_up`] found in `dest` is still there, protected as it was. Blocking.
pub fn still_there(it: &Ready, dest: &Path) -> bool {
    same_key(dest, &it.file, &it.key) == Some(it.encrypted)
}

/// How a copy is protected.
#[derive(Clone, Copy)]
pub enum Protect<'a> {
    /// As the original is: with the passphrase that opens it, or without one if it has none.
    AsOriginal,
    /// With this passphrase, whatever the original has.
    With(&'a Zeroizing<String>),
    /// Without a passphrase, also when the original has one.
    Without,
}

/// What [`import`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    /// Whether the file in `~/.ssh` needs a passphrase. One that was there already may be protected otherwise than was asked for.
    pub encrypted: bool,
    /// The key was there already, or another import of it was faster. Nothing was written.
    pub already_there: bool,
    /// See [`crate::keys::GeneratedKey::second_copy`].
    pub second_copy: Option<NotRemoved>,
}

/// Copies a key that [`look_up`] found to `dest` as an OpenSSH key pair: that key and under that name, or nothing
/// ([`Problem::AnotherKey`], [`Problem::NameTaken`]). `passphrase` opens an encrypted original; one without needs none.
/// `protect` says how the copy is protected. The original is not touched and nothing is overwritten. Always off the UI
/// thread.
pub fn import(
    shown: &Ready,
    dest: &Path,
    passphrase: Option<&Zeroizing<String>>,
    protect: Protect,
) -> Result<Imported, Problem> {
    let stored = read_key(&shown.path)?;
    if !stored.info().same_key(&shown.key) || stored.is_encrypted() != shown.encrypted {
        return Err(Problem::AnotherKey);
    }
    let there = || {
        let encrypted = same_key(dest, &shown.file, &shown.key)?;
        Some(Imported {
            encrypted,
            already_there: true,
            second_copy: None,
        })
    };
    if let Some(done) = there() {
        return Ok(done);
    }
    let new = match protect {
        Protect::AsOriginal => passphrase.filter(|_| stored.is_encrypted()),
        Protect::With(new) => {
            check_passphrase(Some(new)).map_err(|_| Problem::ShortPassphrase)?;
            Some(new)
        }
        Protect::Without => None,
    };
    let key = stored.open(passphrase.map(|p| p.as_str()))?;
    match save_key(dest, &shown.file, key, new) {
        Ok(saved) => Ok(Imported {
            encrypted: saved.encrypted,
            already_there: false,
            second_copy: saved.second_copy,
        }),
        Err(NotSaved::NameTaken(_)) => there().ok_or(Problem::NameTaken),
        Err(NotSaved::Failed(e)) => Err(Problem::NotSaved(e)),
    }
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
        pri_with(key, pass, None)
    }

    /// [`pri`], with other private `numbers` for an RSA key: q, p, d, iqmp.
    fn pri_with(key: &PrivateKey, pass: Option<&str>, numbers: Option<&[Vec<u8>]>) -> String {
        let mut plain = [7u8, 7, 7, 7, 7, 7, 7, 7].to_vec();
        match key.key_data() {
            KeypairData::Ed25519(k) => put(&mut plain, &k.to_bytes()),
            KeypairData::Rsa(_) if numbers.is_some() => {
                for n in numbers.into_iter().flatten() {
                    put(&mut plain, n);
                }
            }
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

    /// Makes the folder and those above it, for the user alone whatever the umask says, and gives its real path.
    fn own_dir(d: PathBuf) -> PathBuf {
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.recursive(true).create(&d).unwrap();
        std::fs::canonicalize(d).unwrap()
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
        // The right passphrase for a damaged file isn't called wrong.
        let key = rsa();
        let mut cut = numbers(&key);
        cut.truncate(2);
        let stored = parse(pri_with(&key, Some(PASS), Some(&cut)).as_bytes()).unwrap();
        assert_eq!(stored.open(Some(PASS)).unwrap_err(), Error::Damaged);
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
        assert!(matches!(
            save_key(&d, "lab", rsa(), None),
            Err(NotSaved::NameTaken(_))
        ));
        assert_eq!(std::fs::read(&made.private_path).unwrap(), before);
        assert!(save_key(&d, "../out", open(None), None).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_key_folder_is_found_from_any_folder_of_the_data_folder() {
        let d = own_dir(tmpdir("find"));
        let sessions = own_dir(d.join("Xshell/Sessions"));
        assert_eq!(find_dir(&sessions), Err(NotFound::Nowhere));
        let keys = own_dir(d.join("SECSH/UserKeys"));
        let one = sessions.join("lab.xsh");
        std::fs::write(&one, "x").unwrap();
        let deep = own_dir(sessions.join("A/B/C/D/E"));
        for from in [&d, &d.join("Xshell"), &sessions, &one, &deep] {
            assert_eq!(find_dir(from).as_ref(), Ok(&keys), "{from:?}");
        }
        // Not from far above: that folder is not this data folder's.
        let other = own_dir(d.join("a/b/c/d/Sessions"));
        assert_eq!(find_dir(&other), Err(NotFound::Nowhere));
        let gone = d.join("gone");
        let unknown = NotFound::StoppedAt(gone.clone(), Stop::Unknown);
        assert_eq!(find_dir(&gone), Err(unknown));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// An export unpacked to `/tmp/xts/Sessions` or `D:\Sessions`, and a key folder that somebody put above it.
    #[test]
    fn a_planted_key_folder_is_never_taken() {
        let d = own_dir(tmpdir("planted"));
        let sessions = own_dir(d.join("xts/Sessions"));
        own_dir(d.join("SECSH/UserKeys"));
        for why in [
            Stop::Root,
            Stop::SomebodyElses,
            Stop::WritableByOthers,
            Stop::Unknown,
        ] {
            let judge = |p: &Path| if p == d { Err(why) } else { Ok(()) };
            let stopped = Err(NotFound::StoppedAt(d.clone(), why));
            assert_eq!(find_dir_by(&sessions, &judge), stopped);
            // The key folder itself, below a folder that is fine.
            for bad in [d.join("SECSH"), d.join("SECSH/UserKeys")] {
                let judge = |p: &Path| if p == bad { Err(why) } else { Ok(()) };
                let stopped = Err(NotFound::StoppedAt(bad.clone(), why));
                assert_eq!(find_dir_by(&sessions, &judge), stopped);
            }
        }
        // One nearer to the sessions is found before the search comes that far.
        let near = own_dir(d.join("xts/SECSH/UserKeys"));
        let judge = |p: &Path| {
            if p == d {
                Err(Stop::SomebodyElses)
            } else {
                Ok(())
            }
        };
        assert_eq!(find_dir_by(&sessions, &judge), Ok(near));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn folders_that_others_can_write_to_end_the_search() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let mode = |p: &Path, mode| {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        let d = own_dir(tmpdir("others"));
        let sessions = own_dir(d.join("xts/Sessions"));
        let keys = own_dir(d.join("SECSH/UserKeys"));
        let stopped = |at: &Path| {
            Err(NotFound::StoppedAt(
                at.to_path_buf(),
                Stop::WritableByOthers,
            ))
        };
        for bad in [&d, &d.join("SECSH"), &keys, &d.join("xts"), &sessions] {
            for bits in [0o777, 0o707, 0o1777] {
                mode(bad, bits);
                assert_eq!(find_dir(&sessions), stopped(bad), "{bits:o}");
            }
            mode(bad, 0o755);
            assert_eq!(find_dir(&sessions).as_ref(), Ok(&keys));
        }
        // As Ubuntu makes them: writable for the group, which is the user's private one or not.
        let private = std::os::unix::fs::MetadataExt::gid(&std::fs::metadata(&d).unwrap())
            == rustix::process::geteuid().as_raw()
            && rustix::process::getegid().as_raw() == rustix::process::geteuid().as_raw();
        mode(&d, 0o775);
        let expected = if private {
            Ok(keys.clone())
        } else {
            stopped(&d)
        };
        assert_eq!(find_dir(&sessions), expected);
        mode(&d, 0o755);
        // Links: where they lead decides, for the way up and for the key folder.
        let shared = own_dir(d.join("shared"));
        own_dir(shared.join("SECSH/UserKeys"));
        own_dir(shared.join("x/Sessions"));
        mode(&shared, 0o777);
        symlink(shared.join("x/Sessions"), d.join("xts/Link")).unwrap();
        assert_eq!(find_dir(&d.join("xts/Link")), stopped(&shared));
        std::fs::rename(&keys, d.join("mine")).unwrap();
        symlink(d.join("mine"), &keys).unwrap();
        assert_eq!(find_dir(&sessions), Ok(d.join("mine")));
        std::fs::remove_file(&keys).unwrap();
        symlink(&shared, &keys).unwrap();
        assert_eq!(find_dir(&sessions), stopped(&shared));
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Debian and Ubuntu: umask 002, and a group for each user alone.
    #[cfg(unix)]
    #[test]
    fn the_users_private_group_is_the_user() {
        let me = (1000, 1000);
        for (mode, group, who, others) in [
            (0o755, 1000, me, false),
            (0o775, 1000, me, false),
            (0o2775, 1000, me, false),
            (0o775, 100, me, true),
            (0o755, 100, me, false),
            (0o777, 1000, me, true),
            (0o757, 1000, me, true),
            // One group for all (macOS, SUSE), and a group that only has the user's number.
            (0o775, 20, (501, 20), true),
            (0o775, 1000, (1000, 100), true),
        ] {
            let got = |listed| others_may_write(mode, group, who, listed);
            assert_eq!(got(false), others, "{mode:o} {group} {who:?}");
            // With an access list the bits don't say who else is meant.
            assert_eq!(got(true), mode & 0o022 != 0, "{mode:o} {group} {who:?}");
        }
    }

    #[test]
    fn a_network_folder_of_the_desktop_has_no_owner() {
        for (dir, mount) in [
            ("/run/user/1000/gvfs", true),
            (
                "/run/user/1000/gvfs/smb-share:server=nas,share=lab/Xshell",
                true,
            ),
            ("/run/user/1000/kio-fuse-AbCdEf/smb/nas/lab/Xshell", true),
            ("/home/ops/.gvfs/lab on nas/Xshell", true),
            ("/run/user/1000/other/gvfs", false),
            ("/home/ops/gvfs/x", false),
        ] {
            assert_eq!(in_desktop_mount(Path::new(dir)), mount, "{dir}");
            assert!(!mount || judge(Path::new(dir)) == Err(Stop::NoOwner));
        }
    }

    /// Another user on the access list of a folder with mode 0775: the group's bits are then the list's.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_access_list_ends_the_exception_for_the_private_group() {
        use std::os::unix::fs::PermissionsExt;
        let d = own_dir(tmpdir("acl"));
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o775)).unwrap();
        // Version 2; then tag, rights and id: owner, user 12345, group, mask, others.
        let mut list = 2u32.to_le_bytes().to_vec();
        for (tag, rights, id) in [
            (1u16, 7u16, u32::MAX),
            (2, 7, 12_345),
            (4, 7, u32::MAX),
            (0x10, 7, u32::MAX),
            (0x20, 5, u32::MAX),
        ] {
            list.extend(tag.to_le_bytes());
            list.extend(rights.to_le_bytes());
            list.extend(id.to_le_bytes());
        }
        let flags = rustix::fs::XattrFlags::empty();
        // Not every file system has access lists.
        if rustix::fs::setxattr(&d, "system.posix_acl_access", &list, flags).is_ok() {
            assert_eq!(own(&d), Err(Stop::WritableByOthers));
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Outside the profile, where every user may make a folder: by default others may write in it, too. It counts once only
    /// the user is on its access list, and the search ends above it.
    #[cfg(windows)]
    #[test]
    fn a_folder_outside_the_profile_is_taken_when_nobody_else_can_write_there() {
        let home = std::fs::canonicalize(myxterm_paths::home_dir().unwrap()).unwrap();
        let data = home.ancestors().last().unwrap().join("ProgramData");
        let d = data.join(format!("myxterm-nsssh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let shared = own_dir(d.join("shared/Sessions"));
        assert!(!shared.starts_with(&home));
        let open = find_dir(&shared);
        let mine = own_dir(d.join("mine"));
        let me = myxterm_elevation::this_user_sid().unwrap();
        let system = myxterm_elevation::shells::system_dir().unwrap();
        let done = std::process::Command::new(system.join("icacls.exe"))
            .arg(d.join("mine"))
            .args(["/inheritance:r", "/grant:r", &format!("*{me}:(OI)(CI)F")])
            .output()
            .unwrap();
        let sessions = own_dir(mine.join("Sessions"));
        let keys = own_dir(mine.join("SECSH/UserKeys"));
        let found = find_dir(&sessions);
        std::fs::remove_dir_all(&d).unwrap();
        assert!(done.status.success(), "{done:?}");
        let stopped = |at, why| Err(NotFound::StoppedAt(at, why));
        assert_eq!(open, stopped(shared, Stop::WritableByOthers));
        assert_eq!(found, Ok(keys));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn only_two_answers_mean_that_there_is_no_access_list() {
        use rustix::io::Errno;
        assert_eq!(access_list(Ok(44)), Ok(true));
        for none in [Errno::NODATA, Errno::NOTSUP] {
            assert_eq!(access_list(Err(none)), Ok(false));
        }
        for other in [Errno::IO, Errno::ACCESS, Errno::PERM, Errno::STALE] {
            assert_eq!(access_list(Err(other)), Err(Stop::Unknown), "{other}");
        }
    }

    /// FAT and exFAT, by their numbers in the kernel's list. A mounted one, where the computer has it (the EFI partition).
    #[cfg(target_os = "linux")]
    #[test]
    fn a_drive_without_owners_is_nobodys() {
        let mut fs = rustix::fs::statfs(std::env::temp_dir()).unwrap();
        for (number, keeps) in [(0x4d44, false), (0x2011_bab0, false), (0xef53, true)] {
            fs.f_type = number;
            assert_eq!(keeps_owners(&fs), keeps, "{number:x}");
        }
        let mounts = std::fs::read_to_string("/proc/mounts").unwrap();
        for mount in mounts.lines() {
            let mut parts = mount.split(' ').skip(1);
            if let (Some(at), Some("vfat" | "exfat")) = (parts.next(), parts.next())
                && std::fs::metadata(at).is_ok()
            {
                assert_eq!(own(Path::new(at)), Err(Stop::NoOwner), "{at}");
            }
        }
    }

    #[test]
    fn the_root_of_a_drive_is_never_searched() {
        let here = std::fs::canonicalize(std::env::temp_dir()).unwrap();
        assert_eq!(judge(here.ancestors().last().unwrap()), Err(Stop::Root));
        // Another file system, as a stick is.
        #[cfg(target_os = "linux")]
        assert_eq!(judge(Path::new("/proc")), Err(Stop::Root));
        #[cfg(unix)]
        if !rustix::process::geteuid().is_root() {
            assert_eq!(judge(Path::new("/usr/bin")), Err(Stop::SomebodyElses));
        }
        // Of the system or its administrators, and outside the profile.
        #[cfg(windows)]
        for dir in [r"C:\Windows", r"C:\Program Files"] {
            assert_eq!(own(Path::new(dir)), Err(Stop::SomebodyElses), "{dir}");
        }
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

    /// `n` with room for the products of the tests below.
    fn wide(n: &Mpint) -> rsa::BoxedUint {
        rsa::BoxedUint::from_be_slice(n.as_positive_bytes().unwrap(), 4096).unwrap()
    }

    /// Every number of an RSA key replaced by what a damaged or a made-up file could hold, in an open file and in one that
    /// was decrypted. `read_private` and not `open`: nothing here may even panic.
    #[test]
    fn changed_rsa_numbers_never_panic_and_never_give_a_key() {
        let key = rsa();
        let good = numbers(&key);
        let k = key.key_data().rsa().unwrap();
        let bytes = |n: &rsa::BoxedUint| Mpint::from(n).as_bytes().to_vec();
        // Right in arithmetic, and still no private exponent that other programs take.
        let one = wide(&Mpint::from_positive_bytes(&[1]));
        let [q, p, d] = [k.private().q(), k.private().p(), k.private().d()].map(wide);
        let phi = p.wrapping_sub(&one).wrapping_mul(q.wrapping_sub(&one));
        let large = bytes(&phi.wrapping_add(&d));
        let modulus = k.public().n().as_bytes().to_vec();
        let mut changed = vec![
            [good[1].clone(), good[1].clone()],
            [good[0].clone(), good[0].clone()],
        ]
        .into_iter()
        .map(|[q, p]| vec![q, p, good[2].clone(), good[3].clone()])
        .collect::<Vec<_>>();
        for i in 0..4 {
            let v = &good[i];
            let mut even = v.clone();
            *even.last_mut().unwrap() &= 0xfe;
            let mut flipped = v.clone();
            flipped[v.len() / 2] ^= 0x10;
            let mut others = vec![
                v[..v.len() - 1].to_vec(),
                v[..1].to_vec(),
                v[v.len() / 2..].to_vec(),
                vec![0],
                vec![0; 300],
                vec![1],
                vec![2],
                vec![0xff; 256],
                flipped,
                [v.clone(), vec![0]].concat(),
                modulus.clone(),
            ];
            others.extend((even != *v).then_some(even));
            others.extend((i == 2).then(|| large.clone()));
            for other in others {
                let mut numbers = good.clone();
                numbers[i] = other;
                changed.push(numbers);
            }
            for j in 0..i {
                let mut numbers = good.clone();
                numbers.swap(i, j);
                changed.push(numbers);
            }
        }
        for (i, numbers) in changed.iter().enumerate() {
            // Decrypting is slow: only some.
            let locked = [None, Some(PASS)]
                .into_iter()
                .take(1 + usize::from(i % 8 == 0));
            for pass in locked {
                let file = pri_with(&key, pass, Some(numbers));
                let stored = parse(file.as_bytes()).unwrap();
                let got = stored.read_private(pass).map(|_| ());
                assert_eq!(got, Err(Error::Damaged), "{i}: {pass:?}");
            }
        }
        let same = pri_with(&key, None, Some(&good));
        assert!(parse(same.as_bytes()).unwrap().open(None).is_ok());
    }

    #[test]
    fn a_panic_while_a_key_is_read_is_a_damaged_file() {
        assert_eq!(caught::<()>(|| panic!("in a library")), Err(Error::Damaged));
        assert_eq!(caught(|| Ok(1)), Ok(1));
        // No file is known that makes a library panic, so that `open` goes through it is read from the source.
        let code = include_str!("nsssh.rs");
        let body = code.split("pub fn open(").nth(1).unwrap();
        let body = body.split("\n    }\n").next().unwrap();
        assert!(body.contains("caught(|| self.read_private(passphrase))"));
    }

    /// A good key, but one of its primes has more than half of the modulus' bits: `rsa` and `ssh-key` don't take it.
    #[test]
    fn a_key_with_primes_of_unequal_size_is_not_supported_and_not_damaged() {
        use russh::keys::ssh_key::public::RsaPublicKey;
        let prime = |bits| {
            let mut rng = getrandom::rand_core::UnwrapErr(getrandom::SysRng);
            let pair = RsaKeypair::random(&mut rng, bits).unwrap();
            wide(pair.private().p())
        };
        let (q, p) = (prime(1024), prime(2048));
        let n = Mpint::from(p.wrapping_mul(&q));
        let [e, d, iqmp] = [&[1, 0, 1][..], &[3], &[1]].map(Mpint::from_positive_bytes);
        let public = RsaPublicKey::new(e, n).unwrap();
        let private = RsaPrivateKey::new(d, iqmp, (&p).into(), (&q).into()).unwrap();
        let pair = RsaKeypair::new(public, private).unwrap();
        let key = PrivateKey::new(pair.into(), "x").unwrap();
        let stored = parse(pri(&key, None).as_bytes()).unwrap();
        assert_eq!(stored.open(None).unwrap_err(), Error::Unsupported);
    }

    #[test]
    fn small_rsa_keys_and_other_exponents_are_read() {
        let mut rng = getrandom::rand_core::UnwrapErr(getrandom::SysRng);
        for (bits, e) in [(1024, 65_537u32), (2048, 3), (2048, 35)] {
            let pair = rsa::PrivateKey::new_with_exp(&mut rng, bits, e.into()).unwrap();
            let key = PrivateKey::new(RsaKeypair::try_from(pair).unwrap().into(), "x").unwrap();
            let got = parse(pri(&key, None).as_bytes())
                .unwrap()
                .open(None)
                .unwrap();
            assert_eq!(numbers(&got), numbers(&key), "{bits} {e}");
        }
    }

    /// Key files that Xshell 8 wrote, for made-up keys (tests/xshell/README.md).
    #[test]
    fn files_of_xshell_itself_are_read() {
        for (file, pass, comment, kind) in [
            (
                &include_bytes!("../tests/xshell/made-up-ed25519.pri")[..],
                "ed-phrase-2",
                "made-up ed25519 comment",
                "Ed25519",
            ),
            (
                &include_bytes!("../tests/xshell/made-up-rsa.pri")[..],
                "rsa-phrase-1",
                "made-up rsa comment",
                "RSA",
            ),
        ] {
            let stored = parse(file).unwrap();
            assert!(stored.is_encrypted() && stored.info().kind == kind);
            assert_eq!(stored.open(Some("x")).unwrap_err(), Error::WrongPassphrase);
            let key = stored.open(Some(pass)).unwrap();
            assert_eq!(key.comment().to_string(), comment);
        }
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
        for bits in [512usize, 1016, 1023, 8200, 65_536, 152_000] {
            let mut n = vec![0xff; bits.div_ceil(8)];
            n[0] = if bits == 1023 { 0x7f } else { 0x80 };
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
            ("a.keytmp-b", "xshell-key"),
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

    /// The file name and protection of a key that is in `~/.ssh` already.
    fn in_place(from: &Path, dest: &Path, name: &str) -> (String, bool) {
        match found(from, dest, name) {
            Found::InPlace(it) if still_there(&it, dest) => (it.file, it.encrypted),
            other => panic!("{name}: {other:?}"),
        }
    }

    fn ready(from: &Path, dest: &Path, name: &str) -> Ready {
        match found(from, dest, name) {
            Found::Ready(ready) => *ready,
            other => panic!("{name}: {other:?}"),
        }
    }

    /// Looks `path` up and imports it as the original is protected; the file's name.
    fn copied(
        path: &Path,
        dest: &Path,
        pass: Option<&Zeroizing<String>>,
    ) -> Result<String, Problem> {
        match found(path.parent().unwrap(), dest, xshell_name(path).unwrap()) {
            Found::Ready(it) => import(&it, dest, pass, Protect::AsOriginal).map(|_| it.file),
            Found::InPlace(it) => Ok(it.file),
            other => panic!("{other:?}"),
        }
    }

    fn found(from: &Path, dest: &Path, name: &str) -> Found {
        look_up(from, dest, &[name.to_string()])
            .unwrap()
            .found
            .remove(0)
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
        let path = |name: &str| ready(&from, &dest, name).path;
        assert!(!ready(&from, &dest, "lab").encrypted);
        assert!(ready(&from, &dest, "safe").encrypted);
        assert_eq!(
            found(&from, &dest, "junk"),
            Found::Unusable(Error::NotAKey.into())
        );
        for name in ["../outside", "gone", ""] {
            assert_eq!(found(&from, &dest, name), Found::Missing, "{name}");
        }
        assert!(look_up(&d.join("nowhere"), &dest, &["lab".into()]).is_err());

        let pass = Zeroizing::new(PASS.to_string());
        assert_eq!(copied(&path("lab"), &dest, None), Ok("Lab".into()));
        // It is there now: never written again.
        assert_eq!(in_place(&from, &dest, "lab"), ("Lab".into(), false));
        let again = copied(&from.join("Lab.pri"), &dest, None);
        assert_eq!(again, Ok("Lab".into()));
        // An encrypted key: not without its passphrase, and never saved without one.
        let safe = path("safe");
        for wrong in [None, Some(Zeroizing::new("nope".to_string()))] {
            let err = match wrong {
                None => Error::NeedsPassphrase,
                Some(_) => Error::WrongPassphrase,
            };
            assert_eq!(copied(&safe, &dest, wrong.as_ref()), Err(err.into()));
            assert!(!dest.join("safe").exists());
        }
        assert_eq!(copied(&safe, &dest, Some(&pass)), Ok("safe".into()));
        assert_eq!(in_place(&from, &dest, "safe"), ("safe".into(), true));
        let bytes = read_small_file(&dest.join("safe"), MAX_KEY_FILE_BYTES).unwrap();
        let key = PrivateKey::from_openssh(&*bytes).unwrap();
        assert!(key.decrypt(PASS.as_bytes()).is_ok());
        assert_eq!(
            copied(&path("id_rsa"), &dest, None),
            Ok("xshell-id_rsa".into())
        );
        assert!(!dest.join("id_rsa").exists() && !dest.join("id_rsa.pub").exists());
        assert_eq!(
            in_place(&from, &dest, "id_rsa"),
            ("xshell-id_rsa".into(), false)
        );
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
        let own = ("id_ed25519".to_string(), true);
        assert_eq!(in_place(&from, &dest, "id_ed25519"), own);
        let done = copied(&path, &dest, None);
        assert_eq!(done, Ok("id_ed25519".into()));
        assert!(!dest.join("xshell-id_ed25519").exists());
        // Another key under that name in Xshell: the copy gets its own name.
        let other = PrivateKey::new(Ed25519Keypair::from_seed(&[1; 32]).into(), "x").unwrap();
        std::fs::write(&path, pri(&other, None)).unwrap();
        assert_eq!(ready(&from, &dest, "id_ed25519").file, "xshell-id_ed25519");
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
            assert_eq!(ready(&from, &dest, name).file, next);
            let path = from.join(format!("{name}.pri"));
            assert_eq!(copied(&path, &dest, None), Ok(next.clone()));
            assert_eq!(in_place(&from, &dest, name), (next.clone(), false));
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
        let (d, from, _) = folders("clean");
        let other = PrivateKey::new(Ed25519Keypair::from_seed(&[1; 32]).into(), "x").unwrap();
        std::fs::write(from.join("Work key.pri"), pri(&ed25519("a"), None)).unwrap();
        std::fs::write(from.join("Work-key.pri"), pri(&other, None)).unwrap();
        let names = ["Work key".to_string(), "Work-key".into()];
        // Each key gets the name that was shown for it, whichever is copied first.
        for order in [[0, 1], [1, 0]] {
            let dest = d.join(format!("ssh{}", order[0]));
            let found = look_up(&from, &dest, &names).unwrap().found;
            let [Found::Ready(a), Found::Ready(b)] = &found[..] else {
                panic!("{found:?}");
            };
            assert_eq!([&a.file, &b.file], ["Work-key", "Work-key-2"]);
            for i in order {
                import([a, b][i], &dest, None, Protect::AsOriginal).unwrap();
            }
            for it in [a, b] {
                let (copy, _) = openssh_key(&dest.join(&it.file)).unwrap();
                assert!(copy.same_key(&it.key), "{order:?}");
            }
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The caller says how the copy is protected and hears how it is: a passphrase is never dropped in silence.
    #[test]
    fn a_copy_is_protected_as_the_caller_says() {
        let (d, from, _) = folders("protect");
        let pass = Zeroizing::new(PASS.to_string());
        let new = Zeroizing::new("another passphrase".to_string());
        let short = Zeroizing::new("abcd".to_string());
        let (open, locked) = (from.join("open.pri"), from.join("locked.pri"));
        std::fs::write(&open, pri(&ed25519("ops"), None)).unwrap();
        std::fs::write(&locked, pri(&ed25519("ops"), Some(PASS))).unwrap();
        let cases = [
            (&open, None, Protect::AsOriginal, None),
            // What was typed for another key opens nothing here, and the answer says that the copy is open.
            (&open, Some(&pass), Protect::AsOriginal, None),
            (&open, None, Protect::With(&new), Some(&new)),
            (&open, None, Protect::Without, None),
            (&locked, Some(&pass), Protect::AsOriginal, Some(&pass)),
            (&locked, Some(&pass), Protect::With(&new), Some(&new)),
            (&locked, Some(&pass), Protect::Without, None),
        ];
        for (i, (path, opens, protect, opened_by)) in cases.into_iter().enumerate() {
            let dest = d.join(format!("ssh{i}"));
            let shown = ready(&from, &dest, xshell_name(path).unwrap());
            let done = import(&shown, &dest, opens, protect).unwrap();
            assert_eq!(done.encrypted, opened_by.is_some(), "{i}");
            assert!(!done.already_there && done.second_copy.is_none(), "{i}");
            let copy = dest.join(&shown.file);
            let bytes = read_small_file(&copy, MAX_KEY_FILE_BYTES).unwrap();
            let key = PrivateKey::from_openssh(&*bytes).unwrap();
            let key = match opened_by {
                Some(p) => key.decrypt(p.as_bytes()).unwrap(),
                None => key,
            };
            assert!(key.key_data() == ed25519("").key_data(), "{i}");
            // The comment is in the public file, whatever the protection.
            let public = dest.join(format!("{}.pub", shown.file));
            let text = std::fs::read_to_string(&public).unwrap();
            assert_eq!(text, format!("{} ops\n", shown.key.openssh_public()), "{i}");
            // Once more, with another wish: the file stays as it is, and the answer says how it is protected.
            let again = import(&shown, &dest, opens, Protect::With(&new)).unwrap();
            assert!(
                again.already_there && again.encrypted == done.encrypted,
                "{i}"
            );
            let after = read_small_file(&copy, MAX_KEY_FILE_BYTES).unwrap();
            assert!(after == bytes, "{i}");
        }
        let dest = d.join("none");
        let [open, locked] = ["open", "locked"].map(|n| ready(&from, &dest, n));
        assert_eq!(
            import(&open, &dest, None, Protect::With(&short)),
            Err(Problem::ShortPassphrase)
        );
        assert_eq!(
            import(&locked, &dest, None, Protect::With(&new)),
            Err(Error::NeedsPassphrase.into())
        );
        assert!(!dest.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The file can be changed between the card and the button. What is copied is what was shown, or nothing.
    #[test]
    fn another_key_than_the_one_shown_is_not_copied() {
        let (d, from, dest) = folders("swapped");
        let path = from.join("lab.pri");
        std::fs::write(&path, pri(&ed25519("ops"), None)).unwrap();
        let shown = ready(&from, &dest, "lab");
        let other = PrivateKey::new(Ed25519Keypair::from_seed(&[1; 32]).into(), "ops").unwrap();
        std::fs::write(&path, pri(&other, None)).unwrap();
        let take = || import(&shown, &dest, None, Protect::AsOriginal);
        assert_eq!(take(), Err(Problem::AnotherKey));
        // The same key, but its passphrase was taken off or set meanwhile: the copy would be another than the shown one.
        for (then, now) in [(Some(PASS), None), (None, Some(PASS))] {
            std::fs::write(&path, pri(&ed25519("ops"), then)).unwrap();
            let shown = ready(&from, &dest, "lab");
            std::fs::write(&path, pri(&ed25519("ops"), now)).unwrap();
            let pass = Zeroizing::new(PASS.to_string());
            let done = import(&shown, &dest, Some(&pass), Protect::AsOriginal);
            assert_eq!(done, Err(Problem::AnotherKey), "{now:?}");
        }
        assert!(!dest.exists(), "nothing was written");
        // The key is the right one again, but its name is in use by now: never another name.
        std::fs::write(&path, pri(&ed25519("another comment"), None)).unwrap();
        save_key(&dest, "lab", other, None).unwrap();
        assert_eq!(take(), Err(Problem::NameTaken));
        std::fs::remove_file(dest.join("lab")).unwrap();
        assert_eq!(take(), Err(Problem::NameTaken), "a public file alone");
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The same key twice at once: the second import runs in the middle of the first, at each place where that matters.
    #[test]
    fn two_overlapping_imports_of_one_key_end_with_the_pair() {
        use crate::keys::STEPS;
        for (step, first_wrote) in [("start", false), ("public", false), ("private", true)] {
            let (d, from, dest) = folders(step);
            std::fs::write(from.join("lab.pri"), pri(&ed25519("ops"), None)).unwrap();
            let shown = ready(&from, &dest, "lab");
            let second = std::rc::Rc::new(std::cell::Cell::new(None));
            let (it, to, answer) = (shown.clone(), dest.clone(), second.clone());
            let other = move || answer.set(Some(import(&it, &to, None, Protect::AsOriginal)));
            STEPS.with_borrow_mut(|s| s.insert(step, Box::new(other)));
            let first = import(&shown, &dest, None, Protect::AsOriginal).unwrap();
            let second = second.take().expect("it ran").unwrap();
            let wrote = (!first.already_there, !second.already_there);
            assert_eq!(wrote, (first_wrote, !first_wrote), "{step}");
            let (key, _) = openssh_key(&dest.join("lab")).unwrap();
            assert!(key.same_key(&shown.key), "{step}");
            let public = std::fs::read_to_string(dest.join("lab.pub")).unwrap();
            assert_eq!(public, format!("{} ops\n", shown.key.openssh_public()));
            assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 2, "{step}");
            std::fs::remove_dir_all(&d).unwrap();
        }
    }

    /// The disk is full, or as here the folder is closed, after the first of the two files: that is said, and not that
    /// the name is taken because of what this import left itself.
    #[cfg(unix)]
    #[test]
    fn what_an_import_leaves_does_not_hide_the_reason() {
        use std::os::unix::fs::PermissionsExt;
        let mode =
            |p: &Path, m| std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
        let (d, from, dest) = folders("full");
        std::fs::write(from.join("lab.pri"), pri(&ed25519("ops"), None)).unwrap();
        let (shown, to) = (ready(&from, &dest, "lab"), dest.clone());
        crate::keys::STEPS
            .with_borrow_mut(|s| s.insert("public", Box::new(move || mode(&to, 0o500))));
        let done = import(&shown, &dest, None, Protect::AsOriginal);
        mode(&dest, 0o700);
        if !rustix::process::geteuid().is_root() {
            let Err(Problem::NotSaved(why)) = done else {
                panic!("{done:?}");
            };
            assert!(why.contains("lab.pub could not be removed"), "{why}");
            assert!(!dest.join("lab").exists());
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_can_not_be_written_to_is_a_reason() {
        use std::os::unix::fs::PermissionsExt;
        let (d, from, dest) = folders("readonly");
        let mode = |m| std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(m)).unwrap();
        std::fs::write(from.join("lab.pri"), pri(&ed25519("ops"), None)).unwrap();
        own_dir(dest.clone());
        mode(0o500);
        let done = import(
            &ready(&from, &dest, "lab"),
            &dest,
            None,
            Protect::AsOriginal,
        );
        mode(0o700);
        if !rustix::process::geteuid().is_root() {
            assert!(matches!(done, Err(Problem::NotSaved(_))), "{done:?}");
            assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn an_entry_that_can_not_be_read_is_not_the_whole_truth() {
        let good = |n: usize| (0..n).map(|i| Ok(PathBuf::from(i.to_string())));
        let bad = || std::iter::once_with(|| Err(io::Error::other("gone")));
        assert_eq!(
            listed(good(3)),
            (good(3).map(Result::unwrap).collect(), false)
        );
        let (paths, truncated) = listed(good(3).chain(bad()).chain(good(2)));
        assert_eq!((paths.len(), truncated), (5, true));
        assert!(!listed(good(MAX_SCAN_ENTRIES)).1);
        let (paths, truncated) = listed(good(MAX_SCAN_ENTRIES + 1));
        assert_eq!((paths.len(), truncated), (MAX_SCAN_ENTRIES, true));
    }

    #[test]
    fn a_look_up_says_what_the_card_needs() {
        let (d, from, dest) = folders("look");
        std::fs::write(from.join("Lab.pri"), pri(&ed25519("ops"), None)).unwrap();
        let rsa = rsa();
        std::fs::write(from.join("old.pri"), pri(&rsa, Some(PASS))).unwrap();
        // A name twice, and in two spellings: one file, one answer.
        let names = ["Lab", "old", "Lab", "lab"].map(String::from);
        let all = look_up(&from, &dest, &names).unwrap();
        assert!(!all.truncated);
        let [Found::Ready(lab), Found::Ready(old), twice, spelled] = &all.found[..] else {
            panic!("{all:?}");
        };
        assert_eq!((lab.file.as_str(), lab.encrypted), ("Lab", false));
        assert_eq!((lab.key.kind, lab.key.bits), ("Ed25519", Some(256)));
        let key = KeyInfo::from_public(ed25519("").public_key());
        assert_eq!(lab.key.sha256, key.sha256);
        assert_eq!((twice, spelled), (&all.found[0], &all.found[0]));
        assert_eq!((old.key.kind, old.key.bits), ("RSA", Some(2048)));
        assert!(old.encrypted);
        for i in 0..MAX_SCAN_ENTRIES {
            std::fs::write(from.join(format!("{i}.txt")), "").unwrap();
        }
        assert!(look_up(&from, &dest, &names).unwrap().truncated);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// Only where the file system tells the cases apart.
    #[cfg(target_os = "linux")]
    #[test]
    fn names_that_differ_only_in_case_are_never_mixed_up() {
        let (d, from, dest) = folders("case");
        let several = Found::Unusable(Problem::SeveralFiles);
        for (i, name) in ["Lab", "lab"].iter().enumerate() {
            let pair = Ed25519Keypair::from_seed(&[i as u8 + 1; 32]);
            let key = PrivateKey::new(pair.into(), "x").unwrap();
            std::fs::write(from.join(format!("{name}.pri")), pri(&key, None)).unwrap();
        }
        for name in ["Lab", "lab"] {
            let file = from.join(format!("{name}.pri"));
            assert_eq!(ready(&from, &dest, name).path, file);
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
