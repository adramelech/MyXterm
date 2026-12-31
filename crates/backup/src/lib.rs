//! Backups of what the user set up (APP-104, SESS-007): sessions, folders, tunnels, settings, workspaces, snippets and
//! environment labels.
//!
//! A [`Snapshot`] is one JSON file holding the listed settings files as text, each with its SHA-256. The same format is
//! the automatic history (`history/` in the profile) and the file a user exports, so either can be restored anywhere.
//!
//! **What is never in it** ([`FILES`] is a list of what is, not of what isn't): passwords and keys (keychain or vault),
//! the credential index, known host keys, certificate pins, and what an agent may do. Bringing an old state of the last
//! three back would undo a security decision; for the same reason a restore leaves the switch for AI agents in
//! `settings.toml` as it is ([`KEPT_SETTINGS`]). A session keeps the ID of its credential, nothing more. Text the user typed
//! into a session or a snippet is copied as it is.
//!
//! **Restore** doesn't touch the files of a running app: its stores would merge the old and the new state with their next
//! save. [`History::stage`] writes a checked copy, and [`History::apply_staged`] puts it in place at the next start, before
//! anything is loaded. The state before that is a snapshot of its own, so a restore can be undone.
//!
//! **Alone**: a restore needs to be the only MyXterm on the profile. [`InUse`] proves it: every MyXterm holds that lock
//! shared for its whole life, and [`History::start`] restores only while it holds it exclusively.
//!
//! No interface types and no clock: the caller gives the time (seconds since 1970, UTC).

#![forbid(unsafe_code)]

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use myxterm_paths::store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{File as OsFile, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The files of the profile a backup holds.
pub const FILES: [&str; 7] = [
    "sessions.toml",
    "tunnels.toml",
    "settings.toml",
    "workspaces.toml",
    "snippets.toml",
    "keys.toml",
    "environments.toml",
];
const FORMAT: &str = "myxterm-backup";
const VERSION: u32 = 1;
/// Largest backup file read: 10,000 sessions are about 5 MB.
pub const MAX_BYTES: u64 = 128 << 20;
/// The user's own icons in an exported file: how many, how large one can be, and the longest name.
const MAX_ICONS: usize = 1000;
const MAX_ICON: usize = 64 * 1024;
const MAX_ICON_NAME: usize = 200;
/// Automatic snapshots kept whatever their age.
const KEEP_NEWEST: usize = 20;
/// After those, the newest of each day, for this many days.
const KEEP_DAYS: usize = 30;
const STAGED: &str = "restore.json";
const DAY: u64 = 86_400;
/// Keys of `settings.toml` a restore doesn't touch: whether AI agents may use MyXterm is decided in Settings only.
pub const KEPT_SETTINGS: [&str; 1] = ["agents_enabled"];
const IN_USE: &str = "in-use.lock";
/// How long a start waits for another one that is restoring right now.
const RESTORING: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Not a MyXterm backup, or damaged. The text says what is wrong.
    Invalid(String),
    /// Made by a newer MyXterm.
    Newer(u32),
    /// A settings file could not be read or written.
    Io(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Invalid(w) => write!(f, "not a usable MyXterm backup: {w}"),
            Error::Newer(v) => write!(
                f,
                "this backup was made by a newer MyXterm (format {v}); update MyXterm to restore it"
            ),
            Error::Io(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for Error {}

fn io(path: &Path, e: std::io::Error) -> Error {
    Error::Io(format!("{}: {e}", path.display()))
}

/// Why a snapshot was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reason {
    /// By itself, because something had changed.
    Automatic,
    /// Before an import.
    BeforeImport,
    /// Before a restore: the way back.
    BeforeRestore,
    /// Before changes from the user's other computers go in (SYNC-001).
    BeforeSync,
    /// The user asked for it.
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    name: String,
    sha256: String,
    text: String,
}

/// One of the user's own icons (SESS-127), for a computer that doesn't have it. Whoever takes it in checks the picture.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Icon {
    /// Its file name in the `icons` folder.
    pub name: String,
    #[serde(serialize_with = "to_base64", deserialize_with = "from_base64")]
    pub png: Vec<u8>,
}

impl std::fmt::Debug for Icon {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Icon({:?}, {} bytes)", self.name, self.png.len())
    }
}

