//! Real log files: private, newly created (or appended to only when safe), never through a link below the log root,
//! never written by two loggers at once.

use crate::IfExists;
use crate::template::{self, Names, Os, TemplateError};
use crate::writer::{LogFile, Opener};
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// Collision suffixes tried before giving up (`name-1.log` … `name-999.log`).
const MAX_ATTEMPTS: u32 = 1000;

pub(crate) struct RealOpener {
    root: PathBuf,
    template: String,
    names: Names,
    /// The current run's expanded relative path (rotation parts share it).
    rel: PathBuf,
    target: Option<PathBuf>,
    if_exists: IfExists,
}

impl RealOpener {
    pub(crate) fn new(
        root: &Path,
        template: &str,
        names: Names,
    ) -> Result<RealOpener, TemplateError> {
        let rel = expand_now(template, &names)?;
        Ok(RealOpener {
            root: root.to_path_buf(),
            template: template.to_string(),
            names,
            rel,
            target: None,
            if_exists: IfExists::New,
        })
    }

    /// The file's name ends in `.{extension}` instead of `.log`: a constant of the caller's code, never of a session.
    pub(crate) fn ending(mut self, extension: &'static str) -> RealOpener {
        self.rel.set_extension(extension);
        self
    }

    /// Sets the file-exists rule and, for a pane that is already logging, the file to continue. A `resume` path
    /// that isn't plainly below the root is ignored (the template is used).
    pub(crate) fn with(mut self, if_exists: IfExists, resume: Option<PathBuf>) -> RealOpener {
        self.if_exists = if_exists;
        if let Some(rel) = resume
            .as_deref()
            .and_then(|p| p.strip_prefix(&self.root).ok())
            && rel.file_name().is_some()
            && rel.components().all(|c| matches!(c, Component::Normal(_)))
        {
            self.rel = rel.to_path_buf();
        }
        self
    }
}

fn expand_now(template: &str, names: &Names) -> Result<PathBuf, TemplateError> {
    template::expand(
        template,
        names,
        &jiff::ZonedDateTime::now(),
        std::process::id(),
        Os::CURRENT,
    )
}

impl Opener for RealOpener {
    fn open(&mut self, part: u32, fresh: bool) -> io::Result<Box<dyn LogFile>> {
        let append = self.if_exists == IfExists::Append && part == 0;
        // A retry of an appending log continues the same file (SESSION_LOGGING_R1 M2); otherwise it is a new run.
        if fresh && !append {
            self.rel = expand_now(&self.template, &self.names)
                .map_err(|e| io::Error::new(ErrorKind::InvalidInput, e))?;
        }
        let dir = self.rel.parent().unwrap_or(Path::new(""));
        let name = self
            .rel
            .file_name()
            .map(Path::new)
            .unwrap_or(Path::new("session.log"));
        self.target = Some(self.root.join(&self.rel));
        let dir = ensure_dirs(&self.root, dir)?;
        let mut first_attempt = 0;
        if append {
            let path = dir.join(name);
            self.target = Some(path.clone());
            match open_append(&path)? {
                Append::Opened(f) => return Ok(Box::new(f)),
                Append::Missing => {}
                // Another pane is writing this file: never interleave, take a numbered name.
                Append::Busy => first_attempt = 1,
            }
        }
        let stem = name
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ext = name
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        for attempt in first_attempt..MAX_ATTEMPTS {
            let mut file_name = stem.clone();
            if part > 0 {
                file_name.push_str(&format!(".{part:03}"));
            }
            if attempt > 0 {
                file_name.push_str(&format!("-{attempt}"));
            }
            file_name.push_str(&ext);
            let path = dir.join(file_name);
            self.target = Some(path.clone());
            match create_private(&path) {
                Ok(file) => return Ok(Box::new(RealFile::new(file, path)?)),
                // An existing file or a link at that name: never opened, never followed. Next name.
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "too many log files with this name",
        ))
    }

    fn target(&self) -> Option<PathBuf> {
        self.target.clone()
    }
}

/// Log files open in this process, so two panes never write one file (SESSION_LOGGING_R1 M3): (device, inode) on
/// Unix, the path elsewhere (where the share mode also refuses a second writer, from any process).
#[cfg(unix)]
type Key = (u64, u64);
#[cfg(not(unix))]
type Key = PathBuf;

