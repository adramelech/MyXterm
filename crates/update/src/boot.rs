//! Applying a staged update at quit, and what happens at the next starts (UPDATE_SYSTEM.md "Apply", DES-002 §5.5):
//!
//! - **apply** (by the old version, at quit): snapshot the session store, run the journaled [`swap`], keep the
//!   replaced copy for 14 days, record a pending first start.
//! - **on_start** (by whatever version starts next, before it reads the session store): finish or undo an
//!   interrupted swap; count **failed** starts of the new version: a start that neither reached "started" (first
//!   frame + 10 s alive, [`mark_started`]) nor ended with a clean quit ([`Running::clean_exit`]). Only the instance
//!   holding the instance lock counts, so instances started together don't look like crashes. After **two failed
//!   starts** the next returns [`Start::Rollback`]: the previous version and the pre-update snapshot come back (the
//!   files they replace are kept for 14 days), and the version is shown as "failed to start here".
//! - **revert**: the user can go back to the previous version for 14 days (same mechanism, at quit).
//!
//! Going back never moves the kept copy: it is copied next to the install path and swapped in by the journaled
//! swap, so a failed or interrupted attempt leaves `previous/<version>` complete for the next try.
//!
//! Files under the updates folder (`<data dir>/updates`): `swap.json` (journal), `pending.json`, `installed.json`,
//! `notice.json`, `previous/<version>/…`, `snapshot/<version>/…`, `staging/<version>/…`.

use crate::Secs;
use crate::schedule::DAY;
use crate::swap::{self, Item, Phase, Plan, Recovery, SwapError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How long the previous version is kept for "Revert".
pub const KEEP: Secs = 14 * DAY;
/// Starts of a new version before it is rolled back (the third start rolls back after two failed ones).
pub const FAILED_STARTS: u32 = 2;
/// Seconds after the first frame that count as "started".
pub const ALIVE_SECS: u64 = 10;

/// Paths under the updates folder.
#[derive(Debug, Clone)]
pub struct Layout {
    pub dir: PathBuf,
}

impl Layout {
    pub fn new(dir: impl Into<PathBuf>) -> Layout {
        Layout { dir: dir.into() }
    }
    pub fn state(&self) -> PathBuf {
        self.dir.join("state.json")
    }
    pub fn keys(&self) -> PathBuf {
        self.dir.join("keys.json")
    }
    /// See [`crate::xserver`].
    pub fn x_server_stop(&self) -> PathBuf {
        self.dir.join("x-server-stop")
    }
    pub fn lock(&self) -> PathBuf {
        self.dir.join("instance.lock")
    }
    pub fn journal(&self) -> PathBuf {
        self.dir.join("swap.json")
    }
    pub fn pending(&self) -> PathBuf {
        self.dir.join("pending.json")
    }
    pub fn installed(&self) -> PathBuf {
        self.dir.join("installed.json")
    }
    pub fn notice(&self) -> PathBuf {
        self.dir.join("notice.json")
    }
    pub fn staging(&self, version: &str) -> PathBuf {
        self.dir.join("staging").join(safe(version))
    }
    pub fn previous(&self, version: &str) -> PathBuf {
        self.dir.join("previous").join(safe(version))
    }
    pub fn snapshot(&self, version: &str) -> PathBuf {
        self.dir.join("snapshot").join(safe(version))
    }
}

/// A version as a file name (SemVer is already safe; anything else is replaced).
fn safe(v: &str) -> String {
    v.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// A new version waiting to prove it starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub from: String,
    pub to: String,
    /// Starts that ended without reaching "started" and without a clean quit.
    #[serde(alias = "attempts")]
    pub failures: u32,
    pub at: Secs,
    /// Counted starts so far.
    #[serde(default)]
    pub starts: u32,
    /// The last counted start is still running, or died: set at start, cleared at a clean quit.
    #[serde(default)]
    pub running: bool,
}

/// The last applied update, for revert and rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub from: String,
    pub to: String,
    pub at: Secs,
    /// (installed path, kept previous copy, the path existed before the update)
    pub items: Vec<(PathBuf, PathBuf, bool)>,
    /// Programs of the old version that the new package doesn't have: (installed path, where it is kept).
    #[serde(default)]
    pub gone: Vec<(PathBuf, PathBuf)>,
    pub snapshot: PathBuf,
}

/// Programs that a package may or may not have. MyXterm offers what the file beside it can do, so one of an older version
/// must not stay behind when the new package has none.
const SOMETIMES: [&str; 2] = ["myxterm-screen-engine", "myxterm-screen-engine.exe"];

/// Which of [`SOMETIMES`] lie beside the program that `items` replace, without a new copy. Nothing else in the folder is
/// touched: it may be the user's.
fn left_behind(items: &[Item]) -> Vec<PathBuf> {
    let program = |it: &&Item| {
        let name = it.install.file_name().and_then(|n| n.to_str());
        name.is_some_and(|n| {
            n.eq_ignore_ascii_case("myxterm") || n.eq_ignore_ascii_case("myxterm.exe")
        })
    };
    let Some(folder) = items
        .iter()
        .find(program)
        .and_then(|it| it.install.parent())
    else {
        return Vec::new();
    };
    (SOMETIMES.iter().map(|n| folder.join(n)))
        .filter(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file()))
        .filter(|p| !items.iter().any(|it| it.install == *p))
        .collect()
}

/// A line for the restore bar at the next start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Notice {
    Updated {
        from: String,
        to: String,
    },
    RolledBack {
        from: String,
        to: String,
        /// Where the session files the restore replaced are kept (14 days).
        #[serde(default)]
        kept: Option<PathBuf>,
    },
    Reverted {
        from: String,
        to: String,
        #[serde(default)]
        kept: Option<PathBuf>,
    },
    SwapFailed {
        reason: String,
    },
}

