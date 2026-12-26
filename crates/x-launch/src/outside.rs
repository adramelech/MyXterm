//! The Store version's way out of its package. Windows takes every program that is started from the package's folder for a
//! part of the package, also in the cage, and gives its services' answers by that. A file outside the package, started with
//! the word that it leaves the package, is no part of it (seen on Windows 11, docs/release/X_SERVER.md). So the server is
//! copied into MyXterm's cache folder, where the person's programs can write: the copy is checked like the file beside an
//! installed or portable MyXterm, before every start and held open until the server runs.

use crate::{Cage, PROGRAM};
use std::fs::{File, OpenOptions};
use std::io::{self, Seek};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// The folder in MyXterm's cache folder with the copy, in a folder named after its content.
pub(crate) const COPIES: &str = "xserver-program";
/// Letters of the SHA-256 in that folder's name.
const NAME: usize = 16;

impl Cage {
    /// The checked copy, open, and its folder. Made when it isn't there or isn't right.
    pub(crate) fn outside(&self, copies: &Path) -> Result<(File, PathBuf), String> {
        let original = self.checked(&self.folder)?;
        let name = self.sum.get(..NAME).unwrap_or("lab"); // the lab's program has no sum
        let folder = copies.join(name);
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(f) = self.checked(&folder) {
            return Ok((f, folder));
        }
        sweep(copies, name);
        let copied = copy(original, &folder);
        // Another MyXterm may have been faster and hold the file open: then it can't be replaced, and needn't be.
        match (self.checked(&folder), copied) {
            (Ok(f), _) => Ok((f, folder)),
            (Err(_), Err(e)) => Err(format!(
                "MyXterm's X server can't be copied out of the Store package ({e}), so remote windows can't open; the terminal goes on."
            )),
            (Err(e), Ok(())) => Err(e),
        }
    }
}

/// Under another name first: a half-written file never has the program's name.
fn copy(mut from: File, folder: &Path) -> io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let fresh = folder.join(format!("{PROGRAM}.{}", std::process::id()));
    let made = (|| {
        from.rewind()?;
        let mut to = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&fresh)?;
        io::copy(&mut from, &mut to)?;
        to.sync_all()?;
        drop(to);
        std::fs::rename(&fresh, folder.join(PROGRAM))
    })();
    if made.is_err() {
        let _ = std::fs::remove_file(&fresh);
    }
    made
}

/// Removes the copies of other versions. One that still runs stays until the next time.
fn sweep(copies: &Path, name: &str) {
    for e in std::fs::read_dir(copies).into_iter().flatten().flatten() {
        let n = e.file_name();
        let ours = |n: &str| n.len() == NAME && n.bytes().all(|b| b.is_ascii_hexdigit());
        if n != name && n.to_str().is_some_and(ours) {
            let _ = std::fs::remove_dir_all(e.path()); // follows no links
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OTHER_BUILD;

    /// SHA-256 of `abc`.
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn only_a_checked_copy_is_started_outside_the_package() {
        let d = tempfile::tempdir().unwrap();
        let package = d.path().join("package");
        std::fs::create_dir(&package).unwrap();
        std::fs::write(package.join(PROGRAM), b"abc").unwrap();
        let data = d.path().join("data");
        let mut cage = Cage::beside(&package.join("MyXterm.exe"), &data, Box::new(|_| Ok(())));
        assert_eq!(cage.copies, None, "a test isn't packaged");
        cage.sum = ABC;
        cage.copies = Some(data.join(COPIES));
        cage = cage.copies_in(None).copies_in(Some(d.path().join("cache")));
        let copies = d.path().join("cache").join(COPIES);
        assert_eq!(cage.copies.as_ref(), Some(&copies));
        let old = copies.join("0123456789abcdef");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join(PROGRAM), b"old").unwrap();
        std::fs::create_dir(copies.join("mine")).unwrap();

        let (held, folder) = cage.outside(&copies).unwrap();
        assert_eq!(folder, copies.join(&ABC[..NAME]));
        let copy = folder.join(PROGRAM);
        assert_eq!(std::fs::read(&copy).unwrap(), b"abc");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        assert!(!old.exists(), "another version's copy");
        assert!(copies.join("mine").exists(), "not ours");
        #[cfg(windows)]
        assert!(std::fs::write(&copy, b"abd").is_err(), "held open");
        assert!(cage.outside(&copies).is_ok(), "a second one beside it");
        drop(held);

        // What a program of the person did to it is found and put right.
        std::fs::write(&copy, b"abd").unwrap();
        drop(cage.outside(&copies).unwrap());
        assert_eq!(std::fs::read(&copy).unwrap(), b"abc");
        // The package's own file counts first.
        std::fs::write(package.join(PROGRAM), b"abd").unwrap();
        assert_eq!(cage.outside(&copies).err().as_deref(), Some(OTHER_BUILD));
    }

    #[test]
    fn a_copy_that_cannot_be_made_is_a_plain_line() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(PROGRAM), b"abc").unwrap();
        let mut cage = Cage::beside(
            &d.path().join("MyXterm.exe"),
            d.path(),
            Box::new(|_| Ok(())),
        );
        cage.sum = ABC;
        let file = d.path().join("file");
        std::fs::write(&file, b"").unwrap();
        let e = cage.outside(&file).unwrap_err();
        assert!(
            e.starts_with("MyXterm's X server can't be copied out of the Store package"),
            "{e}"
        );
    }
}
