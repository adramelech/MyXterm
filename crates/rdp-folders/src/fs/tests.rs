#![allow(clippy::disallowed_methods)] // the tests build and inspect the folders from outside
//! No way out: links at every depth, and links put in place between any two system calls (review R1 M7). The same tests run
//! on Windows with junctions; a link that can't be made fails the test.

use super::*;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

fn folder(p: &Path) -> Folder {
    #[cfg(unix)]
    let root = std::fs::File::open(p).unwrap().into();
    #[cfg(windows)]
    let root = myxterm_dir_handle::open_root(p).unwrap();
    Folder::new(root).unwrap()
}

/// A link to a folder.
fn link(at: &Path, to: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).unwrap();
    #[cfg(windows)]
    {
        // cmd takes what follows a `/` for an option.
        let path = |p: &Path| p.to_str().unwrap().replace('/', "\\");
        let out = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([path(at), path(to)])
            .output()
            .expect("cmd");
        assert!(out.status.success(), "no junction: {out:?}");
    }
}

/// The other kind of link to a folder that Windows has. `false`: this account may not make one.
#[cfg(windows)]
fn symbolic(at: &Path, to: &Path) -> bool {
    match std::os::windows::fs::symlink_dir(to, at) {
        Ok(()) => true,
        // ERROR_PRIVILEGE_NOT_HELD: neither an administrator nor developer mode.
        Err(e) if e.raw_os_error() == Some(1314) => {
            eprintln!("SKIPPED: this account may not make symbolic links ({e})");
            false
        }
        Err(e) => panic!("no symbolic link: {e}"),
    }
}

fn names(p: &str) -> Vec<String> {
    crate::names::split(p).unwrap()
}

const LOOK: Want = Want {
    kind: Kind::Any,
    make: Make::Open,
    write: false,
    delete: false,
    times: false,
    empty: false,
};
const FULL: Want = Want {
    write: true,
    delete: true,
    times: true,
    ..LOOK
};

const INSIDE: &[u8] = b"inside ";
const SECRET: &[u8] = b"SECRET!";

/// `in/a/b/f.txt` is shared, `out/b/f.txt` and `out/f.txt` are not.
struct Two {
    _t: tempfile::TempDir,
    shared: PathBuf,
    out: PathBuf,
}

fn two() -> Two {
    let t = tempfile::tempdir().unwrap();
    let (shared, out) = (t.path().join("in"), t.path().join("out"));
    std::fs::create_dir_all(shared.join("a/b")).unwrap();
    std::fs::create_dir_all(out.join("b")).unwrap();
    std::fs::write(shared.join("a/b/f.txt"), INSIDE).unwrap();
    for p in ["f.txt", "b/f.txt"] {
        std::fs::write(out.join(p), SECRET).unwrap();
    }
    Two { _t: t, shared, out }
}

impl Two {
    /// The folder outside is as it was.
    fn untouched(&self) {
        let mut all: Vec<String> = Vec::new();
        for d in ["", "b"] {
            for e in std::fs::read_dir(self.out.join(d)).unwrap() {
                all.push(e.unwrap().file_name().to_string_lossy().into_owned());
            }
        }
        all.sort();
        assert_eq!(all, ["b", "f.txt", "f.txt"]);
        for p in ["f.txt", "b/f.txt"] {
            assert_eq!(std::fs::read(self.out.join(p)).unwrap(), SECRET);
        }
    }

    /// Exchanges `in/<which>` for a link to the matching folder outside. `false`: Windows doesn't move a folder while
    /// something in it is open.
    fn swap(&self, which: &str) -> bool {
        let at = self.shared.join(which);
        if at.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            if let Err(e) = std::fs::rename(&at, self.shared.join("aside")) {
                let open = cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32));
                assert!(open, "{e}");
                return false;
            }
            let to = if which == "a" {
                self.out.clone()
            } else {
                self.out.join("b")
            };
            link(&at, &to);
        }
        true
    }
}

fn read_all(f: &Folder, n: &<Folder as Fs>::Node) -> Vec<u8> {
    let mut b = vec![0; 100];
    let k = f.read(n, 0, &mut b).unwrap();
    b.truncate(k);
    b
}

