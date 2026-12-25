#![allow(clippy::disallowed_methods)] // the tests build and inspect the folders from outside
//! The service as the helper sees it: requests as frames, answers as frames.

use super::*;
use crate::fs::{RESERVE, Want};
use myxterm_rdp::folders::{Entry, encode, encode_reset};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;

type Hook = Arc<dyn Fn(&str) + Send + Sync>;

/// The real folder with a place to wait in before every call.
struct Hooked {
    fs: Folder,
    before: Hook,
    /// Every file's bytes are in the cloud, and so much space is free.
    cloud: Option<u64>,
}

macro_rules! hooked {
    ($self:ident, $name:ident($($a:expr),*)) => {{
        ($self.before)(stringify!($name));
        $self.fs.$name($($a),*)
    }};
}

impl Fs for Hooked {
    type Node = <Folder as Fs>::Node;
    type Listing = <Folder as Fs>::Listing;
    fn open(&self, names: &[String], want: Want) -> Result<(Self::Node, bool), Status> {
        hooked!(self, open(names, want))
    }
    fn meta(&self, n: &Self::Node) -> Result<Meta, Status> {
        let mut m = hooked!(self, meta(n))?;
        if self.cloud.is_some() && !m.directory {
            m.attributes |= crate::fs::CLOUD;
        }
        Ok(m)
    }
    fn id(&self, n: &Self::Node) -> Result<(u64, u64), Status> {
        hooked!(self, id(n))
    }
    fn read(&self, n: &Self::Node, o: u64, b: &mut [u8]) -> Result<usize, Status> {
        hooked!(self, read(n, o, b))
    }
    fn write(&self, n: &Self::Node, o: u64, d: &[u8]) -> Result<(), Status> {
        hooked!(self, write(n, o, d))
    }
    fn set_end(&self, n: &Self::Node, s: u64) -> Result<(), Status> {
        hooked!(self, set_end(n, s))
    }
    fn set_times(&self, n: &Self::Node, c: i64, a: i64, w: i64) -> Result<(), Status> {
        hooked!(self, set_times(n, c, a, w))
    }
    fn flush(&self, n: &Self::Node) -> Result<(), Status> {
        hooked!(self, flush(n))
    }
    fn mark(&self, n: &Self::Node) {
        hooked!(self, mark(n))
    }
    fn list(&self, n: &Self::Node) -> Result<Self::Listing, Status> {
        hooked!(self, list(n))
    }
    fn next(
        &self,
        n: &Self::Node,
        l: &mut Self::Listing,
        go: &dyn Fn() -> Result<(), Status>,
    ) -> Result<Option<Entry>, Status> {
        hooked!(self, next(n, l, go))
    }
    fn look_up(&self, n: &Self::Node, name: &str) -> Result<Option<Entry>, Status> {
        hooked!(self, look_up(n, name))
    }
    fn is_empty(&self, n: &Self::Node) -> Result<bool, Status> {
        hooked!(self, is_empty(n))
    }
    fn delete(&self, n: &Self::Node, names: &[String]) -> Result<(), Status> {
        hooked!(self, delete(n, names))
    }
    fn rename(&self, n: &Self::Node, f: &[String], t: &[String], r: bool) -> Result<(), Status> {
        hooked!(self, rename(n, f, t, r))
    }
    fn volume(&self) -> Result<(u64, u64), Status> {
        let (total, free) = hooked!(self, volume())?;
        Ok((total, self.cloud.unwrap_or(free)))
    }
    fn same_name(a: &str, b: &str) -> bool {
        Folder::same_name(a, b)
    }
}

struct Kit {
    folders: Folders,
    now: Arc<AtomicU64>,
    next: u32,
}

fn folder(path: &Path) -> Folder {
    open_root(path).unwrap().0
}

impl Kit {
    fn new(shares: &[(&Path, bool)]) -> Kit {
        Kit::hooked(shares, Arc::new(|_| {}))
    }

    fn hooked(shares: &[(&Path, bool)], before: Hook) -> Kit {
        Kit::made(shares, before, None, IDLE)
    }

    fn made(shares: &[(&Path, bool)], before: Hook, cloud: Option<u64>, idle: Duration) -> Kit {
        let now = Arc::new(AtomicU64::new(1000));
        let clock = Arc::clone(&now);
        let folders = Folders::with(
            shares
                .iter()
                .map(|(p, c)| {
                    let fs = Hooked {
                        fs: folder(p),
                        before: Arc::clone(&before),
                        cloud,
                    };
                    (fs, *c)
                })
                .collect(),
            Box::new(move || Duration::from_secs(clock.load(Ordering::SeqCst))),
            idle,
        );
        Kit {
            folders,
            now,
            next: 1,
        }
    }

    fn post(&mut self, share: u8, op: Op) -> u32 {
        let id = self.next;
        self.next += 1;
        for f in encode(&Request { id, share, op }) {
            self.folders.event(f[4], &f[5..]).unwrap();
        }
        id
    }

