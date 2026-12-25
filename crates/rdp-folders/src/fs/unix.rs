//! macOS and Linux: every step is one `openat` below an open folder, without following a link.

use super::{
    CLOUD, DIRECTORY, Fs, HIDDEN, Kind, Make, NORMAL, READ_ONLY, Want, file_time, room,
    room_to_write, steps, unix_time,
};
use crate::names;
use myxterm_rdp::folders::{Entry, Meta, Status};
use rustix::fs::{
    AtFlags, FileType, Mode, OFlags, RenameFlags, Stat, Timespec, Timestamps, fstat, fstatvfs,
    ftruncate, futimens, mkdirat, openat, renameat, renameat_with, statat, unlinkat,
};
use rustix::io::Errno;
use std::os::fd::OwnedFd;

pub struct Folder {
    root: OwnedFd,
    device: u64,
}

pub struct Node {
    fd: OwnedFd,
    folder: bool,
}

/// Attempts of "open it or make it" when somebody else makes and deletes the name at the same time.
const TRIES: usize = 4;

fn status(e: Errno) -> Status {
    match e {
        Errno::NOENT => Status::OBJECT_NAME_NOT_FOUND,
        Errno::NOTDIR => Status::OBJECT_PATH_NOT_FOUND,
        Errno::EXIST => Status::OBJECT_NAME_COLLISION,
        Errno::ISDIR => Status::FILE_IS_A_DIRECTORY,
        Errno::NOTEMPTY => Status::DIRECTORY_NOT_EMPTY,
        Errno::NOSPC | Errno::DQUOT => Status::DISK_FULL,
        Errno::NAMETOOLONG | Errno::ILSEQ => Status::OBJECT_NAME_INVALID,
        Errno::INVAL | Errno::FBIG => Status::INVALID_PARAMETER,
        Errno::MFILE | Errno::NFILE | Errno::NOMEM => Status::INSUFFICIENT_RESOURCES,
        Errno::IO | Errno::STALE => Status::IO_DEVICE_ERROR,
        Errno::TIMEDOUT => Status::IO_TIMEOUT,
        Errno::XDEV => Status::NOT_SAME_DEVICE,
        Errno::OPNOTSUPP | Errno::NOSYS => Status::NOT_SUPPORTED,
        // Links (LOOP), rights, a read-only file system and everything else.
        _ => Status::ACCESS_DENIED,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Type {
    File,
    Folder,
    Other,
}

fn type_of(s: &Stat) -> Type {
    match FileType::from_raw_mode(s.st_mode) {
        FileType::RegularFile => Type::File,
        FileType::Directory => Type::Folder,
        _ => Type::Other,
    }
}

#[allow(clippy::unnecessary_cast)] // the field's type differs between systems
fn device(s: &Stat) -> u64 {
    s.st_dev as u64
}

#[allow(clippy::unnecessary_cast, clippy::useless_conversion)] // as above
fn meta_of(s: &Stat, name: Option<&str>) -> Meta {
    let directory = type_of(s) == Type::Folder;
    let mut attributes = if directory { DIRECTORY } else { 0 };
    if !directory && s.st_mode & 0o222 == 0 {
        attributes |= READ_ONLY;
    }
    if name.is_some_and(|n| n.starts_with('.')) {
        attributes |= HIDDEN;
    }
    #[cfg(target_os = "macos")]
    let created = {
        // SF_DATALESS: iCloud and other cloud folders keep the bytes elsewhere until somebody reads them.
        if s.st_flags & 0x4000_0000 != 0 {
            attributes |= CLOUD;
        }
        file_time(s.st_birthtime as i64, s.st_birthtime_nsec as i64)
    };
    #[cfg(not(target_os = "macos"))]
    let created = {
        let _ = CLOUD;
        file_time(s.st_mtime as i64, s.st_mtime_nsec as i64)
    };
    Meta {
        attributes: if attributes == 0 { NORMAL } else { attributes },
        created,
        accessed: file_time(s.st_atime as i64, s.st_atime_nsec as i64),
        written: file_time(s.st_mtime as i64, s.st_mtime_nsec as i64),
        changed: file_time(s.st_ctime as i64, s.st_ctime_nsec as i64),
        size: if directory {
            0
        } else {
            s.st_size.max(0) as u64
        },
        allocated: if directory {
            0
        } else {
            (s.st_blocks.max(0) as u64).saturating_mul(512)
        },
        // 16 bits on macOS, 64 on Linux.
        #[allow(clippy::unnecessary_fallible_conversions)]
        links: u32::try_from(s.st_nlink).unwrap_or(u32::MAX),
        directory,
        delete_pending: false,
    }
}

const STEP: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

impl Folder {
    /// `root`: the open folder itself.
    pub fn new(root: OwnedFd) -> Result<Folder, Status> {
        let device = device(&fstat(&root).map_err(status)?);
        Ok(Folder { root, device })
    }

    fn step(&self, parent: &OwnedFd, name: &str) -> Result<OwnedFd, Status> {
        steps::reached(name);
        let fd = openat(parent, name, STEP, Mode::empty()).map_err(|e| match e {
            Errno::NOENT => Status::OBJECT_PATH_NOT_FOUND,
            e => status(e),
        })?;
        if device(&fstat(&fd).map_err(status)?) != self.device {
            return Err(Status::ACCESS_DENIED);
        }
        Ok(fd)
    }

    /// The folder that holds the last of `names`, and that name. `names` isn't empty.
    fn parent<'a>(&self, names: &'a [String]) -> Result<(OwnedFd, &'a str), Status> {
        let (leaf, way) = names.split_last().ok_or(Status::ACCESS_DENIED)?;
        let mut at = self.again(&self.root)?;
        for n in way {
            at = self.step(&at, n)?;
        }
        Ok((at, leaf))
    }

    /// A handle of its own for the same folder (a copy would share the position).
    fn again(&self, folder: &OwnedFd) -> Result<OwnedFd, Status> {
        openat(folder, ".", STEP, Mode::empty()).map_err(status)
    }

    /// Opens what is there. The look before the open keeps a pipe or a device from being touched; the look after it is the
    /// one that counts.
    fn open_existing(&self, parent: &OwnedFd, name: &str, want: Want) -> Result<Node, Status> {
        steps::reached(name);
        let seen = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(status)?;
        let kind = type_of(&seen);
        if kind == Type::Other || device(&seen) != self.device {
            return Err(Status::ACCESS_DENIED);
        }
        steps::reached(name);
        if kind == Type::Folder {
            if want.kind == Kind::File {
                return Err(Status::FILE_IS_A_DIRECTORY);
            }
            if want.empty {
                return Err(Status::OBJECT_NAME_COLLISION);
            }
            let fd = self.step(parent, name)?;
            return Ok(Node { fd, folder: true });
        }
        if want.kind == Kind::Folder {
            return Err(Status::NOT_A_DIRECTORY);
        }
        let mode = if want.write {
            OFlags::RDWR
        } else {
            OFlags::RDONLY
        };
        let fd = openat(
            parent,
            name,
            mode | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(status)?;
        let real = fstat(&fd).map_err(status)?;
        if type_of(&real) != Type::File || device(&real) != self.device {
            return Err(Status::ACCESS_DENIED);
        }
        // Another name of this file may be outside the shared folder.
        if want.write && real.st_nlink > 1 {
            return Err(Status::ACCESS_DENIED);
        }
        if want.empty {
            ftruncate(&fd, 0).map_err(status)?;
        }
        Ok(Node { fd, folder: false })
    }

    fn make(&self, parent: &OwnedFd, name: &str, kind: Kind) -> Result<Node, Status> {
        steps::reached(name);
        if kind == Kind::Folder {
            mkdirat(parent, name, Mode::from_raw_mode(0o777)).map_err(status)?;
            let fd = self.step(parent, name)?;
            return Ok(Node { fd, folder: true });
        }
        let fd = openat(
            parent,
            name,
            OFlags::RDWR
                | OFlags::CREATE
                | OFlags::EXCL
                | OFlags::NOFOLLOW
                | OFlags::NOCTTY
                | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o666),
        )
        .map_err(status)?;
        Ok(Node { fd, folder: false })
    }

    /// An entry as the server may see it; `None`: a link, a special file, another file system, or gone.
    fn entry(&self, folder: &OwnedFd, name: &str) -> Result<Option<Entry>, Status> {
        let s = match statat(folder, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(s) => s,
            Err(Errno::NOENT | Errno::ACCESS) => return Ok(None),
            Err(e) => return Err(status(e)),
        };
        if type_of(&s) == Type::Other || device(&s) != self.device {
            return Ok(None);
        }
        Ok(Some(Entry {
            name: name.to_string(),
            meta: meta_of(&s, Some(name)),
        }))
    }

    /// The entry `name` is still the open file.
    fn is_it(&self, node: &Node, parent: &OwnedFd, name: &str) -> Result<(), Status> {
        let there = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).map_err(status)?;
        let open = fstat(&node.fd).map_err(status)?;
        if (there.st_dev, there.st_ino) != (open.st_dev, open.st_ino) {
            return Err(Status::OBJECT_NAME_NOT_FOUND);
        }
        Ok(())
    }

    fn free(&self, fd: &OwnedFd) -> Result<u64, Status> {
        let v = fstatvfs(fd).map_err(status)?;
        Ok(steps::free(v.f_bavail.saturating_mul(v.f_frsize)))
    }
}

