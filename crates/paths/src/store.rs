//! Writing MyXterm's own files (F-SEC-1): `sessions.toml`, `tunnels.toml`, `settings.toml`, `workspaces.toml`,
//! `last-session.toml` and `credentials.toml` all go through here, so the rules are written once.
//!
//! [`write_atomic`] / [`save_checked`]:
//! 1. Take the writers' lock: an in-process mutex plus an exclusive OS lock on `.<name>.lock` beside the file
//!    (bounded wait, [`LOCK_WAIT`]). The lock file holds no data and is never deleted (deleting it would let two
//!    writers lock two different files). A file system without locks (some USB sticks) is written without one.
//! 2. Remove temp files a crashed writer left behind (only while holding the lock, so never a live writer's).
//! 3. [`save_checked`] only: read the file and compare it with the [`Fingerprint`] of what this process loaded or
//!    last wrote. A difference means another MyXterm (or the user, by hand) changed it: the caller is handed the
//!    current bytes to merge or to refuse with a message. Nothing is ever overwritten silently.
//! 4. Write a new temp file in the same folder: a unique name created exclusively (`O_CREAT|O_EXCL`: a planted file
//!    or link at that name is never written through), mode 0600 on Unix; `fsync` it.
//! 5. Keep the previous file as `<name>.bak` (hard link, so no second full write; a copy, synced, where the file
//!    system has no hard links).
//! 6. Rename the temp file over the file (Windows: retried for about two seconds while another program holds the
//!    file open), then `fsync` the folder on Unix. After a crash at any point the file is either the old or the new
//!    version, never empty or torn.
//!
//! Limits: the `.bak` is one generation deep (it protects against a torn write, not a bad change two saves ago);
//! right after a backup, until the rename, `<name>` and `<name>.bak` are one file (a hard link), harmless since
//! nothing edits them in place. On Windows there is no folder flush: "durable" means after NTFS commits its
//! journal. A store file that is a link keeps its lock, temp and backup files beside the link's target, whose folder
//! is the user's own choice and is not narrowed.
//!
//! The folder is created 0700 on Unix, and an existing one that others can read is narrowed to 0700 (only a real
//! folder: a link is never followed for the chmod, F-SEC-5). A file that is a link (a dotfiles repository) is written
//! at its target, so the link stays.

use std::hash::{Hash, Hasher};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// How long a save waits for another MyXterm that is saving the same file.
pub const LOCK_WAIT: Duration = Duration::from_secs(5);
/// Largest store file read back for the change check (a 10,000-session file is a few MB).
pub const MAX_READ: u64 = 64 * 1024 * 1024;
/// A temp file older than this is a crash leftover even where the file system has no locks.
const STALE_UNLOCKED: Duration = Duration::from_secs(600);

/// Serialises writers inside this process (an OS file lock may be per process on some systems).
static WRITERS: Mutex<()> = Mutex::new(());

/// What a store file looked like when this process last read or wrote it: missing, or its length and a hash of its
/// bytes. Compared before every save.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Fingerprint(Option<(u64, u64)>);

impl Fingerprint {
    /// The file does not exist.
    pub const MISSING: Fingerprint = Fingerprint(None);

    /// The fingerprint of `bytes` (`None` = no file).
    pub fn of(bytes: Option<&[u8]>) -> Fingerprint {
        Fingerprint(bytes.map(|b| {
            // `DefaultHasher::new()` is the same hasher every time within a process, which is all a comparison with
            // our own earlier read needs.
            let mut h = std::hash::DefaultHasher::new();
            b.hash(&mut h);
            (b.len() as u64, h.finish())
        }))
    }
}

/// What [`save_checked`] found on disk.
#[derive(Debug)]
pub enum OnDisk {
    /// The file is as this process last saw it.
    Unchanged,
    /// Someone else changed it since: its current bytes (`None` = it was deleted).
    Changed(Option<Vec<u8>>),
}

