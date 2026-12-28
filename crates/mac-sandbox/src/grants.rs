//! The files and folders the user gave the app in macOS's own panel (MAS-001, ADR-0021 point 7).
//!
//! macOS lets a sandboxed app use what the user picked until it quits. A security-scoped bookmark brings that back at the
//! next start; one small file per pick lies in the app's own data. Nothing here asks the user for anything.
//!
//! **What is never kept.** The app may only read its folder `~/Library/Application Scripts/<id>`: a program put there runs
//! outside the sandbox. Measured on macOS 26.6: when the user picks the home folder or `~/Library`, macOS gives the app that
//! folder too, for writing, and it can't be handed back before the app quits. So such a pick isn't remembered, and the caller
//! refuses it. Folders are compared by what they are (device and number): inside the sandbox macOS shows the home folder under
//! another name.
//!
//! The same for folders whose files the Mac runs or obeys by itself ([`runs_code`]): with one of them open, somebody who took
//! over this app would be out of the sandbox at the next `ssh` or the next sign-in (review MAS code R1, M3). A single file, a
//! key or a picture, is remembered for reading only.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Most picks remembered (2 MB). Beyond that the file used longest ago goes first, a folder only when there is no file.
pub const MOST: usize = 2000;
/// Opened before the start goes on; the rest beside it. Each takes 1.4 ms, 0.3 ms with [`HANDS`] at a time (measured on an
/// M1 Pro, macOS 26.6): somebody with 200 key files waits 60 ms.
const AT_ONCE: usize = 200;
const HANDS: usize = 8;
/// A bookmark is about a kilobyte.
const MOST_BYTES: u64 = 64 * 1024;
const SUFFIX: &str = "bookmark";
/// Before the suffix of a file that is only read.
const READ: &str = "read";

/// Why a folder isn't taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// It holds folders that would let the app out of its sandbox (the home folder, `~/Library`, the whole disk).
    TooWide,
    /// It is one the Mac runs programs from, or reads commands from.
    RunsCode,
    /// macOS made no bookmark: it works until the app quits.
    NotKept(String),
}

/// The home folder and `~/Library/Application Scripts` as they are, seen from inside the sandbox or outside it.
fn scripts_folder(home: &Path) -> PathBuf {
    // …/Library/Containers/<id>/Data
    let container = home.ends_with("Data")
        && home
            .ancestors()
            .nth(2)
            .is_some_and(|d| d.ends_with("Library/Containers"));
    let real = if container {
        home.ancestors().nth(4).unwrap_or(home)
    } else {
        home
    };
    real.join("Library/Application Scripts")
}

fn id(p: &Path) -> Option<(u64, u64)> {
    std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
}

/// Would `picked` give the app a folder that holds the scripts folder, or one inside it?
pub fn too_wide(picked: &Path) -> bool {
    std::env::var_os("HOME").is_none_or(|h| holds_scripts(picked, Path::new(&h)))
}

fn holds_scripts(picked: &Path, home: &Path) -> bool {
    let scripts = scripts_folder(home);
    // By name, also under the container's name: for the home folder itself the panel answers with the container's `Data`
    // folder, a folder of its own that says nothing about what macOS really gave (measured).
    let named = [&scripts, &home.join("Library/Application Scripts")];
    if named
        .iter()
        .any(|s| s.starts_with(picked) || picked.starts_with(s))
    {
        return true;
    }
    let Some(what) = id(picked) else {
        return false; // gone, or not readable: nothing was given
    };
    // The picked folder is the scripts folder or above it …
    if scripts.ancestors().any(|a| id(a) == Some(what)) {
        return true;
    }
    // … or inside it, under whatever name.
    let real = std::fs::canonicalize(picked).unwrap_or_else(|_| picked.to_path_buf());
    let scripts = id(&scripts);
    scripts.is_some() && real.ancestors().any(|a| id(a) == scripts)
}

/// Is `picked` a folder whose files the Mac runs, or takes commands from: `~/.ssh` and every other hidden folder of the home
/// folder, start items, programs?
pub fn runs_code(picked: &Path) -> bool {
    std::env::var_os("HOME").is_some_and(|h| obeyed(picked, Path::new(&h)))
}

