//! The team's folder, reached through a handle that is opened once (review M6). No link is followed below it, nothing but
//! `team.toml` and `sessions/<id>.toml` is ever written, and a file under another name is only read.

use std::io;
use std::path::{Path, PathBuf};

/// Most files of sessions that are listed; the rest isn't looked at.
pub const MAX_NAMES: usize = 15_000;
/// Most copies of the list of people that are looked at.
const MAX_LISTS: usize = 8;
/// Most names of a folder that are gone through, whatever they are (review R2 L3).
const MAX_WALK: usize = 100_000;
pub const LIST: &str = "team.toml";
pub const SESSIONS: &str = "sessions";
/// How long a half-written file may belong to somebody who is still writing it.
const LEFT_BEHIND_SECS: u64 = 86_400;

/// Which of the two folders a file is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    /// Lists of people.
    Root,
    Sessions,
}

/// A file as the folder lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Object {
    pub name: String,
    pub size: u64,
    /// When it was written, in nanoseconds since 1970 by the clock of the computer that holds the folder.
    pub stamp: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    /// `team*.toml`, the real one first.
    pub lists: Vec<Object>,
    pub sessions: Vec<Object>,
    /// There are more files than are looked at.
    pub cut: bool,
}

pub trait Storage {
    /// Names, sizes and times; reads no file.
    fn list(&self) -> io::Result<Listing>;
    /// Larger than `max` is an error, and so is what isn't a regular file.
    fn read(&self, at: At, name: &str, max: usize) -> io::Result<Vec<u8>>;
    /// All or nothing. Only the two names MyXterm makes; anything else is an error.
    fn write(&self, at: At, name: &str, bytes: &[u8]) -> io::Result<()>;
}

/// The names that are ever written.
fn ours(at: At, name: &str) -> bool {
    match at {
        At::Root => name == LIST,
        At::Sessions => name
            .strip_suffix(".toml")
            .is_some_and(|id| crate::is_hex(id, 16)),
    }
}

/// The names that are read.
fn readable(at: At, name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let plain = !name.starts_with('.') && !name.contains(['/', '\\', ':', '\0']);
    plain && lower.ends_with(".toml") && (at == At::Sessions || lower.starts_with("team"))
}

fn is_temp(name: &str) -> bool {
    (name.strip_prefix(".myxterm-"))
        .and_then(|n| n.strip_suffix(".tmp"))
        .is_some_and(|n| crate::is_hex(n, 16))
}

fn refused(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what.to_owned())
}

/// Why a folder can't be a team's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BadFolder {
    /// A drive's root, or nothing.
    Root,
    /// MyXterm's own data, or `~/.ssh`.
    Own,
    Missing,
    /// It isn't where it was when it was chosen: something else, or a link, stands in its place.
    Moved,
    /// The system's words.
    System(String),
}

/// Checks what the person picked and gives its real path. `own`: folders that stay private.
pub fn choose(picked: &Path, own: &[PathBuf]) -> Result<PathBuf, BadFolder> {
    let real = std::fs::canonicalize(picked).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => BadFolder::Missing,
        _ => BadFolder::System(e.to_string()),
    })?;
    if !real.is_dir() {
        return Err(BadFolder::Missing);
    }
    // `\\server\share` has no parent either, and is what people pick.
    let share = real.to_string_lossy().starts_with(r"\\?\UNC\");
    if real.parent().is_none() && !share {
        return Err(BadFolder::Root);
    }
    let private = |o: &PathBuf| {
        let o = std::fs::canonicalize(o).unwrap_or_else(|_| o.clone());
        real.starts_with(&o) || o.starts_with(&real)
    };
    if own.iter().any(private) {
        return Err(BadFolder::Own);
    }
    Ok(real)
}

/// What a pass over one directory found.
#[derive(Default)]
struct Dir {
    found: Vec<Object>,
    /// Half-written files nobody is writing any more.
    left: Vec<String>,
    cut: bool,
    walked: usize,
}

impl Dir {
    /// The real list before everything else: junk with names like it can't stand in its way.
    fn with_list(at: At, list: Option<Meta>) -> Dir {
        let mut d = Dir::default();
        if let Some(m) = list.filter(|m| at == At::Root && m.regular) {
            d.found.push(Object {
                name: LIST.to_owned(),
                size: m.size,
                stamp: m.stamp,
            });
        }
        d
    }

