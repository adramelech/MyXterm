//! A text file on this computer, edited in MyXterm (EDIT-001): read into memory, and saved with the same care as one on a
//! server. A new file beside it, written through to the disk and read back, takes its place in one step; if the file isn't
//! the one that was read, nothing is written and it asks. All of it blocks: not for the window's thread.
//!
//! The new file has the old one's permissions and group (Windows: everything the old one had, see `myxterm-replace-file`).
//! Hard links and extended attributes of the old one aren't carried over on macOS and Linux.

use crate::edit::{Contents, EditQuestionKind, MAX_EDIT_BYTES};
use crate::{hex, mtime_secs};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The file as it was when it was read or last saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalBaseline {
    /// Links resolved.
    pub path: PathBuf,
    pub size: u64,
    pub mtime: Option<u32>,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalRead {
    Whole {
        contents: Contents,
        baseline: LocalBaseline,
    },
    /// More than [`MAX_EDIT_BYTES`]: nothing was read.
    TooLarge { size: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalSaved {
    Done(LocalBaseline),
    /// Nothing was written. To go on, save again with this as `approved`.
    Asks(EditQuestionKind),
}

fn sha256(data: &[u8]) -> String {
    use sha2::Digest;
    hex(&sha2::Sha256::digest(data))
}

/// The real file at `path`: never a pipe or a device, which could hang or do something.
fn open(path: &Path) -> Result<(PathBuf, std::fs::File, std::fs::Metadata), String> {
    let named = |e: std::io::Error| format!("{}: {e}", path.display());
    let real = path.canonicalize().map_err(named)?;
    let only_files = |m: &std::fs::Metadata| match m.file_type() {
        t if t.is_file() => Ok(()),
        t if t.is_dir() => Err(format!("{} is a folder", path.display())),
        _ => Err(format!("{} isn't a regular file", path.display())),
    };
    only_files(&std::fs::symlink_metadata(&real).map_err(named)?)?;
    let file = std::fs::File::open(&real).map_err(named)?;
    let meta = file.metadata().map_err(named)?;
    only_files(&meta)?;
    Ok((real, file, meta))
}

pub fn read_local(path: &Path) -> Result<LocalRead, String> {
    let named = |e: std::io::Error| format!("{}: {e}", path.display());
    let (real, file, meta) = open(path)?;
    if meta.len() > MAX_EDIT_BYTES {
        return Ok(LocalRead::TooLarge { size: meta.len() });
    }
    let mut data = Vec::with_capacity(meta.len() as usize);
    let mut file = file.take(MAX_EDIT_BYTES + 1);
    file.read_to_end(&mut data).map_err(named)?;
    let size = data.len() as u64;
    if size > MAX_EDIT_BYTES {
        return Ok(LocalRead::TooLarge { size });
    }
    let after = file.get_ref().metadata().map_err(named)?;
    if after.modified().ok() != meta.modified().ok() || after.len() != size {
        return Err(format!(
            "{} changed while it was read; try again",
            path.display()
        ));
    }
    let baseline = LocalBaseline {
        path: real,
        size,
        mtime: mtime_secs(&meta),
        sha256: sha256(&data),
    };
    let contents = Contents::new(data);
    Ok(LocalRead::Whole { contents, baseline })
}

/// At most `len` bytes from byte `from` on, and the size of the file.
pub fn read_local_part(path: &Path, from: u64, len: usize) -> Result<(Vec<u8>, u64), String> {
    let named = |e: std::io::Error| format!("{}: {e}", path.display());
    let (_, mut file, meta) = open(path)?;
    let len = len.min(crate::MAX_PART_BYTES);
    file.seek(SeekFrom::Start(from)).map_err(named)?;
    let mut data = Vec::new();
    file.take(len as u64)
        .read_to_end(&mut data)
        .map_err(named)?;
    Ok((data, meta.len()))
}

/// What is at the place of `b` now, unless it is what `b` says.
fn differs(b: &LocalBaseline) -> Result<Option<EditQuestionKind>, String> {
    let named = |e: std::io::Error| format!("{}: {e}", b.path.display());
    let meta = match std::fs::symlink_metadata(&b.path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Some(EditQuestionKind::Missing));
        }
        Err(e) => return Err(named(e)),
    };
    // A folder on the way may lead elsewhere now, too.
    let real = b.path.canonicalize().map_err(named)?;
    if !meta.file_type().is_file() || real != b.path {
        let now = real.display().to_string();
        return Ok(Some(EditQuestionKind::Retargeted { now }));
    }
    let (size, mtime) = (meta.len(), mtime_secs(&meta));
    let mut seen = None;
    if size == b.size {
        let mut data = Vec::new();
        let file = std::fs::File::open(&b.path).map_err(named)?;
        file.take(b.size + 1)
            .read_to_end(&mut data)
            .map_err(named)?;
        let sha = sha256(&data);
        if sha == b.sha256 {
            return Ok(None);
        }
        seen = Some(sha);
    }
    Ok(Some(EditQuestionKind::Changed {
        size,
        mtime,
        sha256: seen,
    }))
}

/// A question that somebody said "go on" to covers just what it showed.
fn covered(found: &EditQuestionKind, approved: Option<&EditQuestionKind>) -> bool {
    !matches!(found, EditQuestionKind::Retargeted { .. }) && approved == Some(found)
}

/// Removes the new file unless it has become the old one.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Writes `contents` in place of the file that `baseline` describes.
pub fn save_local(
    contents: &Contents,
    baseline: &LocalBaseline,
    approved: Option<&EditQuestionKind>,
) -> Result<LocalSaved, String> {
    let path = &baseline.path;
    let named = |e: std::io::Error| format!("{}: {e}", path.display());
    let found = differs(baseline)?;
    if let Some(q) = found.as_ref().filter(|q| !covered(q, approved)) {
        return Ok(LocalSaved::Asks(q.clone()));
    }
    let old = match &found {
        Some(EditQuestionKind::Missing) => None,
        // A file that may not be written isn't replaced either, though the folder would allow it.
        _ => {
            let file = std::fs::OpenOptions::new().write(true).open(path);
            Some(file.and_then(|f| f.metadata()).map_err(named)?)
        }
    };
    let dir = path.parent().ok_or("it has no folder")?;
    let (part, mut file) = create_beside(dir)?;
    let part = Part(part);
    if let Some(q) = (old.as_ref()).and_then(|old| owner_lost(&file, old))
        && approved != Some(&q)
    {
        return Ok(LocalSaved::Asks(q));
    }
    let made = |e: std::io::Error| format!("couldn't write {}: {e}", part.0.display());
    file.write_all(contents.bytes()).map_err(made)?;
    if let Some(old) = &old {
        keep(&file, old).map_err(made)?;
    }
    file.sync_all().map_err(made)?;
    // What the disk has, not what was meant.
    let mut back = Vec::with_capacity(contents.bytes().len());
    file.seek(SeekFrom::Start(0)).map_err(made)?;
    (&file)
        .take(MAX_EDIT_BYTES + 1)
        .read_to_end(&mut back)
        .map_err(made)?;
    if back != contents.bytes() {
        return Err("the new file isn't what was written; nothing was changed".into());
    }
    let mtime = file.metadata().ok().as_ref().and_then(mtime_secs);
    drop(file);
    let now = differs(baseline)?;
    if now != found {
        return Ok(match now {
            Some(q) => LocalSaved::Asks(q),
            None => return Err("it changed while it was saved; try again".into()),
        });
    }
    match old {
        Some(_) => myxterm_replace_file::replace(&part.0, path).map_err(named)?,
        // Never over a file that came into being just now.
        None => {
            std::fs::hard_link(&part.0, path)
                .or_else(|e| match e.kind() {
                    std::io::ErrorKind::AlreadyExists => Err(e),
                    _ if path.symlink_metadata().is_ok() => Err(e),
                    // A disk without hard links.
                    _ => std::fs::rename(&part.0, path),
                })
                .map_err(named)?;
        }
    }
    #[cfg(unix)]
    if let Ok(dir) = std::fs::File::open(dir) {
        let _ = dir.sync_all();
    }
    Ok(LocalSaved::Done(LocalBaseline {
        path: path.clone(),
        size: contents.bytes().len() as u64,
        mtime,
        sha256: sha256(contents.bytes()),
    }))
}

/// A new file of our own in `dir`, for nobody else to read.
fn create_beside(dir: &Path) -> Result<(PathBuf, std::fs::File), String> {
    let mut last = String::new();
    for _ in 0..8 {
        let mut b = [0u8; 8];
        getrandom::fill(&mut b).map_err(|e| e.to_string())?;
        let path = dir.join(format!(".myxterm-{}.tmp", hex(&b)));
        let mut o = std::fs::OpenOptions::new();
        o.read(true).write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        match o.open(&path) {
            Ok(f) => return Ok((path, f)),
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!(
        "couldn't create a file in {}: {last}",
        dir.display()
    ))
}

/// Gives the new file the group and the permissions of the old one, in this order: a change of the group takes set-uid
/// bits away.
#[cfg(unix)]
fn keep(new: &std::fs::File, old: &std::fs::Metadata) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let is = new.metadata()?;
    let mut mode = old.mode() & 0o7777;
    if (is.uid(), is.gid()) != (old.uid(), old.gid())
        && std::os::unix::fs::fchown(new, Some(old.uid()), Some(old.gid())).is_err()
        && is.gid() != old.gid()
        && std::os::unix::fs::fchown(new, None, Some(old.gid())).is_err()
    {
        // Another group must not get what this one was allowed.
        mode &= !0o6070;
    }
    if new.metadata()?.uid() != old.uid() {
        mode &= !0o4000;
    }
    new.set_permissions(std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn keep(_: &std::fs::File, _: &std::fs::Metadata) -> std::io::Result<()> {
    Ok(())
}

/// The file belongs to somebody else, and the new one wouldn't. Root can give it to them.
#[cfg(unix)]
fn owner_lost(new: &std::fs::File, old: &std::fs::Metadata) -> Option<EditQuestionKind> {
    use std::os::unix::fs::MetadataExt;
    let is = new.metadata().ok()?;
    if is.uid() == old.uid() || is.uid() == 0 {
        return None;
    }
    Some(EditQuestionKind::OwnerChange {
        from: (Some(old.uid()), Some(old.gid())),
        to: (Some(is.uid()), Some(is.gid())),
    })
}

#[cfg(not(unix))]
fn owner_lost(_: &std::fs::File, _: &std::fs::Metadata) -> Option<EditQuestionKind> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Dir {
            let d =
                std::env::temp_dir().join(format!("mx-local-edit-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).expect("mkdir");
            Dir(d.canonicalize().expect("real path"))
        }

        fn file(&self, name: &str, data: &[u8]) -> PathBuf {
            let p = self.0.join(name);
            std::fs::write(&p, data).expect("write");
            p
        }

        fn names(&self) -> Vec<String> {
            let mut v: Vec<String> = (std::fs::read_dir(&self.0).expect("list"))
                .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn whole(p: &Path) -> (Vec<u8>, LocalBaseline) {
        match read_local(p).expect("read") {
            LocalRead::Whole { contents, baseline } => (contents.bytes().to_vec(), baseline),
            r => panic!("{r:?}"),
        }
    }

    fn of(data: &[u8]) -> Contents {
        Contents::new(data.to_vec())
    }

    fn done(r: Result<LocalSaved, String>) -> LocalBaseline {
        match r {
            Ok(LocalSaved::Done(b)) => b,
            r => panic!("{r:?}"),
        }
    }

    fn asks(r: Result<LocalSaved, String>) -> EditQuestionKind {
        match r {
            Ok(LocalSaved::Asks(q)) => q,
            r => panic!("{r:?}"),
        }
    }

    #[test]
    fn saved_again_and_again_with_nothing_left_beside_it() {
        let d = Dir::new("save");
        let p = d.file("a.conf", b"one\n");
        let (text, b) = whole(&p);
        assert_eq!(text, b"one\n");
        let b = done(save_local(&of(b"two!\n"), &b, None));
        assert_eq!(std::fs::read(&p).expect("read"), b"two!\n");
        assert_eq!(whole(&p).1, b, "the baseline is what is there");
        done(save_local(&of(b""), &b, None));
        assert_eq!(std::fs::read(&p).expect("read"), b"");
        assert_eq!(d.names(), ["a.conf"]);
    }

    #[test]
    fn a_file_that_changed_or_went_is_asked_about() {
        let d = Dir::new("ask");
        let p = d.file("a", b"one\n");
        let (_, b) = whole(&p);
        // As long as before: only what is in it tells.
        d.file("a", b"uno\n");
        let q = asks(save_local(&of(b"mine\n"), &b, None));
        assert!(
            matches!(q, EditQuestionKind::Changed { size: 4, .. }),
            "{q:?}"
        );
        assert_eq!(std::fs::read(&p).expect("read"), b"uno\n");
        // The answer is for what the question showed.
        d.file("a", b"dos!\n");
        let q = asks(save_local(&of(b"mine\n"), &b, Some(&q)));
        let b = done(save_local(&of(b"mine\n"), &b, Some(&q)));
        assert_eq!(std::fs::read(&p).expect("read"), b"mine\n");
        std::fs::remove_file(&p).expect("rm");
        let q = asks(save_local(&of(b"back\n"), &b, None));
        assert_eq!(q, EditQuestionKind::Missing);
        assert!(!p.exists());
        done(save_local(&of(b"back\n"), &b, Some(&q)));
        assert_eq!(std::fs::read(&p).expect("read"), b"back\n");
        assert_eq!(d.names(), ["a"]);
        // It was written again as it had been: nothing to ask.
        let (_, b) = whole(&p);
        d.file("a", b"back\n");
        done(save_local(&of(b"x"), &b, None));
    }

    #[test]
    fn parts_and_what_is_no_file() {
        let d = Dir::new("parts");
        let p = d.file("a", b"0123456789");
        assert_eq!(read_local_part(&p, 7, 100), Ok((b"789".to_vec(), 10)));
        assert_eq!(read_local_part(&p, 2, 3), Ok((b"234".to_vec(), 10)));
        assert_eq!(read_local_part(&p, 99, 3), Ok((Vec::new(), 10)));
        assert!(read_local(&d.0).is_err_and(|e| e.contains("folder")));
        assert!(read_local(&d.0.join("none")).is_err());
        let f = std::fs::File::create(d.0.join("big")).expect("create");
        f.set_len(MAX_EDIT_BYTES + 1).expect("grow");
        assert_eq!(
            read_local(&d.0.join("big")),
            Ok(LocalRead::TooLarge {
                size: MAX_EDIT_BYTES + 1
            })
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_keeps_leading_to_the_file_and_permissions_stay() {
        use std::os::unix::fs::PermissionsExt;
        let d = Dir::new("link");
        let p = d.file("real", b"#!/bin/sh\n");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o750)).expect("chmod");
        let link = d.0.join("link");
        std::os::unix::fs::symlink("real", &link).expect("link");
        let (_, b) = whole(&link);
        assert_eq!(b.path, p);
        let b = done(save_local(&of(b"#!/bin/sh\necho\n"), &b, None));
        assert!(
            link.symlink_metadata()
                .expect("stat")
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(&link).expect("read"), b"#!/bin/sh\necho\n");
        let mode = std::fs::metadata(&p).expect("stat").permissions().mode();
        assert_eq!(mode & 0o7777, 0o750);
        // A link in its place now: never written through.
        d.file("other", b"theirs\n");
        std::fs::remove_file(&p).expect("rm");
        std::os::unix::fs::symlink("other", &p).expect("link");
        let q = asks(save_local(&of(b"x"), &b, None));
        assert!(matches!(q, EditQuestionKind::Retargeted { .. }), "{q:?}");
        asks(save_local(&of(b"x"), &b, Some(&q)));
        assert_eq!(std::fs::read(d.0.join("other")).expect("read"), b"theirs\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_file_is_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        let d = Dir::new("read-only");
        let p = d.file("a", b"one\n");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o444)).expect("chmod");
        let (_, b) = whole(&p);
        if std::fs::OpenOptions::new().write(true).open(&p).is_ok() {
            eprintln!("running as root: permissions don't apply; test skipped");
            return;
        }
        assert!(save_local(&of(b"x"), &b, None).is_err());
        assert_eq!(std::fs::read(&p).expect("read"), b"one\n");
        assert_eq!(d.names(), ["a"]);
    }
}