fn to_base64<S: serde::Serializer>(png: &[u8], s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&BASE64.encode(png))
}

fn from_base64<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
    let text = String::deserialize(d)?;
    BASE64.decode(text).map_err(serde::de::Error::custom)
}

/// The settings files at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    format: String,
    version: u32,
    /// Seconds since 1970, UTC.
    pub created: u64,
    /// The MyXterm version that made it.
    pub app: String,
    pub reason: Reason,
    files: Vec<File>,
    /// Only in a file the user exports: on this computer the pictures are never deleted. An older MyXterm passes over them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    icons: Vec<Icon>,
}

/// What a snapshot holds, for a list. `None`: that file isn't in it, and a restore leaves the present one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Contents {
    pub sessions: Option<usize>,
    pub tunnels: Option<usize>,
    pub snippets: Option<usize>,
    /// With templates.
    pub workspaces: Option<usize>,
    pub labels: Option<usize>,
    pub settings: bool,
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(64);
    for b in Sha256::digest(bytes) {
        let _ = write!(s, "{b:02x}");
    }
    s
}

impl Icon {
    fn fits(&self) -> bool {
        self.png.len() <= MAX_ICON && self.name.len() <= MAX_ICON_NAME
    }
}

impl Snapshot {
    /// The files in `profile` now. A file that isn't there is left out; one that is damaged or can't be read is an
    /// error, since a backup without it would look complete.
    pub fn take(profile: &Path, app: &str, reason: Reason, now: u64) -> Result<Snapshot, Error> {
        let mut files = Vec::new();
        for name in FILES {
            let path = profile.join(name);
            let Some(bytes) = store::read(&path).map_err(|e| io(&path, e))? else {
                continue;
            };
            let text = String::from_utf8(bytes)
                .map_err(|_| Error::Io(format!("{} is not text", path.display())))?;
            if text.parse::<toml::Table>().is_err() {
                return Err(Error::Io(format!("{} is damaged", path.display())));
            }
            files.push(File {
                name: name.into(),
                sha256: hex(text.as_bytes()),
                text,
            });
        }
        Ok(Snapshot {
            format: FORMAT.into(),
            version: VERSION,
            created: now,
            app: app.chars().take(40).collect(),
            reason,
            files,
            icons: Vec::new(),
        })
    }

    /// With the pictures its sessions and folders use. More than a file can hold are left out.
    pub fn with_icons(mut self, icons: Vec<Icon>) -> Snapshot {
        self.icons = icons;
        self.icons.retain(Icon::fits);
        self.icons.truncate(MAX_ICONS);
        self
    }

    /// Reads a backup and checks everything: format, version, names, sums, and that each file is TOML.
    pub fn parse(bytes: &[u8]) -> Result<Snapshot, Error> {
        #[derive(Deserialize)]
        struct Head {
            format: String,
            version: u32,
        }
        let bad = |w: &str| Error::Invalid(w.into());
        let head: Head = serde_json::from_slice(bytes)
            .map_err(|_| bad("it isn't a backup file, or it is cut off"))?;
        if head.format != FORMAT {
            return Err(bad("it isn't a MyXterm backup file"));
        }
        if head.version > VERSION {
            return Err(Error::Newer(head.version));
        }
        let s: Snapshot =
            serde_json::from_slice(bytes).map_err(|_| bad("its contents are damaged"))?;
        if s.files.is_empty() {
            return Err(bad("it holds no settings"));
        }
        if s.icons.len() > MAX_ICONS || !s.icons.iter().all(Icon::fits) {
            return Err(bad("its icons are too many or too large"));
        }
        for (i, f) in s.files.iter().enumerate() {
            if !FILES.contains(&f.name.as_str()) || s.files[..i].iter().any(|g| g.name == f.name) {
                return Err(bad("it holds a file that doesn't belong in a backup"));
            }
            if hex(f.text.as_bytes()) != f.sha256 {
                return Err(Error::Invalid(format!("{} in it is damaged", f.name)));
            }
            if f.text.parse::<toml::Table>().is_err() {
                return Err(Error::Invalid(format!("{} in it can't be read", f.name)));
            }
        }
        Ok(s)
    }