    fn reply(&self) -> Option<Reply> {
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            if let Some(f) = self.folders.take() {
                match Command::decode(f[4], &f[5..]).unwrap() {
                    Command::Folder(r) => return Some(r),
                    other => panic!("{other:?}"),
                }
            }
            std::thread::sleep(Duration::from_micros(50));
        }
        None
    }

    /// The whole answer, pieces put together.
    fn ask_on(&mut self, share: u8, op: Op) -> Result<Answer, Status> {
        let id = self.post(share, op);
        let mut all = Vec::new();
        loop {
            let r = self.reply().expect("an answer");
            assert_eq!(r.id, id);
            match r.result {
                Ok(Answer::Data { bytes, more }) => {
                    all.extend(bytes);
                    if !more {
                        return Ok(Answer::Data {
                            bytes: all,
                            more: false,
                        });
                    }
                }
                r => return r,
            }
        }
    }

    fn ask(&mut self, op: Op) -> Result<Answer, Status> {
        self.ask_on(0, op)
    }

    fn open_raw(&mut self, o: Open) -> Result<(u32, How), Status> {
        match self.ask(Op::Open(o))? {
            Answer::Opened { file, how } => Ok((file, how)),
            a => panic!("{a:?}"),
        }
    }

    fn open(&mut self, path: &str, access: u32, disposition: u32) -> Result<u32, Status> {
        self.open_raw(Open {
            path: path.into(),
            access,
            disposition,
            options: 0,
        })
        .map(|r| r.0)
    }

    fn read(&mut self, file: u32, offset: u64, len: u32) -> Result<Vec<u8>, Status> {
        match self.ask(Op::Read { file, offset, len })? {
            Answer::Data { bytes, .. } => Ok(bytes),
            a => panic!("{a:?}"),
        }
    }

    fn write(&mut self, file: u32, offset: u64, data: &[u8]) -> Result<Answer, Status> {
        self.ask(Op::Write {
            file,
            offset,
            data: data.to_vec(),
        })
    }

    fn close(&mut self, file: u32) -> Result<Answer, Status> {
        self.ask(Op::Close { file })
    }

    fn list(&mut self, dir: &str, pattern: &str) -> Result<Vec<String>, Status> {
        let file = self.open(dir, READ, 1)?;
        let mut out = Vec::new();
        let mut first = Some(format!("{}\\{pattern}", dir.trim_end_matches('\\')));
        loop {
            match self.ask(Op::List {
                file,
                pattern: first.take(),
            })? {
                Answer::Entry(Some(e)) => out.push(e.name),
                Answer::Entry(None) => break,
                a => panic!("{a:?}"),
            }
        }
        self.close(file)?;
        out.sort();
        Ok(out)
    }
}

const READ: u32 = 0x8000_0000;
const WRITE: u32 = 0xC000_0000;
const ALL: u32 = 0x1000_0000;

