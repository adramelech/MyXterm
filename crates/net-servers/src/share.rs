//! The folder that is handed out. A name from the network is split and checked here; then `myxterm-rdp-folders` opens it
//! from the folder's own handle, one component at a time, and follows no link, junction or mount point. No path of this
//! computer is ever put together from a client's text.

use crate::StartError;
use myxterm_rdp::folders::{Meta, Status};
use myxterm_rdp_folders::fs::{Folder, Fs, Kind, Make, RESERVE, Want};
use myxterm_rdp_folders::places::Env;
use myxterm_rdp_folders::{OpenFailure, Spec, names, open_all};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long the folder may take to open.
const OPEN: Duration = Duration::from_secs(10);
/// The biggest file taken from a client.
pub const MAX_UPLOAD: u64 = 4 << 30;
/// What the uploads of one run may leave in the folder, all together.
pub const MAX_FILES: u32 = 1000;
pub const MAX_BYTES: u64 = 16 << 30;
/// Most entries of one listing.
pub const MAX_LIST: usize = 5000;

/// Why a client got nothing, or not everything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    NotFound,
    /// A name that can't be used: a way out of the folder, a link, a device name, a hidden file.
    BadName,
    /// Not a file, no rights, or a link.
    Denied,
    /// [`crate::Clients`] doesn't have this one.
    Outside,
    Busy,
    /// Uploads aren't switched on.
    ReadOnly,
    Exists,
    TooBig,
    Full,
    /// [`MAX_FILES`] or [`MAX_BYTES`].
    Limit,
    /// The right password from a second address, where only the first one may use it.
    PasswordTaken,
    /// Signed in, but the shell could not be started.
    NoShell,
    /// The client went silent.
    NoAnswer,
    /// The system doesn't let the answer out: no route, a firewall, or macOS without the Local Network permission.
    NoRoute,
    /// The client ended it, with its own words.
    Client(String),
    /// Something that isn't the protocol, or a part of it that isn't here.
    Protocol,
    TooLong,
    /// A piece of a file that doesn't follow the one before.
    Gap,
    Disk,
    /// The servers were stopped.
    Stopped,
}

impl From<Status> for Refusal {
    fn from(s: Status) -> Refusal {
        match s {
            Status::OBJECT_NAME_NOT_FOUND
            | Status::OBJECT_PATH_NOT_FOUND
            | Status::NO_SUCH_FILE => Refusal::NotFound,
            Status::OBJECT_NAME_COLLISION => Refusal::Exists,
            Status::OBJECT_NAME_INVALID => Refusal::BadName,
            Status::DISK_FULL => Refusal::Full,
            Status::ACCESS_DENIED
            | Status::FILE_IS_A_DIRECTORY
            | Status::NOT_A_DIRECTORY
            | Status::SHARING_VIOLATION
            | Status::MEDIA_WRITE_PROTECTED => Refusal::Denied,
            _ => Refusal::Disk,
        }
    }
}

type Node = <Folder as Fs>::Node;

const READ: Want = Want {
    kind: Kind::Any,
    make: Make::Open,
    write: false,
    delete: false,
    times: false,
    empty: false,
};

pub struct Share {
    folder: Folder,
    uploads: bool,
    overwrite: bool,
    /// Files and bytes that uploads may still leave here.
    left: Mutex<(u32, u64)>,
    /// What this run took in, no more than [`MAX_FILES`].
    own: Mutex<Vec<Own>>,
}

/// A file as the file system knows it, whatever it is called. Unix gives a deleted file's number to a new one, so there
/// it must also look as it did when it came.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Own((u64, u64), i64, u64);

impl Own {
    fn of(folder: &Folder, node: &Node) -> Result<Own, Status> {
        let id = folder.id(node)?;
        if cfg!(windows) {
            return Ok(Own(id, 0, 0));
        }
        let m = folder.meta(node)?;
        Ok(Own(id, m.written, m.size))
    }
}

/// An open file, or a folder, for reading.
pub struct Open {
    node: Node,
    pub meta: Meta,
}

/// One line of a listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub folder: bool,
    pub size: u64,
    /// Unix time of the last change.
    pub changed: i64,
}

