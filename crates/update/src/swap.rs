//! The crash-safe swap: replace installed paths (a `.app` bundle, an AppImage, the files of a Windows folder) with
//! verified new copies on the same volume, with a journal, so a kill at any point leaves a complete install: the
//! install path always exists and holds one whole version, and [`recover`] puts an uncommitted plan back to all
//! old. Nothing old is deleted here: the replaced copies stay as backups for the 14-day revert.
//!
//! Per item:
//! - **file**: copy (or hard-link) the old file to `backup`, then rename `new` over `install` (an atomic replace);
//! - **folder** (macOS / Linux): atomically exchange `new` and `install` (`renamex_np(RENAME_SWAP)` /
//!   `renameat2(RENAME_EXCHANGE)`), then move the old copy, now at `new`, to `backup`. Where the file system can't
//!   exchange, two renames (old → backup, new → install) with a window of microseconds.
//!
//! Which items are swapped is read from the file system: on Unix by the new copy's inode, recorded in the journal
//! before anything moves.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

/// One path to replace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// Where the installed copy lives (and the new one will).
    pub install: PathBuf,
    /// The verified new copy, on the same volume as `install`.
    pub new: PathBuf,
    /// Where the old copy goes (same volume). Must not exist before the swap.
    pub backup: PathBuf,
    /// `install` existed before the swap (false for a file the new version adds).
    pub had_old: bool,
    /// (device, inode) of the new copy, recorded before the swap (Unix).
    #[serde(default)]
    pub new_id: Option<(u64, u64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    Ready,
    Committed,
    RolledBack,
}

/// The journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub id: String,
    pub items: Vec<Item>,
    pub phase: Phase,
}

/// Points where a test can simulate a kill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Before the old file is copied to its backup.
    Backup(usize),
    /// Before the new copy takes the install path.
    Swap(usize),
    /// Before the old folder moves from `new` to `backup`.
    Settle(usize),
    Commit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwapError {
    /// A precondition failed; nothing was changed.
    NotReady(String),
    /// A step failed; everything was put back.
    RolledBack(String),
    /// Test failpoint: stopped as if killed (no cleanup ran).
    Killed,
    Io(String),
}

impl fmt::Display for SwapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SwapError::NotReady(e) => write!(f, "{e}"),
            SwapError::RolledBack(e) => write!(f, "{e}; the previous version was kept"),
            SwapError::Killed => write!(f, "interrupted"),
            SwapError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SwapError {}

/// What [`recover`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    /// No journal, or the journal is already final.
    Nothing,
    /// An uncommitted swap was undone: every install path holds the old version again.
    RolledBack,
}

fn io(e: std::io::Error) -> SwapError {
    SwapError::Io(e.to_string())
}

/// Atomic file write used for every persisted update file: a fresh temp file (`create_new`, owner-only on Unix,
/// unique per process and call, so it never follows a planted link or races another writer), fsync, rename.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let written = (|| {
        let mut f = o.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()
    })();
    if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Creates `dir` (and parents) and makes it owner-only on Unix (the updates folder: state, journal, staging).
pub fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// A fresh work folder next to an install path (whose parent may be shared, like `/Applications`): an existing
/// path there is removed only if it is a real folder owned by the same user as `ours` (a file this process made);
/// a link or someone else's folder is refused. Then the folder is created anew, owner-only.
pub fn fresh_area(area: &Path, ours: &Path) -> std::io::Result<()> {
    if let Ok(m) = std::fs::symlink_metadata(area) {
        if !m.is_dir() {
            return Err(std::io::Error::other(format!(
                "{} is in the way (not a folder)",
                area.display()
            )));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let me = std::fs::symlink_metadata(ours)?.uid();
            if m.uid() != me {
                return Err(std::io::Error::other(format!(
                    "{} belongs to another user",
                    area.display()
                )));
            }
        }
        #[cfg(not(unix))]
        let _ = ours;
        remove_tree(area)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(area)
    }
    #[cfg(not(unix))]
    std::fs::DirBuilder::new().create(area)
}