/// Names, contents and change times below a folder.
fn state(p: &Path) -> BTreeMap<String, (Option<Vec<u8>>, std::time::SystemTime)> {
    fn walk(
        top: &Path,
        p: &Path,
        out: &mut BTreeMap<String, (Option<Vec<u8>>, std::time::SystemTime)>,
    ) {
        for e in std::fs::read_dir(p).unwrap() {
            let e = e.unwrap();
            let m = e.path().symlink_metadata().unwrap();
            let name = e
                .path()
                .strip_prefix(top)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let bytes = m.is_file().then(|| std::fs::read(e.path()).unwrap());
            out.insert(name, (bytes, m.modified().unwrap()));
            if m.is_dir() {
                walk(top, &e.path(), out);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(p, p, &mut out);
    out
}

fn tree() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    let p = t.path();
    std::fs::create_dir(p.join("d")).unwrap();
    std::fs::create_dir(p.join("e")).unwrap();
    std::fs::write(p.join("a.txt"), "content of a").unwrap();
    std::fs::write(p.join("d/b.txt"), "content of b").unwrap();
    t
}

/// R1 M7: every way to change something, on a read-only folder (nothing changes) and on a writable one (every row does
/// change it, so the row means something).
#[test]
fn read_only_refuses_every_kind_of_change() {
    type Row = (&'static str, fn(&mut Kit));
    fn made(k: &mut Kit, disposition: u32, options: u32) {
        let r = k.open_raw(Open {
            path: "\\new".into(),
            access: READ,
            disposition,
            options,
        });
        if let Ok((f, _)) = r {
            let _ = k.close(f);
        }
    }
    fn emptied(k: &mut Kit, disposition: u32) {
        if let Ok(f) = k.open("\\a.txt", READ, disposition) {
            let _ = k.close(f);
        }
    }
    /// The best handle this folder gives for a file.
    fn best(k: &mut Kit, path: &str) -> u32 {
        k.open(path, ALL, 1)
            .or_else(|_| k.open(path, 0x0200_0000, 1))
            .unwrap()
    }
    let rows: &[Row] = &[
        ("supersede new", |k| made(k, 0, 0)),
        ("create", |k| made(k, 2, 0)),
        ("open if", |k| made(k, 3, 0)),
        ("overwrite if", |k| made(k, 5, 0)),
        ("create folder", |k| made(k, 2, 1)),
        ("open-if folder", |k| made(k, 3, 1)),
        ("supersede", |k| emptied(k, 0)),
        ("overwrite", |k| emptied(k, 4)),
        ("overwrite if there", |k| emptied(k, 5)),
        ("delete on close", |k| {
            if let Ok((f, _)) = k.open_raw(Open {
                path: "\\a.txt".into(),
                access: READ,
                disposition: 1,
                options: 0x1000,
            }) {
                let _ = k.close(f);
            }
        }),
        ("write", |k| {
            let f = best(k, "\\a.txt");
            let _ = k.write(f, 0, b"X");
        }),
        ("set end", |k| {
            let f = best(k, "\\a.txt");
            let _ = k.ask(Op::SetEnd { file: f, size: 3 });
        }),
        ("set allocation", |k| {
            let f = best(k, "\\a.txt");
            let _ = k.ask(Op::SetAllocation { file: f, size: 3 });
        }),
        ("set times", |k| {
            let f = best(k, "\\a.txt");
            let _ = k.ask(Op::SetTimes {
                file: f,
                created: 0,
                accessed: 0,
                written: 126_000_000_000_000_000,
            });
        }),
        ("delete", |k| {
            let f = best(k, "\\a.txt");
            let _ = k.ask(Op::SetDelete { file: f, on: true });
            let _ = k.close(f);
        }),
        ("delete folder", |k| {
            let f = best(k, "\\e");
            let _ = k.ask(Op::SetDelete { file: f, on: true });
            let _ = k.close(f);
        }),
        ("rename", |k| {
            let f = best(k, "\\a.txt");
            let _ = k.ask(Op::Rename {
                file: f,
                path: "\\z.txt".into(),
                replace: false,
            });
        }),
        ("rename over", |k| {
            let f = best(k, "\\a.txt");
            let _ = k.ask(Op::Rename {
                file: f,
                path: "\\d\\b.txt".into(),
                replace: true,
            });
        }),
    ];
    for (what, run) in rows {
        for changes in [false, true] {
            let t = tree();
            let before = state(t.path());
            let mut k = Kit::new(&[(t.path(), changes)]);
            run(&mut k);
            let same = state(t.path()) == before;
            assert_eq!(same, !changes, "{what}, changes allowed: {changes}");
            assert_eq!(
                k.folders.changes() == Changes::default(),
                !changes || *what == "set times",
                "{what}"
            );
        }
    }
}

/// Every disposition with every single access and option bit: nothing changes, nothing is made.
#[test]
fn read_only_holds_for_every_bit_of_an_open() {
    let t = tree();
    let before = state(t.path());
    let mut k = Kit::new(&[(t.path(), false)]);
    let bits = || std::iter::once(0u32).chain((0..32).map(|b| 1 << b));
    for path in ["\\a.txt", "\\new", "\\e"] {
        for disposition in 0..7 {
            for access in bits() {
                for options in bits() {
                    let r = k.open_raw(Open {
                        path: path.into(),
                        access: access | 1,
                        disposition,
                        options,
                    });
                    if let Ok((f, how)) = r {
                        assert_eq!(how, How::Opened);
                        k.close(f).unwrap();
                    }
                }
            }
        }
    }
    assert_eq!(state(t.path()), before);
}

/// The answers a program on the server needs to see (R1 S5).
#[test]
fn read_only_answers() {
    let t = tree();
    let mut k = Kit::new(&[(t.path(), false)]);
    assert_eq!(k.open("\\a.txt", WRITE, 1), Err(Status::ACCESS_DENIED));
    assert_eq!(k.open("\\new", READ, 2), Err(Status::MEDIA_WRITE_PROTECTED));
    assert_eq!(k.open("\\new", READ, 3), Err(Status::MEDIA_WRITE_PROTECTED));
    assert!(k.open("\\a.txt", READ, 3).is_ok());
    let f = k.open("\\a.txt", 0x0200_0000, 1).unwrap();
    assert_eq!(k.read(f, 0, 100).unwrap(), b"content of a");
    let Ok(Answer::Info(m)) = k.ask(Op::Info { file: f }) else {
        panic!()
    };
    assert_eq!(m.attributes & crate::fs::READ_ONLY, 0, "the volume says it");
    let v = k.ask(Op::Volume).unwrap();
    assert!(
        matches!(v, Answer::Volume { free: 0, read_only: true, total } if total > 0),
        "{v:?}"
    );
    let lock = Op::Lock {
        file: f,
        kind: LockKind::Exclusive,
        ranges: vec![(0, 1)],
    };
    assert_eq!(k.ask(lock), Ok(Answer::Done));
}

#[test]
fn files_are_made_read_written_listed_renamed_and_deleted() {
    let t = tree();
    let mut k = Kit::new(&[(t.path(), true)]);
    let (f, how) = k
        .open_raw(Open {
            path: "\\d\\new.txt".into(),
            access: WRITE,
            disposition: 2,
            options: 0x40,
        })
        .unwrap();
    assert_eq!(how, How::Created);
    let big: Vec<u8> = (0..MAX_PIECE * 3 + 7).map(|i| (i * 7) as u8).collect();
    assert_eq!(k.write(f, 0, &big), Ok(Answer::Written(big.len() as u32)));
    assert!(k.folders.writing());
    assert!(k.read(f, 0, big.len() as u32 + 100).unwrap() == big);
    assert_eq!(k.read(f, big.len() as u64, 10).unwrap(), b"", "the end");
    assert_eq!(k.close(f), Ok(Answer::Done));
    assert!(!k.folders.writing());
    assert!(std::fs::read(t.path().join("d/new.txt")).unwrap() == big);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |p: &str| {
            std::fs::metadata(t.path().join(p))
                .unwrap()
                .permissions()
                .mode()
        };
        assert_eq!(mode("d/new.txt") & 0o111, 0, "never a program");
    }

    let strs = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(k.list("\\d", "*").unwrap(), strs(&["b.txt", "new.txt"]));
    assert_eq!(k.list("\\d", "B*").unwrap(), strs(&["b.txt"]));
    assert_eq!(k.list("\\d", "new.txt").unwrap(), strs(&["new.txt"]));
    assert_eq!(k.list("\\d", "no").unwrap(), strs(&[]));
    assert_eq!(k.list("", "*").unwrap(), strs(&["a.txt", "d", "e"]));

    // A file open while the folder above it moves: still the same file, also for its deletion.
    let f = k.open("\\d\\new.txt", ALL, 1).unwrap();
    let d = k.open("\\d", ALL, 1).unwrap();
    let to = |file, path: &str, replace| Op::Rename {
        file,
        path: path.into(),
        replace,
    };
    if cfg!(unix) {
        assert_eq!(k.ask(to(d, "\\moved", false)), Ok(Answer::Done));
        assert_eq!(k.ask(Op::SetDelete { file: f, on: true }), Ok(Answer::Done));
        assert!(
            t.path().join("moved/new.txt").exists(),
            "not before the close"
        );
        assert_eq!(
            k.open("\\moved\\new.txt", READ, 1),
            Err(Status::DELETE_PENDING)
        );
        assert_eq!(k.close(f), Ok(Answer::Done));
        assert!(!t.path().join("moved/new.txt").exists());
        assert_eq!(
            k.ask(Op::SetDelete { file: d, on: true }),
            Err(Status::DIRECTORY_NOT_EMPTY)
        );
        assert_eq!(
            k.folders.changes(),
            Changes {
                created: 1,
                changed: 1,
                deleted: 1,
                renamed: 1,
                fetched: 0,
            }
        );
    }
    // Not over something unless asked, and never over a folder.
    let a = k.open("\\a.txt", ALL, 1).unwrap();
    std::fs::write(t.path().join("x.txt"), "x").unwrap();
    assert_eq!(
        k.ask(to(a, "\\x.txt", false)),
        Err(Status::OBJECT_NAME_COLLISION)
    );
    assert!(k.ask(to(a, "\\e", true)).is_err());
    assert_eq!(
        k.ask(to(a, "\\A.txt", false)),
        Ok(Answer::Done),
        "only its case"
    );
    assert_eq!(k.ask(to(a, "\\x.txt", true)), Ok(Answer::Done));
    assert_eq!(
        std::fs::read(t.path().join("x.txt")).unwrap(),
        b"content of a"
    );
    assert_eq!(
        k.ask(to(a, "\\..\\out.txt", true)),
        Err(Status::OBJECT_NAME_INVALID)
    );
}

#[test]
fn a_name_a_file_manager_acts_on_and_a_second_name_of_a_file_are_refused() {
    let t = tree();
    std::fs::write(t.path().join("desktop.ini"), "mine").unwrap();
    std::fs::hard_link(t.path().join("a.txt"), t.path().join("same.txt")).unwrap();
    let mut k = Kit::new(&[(t.path(), true)]);
    for disposition in [0, 2, 4, 5] {
        assert_eq!(
            k.open("\\Desktop.ini", WRITE, disposition),
            Err(Status::ACCESS_DENIED)
        );
    }
    assert_eq!(
        k.open("\\d\\autorun.inf", READ, 3),
        Err(Status::OBJECT_NAME_NOT_FOUND)
    );
    assert_eq!(k.open("\\a.txt", WRITE, 1), Err(Status::ACCESS_DENIED));
    assert_eq!(k.open("\\same.txt", WRITE, 5), Err(Status::ACCESS_DENIED));
    let f = k.open("\\a.txt", READ, 1).unwrap();
    assert_eq!(k.read(f, 0, 7).unwrap(), b"content");
    let d = k.open("\\d\\b.txt", ALL, 1).unwrap();
    for bad in ["\\desktop.ini", "\\d\\.DS_Store"] {
        let r = k.ask(Op::Rename {
            file: d,
            path: bad.into(),
            replace: true,
        });
        assert_eq!(r, Err(Status::ACCESS_DENIED));
    }
}

/// The shared folder itself is only looked into; handles mean what they were opened for; odd numbers are errors.
#[test]
fn handles_and_numbers() {
    let t = tree();
    let mut k = Kit::new(&[(t.path(), true)]);
    let root = k.open("", ALL, 1).unwrap();
    assert_eq!(
        k.ask(Op::SetDelete {
            file: root,
            on: true
        }),
        Err(Status::ACCESS_DENIED)
    );
    let away = Op::Rename {
        file: root,
        path: "\\x".into(),
        replace: false,
    };
    assert_eq!(k.ask(away), Err(Status::ACCESS_DENIED));
    let times = |file| Op::SetTimes {
        file,
        created: 0,
        accessed: 0,
        written: 1 << 57,
    };
    assert_eq!(k.ask(times(root)), Err(Status::ACCESS_DENIED));
    assert!(k.read(root, 0, 10).is_err());

    let f = k.open("\\a.txt", READ, 1).unwrap();
    assert_eq!(k.write(f, 0, b"x"), Err(Status::ACCESS_DENIED));
    assert_eq!(k.ask(times(f)), Err(Status::ACCESS_DENIED));
    assert_eq!(
        k.ask(Op::SetEnd { file: f, size: 0 }),
        Err(Status::ACCESS_DENIED)
    );
    assert_eq!(
        k.ask(Op::SetDelete { file: f, on: true }),
        Err(Status::ACCESS_DENIED)
    );
    assert_eq!(k.read(f, u64::MAX, 2), Err(Status::INVALID_PARAMETER));
    assert_eq!(k.close(f), Ok(Answer::Done));
    assert_eq!(k.close(f), Err(Status::INVALID_HANDLE));
    assert_eq!(k.read(f, 0, 1), Err(Status::INVALID_HANDLE));

    let f = k.open("\\a.txt", WRITE, 1).unwrap();
    assert_eq!(k.write(f, u64::MAX, b"x"), Err(Status::INVALID_PARAMETER));
    assert_eq!(
        k.write(f, i64::MAX as u64, b"x"),
        Err(Status::INVALID_PARAMETER)
    );
    assert_eq!(
        k.ask(Op::SetEnd { file: f, size: -1 }),
        Err(Status::INVALID_PARAMETER)
    );
    // More than the disk has: refused before anything is written.
    assert_eq!(k.write(f, 1 << 60, b"x"), Err(Status::DISK_FULL));
    assert_eq!(
        k.ask(Op::SetEnd {
            file: f,
            size: 1 << 60
        }),
        Err(Status::DISK_FULL)
    );
    assert_eq!(
        k.ask(Op::SetAllocation {
            file: f,
            size: 1 << 60
        }),
        Ok(Answer::Done)
    );
    assert_eq!(
        std::fs::read(t.path().join("a.txt")).unwrap(),
        b"content of a"
    );
    assert_eq!(
        k.ask(Op::List {
            file: root,
            pattern: Some("\\d\\*".into())
        }),
        Err(Status::INVALID_PARAMETER),
        "another folder than the open one"
    );
    assert_eq!(
        k.ask(Op::List {
            file: root,
            pattern: None
        }),
        Err(Status::INVALID_PARAMETER),
        "nothing begun"
    );
    let (one, two) = (0x1, 0x40);
    for (options, want) in [
        (one | two, Status::INVALID_PARAMETER),
        (0x2000, Status::NOT_SUPPORTED),
        (one, Status::NOT_A_DIRECTORY),
    ] {
        let r = k.open_raw(Open {
            path: "\\a.txt".into(),
            access: READ,
            disposition: 1,
            options,
        });
        assert_eq!(r, Err(want));
    }
}

/// Offsets around 4 GiB, in a file with a hole (no data is written to the disk but the few bytes).
#[test]
fn large_offsets() {
    let t = tree();
    let four = 4u64 << 30;
    let f = std::fs::File::create(t.path().join("big")).unwrap();
    f.set_len(four + 100).unwrap();
    drop(f);
    let mut k = Kit::new(&[(t.path(), true)]);
    let f = k.open("\\big", WRITE, 1).unwrap();
    assert_eq!(k.write(f, four - 2, b"abcd"), Ok(Answer::Written(4)));
    assert_eq!(k.read(f, four, 2).unwrap(), b"cd");
    assert_eq!(k.read(f, 0, 2).unwrap(), [0, 0]);
    assert_eq!(k.read(f, four + 99, 100).unwrap().len(), 1);
    let Ok(Answer::Info(m)) = k.ask(Op::Info { file: f }) else {
        panic!()
    };
    assert_eq!(m.size, four + 100);
}

#[test]
fn locks_hold_between_open_files_of_the_session() {
    let t = tree();
    let mut k = Kit::new(&[(t.path(), true)]);
    let a = k.open("\\a.txt", WRITE, 1).unwrap();
    let b = k.open("\\a.txt", WRITE, 1).unwrap();
    let lock = |file, kind, start, len| Op::Lock {
        file,
        kind,
        ranges: vec![(start, len)],
    };
    use LockKind::*;
    assert_eq!(k.ask(lock(a, Exclusive, 0, 4)), Ok(Answer::Done));
    assert_eq!(
        k.ask(lock(b, Shared, 3, 4)),
        Err(Status::FILE_LOCK_CONFLICT)
    );
    assert_eq!(k.ask(lock(b, Shared, 4, 4)), Ok(Answer::Done));
    assert_eq!(k.write(b, 0, b"x"), Err(Status::FILE_LOCK_CONFLICT));
    assert_eq!(k.read(b, 0, 1), Err(Status::FILE_LOCK_CONFLICT));
    assert_eq!(
        k.write(a, 5, b"x"),
        Err(Status::FILE_LOCK_CONFLICT),
        "read by b"
    );
    assert!(k.read(a, 5, 1).is_ok());
    assert_eq!(k.ask(lock(a, Unlock, 0, 3)), Err(Status::RANGE_NOT_LOCKED));
    assert_eq!(k.ask(lock(a, Unlock, 0, 4)), Ok(Answer::Done));
    assert!(k.write(b, 0, b"x").is_ok());
    k.close(b).unwrap();
    assert!(k.write(a, 5, b"x").is_ok(), "its locks went with it");
}

#[test]
fn at_most_so_many_open_files_over_all_folders() {
    let (t, u) = (tree(), tree());
    let mut k = Kit::new(&[(t.path(), false), (u.path(), false)]);
    let mut last = 0;
    for _ in 0..MAX_OPEN {
        last = k.open("\\a.txt", READ, 1).unwrap();
    }
    assert_eq!(
        k.open("\\a.txt", READ, 1),
        Err(Status::TOO_MANY_OPENED_FILES)
    );
    let on_two = Op::Open(Open {
        path: String::new(),
        access: READ,
        disposition: 1,
        options: 0,
    });
    assert_eq!(
        k.ask_on(1, on_two.clone()),
        Err(Status::TOO_MANY_OPENED_FILES)
    );
    k.close(last).unwrap();
    assert!(k.ask_on(1, on_two).is_ok());
}

/// A file system that stands still until it is let go, and what it was asked.
struct Gate {
    shut: AtomicBool,
    inside: AtomicUsize,
    calls: Mutex<Vec<String>>,
    at: &'static str,
}

impl Gate {
    fn new(at: &'static str) -> (Arc<Gate>, Hook) {
        let g = Arc::new(Gate {
            shut: AtomicBool::new(false),
            inside: AtomicUsize::new(0),
            calls: Mutex::default(),
            at,
        });
        let h = Arc::clone(&g);
        let hook: Hook = Arc::new(move |call| {
            h.calls.lock().unwrap().push(call.into());
            if call == h.at {
                h.inside.fetch_add(1, Ordering::SeqCst);
                while h.shut.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_micros(100));
                }
                h.inside.fetch_sub(1, Ordering::SeqCst);
            }
        });
        (g, hook)
    }

    fn wait_inside(&self) {
        until(|| self.inside.load(Ordering::SeqCst) > 0);
    }

    fn count(&self, call: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| *c == call)
            .count()
    }
}

