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
    save(path, write, cfg!(feature = "mac-app-store"))
}

/// `only_it`: the sandbox of the App Store edition opens the file the user chose and nothing beside it, so the finished
/// text is then copied into that file from the app's own temporary folder. A folder that is open is used as always.
fn save<T>(
    path: &Path,
    write: impl FnOnce(&mut BufWriter<File>) -> io::Result<T>,
    only_it: bool,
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
    let (tmp, file, beside) = match temp_in(dir) {
        Ok((tmp, file)) => (tmp, file, true),
        Err(e) if only_it && e.kind() == ErrorKind::PermissionDenied => {
            let (tmp, file) = temp_in(&std::env::temp_dir())?;
            (tmp, file, false)
        }
        Err(e) => return Err(e),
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
    let placed = match beside {
        true => std::fs::rename(&tmp, path),
        false => copy_into(&tmp, path),
    };
    if let Err(e) = placed {
        return Err(io::Error::new(
            e.kind(),
            format!("{e} (the output was kept in {})", tmp.to_string_lossy()),
        ));
    }
    #[cfg(unix)]
    if let Ok(d) = File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(v)
}

/// The whole of `from` as the new content of `path`; `from` is deleted once that is on the disk.
fn copy_into(from: &Path, path: &Path) -> io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        o.mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let mut to = o.open(path)?;
    io::copy(&mut File::open(from)?, &mut to)?;
    to.sync_all()?;
    let _ = std::fs::remove_file(from);
    Ok(())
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

    /// MAS-001: the sandbox lets the App Store edition write the chosen file, but make none beside it.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_is_closed_leaves_only_the_chosen_file() {
        use std::os::unix::fs::PermissionsExt as _;
        if rustix::process::geteuid().is_root() {
            return; // no folder is closed to it
        }
        let dir = tempfile::tempdir().expect("tmp");
        let p = dir.path().join("out.txt");
        std::fs::write(&p, b"something longer than the new text").expect("old");
        let rights = |m| std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(m));
        rights(0o500).expect("close it");
        let other = save(&p, |w| w.write_all(b"new"), false);
        let failed = save(&p, |_| Err::<(), _>(io::Error::other("full")), true);
        let kept = std::fs::read(&p).expect("read");
        let store = save(&p, |w| w.write_all(b"new"), true);
        rights(0o700).expect("open it");
        assert_eq!(other.unwrap_err().kind(), ErrorKind::PermissionDenied);
        assert!(failed.is_err());
        assert_eq!(
            kept, b"something longer than the new text",
            "written only when whole"
        );
        store.expect("saved");
        assert_eq!(std::fs::read(&p).expect("read"), b"new");
        assert_eq!(temps(dir.path()), 0);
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
