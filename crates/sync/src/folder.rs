//! Where the files are. Each computer replaces only its own file, so no locks and no compare-and-swap are needed: the same
//! four operations would do for WebDAV or S3.

use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

pub const EXT: &str = "mxsync";
/// The folder made inside the one the person picks.
pub const NAME: &str = "MyXterm Sync";
/// Most files looked at.
pub const MAX_FILES: usize = 64;
/// The sub-folder of the pictures and the ending of its files. Not [`EXT`]: every version takes files with that one for
/// computers.
pub const PICTURES: &str = "Pictures";
pub const PICTURE_EXT: &str = "mxpicture";
/// Most pictures looked at.
pub const MAX_PICTURES: usize = 4096;

/// A file in the storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Object {
    pub name: String,
    pub size: u64,
    /// Changes when the content does; newer is larger.
    pub stamp: u64,
    /// False: the cloud has it and this computer doesn't yet; reading waits for the download.
    pub ready: bool,
}

pub trait Storage {
    /// Only files whose name ends in [`EXT`] (of the pictures: [`PICTURE_EXT`]). A folder that isn't there is [`io::ErrorKind::NotFound`].
    fn list(&self) -> io::Result<Vec<Object>>;
    /// Larger than `max` is an error, and so is a file that isn't a regular one.
    fn read(&self, name: &str, max: u64) -> io::Result<Vec<u8>>;
    /// All or nothing.
    fn replace(&self, name: &str, bytes: &[u8]) -> io::Result<()>;
    /// One that is gone already is no error.
    fn remove(&self, name: &str) -> io::Result<()>;
}

/// A folder of the file system.
#[derive(Debug, Clone)]
pub struct Folder {
    dir: PathBuf,
    ext: &'static str,
    max: usize,
}

/// Why a folder can't be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadFolder {
    /// A drive's root, or nothing.
    Root,
    /// MyXterm's own data, or `~/.ssh`.
    Own,
    Missing,
}

/// The sub-folder for `picked`. `own`: folders that must stay private (MyXterm's data, `~/.ssh`).
pub fn choose(picked: &Path, own: &[PathBuf]) -> Result<PathBuf, BadFolder> {
    let real = fs::canonicalize(picked).map_err(|_| BadFolder::Missing)?;
    if !real.is_dir() {
        return Err(BadFolder::Missing);
    }
    if real.parent().is_none() && !is_share(&real) {
        return Err(BadFolder::Root);
    }
    for o in own {
        let o = fs::canonicalize(o).unwrap_or_else(|_| o.clone());
        if real.starts_with(&o) || o.starts_with(real.join(NAME)) {
            return Err(BadFolder::Own);
        }
    }
    if picked.file_name().is_some_and(|n| n == NAME) {
        return Ok(picked.to_owned());
    }
    Ok(picked.join(NAME))
}

/// `\\\\server\\share` has no parent either, and is what people pick.
fn is_share(p: &Path) -> bool {
    use std::path::{Component, Prefix};
    matches!(p.components().next(), Some(Component::Prefix(p))
        if matches!(p.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
}

fn plain_name(name: &str, ext: &str) -> io::Result<()> {
    let ok = !name.is_empty() && !name.contains(['/', '\\', ':', '\0']) && ends(name, ext);
    if ok {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidInput, "file name"))
    }
}

fn ends(name: &str, ext: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// The cloud's marks for "not on this computer yet".
fn ready(m: &fs::Metadata) -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt as _;
        const SF_DATALESS: u32 = 0x4000_0000;
        m.st_flags() & SF_DATALESS == 0
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        // FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_OFFLINE.
        m.file_attributes() & (0x0040_0000 | 0x1000) == 0
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = m;
        true
    }
}

/// How long a half-written file may belong to somebody who is still writing it.
const LEFT_BEHIND: std::time::Duration = std::time::Duration::from_secs(86_400);

/// Our name for a file while it is written.
fn is_temp(name: &str) -> bool {
    (name.strip_prefix('.'))
        .and_then(|n| n.strip_suffix(".tmp"))
        .is_some_and(|n| n.len() == 16 && n.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Opens without following a link: between the look at a path and its opening somebody could have put one there.
fn open_file(path: &Path) -> io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let flag = rustix::fs::OFlags::NOFOLLOW.bits();
        o.custom_flags(i32::try_from(flag).unwrap_or(0));
    }
    o.open(path)
}