fn until(f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "waited in vain");
        std::thread::sleep(Duration::from_micros(100));
    }
}

/// R1 M2: what the server was told is over doesn't happen when the disk comes back.
#[test]
fn a_change_that_waited_too_long_never_happens() {
    let t = tree();
    let (gate, hook) = Gate::new("read");
    let mut k = Kit::hooked(&[(t.path(), true)], hook);
    let f = k.open("\\a.txt", WRITE, 1).unwrap();
    let d = k.open("\\d\\b.txt", ALL, 1).unwrap();
    k.ask(Op::SetDelete { file: d, on: true }).unwrap();
    gate.shut.store(true, Ordering::SeqCst);
    let read = k.post(
        0,
        Op::Read {
            file: f,
            offset: 0,
            len: 5,
        },
    );
    gate.wait_inside();
    let write = k.post(
        0,
        Op::Write {
            file: f,
            offset: 0,
            data: b"LATE".to_vec(),
        },
    );
    k.now.fetch_add(20, Ordering::SeqCst);
    // Young enough by itself, but the server has given up on the whole folder by the time the disk is back.
    let close = k.post(0, Op::Close { file: d });
    k.now.fetch_add(10, Ordering::SeqCst);
    gate.shut.store(false, Ordering::SeqCst);
    let mut late = BTreeMap::new();
    for _ in 0..3 {
        let r = k.reply().unwrap();
        late.insert(r.id, r.result);
    }
    assert!(late[&read].is_ok());
    assert_eq!(late[&write], Err(Status::IO_TIMEOUT));
    assert_eq!(late[&close], Err(Status::IO_TIMEOUT));
    assert_eq!(gate.count("write"), 0);
    assert_eq!(gate.count("delete"), 0);
    assert_eq!(
        std::fs::read(t.path().join("a.txt")).unwrap(),
        b"content of a"
    );
    // And the folder works again.
    assert_eq!(k.write(f, 0, b"new"), Ok(Answer::Written(3)));
    // R2 S5: the close closed, without deleting.
    assert_eq!(k.folders.inner.open.load(Ordering::SeqCst), 1);
    assert!(k.open("\\d\\b.txt", READ, 1).is_ok(), "not DELETE_PENDING");
}

