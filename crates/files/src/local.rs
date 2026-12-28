//! The local side of the Commander (FTP_COMMANDER_R1 M10): listings and file operations on this computer, with
//! `std::fs` only (no shell, no file-manager scripting). Blocking calls: the UI runs them on a background thread.
//!
//! Rules: entries are described without following links (`symlink_metadata`); a link is shown as a link and is only
//! followed when the user opens it; listings are bounded ([`MAX_LOCAL_ENTRIES`]) and say when they were cut; names
//! that aren't valid UTF-8 are counted, not shown (an action on a lossy name would address a different file); every
//! operation takes a single name inside a folder, never a path; nothing is ever replaced by a rename or a new folder.
//!
//! Delete goes to the OS trash where this module knows how to reach it with a structured command (macOS 15+
//! `/usr/bin/trash`, Linux `gio trash`); elsewhere [`trash`] says so and the caller offers a permanent delete with the
//! exact count instead ([`delete_permanently`], bounded, never following links).

use crate::{FileEntry, MAX_DELETE_ENTRIES, sort_entries};
#[cfg(not(all(feature = "mac-app-store", target_os = "macos")))]
use myxterm_spawn_lock::SpawnAlone as _;
use std::path::{Path, PathBuf};

/// Most entries one local listing returns; the rest is counted as cut.
pub const MAX_LOCAL_ENTRIES: usize = 100_000;
const MAX_DEPTH: usize = 64;

/// A local folder's contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalListing {
    /// The folder, canonical (links in the path resolved: the panel shows where it really is).
    pub path: PathBuf,
    pub entries: Vec<FileEntry>,
    /// More entries than [`MAX_LOCAL_ENTRIES`]: only the first ones are listed.
    pub truncated: bool,
    /// Entries left out because their names aren't valid UTF-8.
    pub unnamed: usize,
}

/// Why a listing failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalError {
    /// The path is a file (or a link to one), not a folder.
    NotADirectory(PathBuf),
    PermissionDenied(String),
    Other(String),
}

impl std::fmt::Display for LocalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LocalError::NotADirectory(p) => write!(f, "{} is a file, not a folder", p.display()),
            LocalError::PermissionDenied(m) | LocalError::Other(m) => f.write_str(m),
        }
    }
}

fn io_error(path: &Path, e: &std::io::Error) -> LocalError {
    let m = format!("{}: {e}", path.display());
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        LocalError::PermissionDenied(m)
    } else {
        LocalError::Other(m)
    }
}

/// Lists `path` (folders first, then by name), at most [`MAX_LOCAL_ENTRIES`] entries.
pub fn list(path: &Path) -> Result<LocalListing, LocalError> {
    list_capped(path, MAX_LOCAL_ENTRIES)
}

/// [`list`] with an explicit cap (tests).
pub fn list_capped(path: &Path, cap: usize) -> Result<LocalListing, LocalError> {
    let canon = std::fs::canonicalize(path).map_err(|e| io_error(path, &e))?;
    let meta = std::fs::metadata(&canon).map_err(|e| io_error(&canon, &e))?;
    if !meta.is_dir() {
        return Err(LocalError::NotADirectory(canon));
    }
    let rd = std::fs::read_dir(&canon).map_err(|e| io_error(&canon, &e))?;
    let mut entries = Vec::new();
    let mut truncated = false;
    let mut unnamed = 0;
    for e in rd {
        let Ok(e) = e else { continue };
        let Ok(name) = e.file_name().into_string() else {
            unnamed += 1;
            continue;
        };
        if entries.len() >= cap {
            truncated = true;
            break;
        }
        // Never follows a link: a link is described as itself.
        let Ok(m) = std::fs::symlink_metadata(e.path()) else {
            continue; // vanished between readdir and stat
        };
        let ft = m.file_type();
        entries.push(FileEntry {
            name,
            is_dir: ft.is_dir(),
            is_symlink: ft.is_symlink(),
            size: if ft.is_file() { m.len() } else { 0 },
            mtime: mtime_secs(&m),
            permissions: permissions(&m),
        });
    }
    sort_entries(&mut entries);
    Ok(LocalListing {
        path: plain_dir(canon),
        entries,
        truncated,
        unnamed,
    })
}

