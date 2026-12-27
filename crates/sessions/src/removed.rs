//! `removed-sessions.toml` (SESS-119): what the user deleted lately, so that it can come back after Undo is gone.
//!
//! One record per deletion, newest last, with the sessions as they were (ids included, so favourites, recent sessions
//! and workspaces find them again) and the folders that held them. Like `sessions.toml` it has no passwords or keys:
//! sessions name their credential. A record stays for [`KEEP`], at most [`MAX_RECORDS`] of them and at most
//! [`MAX_SESSIONS`] sessions in all; the newest record always stays. A damaged file and one from a newer MyXterm are
//! never written.

use crate::{Entry, Error, FolderRecord, Op, Store};
use myxterm_paths::store::{Fingerprint, OnDisk, read_for_load, save_checked};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a deletion can be taken back.
pub const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);
pub const MAX_RECORDS: usize = 100;
/// The file is read and written while the user waits for a deletion.
pub const MAX_SESSIONS: usize = 2000;

const VERSION: u32 = 1;
pub const FILE: &str = "removed-sessions.toml";

/// One deletion.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Removal {
    /// Seconds since 1970.
    pub at: u64,
    #[serde(default, rename = "folder", skip_serializing_if = "Vec::is_empty")]
    folders: Vec<FolderRecord>,
    #[serde(default, rename = "session")]
    pub sessions: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    version: u32,
    #[serde(default, rename = "removal", skip_serializing_if = "Vec::is_empty")]
    removals: Vec<Removal>,
}

#[derive(Deserialize)]
struct VersionOnly {
    version: u32,
}

impl Removal {
    /// What deleting `sessions` (ids) and `folders` takes out of `store`.
    pub fn of(store: &Store, sessions: &[String], folders: &[Vec<String>], at: u64) -> Removal {
        let inside = |p: &[String]| folders.iter().any(|f| p.starts_with(f));
        Removal {
            at,
            folders: (store.folders.iter().filter(|p| inside(p)))
                .map(|p| FolderRecord {
                    path: p.clone(),
                    look: (store.looks.iter().find(|(q, _)| q == p))
                        .map(|(_, l)| l.clone())
                        .unwrap_or_default(),
                    sign_in: (store.folder_sign_in(p)).cloned().unwrap_or_default(),
                })
                .collect(),
            sessions: (store.entries.iter())
                .filter(|e| sessions.contains(&e.id) || inside(&e.folder))
                .cloned()
                .collect(),
        }
    }

    /// Those of its sessions that aren't among `here` ([`ids`]).
    pub fn missing<'a>(&'a self, here: &HashSet<String>) -> Vec<&'a Entry> {
        (self.sessions.iter())
            .filter(|e| !here.contains(&e.id))
            .collect()
    }

    /// The operation that brings it back ([`Store::apply`]).
    pub fn restore(&self) -> Op {
        Op::Restore(Box::new(self.clone()))
    }
}

impl Store {
    /// `removal` back in memory: sessions that are here stay as they are, and so do folders and their looks.
    pub(crate) fn restore_in_memory(&mut self, removal: Removal) -> bool {
        let back: Vec<Entry> = removal.missing(&ids(self)).into_iter().cloned().collect();
        if back.is_empty() {
            return false;
        }
        // A sign-in comes back only with its folder: one of that name made since then has sessions that never had it.
        let taken: Vec<bool> = (removal.folders.iter())
            .map(|f| self.folder_exists(&f.path))
            .collect();
        for (f, taken) in removal.folders.into_iter().zip(taken) {
            let FolderRecord {
                path,
                look,
                sign_in,
            } = f;
            if self.folders.contains(&path) {
                continue;
            }
            if !taken && !sign_in.is_empty() {
                self.sign_ins.push((path.clone(), sign_in));
            }
            if !look.is_empty() && !self.looks.iter().any(|(p, _)| *p == path) {
                self.looks.push((path.clone(), look));
            }
            self.folders.push(path);
        }
        self.folders.sort();
        self.looks.sort_by(|a, b| a.0.cmp(&b.0));
        self.sign_ins.sort_by(|a, b| a.0.cmp(&b.0));
        self.entries.extend(back);
        true
    }
}

/// The ids of the saved sessions.
pub fn ids(store: &Store) -> HashSet<String> {
    store.entries.iter().map(|e| e.id.clone()).collect()
}

fn parse(path: &Path, bytes: &[u8]) -> Result<Vec<Removal>, Error> {
    let bad = |e: String| Error::Parse(path.to_path_buf(), e);
    let text = std::str::from_utf8(bytes).map_err(|e| bad(e.to_string()))?;
    let v: VersionOnly = toml::from_str(text).map_err(|e| bad(e.to_string()))?;
    if v.version > VERSION {
        return Err(Error::ReadOnly(path.to_path_buf()));
    }
    toml::from_str::<File>(text)
        .map(|f| f.removals)
        .map_err(|e| bad(e.to_string()))
}

