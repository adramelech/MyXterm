//! The folder of recordings: what is in it, a file from elsewhere put into it, one deleted. Blocking: not for the UI
//! thread.

use crate::EXTENSION;
use crate::read::{Header, MAX_FILE, Problem, Reader, last_time};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The most recordings the list has: the newest.
pub const MAX_LISTED: usize = 10_000;
/// What is read of a file's end to find its length.
const TAIL: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recording {
    pub path: PathBuf,
    /// The file's name without its ending.
    pub name: String,
    pub bytes: u64,
    pub modified: Option<SystemTime>,
    /// `None`: it can't be played.
    pub header: Option<Header>,
    /// Not known for version 3 without reading all of it.
    pub length: Option<Duration>,
}

fn is_cast(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
}

/// The recordings in `folder`, the newest first. A folder that isn't there has none.
pub fn list(folder: &Path) -> io::Result<Vec<Recording>> {
    let entries = match std::fs::read_dir(folder) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut found: Vec<(Option<SystemTime>, PathBuf, u64)> = Vec::new();
    for e in entries.flatten() {
        // A link is not followed: `DirEntry::metadata` is the entry's own.
        let Some(m) = e.metadata().ok().filter(|m| m.is_file()) else {
            continue;
        };
        if is_cast(&e.path()) {
            found.push((m.modified().ok(), e.path(), m.len()));
        }
    }
    found.sort_by(|a, b| b.cmp(a));
    found.truncate(MAX_LISTED);
    Ok(found.into_iter().map(look).collect())
}

fn look((modified, path, bytes): (Option<SystemTime>, PathBuf, u64)) -> Recording {
    let header = Reader::open(&path).ok().map(|r| r.header().clone());
    let length = (header.as_ref())
        .filter(|h| h.version == 2)
        .and_then(|_| tail_length(&path, bytes).ok().flatten());
    let name = path.file_stem().map(|n| n.to_string_lossy().into_owned());
    let name = myxterm_sessionlog::clean_line(&name.unwrap_or_default(), 200);
    Recording {
        path,
        name,
        bytes,
        modified,
        header,
        length,
    }
}

fn tail_length(path: &Path, bytes: u64) -> io::Result<Option<Duration>> {
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(bytes.saturating_sub(TAIL)))?;
    let mut tail = Vec::new();
    f.take(TAIL).read_to_end(&mut tail)?;
    Ok(last_time(&tail))
}

/// Copies a recording made elsewhere into `folder`, as a file of this user's own; the original stays. Its beginning is
/// read first: what is no recording is not copied. Returns the copy.
pub fn import(from: &Path, folder: &Path) -> Result<PathBuf, Problem> {
    drop(Reader::open(from)?);
    myxterm_sessionlog::private_folder(folder)?;
    let stem = from.file_stem().map(|n| n.to_string_lossy());
    let stem = myxterm_sessionlog::sanitize_piece(
        stem.as_deref().unwrap_or_default(),
        myxterm_sessionlog::Os::CURRENT,
    );
    let stem = if stem.is_empty() { "recording" } else { &stem };
    let mut src = File::open(from)?.take(MAX_FILE + 1);
    let mut n = 0;
    let (path, mut to) = loop {
        let name = match n {
            0 => format!("{stem}.{EXTENSION}"),
            n => format!("{stem}-{n}.{EXTENSION}"),
        };
        let path = folder.join(name);
        match myxterm_sessionlog::create_private(&path) {
            Ok(f) => break (path, f),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 999 => n += 1,
            Err(e) => return Err(e.into()),
        }
    };
    let copied = match io::copy(&mut src, &mut to) {
        Ok(n) if n > MAX_FILE => Err(Problem::TooLarge),
        Ok(_) => Ok(()),
        Err(e) => Err(e.into()),
    };
    drop(to);
    if copied.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    copied.map(|()| path)
}

/// Deletes one recording: a file directly in `folder` with a recording's ending, nothing else.
pub fn delete(path: &Path, folder: &Path) -> io::Result<()> {
    let ours = path.parent() == Some(folder) && is_cast(path);
    if !ours || !std::fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "this isn't a recording in the recordings folder",
        ));
    }
    std::fs::remove_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAST: &str =
        "{\"version\": 2, \"width\": 80, \"height\": 24, \"title\": \"t\"}\n[1.5, \"o\", \"a\"]\n";

    #[test]
    fn the_list_has_recordings_only() {
        let dir = tempfile::tempdir().expect("tmp");
        assert_eq!(list(&dir.path().join("none")).expect("none"), Vec::new());
        std::fs::write(dir.path().join("a.cast"), CAST).expect("write");
        std::fs::write(dir.path().join("bad.cast"), "no").expect("write");
        std::fs::write(dir.path().join("notes.txt"), CAST).expect("write");
        std::fs::create_dir(dir.path().join("dir.cast")).expect("dir");
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("notes.txt"), dir.path().join("l.cast"))
            .expect("link");
        let mut all = list(dir.path()).expect("list");
        all.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<_> = all.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["a", "bad"]);
        assert_eq!(all[0].length, Some(Duration::from_millis(1500)));
        assert_eq!(all[1].header, None);
    }

    #[test]
    fn an_import_is_a_private_copy_under_a_free_name() {
        let dir = tempfile::tempdir().expect("tmp");
        let folder = dir.path().join("recordings");
        let from = dir.path().join("demo.json");
        std::fs::write(&from, CAST).expect("write");
        let a = import(&from, &folder).expect("import");
        let b = import(&from, &folder).expect("again");
        assert_eq!(a, folder.join("demo.cast"));
        assert_eq!(b, folder.join("demo-1.cast"));
        assert_eq!(std::fs::read_to_string(&b).expect("read"), CAST);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).expect("meta").permissions().mode() & 0o777;
            assert_eq!((mode(&a), mode(&folder)), (0o600, 0o700));
        }
        std::fs::write(&from, "something else").expect("write");
        assert_eq!(import(&from, &folder), Err(Problem::NotACast));
        assert_eq!(list(&folder).expect("list").len(), 2);
    }

    #[test]
    fn only_a_recording_in_the_folder_is_deleted() {
        let dir = tempfile::tempdir().expect("tmp");
        let folder = dir.path().join("recordings");
        std::fs::create_dir(&folder).expect("dir");
        let outside = dir.path().join("x.cast");
        let (inside, notes) = (folder.join("x.cast"), folder.join("notes.txt"));
        for p in [&outside, &inside, &notes] {
            std::fs::write(p, CAST).expect("write");
        }
        assert!(delete(&outside, &folder).is_err());
        assert!(delete(&folder.join("../x.cast"), &folder).is_err());
        assert!(delete(&notes, &folder).is_err());
        delete(&inside, &folder).expect("deleted");
        assert!(outside.exists() && notes.exists() && !inside.exists());
    }
}