/// A late close of a written file: "Stop" doesn't ask twice for it for ever.
#[test]
fn a_close_that_came_too_late_leaves_nothing_unsaved() {
    let t = tree();
    let (gate, hook) = Gate::new("read");
    let mut k = Kit::hooked(&[(t.path(), true)], hook);
    let f = k.open("\\a.txt", WRITE, 1).unwrap();
    k.write(f, 0, b"x").unwrap();
    assert!(k.folders.writing());
    gate.shut.store(true, Ordering::SeqCst);
    let read = Op::Read {
        file: f,
        offset: 0,
        len: 5,
    };
    k.post(0, read);
    gate.wait_inside();
    k.post(0, Op::Close { file: f });
    k.now.fetch_add(30, Ordering::SeqCst);
    gate.shut.store(false, Ordering::SeqCst);
    until(|| !k.folders.writing());
    until(|| k.folders.inner.open.load(Ordering::SeqCst) == 0);
}

/// R2 S8: the helper told the server that everything of a folder failed. What waits here doesn't happen, however young;
/// another folder goes on, and so does this one with what comes afterwards.
#[test]
fn what_the_helper_gave_up_never_happens() {
    let (t, u) = (tree(), tree());
    let (gate, hook) = Gate::new("read");
    let mut k = Kit::hooked(&[(t.path(), true), (u.path(), true)], hook);
    let f = k.open("\\a.txt", WRITE, 1).unwrap();
    gate.shut.store(true, Ordering::SeqCst);
    let read = Op::Read {
        file: f,
        offset: 0,
        len: 5,
    };
    k.post(0, read);
    gate.wait_inside();
    let write = k.post(
        0,
        Op::Write {
            file: f,
            offset: 0,
            data: b"LATE".to_vec(),
        },
    );
    let g = myxterm_rdp::folders::encode_give_up(0);
    k.folders.event(g[4], &g[5..]).unwrap();
    assert!(k.ask_on(1, Op::Volume).is_ok());
    gate.shut.store(false, Ordering::SeqCst);
    let late: BTreeMap<_, _> = (0..2)
        .map(|_| k.reply().unwrap())
        .map(|r| (r.id, r.result))
        .collect();
    assert_eq!(late[&write], Err(Status::IO_TIMEOUT));
    assert_eq!(gate.count("write"), 0);
    assert_eq!(k.write(f, 0, b"new"), Ok(Answer::Written(3)));
    let g = myxterm_rdp::folders::encode_give_up(7);
    assert!(k.folders.event(g[4], &g[5..]).is_err(), "no such folder");
}

