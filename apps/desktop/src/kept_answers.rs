//! What somebody at this computer has said yes to, in a small TOML file beside the settings (`anti-idle.toml`,
//! `knock-consent.toml`). Several copies of MyXterm can run with one profile: an answer that one of them took back must not
//! come back from the memory of another, so the file is what counts, not what was read from it once.

use myxterm_paths::store::{self, Fingerprint, OnDisk};
use serde::{Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

/// Size and time of the file when it was read; `None`: it wasn't there.
type Stamp = Option<(u64, Option<SystemTime>)>;

pub(crate) struct Kept<T> {
    name: &'static str,
    /// Tests: the folder of a file of their own.
    dir: Option<PathBuf>,
    now: Mutex<Option<(T, Stamp)>>,
}

impl<T: Default + Serialize + DeserializeOwned> Kept<T> {
    pub(crate) const fn new(name: &'static str) -> Kept<T> {
        Kept {
            name,
            dir: None,
            now: Mutex::new(None),
        }
    }

    fn path(&self) -> Option<PathBuf> {
        if let Some(dir) = &self.dir {
            return Some(dir.join(self.name));
        }
        // One process runs one test; none writes beside the user's settings.
        (!cfg!(test))
            .then(myxterm_paths::config_dir)?
            .map(|d| d.join(self.name))
    }

    /// One look at the file's time and size; it is read again only when another copy wrote it.
    pub(crate) fn read<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        let path = self.path();
        // Before it is read: written in between, it is read once more.
        let is = path.as_deref().and_then(stamp);
        let (kept, _) = match now.take() {
            Some((kept, was)) if path.is_none() || was == is => now.insert((kept, was)),
            _ => now.insert((path.as_deref().map(load).unwrap_or_default(), is)),
        };
        f(kept)
    }

    /// Changes what the file holds now. `f` says whether there was something to change; it can run more than once. What can't
    /// be written holds until MyXterm ends.
    pub(crate) fn change(&self, f: impl Fn(&mut T) -> bool) -> Result<(), String> {
        let Some(path) = self.path() else {
            let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
            f(&mut now.get_or_insert_with(Default::default).0);
            return Ok(());
        };
        // Reads it again if it has to.
        self.read(|_| ());
        let mut now = self.now.lock().unwrap_or_else(PoisonError::into_inner);
        let (kept, was) = now.get_or_insert_with(Default::default);
        if !f(kept) {
            return Ok(());
        }
        let mut wrote = None;
        let done = (path.parent())
            .map_or(Ok(()), store::ensure_private_dir)
            .and_then(|()| {
                store::save_checked(&path, Fingerprint::MISSING, false, |disk| {
                    // Under the lock of all writers.
                    let mut all: T = match disk {
                        OnDisk::Changed(Some(bytes)) => parse(&bytes),
                        OnDisk::Changed(None) | OnDisk::Unchanged => T::default(),
                    };
                    f(&mut all);
                    let text = toml::to_string(&all).map_err(std::io::Error::other)?;
                    wrote = Some(all);
                    Ok::<_, std::io::Error>(text.into_bytes())
                })
            });
        match (done, wrote) {
            (Ok(_), Some(all)) => {
                *kept = all;
                *was = stamp(&path);
                Ok(())
            }
            (Err(e), _) => Err(e.to_string()),
            (Ok(_), None) => Ok(()),
        }
    }
}

fn stamp(path: &Path) -> Stamp {
    let m = std::fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()))
}

/// Nothing is agreed to when the file is missing or can't be read.
fn load<T: Default + DeserializeOwned>(path: &Path) -> T {
    (store::read(path).ok().flatten()).map_or_else(T::default, |b| parse(&b))
}

fn parse<T: Default + DeserializeOwned>(bytes: &[u8]) -> T {
    (std::str::from_utf8(bytes).ok())
        .and_then(|s| toml::from_str(s).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[derive(Default, Serialize, serde::Deserialize)]
    struct Set {
        #[serde(default)]
        ids: BTreeSet<String>,
    }

    fn copy(dir: &Path) -> Kept<Set> {
        Kept {
            dir: Some(dir.to_owned()),
            ..Kept::new("answers.toml")
        }
    }

    fn ids(k: &Kept<Set>) -> Vec<String> {
        k.read(|s| s.ids.iter().cloned().collect())
    }

    /// Two copies of MyXterm with one profile: each sees what the other took back, and doesn't write it again.
    #[test]
    fn an_answer_taken_back_in_another_copy_stays_taken_back() {
        let dir = tempfile::tempdir().expect("dir");
        let (a, b) = (copy(dir.path()), copy(dir.path()));
        assert!(ids(&a).is_empty());
        let add = |k: &Kept<Set>, id: &str| k.change(|s| s.ids.insert(id.into())).expect("saved");
        add(&a, "fw01");
        add(&a, "fw02");
        assert_eq!(ids(&b), ["fw01", "fw02"]);
        b.change(|s| s.ids.remove("fw01")).expect("saved");
        assert_eq!(ids(&a), ["fw02"], "seen without a restart");
        add(&a, "fw03");
        assert_eq!(ids(&b), ["fw02", "fw03"]);
        assert_eq!(ids(&copy(dir.path())), ["fw02", "fw03"]);

        // Written in the same moment, so that time and size say nothing: the file is read again under the lock.
        add(&b, "fw04");
        if let Some((_, was)) = a.now.lock().expect("lock").as_mut() {
            *was = stamp(&dir.path().join("answers.toml"));
        }
        b.change(|s| s.ids.remove("fw02")).expect("saved");
        if let Some((_, was)) = a.now.lock().expect("lock").as_mut() {
            *was = stamp(&dir.path().join("answers.toml"));
        }
        add(&a, "fw05");
        assert_eq!(ids(&a), ["fw03", "fw04", "fw05"]);
    }

    /// No file is made for nothing, and a file that is gone or broken is no yes.
    #[test]
    fn a_missing_or_broken_file_agrees_to_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("answers.toml");
        let k = copy(dir.path());
        k.change(|s| s.ids.remove("fw01")).expect("nothing to do");
        assert!(!file.exists());
        k.change(|s| s.ids.insert("fw01".into())).expect("saved");
        std::fs::write(&file, b"ids = [").expect("broken");
        assert!(ids(&k).is_empty());
        k.change(|s| s.ids.insert("fw02".into())).expect("saved");
        std::fs::remove_file(&file).expect("removed");
        assert!(ids(&k).is_empty());
    }
}
