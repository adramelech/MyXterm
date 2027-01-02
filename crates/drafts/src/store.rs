//! The folder of the drafts: `<run>-<number>.draft`, and `<run>.run`, which a living MyXterm holds a lock on.

use crate::sealed::{self, MAX_FILE};
use crate::{About, Draft, Error, KEPT, Key, MOST};
use myxterm_vault::SecretStore;
use std::collections::HashMap;
use std::fs::{File, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

const DRAFT: &str = ".draft";
const RUN: &str = ".run";
const TEMP: &str = ".tmp";

/// One draft, by the name of its file.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Id(String);

impl std::fmt::Debug for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Id({})", self.0)
    }
}

/// What a run that ended left behind.
#[derive(Clone, Debug)]
pub struct Left {
    pub id: Id,
    pub about: About,
}

/// What [`Store::left`] finds of runs that ended.
#[derive(Clone, Debug, Default)]
pub struct Found {
    /// The newest first.
    pub left: Vec<Left>,
    /// Another key, damaged, or of a newer MyXterm.
    pub unread: Vec<Id>,
}

/// The drafts of other runs, told without a key.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Others {
    /// Of runs that ended.
    pub ended: Vec<Id>,
    /// Another MyXterm has the folder open.
    pub alive: bool,
}

pub struct Store {
    dir: PathBuf,
    key: Key,
    run: String,
    /// Locked for as long as this run lives; the system gives it back after a crash too.
    _alive: File,
    next: AtomicU64,
    /// A lock over each write, so that a removed one isn't written again by an older order.
    own: Mutex<Own>,
}

#[derive(Default)]
struct Own {
    /// Those of this run, and whether they are there.
    ids: HashMap<Id, bool>,
    /// Nothing is written any more.
    ended: bool,
}

/// `<run>-<number>.draft`: the run.
fn run_of(name: &str) -> Option<&str> {
    let (run, n) = name.strip_suffix(DRAFT)?.split_once('-')?;
    let ours = is_run(run) && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    ours.then_some(run)
}

