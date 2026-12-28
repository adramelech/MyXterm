//! "Restart now" in the sandbox: the next copy runs before this one ends (review MAS code R1, H7).
//!
//! The two must not work on the same settings, and the old one writes them last. So they meet over one small file in the
//! data folder: the old copy holds a lock on it until its process is gone, the new one writes into it that it is there,
//! and waits for the lock before it reads anything. macOS's own answer to the start is of no use for this: it comes only
//! when the new copy is an application, and that is after the wait (measured on macOS 26.6).

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const NAME: &str = "restarting";
const STEP: Duration = Duration::from_millis(20);
/// The old copy's end is bounded (logs, S3, sync), and shorter than this.
const MOST: Duration = Duration::from_secs(30);

/// The old copy's side. Held until the process ends; given up earlier, the new copy is an ordinary second one.
#[derive(Debug)]
pub struct Gate {
    path: PathBuf,
    _lock: File,
}

impl Gate {
    pub fn new(data: &Path) -> std::io::Result<Gate> {
        let path = data.join(NAME);
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::Error(e) => e,
            TryLockError::WouldBlock => std::io::ErrorKind::WouldBlock.into(),
        })?;
        lock.set_len(0)?;
        Ok(Gate { path, _lock: lock })
    }

    /// Whether the new copy has come up.
    pub fn is_met(&self) -> bool {
        std::fs::metadata(&self.path).is_ok_and(|m| m.len() > 0)
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The new copy's side, before it reads a setting: waits for the old one, if there is one, and not for ever.
pub fn wait_for_the_old_one(data: &Path) {
    wait(data, MOST);
}

/// False: it was still there.
fn wait(data: &Path, most: Duration) -> bool {
    let path = data.join(NAME);
    let Ok(mut f) = OpenOptions::new().write(true).open(&path) else {
        return true; // an ordinary start
    };
    let from = Instant::now();
    let mut said = false;
    loop {
        match f.try_lock() {
            Ok(()) => {
                let _ = std::fs::remove_file(&path);
                return true;
            }
            Err(TryLockError::Error(_)) => return true,
            Err(TryLockError::WouldBlock) if from.elapsed() >= most => return false,
            Err(TryLockError::WouldBlock) => {
                if !std::mem::replace(&mut said, true) {
                    let _ = f.write_all(b"here");
                }
                std::thread::sleep(STEP);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("myxterm-restart-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn the_new_copy_says_it_is_there_and_waits_for_the_old_one() {
        let dir = temp("meet");
        let gate = Gate::new(&dir).unwrap();
        assert!(!gate.is_met());
        let new = std::thread::spawn({
            let dir = dir.clone();
            move || wait(&dir, Duration::from_secs(20))
        });
        let from = Instant::now();
        while !gate.is_met() {
            assert!(from.elapsed() < Duration::from_secs(10), "nobody came");
            std::thread::sleep(STEP);
        }
        std::thread::sleep(STEP * 5);
        assert!(
            !new.is_finished(),
            "it reads nothing while the old one is there"
        );
        drop(gate);
        assert!(new.join().unwrap());
        assert!(!dir.join(NAME).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_ordinary_start_and_one_after_a_crash_wait_for_nobody() {
        let dir = temp("plain");
        let most = Duration::from_millis(200);
        assert!(wait(&dir, most));
        // Left by a copy that was killed.
        std::fs::write(dir.join(NAME), "").unwrap();
        assert!(wait(&dir, most));
        assert!(!dir.join(NAME).exists());
        // One that hangs holds up nobody for ever.
        let gate = Gate::new(&dir).unwrap();
        assert!(!wait(&dir, most));
        assert!(Gate::new(&dir).is_err(), "one restart at a time");
        drop(gate);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