#[test]
fn links_are_refused_at_every_depth_and_never_listed() {
    links_are_refused(|at, to| {
        link(at, to);
        true
    });
}

/// Review R2 M1: a symbolic link beside the junction.
#[cfg(windows)]
#[test]
fn symbolic_links_are_refused_at_every_depth_and_never_listed() {
    links_are_refused(symbolic);
}

fn links_are_refused(link: fn(&Path, &Path) -> bool) {
    let t = two();
    if !link(&t.shared.join("l"), &t.out) {
        return;
    }
    link(&t.shared.join("a").join("l"), &t.out);
    link(&t.shared.join("back"), &t.shared.join("a"));
    let f = folder(&t.shared);
    for p in [
        "\\l",
        "\\l\\f.txt",
        "\\l\\b\\f.txt",
        "\\a\\l",
        "\\a\\l\\f.txt",
        "\\back\\b\\f.txt",
    ] {
        for want in [LOOK, FULL] {
            assert!(f.open(&names(p), want).is_err(), "{p}");
        }
    }
    for p in ["\\l\\new", "\\a\\l\\new", "\\l"] {
        for kind in [Kind::File, Kind::Folder] {
            for make in [Make::New, Make::OpenOrNew] {
                let want = Want { kind, make, ..FULL };
                assert!(f.open(&names(p), want).is_err(), "{p}");
            }
        }
    }
    let (n, _) = f.open(&names("\\a\\b\\f.txt"), FULL).unwrap();
    for to in ["\\l\\f.txt", "\\a\\l\\g.txt"] {
        for replace in [false, true] {
            let r = f.rename(&n, &names("\\a\\b\\f.txt"), &names(to), replace);
            assert!(r.is_err(), "{to}");
        }
    }
    let (root, _) = f.open(&[], LOOK).unwrap();
    let mut l = f.list(&root).unwrap();
    let mut seen = Vec::new();
    while let Some(e) = f.next(&root, &mut l, &|| Ok(())).unwrap() {
        seen.push(e.name);
    }
    assert_eq!(seen, ["a"]);
    assert_eq!(f.look_up(&root, "l"), Ok(None));
    assert!(!f.is_empty(&root).unwrap(), "links count for a deletion");
    t.untouched();
}

#[cfg(unix)]
#[test]
fn links_to_files_pipes_and_strange_names_are_no_files() {
    use std::os::unix::ffi::OsStrExt as _;
    let t = two();
    std::os::unix::fs::symlink(t.out.join("f.txt"), t.shared.join("lf")).unwrap();
    std::os::unix::fs::symlink("a/b/f.txt", t.shared.join("near")).unwrap();
    let ok = std::process::Command::new("mkfifo")
        .arg(t.shared.join("pipe"))
        .status()
        .unwrap()
        .success();
    assert!(ok);
    std::os::unix::net::UnixListener::bind(t.shared.join("s")).unwrap();
    for n in ["CON", "a:b", "dot.", "x\u{202E}y"] {
        std::fs::write(t.shared.join(n), "").unwrap();
    }
    // Not Unicode: only Linux file systems keep such a name.
    let _ = std::fs::write(t.shared.join(std::ffi::OsStr::from_bytes(b"\xff\xfe")), "");
    let f = folder(&t.shared);
    for p in ["\\lf", "\\near", "\\pipe", "\\s"] {
        for want in [LOOK, FULL] {
            // The pipe would hang here if it were opened and waited for.
            assert_eq!(
                f.open(&names(p), want).err(),
                Some(Status::ACCESS_DENIED),
                "{p}"
            );
        }
        let new = Want {
            make: Make::OpenOrNew,
            empty: true,
            ..FULL
        };
        assert!(f.open(&names(p), new).is_err(), "{p}");
    }
    let (root, _) = f.open(&[], LOOK).unwrap();
    let mut l = f.list(&root).unwrap();
    let e = f.next(&root, &mut l, &|| Ok(())).unwrap().unwrap();
    assert_eq!((e.name.as_str(), e.meta.directory), ("a", true));
    assert_eq!(f.next(&root, &mut l, &|| Ok(())), Ok(None));
    t.untouched();
}