fn kept_line(kept: &Option<PathBuf>) -> String {
    match kept {
        Some(p) => format!(
            " The session files it replaced are kept for 14 days in {}.",
            p.display()
        ),
        None => String::new(),
    }
}

impl Notice {
    pub fn text(&self) -> String {
        match self {
            Notice::Updated { to, from } => format!("Updated to {to} (from {from})."),
            Notice::RolledBack { from, to, kept } => format!(
                "{to} failed to start twice. You are back on {from} and your sessions were restored from the snapshot taken before the update.{} Updates → {to} offers Try again.",
                kept_line(kept)
            ),
            Notice::Reverted { from, to, kept } => format!(
                "Reverted to {from}. Session changes made since the update to {to} were replaced by the pre-update snapshot.{}",
                kept_line(kept)
            ),
            Notice::SwapFailed { reason } => {
                format!("The update could not be installed: {reason}.")
            }
        }
    }

    /// Rollback and failure lines stay until dismissed and are announced assertively.
    pub fn is_warning(&self) -> bool {
        !matches!(self, Notice::Updated { .. })
    }
}

fn read<T: for<'de> Deserialize<'de>>(p: &Path) -> Option<T> {
    let b = std::fs::read(p).ok()?;
    (b.len() <= 1024 * 1024)
        .then(|| serde_json::from_slice(&b).ok())
        .flatten()
}

fn write<T: Serialize>(p: &Path, v: &T) -> Result<(), SwapError> {
    let b = serde_json::to_vec_pretty(v).map_err(|e| SwapError::Io(e.to_string()))?;
    swap::write_atomic(p, &b).map_err(|e| SwapError::Io(e.to_string()))
}

pub fn read_installed(l: &Layout) -> Option<Installed> {
    read(&l.installed())
}

pub fn read_pending(l: &Layout) -> Option<Pending> {
    read(&l.pending())
}

/// Takes (and clears) the notice for this start.
pub fn take_notice(l: &Layout) -> Option<Notice> {
    let n = read(&l.notice());
    let _ = std::fs::remove_file(l.notice());
    n
}

pub fn set_notice(l: &Layout, n: &Notice) {
    let _ = write(&l.notice(), n);
}

/// The sibling folder next to an installed path where new and old copies wait (same volume: renames are atomic).
pub fn sibling_area(install: &Path, id: &str) -> PathBuf {
    let parent = install.parent().unwrap_or(Path::new("."));
    parent.join(format!(".myxterm-update-{}", safe(id)))
}

/// Builds a swap plan for `(install path, staged new copy)` pairs: each new copy is moved next to its install
/// path first, so the swap itself is renames only. Install paths in one folder share its work folder, which is
/// emptied once, before the first of them (BUG-288).
pub fn prepare(id: &str, pairs: &[(PathBuf, PathBuf)]) -> Result<Plan, SwapError> {
    let mut items = Vec::new();
    let mut emptied: Vec<PathBuf> = Vec::new();
    for (install, staged) in pairs {
        let name = install
            .file_name()
            .ok_or_else(|| SwapError::NotReady("install path has no name".into()))?;
        let area = sibling_area(install, id);
        let new = area.join("new").join(name);
        let backup = area.join("old").join(name);
        // Compared as the system resolves them: one folder can be spelled in two ways.
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        if !emptied.contains(&real(&area)) {
            swap::fresh_area(&area, staged).map_err(|e| SwapError::NotReady(e.to_string()))?;
            std::fs::create_dir_all(area.join("old"))
                .map_err(|e| SwapError::NotReady(e.to_string()))?;
            emptied.push(real(&area));
        }
        swap::move_path(staged, &new).map_err(|e| SwapError::NotReady(e.to_string()))?;
        items.push(Item {
            had_old: std::fs::symlink_metadata(install).is_ok(),
            install: install.clone(),
            new,
            backup,
            new_id: None,
        });
    }
    Ok(Plan {
        id: id.to_string(),
        items,
        phase: Phase::Ready,
    })
}

/// Copies the session-store files into `dest` (missing files are skipped).
pub fn snapshot(data_dir: &Path, files: &[&str], dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for f in files {
        let src = data_dir.join(f);
        if src.is_file() {
            std::fs::copy(&src, dest.join(f))?;
        }
    }
    Ok(())
}

/// Puts snapshot files back (atomically each), removing files the snapshot didn't have.
pub fn restore(snapshot: &Path, data_dir: &Path, files: &[&str]) -> std::io::Result<()> {
    for f in files {
        let src = snapshot.join(f);
        let dst = data_dir.join(f);
        if src.is_file() {
            swap::write_atomic(&dst, &std::fs::read(&src)?)?;
        } else {
            let _ = std::fs::remove_file(&dst);
        }
    }
    Ok(())
}

/// The session-store files a snapshot covers.
pub const DATA_FILES: [&str; 2] = ["sessions.toml", "settings.toml"];

