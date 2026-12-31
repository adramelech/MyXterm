//! The folder one page's engine writes into, and its end. Each page has its own, so that what the engine remembers
//! about a certificate, and whatever it leaves on the disk, ends with the page.
//!
//! A lock file beside the folder says that its MyXterm still runs: another one, portable beside installed for example,
//! clears only what nobody holds.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const LOCK: &str = "lock";

pub struct Folder {
    path: PathBuf,
    lock: PathBuf,
    held: Option<File>,
}

fn hold(lock: &Path) -> Option<File> {
    let f = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock)
        .ok()?;
    f.try_lock().ok()?;
    // Somebody's clearing may have taken the file away between the two.
    lock.exists().then_some(f)
}

impl Folder {
    /// A new, empty folder below `base`.
    pub fn new(base: &Path) -> std::io::Result<Folder> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        if !base.is_absolute() {
            return Err(std::io::Error::other("no folder for the web engine"));
        }
        std::fs::create_dir_all(base)?;
        for _ in 0..100 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("{}-{n}", std::process::id()));
            let lock = path.with_extension(LOCK);
            if path.exists() {
                continue;
            }
            if let Some(held) = hold(&lock) {
                std::fs::create_dir(&path)?;
                return Ok(Folder {
                    path,
                    lock,
                    held: Some(held),
                });
            }
        }
        Err(std::io::Error::other("no free folder"))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Takes the folder away. The engine must have ended; Windows may hold its files a little longer.
    pub fn remove(mut self) -> bool {
        for wait in [0, 50, 200, 1_000, 3_000] {
            std::thread::sleep(Duration::from_millis(wait));
            if clear(&self.path) {
                self.held = None;
                let _ = std::fs::remove_file(&self.lock);
                return true;
            }
        }
        // The next start clears it.
        false
    }
}

fn clear(path: &Path) -> bool {
    match std::fs::remove_dir_all(path) {
        Ok(()) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Takes away what earlier runs left below `base`: every folder whose lock nobody holds. Answers how many.
pub fn sweep(base: &Path) -> usize {
    let Ok(all) = std::fs::read_dir(base) else {
        return 0;
    };
    let mut gone = 0;
    for e in all.flatten() {
        let lock = e.path();
        if lock.extension().is_none_or(|x| x != LOCK) {
            continue;
        }
        let Some(held) = hold(&lock) else {
            continue;
        };
        if clear(&lock.with_extension("")) {
            gone += 1;
            drop(held);
            let _ = std::fs::remove_file(&lock);
        }
    }
    gone
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(name: &str) -> PathBuf {
        let b = std::env::temp_dir().join(format!("myxterm-web-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&b);
        b
    }

    #[test]
    fn a_page_takes_its_folder_with_it() {
        let b = base("own");
        let (one, two) = (Folder::new(&b).unwrap(), Folder::new(&b).unwrap());
        assert_ne!(one.path(), two.path());
        std::fs::create_dir(one.path().join("EBWebView")).unwrap();
        std::fs::write(one.path().join("EBWebView/cookies"), "x").unwrap();
        let (p1, p2) = (one.path().to_owned(), two.path().to_owned());
        assert!(one.remove());
        assert!(!p1.exists() && p2.exists());
        assert!(two.remove());
        assert_eq!(
            std::fs::read_dir(&b).unwrap().count(),
            0,
            "no lock files stay"
        );
        std::fs::remove_dir(&b).unwrap();
    }

    #[test]
    fn a_start_clears_what_was_left_and_nothing_of_a_running_one() {
        let b = base("sweep");
        assert_eq!(sweep(&b), 0, "no folder at all");
        assert!(
            Folder::new(Path::new("")).is_err(),
            "never beside the program"
        );
        let running = Folder::new(&b).unwrap();
        // As after a crash: the folder and its lock file are there and nobody holds them.
        std::fs::create_dir(b.join("1-0")).unwrap();
        std::fs::write(b.join("1-0").join("cache"), "x").unwrap();
        std::fs::write(b.join("1-0.lock"), "").unwrap();
        // Not ours.
        std::fs::write(b.join("notes.txt"), "x").unwrap();
        assert_eq!(sweep(&b), 1);
        assert!(!b.join("1-0").exists() && !b.join("1-0.lock").exists());
        assert!(running.path().exists() && b.join("notes.txt").exists());
        assert!(running.remove());
        std::fs::remove_dir_all(&b).unwrap();
    }
}
