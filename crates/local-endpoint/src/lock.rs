//! Which instance serves an endpoint: the one holding its lock file in the data folder. The OS releases the lock when
//! the process ends, crash included, so a stale one never blocks.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;

/// Held for as long as this value lives.
#[derive(Debug)]
pub struct Lock {
    _file: File,
}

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
            Ok(()) => Ok(Some(Lock { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    /// Waits until the holder ends. The thread sleeps in the kernel: no timer, nothing while idle.
    pub fn wait(data_dir: &Path, file: &str) -> io::Result<Lock> {
        let file = open(data_dir, file)?;
        file.lock()?;
        Ok(Lock { _file: file })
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
}
