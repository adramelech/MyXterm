//! `snippets.toml`: read once, changed one step at a time.
//!
//! Each change is applied to what the file holds at that moment, under the write lock of [`myxterm_paths::store`]: a
//! second MyXterm that added or removed snippets in the meantime loses nothing. A damaged file and one from a newer
//! MyXterm are never written.

use std::fmt;
use std::io;
use std::path::PathBuf;

use myxterm_paths::store::{Fingerprint, OnDisk, read_for_load, save_checked};
use serde::{Deserialize, Serialize};

use crate::{MAX_SNIPPETS, Snippet, clean};

const VERSION: u32 = 1;
/// Larger files are not read.
const MAX_FILE: usize = 32 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    #[serde(default, rename = "snippet", skip_serializing_if = "Vec::is_empty")]
    snippets: Vec<Snippet>,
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
    /// Removed meanwhile, by another MyXterm.
    Gone,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Damaged(p, e) => write!(f, "{} can't be read: {e}", p.display()),
            Error::Newer(p) => write!(f, "{} was saved by a newer MyXterm", p.display()),
            Error::Full => write!(f, "there are {MAX_SNIPPETS} snippets already"),
            Error::Gone => write!(f, "the snippet was removed in another window"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    disk: Fingerprint,
    /// Sorted by name.
    list: Vec<Snippet>,
}

impl Store {
    /// Nothing in it; `path` is written by the first change.
    pub fn empty(path: impl Into<PathBuf>) -> Store {
        Store {
            path: path.into(),
            disk: Fingerprint::MISSING,
            list: Vec::new(),
        }
    }

    pub fn load(path: impl Into<PathBuf>) -> Result<Store, Error> {
        let path = path.into();
        let bytes = read_for_load(&path).map_err(|e| Error::Io(path.clone(), e))?;
        let Some(bytes) = bytes else {
            return Ok(Store::empty(path));
        };
        let list = parse(&path, &bytes)?;
        Ok(Store {
            disk: Fingerprint::of(Some(&bytes)),
            path,
            list,
        })
    }

    pub fn all(&self) -> &[Snippet] {
        &self.list
    }

    /// Another one after each change.
    pub fn version(&self) -> Fingerprint {
        self.disk
    }

    pub fn get(&self, id: &str) -> Option<&Snippet> {
        self.list.iter().find(|s| s.id == id)
    }

    /// Adds a snippet and returns its id. `name` and `text` as [`clean`] returned them.
    pub fn add(&mut self, name: &str, text: &str) -> Result<String, Error> {
        let s = Snippet {
            id: new_id().map_err(|e| Error::Io(self.path.clone(), e))?,
            name: name.to_owned(),
            text: text.to_owned(),
        };
        let id = s.id.clone();
        self.change(|list| {
            if list.len() >= MAX_SNIPPETS {
                return Err(Error::Full);
            }
            list.push(s);
            Ok(())
        })?;
        Ok(id)
    }

    pub fn update(&mut self, s: Snippet) -> Result<(), Error> {
        self.change(|list| {
            let old = list.iter_mut().find(|o| o.id == s.id).ok_or(Error::Gone)?;
            *old = s;
            Ok(())
        })
    }

    /// One that is gone already is no error.
    pub fn remove(&mut self, id: &str) -> Result<(), Error> {
        self.change(|list| {
            list.retain(|s| s.id != id);
            Ok(())
        })
    }

    /// Changes many snippets with one write (SYNC-001). One that breaks the rules of [`clean`], or more than
    /// [`MAX_SNIPPETS`], refuses it all.
    pub fn rewrite(&mut self, step: impl FnOnce(&mut Vec<Snippet>)) -> Result<(), Error> {
        let path = self.path.clone();
        self.change(|list| {
            let before = list.clone();
            step(list);
            if list.len() > MAX_SNIPPETS && list.len() > before.len() {
                return Err(Error::Full);
            }
            match list.iter().find(|s| {
                clean(&s.name, &s.text).ok().as_ref() != Some(&(s.name.clone(), s.text.clone()))
                    && !before.contains(s)
            }) {
                Some(s) => Err(Error::Damaged(
                    path,
                    format!("snippet \u{201c}{}\u{201d}", s.id),
                )),
                None => Ok(()),
            }
        })
    }

    /// Ids of the snippets whose name or text holds every word of `filter`, whatever the case; names first.
    pub fn matches(&self, filter: &str) -> Vec<&Snippet> {
        let filter = filter.to_lowercase();
        let words: Vec<&str> = filter.split_whitespace().collect();
        let mut hits: Vec<(bool, &Snippet)> = (self.list.iter())
            .filter_map(|s| {
                let name = s.name.to_lowercase();
                if words.iter().all(|w| name.contains(w)) {
                    return Some((false, s));
                }
                let text = s.text.to_lowercase();
                (words.iter())
                    .all(|w| name.contains(w) || text.contains(w))
                    .then_some((true, s))
            })
            .collect();
        hits.sort_by_key(|(in_text, _)| *in_text);
        hits.into_iter().map(|(_, s)| s).collect()
    }

