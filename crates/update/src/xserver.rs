//! The off-switch of MyXterm's own X server (SSH-018): signed metadata may say that server builds up to a number must
//! not start any more. It says nothing else about the app, and nothing else in the metadata can stop anything.
//!
//! What was seen last is kept in a small file of its own, so that it holds offline and a damaged state file can't take
//! it along. It is read before every start of the server. The number only goes up: a fixed server has a higher build.

use std::path::Path;

/// Which builds of the X server must not start, as far as this computer knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stop {
    /// Nothing was ever said.
    #[default]
    None,
    /// This build and every earlier one.
    UpTo(u32),
    /// There is a record and it can't be read: nothing may start until a verified check writes it anew.
    Damaged,
}

/// Why a build must not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// Signed metadata said so.
    BySignedNotice,
    /// [`Stop::Damaged`].
    Unreadable,
}

impl Stop {
    pub fn may_start(self, build: u32) -> Result<(), Stopped> {
        match self {
            Stop::UpTo(n) if build <= n => Err(Stopped::BySignedNotice),
            Stop::Damaged => Err(Stopped::Unreadable),
            Stop::None | Stop::UpTo(_) => Ok(()),
        }
    }

    /// After verified metadata that names `said`, or doesn't mention the server.
    pub fn after(self, said: Option<u32>) -> Stop {
        match (self, said) {
            (Stop::None, None) => Stop::None,
            (Stop::None | Stop::Damaged, said) => Stop::UpTo(said.unwrap_or(0)),
            (Stop::UpTo(n), said) => Stop::UpTo(n.max(said.unwrap_or(0))),
        }
    }
}

/// Reads the record. Missing: nothing was said. Anything that isn't one number: damaged.
pub fn load(path: &Path) -> Stop {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Stop::None,
        Ok(m) if m.is_file() && m.len() <= 16 => std::fs::read_to_string(path)
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .map_or(Stop::Damaged, Stop::UpTo),
        _ => Stop::Damaged,
    }
}

/// Writes what this process knows, never below what is in the file (another MyXterm may have learnt more).
pub fn save(path: &Path, known: Stop) -> std::io::Result<()> {
    let Stop::UpTo(n) = known else {
        return Ok(()); // nothing learnt
    };
    let there = load(path);
    let Stop::UpTo(new) = there.after(Some(n)) else {
        return Ok(());
    };
    if there == Stop::UpTo(new) {
        return Ok(());
    }
    crate::swap::write_atomic(path, format!("{new}\n").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_number_only_goes_up_and_a_damaged_record_stops_everything() {
        assert_eq!(Stop::None.may_start(1), Ok(()));
        assert_eq!(Stop::UpTo(2).may_start(3), Ok(()));
        for build in [1, 2] {
            let no = Stop::UpTo(2).may_start(build);
            assert_eq!(no, Err(Stopped::BySignedNotice));
        }
        assert_eq!(Stop::Damaged.may_start(99), Err(Stopped::Unreadable));

        let dir = tempfile::tempdir().expect("d");
        let p = dir.path().join("updates/x-server-stop");
        assert_eq!(load(&p), Stop::None);
        save(&p, Stop::None).expect("nothing to write");
        assert!(!p.exists());
        save(&p, Stop::None.after(Some(3))).expect("save");
        assert_eq!(load(&p), Stop::UpTo(3));
        // A later file that doesn't mention it, or names less, lifts nothing; nor does a process that knows less.
        assert_eq!(load(&p).after(None), Stop::UpTo(3));
        assert_eq!(load(&p).after(Some(1)), Stop::UpTo(3));
        save(&p, Stop::UpTo(1)).expect("save");
        assert_eq!(load(&p), Stop::UpTo(3));

        for bad in ["", "3x", "-1", "99999999999", "3                          "] {
            std::fs::write(&p, bad).expect("w");
            assert_eq!(load(&p), Stop::Damaged, "{bad:?}");
        }
        // Only what a verified check says repairs it.
        save(&p, Stop::Damaged).expect("nothing learnt");
        assert_eq!(load(&p), Stop::Damaged);
        save(&p, load(&p).after(None)).expect("save");
        assert_eq!(load(&p), Stop::UpTo(0));
        assert_eq!(load(&p).may_start(1), Ok(()));
    }
}
