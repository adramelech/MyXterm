//! Windows: `myxterm-dir-handle` does the opens, renames and deletes on handles.

use super::{Fs, Kind, Make, Want, room, room_to_write, steps};
use crate::names;
use myxterm_dir_handle as dir;
use myxterm_rdp::folders::{Entry, Meta, Status};
use std::fs::File;
use std::os::windows::fs::FileExt as _;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub struct Folder {
    root: File,
}

pub struct Node {
    file: File,
    /// It has contents at least up to here, as far as is known.
    filled: AtomicU64,
}

/// A write that leaves out more than this makes the file sparse. Otherwise Windows writes the zeros in between first:
/// one byte at the end of a file of 100 GB would hold up the folder for minutes, long after the server was told that it
/// failed. Files that are written from the start to the end stay as they are.
const FAR: u64 = 64 << 20;

impl Node {
    fn leave_a_hole(&self, offset: u64) {
        let far = |n: &Node| offset > n.filled.load(Relaxed).saturating_add(FAR);
        if !far(self) {
            return;
        }
        // Where Windows can't say it (FAT, some network folders) nothing is done.
        if let Ok(n) = dir::contents(&self.file) {
            self.filled.store(n, Relaxed);
            if far(self) {
                let _ = dir::sparse(&self.file);
            }
        }
    }
}

fn nt(s: u32) -> Status {
    // The kernel's own words go back as they are, with one exception: "met a link" tells nothing useful.
    match s {
        // STATUS_REPARSE_POINT_ENCOUNTERED, STATUS_STOPPED_ON_SYMLINK
        0xC000_050B | 0x8000_002D => Status::ACCESS_DENIED,
        s => Status(s),
    }
}

fn io(e: std::io::Error) -> Status {
    match e.raw_os_error() {
        Some(2 | 3) => Status::OBJECT_NAME_NOT_FOUND,
        Some(32) => Status::SHARING_VIOLATION,
        Some(33) => Status::FILE_LOCK_CONFLICT,
        Some(39 | 112) => Status::DISK_FULL,
        Some(87) => Status::INVALID_PARAMETER,
        Some(21 | 23 | 53 | 59 | 64 | 1117) => Status::IO_DEVICE_ERROR,
        Some(121) => Status::IO_TIMEOUT,
        _ => Status::ACCESS_DENIED,
    }
}

fn meta_of(i: &dir::Info) -> Meta {
    Meta {
        attributes: i.attributes,
        created: i.created,
        accessed: i.accessed,
        written: i.written,
        changed: i.changed,
        size: i.size,
        allocated: i.allocated,
        links: i.links,
        directory: i.directory,
        delete_pending: false,
    }
}

const LOOK: dir::Rights = dir::Rights {
    read: false,
    write: false,
    delete: false,
    attributes: false,
};
const READ: dir::Rights = dir::Rights { read: true, ..LOOK };

/// Whether a file that was there already may be written to or replaced: decided by the name it really has, not by the one
/// it was opened with (`DESKTO~1.INI`).
fn may_write(file: &File, asked: &str) -> bool {
    match dir::own_name(file) {
        Ok(name) => names::creatable(&name),
        // Not every network folder can say it. Short names have a `~`.
        Err(_) => !asked.contains('~'),
    }
}

impl Folder {
    pub fn new(root: File) -> Result<Folder, Status> {
        Ok(Folder { root })
    }

    fn free(&self) -> Result<u64, Status> {
        Ok(steps::free(dir::volume(&self.root).map_err(nt)?.1))
    }
}

impl Fs for Folder {
    type Node = Node;
    type Listing = dir::Listing;

    fn open(&self, names: &[String], want: Want) -> Result<(Node, bool), Status> {
        for n in names {
            steps::reached(n);
        }
        let rights = dir::Rights {
            read: true,
            write: want.write,
            delete: want.delete,
            attributes: want.times,
        };
        let kind = match want.kind {
            Kind::Any => dir::Kind::Any,
            Kind::File => dir::Kind::File,
            Kind::Folder => dir::Kind::Folder,
        };
        let make = match want.make {
            Make::Open => dir::Make::Open,
            Make::New => dir::Make::New,
            Make::OpenOrNew => dir::Make::OpenOrNew,
        };
        let (file, new) = dir::open_in(&self.root, names, kind, make, rights).map_err(nt)?;
        let i = dir::info(&file).map_err(nt)?;
        if !new && !i.directory {
            // Another name of this file may be outside the shared folder.
            if want.write && i.links > 1 {
                return Err(Status::ACCESS_DENIED);
            }
            // (A new one has the name that was asked for, which passed already.)
            if want.write && !names.last().is_some_and(|n| may_write(&file, n)) {
                return Err(Status::ACCESS_DENIED);
            }
            if want.empty {
                dir::set_end(&file, 0).map_err(nt)?;
            }
        }
        if !new && i.directory && want.empty {
            return Err(Status::OBJECT_NAME_COLLISION);
        }
        let filled = AtomicU64::new(0);
        Ok((Node { file, filled }, new))
    }

    fn meta(&self, node: &Node) -> Result<Meta, Status> {
        Ok(meta_of(&dir::info(&node.file).map_err(nt)?))
    }

