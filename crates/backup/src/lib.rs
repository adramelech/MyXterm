//! Backups of what the user set up (APP-104, SESS-007): sessions, folders, tunnels, settings, workspaces, snippets and
//! environment labels.
//!
//! A [`Snapshot`] is one JSON file holding the listed settings files as text, each with its SHA-256. The same format is
//! the automatic history (`history/` in the profile) and the file a user exports, so either can be restored anywhere.
//!
//! **What is never in it** ([`FILES`] is a list of what is, not of what isn't): passwords and keys (keychain or vault),
//! the credential index, known host keys, certificate pins, and what an agent may do. Bringing an old state of the last
//! three back would undo a security decision. A session keeps the ID of its credential, nothing more. Text the user typed
//! into a session or a snippet is copied as it is.
//!
//! **Restore** doesn't touch the files of a running app: its stores would merge the old and the new state with their next
//! save. [`History::stage`] writes a checked copy, and [`History::apply_staged`] puts it in place at the next start, before
//! anything is loaded. The state before that is a snapshot of its own, so a restore can be undone.
//!
//! No interface types and no clock: the caller gives the time (seconds since 1970, UTC).

#![forbid(unsafe_code)]

use myxterm_paths::store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The files of the profile a backup holds.
pub const FILES: [&str; 6] = [
    "sessions.toml",
    "tunnels.toml",
    "settings.toml",
    "workspaces.toml",
    "snippets.toml",
    "environments.toml",
];
const FORMAT: &str = "myxterm-backup";
const VERSION: u32 = 1;
/// Largest backup file read: 10,000 sessions are about 5 MB.
pub const MAX_BYTES: u64 = 128 << 20;
/// Automatic snapshots kept whatever their age.
const KEEP_NEWEST: usize = 20;
/// After those, the newest of each day, for this many days.
const KEEP_DAYS: usize = 30;
const STAGED: &str = "restore.json";
const DAY: u64 = 86_400;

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
}

/// What a snapshot holds, for a list.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Contents {
    pub sessions: usize,
    pub tunnels: usize,
    pub snippets: usize,
    pub workspaces: usize,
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

impl Snapshot {
    /// The files in `profile` now. A file that isn't there is left out; one that can't be read is an error, since a
    /// backup without it would look complete.
    pub fn take(profile: &Path, app: &str, reason: Reason, now: u64) -> Result<Snapshot, Error> {
        let mut files = Vec::new();
        for name in FILES {
            let path = profile.join(name);
            let Some(bytes) = store::read(&path).map_err(|e| io(&path, e))? else {
                continue;
            };
            let text = String::from_utf8(bytes)
                .map_err(|_| Error::Io(format!("{} is not text", path.display())))?;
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
        })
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

    /// Writes it (atomic, 0600) and reads it back: a backup nobody can restore is an error now, not later.
    pub fn write(&self, path: &Path) -> Result<(), Error> {
        let bytes = serde_json::to_vec(self).map_err(|e| Error::Io(e.to_string()))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Error::Io("the settings are too large for a backup".into()));
        }
        store::write_atomic(path, &bytes, false).map_err(|e| io(path, e))?;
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
        // The number of tables in the file's largest list, whatever that list is called.
        let count = |name: &str| {
            self.text(name)
                .and_then(|t| t.parse::<toml::Table>().ok())
                .and_then(|t| t.values().filter_map(|v| v.as_array().map(Vec::len)).max())
                .unwrap_or(0)
        };
        Contents {
            sessions: count("sessions.toml"),
            tunnels: count("tunnels.toml"),
            snippets: count("snippets.toml"),
            workspaces: count("workspaces.toml"),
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

/// What a restore at the start did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    /// When the restored snapshot was made.
    pub created: u64,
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
    /// interface's thread.
    pub fn list(&self) -> Result<(Vec<Item>, usize), Error> {
        let mut items = Vec::new();
        let mut damaged = 0;
        for (_, _, path) in self.names()? {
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

    pub fn cancel_staged(&self) -> Result<(), Error> {
        let p = self.dir().join(STAGED);
        match std::fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io(&p, e)),
            _ => Ok(()),
        }
    }

    /// Puts a prepared restore in place. Call it at the start, before any store is loaded and only while no other
    /// MyXterm uses the profile. The state before it is kept first; if that fails, nothing is changed. A crash in the
    /// middle leaves the prepared file, and the next start does it all again. Files the snapshot doesn't have stay.
    pub fn apply_staged(&self, now: u64) -> Result<Option<Restored>, Error> {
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
            store::write_atomic(&p, f.text.as_bytes(), true).map_err(|e| io(&p, e))?;
        }
        self.cancel_staged()?;
        Ok(Some(Restored { created: s.created }))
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