pub fn write_journal(path: &Path, plan: &Plan) -> Result<(), SwapError> {
    let text = serde_json::to_vec_pretty(plan).map_err(|e| SwapError::Io(e.to_string()))?;
    write_atomic(path, &text).map_err(io)
}

pub fn read_journal(path: &Path) -> Result<Option<Plan>, SwapError> {
    match std::fs::read(path) {
        Ok(b) if b.len() <= 1024 * 1024 => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|e| SwapError::Io(format!("damaged update journal: {e}"))),
        Ok(_) => Err(SwapError::Io("update journal too large".into())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(e)),
    }
}

fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

fn is_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

#[cfg(unix)]
fn file_id(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(p)
        .ok()
        .map(|m| (m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn file_id(_p: &Path) -> Option<(u64, u64)> {
    None
}

/// Atomically exchanges two paths. `Ok(false)`: this OS or file system can't.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn exchange(a: &Path, b: &Path) -> std::io::Result<bool> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    match renameat_with(CWD, a, CWD, b, RenameFlags::EXCHANGE) {
        Ok(()) => Ok(true),
        Err(e)
            if e == rustix::io::Errno::INVAL
                || e == rustix::io::Errno::NOSYS
                || e == rustix::io::Errno::NOTSUP =>
        {
            Ok(false)
        }
        Err(e) => Err(e.into()),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn exchange(_a: &Path, _b: &Path) -> std::io::Result<bool> {
    Ok(false)
}

/// Hard link, or a copy where links don't work (another volume, FAT, Windows rules).
fn link_or_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    if std::fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    std::fs::copy(src, dst).map(|_| ())
}

/// A rename that waits up to five seconds for a file another program holds for a moment (Windows: a virus scanner
/// reading the files that were just unpacked).
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(e) if held(&e) && tries < 50 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            r => return r,
        }
    }
}