fn stamp(m: &fs::Metadata) -> u64 {
    (m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

impl Folder {
    pub fn new(dir: impl Into<PathBuf>) -> Folder {
        Folder {
            dir: dir.into(),
            ext: EXT,
            max: MAX_FILES,
        }
    }

    /// Where the pictures are. Older versions skip folders, so they never see it. It is made with the first picture.
    pub fn pictures(&self) -> Folder {
        Folder {
            dir: self.dir.join(PICTURES),
            ext: PICTURE_EXT,
            max: MAX_PICTURES,
        }
    }

    /// Makes the folder. Only when the person connects: later a missing one means a drive that isn't there.
    pub fn make(&self) -> io::Result<()> {
        fs::create_dir_all(&self.dir)
    }

    /// Removes what a crash has left half-written, here or on another computer.
    fn sweep(&self) -> io::Result<()> {
        for e in fs::read_dir(&self.dir)?.flatten() {
            let old = |m: fs::Metadata| {
                m.is_file()
                    && (m.modified().ok())
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|t| t > LEFT_BEHIND)
            };
            if e.file_name().to_str().is_some_and(is_temp) && e.metadata().is_ok_and(old) {
                fs::remove_file(e.path())?;
            }
        }
        Ok(())
    }
}

impl Storage for Folder {
    fn list(&self) -> io::Result<Vec<Object>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            // `.name.mxsync.icloud`: a stub of an older macOS.
            if let Some(real) = (name.strip_prefix('.')).and_then(|n| n.strip_suffix(".icloud")) {
                if ends(real, self.ext) {
                    out.push(Object {
                        name: real.to_owned(),
                        size: 0,
                        stamp: 0,
                        ready: false,
                    });
                }
                continue;
            }
            // Our own half-written ones start with a dot.
            if !ends(&name, self.ext) || name.starts_with('.') {
                continue;
            }
            // `DirEntry::metadata` doesn't follow links.
            let Ok(m) = entry.metadata() else { continue };
            if m.is_file() {
                out.push(Object {
                    name,
                    size: m.len(),
                    stamp: stamp(&m),
                    ready: ready(&m),
                });
            }
        }
        out.sort_by(|a, b| b.stamp.cmp(&a.stamp).then_with(|| a.name.cmp(&b.name)));
        out.truncate(self.max);
        Ok(out)
    }

    fn read(&self, name: &str, max: u64) -> io::Result<Vec<u8>> {
        plain_name(name, self.ext)?;
        let path = self.dir.join(name);
        let too_large = || io::Error::new(io::ErrorKind::InvalidData, "the file is too large");
        let fits = |m: fs::Metadata| {
            if !m.is_file() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "not a file"));
            }
            if m.len() > max {
                return Err(too_large());
            }
            Ok(())
        };
        // Before it is opened: opening a pipe waits. And the opened one: that is what is read.
        fits(fs::symlink_metadata(&path)?)?;
        let f = open_file(&path)?;
        fits(f.metadata()?)?;
        let mut b = Vec::new();
        f.take(max + 1).read_to_end(&mut b)?;
        if b.len() as u64 > max {
            return Err(too_large());
        }
        Ok(b)
    }

    fn replace(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        plain_name(name, self.ext)?;
        let id = crate::random_id().map_err(io::Error::other)?;
        // Only its last step: the folder itself is made when the person connects.
        if self.ext == PICTURE_EXT
            && let Err(e) = fs::create_dir(&self.dir)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e);
        }
        // Doesn't end in the extension, so nobody reads it before it is whole.
        let temp = self.dir.join(format!(".{id}.tmp"));
        let written = (|| {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&temp, self.dir.join(name))
        })();
        if written.is_err() {
            let _ = fs::remove_file(&temp);
            return written;
        }
        // The new name is on the disk only when the folder is. Not every file system can do that, and the file is whole.
        #[cfg(unix)]
        let _ = fs::File::open(&self.dir).and_then(|d| d.sync_all());
        let _ = self.sweep();
        Ok(())
    }

    fn remove(&self, name: &str) -> io::Result<()> {
        plain_name(name, self.ext)?;
        match fs::remove_file(self.dir.join(name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            r => r,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_regular_files_of_ours_are_seen() {
        let dir = tempfile::tempdir().expect("dir");
        let f = Folder::new(dir.path());
        f.replace("a.mxsync", b"one").expect("write");
        f.replace("a.mxsync", b"two").expect("replace");
        fs::write(dir.path().join("a (conflicted copy).mxsync"), b"old").expect("copy");
        fs::write(dir.path().join("a.sync-conflict-2026.mxsync"), b"old").expect("copy");
        fs::write(dir.path().join("notes.txt"), b"x").expect("other");
        fs::write(dir.path().join(".1.tmp"), b"half").expect("half");
        fs::write(dir.path().join(".b.mxsync.icloud"), b"").expect("stub");
        fs::create_dir(dir.path().join("dir.mxsync")).expect("dir");
        #[cfg(unix)]
        {
            let secret = dir.path().join("secret");
            fs::write(&secret, b"private").expect("file");
            std::os::unix::fs::symlink(&secret, dir.path().join("link.mxsync")).expect("link");
            assert!(f.read("link.mxsync", 100).is_err());
            // Also when it takes the place of a file after the look at it.
            assert!(open_file(&dir.path().join("link.mxsync")).is_err());
        }
        let list = f.list().expect("list");
        let mut names: Vec<_> = list.iter().map(|o| (o.name.as_str(), o.ready)).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                ("a (conflicted copy).mxsync", true),
                ("a.mxsync", true),
                ("a.sync-conflict-2026.mxsync", true),
                ("b.mxsync", false),
            ]
        );
        assert_eq!(f.read("a.mxsync", 100).expect("read"), b"two");
        assert!(f.read("a.mxsync", 2).is_err(), "larger than allowed");
        assert!(f.read("../a.mxsync", 100).is_err());
        assert!(f.replace("../a.mxsync", b"x").is_err());
        f.remove("a.mxsync").expect("remove");
        f.remove("a.mxsync").expect("gone already");
    }

    #[test]
    fn a_failed_write_leaves_the_old_file_and_no_rest() {
        let dir = tempfile::tempdir().expect("dir");
        let f = Folder::new(dir.path());
        f.replace("a.mxsync", b"good").expect("write");
        // The place of the file is taken by a folder: the rename fails.
        fs::create_dir_all(dir.path().join("b.mxsync/x")).expect("dir");
        assert!(f.replace("b.mxsync", b"new").is_err());
        assert_eq!(f.read("a.mxsync", 100).expect("read"), b"good");
        let rest = fs::read_dir(dir.path()).expect("dir").flatten();
        assert!(
            !rest
                .into_iter()
                .any(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        );
        let gone = Folder::new(dir.path().join("not mounted"));
        assert!(gone.replace("a.mxsync", b"x").is_err());
        assert!(!dir.path().join("not mounted").exists(), "never made here");
        let e = gone.list().expect_err("missing").kind();
        assert_eq!(e, io::ErrorKind::NotFound);
    }

    #[test]
    fn what_a_crash_left_behind_goes_after_a_day() {
        let dir = tempfile::tempdir().expect("dir");
        let f = Folder::new(dir.path());
        let day = std::time::Duration::from_secs(90_000);
        for (name, old) in [
            (".0123456789abcdef.tmp", true),
            (".fedcba9876543210.tmp", false),
            (".somebody-else.tmp", true),
        ] {
            let file = fs::File::create(dir.path().join(name)).expect("file");
            if old {
                let then = std::time::SystemTime::now() - day;
                file.set_modified(then).expect("time");
            }
        }
        f.replace("a.mxsync", b"new").expect("write");
        let mut left: Vec<_> = (fs::read_dir(dir.path()).expect("dir").flatten())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort_unstable();
        assert_eq!(
            left,
            [".fedcba9876543210.tmp", ".somebody-else.tmp", "a.mxsync"]
        );
    }

    #[test]
    fn folders_that_are_refused() {
        let dir = tempfile::tempdir().expect("dir");
        let own = dir.path().join("MyXterm");
        fs::create_dir_all(own.join("deep")).expect("dir");
        let own = [own];
        let sub = dir.path().join("Dropbox");
        fs::create_dir(&sub).expect("dir");
        assert_eq!(choose(&sub, &own), Ok(sub.join(NAME)));
        assert_eq!(choose(&own[0].join("deep"), &own), Err(BadFolder::Own));
        assert_eq!(
            choose(&dir.path().join("no"), &own),
            Err(BadFolder::Missing)
        );
        #[cfg(unix)]
        assert_eq!(choose(Path::new("/"), &own), Err(BadFolder::Root));
        fs::create_dir(sub.join(NAME)).expect("dir");
        let made = sub.join(NAME);
        assert_eq!(
            choose(&made, &own),
            Ok(made.clone()),
            "not one in the other"
        );
    }
}