fn is_run(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The run's lock file, locked. `None`: somebody else tidied up just now.
fn alive(dir: &Path, run: &str) -> Result<Option<File>, Error> {
    let path = dir.join(format!("{run}{RUN}"));
    let f = private(&path)?;
    match f.try_lock() {
        Ok(()) => Ok(path.exists().then_some(f)),
        Err(TryLockError::WouldBlock) => Ok(None),
        // Without locks nobody could tell whose drafts are alive.
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

/// A new file that only this account can open.
fn private(path: &Path) -> io::Result<File> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(path)
}

fn gone(r: io::Result<()>) -> io::Result<()> {
    match r {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// The names in the folder that are ours. Other files there are never touched.
fn names(dir: &Path) -> io::Result<Vec<String>> {
    let all = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        all => all?,
    };
    let mut out = Vec::new();
    for e in all {
        let Ok(name) = e?.file_name().into_string() else {
            continue;
        };
        let whole = name.strip_suffix(TEMP).unwrap_or(&name);
        if run_of(whole).is_some() || name.strip_suffix(RUN).is_some_and(is_run) {
            out.push(name);
        }
    }
    out.sort_unstable();
    Ok(out)
}

/// The key for `dir`. A new one only while there are no drafts: over those of a lost one it would hide that they are lost.
pub fn key_for(dir: &Path, keychain: &dyn SecretStore) -> Result<Key, Error> {
    if let Some(key) = Key::get(keychain, dir)? {
        return Ok(key);
    }
    if names(dir)?.iter().any(|n| n.ends_with(DRAFT)) {
        return Err(Error::NoKey);
    }
    Key::get_or_make(keychain, dir)
}

/// Which drafts other runs than `own` have in `dir`. Deletes nothing.
pub fn others(dir: &Path, own: Option<&Store>) -> io::Result<Others> {
    let names = names(dir)?;
    let own = own.map(|s| s.run.as_str());
    let alive: Vec<&str> = (names.iter())
        .filter_map(|n| n.strip_suffix(RUN))
        .filter(|run| Some(*run) != own && dead(&dir.join(format!("{run}{RUN}"))).is_none())
        .collect();
    let ended = (names.iter())
        .filter(|n| run_of(n).is_some_and(|run| Some(run) != own && !alive.contains(&run)))
        .map(|n| Id(n.clone()))
        .collect();
    Ok(Others {
        ended,
        alive: !alive.is_empty(),
    })
}

/// Deletes these, of runs that ended. Needs no key.
pub fn remove(dir: &Path, ids: &[Id]) -> io::Result<()> {
    let all = ids
        .iter()
        .map(|id| gone(std::fs::remove_file(dir.join(&id.0))));
    all.fold(Ok(()), io::Result::and)
}

/// Deletes every draft in `dir`, also those of runs that ended, and the folder if nothing else is in it: they were switched
/// off. Needs no key. Those of another MyXterm that runs stay with their lock; `Ok(false)`: there is one, and it needs its key.
pub fn clear(dir: &Path, own: Option<&Store>) -> io::Result<bool> {
    let own = own.map(|s| s.run.as_str());
    let names = names(dir)?;
    let mut alive = Vec::new();
    // Held until the drafts are gone.
    let mut locks = Vec::new();
    for run in names.iter().filter_map(|n| n.strip_suffix(RUN)) {
        if Some(run) == own {
            continue;
        }
        match dead(&dir.join(format!("{run}{RUN}"))) {
            Some(lock) => locks.push(lock),
            None => alive.push(run),
        }
    }
    let mut first = Ok(());
    for name in &names {
        let run = name
            .strip_suffix(RUN)
            .or_else(|| run_of(name.strip_suffix(TEMP).unwrap_or(name)));
        if run.is_some_and(|r| alive.contains(&r)) {
            continue;
        }
        let r = gone(std::fs::remove_file(dir.join(name)));
        if first.is_ok() {
            first = r;
        }
    }
    drop(locks);
    let _ = std::fs::remove_dir(dir);
    first.map(|()| alive.is_empty())
}

/// The lock of a run that ended, held by us now.
fn dead(path: &Path) -> Option<File> {
    let f = File::options().write(true).open(path).ok()?;
    f.try_lock().is_ok().then_some(f)
}

impl Store {
    /// The drafts in `dir`, a folder of their own, which is made if it isn't there. A link is refused: it could lead into a
    /// folder that is synced or that others can read.
    pub fn open(dir: &Path, key: Key) -> Result<Store, Error> {
        if std::fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(io::Error::other("the folder for drafts is a link").into());
        }
        myxterm_paths::store::ensure_private_dir(dir)?;
        for _ in 0..8 {
            let mut id = [0; 16];
            getrandom::fill(&mut id).map_err(|_| Error::Random)?;
            let run: String = id.iter().map(|b| format!("{b:02x}")).collect();
            if let Some(alive) = alive(dir, &run)? {
                return Ok(Store {
                    dir: dir.to_owned(),
                    key,
                    run,
                    _alive: alive,
                    next: AtomicU64::new(0),
                    own: Mutex::default(),
                });
            }
        }
        Err(Error::Random)
    }

    /// The name of a draft that will be written.
    pub fn id(&self) -> Id {
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        Id(format!("{}-{n}{DRAFT}", self.run))
    }

    /// Writes it, or writes it again. One that was removed isn't written any more.
    pub fn put(&self, id: &Id, about: &About, text: &str) -> Result<(), Error> {
        let sealed = sealed::seal(&self.key, &id.0, about, text)?;
        let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        match own.ids.get(id) {
            _ if own.ended => return Ok(()),
            Some(false) => return Ok(()),
            Some(true) => {}
            None => {
                let drafts = names(&self.dir)?;
                if drafts.iter().filter(|n| n.ends_with(DRAFT)).count() >= MOST {
                    return Err(Error::Full);
                }
            }
        }
        let (path, temp) = (
            self.dir.join(&id.0),
            self.dir.join(format!("{}{TEMP}", id.0)),
        );
        gone(std::fs::remove_file(&temp))?;
        let written = private(&temp).and_then(|mut f| {
            f.write_all(&sealed)?;
            f.sync_all()
        });
        if let Err(e) = written.and_then(|()| std::fs::rename(&temp, &path)) {
            let _ = std::fs::remove_file(&temp);
            return Err(e.into());
        }
        own.ids.insert(id.clone(), true);
        Ok(())
    }

    /// The text was saved or thrown away. For those of an ended run too.
    pub fn remove(&self, id: &Id) -> io::Result<()> {
        let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        if run_of(&id.0) == Some(&self.run) {
            own.ids.insert(id.clone(), false);
        }
        gone(std::fs::remove_file(self.dir.join(&id.0)))
    }

    /// MyXterm ends, and whatever there was to ask is answered, or drafts are switched off: nothing of this run is left, and
    /// nothing is written after this.
    pub fn end(&self) -> io::Result<()> {
        let mut own = self.own.lock().unwrap_or_else(|e| e.into_inner());
        own.ended = true;
        let mut first = Ok(());
        for (id, there) in own.ids.iter_mut() {
            *there = false;
            let r = gone(std::fs::remove_file(self.dir.join(&id.0)));
            if first.is_ok() {
                first = r;
            }
        }
        first
    }

    fn read(&self, id: &Id) -> Result<Draft, Error> {
        let mut bytes = Vec::new();
        File::open(self.dir.join(&id.0))?
            .take(MAX_FILE as u64 + 1)
            .read_to_end(&mut bytes)?;
        sealed::open(&self.key, &id.0, &bytes)
    }

    /// One that [`Store::left`] told of, with its text.
    pub fn get(&self, id: &Id) -> Result<Draft, Error> {
        self.read(id)
    }

    /// What ended runs left. Deletes what is older than [`KEPT`], half-written files, and the locks of runs that left nothing.
    /// What can't be read is that old by its file's date.
    pub fn left(&self, now: u64) -> Result<Found, Error> {
        let names = names(&self.dir)?;
        let mut runs: HashMap<&str, Option<File>> = HashMap::new();
        let mut out = Found::default();
        for name in &names {
            let Some(run) = name.strip_suffix(RUN) else {
                continue;
            };
            if run == self.run {
                continue;
            }
            // Held while its drafts are looked at.
            runs.insert(run, dead(&self.dir.join(name)));
        }
        let mut stays = std::collections::HashSet::new();
        for name in &names {
            let whole = name.strip_suffix(TEMP).unwrap_or(name);
            let Some(run) = run_of(whole) else { continue };
            // No lock file: only a run that ended lost it.
            if run == self.run || matches!(runs.get(run), Some(None)) {
                continue;
            }
            let path = self.dir.join(name);
            if name.ends_with(TEMP) {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            let id = Id(name.clone());
            let (at, about) = match self.read(&id) {
                Ok(d) => (d.about.at, Some(d.about)),
                Err(_) => (written(&path).unwrap_or(now), None),
            };
            if now.saturating_sub(at) > KEPT {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            stays.insert(run);
            match about {
                Some(about) => out.left.push(Left { id, about }),
                None => out.unread.push(id),
            }
        }
        for (run, dead) in &runs {
            if dead.is_some() && !stays.contains(run) {
                let _ = std::fs::remove_file(self.dir.join(format!("{run}{RUN}")));
            }
        }
        (out.left).sort_by_key(|l| std::cmp::Reverse(l.about.at));
        Ok(out)
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // Whoever comes next tidies up if there are drafts.
        let own = self.own.get_mut().unwrap_or_else(|e| e.into_inner());
        if !own.ids.values().any(|there| *there) {
            let _ = std::fs::remove_file(self.dir.join(format!("{}{RUN}", self.run)));
        }
    }
}

fn written(path: &Path) -> Option<u64> {
    let at = std::fs::metadata(path).ok()?.modified().ok()?;
    let since = at.duration_since(SystemTime::UNIX_EPOCH);
    since.ok().as_ref().map(Duration::as_secs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Whose;
    use myxterm_vault::MemoryStore;

    const NOW: u64 = 1_800_000_000;

    fn about(path: &str, at: u64) -> About {
        About {
            whose: Whose::Here,
            path: path.into(),
            environment: None,
            encoding: "UTF-8".into(),
            base: String::new(),
            older: false,
            at,
        }
    }

    struct Place(tempfile::TempDir, MemoryStore);

    impl Place {
        fn new() -> Place {
            Place(tempfile::tempdir().expect("dir"), MemoryStore::new())
        }

        fn store(&self) -> Store {
            let key = Key::get_or_make(&self.1, &self.dir()).expect("key");
            Store::open(&self.dir(), key).expect("opens")
        }

        fn dir(&self) -> PathBuf {
            self.0.path().join("drafts")
        }

        fn files(&self) -> usize {
            std::fs::read_dir(self.dir()).expect("dir").count()
        }
    }

    fn paths(l: &[Left]) -> Vec<&str> {
        l.iter().map(|l| l.about.path.as_str()).collect()
    }

    #[test]
    fn what_a_crash_leaves_is_offered_and_what_was_saved_is_not() {
        let p = Place::new();
        let a = p.store();
        let (one, two) = (a.id(), a.id());
        a.put(&one, &about("/a", NOW - 9), "first").expect("put");
        a.put(&one, &about("/a", NOW - 5), "second").expect("again");
        a.put(&two, &about("/b", NOW - 7), "saved").expect("put");
        a.remove(&two).expect("removed");
        a.put(&two, &about("/b", NOW), "late").expect("ignored");
        // Another MyXterm: the first one is alive.
        let b = p.store();
        assert!(b.left(NOW).expect("left").left.is_empty());
        drop(a);
        let left = b.left(NOW).expect("left").left;
        assert_eq!(paths(&left), ["/a"]);
        assert_eq!(*b.get(&left[0].id).expect("reads").text, "second");
        b.remove(&left[0].id).expect("removed");
        assert!(b.left(NOW).expect("left").left.is_empty());
        assert_eq!(p.files(), 1, "only its own lock");
        drop(b);
        assert_eq!(p.files(), 0);
    }

    #[test]
    fn a_proper_end_leaves_nothing() {
        let p = Place::new();
        let a = p.store();
        let id = a.id();
        a.put(&id, &about("/a", NOW), "x").expect("put");
        a.end().expect("ends");
        a.put(&id, &about("/a", NOW), "x").expect("ignored");
        a.put(&a.id(), &about("/new", NOW), "x").expect("ignored");
        drop(a);
        assert_eq!(p.files(), 0);
        assert!(clear(&p.dir(), None).expect("cleared"));
        assert!(!p.dir().exists());
        assert!(clear(&p.dir(), None).expect("nothing there"));
    }

    #[test]
    fn old_ones_go_and_unreadable_ones_wait_for_their_key() {
        let p = Place::new();
        let a = p.store();
        for (path, at) in [
            ("/old", NOW - KEPT - 1),
            ("/new", NOW - KEPT),
            ("/clock", NOW + 99),
        ] {
            a.put(&a.id(), &about(path, at), "x").expect("put");
        }
        drop(a);
        // Half written when the power went.
        let half = format!("{}-7{DRAFT}{TEMP}", "ab".repeat(16));
        std::fs::write(p.dir().join(half), b"x").expect("write");
        std::fs::write(p.dir().join("note.txt"), b"mine").expect("write");
        let other = Store::open(
            &p.dir(),
            Key::get_or_make(&MemoryStore::new(), &p.dir()).expect("key"),
        );
        let other = other.expect("opens");
        let real = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let real = real.expect("time").as_secs();
        let found = other.left(real).expect("left");
        assert!(found.left.is_empty(), "another key");
        assert_eq!(found.unread.len(), 3, "and it says so");
        assert_eq!(p.files(), 6, "three drafts, their lock, its own, the note");
        drop(other);
        let b = p.store();
        assert_eq!(paths(&b.left(NOW).expect("left").left), ["/clock", "/new"]);
        assert!(!p.dir().join("note.txt").metadata().expect("there").is_dir());
        drop(b);
        assert!(clear(&p.dir(), None).expect("cleared"));
        let b = p.store();
        assert!(b.left(NOW).expect("left").left.is_empty());
        assert_eq!(p.files(), 2, "its lock and the note");
        // By the file's date, without the key.
        b.put(&b.id(), &about("/new", NOW), "x").expect("put");
        drop(b);
        let found = other_key(&p).left(real + KEPT + 99).expect("left");
        assert!(found.left.is_empty() && found.unread.is_empty());
        assert_eq!(p.files(), 1, "the note");
    }

    #[test]
    fn no_new_key_over_drafts_of_an_old_one() {
        let p = Place::new();
        assert!(key_for(&p.dir(), &p.1).is_ok(), "nothing there: made");
        let a = p.store();
        a.put(&a.id(), &about("/a", NOW), "x").expect("put");
        drop(a);
        assert!(key_for(&p.dir(), &p.1).is_ok());
        Key::forget(&p.1, &p.dir()).expect("gone");
        assert!(matches!(key_for(&p.dir(), &p.1), Err(Error::NoKey)));
        assert!(Key::get(&p.1, &p.dir()).expect("asked").is_none());
        let o = others(&p.dir(), None).expect("others");
        remove(&p.dir(), &o.ended).expect("removed");
        assert!(key_for(&p.dir(), &p.1).is_ok());
    }

    /// Switched off here while another one is running: its texts and the key are its own.
    #[test]
    fn a_living_run_keeps_its_drafts() {
        let p = Place::new();
        let (a, b, c) = (p.store(), p.store(), p.store());
        for s in [&a, &b, &c] {
            s.put(&s.id(), &about("/a", NOW), "x").expect("put");
        }
        drop(c);
        let o = others(&p.dir(), Some(&a)).expect("others");
        assert_eq!((o.ended.len(), o.alive), (1, true));
        a.end().expect("ends");
        assert!(!clear(&p.dir(), Some(&a)).expect("cleared"), "b runs");
        assert_eq!(p.files(), 2, "its draft and its lock");
        drop(b);
        let o = others(&p.dir(), Some(&a)).expect("others");
        assert_eq!((o.ended.len(), o.alive), (1, false));
        remove(&p.dir(), &o.ended).expect("removed");
        let o = others(&p.dir(), Some(&a)).expect("others");
        assert_eq!(o, Others::default());
        assert!(clear(&p.dir(), Some(&a)).expect("cleared"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_no_folder_for_drafts() {
        let p = Place::new();
        let real = p.0.path().join("elsewhere");
        std::fs::create_dir(&real).expect("dir");
        std::os::unix::fs::symlink(&real, p.dir()).expect("link");
        let key = Key::get_or_make(&p.1, &p.dir()).expect("key");
        assert!(Store::open(&p.dir(), key).is_err());
    }

    fn other_key(p: &Place) -> Store {
        Store::open(
            &p.dir(),
            Key::get_or_make(&MemoryStore::new(), &p.dir()).expect("key"),
        )
        .expect("opens")
    }

    #[test]
    fn there_is_a_most_and_files_are_private() {
        let p = Place::new();
        let a = p.store();
        let first = a.id();
        a.put(&first, &about("/a", NOW), "x").expect("put");
        for _ in 1..MOST {
            a.put(&a.id(), &about("/a", NOW), "x").expect("put");
        }
        assert!(matches!(
            a.put(&a.id(), &about("/a", NOW), "x"),
            Err(Error::Full)
        ));
        a.put(&first, &about("/a", NOW), "y")
            .expect("one that is there");
        #[cfg(unix)]
        for e in std::fs::read_dir(p.dir()).expect("dir") {
            use std::os::unix::fs::PermissionsExt;
            let m = e.expect("entry").metadata().expect("meta");
            assert_eq!(m.permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn the_same_server_is_the_same_way_with_the_same_keys() {
        let s = |label: &str, keys: Option<&[&str]>, way: &str| Whose::Server {
            label: label.into(),
            keys: keys.map(|k| k.iter().map(|k| (*k).to_owned()).collect()),
            way: way.into(),
            words: String::new(),
        };
        let a = s("root@web:22", Some(&["jump", "k"]), "x");
        assert!(a.same(&a));
        assert!(
            !a.same(&s("root@web:22", Some(&["jump", "k"]), "y")),
            "two machines of one image, each behind its own jump host"
        );
        assert!(!a.same(&s("root@web:22", Some(&["other", "k"]), "x")));
        assert!(!a.same(&s("root@web:22", Some(&["jump", "other"]), "x")));
        assert!(!a.same(&s("ops@web:22", Some(&["jump", "k"]), "x")));
        assert!(!a.same(&s("root@web:22", None, "x")), "nobody knows");
        let b = s("root@web:22", None, "x");
        assert!(b.same(&b) && !b.same(&s("root@web:22", None, "y")));
        assert!(!a.same(&Whose::Here) && Whose::Here.same(&Whose::Here));
    }
}