    fn change(
        &mut self,
        step: impl FnOnce(&mut Vec<Snippet>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let path = self.path.clone();
        let io = |e| Error::Io(path.clone(), e);
        let mut next = Vec::new();
        let disk = save_checked::<Wrapped>(&self.path, self.disk, true, |on_disk| {
            next = match on_disk {
                OnDisk::Unchanged => self.list.clone(),
                // Deleted by hand: what is on screen is all there is.
                OnDisk::Changed(None) => self.list.clone(),
                OnDisk::Changed(Some(b)) => parse(&self.path, &b).map_err(Wrapped::Own)?,
            };
            step(&mut next).map_err(Wrapped::Own)?;
            sort(&mut next);
            let file = File {
                version: VERSION,
                snippets: next.clone(),
            };
            let text = toml::to_string(&file)
                .map_err(|e| Wrapped::Own(Error::Damaged(self.path.clone(), e.to_string())))?;
            Ok(text.into_bytes())
        })
        .map_err(|e| match e {
            Wrapped::Own(e) => e,
            Wrapped::Io(e) => io(e),
        })?;
        (self.list, self.disk) = (next, disk);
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

fn new_id() -> io::Result<String> {
    let mut b = [0; 8];
    getrandom::fill(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(format!("{:016x}", u64::from_ne_bytes(b)))
}

fn sort(list: &mut [Snippet]) {
    list.sort_by_cached_key(|s| (s.name.to_lowercase(), s.id.clone()));
}

fn parse(path: &std::path::Path, bytes: &[u8]) -> Result<Vec<Snippet>, Error> {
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
    let mut list = toml::from_str::<File>(text)
        .map_err(|e| damaged(e.to_string()))?
        .snippets;
    if list.len() > MAX_SNIPPETS {
        return Err(damaged(format!("more than {MAX_SNIPPETS} snippets")));
    }
    let mut ids = std::collections::HashSet::new();
    for s in &list {
        // Edited by hand or copied from somewhere: the same rules as in the editor, nothing dropped in silence.
        if clean(&s.name, &s.text).is_err() || !ids.insert(&s.id) {
            return Err(damaged(format!("snippet \u{201c}{}\u{201d}", s.id)));
        }
    }
    sort(&mut list);
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(s: &Store) -> Vec<&str> {
        s.all().iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn many_at_once_or_none() {
        let dir = tempfile::tempdir().expect("dir");
        let mut a = Store::load(dir.path().join("snippets.toml")).expect("load");
        let one = |id: &str, text: &str| Snippet {
            id: id.into(),
            name: id.into(),
            text: text.into(),
        };
        a.rewrite(|l| l.extend([one("b", "df"), one("a", "id")]))
            .expect("rewrite");
        assert_eq!(names(&a), ["a", "b"]);
        assert!(a.rewrite(|l| l[0].text = "x\u{1b}[2J".into()).is_err());
        assert_eq!(a.get("a").map(|s| s.text.as_str()), Some("id"));
    }

    #[test]
    fn two_windows_lose_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("snippets.toml");
        let mut a = Store::load(&path).expect("missing is empty");
        let mut b = Store::load(&path).expect("missing is empty");
        let disk = a.add("disk", "df -h\nmount | grep \"'''\"").expect("add");
        b.add("Apache", "systemctl status apache2").expect("add");
        assert_eq!(names(&b), ["Apache", "disk"], "sorted, whatever the case");
        // `a` hasn't seen Apache yet: its next change brings it in.
        let mut s = a.get(&disk).expect("disk").clone();
        s.name = "Zdisk".into();
        a.update(s.clone()).expect("update");
        assert_eq!(names(&a), ["Apache", "Zdisk"]);
        b.remove(&disk).expect("remove");
        b.remove(&disk).expect("already gone");
        assert!(matches!(a.update(s), Err(Error::Gone)));
        let again = Store::load(&path).expect("load");
        assert_eq!(names(&again), ["Apache"]);
    }

    #[test]
    fn a_file_that_is_not_understood_is_left_alone() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("snippets.toml");
        let one = "[[snippet]]\nid = \"a\"\nname = \"n\"\ntext = \"t\"\n";
        let mut ours = Store::empty(&path);
        for (text, newer) in [
            ("version = 1\nsnippet = 3".to_owned(), false),
            ("version = 2\nshape = \"new\"".to_owned(), true),
            (format!("version = 1\n{one}{one}"), false),
            (
                format!("version = 1\n{}", one.replace("\"t\"", "\"\\u001b[2J\"")),
                false,
            ),
            ("version = 1\nfolder = \"x\"".to_owned(), false),
            ("\u{0}".to_owned(), false),
        ] {
            std::fs::write(&path, &text).expect("write");
            let e = Store::load(&path).expect_err(&text);
            assert_eq!(matches!(e, Error::Newer(_)), newer, "{e}");
            ours.add("x", "y").expect_err("not written over");
            assert_eq!(std::fs::read_to_string(&path).expect("read"), text);
        }
    }

    #[test]
    fn a_filter_finds_names_before_texts() {
        let dir = tempfile::tempdir().expect("dir");
        let mut s = Store::empty(dir.path().join("s.toml"));
        s.add("Free memory", "free -m").expect("add");
        s.add("Zeit", "date; MEMORY=1 id").expect("add");
        s.add("Диск", "df").expect("add");
        let found =
            |f: &str| -> Vec<String> { s.matches(f).iter().map(|s| s.name.clone()).collect() };
        assert_eq!(found("memory"), ["Free memory", "Zeit"]);
        assert_eq!(found("ДИ"), ["Диск"]);
        assert_eq!(found("free m"), ["Free memory"]);
        assert_eq!(found(" ").len(), 3);
    }
}