    /// `false`: enough.
    fn take(
        &mut self,
        at: At,
        name: &str,
        max: usize,
        meta: impl FnOnce() -> Option<Meta>,
    ) -> bool {
        self.walked += 1;
        if self.walked > MAX_WALK {
            self.cut = true;
            return false;
        }
        let temp = is_temp(name);
        let had = at == At::Root && name == LIST && self.found.iter().any(|o| o.name == LIST);
        if had || (!temp && !readable(at, name)) {
            return true;
        }
        if self.found.len() >= max {
            self.cut = true;
            return false;
        }
        let Some(m) = meta().filter(|m| m.regular) else {
            return true;
        };
        if temp {
            if m.age_secs > LEFT_BEHIND_SECS {
                self.left.push(name.to_owned());
            }
            return true;
        }
        self.found.push(Object {
            name: name.to_owned(),
            size: m.size,
            stamp: m.stamp,
        });
        true
    }

    fn sorted(mut self) -> Dir {
        self.found
            .sort_by(|a, b| (a.name != LIST, &a.name).cmp(&(b.name != LIST, &b.name)));
        self
    }
}

struct Meta {
    regular: bool,
    size: u64,
    stamp: u64,
    age_secs: u64,
}

fn age(secs: u64) -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |n| n.as_secs().saturating_sub(secs))
}

fn whole(f: std::fs::File, max: usize) -> io::Result<Vec<u8>> {
    use std::io::Read as _;
    let too_large = || io::Error::new(io::ErrorKind::InvalidData, "the file is too large");
    let mut b = Vec::new();
    f.take(max as u64 + 1).read_to_end(&mut b)?;
    if b.len() > max {
        Err(too_large())
    } else {
        Ok(b)
    }
}

fn temp_name() -> io::Result<String> {
    let id = crate::random_hex::<8>().map_err(io::Error::other)?;
    Ok(format!(".myxterm-{id}.tmp"))
}

/// A folder of the file system.
#[derive(Debug)]
pub struct Folder {
    root: os::Handle,
}

impl Folder {
    /// Opens the folder by its path, the one time a path is used.
    pub fn open(path: &Path) -> io::Result<Folder> {
        Ok(Folder {
            root: os::root(path)?,
        })
    }

    /// Opens a team's folder again, at every look. `real`: its path as [`choose`] gave it. Whoever may write in the folder above
    /// can put a link in its place, and then everything would be read and written somewhere else (review R2 S9).
    pub fn again(real: &Path, own: &[PathBuf]) -> Result<Folder, BadFolder> {
        let system = |e: io::Error| match e.kind() {
            io::ErrorKind::NotFound => BadFolder::Missing,
            _ => BadFolder::System(e.to_string()),
        };
        let f = Folder::open(real).map_err(system)?;
        // After it was opened: what is open now is what is looked at here.
        if choose(real, own)? != real || !os::is_at(&f.root, real).map_err(system)? {
            return Err(BadFolder::Moved);
        }
        Ok(f)
    }

    /// Whether there is nothing in it that a new team would mix with.
    pub fn is_free(&self) -> io::Result<bool> {
        let l = self.list()?;
        Ok(l.lists.is_empty() && l.sessions.is_empty())
    }
}

impl Storage for Folder {
    fn list(&self) -> io::Result<Listing> {
        let lists = os::entries(&self.root, At::Root, MAX_LISTS)?.sorted();
        let sessions = match os::sessions(&self.root, false) {
            Ok(d) => os::entries(&d, At::Sessions, MAX_NAMES)?.sorted(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Dir::default(),
            Err(e) => return Err(e),
        };
        Ok(Listing {
            lists: lists.found,
            sessions: sessions.found,
            cut: lists.cut || sessions.cut,
        })
    }

    fn read(&self, at: At, name: &str, max: usize) -> io::Result<Vec<u8>> {
        if !readable(at, name) {
            return Err(refused("file name"));
        }
        match at {
            At::Root => whole(os::file(&self.root, name)?, max),
            At::Sessions => whole(os::file(&os::sessions(&self.root, false)?, name)?, max),
        }
    }

    fn write(&self, at: At, name: &str, bytes: &[u8]) -> io::Result<()> {
        if !ours(at, name) {
            return Err(refused("file name"));
        }
        let below = match at {
            At::Root => None,
            At::Sessions => Some(os::sessions(&self.root, true)?),
        };
        let dir = below.as_ref().unwrap_or(&self.root);
        os::replace(dir, &temp_name()?, name, bytes)?;
        // What a crash has left, here or on another computer. The file is written: nothing here is an error.
        if let Ok(d) = os::entries(dir, at, MAX_NAMES) {
            d.left.iter().for_each(|n| os::remove(dir, n));
        }
        Ok(())
    }
}

#[cfg(unix)]
mod os {
    use super::{At, Dir, Meta, age, refused};
    use rustix::fs::{AtFlags, FileType, Mode, OFlags};
    use std::io::{self, Write as _};
    use std::os::fd::OwnedFd;
    use std::path::Path;