/// Reads `path` (at most [`MAX_READ`] bytes): `Ok(None)` when it does not exist.
pub fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::File::open(path) {
        Ok(f) => {
            let mut v = Vec::new();
            f.take(MAX_READ + 1).read_to_end(&mut v)?;
            if v.len() as u64 > MAX_READ {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    format!("{} is larger than {MAX_READ} bytes", path.display()),
                ));
            }
            Ok(Some(v))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// [`read`] for loading a store at start: a missing file with a `<name>.bak` beside it is an error, not an empty
/// store. That is what an interrupted save leaves on a file system whose rename is not atomic (FAT/exFAT sticks),
/// and starting empty would let the next saves replace the only good copy.
pub fn read_for_load(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let bytes = read(path)?;
    if bytes.is_none() {
        let bak = backup_path(path);
        if std::fs::symlink_metadata(&bak).is_ok() {
            return Err(io::Error::new(
                ErrorKind::NotFound,
                format!(
                    "{} is missing but its backup {} exists (an interrupted save?); nothing was changed. Rename the backup to {} to restore it, or delete it to start empty",
                    path.display(),
                    bak.display(),
                    path.file_name()
                        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                ),
            ));
        }
    }
    Ok(bytes)
}

/// `<name>.bak` beside `path`.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut n = path.file_name().unwrap_or_default().to_os_string();
    n.push(".bak");
    path.with_file_name(n)
}

/// Writes `bytes` to `path` atomically and durably (steps 1, 2, 4–6 above), keeping the previous file as
/// `<name>.bak` when `backup` is set. No change check: for files only this process writes (the last session).
pub fn write_atomic(path: &Path, bytes: &[u8], backup: bool) -> io::Result<()> {
    let path = resolve(path)?;
    let _lock = WriteLock::acquire(&path)?;
    write_locked(&path, bytes, backup, &mut |_| {})
}

/// How many stores this process has saved ([`save_checked`], and what [`count_save`] was called for): somebody who acts on
/// changes compares it with the number seen last.
pub fn saves() -> u64 {
    SAVES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Counts a settings file saved with [`write_atomic`].
pub fn count_save() {
    SAVES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

static SAVES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Saves `path` if it still matches `expected` (steps 1–6 above). `produce` gets [`OnDisk::Unchanged`] or the
/// changed bytes and returns what to write (its own state, a merge of both, or an error that refuses the save:
/// nothing is written then). Returns the fingerprint of what was written, for the next save.
pub fn save_checked<E: From<io::Error>>(
    path: &Path,
    expected: Fingerprint,
    backup: bool,
    produce: impl FnOnce(OnDisk) -> Result<Vec<u8>, E>,
) -> Result<Fingerprint, E> {
    let path = resolve(path)?;
    let _lock = WriteLock::acquire(&path)?;
    let current = read(&path)?;
    let disk = if Fingerprint::of(current.as_deref()) == expected {
        OnDisk::Unchanged
    } else {
        OnDisk::Changed(current)
    };
    let bytes = produce(disk)?;
    write_locked(&path, &bytes, backup, &mut |_| {})?;
    count_save();
    Ok(Fingerprint::of(Some(&bytes)))
}

/// Writes a file that belongs beside another one (the vault's backup): a link at `path` itself is replaced, never written
/// through, and the folder's rights stay as they are. `produce` gets what is there under the writers' lock (`None`: nothing,
/// or a link) and returns what to write, or an error that leaves everything as it is. No `<name>.bak`.
pub fn save_beside<E: From<io::Error>>(
    path: &Path,
    produce: impl FnOnce(Option<Vec<u8>>) -> Result<Vec<u8>, E>,
) -> Result<(), E> {
    let _lock = WriteLock::acquire(path)?;
    let link = std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    let bytes = produce(if link { None } else { read(path)? })?;
    write_locked(path, &bytes, false, &mut |_| {})?;
    Ok(())
}

/// Creates `dir` (and missing parents) 0700 on Unix; an existing real folder that group or others can read is
/// narrowed to 0700. A link is used as it is (never chmod'ed through). Errors narrowing are ignored (a folder owned
/// by someone else, or a file system without modes): the write itself reports what matters.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if m.permissions().mode() & 0o077 != 0 {
                    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
                }
            }
            Ok(())
        }
        Ok(m) if m.file_type().is_symlink() => {
            if std::fs::metadata(dir)?.is_dir() {
                Ok(())
            } else {
                Err(io::Error::new(
                    ErrorKind::NotADirectory,
                    format!("{} is not a folder", dir.display()),
                ))
            }
        }
        Ok(_) => Err(io::Error::new(
            ErrorKind::NotADirectory,
            format!("{} is not a folder", dir.display()),
        )),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                b.mode(0o700);
            }
            b.create(dir)
        }
        Err(e) => Err(e),
    }
}