fn obeyed(picked: &Path, home: &Path) -> bool {
    if !picked.is_dir() {
        return false;
    }
    let picked = std::fs::canonicalize(picked).unwrap_or_else(|_| picked.to_path_buf());
    let scripts = scripts_folder(home);
    let home = scripts.ancestors().nth(2).unwrap_or(home).to_path_buf();
    let home = std::fs::canonicalize(&home).unwrap_or(home);
    // macOS doesn't tell upper case from lower case here.
    let is = |a: &std::ffi::OsStr, b: &str| a.eq_ignore_ascii_case(b);
    if let Ok(inside) = picked.strip_prefix(&home) {
        let mut parts = inside.iter();
        let Some(first) = parts.next() else {
            return false; // the home folder: too wide, said elsewhere
        };
        let second = parts.next().unwrap_or_default();
        return first.as_encoded_bytes().starts_with(b".")
            || is(first, "bin")
            || is(first, "Applications")
            // Start items, services, the data and add-ons of other apps. In it lie also the disks of iCloud and others.
            || is(first, "Library")
                && !["Mobile Documents", "CloudStorage", "Logs"]
                    .iter()
                    .any(|n| is(second, n));
    }
    let mut parts = picked.iter().skip(1);
    let mut first = parts.next().unwrap_or_default();
    if is(first, "private") {
        first = parts.next().unwrap_or_default();
    }
    [
        "Applications",
        "Library",
        "System",
        "bin",
        "etc",
        "opt",
        "sbin",
        "usr",
    ]
    .iter()
    .any(|n| is(first, n))
}

/// One file per path: the same pick again takes the place of the old one.
fn file_for(dir: &Path, path: &Path, read_only: bool) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    // FNV-1a: only a stable, short name; two paths with one name would cost the older pick, nothing else.
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for b in path.as_os_str().as_bytes() {
        h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
    }
    let read = if read_only { READ } else { "all" };
    dir.join(format!("{h:016x}.{read}.{SUFFIX}"))
}

fn is_read_only(file: &Path) -> bool {
    file.file_stem()
        .is_some_and(|s| Path::new(s).extension().is_some_and(|x| x == READ))
}

/// The bookmark files in `dir`, last used first.
fn list(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == SUFFIX))
        .filter_map(|e| {
            let m = std::fs::symlink_metadata(e.path()).ok()?;
            (m.is_file() && m.len() <= MOST_BYTES).then(|| (m.modified().ok(), e.path()))
        })
        .collect();
    all.sort_by(|a, b| b.cmp(a));
    all.into_iter().map(|(_, p)| p).collect()
}

/// Remembers a file or folder the user just picked, in `dir`; a file for reading only. Returns the paths that had to be
/// forgotten for it.
pub fn remember(dir: &Path, picked: &Path) -> Result<Vec<PathBuf>, Refused> {
    if too_wide(picked) {
        return Err(Refused::TooWide);
    }
    if runs_code(picked) {
        return Err(Refused::RunsCode);
    }
    let read_only = !picked.is_dir();
    keep(dir, picked, read_only, MOST, &crate::mac::bookmark)
        .map(|gone| gone.iter().filter_map(|b| path_of(b)).collect())
}

type Mark<'a> = &'a dyn Fn(&Path, bool) -> Result<Vec<u8>, String>;

/// Returns the bookmarks that are forgotten for it.
fn keep(
    dir: &Path,
    picked: &Path,
    read_only: bool,
    most: usize,
    bookmark: Mark,
) -> Result<Vec<Vec<u8>>, Refused> {
    let not = |e: std::io::Error| Refused::NotKept(e.to_string());
    let bytes = bookmark(picked, read_only).map_err(Refused::NotKept)?;
    std::fs::create_dir_all(dir).map_err(not)?;
    let file = file_for(dir, picked, read_only);
    // A name of its own, then the finished file: a crash never leaves half a bookmark.
    let half = file.with_extension(format!("{}.{HALF}", std::process::id()));
    std::fs::write(&half, bytes)
        .and_then(|()| std::fs::rename(&half, &file))
        .map_err(|e| {
            let _ = std::fs::remove_file(&half);
            not(e)
        })?;
    let mut all = list(dir);
    let mut gone = Vec::new();
    while all.len() > most {
        // The one used longest ago. A folder (logs, sync) is used without anybody saying so here: last.
        let i = (all.iter().rposition(|f| is_read_only(f) && *f != file)).unwrap_or(all.len() - 1);
        let old = all.remove(i);
        gone.extend(std::fs::read(&old));
        let _ = std::fs::remove_file(old);
    }
    Ok(gone)
}

