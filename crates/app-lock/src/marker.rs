//! What the next start knows of a lock: a word in a file of the data folder, "locked" or "open". Without it whoever
//! passes by would end MyXterm with the system's means, or start it a second time, and have an open window.
//!
//! - Locking writes "locked"; unlocking writes "open". A program that is killed while it is locked leaves "locked".
//! - Several windows of MyXterm can run beside each other, each with a lock of its own. Each locked one holds the
//!   system's shared lock on a second file, which ends with its process: while there is one, a new start begins locked,
//!   and unlocking another one doesn't write "open".
//! - No answer isn't "open": a word that can't be read or written begins locked, where the lock is switched on.
//!
//! It says nothing to somebody who can change the user's files; the lock doesn't claim to (docs/user/APP_LOCK.md).

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read as _};
use std::path::PathBuf;

const LOCKED: &str = "locked\n";
const OPEN: &str = "open\n";

/// Whether MyXterm locks by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum On {
    Off,
    /// The person switched it on: the first "open" was written then.
    Chosen,
    /// Only a policy: at the first start with it there is no word yet.
    Policy,
}

#[derive(Debug, PartialEq, Eq)]
enum Word {
    Locked,
    Open,
    Missing,
    Unclear,
}

/// The two files, by their names in `myxterm-paths`.
#[derive(Clone, Debug)]
pub struct Marker {
    word: PathBuf,
    held: PathBuf,
}

/// This process is locked. The system takes it back when the process ends, however it does.
#[derive(Debug)]
pub struct Held(#[allow(dead_code)] File);

impl Marker {
    pub fn new(dir: PathBuf, word: &str, held: &str) -> Marker {
        Marker {
            word: dir.join(word),
            held: dir.join(held),
        }
    }

    /// At the start, before anything is shown.
    pub fn begins_locked(&self, on: On) -> bool {
        // No data folder: the first start of all, with nothing to see yet.
        if !self.word.parent().is_some_and(|d| d.is_dir()) {
            return false;
        }
        if self.somebody_is_locked() {
            return true;
        }
        match (self.read(), on) {
            (Word::Locked, _) => true,
            (_, On::Off) => false,
            // The word of the next lock could not be written either.
            (Word::Open, _) | (Word::Missing, On::Policy) => !self.write(OPEN),
            (Word::Missing, On::Chosen) | (Word::Unclear, _) => true,
        }
    }

    /// It locks. A word that can't be written must not go on saying "open".
    pub fn lock(&self) -> Option<Held> {
        if !self.write(LOCKED) {
            let _ = std::fs::remove_file(&self.word);
        }
        let f = self.held_file(true).ok()?;
        f.try_lock_shared().ok()?;
        Some(Held(f))
    }

    /// The person unlocked it, or switched it on.
    pub fn open(&self, held: Option<Held>) {
        drop(held);
        if !self.somebody_is_locked() {
            self.write(OPEN);
        }
    }

    fn read(&self) -> Word {
        let f = match File::open(&self.word) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return Word::Missing,
            Err(_) => return Word::Unclear,
        };
        let mut text = String::new();
        if f.take(64).read_to_string(&mut text).is_err() {
            return Word::Unclear;
        }
        match text.trim() {
            "locked" => Word::Locked,
            "open" => Word::Open,
            _ => Word::Unclear,
        }
    }

    fn write(&self, word: &str) -> bool {
        std::fs::write(&self.word, word).is_ok()
    }

    fn held_file(&self, create: bool) -> std::io::Result<File> {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .open(&self.held)
    }

    fn somebody_is_locked(&self) -> bool {
        self.held_file(false)
            .is_ok_and(|f| matches!(f.try_lock(), Err(TryLockError::WouldBlock)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker(name: &str) -> Marker {
        let d =
            std::env::temp_dir().join(format!("myxterm-app-lock-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("dir");
        Marker::new(d, "word.txt", "word.lock")
    }

    const ALL: [On; 3] = [On::Off, On::Chosen, On::Policy];

    #[test]
    fn a_start_after_a_lock_begins_locked() {
        let m = marker("start");
        assert!(!m.begins_locked(On::Off) && !m.begins_locked(On::Policy));
        // As after the system ended it.
        drop(m.lock());
        assert!(ALL.iter().all(|on| m.begins_locked(*on)));
        m.open(m.lock());
        assert!(!ALL.iter().any(|on| m.begins_locked(*on)));
    }

    #[test]
    fn a_window_beside_a_locked_one_begins_locked() {
        let m = marker("beside");
        let (first, second) = (m.lock(), m.lock());
        assert!(first.is_some() && second.is_some(), "each has its own");
        m.open(second);
        assert!(m.begins_locked(On::Off), "the first one is still locked");
        // Whatever the word says.
        std::fs::write(&m.word, OPEN).expect("write");
        assert!(m.begins_locked(On::Off));
        m.open(first);
        assert!(!m.begins_locked(On::Chosen));
    }

    #[test]
    fn no_answer_is_locked_where_it_is_switched_on() {
        let m = marker("unclear");
        assert!(m.begins_locked(On::Chosen), "the word is gone");
        for word in ["", "op", "\u{0}\u{0}", "open or not"] {
            std::fs::write(&m.word, word).expect("write");
            assert!(m.begins_locked(On::Chosen) && m.begins_locked(On::Policy));
            assert!(!m.begins_locked(On::Off));
        }
        // Can neither be read nor written.
        std::fs::remove_file(&m.word).expect("remove");
        std::fs::create_dir(&m.word).expect("a folder in its place");
        assert!(m.begins_locked(On::Chosen) && m.begins_locked(On::Policy));
        assert!(!m.begins_locked(On::Off));
    }

    #[cfg(unix)]
    #[test]
    fn a_word_that_cant_be_written_is_no_open() {
        use std::os::unix::fs::PermissionsExt as _;
        let m = marker("read-only");
        m.open(None);
        let set = |mode| {
            std::fs::set_permissions(&m.word, std::fs::Permissions::from_mode(mode)).expect("mode")
        };
        set(0o400);
        // Root writes anyway.
        if OpenOptions::new().write(true).open(&m.word).is_err() {
            assert!(m.begins_locked(On::Chosen) && m.begins_locked(On::Policy));
            assert!(!m.begins_locked(On::Off));
            drop(m.lock());
            assert!(!m.word.exists(), "it doesn't say open any more");
        }
    }

    #[test]
    fn nothing_to_protect_without_a_data_folder() {
        let m = Marker::new(
            std::env::temp_dir().join("myxterm-no-such-folder"),
            "a",
            "b",
        );
        assert!(!ALL.iter().any(|on| m.begins_locked(*on)));
        assert!(m.lock().is_none(), "and none is made");
    }
}