/// Access denied, a sharing violation or a lock violation: what Windows says about a file in use.
fn held(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// Whether `it` already holds the new copy at its install path.
fn swapped(it: &Item) -> bool {
    match it.new_id {
        Some(id) => file_id(&it.install) == Some(id),
        None => exists(&it.install) && !exists(&it.new),
    }
}

/// Runs the swap. `kill` is a test failpoint (return true to stop as if the process died there).
pub fn execute(
    journal: &Path,
    plan: &mut Plan,
    kill: &mut dyn FnMut(Step) -> bool,
) -> Result<(), SwapError> {
    for it in &mut plan.items {
        if !exists(&it.new) {
            return Err(SwapError::NotReady(format!(
                "{} is missing",
                it.new.display()
            )));
        }
        if exists(&it.backup) {
            return Err(SwapError::NotReady(format!(
                "{} is in the way",
                it.backup.display()
            )));
        }
        if it.had_old != exists(&it.install) {
            return Err(SwapError::NotReady(format!(
                "{} changed since the update was prepared",
                it.install.display()
            )));
        }
        it.new_id = file_id(&it.new);
    }
    plan.phase = Phase::Ready;
    write_journal(journal, plan)?;
    let items = plan.items.clone();
    for (i, it) in items.iter().enumerate() {
        let step = |kill: &mut dyn FnMut(Step) -> bool, s: Step| {
            if kill(s) {
                Err(SwapError::Killed)
            } else {
                Ok(())
            }
        };
        let fail = |e: std::io::Error| {
            let _ = recover(journal);
            SwapError::RolledBack(e.to_string())
        };
        if !it.had_old {
            step(kill, Step::Swap(i))?;
            rename(&it.new, &it.install).map_err(fail)?;
        } else if is_dir(&it.new) {
            step(kill, Step::Swap(i))?;
            match exchange(&it.new, &it.install) {
                Ok(true) => {
                    step(kill, Step::Settle(i))?;
                    rename(&it.new, &it.backup).map_err(fail)?;
                }
                Ok(false) => {
                    rename(&it.install, &it.backup).map_err(fail)?;
                    rename(&it.new, &it.install).map_err(fail)?;
                }
                Err(e) => return Err(fail(e)),
            }
        } else {
            step(kill, Step::Backup(i))?;
            link_or_copy(&it.install, &it.backup).map_err(fail)?;
            step(kill, Step::Swap(i))?;
            rename(&it.new, &it.install).map_err(fail)?;
        }
    }
    if kill(Step::Commit) {
        return Err(SwapError::Killed);
    }
    plan.phase = Phase::Committed;
    write_journal(journal, plan)
}

/// Undoes an uncommitted swap (run at start, before anything reads the install). An update counts only once its
/// journal says committed; anything less goes back to the old version, which is complete at every point.
pub fn recover(journal: &Path) -> Result<Recovery, SwapError> {
    let Some(mut plan) = read_journal(journal)? else {
        return Ok(Recovery::Nothing);
    };
    if plan.phase != Phase::Ready {
        return Ok(Recovery::Nothing);
    }
    for it in plan.items.iter().rev() {
        let done = swapped(it);
        if !it.had_old {
            if done {
                rename(&it.install, &it.new).map_err(io)?;
            }
        } else if done && is_dir(&it.install) {
            // The old folder is at `new` (exchanged) or at `backup` (settled, or the two-rename path).
            if exists(&it.new) {
                if !exchange(&it.new, &it.install).map_err(io)? {
                    return Err(SwapError::Io("can't exchange folders to roll back".into()));
                }
            } else if exchange(&it.backup, &it.install).map_err(io)? {
                rename(&it.backup, &it.new).map_err(io)?;
            } else {
                rename(&it.install, &it.new).map_err(io)?;
                rename(&it.backup, &it.install).map_err(io)?;
            }
        } else if done {
            // A file: keep the new copy for a retry, then put the old one back.
            if it.new_id.is_some() {
                link_or_copy(&it.install, &it.new).map_err(io)?;
                rename(&it.backup, &it.install).map_err(io)?;
            } else {
                // Windows: the file may be the program that is running this. It can be moved away but not replaced,
                // and a copy left at `new` by a failed replace would read as "never swapped" the next time.
                rename(&it.install, &it.new).map_err(io)?;
                if let Err(e) = rename(&it.backup, &it.install) {
                    let _ = rename(&it.new, &it.install);
                    return Err(io(e));
                }
            }
        } else if !exists(&it.install) && exists(&it.backup) {
            // Two renames, killed between them.
            rename(&it.backup, &it.install).map_err(io)?;
        } else if exists(&it.backup) {
            // A partial or stray backup copy of an untouched file.
            remove_tree(&it.backup).map_err(io)?;
        }
    }
    plan.phase = Phase::RolledBack;
    write_journal(journal, &plan)?;
    Ok(Recovery::RolledBack)
}

/// Moves a file or folder, copying when `src` and `dst` are on different volumes.
pub fn move_path(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(dir) = dst.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            copy_tree(src, dst)?;
            remove_tree(src)
        }
        Err(e) => Err(e),
    }
}

/// Copies a file or folder tree; symlinks are recreated as links (never followed).
pub fn copy_tree(src: &Path, dst: &Path) -> std::io::Result<()> {
    let m = std::fs::symlink_metadata(src)?;
    if m.file_type().is_symlink() {
        return symlink(&std::fs::read_link(src)?, dst);
    }
    if m.is_dir() {
        std::fs::create_dir_all(dst)?;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            copy_tree(&e.path(), &dst.join(e.file_name()))?;
        }
        std::fs::set_permissions(dst, m.permissions())
    } else {
        std::fs::copy(src, dst).map(|_| ())
    }
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn symlink(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Err(std::io::Error::other("symbolic link in an update"))
}

