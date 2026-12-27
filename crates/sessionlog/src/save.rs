//! Saving a file the user asked for ("Save output to file…", Run-on-N exports): written into a private temp file next
//! to the target, synced, then renamed over it. A crash, a full disk or a failing encoder never leaves a half-written
//! file under the chosen name, and a link at the target is replaced, never written through.

use crate::file::create_private;
use std::fs::File;
use std::io::{self, BufWriter, ErrorKind, Write};
use std::path::{Path, PathBuf};

/// Name prefix of the temp files (recognisable if a crash leaves one behind).
pub const SAVE_TEMP_PREFIX: &str = ".myxterm-save-";

/// Writes `path` through `write`: a new 0600 temp file in the same folder (`O_EXCL`), flushed and synced, then
/// renamed over `path`. The caller has already confirmed replacing an existing file (the system save dialog asks).
/// If the rename fails (on Windows, a program holding the file open), the error names the temp file, which keeps the
/// output.
pub fn save_atomic<T>(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<T>,
) -> io::Result<T> {
    save(path, write, replacement_folder())
}

/// A folder for the new version of a file, on the file's own disk.
type FolderFor = fn(&Path) -> io::Result<PathBuf>;

/// The sandbox of the App Store edition opens the file the user chose and nothing beside it. macOS has a folder for this
/// case, from where the finished file takes the place of the old one in one step, as it does elsewhere.
fn replacement_folder() -> Option<FolderFor> {
    #[cfg(all(target_os = "macos", feature = "mac-app-store"))]
    return Some(|p| myxterm_mac_sandbox::replacement_folder(p).map_err(io::Error::other));
    #[cfg(not(all(target_os = "macos", feature = "mac-app-store")))]
    None
}

/// `closed`: where the new file is made when the folder of `path` takes no other one.
fn save<T>(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<T>,
    closed: Option<FolderFor>,
) -> io::Result<T> {
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(io::Error::new(
            ErrorKind::IsADirectory,
            format!("{} is a folder", path.display()),
        ));
    }
    let (tmp, file, apart) = match (temp_in(dir), closed) {
        (Ok((tmp, file)), _) => (tmp, file, None),
        (Err(e), Some(folder_for)) if e.kind() == ErrorKind::PermissionDenied => {
            let apart = Apart(folder_for(path)?);
            let (tmp, file) = temp_in(&apart.0)?;
            (tmp, file, Some(apart))
        }
        (Err(e), _) => return Err(e),
    };
    let mut w = BufWriter::with_capacity(64 * 1024, file);
    let r = write(&mut w).and_then(|v| {
        w.flush()?;
        w.get_ref().sync_all()?;
        Ok(v)
    });
    // Closed before the rename (Windows can't rename an open file).
    drop(w);
    let v = match r {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    };
    if let Err(e) = std::fs::rename(&tmp, path) {
        if apart.is_none() {
            return Err(io::Error::new(
                e.kind(),
                format!("{e} (the output was kept in {})", tmp.to_string_lossy()),
            ));
        }
        // Nobody finds that folder: nothing is kept there. A disk without such a folder still takes a new file.
        if e.kind() != ErrorKind::CrossesDevices {
            return Err(e);
        }
        new_file(&tmp, path)?;
    }
    #[cfg(unix)]
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(v)
}

/// Deleted with what is left in it.
struct Apart(PathBuf);

