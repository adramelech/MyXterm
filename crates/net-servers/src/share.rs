//! The folder that is handed out. A name from the network is split and checked here; then `myxterm-rdp-folders` opens it
//! from the folder's own handle, one component at a time, and follows no link, junction or mount point. No path of this
//! computer is ever put together from a client's text.

use crate::StartError;
use myxterm_rdp::folders::{Meta, Status};
use myxterm_rdp_folders::fs::{Folder, Fs, Kind, Make, Want};
use myxterm_rdp_folders::places::Env;
use myxterm_rdp_folders::{OpenFailure, Spec, names, open_all};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
    /// The client went silent.
    NoAnswer,
    /// The system doesn't let the answer out: no route, a firewall, or macOS without the Local Network permission.
    NoRoute,
    /// The client ended it, with its own words.
    Client(String),
    /// Something that isn't the protocol, or a part of it that isn't here.
    Protocol,
    TooLong,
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
}

/// Never handed out and never taken. A name that starts with a dot is not what somebody meant to share. Nor is one that
/// only looks as if it didn't: Windows gives `.git` a second, short name, `GIT~1`, and some file systems leave out
/// characters that nobody sees.
fn hidden(name: &str) -> bool {
    let b = name.as_bytes();
    let short = b.windows(2).any(|w| w[0] == b'~' && w[1].is_ascii_digit());
    name.starts_with('.') || short || name.chars().any(crate::unseen)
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
        Ok(Share {
            uploads: uploads && opened.changes,
            overwrite,
            left: Mutex::new((MAX_FILES, MAX_BYTES)),
            folder: opened.into_folder(),
        })
    }

    pub fn uploads(&self) -> bool {
        self.uploads
    }

    pub fn look(&self, names: &[String]) -> Result<Open, Refusal> {
        let (node, _) = self.folder.open(names, READ)?;
        let meta = self.folder.meta(&node)?;
        Ok(Open { node, meta })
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
            out.push(Item {
                name: e.name,
                folder: e.meta.directory,
                size: e.meta.size,
            });
        }
        out.sort_by_cached_key(|i| (!i.folder, i.name.to_lowercase()));
        Ok((out, false))
    }
}

/// A file on its way in. It has a name of its own until it is complete; dropped before that, it is deleted. So a
/// broken upload never leaves half a configuration, and never a damaged old one.
pub struct Incoming {
    share: Arc<Share>,
    node: Node,
    part: Vec<String>,
    name: Vec<String>,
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
        let (leaf, way) = name.split_last().ok_or(Refusal::BadName)?;
        if !names::creatable(leaf) {
            return Err(Refusal::BadName);
        }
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
        let room = Room::new(share, size.unwrap_or(0))?;
        let (node, part) = Self::part(share, way)?;
        Ok(Incoming {
            share: Arc::clone(share),
            node,
            part,
            name,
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
            part.push(format!(".myxterm-upload-{}-{id}", std::process::id()));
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

    /// One piece after the other.
    pub fn write(&mut self, offset: u64, data: &[u8]) -> Result<(), Refusal> {
        if offset.saturating_add(data.len() as u64) > MAX_UPLOAD {
            return Err(Refusal::TooBig);
        }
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
            f.flush(&to)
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
