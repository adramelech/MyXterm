//! The folder of the drafts: `<run>-<number>.draft`, and `<run>.run`, which a living MyXterm holds a lock on.

use crate::sealed::{self, MAX_FILE};
use crate::{About, Draft, Error, KEPT, Key, MOST};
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

/// Deletes every draft in `dir`, also those of other runs, and the folder if nothing else is in it: they were switched off.
/// Needs no key.
pub fn clear(dir: &Path) -> io::Result<()> {
    let mut first = Ok(());
    for name in names(dir)? {
        let path = dir.join(&name);
        // The lock of a run that is alive stays.
        if name.ends_with(RUN) && dead(&path).is_none() {
            continue;
        }
        let r = gone(std::fs::remove_file(path));
        if first.is_ok() {
            first = r;
        }
    }
    let _ = std::fs::remove_dir(dir);
    first
}

/// The lock of a run that ended, held by us now.
fn dead(path: &Path) -> Option<File> {
    let f = File::options().write(true).open(path).ok()?;
    f.try_lock().is_ok().then_some(f)
}

impl Store {
    /// The drafts in `dir`, a folder of their own, which is made if it isn't there.
    pub fn open(dir: &Path, key: Key) -> Result<Store, Error> {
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

    /// What ended runs left, the newest first. Deletes what is older than [`KEPT`], half-written files, and the locks of runs
    /// that left nothing. What can't be read (another key, a newer MyXterm) stays until it is that old by its file's date.
    pub fn left(&self, now: u64) -> Result<Vec<Left>, Error> {
        let names = names(&self.dir)?;
        let mut runs: HashMap<&str, Option<File>> = HashMap::new();
        let mut out = Vec::new();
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
            out.extend(about.map(|about| Left { id, about }));
        }
        for (run, dead) in &runs {
            if dead.is_some() && !stays.contains(run) {
                let _ = std::fs::remove_file(self.dir.join(format!("{run}{RUN}")));
            }
        }
        out.sort_by_key(|l| std::cmp::Reverse(l.about.at));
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
            at,
        }
    }

    struct Place(tempfile::TempDir, MemoryStore);

    impl Place {
        fn new() -> Place {
            Place(tempfile::tempdir().expect("dir"), MemoryStore::new())
        }

        fn store(&self) -> Store {
            let key = Key::get_or_make(&self.1).expect("key");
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
        assert!(b.left(NOW).expect("left").is_empty());
        drop(a);
        let left = b.left(NOW).expect("left");
        assert_eq!(paths(&left), ["/a"]);
        assert_eq!(*b.get(&left[0].id).expect("reads").text, "second");
        b.remove(&left[0].id).expect("removed");
        assert!(b.left(NOW).expect("left").is_empty());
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
        clear(&p.dir()).expect("cleared");
        assert!(!p.dir().exists());
        clear(&p.dir()).expect("nothing there");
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
            Key::get_or_make(&MemoryStore::new()).expect("key"),
        );
        let other = other.expect("opens");
        let real = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let real = real.expect("time").as_secs();
        assert!(other.left(real).expect("left").is_empty(), "another key");
        assert_eq!(p.files(), 6, "three drafts, their lock, its own, the note");
        drop(other);
        let b = p.store();
        assert_eq!(paths(&b.left(NOW).expect("left")), ["/clock", "/new"]);
        assert!(!p.dir().join("note.txt").metadata().expect("there").is_dir());
        drop(b);
        clear(&p.dir()).expect("cleared");
        let b = p.store();
        assert!(b.left(NOW).expect("left").is_empty());
        assert_eq!(p.files(), 2, "its lock and the note");
        // By the file's date, without the key.
        assert!(
            other_key(&p)
                .left(real + KEPT + 99)
                .expect("left")
                .is_empty()
        );
    }

    fn other_key(p: &Place) -> Store {
        Store::open(
            &p.dir(),
            Key::get_or_make(&MemoryStore::new()).expect("key"),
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
    fn the_same_server_is_the_one_with_the_same_key() {
        let s = |label: &str, key: Option<&str>, way: &str| Whose::Server {
            label: label.into(),
            key: key.map(Into::into),
            way: way.into(),
        };
        let a = s("root@web:22", Some("k"), "x");
        assert!(a.same(&s("root@web:22", Some("k"), "another way")));
        assert!(!a.same(&s("root@web:22", Some("other"), "x")));
        assert!(!a.same(&s("ops@web:22", Some("k"), "x")));
        assert!(!a.same(&s("root@web:22", None, "x")), "nobody knows");
        let b = s("root@web:22", None, "x");
        assert!(b.same(&b) && !b.same(&s("root@web:22", None, "y")));
        assert!(!a.same(&Whose::Here) && Whose::Here.same(&Whose::Here));
    }
}