impl Item {
    fn new(name: String, m: &Meta) -> Item {
        Item {
            name,
            folder: m.directory,
            size: if m.directory { 0 } else { m.size },
            // From 100 ns since 1601.
            changed: m.written / 10_000_000 - 11_644_473_600,
        }
    }
}

/// Never handed out and never taken. A name that starts with a dot is not what somebody meant to share. Nor is one that
/// only looks as if it didn't: Windows gives `.git` a second, short name, `GIT~1`, and some file systems leave out
/// characters that nobody sees.
fn hidden(name: &str) -> bool {
    let b = name.as_bytes();
    let short = b.windows(2).any(|w| w[0] == b'~' && w[1].is_ascii_digit());
    name.starts_with('.') || short || name.chars().any(crate::unseen)
}

const PART: &str = ".myxterm-upload-";
/// An unfinished upload that is older than this belongs to nobody any more.
const LEFT_FOR: Duration = Duration::from_secs(24 * 3600);
const CLEAN_TIME: Duration = Duration::from_secs(2);
const CLEAN_MOST: usize = 20_000;

/// Whether [`Incoming`] gives such a name.
fn part_name(name: &str) -> bool {
    let number = |n: &str| (1..=20).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit());
    let ids = name.strip_prefix(PART).and_then(|n| n.split_once('-'));
    ids.is_some_and(|(a, b)| number(a) && number(b))
}

/// `/a/b.bin` (or `\a\b.bin`, or `a/b.bin`) as names that each passed the rules. Empty: the folder itself.
pub fn split(path: &str) -> Result<Vec<String>, Refusal> {
    let mut out = Vec::new();
    for name in path.split(['/', '\\']).filter(|n| !n.is_empty()) {
        if out.len() == names::MAX_DEPTH || hidden(name) || !names::fine(name) {
            return Err(Refusal::BadName);
        }
        out.push(name.to_string());
    }
    Ok(out)
}

/// A path as a client means it that is in the folder `from`: `.` and `..` are taken apart as text, and `/` is the shared
/// folder. That is safe because no link is ever followed. What is left passes the rules for names.
pub fn resolve(from: &[String], path: &str) -> Result<Vec<String>, Refusal> {
    let mut out: Vec<&str> = match path.starts_with('/') {
        true => Vec::new(),
        false => from.iter().map(String::as_str).collect(),
    };
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(out.pop()),
            p => out.push(p),
        }
    }
    split(&out.join("/"))
}

impl Share {
    pub fn open(
        folder: &Path,
        env: &Env,
        uploads: bool,
        overwrite: bool,
    ) -> Result<Share, StartError> {
        let spec = Spec {
            path: folder.to_path_buf(),
            changes: uploads,
        };
        let opened = open_all(&[spec], env, OPEN).pop();
        let opened = opened
            .unwrap_or(Err(OpenFailure::NoAnswer))
            .map_err(|e| match e {
                OpenFailure::NotFound | OpenFailure::NotFolder => StartError::FolderNotFound,
                OpenFailure::Denied => StartError::FolderDenied,
                OpenFailure::NoAnswer => StartError::FolderNoAnswer,
                OpenFailure::Own => StartError::FolderKind(myxterm_rdp_folders::places::Place::Own),
            })?;
        // Nobody signs in here, so a disk, a home folder or a program's settings are never handed out, not even to read.
        if opened.place.wide() {
            return Err(StartError::FolderKind(opened.place));
        }
        let share = Share {
            uploads: uploads && opened.changes,
            overwrite,
            left: Mutex::new((MAX_FILES, MAX_BYTES)),
            own: Mutex::default(),
            folder: opened.into_folder(),
        };
        if share.uploads {
            // The servers don't depend on it.
            let _ = share.clean();
        }
        Ok(share)
    }