/// R2 S6: far more folders than workers, one after the other: a folder where nothing is open gives its worker back, and
/// gets a new one with the next request. One with an open file keeps it.
#[test]
fn a_folder_without_work_holds_no_thread() {
    let t = tree();
    let quick = Duration::from_millis(2);
    let mut kits: Vec<Kit> = (0..MAX_WORKERS + 40)
        .map(|_| {
            let mut k = Kit::made(&[(t.path(), true)], Arc::new(|_| {}), None, quick);
            assert!(k.ask(Op::Volume).is_ok());
            // The others in this process have workers too.
            until(|| k.folders.inner.starter(0).is_some());
            k
        })
        .collect();
    let k = &mut kits[0];
    let f = k.open("\\a.txt", READ, 1).unwrap();
    std::thread::sleep(quick * 10);
    assert!(k.folders.inner.starter(0).is_none(), "a file is open");
    assert_eq!(k.read(f, 0, 7).unwrap(), b"content");
    k.close(f).unwrap();
    until(|| k.folders.inner.starter(0).is_some());
    assert!(k.open("\\a.txt", READ, 1).is_ok());
}

/// R2 S3: a file that is only in the cloud comes here whole with its first byte, so it needs the room for that.
#[test]
fn a_file_from_the_cloud_needs_room() {
    let t = tree();
    for (free, ok) in [(RESERVE + 11, false), (RESERVE + 12, true)] {
        let (gate, hook) = Gate::new("nothing");
        let mut k = Kit::made(&[(t.path(), true)], hook, Some(free), IDLE);
        let f = k.open("\\a.txt", WRITE, 1).unwrap();
        let r = k.read(f, 0, 1);
        assert_eq!(gate.count("read"), usize::from(ok), "{r:?}");
        if ok {
            k.read(f, 1, 1).unwrap();
        } else {
            assert_eq!(r, Err(Status::DISK_FULL));
            assert_eq!(k.write(f, 0, b"x"), Err(Status::DISK_FULL));
            assert_eq!(gate.count("write"), 0);
        }
        assert_eq!(k.folders.changes().fetched, u32::from(ok), "once per file");
    }
}