    pub type Handle = OwnedFd;

    const DIR: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::CLOEXEC);

    pub fn root(path: &Path) -> io::Result<Handle> {
        Ok(rustix::fs::open(path, DIR, Mode::empty())?)
    }

    /// Whether the open folder is the one at `path`, which must not be a link.
    pub fn is_at(root: &Handle, path: &Path) -> io::Result<bool> {
        let (a, b) = (rustix::fs::fstat(root)?, rustix::fs::lstat(path)?);
        Ok((a.st_dev, a.st_ino) == (b.st_dev, b.st_ino))
    }

    /// The folder of the sessions, never through a link.
    pub fn sessions(root: &Handle, make: bool) -> io::Result<Handle> {
        let open =
            || rustix::fs::openat(root, super::SESSIONS, DIR | OFlags::NOFOLLOW, Mode::empty());
        match open() {
            Err(rustix::io::Errno::NOENT) if make => {
                match rustix::fs::mkdirat(root, super::SESSIONS, Mode::from_raw_mode(0o777)) {
                    Ok(()) | Err(rustix::io::Errno::EXIST) => Ok(open()?),
                    Err(e) => Err(e.into()),
                }
            }
            r => Ok(r?),
        }
    }

    fn meta(s: &rustix::fs::Stat) -> Meta {
        let secs = u64::try_from(s.st_mtime).unwrap_or(0);
        #[allow(clippy::unnecessary_cast)] // its type differs between systems
        let nanos = s.st_mtime_nsec as u64;
        Meta {
            regular: FileType::from_raw_mode(s.st_mode) == FileType::RegularFile,
            size: u64::try_from(s.st_size).unwrap_or(u64::MAX),
            stamp: secs.saturating_mul(1_000_000_000).saturating_add(nanos),
            age_secs: age(secs),
        }
    }

    pub fn entries(dir: &Handle, at: At, max: usize) -> io::Result<Dir> {
        let list = rustix::fs::statat(dir, super::LIST, AtFlags::SYMLINK_NOFOLLOW);
        let mut out = Dir::with_list(at, list.ok().map(|s| meta(&s)));
        for e in rustix::fs::Dir::read_from(dir)? {
            let e = e?;
            let Ok(name) = e.file_name().to_str() else {
                continue;
            };
            let look = || {
                let s = rustix::fs::statat(dir, e.file_name(), AtFlags::SYMLINK_NOFOLLOW);
                s.ok().map(|s| meta(&s))
            };
            if !out.take(at, name, max, look) {
                break;
            }
        }
        Ok(out)
    }

    pub fn file(dir: &Handle, name: &str) -> io::Result<std::fs::File> {
        // NONBLOCK: opening a pipe would wait.
        let how = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let f = rustix::fs::openat(dir, name, how, Mode::empty())?;
        if !meta(&rustix::fs::fstat(&f)?).regular {
            return Err(refused("not a file"));
        }
        Ok(f.into())
    }

    pub fn replace(dir: &Handle, temp: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
        let how =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let f = rustix::fs::openat(dir, temp, how, Mode::from_raw_mode(0o666))?;
        let mut f = std::fs::File::from(f);
        let done = (f.write_all(bytes).and_then(|()| f.sync_all()))
            .and_then(|()| Ok(rustix::fs::renameat(dir, temp, dir, name)?));
        if done.is_err() {
            remove(dir, temp);
        }
        // Not every file system can do it, and the file itself is whole.
        let _ = rustix::fs::fsync(dir);
        done
    }