static HELD: Mutex<Vec<Key>> = Mutex::new(Vec::new());

/// A held log file; released when the file is closed.
struct Held(Key);

impl Held {
    /// `None` when another logger of this process holds the file.
    fn take(key: Key) -> Option<Held> {
        let mut h = HELD.lock().unwrap_or_else(|e| e.into_inner());
        if h.contains(&key) {
            return None;
        }
        h.push(key.to_owned());
        Some(Held(key))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut h = HELD.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = h.iter().position(|k| *k == self.0) {
            h.swap_remove(i);
        }
    }
}

enum Append {
    Opened(RealFile),
    /// No file at that name: create one.
    Missing,
    /// Held by another logger (this process) or another program (Windows share mode).
    Busy,
}

fn unsafe_path(path: &Path, why: &str) -> io::Error {
    io::Error::new(
        ErrorKind::NotADirectory,
        format!("{} {why}, so it isn't appended to", path.display()),
    )
}

/// Opens an existing log to append to it, only if it is a regular file this user owns, with one link, that other
/// users can't write. Never follows a link, never blocks on a FIFO (SESSION_LOGGING_R1 M6).
fn open_append(path: &Path) -> io::Result<Append> {
    let mut o = OpenOptions::new();
    o.read(true).append(true);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ only: a second writer (another pane, another program) can't open it meanwhile.
        o.share_mode(0x0000_0001);
        // FILE_FLAG_OPEN_REPARSE_POINT: a link or junction is opened itself (and refused below), never followed.
        o.custom_flags(0x0020_0000);
    }
    let mut f = match o.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Append::Missing),
        #[cfg(unix)]
        Err(e) if e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) => {
            return Err(unsafe_path(path, "is a link"));
        }
        // ERROR_SHARING_VIOLATION: another program is writing it.
        #[cfg(windows)]
        Err(e) if e.raw_os_error() == Some(32) => return Ok(Append::Busy),
        Err(e) => return Err(e),
    };
    let m = f.metadata()?;
    if !m.is_file() {
        return Err(unsafe_path(path, "is not a regular file"));
    }
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut note = None;
    #[cfg(unix)]
    let key = {
        use std::os::unix::fs::MetadataExt;
        if m.uid() != rustix::process::geteuid().as_raw() {
            return Err(unsafe_path(path, "belongs to another user"));
        }
        if m.nlink() != 1 {
            return Err(unsafe_path(path, "has other hard links"));
        }
        if m.mode() & 0o022 != 0 {
            return Err(unsafe_path(path, "can be changed by other users"));
        }
        if m.mode() & 0o044 != 0 {
            note = Some(format!(
                "The log {} can be read by other users on this computer; its permissions were left as they are.",
                path.display()
            ));
        }
        (m.dev(), m.ino())
    };
    #[cfg(windows)]
    let key = {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT
        if m.file_attributes() & 0x400 != 0 {
            return Err(unsafe_path(path, "is a link"));
        }
        path.to_path_buf()
    };
    #[cfg(not(any(unix, windows)))]
    let key = path.to_path_buf();
    let Some(held) = Held::take(key) else {
        return Ok(Append::Busy);
    };
    // The first new line must not be glued to an old partial line.
    let needs_newline = m.len() > 0 && {
        let mut last = [0u8; 1];
        f.seek(SeekFrom::End(-1))?;
        f.read_exact(&mut last)?;
        last[0] != b'\n'
    };
    let mut rf = RealFile::with_held(f, path.to_path_buf(), Some(held))?;
    rf.needs_newline = needs_newline;
    rf.note = note;
    Ok(Append::Opened(rf))
}

/// `O_CREAT | O_EXCL` (a symlink at `path` fails with `AlreadyExists` instead of being followed), 0600 on Unix.
/// On Windows shared for reading only, as an appended log is (issue #340): while it is open nobody can write it,
/// delete it, rename it or remove or rename a folder it is in, so it can't go away under the writer (see
/// [`RealFile::check`]).
pub fn create_private(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ only (no FILE_SHARE_WRITE, no FILE_SHARE_DELETE).
        o.share_mode(0x0000_0001);
    }
    o.open(path)
}