    fn id(&self, node: &Node) -> Result<(u64, u64), Status> {
        Ok((0, dir::file_id(&node.file).map_err(nt)?))
    }

    fn read(&self, node: &Node, offset: u64, buf: &mut [u8]) -> Result<usize, Status> {
        let mut done = 0;
        while done < buf.len() {
            match node.file.seek_read(&mut buf[done..], offset + done as u64) {
                Ok(0) => break,
                Ok(n) => done += n,
                // ERROR_HANDLE_EOF
                Err(e) if e.raw_os_error() == Some(38) => break,
                Err(e) => return Err(io(e)),
            }
        }
        Ok(done)
    }

    fn write(&self, node: &Node, offset: u64, data: &[u8]) -> Result<(), Status> {
        let end = offset
            .checked_add(data.len() as u64)
            .ok_or(Status::INVALID_PARAMETER)?;
        let now = dir::info(&node.file).map_err(nt)?.size;
        room_to_write(now, end, data.len() as u64, self.free()?)?;
        node.leave_a_hole(offset);
        let mut done = 0;
        while done < data.len() {
            match node.file.seek_write(&data[done..], offset + done as u64) {
                Ok(0) => return Err(Status::DISK_FULL),
                Ok(n) => done += n,
                Err(e) => return Err(io(e)),
            }
        }
        node.filled.fetch_max(end, Relaxed);
        Ok(())
    }

    fn set_end(&self, node: &Node, size: u64) -> Result<(), Status> {
        let now = dir::info(&node.file).map_err(nt)?.size;
        room(now, size, self.free()?)?;
        let size = i64::try_from(size).map_err(|_| Status::INVALID_PARAMETER)?;
        dir::set_end(&node.file, size).map_err(nt)?;
        node.filled.fetch_min(size as u64, Relaxed);
        Ok(())
    }

    fn set_times(
        &self,
        node: &Node,
        created: i64,
        accessed: i64,
        written: i64,
    ) -> Result<(), Status> {
        dir::set_times(&node.file, created.max(0), accessed.max(0), written.max(0)).map_err(nt)
    }

    fn flush(&self, node: &Node) -> Result<(), Status> {
        node.file.sync_all().map_err(io)
    }

    fn mark(&self, node: &Node) {
        let _ = dir::mark(&node.file);
    }

    fn list(&self, _: &Node) -> Result<dir::Listing, Status> {
        Ok(dir::Listing::default())
    }

    fn next(
        &self,
        node: &Node,
        listing: &mut dir::Listing,
        go_on: &dyn Fn() -> Result<(), Status>,
    ) -> Result<Option<Entry>, Status> {
        for seen in 1usize.. {
            if seen.is_multiple_of(256) {
                go_on()?;
            }
            let Some(f) = listing.next(&node.file).map_err(nt)? else {
                break;
            };
            match f.name {
                Some(name) if !f.link && names::fine(&name) => {
                    return Ok(Some(Entry {
                        name,
                        meta: meta_of(&f.info),
                    }));
                }
                _ => {}
            }
        }
        Ok(None)
    }

    fn look_up(&self, node: &Node, name: &str) -> Result<Option<Entry>, Status> {
        match dir::open_in(&node.file, &[name], dir::Kind::Any, dir::Make::Open, LOOK) {
            Ok((f, _)) => Ok(Some(Entry {
                name: name.to_string(),
                meta: meta_of(&dir::info(&f).map_err(nt)?),
            })),
            Err(0xC000_0034 | 0xC000_003A | 0xC000_0022 | 0xC000_050B) => Ok(None),
            Err(e) => Err(nt(e)),
        }
    }

    fn is_empty(&self, node: &Node) -> Result<bool, Status> {
        // A handle of its own: the listing's position belongs to the handle.
        let (again, _) =
            dir::open_in::<&str>(&node.file, &[], dir::Kind::Folder, dir::Make::Open, READ)
                .map_err(nt)?;
        let mut l = dir::Listing::default();
        while let Some(f) = l.next(&again).map_err(nt)? {
            if !matches!(f.name.as_deref(), Some("." | "..")) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn delete(&self, node: &Node, _: &[String]) -> Result<(), Status> {
        dir::delete(&node.file).map_err(nt)
    }

    fn rename(
        &self,
        node: &Node,
        _: &[String],
        to: &[String],
        replace: bool,
    ) -> Result<(), Status> {
        let (leaf, way) = to.split_last().ok_or(Status::ACCESS_DENIED)?;
        for n in way {
            steps::reached(n);
        }
        let (parent, _) =
            dir::open_in(&self.root, way, dir::Kind::Folder, dir::Make::Open, READ).map_err(nt)?;
        // What it would take the place of, known by its short name perhaps.
        if let Ok((there, _)) =
            dir::open_in(&parent, &[leaf], dir::Kind::Any, dir::Make::Open, LOOK)
            && !may_write(&there, leaf)
        {
            return Err(Status::ACCESS_DENIED);
        }
        steps::reached("rename");
        dir::rename(&node.file, &parent, leaf, replace).map_err(nt)
    }

    fn volume(&self) -> Result<(u64, u64), Status> {
        dir::volume(&self.root).map_err(nt)
    }

    fn same_name(a: &str, b: &str) -> bool {
        names::same(a, b)
    }
}
