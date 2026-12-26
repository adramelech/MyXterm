//! The files and folders the user gave the app in macOS's own panel (MAS-001, ADR-0020 point 7).
//!
//! macOS lets a sandboxed app use what the user picked until it quits. A security-scoped bookmark brings that back at the
//! next start; one small file per pick lies in the app's own data. Nothing here asks the user for anything.
//!
//! **What is never kept.** The app may only read its folder `~/Library/Application Scripts/<id>`: a program put there runs
//! outside the sandbox. Measured on macOS 26.6: when the user picks the home folder or `~/Library`, macOS gives the app that
//! folder too, for writing, and it can't be handed back before the app quits. So such a pick isn't remembered, and the caller
//! refuses it. Folders are compared by what they are (device and number): inside the sandbox macOS shows the home folder under
//! another name.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Most picks remembered; the oldest goes first.
const MOST: usize = 200;
/// A bookmark is about a kilobyte.
const MOST_BYTES: u64 = 64 * 1024;
const SUFFIX: &str = "bookmark";

/// Why a folder isn't taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// It holds folders that would let the app out of its sandbox (the home folder, `~/Library`, the whole disk).
    TooWide,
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

/// One file per path: the same pick again takes the place of the old one.
fn file_for(dir: &Path, path: &Path) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    // FNV-1a: only a stable, short name; two paths with one name would cost the older pick, nothing else.
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for b in path.as_os_str().as_bytes() {
        h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
    }
    dir.join(format!("{h:016x}.{SUFFIX}"))
}

/// The bookmark files in `dir`, newest first.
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

/// Remembers a file or folder the user just picked, in `dir`.
pub fn remember(dir: &Path, picked: &Path) -> Result<(), Refused> {
    if too_wide(picked) {
        return Err(Refused::TooWide);
    }
    keep(dir, picked, &|p| crate::mac::bookmark(p))
}

fn keep(
    dir: &Path,
    picked: &Path,
    bookmark: &dyn Fn(&Path) -> Result<Vec<u8>, String>,
) -> Result<(), Refused> {
    let not = |e: std::io::Error| Refused::NotKept(e.to_string());
    let bytes = bookmark(picked).map_err(Refused::NotKept)?;
    std::fs::create_dir_all(dir).map_err(not)?;
    let file = file_for(dir, picked);
    // A name of its own, then the finished file: a crash never leaves half a bookmark.
    let half = file.with_extension(format!("{}.new", std::process::id()));
    std::fs::write(&half, bytes)
        .and_then(|()| std::fs::rename(&half, &file))
        .map_err(|e| {
            let _ = std::fs::remove_file(&half);
            not(e)
        })?;
    for old in list(dir).iter().skip(MOST) {
        let _ = std::fs::remove_file(old);
    }
    Ok(())
}

/// At start: gives the app everything back that was remembered. Returns how many work and how many don't now (a disk
/// that isn't connected, a folder that is gone); those stay remembered.
pub fn open_all(dir: &Path) -> (usize, usize) {
    let (mut ok, mut not) = (0, 0);
    for file in list(dir).iter().take(MOST) {
        let opened = std::fs::read(file)
            .map_err(|e| e.to_string())
            .and_then(|b| crate::mac::open_bookmark(&b));
        match opened {
            Ok(o) if too_wide(&o.path) => {
                // A folder that was moved to where it can't be used. Nothing was started for it.
                let _ = std::fs::remove_file(file);
                not += 1;
            }
            Ok(o) => {
                if o.start() {
                    ok += 1;
                } else {
                    not += 1;
                }
                if o.stale {
                    let _ = remember(dir, &o.path);
                }
            }
            Err(_) => not += 1,
        }
    }
    (ok, not)
}

/// The folder picked last, among those that can be used now ([`open_all`] ran at the start).
pub fn last_folder(dir: &Path) -> Option<PathBuf> {
    folder_of(dir, &|b| {
        let o = crate::mac::open_bookmark(b).ok()?;
        (!too_wide(&o.path)).then_some(o.path)
    })
}

fn folder_of(dir: &Path, path: &dyn Fn(&[u8]) -> Option<PathBuf>) -> Option<PathBuf> {
    (list(dir).iter())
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
        // As macOS does it: the container's Library links to the real one.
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

    #[test]
    fn a_pick_is_one_file_and_the_list_stays_short() {
        let dir = temp("list").join("grants");
        let mark = |p: &Path| Ok(p.to_string_lossy().as_bytes().to_vec());
        for i in 0..MOST + 5 {
            keep(&dir, Path::new(&format!("/data/{i}")), &mark).unwrap();
        }
        assert_eq!(count(&dir), MOST);
        keep(&dir, Path::new("/data/9"), &mark).unwrap();
        keep(&dir, Path::new("/data/9"), &mark).unwrap();
        assert_eq!(count(&dir), MOST);
        // Not ours, or not a plain small file: never read and never deleted.
        std::fs::write(dir.join("note.txt"), "x").unwrap();
        std::os::unix::fs::symlink("/etc/hosts", dir.join("l.bookmark")).unwrap();
        assert_eq!(count(&dir), MOST);
        assert!(keep(&dir, Path::new("/x"), &|_| Err("no".into())).is_err());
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

    #[test]
    fn the_last_folder_is_the_newest_that_is_a_folder_and_there() {
        use std::time::{Duration, SystemTime};
        let root = temp("last");
        let dir = root.join("grants");
        let mark = |p: &Path| Ok(p.to_string_lossy().as_bytes().to_vec());
        let path = |b: &[u8]| Some(PathBuf::from(String::from_utf8_lossy(b).into_owned()));
        assert_eq!(folder_of(&dir, &path), None);
        for d in ["old", "new"] {
            std::fs::create_dir(root.join(d)).unwrap();
        }
        std::fs::write(root.join("key"), "x").unwrap();
        for (i, n) in ["old", "new", "key", "gone"].iter().enumerate() {
            keep(&dir, &root.join(n), &mark).unwrap();
            let f = std::fs::File::options()
                .write(true)
                .open(file_for(&dir, &root.join(n)));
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
        assert_eq!(open_all(&dir), (0, 1));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