/// Drops what is too old or too much. A clock that went back keeps a record rather than losing it.
fn prune(list: &mut Vec<Removal>, now: u64) {
    list.retain(|r| !r.sessions.is_empty() && now.saturating_sub(r.at) <= KEEP.as_secs());
    let (mut records, mut sessions) = (0, 0);
    let keep = (list.iter().rev())
        .take_while(|r| {
            records += 1;
            sessions += r.sessions.len();
            records == 1 || (records <= MAX_RECORDS && sessions <= MAX_SESSIONS)
        })
        .count();
    list.drain(..list.len() - keep);
}

fn change(path: &Path, edit: impl FnOnce(&mut Vec<Removal>)) -> Result<(), Error> {
    // Any file there counts as changed: what it holds now is what is edited.
    save_checked(path, Fingerprint::MISSING, false, |disk| {
        let mut removals = match disk {
            OnDisk::Changed(Some(b)) => parse(path, &b)?,
            _ => Vec::new(),
        };
        edit(&mut removals);
        let file = File {
            version: VERSION,
            removals,
        };
        let text = toml::to_string_pretty(&file)
            .map_err(|e| Error::Parse(path.to_path_buf(), e.to_string()))?;
        let head =
            "# Sessions deleted in MyXterm lately. No passwords or keys are stored here.\n\n";
        Ok::<_, Error>(format!("{head}{text}").into_bytes())
    })
    .map(|_| ())
    .map_err(|e| match e {
        Error::Io(_, e) => Error::Io(path.to_path_buf(), e),
        e => e,
    })
}

/// The file beside the saved sessions of `store`.
pub fn path_for(store: &Store) -> PathBuf {
    store.path().with_file_name(FILE)
}

/// Keeps `removal`. A session in it that an older record has too (deleted, restored, deleted again) stays in this one
/// only.
pub fn keep(path: &Path, removal: Removal) -> Result<(), Error> {
    if removal.sessions.is_empty() {
        return Ok(());
    }
    change(path, |list| {
        let ids: HashSet<&str> = removal.sessions.iter().map(|e| e.id.as_str()).collect();
        for r in list.iter_mut() {
            r.sessions.retain(|e| !ids.contains(e.id.as_str()));
        }
        let now = removal.at;
        list.push(removal);
        prune(list, now);
    })
}

/// The records that hold a session that isn't among `here` ([`ids`]), newest first.
pub fn list(path: &Path, here: &HashSet<String>, now: u64) -> Result<Vec<Removal>, Error> {
    let bytes = read_for_load(path).map_err(|e| Error::Io(path.to_path_buf(), e))?;
    let mut all = bytes.map_or(Ok(Vec::new()), |b| parse(path, &b))?;
    prune(&mut all, now);
    all.retain(|r| !r.missing(here).is_empty());
    all.reverse();
    Ok(all)
}