/// Stopping, a new server and the end of the session close files without deleting the ones marked for it.
#[test]
fn stopping_deletes_nothing_and_does_nothing_more() {
    for how in 0..4 {
        let t = tree();
        let (gate, hook) = Gate::new("read");
        let mut k = Kit::hooked(&[(t.path(), true)], hook);
        let f = k.open("\\a.txt", ALL, 1).unwrap();
        k.ask(Op::SetDelete { file: f, on: true }).unwrap();
        gate.shut.store(true, Ordering::SeqCst);
        k.post(
            0,
            Op::Read {
                file: f,
                offset: 0,
                len: 5,
            },
        );
        gate.wait_inside();
        k.post(0, Op::Close { file: f });
        match how {
            0 => assert!(!k.folders.stop(), "a read changes nothing"),
            1 => k.folders.helper_gone(),
            2 => k.folders.writer_gone(),
            _ => {
                let r = encode_reset();
                k.folders.event(r[4], &r[5..]).unwrap();
            }
        }
        gate.shut.store(false, Ordering::SeqCst);
        until(|| k.folders.inner.open.load(Ordering::SeqCst) == 0);
        assert!(t.path().join("a.txt").exists(), "way {how}");
        assert_eq!(gate.count("delete"), 0);
        assert!(k.folders.take().is_none(), "no answer from before");
        if how == 3 {
            assert_eq!(
                k.read(f, 0, 1),
                Err(Status::INVALID_HANDLE),
                "handles are void"
            );
            assert!(k.open("\\a.txt", READ, 1).is_ok());
        } else {
            k.post(
                0,
                Op::Open(Open {
                    path: "\\a.txt".into(),
                    access: READ,
                    disposition: 1,
                    options: 0,
                }),
            );
            std::thread::sleep(Duration::from_millis(20));
            assert!(k.folders.take().is_none());
        }
    }
}

#[test]
fn stop_says_when_a_change_is_running() {
    let t = tree();
    let (gate, hook) = Gate::new("write");
    let mut k = Kit::hooked(&[(t.path(), true)], hook);
    let f = k.open("\\a.txt", WRITE, 1).unwrap();
    gate.shut.store(true, Ordering::SeqCst);
    k.post(
        0,
        Op::Write {
            file: f,
            offset: 0,
            data: b"x".to_vec(),
        },
    );
    gate.wait_inside();
    assert!(k.folders.stop());
    gate.shut.store(false, Ordering::SeqCst);
    until(|| k.folders.inner.changing.load(Ordering::SeqCst) == 0);
    assert!(!k.folders.stop());
}

/// A dead folder holds up nothing but itself; what waits for it is bounded.
#[test]
fn a_hanging_folder_is_alone_with_it_and_its_queue_is_short() {
    let (t, u) = (tree(), tree());
    let (gate, hook) = Gate::new("read");
    let mut k = Kit::hooked(&[(t.path(), true), (u.path(), true)], hook);
    let f = k.open("\\a.txt", WRITE, 1).unwrap();
    gate.shut.store(true, Ordering::SeqCst);
    k.post(
        0,
        Op::Read {
            file: f,
            offset: 0,
            len: 1,
        },
    );
    gate.wait_inside();
    let on_two = Op::Open(Open {
        path: "\\d\\b.txt".into(),
        access: READ,
        disposition: 1,
        options: 0,
    });
    assert!(k.ask_on(1, on_two).is_ok());
    for _ in 0..MAX_QUEUE {
        k.post(0, Op::Info { file: f });
    }
    assert_eq!(
        k.ask(Op::Info { file: f }),
        Err(Status::INSUFFICIENT_RESOURCES)
    );
    // Write data has a limit of its own.
    let big = |file| Op::Write {
        file,
        offset: 0,
        data: vec![0; 4 << 20],
    };
    k.folders.inner.lock().queues[0].clear();
    for _ in 0..4 {
        k.post(0, big(f));
    }
    assert_eq!(k.ask(big(f)), Err(Status::INSUFFICIENT_RESOURCES));
    // The helper can't make the app collect refusals without end either.
    let one = &encode(&Request {
        id: 0,
        share: 0,
        op: big(f),
    });
    let mut refused = 0;
    let ended = loop {
        let r = one.iter().try_for_each(|p| k.folders.event(p[4], &p[5..]));
        if r.is_err() {
            break true;
        }
        refused += 1;
        if refused > MAX_ANSWER_FRAMES + 1 {
            break false;
        }
    };
    assert!(ended);
    k.folders.stop();
    gate.shut.store(false, Ordering::SeqCst);
}

/// Answers wait in a bounded space: the worker stops reading from the disk until the pipe takes them.
#[test]
fn a_slow_pipe_stops_the_disk() {
    let t = tree();
    std::fs::write(t.path().join("big"), vec![1; 4 << 20]).unwrap();
    let (gate, hook) = Gate::new("nothing");
    let mut k = Kit::hooked(&[(t.path(), true)], hook);
    let f = k.open("\\big", READ, 1).unwrap();
    for _ in 0..6 {
        k.post(
            0,
            Op::Read {
                file: f,
                offset: 0,
                len: 4 << 20,
            },
        );
    }
    until(|| k.folders.inner.lock().answer_bytes >= MAX_ANSWERS);
    std::thread::sleep(Duration::from_millis(50));
    let pieces = MAX_ANSWERS / MAX_PIECE;
    assert!(gate.count("read") <= pieces + 1, "{}", gate.count("read"));
    let mut bytes = 0;
    while bytes < 24 << 20 {
        match k.reply().unwrap().result {
            Ok(Answer::Data { bytes: b, .. }) => bytes += b.len(),
            r => panic!("{r:?}"),
        }
    }
}

