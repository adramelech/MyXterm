//! `runbooks.toml`: read once, changed one note at a time.
//!
//! As for the snippets: a change is applied to what the file holds at that moment, under the write lock of
//! [`myxterm_paths::store`], and a damaged file or one from a newer MyXterm is never written.
//!
//! A session's note goes by the session's id, a folder's by an id of its own that the folder keeps with its look, so
//! that a folder that is renamed or moved keeps its note.

use crate::{MAX_NOTES, clean};
use myxterm_paths::store::{Fingerprint, OnDisk, read_for_load, save_checked};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{fmt, io};

const VERSION: u32 = 1;
/// Larger files are not read.
const MAX_FILE: usize = 32 << 20;
const MAX_ID: usize = 512;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    id: String,
    text: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    #[serde(default, rename = "note", skip_serializing_if = "Vec::is_empty")]
    notes: Vec<Note>,
}

#[derive(Deserialize)]
struct VersionOnly {
    version: u32,
}

#[derive(Debug)]
pub enum Error {
    Io(PathBuf, io::Error),
    /// The file can't be understood; it stays as it is.
    Damaged(PathBuf, String),
    /// Written by a newer MyXterm.
    Newer(PathBuf),
    Full,
    /// An id that this file can't hold.
    Id,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Damaged(p, e) => write!(f, "{} can't be read: {e}", p.display()),
            Error::Newer(p) => write!(f, "{} was saved by a newer MyXterm", p.display()),
            Error::Full => write!(f, "there are {MAX_NOTES} notes already"),
            Error::Id => write!(f, "its id is too long"),
        }
    }
}

impl std::error::Error for Error {}

fn id_ok(id: &str) -> bool {
    (1..=MAX_ID).contains(&id.len()) && !id.chars().any(char::is_control)
}

/// The id of a session's note.
pub fn id_of_session(session: &str) -> String {
    format!("s-{session}")
}

/// An id for a folder's note.
pub fn new_folder_id() -> io::Result<String> {
    let mut b = [0; 8];
    getrandom::fill(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(format!("f-{:016x}", u64::from_ne_bytes(b)))
}

#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    disk: Fingerprint,
    notes: BTreeMap<String, String>,
}

impl Store {
    /// Nothing in it; `path` is written by the first change.
    pub fn empty(path: impl Into<PathBuf>) -> Store {
        Store {
            path: path.into(),
            disk: Fingerprint::MISSING,
            notes: BTreeMap::new(),
        }
    }

    pub fn load(path: impl Into<PathBuf>) -> Result<Store, Error> {
        let path = path.into();
        let bytes = read_for_load(&path).map_err(|e| Error::Io(path.clone(), e))?;
        let Some(bytes) = bytes else {
            return Ok(Store::empty(path));
        };
        Ok(Store {
            notes: parse(&path, &bytes)?,
            disk: Fingerprint::of(Some(&bytes)),
            path,
        })
    }

    pub fn get(&self, id: &str) -> Option<&str> {
        self.notes.get(id).map(String::as_str)
    }

    /// Keeps `text`, as [`clean`] returned it, under `id`; an empty one takes the note away.
    pub fn set(&mut self, id: &str, text: &str) -> Result<(), Error> {
        if !id_ok(id) {
            return Err(Error::Id);
        }
        let mut next = BTreeMap::new();
        let disk = save_checked::<Wrapped>(&self.path, self.disk, true, |on_disk| {
            next = match on_disk {
                // Deleted by hand: what is on screen is all there is.
                OnDisk::Unchanged | OnDisk::Changed(None) => self.notes.clone(),
                OnDisk::Changed(Some(b)) => parse(&self.path, &b).map_err(Wrapped::Own)?,
            };
            if text.is_empty() {
                next.remove(id);
            } else {
                if next.len() >= MAX_NOTES && !next.contains_key(id) {
                    return Err(Wrapped::Own(Error::Full));
                }
                next.insert(id.to_owned(), text.to_owned());
            }
            let file = File {
                version: VERSION,
                notes: (next.iter())
                    .map(|(id, text)| Note {
                        id: id.clone(),
                        text: text.clone(),
                    })
                    .collect(),
            };
            let text = toml::to_string(&file)
                .map_err(|e| Wrapped::Own(Error::Damaged(self.path.clone(), e.to_string())))?;
            Ok(text.into_bytes())
        })
        .map_err(|e| match e {
            Wrapped::Own(e) => e,
            Wrapped::Io(e) => Error::Io(self.path.clone(), e),
        })?;
        (self.notes, self.disk) = (next, disk);
        Ok(())
    }
}