/// Applies a prepared plan (at quit, by the old version). `kill` is a test failpoint.
pub fn apply(
    l: &Layout,
    data_dir: &Path,
    from: &str,
    to: &str,
    mut plan: Plan,
    now: Secs,
    kill: &mut dyn FnMut(swap::Step) -> bool,
) -> Result<(), SwapError> {
    // Snapshot before the new version can open the session store.
    let snap = l.snapshot(to);
    let _ = swap::remove_tree(&snap);
    snapshot(data_dir, &DATA_FILES, &snap).map_err(|e| SwapError::NotReady(e.to_string()))?;
    // The records go first: a kill after the commit still leaves the new version on probation and revertible.
    let items = plan
        .items
        .iter()
        .map(|it| {
            let kept = l
                .previous(from)
                .join(it.install.file_name().unwrap_or_default());
            (it.install.clone(), kept, it.had_old)
        })
        .collect();
    let gone = (left_behind(&plan.items).into_iter())
        .map(|p| {
            let kept = l.previous(from).join(p.file_name().unwrap_or_default());
            (p, kept)
        })
        .collect();
    write(
        &l.installed(),
        &Installed {
            from: from.into(),
            to: to.into(),
            at: now,
            items,
            gone,
            snapshot: snap,
        },
    )?;
    write(
        &l.pending(),
        &Pending {
            from: from.into(),
            to: to.into(),
            failures: 0,
            at: now,
            starts: 0,
            running: false,
        },
    )?;
    let journal = l.journal();
    if let Err(e) = swap::execute(&journal, &mut plan, kill) {
        if !matches!(e, SwapError::Killed) {
            let _ = std::fs::remove_file(l.pending());
            let _ = std::fs::remove_file(l.installed());
            set_notice(
                l,
                &Notice::SwapFailed {
                    reason: e.to_string(),
                },
            );
        }
        return Err(e);
    }
    settle(l, &plan.id);
    let _ = std::fs::remove_file(&journal);
    Ok(())
}

/// After a committed swap: the replaced copies move to `previous/<version>` (off the install volume if needed) and
/// the sibling folders go. Also run at start, in case the app was killed right after the commit.
fn settle(l: &Layout, id: &str) {
    let Some(rec) = read_installed(l) else {
        return;
    };
    for (install, kept, had) in &rec.items {
        let backup = sibling_area(install, id)
            .join("old")
            .join(install.file_name().unwrap_or_default());
        if *had
            && std::fs::symlink_metadata(kept).is_err()
            && std::fs::symlink_metadata(&backup).is_ok()
        {
            let _ = swap::move_path(&backup, kept);
        }
    }
    // A journal that stayed is read again at a later start. So only the update of this record takes a program away, not the
    // way back from it, and only while its old copies are kept: after that the file may be a newer package's.
    for (install, kept) in rec.gone.iter().filter(|_| rec.to == id) {
        if kept.parent().is_some_and(Path::is_dir) && std::fs::symlink_metadata(kept).is_err() {
            let _ = swap::move_path(install, kept);
        }
    }
    for (install, ..) in &rec.items {
        let _ = swap::remove_tree(&sibling_area(install, id));
    }
}

/// What this start should do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    Normal,
    /// The first start of a new version ("Updated to 1.3.0").
    FirstAfterUpdate {
        from: String,
        to: String,
    },
    /// A later start of a new version that hasn't proven itself yet.
    Probation {
        attempt: u32,
    },
    /// Two failed starts: roll back now.
    Rollback(Installed),
    /// This process is the version whose interrupted swap was just undone: the files in place are the other
    /// version's, so start that one instead and end before the session store is opened.
    Restart,
}

/// This process's claim on the updates folder (an OS file lock, released when the process ends, crash included).
/// Only the holder counts starts; call [`Running::clean_exit`] at a normal quit.
#[derive(Debug)]
pub struct Running {
    _lock: std::fs::File,
    layout: Layout,
    version: String,
}

impl Running {
    /// A normal quit: this start is not a failed one, even if it ended before "started".
    pub fn clean_exit(self) {
        if let Some(mut p) = read_pending(&self.layout)
            && p.to == self.version
            && p.running
        {
            p.running = false;
            let _ = write(&self.layout.pending(), &p);
        }
    }
}

fn lock_instance(l: &Layout) -> Option<std::fs::File> {
    std::fs::create_dir_all(&l.dir).ok()?;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(l.lock())
        .ok()?;
    f.try_lock().ok()?;
    Some(f)
}

/// Run first thing at start, before the session store is read. Keep the returned [`Running`] for the life of the
/// process (dropping it without [`Running::clean_exit`] is what a crash looks like).
pub fn on_start(l: &Layout, my_version: &str) -> (Start, Option<Running>) {
    let id = swap::read_journal(&l.journal())
        .ok()
        .flatten()
        .map(|p| p.id)
        .unwrap_or_default();
    let going_back = id.starts_with("back-");
    let undone_is_me = id.strip_prefix("back-").unwrap_or(&id) == my_version;
    match swap::recover(&l.journal()) {
        Ok(Recovery::RolledBack) if going_back => {
            // An interrupted return to the previous version: the new version stays, so do its records (and the
            // kept copy, which going back never moves).
            set_notice(
                l,
                &Notice::SwapFailed {
                    reason:
                        "returning to the previous version was interrupted; nothing was changed"
                            .into(),
                },
            );
            let _ = std::fs::remove_file(l.journal());
            if undone_is_me {
                return (Start::Restart, None);
            }
        }
        Ok(Recovery::RolledBack) => {
            set_notice(
                l,
                &Notice::SwapFailed {
                    reason: "it was interrupted; the previous version was kept".into(),
                },
            );
            let _ = std::fs::remove_file(l.journal());
            let _ = std::fs::remove_file(l.pending());
            let _ = std::fs::remove_file(l.installed());
            if undone_is_me {
                return (Start::Restart, None);
            }
        }
        Ok(Recovery::Nothing) => {
            if let Ok(Some(plan)) = swap::read_journal(&l.journal())
                && plan.phase == Phase::Committed
            {
                settle(l, &plan.id);
                let _ = std::fs::remove_file(l.journal());
            }
        }
        // Tried again at every start until it works; said, because program files of two versions may be mixed.
        Err(e) => set_notice(
            l,
            &Notice::SwapFailed {
                reason: format!(
                    "it was interrupted and could not be undone yet ({e}); close every MyXterm window and start it again"
                ),
            },
        ),
    }
    let Some(mut p) = read_pending(l) else {
        return (Start::Normal, None);
    };
    if p.to != my_version {
        // Not the new version (an old copy started, or a revert happened): nothing to track.
        let _ = std::fs::remove_file(l.pending());
        return (Start::Normal, None);
    }
    let Some(lock) = lock_instance(l) else {
        // Another instance is running (or the lock can't be taken): this start doesn't count either way.
        return (
            Start::Probation {
                attempt: p.starts.max(1),
            },
            None,
        );
    };
    if p.running {
        // The previous counted start neither reached "started" nor quit cleanly, and its lock is gone: it died.
        p.failures += 1;
    }
    p.running = true;
    p.starts += 1;
    if write(&l.pending(), &p).is_err() {
        return (Start::Normal, None);
    }
    let running = Running {
        _lock: lock,
        layout: l.clone(),
        version: my_version.to_string(),
    };
    if p.failures >= FAILED_STARTS {
        if let Some(rec) = read_installed(l).filter(|r| r.to == p.to) {
            return (Start::Rollback(rec), Some(running));
        }
        let _ = std::fs::remove_file(l.pending());
        return (Start::Normal, None);
    }
    let start = if p.starts == 1 {
        Start::FirstAfterUpdate {
            from: p.from,
            to: p.to,
        }
    } else {
        Start::Probation { attempt: p.starts }
    };
    (start, Some(running))
}