/// The file a write goes to: `path`, or its target when `path` is a link (the link stays).
fn resolve(path: &Path) -> io::Result<PathBuf> {
    let dir = parent(path);
    ensure_private_dir(dir)?;
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(path),
        Ok(m) if m.is_dir() => Err(io::Error::new(
            ErrorKind::IsADirectory,
            format!("{} is a folder", path.display()),
        )),
        _ => Ok(path.to_path_buf()),
    }
}

fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    }
}

fn file_name(path: &Path) -> io::Result<String> {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "a store path needs a file name"))
}

/// Prefix of the temp files of `name` (`.sessions.toml.tmp-`), recognisable when a crash leaves one behind.
fn temp_prefix(name: &str) -> String {
    format!(".{name}.tmp-")
}

/// The steps of a write, for the crash tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
enum Step {
    /// The temp file is written and synced; nothing else changed.
    TempWritten,
    /// The backup is in place; the file itself is still the old one.
    BackupMade,
    /// The file has been replaced; the folder is not synced yet.
    Renamed,
}

fn write_locked(
    path: &Path,
    bytes: &[u8],
    backup: bool,
    at: &mut dyn FnMut(Step),
) -> io::Result<()> {
    let dir = parent(path);
    let name = file_name(path)?;
    let (tmp, mut f) = create_temp(dir, &name)?;
    let r = f.write_all(bytes).and_then(|()| f.sync_all());
    drop(f); // closed before the rename (Windows can't rename an open file)
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    at(Step::TempWritten);
    if backup && let Err(e) = make_backup(path, dir, &name) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    at(Step::BackupMade);
    if let Err(e) = rename_replacing(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    at(Step::Renamed);
    sync_dir(dir);
    Ok(())
}

/// A new, empty, private temp file in `dir` with a name no one else uses.
fn create_temp(dir: &Path, name: &str) -> io::Result<(PathBuf, std::fs::File)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    for _ in 0..100 {
        let tmp = dir.join(format!(
            "{}{}-{nanos:08x}-{}",
            temp_prefix(name),
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        match o.open(&tmp) {
            Ok(f) => return Ok((tmp, f)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "no free temporary file name",
    ))
}

/// `<name>.bak` = the current file (if there is one), made durable before the file is replaced.
fn make_backup(path: &Path, dir: &Path, name: &str) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    }
    let bak = backup_path(path);
    let (tmp, f) = create_temp(dir, name)?;
    drop(f);
    // A hard link shares the old file's data: no second full write. The temp name is ours, so remove and link.
    let linked = std::fs::remove_file(&tmp).and_then(|()| std::fs::hard_link(path, &tmp));
    let made = match linked {
        Ok(()) => Ok(()),
        // No hard links here (FAT/exFAT sticks): a synced copy.
        Err(_) => (|| {
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            let mut out = o.open(&tmp)?;
            let mut src = std::fs::File::open(path)?;
            io::copy(&mut src, &mut out)?;
            out.sync_all()
        })(),
    }
    .and_then(|()| rename_replacing(&tmp, &bak));
    // Also on success: when `<name>.bak` already is a link to the same file (a crash right after an earlier backup),
    // POSIX rename does nothing and leaves the temp name in place.
    let _ = std::fs::remove_file(&tmp);
    made?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // The link carries the old file's mode (0644 from before F-SEC-1); it is about to be the backup only.
        let _ = std::fs::set_permissions(&bak, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Removes temp files of `name` a crashed writer left. Called with the lock held, so none of them is live; where
/// there is no lock, only old ones go.
fn clean_stale(dir: &Path, name: &str, locked: bool) {
    let prefix = temp_prefix(name);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        if !e.file_name().to_string_lossy().starts_with(&prefix) {
            continue;
        }
        let Ok(m) = e.metadata() else { continue };
        if !m.is_file() {
            continue;
        }
        let old = m
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > STALE_UNLOCKED);
        if locked || old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(unix)]
fn sync_dir(dir: &Path) {
    // The rename has happened; a failed folder sync only means a crash right now might bring the previous file
    // back, never a torn one.
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) {}

/// Atomic rename over an existing file. On Windows a reader holding the target open without delete sharing makes
/// it fail with a sharing or access error: retried for about two seconds, then reported.
#[cfg(windows)]
fn rename_replacing(from: &Path, to: &Path) -> io::Result<()> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const LOCK_VIOLATION: i32 = 33;
    let mut delay = Duration::from_millis(5);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(ACCESS_DENIED | SHARING_VIOLATION | LOCK_VIOLATION)
                ) && Instant::now() < deadline =>
            {
                std::thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(100));
            }
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!(
                        "can't replace {} (another program may have it open): {e}",
                        to.display()
                    ),
                ));
            }
        }
    }
}