enum Wrapped {
    Own(Error),
    Io(io::Error),
}

impl From<io::Error> for Wrapped {
    fn from(e: io::Error) -> Self {
        Wrapped::Io(e)
    }
}

fn parse(path: &Path, bytes: &[u8]) -> Result<BTreeMap<String, String>, Error> {
    let damaged = |e: String| Error::Damaged(path.to_owned(), e);
    if bytes.len() > MAX_FILE {
        return Err(damaged("the file is too large".into()));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| damaged(e.to_string()))?;
    let version = toml::from_str::<VersionOnly>(text)
        .map_err(|e| damaged(e.to_string()))?
        .version;
    if version > VERSION {
        return Err(Error::Newer(path.to_owned()));
    }
    let list = toml::from_str::<File>(text)
        .map_err(|e| damaged(e.to_string()))?
        .notes;
    if list.len() > MAX_NOTES {
        return Err(damaged(format!("more than {MAX_NOTES} notes")));
    }
    let mut notes = BTreeMap::new();
    for n in list {
        // Edited by hand or copied from somewhere: the same rules as in the editor, nothing dropped in silence.
        let text = (clean(&n.text).ok()).filter(|t| id_ok(&n.id) && !t.is_empty());
        let Some(text) = text else {
            return Err(damaged(format!(
                "note \u{201c}{}\u{201d}",
                n.id.escape_debug()
            )));
        };
        if notes.insert(n.id.clone(), text).is_some() {
            return Err(damaged(format!(
                "note \u{201c}{}\u{201d} twice",
                n.id.escape_debug()
            )));
        }
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_kept_and_taken_away() {
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("runbooks.toml");
        let mut a = Store::load(&path).expect("load");
        let id = id_of_session("web");
        let text = "# A\n\n```sh\necho \"\\n\" '''\n```";
        a.set(&id, text).expect("set");
        // Another window writes meanwhile: nothing is lost.
        let mut b = Store::load(&path).expect("load");
        assert_eq!(b.get(&id), Some(text));
        let folder = new_folder_id().expect("id");
        b.set(&folder, "b").expect("set");
        a.set("s-other", "c").expect("set");
        assert_eq!((a.get(&folder), a.get(&id)), (Some("b"), Some(text)));
        a.set(&id, "").expect("remove");
        let c = Store::load(&path).expect("load");
        assert_eq!(
            (c.get(&id), c.get(&folder), c.get("s-other")),
            (None, Some("b"), Some("c"))
        );
    }

    #[test]
    fn a_file_that_isnt_understood_is_never_written() {
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("runbooks.toml");
        let mut good = Store::empty(&path);
        for bad in [
            "x",
            "version = 1\nother = 2\n",
            "version = 1\n[[note]]\nid = \"a\"\ntext = \"\\u001b\"\n",
            "version = 1\n[[note]]\nid = \"a\"\ntext = \"\"\n",
            "version = 1\n[[note]]\nid = \"a\"\ntext = \"x\"\n[[note]]\nid = \"a\"\ntext = \"y\"\n",
            "version = 1\n[[note]]\nid = \"\"\ntext = \"x\"\n",
            "version = 2\n",
        ] {
            std::fs::write(&path, bad).expect("write");
            assert!(Store::load(&path).is_err(), "{bad}");
            assert!(good.set("s-a", "x").is_err(), "{bad}");
            assert_eq!(std::fs::read_to_string(&path).expect("read"), bad);
        }
    }

    #[test]
    fn there_is_a_most() {
        let dir = tempfile::tempdir().expect("folder");
        let path = dir.path().join("runbooks.toml");
        let mut text = String::from("version = 1\n");
        for i in 0..MAX_NOTES {
            text += &format!("[[note]]\nid = \"s-{i}\"\ntext = \"x\"\n");
        }
        std::fs::write(&path, &text).expect("write");
        let mut s = Store::load(&path).expect("load");
        assert!(matches!(s.set("s-new", "x"), Err(Error::Full)));
        s.set("s-1", "y").expect("one that is there");
        let long = "x".repeat(MAX_ID + 1);
        assert!(matches!(s.set(&long, "x"), Err(Error::Id)));
    }
}