const HALF: &str = "new";

/// A remembered file was used: it isn't the next one to be forgotten.
pub fn used(dir: &Path, path: &Path) {
    if let Ok(f) = std::fs::File::options()
        .write(true)
        .open(file_for(dir, path, true))
    {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
}

/// At start: gives the app back what was remembered, first what was used last. Returns when the first [`AT_ONCE`] are open.
/// How many don't open now (a disk that isn't connected, a folder that is gone) is said; those stay remembered.
pub fn open_all(dir: &Path) -> usize {
    // Left by a crash. Another copy may be writing one right now.
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|t| t.as_secs() > 60));
        if old && e.path().extension().is_some_and(|x| x == HALF) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let mut now = list(dir);
    let later = now.split_off(now.len().min(AT_ONCE));
    let not = open_each(dir, &now);
    if !later.is_empty() {
        let dir = dir.to_path_buf();
        let rest = move || {
            open_each(&dir, &later);
        };
        let _ = std::thread::Builder::new()
            .name("grants".into())
            .spawn(rest);
    }
    not
}

fn open_each(dir: &Path, files: &[PathBuf]) -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let not = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for hand in 0..HANDS.min(files.len()) {
            let not = &not;
            s.spawn(move || {
                for f in files.iter().skip(hand).step_by(HANDS) {
                    if !open_one(dir, f, &crate::mac::open_bookmark, &crate::mac::bookmark) {
                        not.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
    });
    not.into_inner()
}

type Open<'a> = &'a dyn Fn(&[u8]) -> Result<crate::mac::Opened, String>;

fn open_one(dir: &Path, file: &Path, open: Open, bookmark: Mark) -> bool {
    let Ok(o) = std::fs::read(file)
        .map_err(|e| e.to_string())
        .and_then(|b| open(&b))
    else {
        return false;
    };
    if too_wide(&o.path) || runs_code(&o.path) {
        // A folder that was moved to where it can't be used. Nothing was started for it.
        let _ = std::fs::remove_file(file);
        return false;
    }
    let ok = o.start();
    if o.stale {
        renew(dir, file, &o.path, bookmark);
    }
    ok
}

/// The folder was moved or renamed: a new bookmark under its new name, and the old one goes. It would be stale, and renewed,
/// at every start.
fn renew(dir: &Path, file: &Path, path: &Path, bookmark: Mark) {
    let read_only = is_read_only(file);
    if keep(dir, path, read_only, MOST, bookmark).is_ok() && file_for(dir, path, read_only) != file
    {
        let _ = std::fs::remove_file(file);
    }
}

fn path_of(bookmark: &[u8]) -> Option<PathBuf> {
    crate::mac::open_bookmark(bookmark).ok().map(|o| o.path)
}

/// The folder picked last, among those that can be used now ([`open_all`] ran at the start).
pub fn last_folder(dir: &Path) -> Option<PathBuf> {
    folder_of(dir, &|b| {
        path_of(b).filter(|p| !too_wide(p) && !runs_code(p))
    })
}

fn folder_of(dir: &Path, path: &dyn Fn(&[u8]) -> Option<PathBuf>) -> Option<PathBuf> {
    (list(dir).iter())
        .filter(|f| !is_read_only(f))
        .filter_map(|f| path(&std::fs::read(f).ok()?))
        .find(|p| p.is_dir())
}

/// How many picks are remembered.
pub fn count(dir: &Path) -> usize {
    list(dir).len()
}

/// Forgets every pick. What is open now stays open until the app quits: macOS has no way back before that.
pub fn forget_all(dir: &Path) -> std::io::Result<()> {
    list(dir).iter().try_for_each(std::fs::remove_file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("myxterm-grants-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// REG-302, review M4: whatever reaches the scripts folder is refused, under any name; a folder beside it isn't.
    #[test]
    fn a_folder_that_leads_out_of_the_sandbox_is_refused() {
        let root = temp("wide");
        let home = root.join("Users/me");
        let id = "org.example.app";
        let scripts = home.join("Library/Application Scripts");
        let data = home.join(format!("Library/Containers/{id}/Data"));
        for d in [
            &scripts.join(id),
            &data,
            &home.join(".ssh"),
            &home.join("Library/Logs"),
            &home.join("Documents/lab"),
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        // Not as on a Mac, where the container has a Library of its own: the check must hold under any name.
        std::os::unix::fs::symlink(home.join("Library"), data.join("Library")).unwrap();
        std::os::unix::fs::symlink(&home, root.join("other name")).unwrap();
        // From inside the sandbox (HOME is the container) and outside it.
        for h in [&data, &home] {
            for wide in [
                PathBuf::from("/"),
                root.clone(),
                home.clone(),
                root.join("other name"),
                home.join("Library"),
                scripts.clone(),
                scripts.join(id),
                data.join("Library/Application Scripts").join(id),
            ] {
                assert!(
                    holds_scripts(&wide, h),
                    "{} from {}",
                    wide.display(),
                    h.display()
                );
            }
            // What the panel says for the home folder and for Library.
            assert!(holds_scripts(h, h) && holds_scripts(&h.join("Library"), h));
            for fine in [".ssh", "Library/Logs", "Documents", "Documents/lab"] {
                assert!(!holds_scripts(&home.join(fine), h), "{fine}");
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Review MAS code R1, M3: with one of these open, a file written there is run outside the sandbox.
    #[test]
    fn a_folder_the_mac_takes_commands_from_is_refused() {
        let root = std::fs::canonicalize(temp("runs")).unwrap();
        let home = root.join("Users/me");
        let data = home.join("Library/Containers/org.example.app/Data");
        let bad = [
            ".ssh",
            ".ssh/keys",
            ".config/fish",
            "bin",
            "Applications",
            "Library/LaunchAgents",
            "Library/Application Support/Other",
        ];
        let good = [
            "Documents",
            "Documents/bin",
            "Library/Logs/lab",
            "Library/Mobile Documents/com~apple~CloudDocs",
            "Library/CloudStorage/Drive",
        ];
        for d in bad.iter().chain(&good) {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(home.join(".ssh/id_ed25519"), "k").unwrap();
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("Documents/keys")).unwrap();
        for h in [&data, &home] {
            for d in bad {
                assert!(obeyed(&home.join(d), h), "{d}");
            }
            assert!(obeyed(&home.join("Documents/keys"), h), "by another name");
            for d in good {
                assert!(!obeyed(&home.join(d), h), "{d}");
            }
            assert!(
                !obeyed(&home.join(".ssh/id_ed25519"), h),
                "one file is fine"
            );
        }
        for d in ["/Library/LaunchAgents", "/usr/local", "/private/etc/ssh"] {
            assert!(obeyed(Path::new(d), &home), "{d}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Review MAS code R1, H6: the key used every day stays, and what is forgotten is named.
    #[test]
    fn a_pick_is_one_file_and_the_one_used_longest_ago_goes_first() {
        use std::time::{Duration, SystemTime};
        let dir = temp("list").join("grants");
        let mark = |p: &Path, _: bool| Ok(p.to_string_lossy().as_bytes().to_vec());
        let key = |i: usize| PathBuf::from(format!("/keys/{i}"));
        let keep = |p: &Path, read| super::keep(&dir, p, read, 10, &mark).unwrap();
        // Oldest of all: a folder, then the keys.
        let age = |p: &Path, read, secs| {
            let f = std::fs::File::options()
                .write(true)
                .open(file_for(&dir, p, read));
            f.unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(secs))
                .unwrap();
        };
        assert!(keep(Path::new("/logs"), false).is_empty());
        age(Path::new("/logs"), false, 1000);
        for i in 0..9 {
            assert!(keep(&key(i), true).is_empty());
            age(&key(i), true, 900 - i as u64);
        }
        assert_eq!(count(&dir), 10);
        used(&dir, &key(0));
        used(&dir, Path::new("/never picked"));
        assert_eq!(keep(&key(20), true), [b"/keys/1".to_vec()]);
        assert!(file_for(&dir, &key(0), true).exists() && !file_for(&dir, &key(1), true).exists());
        assert!(file_for(&dir, Path::new("/logs"), false).exists());
        assert!(keep(&key(20), true).is_empty(), "the same pick again");
        assert_eq!(count(&dir), 10);
        // Not ours, or not a plain small file: never read and never deleted.
        std::fs::write(dir.join("note.txt"), "x").unwrap();
        std::os::unix::fs::symlink("/etc/hosts", dir.join("l.bookmark")).unwrap();
        assert_eq!(count(&dir), 10);
        assert!(super::keep(&dir, Path::new("/x"), true, 10, &|_, _| Err("no".into())).is_err());
        forget_all(&dir).unwrap();
        assert_eq!(count(&dir), 0);
        assert!(dir.join("note.txt").exists());
        // Nothing half written is left behind.
        assert!(
            std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .all(|e| { !e.file_name().to_string_lossy().ends_with(".new") })
        );
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    /// Review MAS code R1, M4: a folder that was renamed has one bookmark, not one more at every start, and stays what it was
    /// (for reading only or not). What a crash left goes, too.
    #[test]
    fn a_renewed_bookmark_takes_the_place_of_the_old_one() {
        let dir = temp("renew");
        let mark = |p: &Path, read: bool| Ok(format!("{} {read}", p.display()).into_bytes());
        for read in [true, false] {
            keep(&dir, Path::new("/old"), read, MOST, &mark).unwrap();
            let old = file_for(&dir, Path::new("/old"), read);
            renew(&dir, &old, Path::new("/new"), &mark);
            assert_eq!(list(&dir), [file_for(&dir, Path::new("/new"), read)]);
            let new = &list(&dir)[0];
            assert_eq!(
                std::fs::read_to_string(new).unwrap(),
                format!("/new {read}")
            );
            renew(&dir, new, Path::new("/new"), &mark);
            assert_eq!(count(&dir), 1);
            renew(&dir, new, Path::new("/newer"), &|_, _| Err("no".into()));
            assert_eq!(count(&dir), 1, "kept when there is no new one");
            forget_all(&dir).unwrap();
        }
        for (name, secs) in [("a.1.new", 3600), ("b.2.new", 0)] {
            let f = std::fs::File::create(dir.join(name)).unwrap();
            f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(secs))
                .unwrap();
        }
        open_all(&dir);
        assert!(!dir.join("a.1.new").exists() && dir.join("b.2.new").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_last_folder_is_the_newest_that_is_a_folder_and_there() {
        use std::time::{Duration, SystemTime};
        let root = temp("last");
        let dir = root.join("grants");
        let mark = |p: &Path, _: bool| Ok(p.to_string_lossy().as_bytes().to_vec());
        let path = |b: &[u8]| Some(PathBuf::from(String::from_utf8_lossy(b).into_owned()));
        assert_eq!(folder_of(&dir, &path), None);
        for d in ["old", "new"] {
            std::fs::create_dir(root.join(d)).unwrap();
        }
        std::fs::write(root.join("key"), "x").unwrap();
        for (i, n) in ["old", "new", "key", "gone"].iter().enumerate() {
            keep(&dir, &root.join(n), false, MOST, &mark).unwrap();
            let f = std::fs::File::options()
                .write(true)
                .open(file_for(&dir, &root.join(n), false));
            f.unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(100 - i as u64))
                .unwrap();
        }
        assert_eq!(folder_of(&dir, &path), Some(root.join("new")));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_damaged_bookmark_opens_nothing() {
        let dir = temp("bad");
        std::fs::write(dir.join("0.bookmark"), b"not a bookmark").unwrap();
        assert_eq!(open_all(&dir), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
