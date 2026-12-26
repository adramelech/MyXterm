//! `virtual-hosts.toml`, the saved servers without their secrets: read once, changed one step at a time.
//!
//! Each change is applied to what the file holds at that moment, under the write lock of [`myxterm_paths::store`]: a
//! second MyXterm that added or removed servers in the meantime loses nothing. A damaged file and one from a newer
//! MyXterm are never written.

use std::fmt;
use std::io;
use std::path::PathBuf;

use myxterm_paths::store::{Fingerprint, OnDisk, read_for_load, save_checked};
use serde::{Deserialize, Serialize};

use crate::{MAX_SERVERS, Server};

const VERSION: u32 = 1;
/// Larger files are not read.
const MAX_FILE: usize = 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    #[serde(default, rename = "server", skip_serializing_if = "Vec::is_empty")]
    servers: Vec<Server>,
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
            Error::Full => write!(f, "there are {MAX_SERVERS} servers already"),
            Error::Gone => write!(f, "the server was removed in another window"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    disk: Fingerprint,
    /// Sorted by name.
    list: Vec<Server>,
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

    pub fn all(&self) -> &[Server] {
        &self.list
    }

    pub fn get(&self, id: &str) -> Option<&Server> {
        self.list.iter().find(|s| s.id == id)
    }

    /// Adds a server and returns its id; the one given is replaced.
    pub fn add(&mut self, mut s: Server) -> Result<String, Error> {
        s.id = new_id().map_err(|e| Error::Io(self.path.clone(), e))?;
        let id = s.id.clone();
        self.change(|list| {
            if list.len() >= MAX_SERVERS {
                return Err(Error::Full);
            }
            list.push(s);
            Ok(())
        })?;
        Ok(id)
    }

    pub fn update(&mut self, s: Server) -> Result<(), Error> {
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

    fn change(
        &mut self,
        step: impl FnOnce(&mut Vec<Server>) -> Result<(), Error>,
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
                servers: next.clone(),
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

fn sort(list: &mut [Server]) {
    list.sort_by_cached_key(|s| (s.name.to_lowercase(), s.id.clone()));
}

fn parse(path: &std::path::Path, bytes: &[u8]) -> Result<Vec<Server>, Error> {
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
        .servers;
    if list.len() > MAX_SERVERS {
        return Err(damaged(format!("more than {MAX_SERVERS} servers")));
    }
    let mut ids = std::collections::HashSet::new();
    for s in &list {
        // Edited by hand or copied from somewhere: the same rules as for a new one, nothing dropped in silence.
        if s.check().is_err() || !ids.insert(&s.id) {
            return Err(damaged(format!("server \u{201c}{}\u{201d}", s.id)));
        }
    }
    sort(&mut list);
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kind;

    fn server(name: &str) -> Server {
        Server {
            id: String::new(),
            kind: Kind::Proxmox,
            name: name.into(),
            host: "pve.example.test".into(),
            port: 8006,
            token: "ops@pve!myxterm".into(),
            credential: "c1".into(),
            environment: Some("prod".into()),
        }
    }

    #[test]
    fn two_windows_lose_nothing_and_the_file_holds_no_secret() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("virtual-hosts.toml");
        let mut a = Store::load(&path).expect("missing is empty");
        let mut b = Store::load(&path).expect("missing is empty");
        let id = a.add(server("rack")).expect("add");
        b.add(server("Attic")).expect("add");
        let mut s = a.get(&id).expect("there").clone();
        s.name = "Rack 2".into();
        a.update(s.clone()).expect("update");
        let names: Vec<_> = a.all().iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Attic", "Rack 2"]);
        b.remove(&id).expect("remove");
        assert!(matches!(a.update(s), Err(Error::Gone)));
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains("ops@pve!myxterm") && !text.contains("secret"));
    }

    #[test]
    fn a_file_that_is_not_understood_is_left_alone() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("virtual-hosts.toml");
        let mut good = Store::empty(&path);
        good.add(server("rack")).expect("add");
        let text = std::fs::read_to_string(&path).expect("read");
        for (from, to, newer) in [
            ("version = 1", "version = 2", true),
            ("pve.example.test", "pve.example.test/x", false),
            ("ops@pve!myxterm", "ops", false),
            ("port = 8006", "port = 0", false),
            ("port = 8006", "port = 8006\nsecret = \"x\"", false),
        ] {
            let bad = text.replace(from, to);
            assert_ne!(bad, text);
            std::fs::write(&path, &bad).expect("write");
            let e = Store::load(&path).expect_err(&bad);
            assert_eq!(matches!(e, Error::Newer(_)), newer, "{e}");
            good.add(server("x")).expect_err("not written over");
            assert_eq!(std::fs::read_to_string(&path).expect("read"), bad);
        }
    }
}