/// The folder as people write it: on Windows `canonicalize` answers `\\?\C:\Users`, which nobody typed and which no
/// other program shows (BUG-242).
fn plain_dir(canon: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return canon;
    }
    match canon.to_str().and_then(without_verbatim) {
        Some(p) => PathBuf::from(p),
        None => canon,
    }
}

/// `\\?\C:\a` as `C:\a` and `\\?\UNC\server\share` as `\\server\share`. `None` where the short form would mean something
/// else: Windows drops a dot or a space at the end of a name and takes `con` or `nul.txt` for devices.
pub fn without_verbatim(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\?\")?;
    let (head, tail) = match rest.strip_prefix(r"UNC\") {
        Some(share) => (r"\\", share),
        None if rest.as_bytes().get(1..3) == Some(br":\") => ("", rest),
        None => return None,
    };
    let device = |name: &str| {
        let stem = name.split('.').next().unwrap_or(name).trim_end();
        let up = stem.to_ascii_uppercase();
        ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&up.as_str())
            || (up.starts_with("COM") || up.starts_with("LPT")) && up.chars().count() == 4
    };
    let fine = tail
        .split('\\')
        .all(|n| !n.ends_with(['.', ' ']) && !n.contains('/') && !device(n));
    fine.then(|| format!("{head}{tail}"))
}

fn mtime_secs(m: &std::fs::Metadata) -> Option<u32> {
    m.modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| u32::try_from(d.as_secs()).ok())
}

#[cfg(unix)]
fn permissions(m: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(m.permissions().mode())
}

#[cfg(not(unix))]
fn permissions(_: &std::fs::Metadata) -> Option<u32> {
    None
}

/// `dir/name` for a single name typed or listed in `dir`: never a path, never `.`/`..`, no NUL, and on every OS no
/// `/` or `\` (a name that would be a path on Windows is refused everywhere, so behaviour is the same).
pub fn join_name(dir: &Path, name: &str) -> Option<PathBuf> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains(['/', '\\', '\0'])
        || (cfg!(windows) && name.contains(':'))
    {
        return None;
    }
    Some(dir.join(name))
}

/// The folder above `path`, if any.
pub fn parent(path: &Path) -> Option<PathBuf> {
    path.parent().map(Path::to_path_buf)
}

/// Where a link points, if it points to a folder (the user opened it: following it is the request).
pub fn link_target_dir(path: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(path).ok()?;
    std::fs::metadata(&real).ok()?.is_dir().then_some(real)
}

/// Creates folder `name` in `dir`; refuses if anything with that name exists.
pub fn make_dir(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let name = name.trim();
    let target =
        join_name(dir, name).ok_or_else(|| format!("“{name}” isn't a valid folder name"))?;
    std::fs::create_dir(&target).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            format!("{} already exists", target.display())
        } else {
            format!("couldn't create {}: {e}", target.display())
        }
    })?;
    Ok(target)
}