/// Removes a file or folder tree (never follows links).
pub fn remove_tree(p: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A fake install: an `.app`-like folder with an executable and a resource.
    pub(crate) fn fake_install(root: &Path, version: &str) -> PathBuf {
        let app = root.join("MyXterm.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).expect("dirs");
        std::fs::write(
            app.join("Contents/MacOS/MyXterm"),
            format!("binary {version}"),
        )
        .expect("w");
        std::fs::write(app.join("Contents/Info.plist"), format!("plist {version}")).expect("w");
        app
    }

    /// "Launchable" = both files present and from the same version.
    pub(crate) fn version_of(app: &Path) -> Option<String> {
        let a = std::fs::read_to_string(app.join("Contents/MacOS/MyXterm")).ok()?;
        let b = std::fs::read_to_string(app.join("Contents/Info.plist")).ok()?;
        let (va, vb) = (a.strip_prefix("binary ")?, b.strip_prefix("plist ")?);
        (va == vb).then(|| va.to_string())
    }

    struct Setup {
        _dir: tempfile::TempDir,
        journal: PathBuf,
        app: PathBuf,
        tool: PathBuf,
        plan: Plan,
    }

    fn setup() -> Setup {
        let dir = tempfile::tempdir().expect("dir");
        let root = dir.path().join("Applications");
        let app = fake_install(&root, "1.2.4");
        let stage = root.join(".myxterm-update");
        let new_app = fake_install(&stage.join("new"), "1.3.0");
        let tool = root.join("myxterm-helper");
        std::fs::write(&tool, "helper 1.2.4").expect("w");
        let new_tool = stage.join("new/myxterm-helper");
        std::fs::write(&new_tool, "helper 1.3.0").expect("w");
        let added = stage.join("new/NOTICE");
        std::fs::write(&added, "notice 1.3.0").expect("w");
        let item = |install: PathBuf, new: PathBuf, name: &str, had_old: bool| Item {
            install,
            new,
            backup: stage.join("old").join(name),
            had_old,
            new_id: None,
        };
        let plan = Plan {
            id: "1.2.4-1.3.0".into(),
            items: vec![
                item(app.clone(), new_app, "MyXterm.app", true),
                item(tool.clone(), new_tool, "myxterm-helper", true),
                item(root.join("NOTICE"), added, "NOTICE", false),
            ],
            phase: Phase::Ready,
        };
        std::fs::create_dir_all(stage.join("old")).expect("old dir");
        Setup {
            journal: stage.join("swap.json"),
            _dir: dir,
            app,
            tool,
            plan,
        }
    }

    fn state(s: &Setup) -> (Option<String>, String, bool) {
        (
            version_of(&s.app),
            std::fs::read_to_string(&s.tool).unwrap_or_default(),
            s.plan.items[2].install.exists(),
        )
    }

    #[test]
    fn a_complete_swap_installs_everything_and_keeps_the_old_copy() {
        let mut s = setup();
        execute(&s.journal, &mut s.plan, &mut |_| false).expect("swap");
        assert_eq!(
            state(&s),
            (Some("1.3.0".into()), "helper 1.3.0".into(), true)
        );
        assert_eq!(
            version_of(&s.plan.items[0].backup).as_deref(),
            Some("1.2.4")
        );
        assert_eq!(
            std::fs::read_to_string(&s.plan.items[1].backup).expect("b"),
            "helper 1.2.4"
        );
        assert_eq!(
            read_journal(&s.journal).expect("j").expect("p").phase,
            Phase::Committed
        );
        assert_eq!(recover(&s.journal), Ok(Recovery::Nothing));
    }

    /// Kill during swap: at every point the install paths hold a whole version (launchable), and recovery leaves
    /// everything old.
    #[test]
    fn a_kill_at_any_point_leaves_a_complete_install() {
        let mut steps = Vec::new();
        for i in 0..3 {
            steps.extend([Step::Backup(i), Step::Swap(i), Step::Settle(i)]);
        }
        steps.push(Step::Commit);
        let mut killed_at = 0;
        for at in steps {
            let mut s = setup();
            let r = execute(&s.journal, &mut s.plan, &mut |st| st == at);
            if r == Ok(()) {
                continue; // that point doesn't exist for this item kind (or this file system can't exchange)
            }
            killed_at += 1;
            assert_eq!(r, Err(SwapError::Killed), "{at:?}");
            // Before any recovery: still launchable (old or new, never a mix or nothing).
            let (app, tool, _) = state(&s);
            if cfg!(any(target_os = "macos", target_os = "linux")) {
                assert!(app.is_some(), "{at:?}: the app folder must always be whole");
            }
            assert!(
                tool.starts_with("helper "),
                "{at:?}: the file always exists"
            );
            let rec = recover(&s.journal).expect("recover");
            let (app, tool, notice) = state(&s);
            match rec {
                Recovery::RolledBack => {
                    assert_eq!(app.as_deref(), Some("1.2.4"), "{at:?}");
                    assert_eq!(tool, "helper 1.2.4", "{at:?}");
                    assert!(!notice, "{at:?}: the added file is gone again");
                    for it in &s.plan.items {
                        assert!(it.new.exists(), "{at:?}: new copies kept for a retry");
                    }
                }
                Recovery::Nothing => panic!("{at:?}: journal not used"),
            }
            assert_eq!(recover(&s.journal), Ok(Recovery::Nothing), "idempotent");
        }
        assert!(killed_at >= 5, "{killed_at}");
    }

    /// Windows has no file ids: a folder of files, stopped at every point, goes back to all old, and a rollback that
    /// fails half way can be tried again without losing the old program (Fable review S1).
    #[test]
    fn a_kill_without_file_ids_goes_back_even_when_the_first_rollback_fails() {
        let names = ["LICENSE", "added.txt", "engine.exe", "myxterm.exe"];
        let mut steps = vec![Step::Commit];
        for i in 0..names.len() {
            steps.extend([Step::Backup(i), Step::Swap(i)]);
        }
        let mut failed = 0;
        for at in steps {
            for blocked in [None, Some(0), Some(2), Some(3)] {
                let d = tempfile::tempdir().expect("d");
                let app = d.path().join("app");
                let area = app.join(".myxterm-update-1.3.0");
                for s in ["new", "old"] {
                    std::fs::create_dir_all(area.join(s)).expect("dir");
                }
                let mut plan = Plan {
                    id: "1.3.0".into(),
                    items: Vec::new(),
                    phase: Phase::Ready,
                };
                for n in names {
                    let had_old = n != "added.txt";
                    if had_old {
                        std::fs::write(app.join(n), format!("old {n}")).expect("w");
                    }
                    std::fs::write(area.join("new").join(n), format!("new {n}")).expect("w");
                    plan.items.push(Item {
                        install: app.join(n),
                        new: area.join("new").join(n),
                        backup: area.join("old").join(n),
                        had_old,
                        new_id: None,
                    });
                }
                let journal = d.path().join("swap.json");
                if execute(&journal, &mut plan, &mut |st| st == at) == Ok(()) {
                    continue; // no such step for an added file
                }
                let mut p = read_journal(&journal).expect("j").expect("plan");
                p.items.iter_mut().for_each(|it| it.new_id = None);
                write_journal(&journal, &p).expect("w");
                // The first rollback can't put this file back: its backup is out of reach for a while.
                if let Some(i) = blocked {
                    let (backup, away) = (&p.items[i].backup, d.path().join("away"));
                    if swapped(&p.items[i]) && backup.exists() {
                        std::fs::rename(backup, &away).expect("hide");
                        assert!(recover(&journal).is_err(), "{at:?} {blocked:?}");
                        assert!(
                            p.items[i].install.exists(),
                            "{at:?} {blocked:?}: a program is always in place"
                        );
                        std::fs::rename(&away, backup).expect("back");
                        failed += 1;
                    }
                }
                assert_eq!(recover(&journal), Ok(Recovery::RolledBack), "{at:?}");
                assert_eq!(recover(&journal), Ok(Recovery::Nothing), "{at:?}");
                for n in names {
                    let have = std::fs::read_to_string(app.join(n)).ok();
                    let want = (n != "added.txt").then(|| format!("old {n}"));
                    assert_eq!(have, want, "{at:?} {blocked:?}");
                    assert!(
                        area.join("new").join(n).exists(),
                        "{at:?}: kept for a retry"
                    );
                }
            }
        }
        assert!(failed >= 6, "{failed}");
    }

    #[test]
    fn preconditions_are_checked_before_anything_moves() {
        let mut s = setup();
        std::fs::create_dir_all(&s.plan.items[0].backup).expect("in the way");
        assert!(matches!(
            execute(&s.journal, &mut s.plan, &mut |_| false),
            Err(SwapError::NotReady(_))
        ));
        assert_eq!(version_of(&s.app).as_deref(), Some("1.2.4"));
        assert!(!s.journal.exists());
        let mut s = setup();
        std::fs::remove_dir_all(&s.plan.items[0].new).expect("rm");
        assert!(matches!(
            execute(&s.journal, &mut s.plan, &mut |_| false),
            Err(SwapError::NotReady(_))
        ));
    }

    #[test]
    fn a_failing_step_rolls_back_by_itself() {
        let mut s = setup();
        // The new helper vanishes after the checks (another process): its rename fails.
        let new_tool = s.plan.items[1].new.clone();
        let r = execute(&s.journal, &mut s.plan, &mut |st| {
            if st == Step::Swap(1) {
                let _ = std::fs::remove_file(&new_tool);
            }
            false
        });
        assert!(matches!(r, Err(SwapError::RolledBack(_))), "{r:?}");
        assert_eq!(version_of(&s.app).as_deref(), Some("1.2.4"));
        assert_eq!(std::fs::read_to_string(&s.tool).expect("t"), "helper 1.2.4");
    }

    #[test]
    fn move_and_copy_trees_keep_contents() {
        let dir = tempfile::tempdir().expect("d");
        let app = fake_install(&dir.path().join("a"), "9.9.9");
        let copy = dir.path().join("b/MyXterm.app");
        std::fs::create_dir_all(copy.parent().expect("p")).expect("mk");
        copy_tree(&app, &copy).expect("copy");
        assert_eq!(version_of(&copy).as_deref(), Some("9.9.9"));
        let moved = dir.path().join("c/MyXterm.app");
        move_path(&copy, &moved).expect("move");
        assert!(!copy.exists());
        assert_eq!(version_of(&moved).as_deref(), Some("9.9.9"));
        remove_tree(&moved).expect("rm");
        assert!(!moved.exists());
        remove_tree(&moved).expect("rm twice is fine");
    }

    /// Minor 6: a planted link or file at the work folder's name is never reused or followed.
    #[cfg(unix)]
    #[test]
    fn the_work_folder_next_to_the_install_is_always_fresh_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().expect("d");
        let ours = d.path().join("ours");
        std::fs::write(&ours, "x").expect("w");
        let victim = d.path().join("victim");
        std::fs::create_dir(&victim).expect("mk");
        std::fs::write(victim.join("keep"), "keep").expect("w");
        let area = d.path().join(".myxterm-update-1.3.0");
        std::os::unix::fs::symlink(&victim, &area).expect("ln");
        assert!(fresh_area(&area, &ours).is_err(), "a link is refused");
        assert!(victim.join("keep").exists(), "and not followed");
        std::fs::remove_file(&area).expect("rm");
        std::fs::create_dir(&area).expect("mk");
        std::fs::write(area.join("stale"), "s").expect("w");
        fresh_area(&area, &ours).expect("our own stale folder is replaced");
        assert!(!area.join("stale").exists());
        let mode = std::fs::metadata(&area).expect("m").permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn atomic_writes_use_a_fresh_temp_file_and_leave_nothing_behind() {
        let d = tempfile::tempdir().expect("d");
        let p = d.path().join("state.json");
        std::fs::write(d.path().join("state.tmp"), "planted").expect("w");
        write_atomic(&p, b"one").expect("w1");
        write_atomic(&p, b"two").expect("w2");
        assert_eq!(std::fs::read(&p).expect("r"), b"two");
        assert_eq!(
            std::fs::read(d.path().join("state.tmp")).expect("r"),
            b"planted"
        );
        let names: Vec<_> = std::fs::read_dir(d.path())
            .expect("ls")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
    }
}