fn create_dir_private(path: &Path, recursive: bool) -> io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(recursive);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(path)
}

/// Creates a folder of MyXterm's own when it is missing: readable by this user only (0700; Windows: as its parent).
pub fn private_folder(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    create_dir_private(path, true)
}

/// Creates `root` (when missing) and `rel` below it, one piece at a time; a piece that exists must be a real folder,
/// not a link (the root itself is the user's choice and may be one).
fn ensure_dirs(root: &Path, rel: &Path) -> io::Result<PathBuf> {
    if !root.is_dir() {
        create_dir_private(root, true)?;
    }
    let mut cur = root.to_path_buf();
    for c in rel.components() {
        let Component::Normal(piece) = c else {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "the log path leaves the log folder",
            ));
        };
        cur.push(piece);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_dir() => {}
            Ok(_) => {
                return Err(io::Error::new(
                    ErrorKind::NotADirectory,
                    format!("{} is not a folder (links are not followed)", cur.display()),
                ));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => match create_dir_private(&cur, false) {
                Ok(()) => {}
                // Created by someone else in between: check it again.
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    if !std::fs::symlink_metadata(&cur)?.file_type().is_dir() {
                        return Err(io::Error::new(
                            ErrorKind::NotADirectory,
                            format!("{} is not a folder", cur.display()),
                        ));
                    }
                }
                Err(e) => return Err(e),
            },
            Err(e) => return Err(e),
        }
    }
    Ok(cur)
}

struct RealFile {
    file: File,
    path: PathBuf,
    #[cfg(unix)]
    id: (u64, u64),
    /// Windows: on a local disk whose share modes hold (issue #340), so [`LogFile::check`] needn't look the path up.
    #[cfg(windows)]
    local: bool,
    needs_newline: bool,
    note: Option<String>,
    _held: Option<Held>,
}

impl RealFile {
    /// A file this logger just created (a new inode: nobody else holds it).
    fn new(file: File, path: PathBuf) -> io::Result<RealFile> {
        #[cfg(unix)]
        let key = {
            use std::os::unix::fs::MetadataExt;
            let m = file.metadata()?;
            (m.dev(), m.ino())
        };
        #[cfg(not(unix))]
        let key = path.clone();
        let held = Held::take(key);
        RealFile::with_held(file, path, held)
    }

    fn with_held(file: File, path: PathBuf, held: Option<Held>) -> io::Result<RealFile> {
        #[cfg(unix)]
        let id = {
            use std::os::unix::fs::MetadataExt;
            let m = file.metadata()?;
            (m.dev(), m.ino())
        };
        #[cfg(windows)]
        let local = myxterm_local_volume::share_modes_hold(&file);
        Ok(RealFile {
            file,
            path,
            #[cfg(unix)]
            id,
            #[cfg(windows)]
            local,
            needs_newline: false,
            note: None,
            _held: held,
        })
    }
}

impl Write for RealFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl LogFile for RealFile {
    fn sync(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    fn check(&self) -> io::Result<()> {
        // Windows, on a local disk: the log is open without FILE_SHARE_DELETE (created or appended), so the system
        // refuses to delete or rename it or a folder above it while it is open: there is nothing to look up (and
        // looking the path up after every batch cost a UTF-16 copy of it each time, issue #340). On a network share
        // or a user-mode file system the other side may not honour share modes: the path is still checked there.
        #[cfg(windows)]
        if self.local {
            return Ok(());
        }
        self.check_path()
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn needs_newline(&self) -> bool {
        self.needs_newline
    }

    fn take_note(&mut self) -> Option<String> {
        self.note.take()
    }
}

impl RealFile {
    /// The log's path still names this file: not removed (with its folder) and, on Unix, not replaced.
    fn check_path(&self) -> io::Result<()> {
        let m = match std::fs::symlink_metadata(&self.path) {
            Ok(m) => m,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(io::Error::new(
                    ErrorKind::NotFound,
                    "the log file or its folder was removed",
                ));
            }
            Err(e) => return Err(e),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if (m.dev(), m.ino()) != self.id {
                return Err(io::Error::new(
                    ErrorKind::NotFound,
                    "the log file was replaced",
                ));
            }
        }
        #[cfg(not(unix))]
        let _ = m;
        Ok(())
    }
}
