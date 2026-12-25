//! A clipboard picture as a file on this computer, for as long as it is needed.

use std::io::Write;
use std::path::{Path, PathBuf};

/// A file in a folder of its own that only this user can open. Both go when this is dropped, unless
/// [`Staged::keep`] was called.
#[derive(Debug)]
pub struct Staged {
    dir: PathBuf,
    file: PathBuf,
    kept: bool,
}

impl Staged {
    /// Writes `bytes` as `name` into a new private folder in `root`.
    pub fn write(root: &Path, name: &str, bytes: &[u8]) -> std::io::Result<Staged> {
        let dir = root.join(format!("myxterm-paste-{}", crate::random_hex(8)?));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut make = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            make.mode(0o700);
        }
        make.create(&dir)?;
        // From here on a failure takes the folder away again.
        let staged = Staged {
            file: dir.join(name),
            dir,
            kept: false,
        };
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600);
        }
        open.open(&staged.file)?.write_all(bytes)?;
        Ok(staged)
    }

    pub fn path(&self) -> &Path {
        &self.file
    }

    /// The file stays (its path was given to the person).
    pub fn keep(mut self) -> PathBuf {
        self.kept = true;
        std::mem::take(&mut self.file)
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(&self.file);
            let _ = std::fs::remove_dir(&self.dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_is_private_and_goes_when_dropped() {
        let root = tempfile::tempdir().expect("tempdir");
        let s = Staged::write(root.path(), "picture-1.png", b"x").expect("write");
        let path = s.path().to_path_buf();
        assert_eq!(std::fs::read(&path).expect("read"), b"x");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).expect("there").permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().expect("folder")), 0o700);
        }
        drop(s);
        assert_eq!(std::fs::read_dir(root.path()).expect("dir").count(), 0);
        let kept = Staged::write(root.path(), "a.png", b"y")
            .expect("write")
            .keep();
        assert!(kept.exists());
    }

    #[test]
    fn a_failed_write_leaves_nothing() {
        let root = tempfile::tempdir().expect("tempdir");
        assert!(Staged::write(root.path(), "no/such/folder.png", b"x").is_err());
        assert_eq!(std::fs::read_dir(root.path()).expect("dir").count(), 0);
    }
}