    /// Removes what uploads left here when MyXterm was killed: files with exactly the name that [`Incoming`] gives, which
    /// nobody has written to for a day. No run lasts that long. It looks at a part of a very big tree only.
    fn clean(&self) -> Result<(), Status> {
        let end = Instant::now() + CLEAN_TIME;
        let old = SystemTime::now().checked_sub(LEFT_FOR);
        let old = old.and_then(|t| t.duration_since(UNIX_EPOCH).ok());
        let old = old.map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
        let mut todo = VecDeque::from([Vec::new()]);
        let mut seen = 0;
        while let Some(at) = todo.pop_front() {
            let Ok((node, _)) = self.folder.open(&at, READ) else {
                continue;
            };
            let mut list = self.folder.list(&node)?;
            let mut ours = Vec::new();
            while let Some(e) = self.folder.next(&node, &mut list, &|| Ok(()))? {
                seen += 1;
                if seen > CLEAN_MOST || Instant::now() > end {
                    return Ok(());
                }
                let mut name = at.clone();
                name.push(e.name);
                let leaf = &name[at.len()];
                if part_name(leaf) && !e.meta.directory {
                    if Item::new(String::new(), &e.meta).changed < old {
                        ours.push(name);
                    }
                } else if e.meta.directory && !hidden(leaf) && name.len() < names::MAX_DEPTH {
                    todo.push_back(name);
                }
            }
            for name in ours {
                let want = Want {
                    kind: Kind::File,
                    delete: true,
                    ..READ
                };
                if let Ok((file, _)) = self.folder.open(&name, want) {
                    let _ = self.folder.delete(&file, &name);
                }
            }
        }
        Ok(())
    }

    pub fn uploads(&self) -> bool {
        self.uploads
    }

    pub fn look(&self, names: &[String]) -> Result<Open, Refusal> {
        let (node, _) = self.folder.open(names, READ)?;
        let meta = self.folder.meta(&node)?;
        Ok(Open { node, meta })
    }

    /// What an open file or folder is; `name`: how it is called to the client.
    pub fn item(&self, o: &Open, name: &str) -> Item {
        Item::new(name.to_string(), &o.meta)
    }

    /// 0: the end.
    pub fn read(&self, file: &Open, offset: u64, buf: &mut [u8]) -> Result<usize, Refusal> {
        Ok(self.folder.read(&file.node, offset, buf)?)
    }

    /// `true`: there was more.
    pub fn list(&self, folder: &Open) -> Result<(Vec<Item>, bool), Refusal> {
        let mut at = self.folder.list(&folder.node)?;
        let mut out = Vec::new();
        while let Some(e) = self.folder.next(&folder.node, &mut at, &|| Ok(()))? {
            if hidden(&e.name) {
                continue;
            }
            if out.len() == MAX_LIST {
                return Ok((out, true));
            }
            out.push(Item::new(e.name, &e.meta));
        }
        out.sort_by_cached_key(|i| (!i.folder, i.name.to_lowercase()));
        Ok((out, false))
    }

    /// The last part of a name for something new.
    fn leaf(name: &[String]) -> Result<&String, Refusal> {
        let leaf = name.last().ok_or(Refusal::BadName)?;
        match names::creatable(leaf) {
            true => Ok(leaf),
            false => Err(Refusal::BadName),
        }
    }

    /// Counts as one of the run's files.
    pub fn make_folder(self: &Arc<Self>, name: &[String]) -> Result<(), Refusal> {
        if !self.uploads {
            return Err(Refusal::ReadOnly);
        }
        Self::leaf(name)?;
        let mut room = Room::new(self, 0)?;
        let new = Want {
            kind: Kind::Folder,
            make: Make::New,
            ..READ
        };
        self.folder.open(name, new)?;
        room.kept = true;
        Ok(())
    }

    fn remember(&self, own: Own) {
        self.own.lock().unwrap_or_else(|p| p.into_inner()).push(own);
    }

    /// Gives another name to a file that this run took in, and to no other: clients write to a name of their own first.
    pub fn rename_own(&self, from: &[String], to: &[String]) -> Result<(), Refusal> {
        if !self.uploads {
            return Err(Refusal::ReadOnly);
        }
        Self::leaf(to)?;
        let want = Want {
            kind: Kind::File,
            delete: true,
            ..READ
        };
        let (node, _) = self.folder.open(from, want)?;
        let it = Own::of(&self.folder, &node)?;
        let known = self.own.lock().unwrap_or_else(|p| p.into_inner());
        if !known.contains(&it) {
            return Err(Refusal::Denied);
        }
        drop(known);
        Ok(self.folder.rename(&node, from, to, self.overwrite)?)
    }
}