/// Runs `act` once for every step it has, exchanging `which` at that step. Returns whether anything from outside was seen.
fn at_every_step(which: &str, act: impl Fn(&Two) -> Vec<Vec<u8>>, check: bool) -> bool {
    let (mut leaked, mut swapped) = (false, 0);
    for k in 0..64 {
        let t = Rc::new(two());
        let n = Rc::new(Cell::new(0));
        let did = Rc::new(Cell::new(None));
        let (tt, nn, w) = (Rc::clone(&t), Rc::clone(&n), which.to_string());
        let d = Rc::clone(&did);
        steps::set(Some(Box::new(move |_| {
            if nn.get() == k {
                d.set(Some(tt.swap(&w)));
            }
            nn.set(nn.get() + 1);
        })));
        let seen = act(&t);
        steps::set(None);
        leaked |= seen.iter().any(|b| b == SECRET);
        swapped += u32::from(did.get() == Some(true));
        if did.get() == Some(false) {
            // It really was the open file: with everything closed the same exchange works.
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !t.swap(which) {
                assert!(std::time::Instant::now() < end, "step {k}: never exchanged");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        if check {
            assert!(!leaked, "step {k}");
            t.untouched();
        }
        if n.get() <= k {
            assert!(swapped > 0, "nothing was exchanged");
            return leaked;
        }
    }
    panic!("more steps than expected");
}

/// R1 M7: a folder on the way becomes a link to outside between any two steps. The wrong way (look at the path, then open
/// it by the path) is caught by the same test, so the test can see a leak.
#[test]
fn an_exchange_between_any_two_steps_leads_nowhere() {
    for which in ["a", "a/b"] {
        let read = |t: &Two| {
            let f = folder(&t.shared);
            f.open(&names("\\a\\b\\f.txt"), LOOK)
                .map(|(n, _)| read_all(&f, &n))
                .into_iter()
                .collect()
        };
        assert!(!at_every_step(which, read, true));

        // Changes: made, written, renamed, deleted. The outside is checked after every run.
        let change = |t: &Two| {
            let f = folder(&t.shared);
            let from = names("\\a\\b\\f.txt");
            let new = Want {
                make: Make::New,
                kind: Kind::File,
                ..FULL
            };
            if let Ok((n, _)) = f.open(&names("\\a\\b\\g.txt"), new) {
                let _ = f.write(&n, 0, b"x");
            }
            let dir = Want {
                kind: Kind::Folder,
                ..new
            };
            let _ = f.open(&names("\\a\\b\\sub"), dir);
            let emptied = Want {
                empty: true,
                make: Make::OpenOrNew,
                kind: Kind::File,
                ..FULL
            };
            let _ = f.open(&names("\\a\\b\\h.txt"), emptied);
            if let Ok((n, _)) = f.open(&from, FULL) {
                let to = names("\\a\\b\\i.txt");
                for replace in [false, true] {
                    let _ = f.rename(&n, &from, &to, replace);
                    let _ = f.rename(&n, &to, &from, replace);
                }
                let _ = f.delete(&n, &from);
            }
            Vec::new()
        };
        at_every_step(which, change, true);

        let wrong = |t: &Two| {
            let path = t.shared.join("a").join("b").join("f.txt");
            let real = std::fs::canonicalize(&path).unwrap_or_default();
            let inside = real.starts_with(std::fs::canonicalize(&t.shared).unwrap());
            steps::reached("checked");
            if !inside {
                return Vec::new();
            }
            std::fs::read(&path).into_iter().collect()
        };
        assert!(at_every_step(which, wrong, false), "the test sees nothing");
    }
}

/// Another thread keeps exchanging the folder and the link.
#[test]
fn an_exchange_all_the_time_leads_nowhere() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let t = two();
    link(&t.shared.join("other"), &t.out);
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            let (a, o, x) = (
                t.shared.join("a"),
                t.shared.join("other"),
                t.shared.join("x"),
            );
            while !stop.load(Ordering::Relaxed) {
                // On Windows a rename fails while a file below is open; the next one gets through.
                let _ = std::fs::rename(&a, &x);
                let _ = std::fs::rename(&o, &a);
                let _ = std::fs::rename(&x, &o);
            }
        });
        let f = folder(&t.shared);
        let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
        // Counted and looked at after the end: a panic in here would leave the other thread running.
        let (mut good, mut bad, mut outside) = (0u32, 0u32, 0u32);
        while std::time::Instant::now() < end {
            match f.open(&names("\\a\\b\\f.txt"), LOOK) {
                Ok((n, _)) if read_all(&f, &n) == INSIDE => good += 1,
                Ok(_) => outside += 1,
                Err(_) => bad += 1,
            }
        }
        stop.store(true, Ordering::Relaxed);
        assert_eq!(outside, 0);
        assert!(good > 0 && bad > 0, "{good} {bad}");
    });
    t.untouched();
}