/// First frame + 10 s alive: this version works.
pub fn mark_started(l: &Layout) {
    let _ = std::fs::remove_file(l.pending());
}

/// Why the previous version comes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Back {
    /// Two failed starts.
    Rollback,
    /// The user chose "Revert to …".
    Revert,
}

/// Whether "Revert to <from>" is offered: within 14 days and the kept copy is still there.
pub fn can_revert(rec: &Installed, now: Secs) -> bool {
    now >= rec.at
        && now - rec.at <= KEEP
        && rec
            .items
            .iter()
            .all(|(_, kept, had)| !*had || std::fs::symlink_metadata(kept).is_ok())
}

/// Where the session files a rollback or revert replaces are kept.
pub fn replaced_dir(l: &Layout, to: &str) -> PathBuf {
    l.dir
        .join("snapshot")
        .join(format!("{}-replaced", safe(to)))
}

/// Puts the previous version and the pre-update snapshot back.
pub fn go_back(
    l: &Layout,
    data_dir: &Path,
    rec: &Installed,
    why: Back,
    now: Secs,
) -> Result<(), SwapError> {
    go_back_with(l, data_dir, rec, why, now, &mut |_| false)
}

/// [`go_back`] with a test failpoint. Restartable: the kept copy in `previous/<version>` is copied, never moved,
/// and nothing is removed until the swap has committed, so a failure or a kill at any point leaves it complete.
pub fn go_back_with(
    l: &Layout,
    data_dir: &Path,
    rec: &Installed,
    why: Back,
    now: Secs,
    kill: &mut dyn FnMut(swap::Step) -> bool,
) -> Result<(), SwapError> {
    if why == Back::Revert && !can_revert(rec, now) {
        return Err(SwapError::NotReady(
            "the previous version is no longer kept (14 days)".into(),
        ));
    }
    let not_ready = |e: std::io::Error| SwapError::NotReady(e.to_string());
    let id = format!("back-{}", rec.from);
    let areas: Vec<PathBuf> = rec
        .items
        .iter()
        .map(|(install, ..)| sibling_area(install, &id))
        .collect();
    let clear_areas = || {
        for a in &areas {
            let _ = swap::remove_tree(a);
        }
    };
    let mut items = Vec::new();
    let mut added = Vec::new();
    let mut emptied: Vec<PathBuf> = Vec::new();
    // What the update took away comes back with the rest. One that is not kept was never taken away.
    let gone = (rec.gone.iter())
        .filter(|(_, kept)| std::fs::symlink_metadata(kept).is_ok())
        .map(|(install, kept)| (install.clone(), kept.clone(), true));
    let all: Vec<_> = rec.items.iter().cloned().chain(gone).collect();
    for (install, kept, had) in &all {
        let area = &sibling_area(install, &id);
        let name = install.file_name().unwrap_or_default();
        // Only copies made by an earlier attempt can be here. Once per folder, as in `prepare`.
        if !emptied.contains(area) {
            swap::fresh_area(area, &l.dir).map_err(not_ready)?;
            std::fs::create_dir_all(area.join("old")).map_err(not_ready)?;
            emptied.push(area.clone());
        }
        if *had {
            if std::fs::symlink_metadata(kept).is_err() {
                clear_areas();
                return Err(SwapError::NotReady(format!(
                    "the previous version is missing ({})",
                    kept.display()
                )));
            }
            let new = area.join("new").join(name);
            std::fs::create_dir_all(area.join("new")).map_err(not_ready)?;
            if let Err(e) = swap::copy_tree(kept, &new) {
                clear_areas();
                return Err(not_ready(e));
            }
            items.push(Item {
                install: install.clone(),
                new,
                backup: area.join("old").join(name),
                had_old: std::fs::symlink_metadata(install).is_ok(),
                new_id: None,
            });
        } else if std::fs::symlink_metadata(install).is_ok() {
            // A file the update added: removed once the swap has committed.
            added.push(install.clone());
        }
    }
    // Keep the session files the restore will replace (before anything changes).
    let replaced = replaced_dir(l, &rec.to);
    let _ = swap::remove_tree(&replaced);
    if let Err(e) = snapshot(data_dir, &DATA_FILES, &replaced) {
        clear_areas();
        return Err(not_ready(e));
    }
    let mut plan = Plan {
        id: id.clone(),
        items,
        phase: Phase::Ready,
    };
    if let Err(e) = swap::execute(&l.journal(), &mut plan, kill) {
        if !matches!(e, SwapError::Killed) {
            // The swap put everything back; the areas hold copies only.
            clear_areas();
            let _ = std::fs::remove_file(l.journal());
        }
        return Err(e);
    }
    // Committed: from here on the previous version is the installed one.
    restore(&rec.snapshot, data_dir, &DATA_FILES).map_err(|e| SwapError::Io(e.to_string()))?;
    for a in &added {
        let _ = swap::remove_tree(a);
    }
    clear_areas();
    let _ = swap::remove_tree(&l.previous(&rec.from));
    let _ = swap::remove_tree(&rec.snapshot);
    let _ = std::fs::remove_file(l.pending());
    let _ = std::fs::remove_file(l.installed());
    let _ = std::fs::remove_file(l.journal());
    let (from, to, kept) = (rec.from.clone(), rec.to.clone(), Some(replaced));
    set_notice(
        l,
        &match why {
            Back::Rollback => Notice::RolledBack { from, to, kept },
            Back::Revert => Notice::Reverted { from, to, kept },
        },
    );
    Ok(())
}