    pub fn read(path: &Path) -> Result<Snapshot, Error> {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut bytes))
            .map_err(|e| io(path, e))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Error::Invalid("it is too large".into()));
        }
        Snapshot::parse(&bytes)
    }

    /// The backup file.
    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        let bytes = serde_json::to_vec(self).map_err(|e| Error::Io(e.to_string()))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Error::Io("the settings are too large for a backup".into()));
        }
        Ok(bytes)
    }

    /// Writes it into the profile (atomic, 0600; narrows the folder to 0700) and reads it back: a backup nobody can
    /// restore is an error now, not later.
    fn write(&self, path: &Path) -> Result<(), Error> {
        store::write_atomic(path, &self.to_bytes()?, false).map_err(|e| io(path, e))?;
        if &Snapshot::read(path)? != self {
            return Err(Error::Invalid(
                "what was written differs from what was read back".into(),
            ));
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    fn same_files(&self, other: &Snapshot) -> bool {
        self.files == other.files
    }

    pub fn text(&self, name: &str) -> Option<&str> {
        self.files
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.text.as_str())
    }

    pub fn contents(&self) -> Contents {
        let count = |name: &str, lists: &[&str]| {
            let t = self.text(name)?.parse::<toml::Table>().ok()?;
            let of = |l: &&str| t.get(*l).and_then(|v| v.as_array()).map_or(0, Vec::len);
            Some(lists.iter().map(of).sum())
        };
        Contents {
            sessions: count("sessions.toml", &["session"]),
            tunnels: count("tunnels.toml", &["tunnel"]),
            snippets: count("snippets.toml", &["snippet"]),
            workspaces: count("workspaces.toml", &["workspace", "template"]),
            labels: count("environments.toml", &["label"]),
            settings: self.text("settings.toml").is_some(),
        }
    }
}

/// One entry of the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub path: PathBuf,
    pub created: u64,
    pub app: String,
    pub reason: Reason,
    pub contents: Contents,
}

/// `restored` with the [`KEPT_SETTINGS`] of the settings file in `present`. A file that can't be read has none: the
/// defaults, which are the safe side.
fn keep_settings(restored: &str, present: &Path) -> String {
    let Ok(mut t) = restored.parse::<toml::Table>() else {
        return restored.into();
    };
    let now = store::read(present)
        .ok()
        .flatten()
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|s| s.parse::<toml::Table>().ok())
        .unwrap_or_default();
    if KEPT_SETTINGS.iter().all(|k| t.get(*k) == now.get(*k)) {
        return restored.into();
    }
    for k in KEPT_SETTINGS {
        match now.get(k) {
            Some(v) => t.insert(k.into(), v.clone()),
            None => t.remove(k),
        };
    }
    t.to_string()
}

/// What a restore at the start did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    /// When the restored snapshot was made.
    pub created: u64,
    /// The own icons in it, for the caller to check and to keep.
    pub icons: Vec<Icon>,
}

/// What [`History::start`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// No restore was waiting.
    Nothing,
    Restored(Restored),
    /// Another MyXterm uses the profile: the restore still waits.
    NotAlone,
    Failed(Error),
}

/// Held by every MyXterm for as long as it runs: this profile is in use. (The lock of `myxterm-open-running` can't tell:
/// an instance whose endpoint doesn't come up gives it back and runs on.)
#[derive(Debug)]
pub struct InUse {
    _file: OsFile,
}