/// Renames `from` to `to` inside `dir`; never replaces anything. Files: a hard link onto the new name (which fails if
/// it exists) then removal of the old one; folders and file systems without hard links: a checked rename.
pub fn rename(dir: &Path, from: &str, to: &str) -> Result<(), String> {
    let to = to.trim();
    let src = join_name(dir, from).ok_or_else(|| format!("“{from}” isn't a valid name"))?;
    let dst = join_name(dir, to).ok_or_else(|| format!("“{to}” isn't a valid name"))?;
    if src == dst {
        return Ok(());
    }
    let m = std::fs::symlink_metadata(&src).map_err(|e| format!("{}: {e}", src.display()))?;
    if m.file_type().is_file() {
        match std::fs::hard_link(&src, &dst) {
            Ok(()) => {
                return std::fs::remove_file(&src).map_err(|e| {
                    format!(
                        "renamed, but couldn't remove the old name {}: {e}",
                        src.display()
                    )
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(format!(
                    "{} already exists; nothing was renamed",
                    dst.display()
                ));
            }
            Err(_) => {} // no hard links here (FAT, some network volumes)
        }
    }
    if std::fs::symlink_metadata(&dst).is_ok() {
        return Err(format!(
            "{} already exists; nothing was renamed",
            dst.display()
        ));
    }
    std::fs::rename(&src, &dst).map_err(|e| format!("couldn't rename {}: {e}", src.display()))
}

/// Entries under (and including) `names` in `dir`, without following links; stops at [`MAX_DELETE_ENTRIES`] + 1
/// (`truncated`).
pub fn count(dir: &Path, names: &[String]) -> (u64, bool) {
    let mut n = 0u64;
    let mut stack: Vec<(PathBuf, usize)> = names
        .iter()
        .filter_map(|name| join_name(dir, name))
        .map(|p| (p, 0))
        .collect();
    while let Some((p, depth)) = stack.pop() {
        n += 1;
        if n > MAX_DELETE_ENTRIES {
            return (n - 1, true);
        }
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if m.file_type().is_dir()
            && depth < MAX_DEPTH
            && let Ok(rd) = std::fs::read_dir(&p)
        {
            stack.extend(rd.filter_map(Result::ok).map(|e| (e.path(), depth + 1)));
        }
    }
    (n, false)
}

/// The OS trash this build can use, if any (a fixed program, structured arguments, absolute paths only).
pub fn trash_program() -> Option<(&'static str, &'static [&'static str])> {
    let candidates: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        // macOS 15+: moves to the user's Trash (Finder's "Put Back" works).
        &[("/usr/bin/trash", &["-s"])]
    } else if cfg!(target_os = "linux") {
        // GLib's gio: the freedesktop.org trash (Files, Dolphin and others show it).
        &[
            ("/usr/bin/gio", &["trash", "--"]),
            ("/bin/gio", &["trash", "--"]),
        ]
    } else {
        &[]
    };
    candidates
        .iter()
        .copied()
        .find(|(p, _)| Path::new(p).is_file())
}

/// Why [`trash`] didn't move anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashError {
    /// No trash this build can reach on this OS (or volume): the caller may offer a permanent delete instead.
    Unavailable(String),
    /// The trash program ran and failed (some items may have been moved: the caller lists the folder again).
    Failed(String),
}

/// Can this build move something to the OS trash here?
pub fn has_trash() -> bool {
    cfg!(all(feature = "mac-app-store", target_os = "macos")) || trash_program().is_some()
}

/// The Mac App Store edition: one item after the other through macOS's own call.
#[cfg(all(feature = "mac-app-store", target_os = "macos"))]
pub fn trash(dir: &Path, names: &[String]) -> Result<(), TrashError> {
    let dir = std::fs::canonicalize(dir).map_err(|e| TrashError::Failed(e.to_string()))?;
    // Every name first: nothing moves when one of them is wrong.
    let paths: Vec<PathBuf> = names
        .iter()
        .map(|n| {
            join_name(&dir, n)
                .ok_or_else(|| TrashError::Failed(format!("“{n}” isn't a valid name")))
        })
        .collect::<Result<_, _>>()?;
    for p in &paths {
        myxterm_mac_sandbox::trash(p)
            .map_err(|e| TrashError::Failed(format!("couldn't move to the Trash: {e}")))?;
    }
    Ok(())
}

/// Moves `names` in `dir` to the OS trash. Names are single names; paths are absolute, so no argument can be read
/// as an option.
#[cfg(not(all(feature = "mac-app-store", target_os = "macos")))]
pub fn trash(dir: &Path, names: &[String]) -> Result<(), TrashError> {
    let Some((program, args)) = trash_program() else {
        return Err(TrashError::Unavailable(if cfg!(windows) {
            "the Recycle Bin isn't supported yet".into()
        } else {
            "no system trash is available on this computer".into()
        }));
    };
    let dir = std::fs::canonicalize(dir).map_err(|e| TrashError::Failed(e.to_string()))?;
    let paths: Vec<PathBuf> = names
        .iter()
        .map(|n| {
            join_name(&dir, n)
                .ok_or_else(|| TrashError::Failed(format!("“{n}” isn't a valid name")))
        })
        .collect::<Result<_, _>>()?;
    if paths.iter().any(|p| !p.is_absolute()) {
        return Err(TrashError::Failed("not an absolute path".into()));
    }
    let out = std::process::Command::new(program)
        .args(args)
        .args(&paths)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn_alone()
        .and_then(std::process::Child::wait_with_output)
        .map_err(|e| TrashError::Unavailable(format!("{program}: {e}")))?;
    if out.status.success() && paths.iter().all(|p| std::fs::symlink_metadata(p).is_err()) {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let first = err.lines().next().unwrap_or("").trim();
        Err(TrashError::Failed(if first.is_empty() {
            "some items couldn't be moved to the Trash".into()
        } else {
            format!("couldn't move to the Trash: {first}")
        }))
    }
}

/// Permanently deletes `names` in `dir`: files and links directly (a link, never its target), folders depth first.
/// Refuses (deleting nothing) when the count is over [`MAX_DELETE_ENTRIES`]; stops if a folder turns into a link.
pub fn delete_permanently(dir: &Path, names: &[String]) -> Result<u64, String> {
    let (n, truncated) = count(dir, names);
    if truncated {
        return Err(format!(
            "more than {MAX_DELETE_ENTRIES} items ({n}+); nothing was deleted"
        ));
    }
    let mut removed = 0;
    for name in names {
        let p = join_name(dir, name).ok_or_else(|| format!("“{name}” isn't a valid name"))?;
        remove_tree(&p, 0, &mut removed)?;
    }
    Ok(removed)
}

fn remove_tree(p: &Path, depth: usize, removed: &mut u64) -> Result<(), String> {
    let m = std::fs::symlink_metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
    if !m.file_type().is_dir() {
        std::fs::remove_file(p).map_err(|e| format!("couldn't delete {}: {e}", p.display()))?;
        *removed += 1;
        return Ok(());
    }
    if depth >= MAX_DEPTH {
        return Err(format!("{} is nested too deeply; stopped", p.display()));
    }
    for e in std::fs::read_dir(p).map_err(|e| format!("{}: {e}", p.display()))? {
        let e = e.map_err(|e| format!("{}: {e}", p.display()))?;
        remove_tree(&e.path(), depth + 1, removed)?;
    }
    // Still the folder we emptied (not a link swapped in)?
    let again = std::fs::symlink_metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
    if !again.file_type().is_dir() {
        return Err(format!("{} changed while deleting; stopped", p.display()));
    }
    std::fs::remove_dir(p).map_err(|e| format!("couldn't delete folder {}: {e}", p.display()))?;
    *removed += 1;
    Ok(())
}

/// The user's home folder (where the local panel starts).
pub fn home() -> Option<PathBuf> {
    myxterm_paths::home_dir()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mx-local-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("mkdir");
        d.canonicalize().expect("canonical")
    }

    #[cfg(unix)]
    #[test]
    fn listings_describe_links_as_links_and_sort_folders_first() {
        use std::os::unix::fs::PermissionsExt;
        let d = fixture("list");
        std::fs::create_dir(d.join("Zeta")).expect("mkdir");
        std::fs::write(d.join("b.txt"), b"12345").expect("write");
        std::fs::write(d.join("a.txt"), b"x").expect("write");
        std::fs::set_permissions(d.join("a.txt"), std::fs::Permissions::from_mode(0o600))
            .expect("chmod");
        std::os::unix::fs::symlink("/", d.join("root-link")).expect("symlink");
        std::os::unix::fs::symlink("missing", d.join("dangling")).expect("symlink");
        let l = list(&d).expect("list");
        let names: Vec<&str> = l.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Zeta", "a.txt", "b.txt", "dangling", "root-link"]);
        let link = l
            .entries
            .iter()
            .find(|e| e.name == "root-link")
            .expect("link");
        assert!(
            link.is_symlink && !link.is_dir,
            "a link to a folder is not listed as a folder"
        );
        let a = l.entries.iter().find(|e| e.name == "a.txt").expect("a");
        assert_eq!(a.permissions.map(|p| p & 0o777), Some(0o600));
        assert_eq!(
            l.entries.iter().find(|e| e.name == "b.txt").map(|e| e.size),
            Some(5)
        );
        assert_eq!(
            link_target_dir(&d.join("root-link")),
            Some(PathBuf::from("/"))
        );
        assert_eq!(link_target_dir(&d.join("dangling")), None);
        assert!(matches!(
            list(&d.join("b.txt")),
            Err(LocalError::NotADirectory(_))
        ));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn big_folders_are_cut_at_the_cap_and_say_so() {
        let d = fixture("cap");
        for i in 0..50 {
            std::fs::write(d.join(format!("f{i:02}")), b"").expect("write");
        }
        let l = list_capped(&d, 20).expect("list");
        assert_eq!(l.entries.len(), 20);
        assert!(l.truncated);
        assert!(!list(&d).expect("list").truncated);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_folders_report_permission_denied() {
        use std::os::unix::fs::PermissionsExt;
        let d = fixture("denied");
        let locked = d.join("locked");
        std::fs::create_dir(&locked).expect("mkdir");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");
        let readable_anyway = std::fs::read_dir(&locked).is_ok(); // running as root
        let r = list(&locked);
        let _ = std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755));
        if !readable_anyway {
            assert!(matches!(r, Err(LocalError::PermissionDenied(_))), "{r:?}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn names_are_single_names_and_nothing_is_replaced() {
        let d = fixture("ops");
        for bad in ["", ".", "..", "a/b", "a\\b", "x\0y"] {
            assert!(join_name(&d, bad).is_none(), "{bad:?}");
            assert!(make_dir(&d, bad).is_err(), "{bad:?}");
        }
        let made = make_dir(&d, "logs").expect("mkdir");
        assert!(made.is_dir());
        assert!(
            make_dir(&d, "logs").is_err(),
            "an existing folder is never reused silently"
        );
        std::fs::write(d.join("one"), b"1").expect("write");
        std::fs::write(d.join("two"), b"2").expect("write");
        assert!(rename(&d, "one", "two").is_err(), "a rename never replaces");
        assert_eq!(std::fs::read(d.join("two")).expect("read"), b"2");
        rename(&d, "one", "uno").expect("rename");
        assert!(!d.join("one").exists() && d.join("uno").exists());
        assert!(rename(&d, "logs", "uno").is_err());
        rename(&d, "logs", "journal").expect("rename folder");
        assert!(d.join("journal").is_dir());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn permanent_delete_removes_links_not_targets_and_is_bounded() {
        let d = fixture("delete");
        let keep = fixture("delete-target");
        std::fs::write(keep.join("precious"), b"keep me").expect("write");
        std::fs::create_dir_all(d.join("tree/inner")).expect("mkdir");
        std::fs::write(d.join("tree/inner/f"), b"x").expect("write");
        std::os::unix::fs::symlink(&keep, d.join("tree/link-to-elsewhere")).expect("symlink");
        assert_eq!(count(&d, &["tree".into()]), (4, false));
        assert_eq!(delete_permanently(&d, &["tree".into()]), Ok(4));
        assert!(!d.join("tree").exists());
        assert_eq!(
            std::fs::read(keep.join("precious")).expect("read"),
            b"keep me"
        );
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&keep);
    }

    #[test]
    fn trash_refuses_invalid_names_before_running_anything() {
        let d = fixture("trash");
        match trash(&d, &["../escape".into()]) {
            Err(TrashError::Failed(m)) => assert!(m.contains("valid name"), "{m}"),
            Err(TrashError::Unavailable(_)) => {} // no trash on this machine: nothing ran
            Ok(()) => panic!("an invalid name must never reach the trash program"),
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_windows_folder_is_shown_as_people_write_it() {
        let plain = |p| without_verbatim(p);
        assert_eq!(plain(r"\\?\C:\").as_deref(), Some(r"C:\"));
        assert_eq!(plain(r"\\?\C:\Users\Ülo").as_deref(), Some(r"C:\Users\Ülo"));
        assert_eq!(
            plain(r"\\?\UNC\nas\share\a").as_deref(),
            Some(r"\\nas\share\a")
        );
        // The short form would be another folder, or none.
        for p in [
            r"C:\Users",
            r"\\?\C:\a.\b",
            r"\\?\C:\a \b",
            r"\\?\C:\NUL",
            r"\\?\C:\com1.txt\x",
            r"\\?\Volume{0}\a",
        ] {
            assert_eq!(plain(p), None, "{p}");
        }
    }
}