#[test]
fn a_request_for_a_folder_that_isnt_shared_ends_the_session() {
    let t = tree();
    let k = Kit::new(&[(t.path(), true)]);
    let f = &encode(&Request {
        id: 1,
        share: 1,
        op: Op::Volume,
    })[0];
    assert!(k.folders.event(f[4], &f[5..]).is_err());
}

#[test]
fn a_new_file_is_marked_as_foreign() {
    if !cfg!(any(target_os = "macos", windows)) {
        return;
    }
    let t = tree();
    let mut k = Kit::new(&[(t.path(), true)]);
    k.open("\\new.txt", WRITE, 2).unwrap();
    let f = k.open("\\a.txt", WRITE, 1).unwrap();
    let marked = |p: &str| {
        #[cfg(target_os = "macos")]
        {
            let mut b = [0u8; 100];
            rustix::fs::getxattr(t.path().join(p), "com.apple.quarantine", &mut b[..]).is_ok()
        }
        #[cfg(windows)]
        {
            t.path().join(format!("{p}:Zone.Identifier")).exists()
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            let _ = p;
            false
        }
    };
    assert!(marked("new.txt"));
    assert!(!marked("a.txt"), "only looked at");
    k.write(f, 0, b"x").unwrap();
    assert!(marked("a.txt"));
}

/// A new folder of the kind that can be shared with changes.
fn ordinary() -> tempfile::TempDir {
    if cfg!(windows) {
        let exe = std::env::current_exe().unwrap();
        tempfile::tempdir_in(exe.parent().unwrap()).unwrap()
    } else {
        tempfile::tempdir().unwrap()
    }
}

#[test]
fn folders_open_under_their_real_path_and_a_wide_one_is_read_only() {
    let t = tree();
    let real = open_root(t.path()).unwrap().1;
    let spec = |p: &Path, changes| Spec {
        path: p.to_path_buf(),
        changes,
    };
    let own = format!("{real}{}d", std::path::MAIN_SEPARATOR);
    let env = Env {
        home: Some(format!("{real}{}e", std::path::MAIN_SEPARATOR)),
        own: vec![own],
    };
    let p = t.path();
    let r = open_with(
        true,
        &[
            spec(&p.join("e"), true),
            spec(&p.join("d"), false),
            spec(&p.join("a.txt"), false),
            spec(&p.join("nothing"), false),
            spec(Path::new("relative"), false),
        ],
        &env,
        Duration::from_secs(10),
        open_root,
    );
    let home = r[0].as_ref().unwrap();
    assert_eq!(
        (home.place, home.changes, home.name.as_str()),
        (Place::Home, false, "e")
    );
    assert_eq!(r[1].as_ref().unwrap_err(), &OpenFailure::Own);
    assert_eq!(r[2].as_ref().unwrap_err(), &OpenFailure::NotFolder);
    assert_eq!(r[3].as_ref().unwrap_err(), &OpenFailure::NotFound);
    assert_eq!(r[4].as_ref().unwrap_err(), &OpenFailure::NotFound);
    // Windows' own folder for temporary files is among the settings (AppData), so it can't be shared with changes.
    let t = ordinary();
    let p = t.path();
    std::fs::create_dir(p.join("d")).unwrap();
    let r = open_with(
        true,
        &[spec(&p.join("d"), true), spec(&p.join("d"), true)],
        &Env::default(),
        Duration::from_secs(10),
        open_root,
    );
    let names: Vec<_> = r.iter().map(|o| o.as_ref().unwrap().name.clone()).collect();
    assert_eq!(names, ["d", "d 2"]);
    assert!(r.iter().all(|o| o.as_ref().unwrap().changes));
    assert!(!format!("{r:?}").contains("d 2"), "no names in logs");
    assert_eq!(
        r[0].as_ref().unwrap().written,
        p.join("d").to_string_lossy()
    );
    // The switch: nothing is opened.
    let off = open_with(
        false,
        &[spec(p, false)],
        &Env::default(),
        Duration::ZERO,
        |_| panic!("opened"),
    );
    assert_eq!(off[0].as_ref().unwrap_err(), &OpenFailure::Denied);
}

/// R2 S6: a dead network folder keeps one thread, not one per attempt.
#[test]
fn a_path_that_hangs_is_tried_once_at_a_time() {
    static TRIES: AtomicUsize = AtomicUsize::new(0);
    static SHUT: AtomicBool = AtomicBool::new(true);
    fn hang(_: &Path) -> Root {
        TRIES.fetch_add(1, Ordering::SeqCst);
        while SHUT.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        Err(OpenFailure::NotFound)
    }
    let specs = [Spec {
        path: std::env::temp_dir().join("hangs"),
        changes: false,
    }];
    let try_it = |wait| {
        let wait = Duration::from_millis(wait);
        *open_with(true, &specs, &Env::default(), wait, hang)[0]
            .as_ref()
            .unwrap_err()
    };
    for _ in 0..5 {
        assert_eq!(try_it(20), OpenFailure::NoAnswer);
    }
    until(|| TRIES.load(Ordering::SeqCst) == 1);
    SHUT.store(false, Ordering::SeqCst);
    until(|| !stuck().iter().any(|(_, p)| *p == specs[0].path));
    assert_eq!(try_it(20_000), OpenFailure::NotFound);
    assert_eq!(TRIES.load(Ordering::SeqCst), 2);
}

#[test]
fn space_is_left_free() {
    let t = tree();
    let mut k = Kit::new(&[(t.path(), true)]);
    let free = folder(t.path()).volume().unwrap().1;
    let f = k.open("\\a.txt", WRITE, 1).unwrap();
    let r = k.ask(Op::SetEnd {
        file: f,
        size: (free.saturating_sub(RESERVE / 2)) as i64,
    });
    assert_eq!(r, Err(Status::DISK_FULL));
}