    pub fn remove(dir: &Handle, name: &str) {
        let _ = rustix::fs::unlinkat(dir, name, AtFlags::empty());
    }
}

#[cfg(windows)]
mod os {
    use super::{At, Dir, Meta, age};
    use myxterm_dir_handle as dh;
    use std::fs::File;
    use std::io::{self, Write as _};
    use std::path::Path;

    pub type Handle = File;

    const READ: dh::Rights = dh::Rights {
        read: true,
        write: false,
        delete: false,
        attributes: false,
    };
    const WRITE: dh::Rights = dh::Rights {
        read: true,
        write: true,
        delete: true,
        attributes: false,
    };

    /// An NTSTATUS as an error; what isn't there must be known as that.
    fn why(status: u32) -> io::Error {
        match status {
            0xC000_0034 | 0xC000_003A | 0xC000_000F => io::ErrorKind::NotFound.into(),
            0xC000_0022 => io::ErrorKind::PermissionDenied.into(),
            s => io::Error::other(format!("status {s:#010x}")),
        }
    }

    pub fn root(path: &Path) -> io::Result<Handle> {
        dh::open_root(path)
    }

    /// Whether the open folder is the one at `path`: by the name the system has for what is open.
    pub fn is_at(root: &Handle, path: &Path) -> io::Result<bool> {
        Ok(Path::new(&dh::final_path(root)?) == path)
    }

    pub fn sessions(root: &Handle, make: bool) -> io::Result<Handle> {
        let make = if make {
            dh::Make::OpenOrNew
        } else {
            dh::Make::Open
        };
        dh::open_in(root, &[super::SESSIONS], dh::Kind::Folder, make, READ)
            .map(|(f, _)| f)
            .map_err(why)
    }

    /// 100 ns since 1601, in nanoseconds since 1970.
    fn unix(t: i64) -> u64 {
        const DAYS: i64 = 11_644_473_600 * 10_000_000;
        u64::try_from(t.saturating_sub(DAYS).saturating_mul(100)).unwrap_or(0)
    }

    pub fn entries(dir: &Handle, at: At, max: usize) -> io::Result<Dir> {
        // A handle of its own: the place in the listing belongs to it.
        let (own, _) =
            dh::open_in::<&str>(dir, &[], dh::Kind::Folder, dh::Make::Open, READ).map_err(why)?;
        let meta = |i: &dh::Info, link: bool| Meta {
            regular: !link && !i.directory,
            size: i.size,
            stamp: unix(i.written),
            age_secs: age(unix(i.written) / 1_000_000_000),
        };
        // `open_in` refuses a link.
        let first = (at == At::Root)
            .then(|| file(dir, super::LIST).ok().and_then(|f| dh::info(&f).ok()))
            .flatten();
        let mut out = Dir::with_list(at, first.map(|i| meta(&i, false)));
        let mut list = dh::Listing::default();
        while let Some(f) = list.next(&own).map_err(why)? {
            let Some(name) = &f.name else { continue };
            let look = || Some(meta(&f.info, f.link));
            if !out.take(at, name, max, look) {
                break;
            }
        }
        Ok(out)
    }

    pub fn file(dir: &Handle, name: &str) -> io::Result<File> {
        dh::open_in(dir, &[name], dh::Kind::File, dh::Make::Open, READ)
            .map(|(f, _)| f)
            .map_err(why)
    }

    pub fn replace(dir: &Handle, temp: &str, name: &str, bytes: &[u8]) -> io::Result<()> {
        let (mut f, _) =
            dh::open_in(dir, &[temp], dh::Kind::File, dh::Make::New, WRITE).map_err(why)?;
        let done = (f.write_all(bytes).and_then(|()| f.sync_all()))
            .and_then(|()| dh::rename(&f, dir, name, true).map_err(why));
        if done.is_err() {
            let _ = dh::delete(&f);
        }
        done
    }

    pub fn remove(dir: &Handle, name: &str) {
        if let Ok((f, _)) = dh::open_in(dir, &[name], dh::Kind::File, dh::Make::Open, WRITE) {
            let _ = dh::delete(&f);
        }
    }
}