/// Review R2 S1: big files without contents don't take the reserve away: every write counts, also inside a file's size.
#[test]
fn holes_dont_fill_the_disk() {
    let t = two();
    let f = folder(&t.shared);
    let new = Want {
        make: Make::New,
        kind: Kind::File,
        ..FULL
    };
    steps::set_free(Some(RESERVE + 1000));
    let (a, _) = f.open(&names("\\one"), new).unwrap();
    let (b, _) = f.open(&names("\\two"), new).unwrap();
    for n in [&a, &b] {
        f.set_end(n, 1000).unwrap();
    }
    f.write(&a, 0, &[1; 1000]).unwrap();
    // The system's own number would have gone down.
    steps::set_free(Some(RESERVE));
    assert_eq!(f.write(&b, 0, &[1; 1000]), Err(Status::DISK_FULL));
    assert_eq!(f.write(&b, 0, &[1; 1]), Err(Status::DISK_FULL));
    steps::set_free(None);
    f.write(&b, 0, &[1; 1000]).unwrap();
}

/// Review R2 S2: an existing `.localized` can't be written to or replaced through its short name. Fails where the disk makes
/// no short names: it would prove nothing.
#[cfg(windows)]
#[test]
fn a_short_name_doesnt_get_around_the_rule_for_names() {
    let t = two();
    // `desktop.ini` and `autorun.inf` fit 8.3 and have no second name.
    let ini = t.shared.join(".localized");
    std::fs::write(&ini, INSIDE).unwrap();
    let f = folder(&t.shared);
    let short = names("\\LOCALI~1");
    let (n, _) = f.open(&short, LOOK).expect("8.3 names on");
    assert_eq!(read_all(&f, &n), INSIDE);
    drop(n);
    let emptied = Want {
        empty: true,
        make: Make::OpenOrNew,
        ..FULL
    };
    for want in [FULL, emptied] {
        assert_eq!(f.open(&short, want).err(), Some(Status::ACCESS_DENIED));
    }
    let from = names("\\a\\b\\f.txt");
    let (n, _) = f.open(&from, FULL).unwrap();
    assert_eq!(
        f.rename(&n, &from, &short, true),
        Err(Status::ACCESS_DENIED)
    );
    assert_eq!(std::fs::read(&ini).unwrap(), INSIDE);
}

/// Another file under the name of the open one is not deleted or renamed in its place.
#[cfg(unix)]
#[test]
fn only_the_open_file_goes() {
    let t = two();
    let f = folder(&t.shared);
    let p = names("\\a\\b\\f.txt");
    let (n, _) = f.open(&p, FULL).unwrap();
    std::fs::rename(t.shared.join("a/b/f.txt"), t.shared.join("a/b/old.txt")).unwrap();
    std::fs::write(t.shared.join("a/b/f.txt"), "another").unwrap();
    assert_eq!(f.delete(&n, &p), Err(Status::OBJECT_NAME_NOT_FOUND));
    assert!(f.rename(&n, &p, &names("\\z"), false).is_err());
    assert_eq!(
        std::fs::read(t.shared.join("a/b/f.txt")).unwrap(),
        b"another"
    );
}