/// A file on its way in. It has a name of its own until it is complete; dropped before that, it is deleted. So a
/// broken upload never leaves half a configuration, and never a damaged old one.
pub struct Incoming {
    share: Arc<Share>,
    node: Node,
    part: Vec<String>,
    name: Vec<String>,
    /// Where the next new byte goes.
    end: u64,
    placed: bool,
    // After the file: it is deleted first.
    room: Room,
}

/// What one upload takes from the limits of the run; given back when nothing of it stays.
struct Room {
    share: Arc<Share>,
    bytes: u64,
    kept: bool,
}

impl Room {
    /// For one file; `size`: as announced, which is checked and not taken.
    fn new(share: &Arc<Share>, size: u64) -> Result<Room, Refusal> {
        let mut left = share.left.lock().unwrap_or_else(|p| p.into_inner());
        if left.0 == 0 || size > left.1 {
            return Err(Refusal::Limit);
        }
        left.0 -= 1;
        Ok(Room {
            share: Arc::clone(share),
            bytes: 0,
            kept: false,
        })
    }

    fn take(&mut self, n: u64) -> Result<(), Refusal> {
        let mut left = self.share.left.lock().unwrap_or_else(|p| p.into_inner());
        left.1 = left.1.checked_sub(n).ok_or(Refusal::Limit)?;
        self.bytes += n;
        Ok(())
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        if !self.kept {
            let mut left = self.share.left.lock().unwrap_or_else(|p| p.into_inner());
            left.0 += 1;
            left.1 += self.bytes;
        }
    }
}

/// Whether a file of this size leaves enough of the disk free.
fn fits(size: u64, free: u64) -> Result<(), Refusal> {
    match size > free.saturating_sub(RESERVE) {
        true => Err(Refusal::Full),
        false => Ok(()),
    }
}

impl Incoming {
    /// `size`: as the client announces it.
    pub fn new(
        share: &Arc<Share>,
        name: Vec<String>,
        size: Option<u64>,
    ) -> Result<Incoming, Refusal> {
        if !share.uploads {
            return Err(Refusal::ReadOnly);
        }
        Share::leaf(&name)?;
        let way = &name[..name.len() - 1];
        if size.is_some_and(|s| s > MAX_UPLOAD) {
            return Err(Refusal::TooBig);
        }
        match share.folder.open(&name, READ) {
            Ok((there, _)) => {
                if share.folder.meta(&there)?.directory {
                    return Err(Refusal::Denied);
                }
                if !share.overwrite {
                    return Err(Refusal::Exists);
                }
            }
            Err(Status::OBJECT_NAME_NOT_FOUND) => {}
            Err(e) => return Err(e.into()),
        }
        let size = size.unwrap_or(0);
        let room = Room::new(share, size)?;
        // Every piece leaves `RESERVE` free, too. This only says it before the first one goes over the network.
        if size > 0 {
            fits(size, share.folder.volume()?.1)?;
        }
        let (node, part) = Self::part(share, way)?;
        Ok(Incoming {
            share: Arc::clone(share),
            node,
            part,
            name,
            end: 0,
            placed: false,
            room,
        })
    }