#[cfg(not(windows))]
fn rename_replacing(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

/// The writers' lock for one file, released on drop.
struct WriteLock {
    _file: Option<std::fs::File>,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl WriteLock {
    fn acquire(path: &Path) -> io::Result<WriteLock> {
        let guard = WRITERS.lock().unwrap_or_else(|p| p.into_inner());
        let dir = parent(path);
        let name = file_name(path)?;
        let lock_path = dir.join(format!(".{name}.lock"));
        if std::fs::symlink_metadata(&lock_path).is_ok_and(|m| !m.is_file()) {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!("{} is not a regular file", lock_path.display()),
            ));
        }
        let mut o = std::fs::OpenOptions::new();
        o.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let file = o.open(&lock_path)?;
        let deadline = Instant::now() + LOCK_WAIT;
        let mut delay = Duration::from_millis(5);
        let file = loop {
            match file.try_lock() {
                Ok(()) => break Some(file),
                Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(delay);
                    delay = (delay * 2).min(Duration::from_millis(100));
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        ErrorKind::WouldBlock,
                        format!(
                            "another MyXterm is still saving {name}; nothing was changed (try again)"
                        ),
                    ));
                }
                // No locks on this file system: the change check still guards against a silent overwrite.
                Err(std::fs::TryLockError::Error(e)) if no_locks(&e) => {
                    break None;
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            }
        };
        clean_stale(dir, &name, file.is_some());
        Ok(WriteLock {
            _file: file,
            _guard: guard,
        })
    }
}

/// The file system has no locks (exFAT sticks: `Unsupported`; NFS without a lock daemon: `ENOLCK`).
fn no_locks(e: &io::Error) -> bool {
    #[cfg(target_os = "linux")]
    const ENOLCK: i32 = 37;
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
    const ENOLCK: i32 = 77;
    #[cfg(not(any(
        target_os = "linux",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd"
    )))]
    const ENOLCK: i32 = -1;
    e.kind() == ErrorKind::Unsupported || e.raw_os_error() == Some(ENOLCK)
}