impl Drop for Apart {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `path`, which must not be there yet, with the content of `from`: whole, or not at all.
fn new_file(from: &Path, path: &Path) -> io::Result<()> {
    let mut from = File::open(from)?;
    let mut to = create_private(path).map_err(|e| match e.kind() {
        ErrorKind::AlreadyExists => io::Error::new(
            e.kind(),
            "this disk can't replace a file in one step; save under a new name",
        ),
        _ => e,
    })?;
    let r = io::copy(&mut from, &mut to).and_then(|_| to.sync_all());
    if r.is_err() {
        let _ = std::fs::remove_file(path);
    }
    r
}

fn temp_in(dir: &Path) -> io::Result<(PathBuf, File)> {
    let pid = std::process::id();
    for n in 0..1000u32 {
        let tmp = dir.join(format!("{SAVE_TEMP_PREFIX}{pid}-{n}.tmp"));
        match create_private(&tmp) {
            Ok(f) => return Ok((tmp, f)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "too many temporary files in this folder",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temps(dir: &Path) -> usize {
        std::fs::read_dir(dir)
            .expect("ls")
            .filter(|e| {
                e.as_ref().is_ok_and(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with(SAVE_TEMP_PREFIX)
                })
            })
            .count()
    }

    /// Review MAS code R1, H5: in the sandbox only the chosen file is open. It is replaced by the finished one in one
    /// step, never emptied and filled again: whoever has the old one open still reads all of it.
    #[cfg(unix)]
    #[test]
    fn a_file_in_a_closed_folder_is_replaced_in_one_step() {
        use std::io::Read as _;
        use std::os::unix::fs::PermissionsExt as _;
        if rustix::process::geteuid().is_root() {
            return; // no folder is closed to it
        }
        fn rights(dir: &Path, mode: u32) {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).expect("rights");
        }
        // As macOS does it: from the folder it names, the chosen file (and only it) can be replaced.
        fn opens(p: &Path) -> io::Result<PathBuf> {
            let dir = p.parent().expect("dir");
            rights(dir, 0o700);
            let apart = dir.with_extension("apart");
            std::fs::create_dir(&apart)?;
            Ok(apart)
        }
        fn stays_closed(p: &Path) -> io::Result<PathBuf> {
            let apart = p.parent().expect("dir").with_extension("apart");
            std::fs::create_dir(&apart)?;
            Ok(apart)
        }
        const OLD: &[u8] = b"something longer than the new text";
        let all = tempfile::tempdir().expect("tmp");
        let dir = all.path().join("closed");
        std::fs::create_dir(&dir).expect("dir");
        let p = dir.join("out.txt");
        std::fs::write(&p, OLD).expect("old");
        let mut held = File::open(&p).expect("held");

        rights(&dir, 0o500);
        let new = |w: &mut BufWriter<File>| w.write_all(b"new");
        let elsewhere = save(&p, new, None);
        assert_eq!(elsewhere.unwrap_err().kind(), ErrorKind::PermissionDenied);
        let full = save(
            &p,
            |_| Err::<(), _>(io::Error::other("full")),
            Some(stays_closed),
        );
        assert!(full.is_err());
        assert!(save(&p, new, Some(stays_closed)).is_err());
        assert_eq!(std::fs::read(&p).expect("read"), OLD, "still the old one");
        assert!(!dir.with_extension("apart").exists(), "nothing left behind");

        save(&p, new, Some(opens)).expect("saved");
        assert_eq!(std::fs::read(&p).expect("read"), b"new");
        let mut old = Vec::new();
        held.read_to_end(&mut old).expect("old");
        assert_eq!(old, OLD, "the old file was emptied, not replaced");
        assert_eq!(temps(&dir), 0);
        assert!(!dir.with_extension("apart").exists(), "nothing left behind");
    }

    /// The same finding, on a disk that has no such folder: a copy that fails leaves no half file, and an old one is
    /// never written to.
    #[cfg(unix)]
    #[test]
    fn a_copy_that_fails_leaves_no_half_file() {
        let dir = tempfile::tempdir().expect("tmp");
        let p = dir.path().join("out.txt");
        // Opens, and fails at the first read.
        assert!(new_file(dir.path(), &p).is_err());
        assert!(!p.exists());
        let from = dir.path().join("from");
        std::fs::write(&from, b"new").expect("from");
        new_file(&from, &p).expect("new");
        assert_eq!(std::fs::read(&p).expect("read"), b"new");
        std::fs::write(&from, b"newer").expect("from");
        assert!(new_file(&from, &p).is_err());
        assert_eq!(std::fs::read(&p).expect("read"), b"new");
    }

    #[test]
    fn writes_privately_and_replaces_atomically() {
        let dir = tempfile::tempdir().expect("tmp");
        let p = dir.path().join("out.txt");
        std::fs::write(&p, b"old").expect("old");
        let n = save_atomic(&p, |w| {
            w.write_all(b"new text\n")?;
            Ok(9)
        })
        .expect("save");
        assert_eq!(n, 9);
        assert_eq!(std::fs::read(&p).expect("read"), b"new text\n");
        assert_eq!(temps(dir.path()), 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{mode:o}");
        }
    }

    #[test]
    fn a_failing_encoder_leaves_the_old_file_and_no_temp() {
        let dir = tempfile::tempdir().expect("tmp");
        let p = dir.path().join("out.txt");
        std::fs::write(&p, b"old").expect("old");
        let r: io::Result<()> = save_atomic(&p, |w| {
            w.write_all(b"partial")?;
            Err(io::Error::other("encoder failed"))
        });
        assert!(r.is_err());
        assert_eq!(std::fs::read(&p).expect("read"), b"old");
        assert_eq!(temps(dir.path()), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_at_the_target_is_replaced_not_followed() {
        let dir = tempfile::tempdir().expect("tmp");
        let outside = tempfile::tempdir().expect("tmp");
        let victim = outside.path().join("victim");
        std::fs::write(&victim, b"untouched").expect("victim");
        let p = dir.path().join("out.txt");
        std::os::unix::fs::symlink(&victim, &p).expect("link");
        save_atomic(&p, |w| w.write_all(b"saved")).expect("save");
        assert_eq!(std::fs::read(&victim).expect("victim"), b"untouched");
        assert!(
            !std::fs::symlink_metadata(&p)
                .expect("meta")
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&p).expect("read"), b"saved");
    }

    #[test]
    fn a_folder_is_refused() {
        let dir = tempfile::tempdir().expect("tmp");
        assert!(save_atomic(dir.path(), |w| w.write_all(b"x")).is_err());
    }
}