/// Removes the kept previous version and snapshot after 14 days, replaced session files after 14 days, and
/// stale staging folders.
pub fn prune(l: &Layout, now: Secs) {
    if let Some(rec) = read_installed(l)
        && now - rec.at > KEEP
        && read_pending(l).is_none()
    {
        let _ = swap::remove_tree(&l.previous(&rec.from));
        let _ = swap::remove_tree(&rec.snapshot);
        let _ = std::fs::remove_file(l.installed());
    }
    let keep = std::time::Duration::from_secs(KEEP as u64);
    if let Ok(entries) = std::fs::read_dir(l.dir.join("snapshot")) {
        for e in entries.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > keep);
            if e.file_name().to_string_lossy().ends_with("-replaced") && old {
                let _ = swap::remove_tree(&e.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::swap::tests::{fake_install, version_of};

    const T0: Secs = 1_800_000_000;

    /// One process start that then dies without a clean quit (the guard is dropped at once).
    fn start(l: &Layout, v: &str) -> Start {
        on_start(l, v).0
    }

    struct Env {
        _dir: tempfile::TempDir,
        layout: Layout,
        data: PathBuf,
        app: PathBuf,
        root: PathBuf,
    }

    fn env() -> Env {
        let dir = tempfile::tempdir().expect("d");
        let root = dir.path().join("Applications");
        let app = fake_install(&root, "1.2.4");
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).expect("data");
        std::fs::write(data.join("sessions.toml"), "sessions before").expect("w");
        std::fs::write(data.join("settings.toml"), "settings before").expect("w");
        Env {
            layout: Layout::new(data.join("updates")),
            _dir: dir,
            data,
            app,
            root,
        }
    }

    fn update_to_130(e: &Env, now: Secs) {
        let staged = fake_install(&e.layout.staging("1.3.0").join("x"), "1.3.0");
        let plan = prepare("1.3.0", &[(e.app.clone(), staged)]).expect("prepare");
        apply(&e.layout, &e.data, "1.2.4", "1.3.0", plan, now, &mut |_| {
            false
        })
        .expect("apply");
    }

    #[test]
    fn apply_installs_keeps_the_previous_copy_and_snapshots_the_store() {
        let e = env();
        update_to_130(&e, T0);
        assert_eq!(version_of(&e.app).as_deref(), Some("1.3.0"));
        let rec = read_installed(&e.layout).expect("record");
        assert_eq!(version_of(&rec.items[0].1).as_deref(), Some("1.2.4"));
        assert_eq!(
            std::fs::read_to_string(rec.snapshot.join("sessions.toml")).expect("snap"),
            "sessions before"
        );
        assert!(!sibling_area(&e.app, "1.3.0").exists(), "tidied");
        assert!(
            std::fs::read_dir(&e.root).expect("ls").count() == 1,
            "nothing else left in the install folder"
        );
    }

    /// Crash at start → rollback with snapshot restore: the new version's store changes are replaced.
    #[test]
    fn two_failed_starts_roll_back_with_the_snapshot() {
        let e = env();
        update_to_130(&e, T0);
        assert_eq!(
            start(&e.layout, "1.3.0"),
            Start::FirstAfterUpdate {
                from: "1.2.4".into(),
                to: "1.3.0".into()
            }
        );
        // The new version writes the store, then crashes before "started".
        std::fs::write(e.data.join("sessions.toml"), "written by 1.3.0").expect("w");
        assert_eq!(start(&e.layout, "1.3.0"), Start::Probation { attempt: 2 });
        let Start::Rollback(rec) = start(&e.layout, "1.3.0") else {
            panic!("third start must roll back");
        };
        go_back(&e.layout, &e.data, &rec, Back::Rollback, T0 + 60).expect("rollback");
        assert_eq!(version_of(&e.app).as_deref(), Some("1.2.4"));
        assert_eq!(
            std::fs::read_to_string(e.data.join("sessions.toml")).expect("r"),
            "sessions before"
        );
        let n = take_notice(&e.layout).expect("notice");
        assert!(matches!(n, Notice::RolledBack { .. }) && n.is_warning());
        assert!(n.text().contains("failed to start twice"));
        assert_eq!(start(&e.layout, "1.2.4"), Start::Normal);
        assert_eq!(take_notice(&e.layout), None, "shown once");
    }

    #[test]
    fn a_version_that_starts_is_never_rolled_back() {
        let e = env();
        update_to_130(&e, T0);
        assert!(matches!(
            start(&e.layout, "1.3.0"),
            Start::FirstAfterUpdate { .. }
        ));
        mark_started(&e.layout);
        for _ in 0..5 {
            assert_eq!(start(&e.layout, "1.3.0"), Start::Normal);
        }
        assert_eq!(version_of(&e.app).as_deref(), Some("1.3.0"));
    }

    #[test]
    fn revert_works_for_14_days_and_is_refused_afterwards() {
        let e = env();
        update_to_130(&e, T0);
        mark_started(&e.layout);
        let rec = read_installed(&e.layout).expect("rec");
        assert!(can_revert(&rec, T0 + 13 * DAY));
        assert!(can_revert(&rec, T0 + KEEP));
        assert!(!can_revert(&rec, T0 + KEEP + 1));
        assert!(matches!(
            go_back(&e.layout, &e.data, &rec, Back::Revert, T0 + 15 * DAY),
            Err(SwapError::NotReady(_))
        ));
        assert_eq!(version_of(&e.app).as_deref(), Some("1.3.0"));
        go_back(&e.layout, &e.data, &rec, Back::Revert, T0 + 3 * DAY).expect("revert");
        assert_eq!(version_of(&e.app).as_deref(), Some("1.2.4"));
        assert!(matches!(
            take_notice(&e.layout),
            Some(Notice::Reverted { .. })
        ));
        assert!(read_installed(&e.layout).is_none());
    }

    #[test]
    fn prune_drops_the_previous_copy_after_14_days() {
        let e = env();
        update_to_130(&e, T0);
        mark_started(&e.layout);
        prune(&e.layout, T0 + 10 * DAY);
        assert!(read_installed(&e.layout).is_some());
        prune(&e.layout, T0 + 15 * DAY);
        assert!(read_installed(&e.layout).is_none());
        assert!(!e.layout.previous("1.2.4").exists());
    }

    #[test]
    fn an_interrupted_swap_is_undone_at_the_next_start_with_a_notice() {
        for at in [
            swap::Step::Swap(0),
            swap::Step::Settle(0),
            swap::Step::Commit,
        ] {
            let e = env();
            let staged = fake_install(&e.layout.staging("1.3.0").join("x"), "1.3.0");
            let plan = prepare("1.3.0", &[(e.app.clone(), staged)]).expect("prepare");
            let r = apply(&e.layout, &e.data, "1.2.4", "1.3.0", plan, T0, &mut |s| {
                s == at
            });
            if r.is_ok() {
                continue; // no exchange on this file system: Settle doesn't exist
            }
            assert_eq!(r, Err(SwapError::Killed));
            assert!(
                version_of(&e.app).is_some(),
                "{at:?}: launchable even before recovery"
            );
            // Whichever copy the user starts next recovers first.
            assert_eq!(start(&e.layout, "1.2.4"), Start::Normal, "{at:?}");
            assert_eq!(version_of(&e.app).as_deref(), Some("1.2.4"), "{at:?}");
            assert!(matches!(
                take_notice(&e.layout),
                Some(Notice::SwapFailed { .. })
            ));
            assert!(read_pending(&e.layout).is_none() && read_installed(&e.layout).is_none());
        }
    }

    #[test]
    fn a_kill_right_after_the_commit_still_settles_and_tracks_the_new_version() {
        let e = env();
        let staged = fake_install(&e.layout.staging("1.3.0").join("x"), "1.3.0");
        let plan = prepare("1.3.0", &[(e.app.clone(), staged)]).expect("prepare");
        // apply() up to and including the commit, then "killed" before its tail (settle) ran.
        let mut tail_ran = true;
        let r = apply_until_commit(&e, plan, &mut tail_ran);
        assert!(r.is_ok() && !tail_ran);
        assert!(matches!(
            start(&e.layout, "1.3.0"),
            Start::FirstAfterUpdate { .. }
        ));
        let rec = read_installed(&e.layout).expect("rec");
        assert_eq!(
            version_of(&rec.items[0].1).as_deref(),
            Some("1.2.4"),
            "settled at start"
        );
        assert!(!sibling_area(&e.app, "1.3.0").exists());
        assert!(can_revert(&rec, T0 + DAY));
    }

    /// The first half of `apply` (records + committed swap) without `settle`.
    fn apply_until_commit(e: &Env, mut plan: Plan, tail_ran: &mut bool) -> Result<(), SwapError> {
        snapshot(&e.data, &DATA_FILES, &e.layout.snapshot("1.3.0")).expect("snap");
        let items = plan
            .items
            .iter()
            .map(|it| {
                (
                    it.install.clone(),
                    e.layout.previous("1.2.4").join("MyXterm.app"),
                    it.had_old,
                )
            })
            .collect();
        write(
            &e.layout.installed(),
            &Installed {
                from: "1.2.4".into(),
                to: "1.3.0".into(),
                at: T0,
                items,
                gone: Vec::new(),
                snapshot: e.layout.snapshot("1.3.0"),
            },
        )?;
        write(
            &e.layout.pending(),
            &Pending {
                from: "1.2.4".into(),
                to: "1.3.0".into(),
                failures: 0,
                at: T0,
                starts: 0,
                running: false,
            },
        )?;
        swap::execute(&e.layout.journal(), &mut plan, &mut |_| false)?;
        *tail_ran = false;
        Ok(())
    }

    /// M5: quitting normally (even before "started"), or several instances started together, are not failures.
    #[test]
    fn clean_quits_and_concurrent_instances_never_trigger_a_rollback() {
        let e = env();
        update_to_130(&e, T0);
        for _ in 0..5 {
            let (s, run) = on_start(&e.layout, "1.3.0");
            assert!(!matches!(s, Start::Rollback(_)), "{s:?}");
            run.expect("this instance counts").clean_exit();
        }
        // Three instances at once: only the first holds the lock and counts.
        let (_, first) = on_start(&e.layout, "1.3.0");
        let first = first.expect("lock");
        for _ in 0..3 {
            let (s, run) = on_start(&e.layout, "1.3.0");
            assert!(run.is_none() && !matches!(s, Start::Rollback(_)), "{s:?}");
        }
        first.clean_exit();
        assert_eq!(read_pending(&e.layout).expect("p").failures, 0);
        // Two real crashes (no clean quit, lock released by the process ending) do.
        assert!(!matches!(start(&e.layout, "1.3.0"), Start::Rollback(_)));
        assert!(!matches!(start(&e.layout, "1.3.0"), Start::Rollback(_)));
        assert!(matches!(start(&e.layout, "1.3.0"), Start::Rollback(_)));
    }

    /// B2: a failed or interrupted return to the previous version leaves `previous/` complete and the records in
    /// place; the next attempt still works.
    #[test]
    fn a_failed_go_back_keeps_the_previous_copy_for_the_next_try() {
        for at in [
            swap::Step::Swap(0),
            swap::Step::Settle(0),
            swap::Step::Commit,
        ] {
            let e = env();
            update_to_130(&e, T0);
            let rec = read_installed(&e.layout).expect("rec");
            let kept = rec.items[0].1.clone();
            let mut done = false;
            for _ in 0..2 {
                let r = go_back_with(
                    &e.layout,
                    &e.data,
                    &rec,
                    Back::Rollback,
                    T0 + 60,
                    &mut |s| s == at,
                );
                if r.is_ok() {
                    // No exchange on this file system (Windows): `Settle` never happens, so nothing was killed.
                    done = true;
                    break;
                }
                assert_eq!(r, Err(SwapError::Killed), "{at:?}");
                // The next start recovers the interrupted swap and keeps the records.
                let _ = start(&e.layout, "1.3.0");
                assert_eq!(
                    version_of(&kept).as_deref(),
                    Some("1.2.4"),
                    "{at:?}: kept copy intact"
                );
                assert_eq!(
                    version_of(&e.app).as_deref(),
                    Some("1.3.0"),
                    "{at:?}: still the new version"
                );
                assert!(read_installed(&e.layout).is_some(), "{at:?}: records kept");
                let _ = take_notice(&e.layout);
            }
            if !done {
                go_back(&e.layout, &e.data, &rec, Back::Rollback, T0 + 120)
                    .expect("third try works");
            }
            assert_eq!(version_of(&e.app).as_deref(), Some("1.2.4"), "{at:?}");
        }
        // An ordinary error (here: the journal can't be written) twice in a row also leaves the kept copy.
        let e = env();
        update_to_130(&e, T0);
        let rec = read_installed(&e.layout).expect("rec");
        std::fs::create_dir_all(e.layout.journal()).expect("block the journal");
        for _ in 0..2 {
            assert!(go_back(&e.layout, &e.data, &rec, Back::Revert, T0 + 60).is_err());
            assert_eq!(version_of(&rec.items[0].1).as_deref(), Some("1.2.4"));
        }
        std::fs::remove_dir(e.layout.journal()).expect("unblock");
        go_back(&e.layout, &e.data, &rec, Back::Revert, T0 + 60).expect("retry");
        assert_eq!(version_of(&e.app).as_deref(), Some("1.2.4"));
    }

    /// An update stopped after the program itself was replaced: the new program starts, undoes it, and hands over to
    /// the old one that is in place again (Fable review S1). The old program just goes on.
    #[test]
    fn the_version_whose_update_was_undone_starts_the_one_in_place() {
        for (me, want) in [("1.3.0", Start::Restart), ("1.2.4", Start::Normal)] {
            let e = env();
            let staged = fake_install(&e.layout.staging("1.3.0").join("x"), "1.3.0");
            let plan = prepare("1.3.0", &[(e.app.clone(), staged)]).expect("prepare");
            let r = apply(&e.layout, &e.data, "1.2.4", "1.3.0", plan, T0, &mut |s| {
                s == swap::Step::Commit
            });
            assert_eq!(r, Err(SwapError::Killed));
            assert_eq!(start(&e.layout, me), want);
            assert_eq!(version_of(&e.app).as_deref(), Some("1.2.4"));
            assert!(matches!(
                take_notice(&e.layout),
                Some(Notice::SwapFailed { .. })
            ));
            assert_eq!(start(&e.layout, "1.2.4"), Start::Normal, "no loop");
        }
    }

    /// M5: what a rollback replaces is kept, and named in the notice.
    #[test]
    fn a_rollback_keeps_the_session_files_it_replaces() {
        let e = env();
        update_to_130(&e, T0);
        std::fs::write(e.data.join("sessions.toml"), "edited on 1.3.0").expect("w");
        let rec = read_installed(&e.layout).expect("rec");
        go_back(&e.layout, &e.data, &rec, Back::Rollback, T0 + 60).expect("back");
        let kept = replaced_dir(&e.layout, "1.3.0");
        assert_eq!(
            std::fs::read_to_string(kept.join("sessions.toml")).expect("kept"),
            "edited on 1.3.0"
        );
        let n = take_notice(&e.layout).expect("notice");
        assert!(
            n.text().contains(&kept.display().to_string()),
            "{}",
            n.text()
        );
    }

    /// A package without the helper that shares the screen takes the old one away, and going back brings it back. Nothing
    /// else in the folder is touched, and a stopped update takes nothing away.
    #[test]
    fn a_program_the_new_package_does_not_have_goes_and_can_come_back() {
        for (program, helper) in [
            ("myxterm.exe", "myxterm-screen-engine.exe"),
            ("myxterm", "myxterm-screen-engine"),
        ] {
            for (new_has_it, stop) in [(false, false), (true, false), (false, true)] {
                let dir = tempfile::tempdir().expect("d");
                let (app, data) = (dir.path().join("app"), dir.path().join("app/data/config"));
                let l = Layout::new(data.join("updates"));
                let staged = l.staging("1.3.0").join("x");
                for d in [&app, &data, &staged] {
                    std::fs::create_dir_all(d).expect("dir");
                }
                for f in [program, helper, "notes.txt"] {
                    std::fs::write(app.join(f), format!("old {f}")).expect("w");
                }
                let new: &[&str] = if new_has_it {
                    &[program, helper]
                } else {
                    &[program]
                };
                let pairs: Vec<_> = (new.iter())
                    .map(|f| {
                        std::fs::write(staged.join(f), format!("new {f}")).expect("w");
                        (app.join(f), staged.join(f))
                    })
                    .collect();
                let read = |f: &str| std::fs::read_to_string(app.join(f)).ok();
                let plan = prepare("1.3.0", &pairs).expect("prepare");
                let r = apply(&l, &data, "1.2.4", "1.3.0", plan, T0, &mut |s| {
                    stop && s == swap::Step::Commit
                });
                if stop {
                    assert_eq!(r, Err(SwapError::Killed));
                    assert_eq!(start(&l, "1.2.4"), Start::Normal);
                    assert_eq!(read(helper), Some(format!("old {helper}")));
                    assert_eq!(read(program), Some(format!("old {program}")));
                    continue;
                }
                r.expect("apply");
                assert_eq!(read(program), Some(format!("new {program}")));
                assert_eq!(read(helper), new_has_it.then(|| format!("new {helper}")));
                assert_eq!(read("notes.txt").as_deref(), Some("old notes.txt"));

                let rec = read_installed(&l).expect("record");
                go_back(&l, &data, &rec, Back::Revert, T0 + 60).expect("back");
                for f in [program, helper, "notes.txt"] {
                    assert_eq!(read(f), Some(format!("old {f}")));
                }
            }
        }
    }

    /// Killed right after the commit: the next start takes the old helper away.
    #[test]
    fn a_program_left_behind_goes_at_the_next_start() {
        let dir = tempfile::tempdir().expect("d");
        let (app, data) = (dir.path().join("app"), dir.path().join("data"));
        let l = Layout::new(data.join("updates"));
        let staged = l.staging("1.3.0").join("x");
        for d in [&app, &data, &staged] {
            std::fs::create_dir_all(d).expect("dir");
        }
        let (program, helper) = (app.join("myxterm"), app.join("myxterm-screen-engine"));
        for f in [&program, &helper, &staged.join("myxterm")] {
            std::fs::write(f, "x").expect("w");
        }
        let plan = prepare("1.3.0", &[(program, staged.join("myxterm"))]).expect("prepare");
        apply(&l, &data, "1.2.4", "1.3.0", plan.clone(), T0, &mut |_| {
            false
        })
        .expect("apply");
        // As if it had been killed before the tidying.
        let kept = l.previous("1.2.4").join("myxterm-screen-engine");
        std::fs::rename(&kept, &helper).expect("back");
        let journal = |id: &str| {
            let (id, phase) = (id.to_string(), Phase::Committed);
            let plan = plan.clone();
            swap::write_journal(&l.journal(), &Plan { id, phase, ..plan }).expect("journal");
        };
        // The way back was killed after its commit: what it brought back stays.
        journal("back-1.2.4");
        start(&l, "1.2.4");
        assert!(helper.exists() && !kept.exists());
        journal("1.3.0");
        start(&l, "1.3.0");
        assert!(!helper.exists() && kept.exists());
        // The old copies are cleaned up, a newer package brought the helper again, and the journal is still there.
        std::fs::remove_dir_all(l.previous("1.2.4")).expect("clean");
        std::fs::write(&helper, "newer").expect("w");
        journal("1.3.0");
        start(&l, "1.3.0");
        assert!(helper.exists());
    }

    /// A portable folder (Windows, Linux .tar.gz) is many files side by side, and they share one work folder. BUG-288:
    /// it was emptied before each file, so only the last new file was left and no such update could be installed.
    #[test]
    fn an_update_of_many_files_in_one_folder_installs_all_and_can_go_back() {
        let dir = tempfile::tempdir().expect("d");
        let (app, data) = (dir.path().join("app"), dir.path().join("app/data/config"));
        let l = Layout::new(data.join("updates"));
        let old = ["LICENSE", "MyXterm.portable", "NOTICE", "myxterm.exe"];
        let new = [
            "LICENSE",
            "MyXterm.portable",
            "NOTICE",
            "X-SERVER-NOTICES.txt",
            "myxterm-xserver.exe",
            "myxterm.exe",
        ];
        let staged = l.staging("1.3.0").join("x");
        for d in [&app, &data, &staged] {
            std::fs::create_dir_all(d).expect("dir");
        }
        for f in old {
            std::fs::write(app.join(f), format!("old {f}")).expect("w");
        }
        std::fs::write(app.join("notes.txt"), "the user's own file").expect("w");
        std::fs::write(data.join("sessions.toml"), "sessions before").expect("w");
        for f in new {
            std::fs::write(staged.join(f), format!("new {f}")).expect("w");
        }
        // What a stopped earlier try left behind is not taken for a new file.
        let area = sibling_area(&app.join("LICENSE"), "1.3.0");
        std::fs::create_dir_all(area.join("old")).expect("dir");
        std::fs::write(area.join("old").join("LICENSE"), "stale").expect("w");
        let list = || {
            let mut v: Vec<String> = std::fs::read_dir(&app)
                .expect("ls")
                .map(|e| e.expect("e").file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        };
        let before = {
            let mut v = list();
            v.retain(|n| !n.starts_with(".myxterm-update"));
            v
        };
        let pairs: Vec<_> = new.iter().map(|f| (app.join(f), staged.join(f))).collect();

        let plan = prepare("1.3.0", &pairs).expect("prepare");
        apply(&l, &data, "1.2.4", "1.3.0", plan, T0, &mut |_| false).expect("apply");
        for f in new {
            let have = std::fs::read_to_string(app.join(f)).expect(f);
            assert_eq!(have, format!("new {f}"));
        }
        assert!(!area.exists(), "tidied");

        let rec = read_installed(&l).expect("record");
        go_back(&l, &data, &rec, Back::Revert, T0 + 60).expect("back");
        for f in old {
            let have = std::fs::read_to_string(app.join(f)).expect(f);
            assert_eq!(have, format!("old {f}"));
        }
        assert_eq!(
            list(),
            before,
            "added files are gone, the user's file stays"
        );
    }
}