fn try_until(wait: Duration, lock: impl Fn() -> Result<(), TryLockError>) -> std::io::Result<bool> {
    let end = Instant::now() + wait;
    loop {
        match lock() {
            Ok(()) => return Ok(true),
            Err(TryLockError::WouldBlock) if Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

impl InUse {
    /// Marks `profile` as in use. If nobody else does within `wait`, `alone` runs first, while every other start waits.
    fn enter<T>(
        profile: &Path,
        alone: Option<(Duration, impl FnOnce() -> T)>,
    ) -> std::io::Result<(InUse, Option<T>)> {
        store::ensure_private_dir(profile)?;
        let path = profile.join(IN_USE);
        let file = OsFile::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        let mut done = None;
        if let Some((wait, f)) = alone
            && try_until(wait, || file.try_lock())?
        {
            done = Some(f());
            file.unlock()?;
        }
        if !try_until(RESTORING, || file.try_lock_shared())? {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        Ok((InUse { _file: file }, done))
    }
}

/// The snapshots of one profile.
pub struct History {
    profile: PathBuf,
    app: String,
}

impl History {
    pub fn new(profile: &Path, app: &str) -> History {
        History {
            profile: profile.into(),
            app: app.into(),
        }
    }

    pub fn dir(&self) -> PathBuf {
        self.profile.join("history")
    }

    /// (time, number, path), newest first. Names that aren't ours are left alone.
    fn names(&self) -> Result<Vec<(u64, u32, PathBuf)>, Error> {
        let dir = self.dir();
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(io(&dir, e)),
        };
        let mut v: Vec<_> = rd
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let (t, n) = name
                    .strip_prefix("backup-")?
                    .strip_suffix(".json")?
                    .split_once('-')?;
                Some((t.parse().ok()?, n.parse().ok()?, e.path()))
            })
            .collect();
        v.sort_by(|a, b| b.cmp(a));
        Ok(v)
    }

    /// The snapshots that can be restored, newest first, and how many can't be read. Reads every file: not for the
    /// interface's thread. Those in `known` (an earlier answer) are not read again: a snapshot never changes, and
    /// restoring one checks it anyway.
    pub fn list(&self, known: &[Item]) -> Result<(Vec<Item>, usize), Error> {
        let mut items = Vec::new();
        let mut damaged = 0;
        for (_, _, path) in self.names()? {
            if let Some(i) = known.iter().find(|i| i.path == path) {
                items.push(i.clone());
                continue;
            }
            match Snapshot::read(&path) {
                Ok(s) => items.push(Item {
                    created: s.created,
                    app: s.app.clone(),
                    reason: s.reason,
                    contents: s.contents(),
                    path,
                }),
                Err(_) => damaged += 1,
            }
        }
        Ok((items, damaged))
    }

    /// Makes a snapshot unless the newest one already holds the same files. Old automatic ones go afterwards.
    pub fn snapshot(&self, reason: Reason, now: u64) -> Result<Option<PathBuf>, Error> {
        if !FILES.iter().any(|f| self.profile.join(f).exists()) {
            return Ok(None);
        }
        let _one = self.writer()?;
        let s = Snapshot::take(&self.profile, &self.app, reason, now)?;
        if s.is_empty() {
            return Ok(None);
        }
        let names = self.names()?;
        if let Some((_, _, newest)) = names.first()
            && Snapshot::read(newest).is_ok_and(|n| n.same_files(&s))
        {
            return Ok(None);
        }
        // Never before the newest one, or a clock set back would hide the latest state behind older ones.
        let (last, n) = names.first().map_or((0, 0), |(t, n, _)| (*t, *n));
        let (time, n) = if now > last { (now, 0) } else { (last, n + 1) };
        let path = self.dir().join(format!("backup-{time}-{n}.json"));
        // Checked under one fixed name first: a bad one never gets into the history, and only one lock file stays here.
        let new = self.dir().join("new.json");
        s.write(&new)?;
        std::fs::rename(&new, &path).map_err(|e| io(&path, e))?;
        self.thin()?;
        Ok(Some(path))
    }

    /// One writer at a time, in this process and others: they share the name of the new file.
    fn writer(&self) -> Result<OsFile, Error> {
        let dir = self.dir();
        store::ensure_private_dir(&dir).map_err(|e| io(&dir, e))?;
        let path = dir.join("writer.lock");
        let file = OsFile::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| io(&path, e))?;
        // A file system without locks: the snapshot is still checked before it gets its name.
        let _ = file.lock();
        Ok(file)
    }

    /// Keeps the newest [`KEEP_NEWEST`], then the newest of each of [`KEEP_DAYS`] more days.
    fn thin(&self) -> Result<(), Error> {
        let mut days = Vec::new();
        for (t, _, path) in self.names()?.into_iter().skip(KEEP_NEWEST) {
            let day = t / DAY;
            if days.len() < KEEP_DAYS && !days.contains(&day) {
                days.push(day);
            } else {
                std::fs::remove_file(&path).map_err(|e| io(&path, e))?;
            }
        }
        Ok(())
    }

    /// Prepares `s` to be restored at the next start.
    pub fn stage(&self, s: &Snapshot) -> Result<(), Error> {
        s.write(&self.dir().join(STAGED))
    }

    /// Whether a restore waits for the next start.
    pub fn staged(&self) -> bool {
        self.dir().join(STAGED).exists()
    }

    /// The snapshot that waits. Not for the interface's thread.
    pub fn waiting(&self) -> Option<Result<Snapshot, Error>> {
        self.staged()
            .then(|| Snapshot::read(&self.dir().join(STAGED)))
    }

    /// The start of a MyXterm that may write to the profile, before any store is loaded: applies a prepared restore if
    /// this is the only MyXterm on the profile, and marks the profile as in use. `wait`: how long the one that is just
    /// ending may take ("Restart now"). Keep the [`InUse`] until the process ends.
    pub fn start(&self, now: u64, wait: Duration) -> (Option<InUse>, Start) {
        let staged = self.staged();
        let alone = staged.then_some((wait, || self.apply_staged(now)));
        match InUse::enter(&self.profile, alone) {
            Ok((held, done)) => {
                let what = match done {
                    Some(Ok(Some(r))) => Start::Restored(r),
                    Some(Ok(None)) => Start::Nothing,
                    Some(Err(e)) => Start::Failed(e),
                    None if staged => Start::NotAlone,
                    None => Start::Nothing,
                };
                (Some(held), what)
            }
            // Not known to be alone: nothing is touched.
            Err(e) if staged => (None, Start::Failed(io(&self.profile.join(IN_USE), e))),
            Err(_) => (None, Start::Nothing),
        }
    }

    pub fn cancel_staged(&self) -> Result<(), Error> {
        let p = self.dir().join(STAGED);
        match std::fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(&p, e)),
            _ => Ok(()),
        }
    }

    /// Puts a prepared restore in place ([`History::start`] calls it, alone on the profile). The state before it is kept
    /// first; if that fails, nothing is changed. A crash in the middle leaves the prepared file, and the next start does
    /// it all again. Files the snapshot doesn't have stay.
    fn apply_staged(&self, now: u64) -> Result<Option<Restored>, Error> {
        if !self.staged() {
            return Ok(None);
        }
        let path = self.dir().join(STAGED);
        let s = match Snapshot::read(&path) {
            Ok(s) => s,
            Err(e @ Error::Io(_)) => return Err(e),
            Err(e) => {
                // Damaged: it must not stop every start from now on.
                self.cancel_staged()?;
                return Err(e);
            }
        };
        // A file that can't be read now is the reason somebody restores: keep what can be kept, byte for byte.
        if self.snapshot(Reason::BeforeRestore, now).is_err() {
            self.set_aside(now)?;
        }
        for f in &s.files {
            let p = self.profile.join(&f.name);
            let text = if f.name == "settings.toml" {
                keep_settings(&f.text, &p)
            } else {
                f.text.clone()
            };
            store::write_atomic(&p, text.as_bytes(), true).map_err(|e| io(&p, e))?;
        }
        self.cancel_staged()?;
        Ok(Some(Restored {
            created: s.created,
            icons: s.icons,
        }))
    }

    /// Copies the present files as they are into `history/before-restore-<time>/`.
    fn set_aside(&self, now: u64) -> Result<(), Error> {
        let dir = self.dir().join(format!("before-restore-{now}"));
        store::ensure_private_dir(&dir).map_err(|e| io(&dir, e))?;
        for name in FILES {
            let from = self.profile.join(name);
            match std::fs::copy(&from, dir.join(name)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&from, e)),
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