impl Fs for Folder {
    type Node = Node;
    type Listing = rustix::fs::Dir;

    fn open(&self, names: &[String], want: Want) -> Result<(Node, bool), Status> {
        if names.is_empty() {
            let fd = self.again(&self.root)?;
            return Ok((Node { fd, folder: true }, false));
        }
        let (parent, name) = self.parent(names)?;
        for _ in 0..TRIES {
            if want.make != Make::New {
                match self.open_existing(&parent, name, want) {
                    Err(Status::OBJECT_NAME_NOT_FOUND) if want.make == Make::OpenOrNew => {}
                    r => return r.map(|n| (n, false)),
                }
            }
            match self.make(&parent, name, want.kind) {
                Err(Status::OBJECT_NAME_COLLISION) if want.make == Make::OpenOrNew => {}
                r => return r.map(|n| (n, true)),
            }
        }
        Err(Status::SHARING_VIOLATION)
    }

    fn meta(&self, node: &Node) -> Result<Meta, Status> {
        Ok(meta_of(&fstat(&node.fd).map_err(status)?, None))
    }

    #[allow(clippy::unnecessary_cast)] // the field's type differs between systems
    fn id(&self, node: &Node) -> Result<(u64, u64), Status> {
        let s = fstat(&node.fd).map_err(status)?;
        Ok((device(&s), s.st_ino as u64))
    }

