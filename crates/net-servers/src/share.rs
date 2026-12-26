//! The folder that is handed out. A name from the network is split and checked here; then `myxterm-rdp-folders` opens it
//! from the folder's own handle, one component at a time, and follows no link, junction or mount point. No path of this
//! computer is ever put together from a client's text.

use crate::StartError;
use myxterm_rdp::folders::{Meta, Status};
use myxterm_rdp_folders::fs::{Folder, Fs, Kind, Make, Want};
use myxterm_rdp_folders::places::Env;
use myxterm_rdp_folders::{OpenFailure, Spec, names, open_all};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// How long the folder may take to open.
const OPEN: Duration = Duration::from_secs(10);
/// The biggest file taken from a client.
pub const MAX_UPLOAD: u64 = 4 << 30;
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

/// `/a/b.bin` (or `\a\b.bin`, or `a/b.bin`) as names that each passed the rules. Empty: the folder itself.
pub fn split(path: &str) -> Result<Vec<String>, Refusal> {
    let mut out = Vec::new();
    for name in path.split(['/', '\\']).filter(|n| !n.is_empty()) {
        // A hidden file is not what somebody meant to hand out.
        if out.len() == names::MAX_DEPTH || name.starts_with('.') || !names::fine(name) {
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
            if e.name.starts_with('.') {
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
}

impl Incoming {
    /// `size`: as the client announces it. `id`: makes the temporary name the only one.
    pub fn new(
        share: &Arc<Share>,
        name: Vec<String>,
        size: Option<u64>,
        id: u64,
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
        let mut part = way.to_vec();
        part.push(format!(".myxterm-upload-{}-{id}", std::process::id()));
        let (node, _) = share.folder.open(&part, Self::new_file())?;
        Ok(Incoming {
            share: Arc::clone(share),
            node,
            part,
            name,
            placed: false,
        })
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

    pub fn write(&self, offset: u64, data: &[u8]) -> Result<(), Refusal> {
        if offset.saturating_add(data.len() as u64) > MAX_UPLOAD {
            return Err(Refusal::TooBig);
        }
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
                self.placed = true;
                Ok(())
            }
            // A memory stick's file system may not know "only if nothing is there": a new file and a copy do.
            Err(Status::NOT_SUPPORTED) => self.copy(),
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
}
