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
    /// The checked copy and its folder. The copy is made when it isn't there or isn't right. As long as the files are open,
    /// neither it nor the way to it can be replaced.
    pub(crate) fn outside(&self, copies: &Path) -> Result<(Vec<File>, PathBuf), String> {
        let failed = |e: io::Error| {
            format!(
                "MyXterm's X server can't be copied out of the Store package ({e}), so remote windows can't open; the terminal goes on."
            )
        };
        let original = self.checked(&self.folder)?;
        let name = self.sum.get(..NAME).unwrap_or("lab"); // the lab's program has no sum
        let folder = copies.join(name);
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut held = Vec::new();
        for dir in [copies, &folder] {
            held.push(hold(dir).map_err(failed)?);
        }
        if let Ok(f) = self.checked(&folder) {
            held.push(f);
            return Ok((held, folder));
        }
        sweep(copies, name);
        let copied = copy(original, &folder);
        // Another MyXterm may have been faster and hold the file open: then it can't be replaced, and needn't be.
        match (self.checked(&folder), copied) {
            (Ok(f), _) => held.push(f),
            (Err(_), Err(e)) => return Err(failed(e)),
            (Err(e), Ok(())) => return Err(e),
        }
        Ok((held, folder))
    }
}

/// Makes the folder if it isn't there and opens it so that nobody can rename or remove it. Never a link to another place.
fn hold(dir: &Path) -> io::Result<File> {
    std::fs::create_dir_all(dir)?;
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        open.share_mode(3); // FILE_SHARE_READ | FILE_SHARE_WRITE
        open.custom_flags(0x0220_0000); // FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
    }
    let f = open.open(dir)?;
    if std::fs::symlink_metadata(dir)?.is_symlink() {
        return Err(io::Error::other(format!("{} is a link", dir.display())));
    }
    Ok(f)
}

/// Under another name first: a half-written file never has the program's name.
fn copy(mut from: File, folder: &Path) -> io::Result<()> {
    // What a killed MyXterm left half-written. One that is being written now can't be removed.
    for e in std::fs::read_dir(folder)?.flatten() {
        if e.file_name()
            .to_string_lossy()
            .starts_with(&format!("{PROGRAM}."))
        {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let fresh = folder.join(format!("{PROGRAM}.{}", std::process::id()));
    let made = (|| {
        from.rewind()?;
        let mut open = OpenOptions::new();
        open.write(true).create(true).truncate(true);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut open, 0);
        let mut to = open.open(&fresh)?;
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
        // The lab runs these tests from a package too.
        let packaged = myxterm_package_identity::is_packaged();
        assert_eq!(cage.copies.is_some(), packaged);
        cage.sum = ABC;
        cage.sum_of = crate::whole;
        cage.copies = Some(data.join(COPIES));
        cage = cage.copies_in(None).copies_in(Some(d.path().join("cache")));
        let copies = d.path().join("cache").join(COPIES);
        assert_eq!(cage.copies.as_ref(), Some(&copies));
        let old = copies.join("0123456789abcdef");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join(PROGRAM), b"old").unwrap();
        std::fs::create_dir(copies.join("mine")).unwrap();
        let folder = copies.join(&ABC[..NAME]);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join(format!("{PROGRAM}.77")), b"a").unwrap(); // of a killed MyXterm

        let (held, at) = cage.outside(&copies).unwrap();
        assert_eq!(at, folder);
        let copy = folder.join(PROGRAM);
        assert_eq!(std::fs::read(&copy).unwrap(), b"abc");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        assert!(!old.exists(), "another version's copy");
        assert!(copies.join("mine").exists(), "not ours");
        #[cfg(windows)]
        {
            assert!(std::fs::write(&copy, b"abd").is_err(), "held open");
            assert!(std::fs::rename(&folder, d.path().join("x")).is_err());
            assert!(std::fs::rename(&copies, d.path().join("x")).is_err());
        }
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
        cage.sum_of = crate::whole;
        let file = d.path().join("file");
        std::fs::write(&file, b"").unwrap();
        let e = cage.outside(&file).unwrap_err();
        let plain = "MyXterm's X server can't be copied out of the Store package";
        assert!(e.starts_with(plain), "{e}");
        #[cfg(unix)]
        {
            let elsewhere = d.path().join("elsewhere");
            std::fs::create_dir(&elsewhere).unwrap();
            let link = d.path().join("link");
            std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
            let e = cage.outside(&link).unwrap_err();
            assert!(e.starts_with(plain) && e.contains("is a link"), "{e}");
            assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        }
    }
}