/// Forgets every record for good.
pub fn forget_all(path: &Path) -> Result<(), Error> {
    if !path.exists() {
        return Ok(());
    }
    change(path, Vec::clear)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry;

    const DAY: u64 = 24 * 60 * 60;
    const T: u64 = 1_800_000_000;

    fn p(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    fn store(dir: &Path) -> Store {
        let mut s = Store::load(dir.join("sessions.toml")).expect("store");
        for (name, folder) in [("a", p(&["DC"])), ("b", p(&["DC", "Core"])), ("c", p(&[]))] {
            let mut e = entry(name, "192.0.2.1", None, None);
            e.folder = folder;
            e.environment = Some("PROD".into());
            s.add(e).expect("add");
        }
        s.apply(Op::CreateFolder(p(&["DC", "Empty"])))
            .expect("folder");
        s.apply(Op::SetFolderHeading {
            path: p(&["DC", "Empty"]),
            heading: Some("Rack".into()),
        })
        .expect("heading");
        s
    }

    /// Deletes as the app does: kept first, then gone.
    fn delete(s: &mut Store, ids: &[String], folders: &[Vec<String>], at: u64) {
        let r = Removal::of(s, ids, folders, at);
        keep(&path_for(s), r).expect("kept");
        let mut ops: Vec<Op> = folders.iter().cloned().map(Op::DeleteFolder).collect();
        if !ids.is_empty() {
            ops.push(Op::DeleteSessions(ids.to_vec()));
        }
        s.apply(Op::Batch(ops)).expect("deleted");
    }

    #[test]
    fn a_deleted_folder_comes_back_as_it_was() {
        let d = tempfile::tempdir().expect("temp");
        let mut s = store(d.path());
        let (before, folders) = (s.entries().to_vec(), s.folders());
        let looks = s.folder_looks().to_vec();
        delete(&mut s, &[], &[p(&["DC"])], T);
        assert_eq!(s.entries().len(), 1);

        // Another run of the app.
        let mut s = Store::load(s.path()).expect("store");
        let found = list(&path_for(&s), &ids(&s), T + DAY).expect("list");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].missing(&ids(&s)).len(), 2);
        let undo = s.apply(found[0].restore()).expect("restored");
        let mut now = s.entries().to_vec();
        now.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(now, before, "same ids, folders and environment");
        assert_eq!(s.folders(), folders);
        assert_eq!(s.folder_looks(), looks);
        assert!(
            list(&path_for(&s), &ids(&s), T + DAY)
                .expect("list")
                .is_empty()
        );
        // The restore can be undone, and then it is listed again.
        s.undo(undo.expect("undo")).expect("undone");
        assert_eq!(
            list(&path_for(&s), &ids(&s), T + DAY).expect("list").len(),
            1
        );
    }

    #[test]
    fn what_is_here_is_never_replaced() {
        let d = tempfile::tempdir().expect("temp");
        let mut s = store(d.path());
        let all: Vec<String> = s.entries().iter().map(|e| e.id.clone()).collect();
        delete(&mut s, &all[..2], &[], T);
        let r = list(&path_for(&s), &ids(&s), T).expect("list").remove(0);
        s.apply(r.restore()).expect("restored");
        let mut e = s.get(&all[0]).expect("a").clone();
        e.host = "192.0.2.9".into();
        s.update(e).expect("edited");
        delete(&mut s, &all[1..2], &[], T + 1);
        // The older record had both; only "b" is missing, and it is in the newer one alone.
        let found = list(&path_for(&s), &ids(&s), T + 1).expect("list");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].at, T + 1);
        // The old record in full, as another window may still show it: the edited session stays edited.
        s.apply(r.restore()).expect("restored");
        assert_eq!(s.get(&all[0]).expect("a").host, "192.0.2.9");
        assert_eq!(s.entries().len(), 3);
        assert!(s.apply(r.restore()).expect("nothing to do").is_none());
    }

    #[test]
    fn old_and_many_records_go_but_never_the_newest() {
        let one = |at, n: usize| Removal {
            at,
            sessions: (0..n)
                .map(|i| Entry {
                    id: format!("{at}-{i}"),
                    ..Entry::default()
                })
                .collect(),
            ..Removal::default()
        };
        let mut l = vec![one(T - 31 * DAY, 1), one(T - 29 * DAY, 1), one(T + DAY, 1)];
        prune(&mut l, T);
        assert_eq!(l.len(), 2, "a clock that went back loses nothing");
        let mut l: Vec<Removal> = (0..150).map(|i| one(T + i, 1)).collect();
        prune(&mut l, T + 150);
        assert_eq!((l.len(), l[0].at), (MAX_RECORDS, T + 50));
        let mut l = vec![one(T, 5), one(T + 1, MAX_SESSIONS + 1)];
        prune(&mut l, T + 1);
        assert_eq!((l.len(), l[0].at), (1, T + 1));
    }

    #[test]
    fn a_file_that_cant_be_read_is_left_alone() {
        let d = tempfile::tempdir().expect("temp");
        let s = store(d.path());
        let path = path_for(&s);
        let all: Vec<String> = s.entries().iter().map(|e| e.id.clone()).collect();
        for text in ["version = 2\n", "version = 1\nnew = true\n", "\u{0}"] {
            std::fs::write(&path, text).expect("write");
            assert!(
                keep(&path, Removal::of(&s, &all, &[], T)).is_err(),
                "{text}"
            );
            assert!(list(&path, &ids(&s), T).is_err());
            assert!(forget_all(&path).is_err());
            assert_eq!(std::fs::read_to_string(&path).expect("read"), text);
        }
    }

    #[test]
    fn forgotten_is_gone_from_the_disk() {
        let d = tempfile::tempdir().expect("temp");
        let mut s = store(d.path());
        let path = path_for(&s);
        forget_all(&path).expect("no file is fine");
        assert!(!path.exists());
        delete(&mut s, &[], &[p(&["DC"])], T);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("file").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        forget_all(&path).expect("forgotten");
        assert!(
            !std::fs::read_to_string(&path)
                .expect("read")
                .contains("192.0.2.1")
        );
        assert!(!myxterm_paths::store::backup_path(&path).exists());
        assert!(list(&path, &ids(&s), T).expect("list").is_empty());
    }
}