    fn read(&self, node: &Node, offset: u64, buf: &mut [u8]) -> Result<usize, Status> {
        let mut done = 0;
        while done < buf.len() {
            match rustix::io::pread(&node.fd, &mut buf[done..], offset + done as u64) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(Errno::INTR) => {}
                Err(e) => return Err(status(e)),
            }
        }
        Ok(done)
    }

    fn write(&self, node: &Node, offset: u64, data: &[u8]) -> Result<(), Status> {
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or(Status::INVALID_PARAMETER)?;
        let now = fstat(&node.fd).map_err(status)?.st_size.max(0) as u64;
        room_to_write(now, end, data.len() as u64, self.free(&node.fd)?)?;
        let mut done = 0;
        while done < data.len() {
            match rustix::io::pwrite(&node.fd, &data[done..], offset + done as u64) {
                Ok(0) => return Err(Status::DISK_FULL),
                Ok(n) => done += n,
                Err(Errno::INTR) => {}
                Err(e) => return Err(status(e)),
            }
        }
        Ok(())
    }

    fn set_end(&self, node: &Node, size: u64) -> Result<(), Status> {
        let now = fstat(&node.fd).map_err(status)?.st_size.max(0) as u64;
        room(now, size, self.free(&node.fd)?)?;
        ftruncate(&node.fd, size).map_err(status)
    }

    fn set_times(&self, node: &Node, _: i64, accessed: i64, written: i64) -> Result<(), Status> {
        let time = |t: i64| {
            let (tv_sec, tv_nsec) = if t > 0 { unix_time(t) } else { (0, 0) };
            Timespec {
                tv_sec,
                tv_nsec: if t > 0 {
                    tv_nsec as _
                } else {
                    rustix::fs::UTIME_OMIT as _
                },
            }
        };
        futimens(
            &node.fd,
            &Timestamps {
                last_access: time(accessed),
                last_modification: time(written),
            },
        )
        .map_err(status)
    }

    fn flush(&self, node: &Node) -> Result<(), Status> {
        rustix::fs::fsync(&node.fd).map_err(status)
    }

    fn mark(&self, node: &Node) {
        #[cfg(target_os = "macos")]
        {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            // 0081: downloaded, not yet opened (as clipboard files are marked).
            let _ = rustix::fs::fsetxattr(
                &node.fd,
                "com.apple.quarantine",
                format!("0081;{secs:08x};MyXterm;").as_bytes(),
                rustix::fs::XattrFlags::empty(),
            );
        }
        #[cfg(not(target_os = "macos"))]
        let _ = node;
    }

    fn list(&self, node: &Node) -> Result<rustix::fs::Dir, Status> {
        rustix::fs::Dir::new(self.again(&node.fd)?).map_err(status)
    }

    fn next(
        &self,
        node: &Node,
        listing: &mut rustix::fs::Dir,
        go_on: &dyn Fn() -> Result<(), Status>,
    ) -> Result<Option<Entry>, Status> {
        for seen in 1usize.. {
            if seen.is_multiple_of(256) {
                go_on()?;
            }
            let Some(e) = listing.next() else { break };
            let e = e.map_err(status)?;
            let Ok(name) = e.file_name().to_str() else {
                continue;
            };
            if !names::fine(name) {
                continue;
            }
            if let Some(e) = self.entry(&node.fd, name)? {
                return Ok(Some(e));
            }
        }
        Ok(None)
    }

    fn look_up(&self, node: &Node, name: &str) -> Result<Option<Entry>, Status> {
        self.entry(&node.fd, name)
    }

    fn is_empty(&self, node: &Node) -> Result<bool, Status> {
        for e in self.list(node)? {
            let e = e.map_err(status)?;
            if !matches!(e.file_name().to_bytes(), b"." | b"..") {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn delete(&self, node: &Node, names: &[String]) -> Result<(), Status> {
        let (parent, name) = self.parent(names)?;
        self.is_it(node, &parent, name)?;
        steps::reached("delete");
        let flags = if node.folder {
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        unlinkat(&parent, name, flags).map_err(status)
    }

    fn rename(
        &self,
        node: &Node,
        from: &[String],
        to: &[String],
        replace: bool,
    ) -> Result<(), Status> {
        let (old, old_name) = self.parent(from)?;
        let (new, new_name) = self.parent(to)?;
        self.is_it(node, &old, old_name)?;
        // A folder never takes the place of anything, and nothing takes the place of a folder.
        if replace && !node.folder {
            match statat(&new, new_name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(s) if type_of(&s) != Type::File => return Err(Status::ACCESS_DENIED),
                Ok(_) | Err(Errno::NOENT) => {}
                Err(e) => return Err(status(e)),
            }
            steps::reached("rename");
            return renameat(&old, old_name, &new, new_name).map_err(status);
        }
        steps::reached("rename");
        // One step in the kernel, or not at all: a file system that can't do it gets an error, no look-then-rename.
        renameat_with(&old, old_name, &new, new_name, RenameFlags::NOREPLACE).map_err(|e| match e {
            Errno::OPNOTSUPP | Errno::NOSYS => Status::NOT_SUPPORTED,
            e => status(e),
        })
    }

    fn volume(&self) -> Result<(u64, u64), Status> {
        let v = fstatvfs(&self.root).map_err(status)?;
        Ok((
            v.f_blocks.saturating_mul(v.f_frsize),
            v.f_bavail.saturating_mul(v.f_frsize),
        ))
    }

    fn same_name(a: &str, b: &str) -> bool {
        if cfg!(target_os = "macos") {
            names::same(a, b)
        } else {
            a == b
        }
    }
}