    /// The temporary file, beside the place of the whole one.
    fn part(share: &Share, way: &[String]) -> Result<(Node, Vec<String>), Refusal> {
        // For the whole program: two runs may hand out one folder.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut tries = 0;
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let mut part = way.to_vec();
            part.push(format!("{PART}{}-{id}", std::process::id()));
            match share.folder.open(&part, Self::new_file()) {
                Ok((node, _)) => return Ok((node, part)),
                // Left by a program that was killed, or another computer's in a folder on the network.
                Err(Status::OBJECT_NAME_COLLISION) if tries < 20 => tries += 1,
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn new_file() -> Want {
        Want {
            kind: Kind::File,
            make: Make::New,
            write: true,
            delete: true,
            ..READ
        }
    }

    /// One piece after the other, or over what is there. A gap would make a file that is huge on the disk and counts as
    /// a few bytes here.
    pub fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), Refusal> {
        let end = offset.saturating_add(data.len() as u64);
        if end > MAX_UPLOAD {
            return Err(Refusal::TooBig);
        }
        if offset > self.end {
            return Err(Refusal::Gap);
        }
        self.end = self.end.max(end);
        self.room.take(data.len() as u64)?;
        Ok(self.share.folder.write(&self.node, offset, data)?)
    }

    /// Complete: it gets its name. Without "overwrite" the system itself refuses to take the place of a file that came
    /// in the meantime.
    pub fn place(mut self) -> Result<(), Refusal> {
        let f = &self.share.folder;
        f.flush(&self.node)?;
        f.mark(&self.node);
        match f.rename(&self.node, &self.part, &self.name, self.share.overwrite) {
            Ok(()) => {
                (self.placed, self.room.kept) = (true, true);
                if let Ok(own) = Own::of(f, &self.node) {
                    self.share.remember(own);
                }
                Ok(())
            }
            // A memory stick's file system may not know "only if nothing is there": a new file and a copy do.
            Err(Status::NOT_SUPPORTED) => {
                self.copy()?;
                self.room.kept = true;
                Ok(())
            }
            Err(e) => Err(e.into()),
        }
    }

    fn copy(&self) -> Result<(), Refusal> {
        let f = &self.share.folder;
        let (to, _) = f.open(&self.name, Self::new_file())?;
        let run = || -> Result<(), Status> {
            let mut buf = vec![0; 1 << 20];
            let mut at = 0;
            loop {
                let n = f.read(&self.node, at, &mut buf)?;
                if n == 0 {
                    break;
                }
                f.write(&to, at, &buf[..n])?;
                at += n as u64;
            }
            f.flush(&to)?;
            f.mark(&to);
            self.share.remember(Own::of(f, &to)?);
            Ok(())
        };
        run().map_err(|e| {
            let _ = f.delete(&to, &self.name);
            e.into()
        })
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        if !self.placed {
            let _ = self.share.folder.delete(&self.node, &self.part);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_name_leads_out() {
        for good in [
            "fw.bin",
            "/fw.bin",
            "\\ios\\fw.bin",
            "ios//fw.bin",
            "a b.txt",
            "notes~",
            "~new.cfg",
        ] {
            assert!(split(good).is_ok(), "{good}");
        }
        assert_eq!(split("/").expect("root"), Vec::<String>::new());
        for bad in [
            "../x",
            "a/../../x",
            "..\\x",
            "/a/..",
            "C:\\x",
            "c:x",
            "\\\\?\\C:\\x",
            "file.txt:stream",
            "file.txt::$DATA",
            "CON",
            "nul.txt",
            "COM1",
            "aux.cfg",
            ".ssh/id",
            ".hidden",
            "x.",
            "x ",
            "a\0b",
            "a\nb",
            "a\u{202E}b",
            // Second names of .git and .env on Windows, and one with an invisible character.
            "GIT~1/hooks/post-commit",
            "ENV~1",
            "a/MYXTER~1",
            "\u{200C}.git/config",
        ] {
            assert_eq!(split(bad), Err(Refusal::BadName), "{bad:?}");
        }
        assert_eq!(split(&"a/".repeat(40)), Err(Refusal::BadName));
        // A network path loses its meaning: these are names in the folder.
        assert_eq!(
            split("\\\\server\\share\\x").expect("names"),
            ["server", "share", "x"]
        );
    }

    #[test]
    fn dots_are_text_and_never_lead_out() {
        for (from, path, want) in [
            ("", "", ""),
            ("", ".", ""),
            ("", "/../../..", ""),
            ("", "a/./b/../c", "a/c"),
            ("a/b", "", "a/b"),
            ("a/b", "..", "a"),
            ("a/b", "../../../c", "c"),
            ("a/b", "/c", "c"),
            ("a", "/ios//fw.bin", "ios/fw.bin"),
        ] {
            let from = split(from).expect("folder");
            let got = resolve(&from, path).map(|n| n.join("/"));
            assert_eq!(got, Ok(want.into()), "{path}");
        }
        for bad in [
            "/.ssh/id",
            "a\\..\\..\\b",
            "C:/x",
            "flash:x",
            "a/\0",
            "a/b:c",
            "a/.../b",
        ] {
            assert!(resolve(&[], bad).is_err(), "{bad:?}");
        }
    }

    /// Far behind the end is a file of any size made of nothing.
    #[test]
    fn a_gap_is_refused_and_a_rewrite_is_not() {
        let dir = crate::tests::ordinary();
        let share = Share::open(dir.path(), &Env::default(), true, false).expect("open");
        let mut f = Incoming::new(&Arc::new(share), vec!["a".into()], None).expect("new");
        f.write(0, b"0123").expect("first");
        assert_eq!(f.write(5, b"x"), Err(Refusal::Gap));
        assert_eq!(f.write(1 << 31, b"x"), Err(Refusal::Gap));
        f.write(4, b"4567").expect("next");
        f.write(2, b"ab").expect("over");
        f.place().expect("whole");
        let whole = std::fs::read(dir.path().join("a")).expect("read");
        assert_eq!(whole, b"01ab4567");
    }

    /// Review R1, S7. The App Store edition's files are marked by macOS itself; Linux has no such mark.
    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn what_came_in_is_marked_as_from_elsewhere() {
        let dir = crate::tests::ordinary();
        let share = Arc::new(Share::open(dir.path(), &Env::default(), true, false).expect("open"));
        let mark = |name: &str| {
            let mut f = Incoming::new(&share, vec![name.into()], None).expect("new");
            f.write(0, b"x").expect("write");
            let copied = name == "b";
            match copied {
                true => f.copy().expect("a file system that can't rename"),
                false => f.place().expect("whole"),
            }
            let at = dir.path().join(name);
            #[cfg(target_os = "macos")]
            {
                let mut b = [0; 64];
                let n = rustix::fs::getxattr(&at, "com.apple.quarantine", &mut b).expect("mark");
                String::from_utf8_lossy(&b[..n]).into_owned()
            }
            #[cfg(windows)]
            {
                let mut at = at.into_os_string();
                at.push(":Zone.Identifier");
                std::fs::read_to_string(at).expect("mark")
            }
        };
        for name in ["a", "b"] {
            let m = mark(name);
            assert!(m.starts_with("0081;") || m.contains("ZoneId=3"), "{m}");
        }
    }

    #[test]
    fn only_a_file_that_came_in_gets_another_name() {
        let dir = crate::tests::ordinary();
        let at = |n: &str| dir.path().join(n);
        std::fs::write(at("mine"), b"mine").expect("file");
        std::fs::write(at("other"), b"other").expect("file");
        let share = Arc::new(Share::open(dir.path(), &Env::default(), true, false).expect("open"));
        let go = |a: &str, b: &str| share.rename_own(&split(a)?, &split(b)?);
        let mut f = Incoming::new(&share, vec!["came.part".into()], None).expect("new");
        f.write(0, b"came").expect("write");
        f.place().expect("whole");
        assert_eq!(go("mine", "x"), Err(Refusal::Denied));
        assert_eq!(go("came.part", "mine"), Err(Refusal::Exists));
        assert_eq!(go("came.part", ".hidden"), Err(Refusal::BadName));
        assert_eq!(go("came.part", "CON"), Err(Refusal::BadName));
        assert_eq!(go("gone", "x"), Err(Refusal::NotFound));
        assert_eq!(share.make_folder(&["new".into()]), Ok(()));
        assert_eq!(share.make_folder(&["new".into()]), Err(Refusal::Exists));
        assert_eq!(go("new", "x"), Err(Refusal::Denied), "a folder");
        go("came.part", "new/came").expect("own");
        go("new/came", "again").expect("known by its number, not by its name");
        // Somebody else's file under the name of ours is not ours.
        std::fs::remove_file(at("again")).expect("remove");
        std::fs::write(at("again"), b"theirs").expect("file");
        assert_eq!(go("again", "x"), Err(Refusal::Denied));
        assert_eq!(std::fs::read(at("mine")).expect("read"), b"mine");
        let closed =
            Arc::new(Share::open(dir.path(), &Env::default(), false, false).expect("open"));
        assert_eq!(closed.make_folder(&["y".into()]), Err(Refusal::ReadOnly));
        assert_eq!(
            closed.rename_own(&["again".into()], &["y".into()]),
            Err(Refusal::ReadOnly)
        );
    }

    /// Code review R1, C-S10: only our own, and only old ones.
    #[test]
    fn what_a_crash_left_is_removed() {
        let dir = crate::tests::ordinary();
        let at = |n: &str| dir.path().join(n);
        std::fs::create_dir_all(at("a/b")).expect("folders");
        std::fs::create_dir(at(".git")).expect("folder");
        std::fs::create_dir(at(".myxterm-upload-1-1")).expect("folder");
        let put = |n: &str, days: u64| {
            let f = std::fs::File::create(at(n)).expect("file");
            let then = SystemTime::now() - Duration::from_secs(days * 24 * 3600 + 60);
            f.set_modified(then).expect("time");
        };
        let gone = [".myxterm-upload-123-7", "a/b/.myxterm-upload-4294967295-1"];
        let stay = [
            "a/.myxterm-upload-9-9x",
            "a/.myxterm-upload-9",
            "a/.myxterm-upload--9",
            "a/.myxterm-upload-1-2-3",
            "a/myxterm-upload-1-2",
            "old",
            ".git/.myxterm-upload-1-2",
        ];
        gone.iter().chain(&stay).for_each(|n| put(n, 1));
        put("a/.myxterm-upload-5-5", 0);
        let there = |all: &[&str]| all.iter().filter(|n| at(n).exists()).count();
        Share::open(dir.path(), &Env::default(), false, false).expect("open");
        assert_eq!(there(&gone), 2, "nothing is changed without uploads");
        Share::open(dir.path(), &Env::default(), true, false).expect("open");
        assert_eq!(there(&gone), 0);
        assert_eq!(there(&stay), stay.len());
        assert!(
            at("a/.myxterm-upload-5-5").exists(),
            "may still be written to"
        );
        assert!(at(".myxterm-upload-1-1").is_dir());
    }

    /// Code review R1, C-S5. The same for each piece: `room_to_write` of `myxterm-rdp-folders` and its tests.
    #[test]
    fn an_upload_leaves_room_on_the_disk() {
        assert_eq!(fits(1 << 20, RESERVE + (1 << 20)), Ok(()));
        assert_eq!(fits((1 << 20) + 1, RESERVE + (1 << 20)), Err(Refusal::Full));
        assert_eq!(fits(1, 0), Err(Refusal::Full));
    }

    /// What stays counts; what broke off is given back.
    #[test]
    fn uploads_of_one_run_have_a_limit() {
        let dir = crate::tests::ordinary();
        let mut share = Share::open(dir.path(), &Env::default(), true, false).expect("open");
        *share.left.get_mut().expect("lock") = (2, 100);
        let share = Arc::new(share);
        let up = |name: &str, size, n: usize, whole: bool| {
            let mut f = Incoming::new(&share, vec![name.into()], size)?;
            f.write(0, &vec![7; n])?;
            if whole { f.place() } else { Ok(()) }
        };
        assert_eq!(
            up("a", Some(101), 0, true),
            Err(Refusal::Limit),
            "announced"
        );
        assert_eq!(up("a", None, 101, true), Err(Refusal::Limit), "came anyway");
        for _ in 0..5 {
            assert_eq!(up("a", None, 90, false), Ok(()));
        }
        assert_eq!(up("a", Some(60), 60, true), Ok(()));
        assert_eq!(up("b", None, 60, true), Err(Refusal::Limit));
        assert_eq!(up("b", None, 40, true), Ok(()));
        assert_eq!(up("c", None, 0, true), Err(Refusal::Limit), "a third file");
        assert_eq!(std::fs::read_dir(dir.path()).expect("list").count(), 2);
    }
}