/// Three-way merge of a list keyed by id (`base` = what this process last loaded or wrote, `ours` = its state now,
/// `theirs` = the file now). Changes on one side only are taken; the same change on both sides is taken once. An
/// item changed differently on both sides, or changed on one side and deleted on the other, is a conflict: its key
/// is returned and nothing is merged. Order: ours when theirs kept base's order, else theirs with our new items at
/// the end.
pub fn merge_keyed<T: Clone + PartialEq>(
    base: &[T],
    ours: &[T],
    theirs: &[T],
    key: impl Fn(&T) -> &str,
) -> Result<Vec<T>, Vec<String>> {
    use std::collections::HashMap;
    let map = |v: &[T]| -> HashMap<String, usize> {
        v.iter()
            .enumerate()
            .map(|(i, t)| (key(t).to_string(), i))
            .collect()
    };
    // An id twice in one list (a hand-edited file) can't be merged by id: refused, never collapsed into one.
    let mut dups: Vec<String> = Vec::new();
    for v in [base, ours, theirs] {
        let mut seen = std::collections::HashSet::new();
        for x in v {
            if !seen.insert(key(x)) && !dups.iter().any(|d| d == key(x)) {
                dups.push(key(x).to_string());
            }
        }
    }
    if !dups.is_empty() {
        return Err(dups);
    }
    let (b, o, t) = (map(base), map(ours), map(theirs));
    let mut conflicts = Vec::new();
    // The merged value of one key (`None` = deleted).
    let mut decide = |k: &str| -> Option<T> {
        let bv = b.get(k).map(|&i| &base[i]);
        let ov = o.get(k).map(|&i| &ours[i]);
        let tv = t.get(k).map(|&i| &theirs[i]);
        if ov == tv {
            ov.cloned()
        } else if ov == bv {
            tv.cloned()
        } else if tv == bv {
            ov.cloned()
        } else {
            conflicts.push(k.to_string());
            None
        }
    };
    let same_order =
        base.len() == theirs.len() && base.iter().zip(theirs).all(|(x, y)| key(x) == key(y));
    let mut out = Vec::with_capacity(ours.len().max(theirs.len()));
    if same_order {
        // Theirs added and removed nothing and kept the order: ours decides the order.
        for x in ours {
            out.extend(decide(key(x)));
        }
        for x in theirs.iter().filter(|x| !o.contains_key(key(x))) {
            out.extend(decide(key(x)));
        }
    } else {
        for x in theirs {
            out.extend(decide(key(x)));
        }
        for x in ours.iter().filter(|x| !t.contains_key(key(x))) {
            out.extend(decide(key(x)));
        }
    }
    if conflicts.is_empty() {
        Ok(out)
    } else {
        Err(conflicts)
    }
}

