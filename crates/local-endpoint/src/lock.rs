//! Which instance serves an endpoint: the one holding its lock file in the data folder. The OS releases the lock when
//! the process ends, crash included, so a stale one never blocks.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
#[cfg(unix)]
use std::io::{Read as _, Seek as _, Write as _};
use std::path::Path;

/// Held for as long as this value lives.
#[derive(Debug)]
pub struct Lock {
    // Only its end matters on Windows, where nothing is noted in it.
    #[cfg_attr(not(unix), allow(dead_code))]
    file: File,
}

/// Longest note read back.
#[cfg(unix)]
const NOTE_MAX: u64 = 4096;

fn open(data_dir: &Path, file: &str) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data_dir.join(file))
}

impl Lock {
    /// `Ok(None)`: another instance holds it. Never creates the data folder.
    pub fn try_acquire(data_dir: &Path, file: &str) -> io::Result<Option<Lock>> {
        let file = open(data_dir, file)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Lock { file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    /// Waits until the holder ends. The thread sleeps in the kernel: no timer, nothing while idle.
    pub fn wait(data_dir: &Path, file: &str) -> io::Result<Lock> {
        let file = open(data_dir, file)?;
        // A signal is not the holder's end.
        loop {
            match file.lock() {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                done => break done?,
            }
        }
        Ok(Lock { file })
    }

    /// Leaves `text` in the lock file for processes that find it taken: where the holder listens. (Not on Windows,
    /// where a locked file can't be read.)
    #[cfg(unix)]
    pub fn note(&self, text: &[u8]) -> io::Result<()> {
        let mut f = &self.file;
        f.set_len(0)?;
        f.rewind()?;
        f.write_all(text)
    }

    /// What the holder noted, or an earlier one: check it before use.
    #[cfg(unix)]
    pub fn noted(data_dir: &Path, file: &str) -> Option<Vec<u8>> {
        let mut text = Vec::new();
        let f = File::open(data_dir.join(file)).ok()?;
        f.take(NOTE_MAX).read_to_end(&mut text).ok()?;
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_holders_never_both_serve_and_a_waiting_one_follows() {
        let d = tempfile::tempdir().unwrap();
        let a = Lock::try_acquire(d.path(), "x.lock").unwrap();
        assert!(a.is_some());
        assert!(Lock::try_acquire(d.path(), "x.lock").unwrap().is_none());
        assert!(Lock::try_acquire(d.path(), "y.lock").unwrap().is_some());
        let p = d.path().to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        let t = std::thread::spawn(move || {
            let l = Lock::wait(&p, "x.lock").unwrap();
            tx.send(()).unwrap();
            l
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(200))
                .is_err()
        );
        drop(a);
        rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(Lock::try_acquire(d.path(), "x.lock").unwrap().is_none());
        drop(t.join().unwrap());
        assert!(Lock::try_acquire(d.path(), "x.lock").unwrap().is_some());
        assert!(Lock::try_acquire(&d.path().join("none"), "x.lock").is_err());
    }
    #[cfg(unix)]
    #[test]
    fn the_holder_leaves_a_note() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(Lock::noted(d.path(), "x.lock"), None);
        let a = Lock::try_acquire(d.path(), "x.lock").unwrap().unwrap();
        a.note(b"a long one").unwrap();
        a.note(b"short").unwrap();
        assert_eq!(Lock::noted(d.path(), "x.lock").unwrap(), b"short");
        drop(a);
        // Taking the lock keeps it; it is only ever a hint.
        let _b = Lock::try_acquire(d.path(), "x.lock").unwrap().unwrap();
        assert_eq!(Lock::noted(d.path(), "x.lock").unwrap(), b"short");
    }
}