/// Three-way merge of a set: theirs, plus what we added, minus what we removed.
pub fn merge_set<T: Clone + Ord>(base: &[T], ours: &[T], theirs: &[T]) -> Vec<T> {
    let mut out: Vec<T> = theirs
        .iter()
        .filter(|x| !(base.contains(x) && !ours.contains(x)))
        .cloned()
        .collect();
    out.extend(
        ours.iter()
            .filter(|x| !base.contains(x) && !theirs.contains(x))
            .cloned(),
    );
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temps(dir: &Path, name: &str) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(&temp_prefix(name)))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn writes_replace_the_file_and_keep_a_backup() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        write_atomic(&p, b"one", true).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"one");
        assert!(!d.path().join("s.toml.bak").exists());
        write_atomic(&p, b"two", true).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert_eq!(std::fs::read(d.path().join("s.toml.bak")).unwrap(), b"one");
        write_atomic(&p, b"three", false).unwrap();
        assert_eq!(std::fs::read(d.path().join("s.toml.bak")).unwrap(), b"one");
        assert!(temps(d.path(), "s.toml").is_empty());
    }

    /// A crash (here: a panic, which skips every clean-up) at each step leaves the old or the new file whole; the
    /// next save removes the temp file the crash left behind.
    #[test]
    fn a_crash_at_any_step_leaves_a_whole_file_and_the_next_save_cleans_up() {
        for step in [Step::TempWritten, Step::BackupMade, Step::Renamed] {
            let d = tempfile::tempdir().unwrap();
            let p = d.path().join("s.toml");
            write_atomic(&p, b"old", true).unwrap();
            let r = std::panic::catch_unwind(|| {
                let _l = WriteLock::acquire(&p).unwrap();
                write_locked(&p, b"new", true, &mut |s| {
                    if s == step {
                        panic!("crash at {s:?}");
                    }
                })
            });
            assert!(r.is_err(), "{step:?}");
            let now = std::fs::read(&p).unwrap();
            match step {
                Step::Renamed => assert_eq!(now, b"new", "{step:?}"),
                _ => {
                    assert_eq!(now, b"old", "{step:?}");
                    assert_eq!(temps(d.path(), "s.toml").len(), 1, "{step:?}");
                }
            }
            write_atomic(&p, b"next", true).unwrap();
            assert_eq!(std::fs::read(&p).unwrap(), b"next");
            assert!(
                temps(d.path(), "s.toml").is_empty(),
                "{step:?} {:?}",
                temps(d.path(), "s.toml")
            );
        }
    }

    #[test]
    fn a_failed_write_leaves_the_file_and_no_temp() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        write_atomic(&p, b"old", true).unwrap();
        // The target is a folder now: the rename fails, the temp file goes.
        let q = d.path().join("dir.toml");
        std::fs::create_dir(&q).unwrap();
        assert!(write_atomic(&q, b"x", false).is_err());
        assert!(temps(d.path(), "dir.toml").is_empty());
        assert_eq!(std::fs::read(&p).unwrap(), b"old");
    }

    #[cfg(unix)]
    #[test]
    fn files_are_0600_and_new_folders_0700_and_open_folders_are_narrowed() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("a/b");
        let p = dir.join("s.toml");
        write_atomic(&p, b"x", true).unwrap();
        write_atomic(&p, b"y", true).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&p), 0o600);
        assert_eq!(mode(&dir.join("s.toml.bak")), 0o600);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&d.path().join("a")), 0o700);
        // A folder from an older build (0755) and a file (0644) are narrowed on the next save.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic(&p, b"z", true).unwrap();
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&p), 0o600);
    }

    /// F-SEC-5 pattern: a link to someone's folder is used, never chmod'ed through.
    #[cfg(unix)]
    #[test]
    fn a_linked_folder_is_not_chmodded() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("shared");
        std::fs::create_dir(&real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();
        let link = d.path().join("config");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_atomic(&link.join("s.toml"), b"x", false).unwrap();
        assert_eq!(
            std::fs::metadata(&real).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }

    /// A link planted at the old fixed temp name (`s.toml.tmp`) is never written through: temp files have fresh
    /// names and are created exclusively.
    #[cfg(unix)]
    #[test]
    fn a_planted_link_is_never_written_through() {
        let d = tempfile::tempdir().unwrap();
        let victim = d.path().join("victim");
        std::fs::write(&victim, b"keep").unwrap();
        std::os::unix::fs::symlink(&victim, d.path().join("s.toml.tmp")).unwrap();
        let p = d.path().join("s.toml");
        write_atomic(&p, b"x", true).unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
        assert_eq!(std::fs::read(&p).unwrap(), b"x");
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_file_is_written_at_its_target_and_stays_a_link() {
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join("dotfiles-s.toml");
        std::fs::write(&target, b"old").unwrap();
        let p = d.path().join("s.toml");
        std::os::unix::fs::symlink(&target, &p).unwrap();
        write_atomic(&p, b"new", false).unwrap();
        assert!(
            std::fs::symlink_metadata(&p)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
    }

    #[test]
    fn a_checked_save_sees_a_change_by_someone_else() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        let fp = save_checked::<io::Error>(&p, Fingerprint::MISSING, true, |disk| {
            assert!(matches!(disk, OnDisk::Unchanged));
            Ok(b"mine".to_vec())
        })
        .unwrap();
        let fp = save_checked::<io::Error>(&p, fp, true, |disk| {
            assert!(matches!(disk, OnDisk::Unchanged));
            Ok(b"mine 2".to_vec())
        })
        .unwrap();
        // Another instance (same length on purpose: the hash decides).
        std::fs::write(&p, b"them 2").unwrap();
        let r = save_checked::<io::Error>(&p, fp, true, |disk| match disk {
            OnDisk::Changed(Some(b)) => {
                assert_eq!(b, b"them 2");
                Err(io::Error::other("refused"))
            }
            other => panic!("{other:?}"),
        });
        assert!(r.is_err());
        assert_eq!(
            std::fs::read(&p).unwrap(),
            b"them 2",
            "a refusal writes nothing"
        );
        std::fs::remove_file(&p).unwrap();
        let r = save_checked::<io::Error>(&p, fp, true, |disk| {
            assert!(matches!(disk, OnDisk::Changed(None)));
            Ok(b"again".to_vec())
        });
        assert!(r.is_ok());
    }

    #[test]
    fn two_writers_in_parallel_never_tear_the_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        let a = vec![b'a'; 200_000];
        let b = vec![b'b'; 100_000];
        std::thread::scope(|s| {
            for bytes in [&a, &b] {
                let p = &p;
                s.spawn(move || {
                    for _ in 0..20 {
                        write_atomic(p, bytes, true).unwrap();
                    }
                });
            }
            for _ in 0..200 {
                if let Ok(now) = std::fs::read(&p) {
                    assert!(now == a || now == b, "torn: {} bytes", now.len());
                }
            }
        });
        assert!(temps(d.path(), "s.toml").is_empty());
    }

    #[test]
    fn keyed_merge_takes_each_side_and_reports_real_conflicts() {
        #[derive(Clone, PartialEq, Debug)]
        struct E(&'static str, u32);
        fn k(e: &E) -> &str {
            e.0
        }
        let base = [E("a", 1), E("b", 1), E("c", 1)];
        // We change a and add d; they change b and delete c.
        let ours = [E("a", 2), E("b", 1), E("c", 1), E("d", 1)];
        let theirs = [E("a", 1), E("b", 2), E("e", 1)];
        let m = merge_keyed(&base, &ours, &theirs, k).unwrap();
        assert_eq!(m, vec![E("a", 2), E("b", 2), E("e", 1), E("d", 1)]);
        // Both change a differently: conflict.
        let theirs = [E("a", 3), E("b", 1), E("c", 1)];
        assert_eq!(
            merge_keyed(&base, &ours, &theirs, k).unwrap_err(),
            vec!["a".to_string()]
        );
        // We delete b, they change it: conflict (never a silent delete of their edit).
        let ours = [E("a", 1), E("c", 1)];
        let theirs = [E("a", 1), E("b", 5), E("c", 1)];
        assert_eq!(
            merge_keyed(&base, &ours, &theirs, k).unwrap_err(),
            vec!["b".to_string()]
        );
        // We reorder, they change a value only: our order, their value.
        let ours = [E("c", 1), E("a", 1), E("b", 1)];
        let theirs = [E("a", 1), E("b", 9), E("c", 1)];
        assert_eq!(
            merge_keyed(&base, &ours, &theirs, k).unwrap(),
            vec![E("c", 1), E("a", 1), E("b", 9)]
        );
    }

    #[test]
    fn duplicate_ids_are_refused_not_collapsed() {
        fn k(e: &(String, u32)) -> &str {
            &e.0
        }
        let base = [("a".to_string(), 1), ("a".to_string(), 2)];
        assert_eq!(
            merge_keyed(&base, &base, &[("a".to_string(), 1)], k).unwrap_err(),
            vec!["a".to_string()]
        );
    }

    #[test]
    fn a_missing_file_beside_its_backup_is_an_error_at_load() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("s.toml");
        assert_eq!(read_for_load(&p).unwrap(), None, "first run: empty");
        write_atomic(&p, b"one", true).unwrap();
        write_atomic(&p, b"two", true).unwrap();
        std::fs::remove_file(&p).unwrap();
        let e = read_for_load(&p).unwrap_err();
        assert!(e.to_string().contains("s.toml.bak"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_beside_another_replaces_a_planted_link_and_keeps_the_folders_rights() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        std::fs::set_permissions(d.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let (p, victim) = (d.path().join("v.bak"), d.path().join("victim"));
        std::fs::write(&victim, b"mine").unwrap();
        std::os::unix::fs::symlink(&victim, &p).unwrap();
        save_beside::<io::Error>(&p, |there| {
            assert_eq!(there, None);
            Ok(b"new".to_vec())
        })
        .unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"mine");
        assert!(std::fs::symlink_metadata(&p).unwrap().is_file());
        let r = save_beside::<io::Error>(&p, |there| {
            assert_eq!(there.as_deref(), Some(&b"new"[..]));
            Err(ErrorKind::Other.into())
        });
        assert!(r.is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
        let mode = std::fs::metadata(d.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    #[test]
    fn set_merge_adds_and_removes_from_both_sides() {
        let m = merge_set(&[1, 2, 3], &[1, 3, 4], &[1, 2, 5]);
        assert_eq!(m, vec![1, 4, 5]);
    }
}
