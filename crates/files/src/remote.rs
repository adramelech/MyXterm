//! The remote back-end boundary (FTP_COMMANDER_R1 §3 Q1, B5).
//!
//! [`RemoteFs`] is **mechanism only**: each method does one thing on the server and reports what the server said. It
//! never retries by overwriting, never picks a conflict policy, never decides which commit to attempt and never says
//! "done". All of that is the integrity layer in `lib.rs`/`tree.rs`, written once above this trait: temp names, the
//! folder walk, `decide`/`same_state`, the conflict protocol, which commit to attempt (from [`Caps`]), verification
//! policy, cleanup, and the [`crate::Verified`]/[`crate::Commit`] values.
//!
//! The trait keeps an associated write [`RemoteFs::Handle`] so a back end that can verify by handle (SFTP: FSTAT and
//! FSETSTAT on the open file) keeps that guarantee (R1 B5: no lowest-common-denominator path-only interface).
//! [`Caps`] says honestly what a back end can and cannot guarantee; the integrity layer degrades by it.
//!
//! R1 names `commit_free`/`commit_replace` as trait methods: here they are the back end's single **primitive**
//! (no-clobber link; atomic replace), with a tri-state answer (done / not offered / failed). The fallbacks (checked
//! rename, aside-and-restore) are built above from [`RemoteFs::lstat`] and [`RemoteFs::rename`], because choosing a
//! fallback is policy. `set_times`/`set_mode` of an upload are part of [`RemoteFs::seal`] (SFTP sets them on the
//! handle); `set_mode` on a path is the Chmod operation.

use std::future::Future;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};

/// How a temporary file can be committed onto a free name without replacing a file that appeared meanwhile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoclobberCommit {
    /// A link onto the new name: can't replace anything on any server (SFTP `hardlink@openssh.com`). When the server
    /// turns out not to offer it, the primitive says so and the checked rename is used.
    Link,
    /// Probe the name, then rename: a window remains ("checked just before; not guaranteed").
    CheckedRename,
    /// The server can't rename at all: only an explicitly chosen in-place write can upload (R1 B6).
    None,
}

/// Content checksum the server can compute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashCap {
    Sha256,
    None,
}

/// What a back end can guarantee (R1 §3 Q1). Informational for the UI; the integrity layer degrades by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    /// A temporary file is created with O_EXCL semantics (never opens a file someone planted).
    pub exclusive_create: bool,
    /// Size, times and mode of an upload are read and set on the open handle, not by a path someone could swap.
    pub verify_by_handle: bool,
    pub noclobber_commit: NoclobberCommit,
    /// Replacing an existing file is one atomic step.
    pub atomic_replace: bool,
    pub hash: HashCap,
    /// Modification times are exact (not a listing's approximation).
    pub exact_mtime: bool,
    pub set_mtime: bool,
    pub set_mode: bool,
    /// Can tell a link from what it points to.
    pub lstat: bool,
    /// Browsing and a transfer can run at the same time on one connection.
    pub concurrent_ops: bool,
    pub utf8_names: bool,
    /// No temporary file and no rename (SCP, SFTP-002): an upload onto a name that is free is written straight there
    /// without asking (an interruption leaves an incomplete file under that name, and the message says so); replacing
    /// an existing file still needs the user's explicit in-place choice ([`crate::Event::NeedsDirectWrite`]).
    pub in_place_new: bool,
    /// An upload goes to the final name's own staging area on the server and appears there complete, in one step, at
    /// its commit; until then the old file is untouched (S3). No temporary file, no rename.
    pub staged_upload: bool,
    /// Folders are only the common start of names (S3): one may be gone as soon as the last file in it is.
    pub implicit_folders: bool,
    /// Reading can start in the middle of a file ([`RemoteFs::open_read_from`]).
    pub read_from: bool,
}

/// What kind of entry a path names (not following links for `lstat`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Dir,
    File,
    Symlink,
    Other,
}

/// File attributes as a back end reports them. `size`, `mtime`, `permissions`, owner are `None` when not reported.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Meta {
    pub kind: Kind,
    pub size: Option<u64>,
    pub mtime: Option<u32>,
    pub permissions: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    /// What the server calls this version of the content, where it has a name for it (S3: the entity tag).
    pub version: Option<String>,
}

/// What tells one state of a file from another: an approval to replace it covers exactly this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Seen {
    pub size: u64,
    pub mtime: Option<u32>,
    /// A digest of [`Meta::version`].
    version: Option<[u8; 16]>,
}

impl Seen {
    pub fn new(size: u64, mtime: Option<u32>) -> Seen {
        Seen {
            size,
            mtime,
            version: None,
        }
    }
}

/// What became of a source while it was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Since {
    Same,
    /// Bigger and not older: most likely something was added to its end, as in a log.
    Grown,
    /// Shorter, or of another time or version: what was read may be old and new content.
    Changed,
}

impl Seen {
    pub fn since(&self, now: Seen) -> Since {
        if now == *self {
            Since::Same
        } else if self.size > 0
            && now.size > self.size
            && now.mtime >= self.mtime
            && (self.version, now.version) == (None, None)
        {
            Since::Grown
        } else {
            Since::Changed
        }
    }
}

impl Meta {
    pub fn seen(&self) -> Seen {
        use sha2::Digest;
        let digest = |v: &String| {
            let mut out = [0; 16];
            out.copy_from_slice(&sha2::Sha256::digest(v.as_bytes())[..16]);
            out
        };
        Seen {
            version: self.version.as_ref().map(digest),
            ..Seen::new(self.size.unwrap_or(0), self.mtime)
        }
    }

    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }

    pub fn is_symlink(&self) -> bool {
        self.kind == Kind::Symlink
    }

    /// A regular file (not a folder, link, socket, device or pipe).
    pub fn is_regular(&self) -> bool {
        self.kind == Kind::File
    }
}

/// One entry of a folder listing.
#[derive(Clone, Debug)]
pub(crate) struct DirEntry {
    pub name: String,
    pub meta: Meta,
}

/// What a folder listing had but can't show. Only FTP leaves anything out: lines in a form MyXterm can't read, names
/// that aren't UTF-8 or hold a `/`, and what lies beyond its limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NotShown {
    pub entries: u64,
    /// The folder has more entries than were read at all.
    pub more: bool,
    /// The server's listings may leave out names that start with a dot, and this one shows none. Not counted by
    /// [`NotShown::any`]: it is true of nearly every folder of such a server.
    pub dots: bool,
}

impl NotShown {
    pub fn any(self) -> bool {
        self.entries > 0 || self.more
    }
}

/// A folder's entries.
#[derive(Clone, Debug, Default)]
pub(crate) struct DirList {
    pub entries: Vec<DirEntry>,
    pub not_shown: NotShown,
}

/// Why a back-end operation failed. Displays as the server's message only, so the integrity layer's messages read
/// exactly as they did before the boundary existed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FsError {
    pub message: String,
    pub kind: ErrorKind,
}

/// What kind of failure an [`FsError`] is, where the integrity layer must tell them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ErrorKind {
    Other,
    /// Known not to exist (not merely "couldn't check"). Back ends without lstat use it so a probe never reads
    /// "couldn't check" as "free".
    NotFound,
    /// No answer in time.
    TimedOut,
    /// The server doesn't implement the command at all (FTP 500/502/504).
    Unsupported,
}

impl FsError {
    pub fn other(message: impl Into<String>) -> FsError {
        FsError::new(ErrorKind::Other, message)
    }

    pub fn new(kind: ErrorKind, message: impl Into<String>) -> FsError {
        FsError {
            message: message.into(),
            kind,
        }
    }
}

impl std::fmt::Display for FsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<FsError> for String {
    fn from(e: FsError) -> String {
        e.message
    }
}

/// What [`RemoteFs::seal`] applies to a finished upload.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Seal {
    /// Modification (and access) time to keep; `None` = the local file had none, so nothing is set.
    pub mtime: Option<u32>,
    pub mode: Option<u32>,
    pub owner: Option<(u32, u32)>,
}

/// What a staged upload may do when it is committed.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Onto<'a> {
    /// `None`: only onto a free name. `Some`: only over exactly this [`Meta::version`].
    pub version: Option<&'a str>,
    /// The server refused to enforce it ([`StageEnd::NotEnforced`]): the back end looks right before the commit.
    pub checked_only: bool,
}

/// A committed upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Staged {
    pub version: String,
    /// The server made sure of [`Onto`]; otherwise it was only checked just before.
    pub enforced: bool,
    /// What the replaced file had and this one hasn't ([`crate::Event::SettingsLost`]).
    pub lost: Vec<&'static str>,
}

/// How a staged upload ended without being known to be there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StageEnd {
    /// Given up as asked. Nothing was written.
    Cancelled,
    /// The name was taken or the version replaced in the meantime. Nothing was written.
    Changed,
    /// The server doesn't take the condition. Nothing was written.
    NotEnforced,
    /// Nothing moved for too long. Nothing was written.
    TimedOut,
    /// Nothing was written.
    Failed,
    /// The commit was sent and its answer lost: written or not, nobody knows.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StageError {
    pub end: StageEnd,
    pub message: String,
    /// What the server still stores of it, as a sentence.
    pub leftover: Option<String>,
}

/// Why a remote checksum wasn't available.
#[derive(Debug)]
pub(crate) enum NoHash {
    /// The server can't compute one at all (SFTP-only account, tools missing, no HASH command): remembered for the
    /// session.
    Unavailable(String),
    /// This file only (unreadable, timed out): the next transfer tries again.
    ThisFile(String),
}

/// A remote checksum that has run for `limit` is given up, for this file.
pub(crate) async fn within(
    limit: Duration,
    run: impl Future<Output = Result<String, NoHash>>,
) -> Result<String, NoHash> {
    (tokio::time::timeout(limit, run).await)
        .unwrap_or_else(|_| Err(NoHash::ThisFile("the checksum command timed out".into())))
}

/// One remote back end. Every method takes `&self`: browsing and transfers share the back end on one task.
pub(crate) trait RemoteFs {
    /// A stream of a remote file's bytes ([`RemoteFs::open_read`]).
    type Reader: AsyncRead + Unpin;
    /// An open file being written ([`RemoteFs::create_temp`]).
    type Handle: AsyncWrite + Unpin;

    fn caps(&self) -> Caps;

    /// Set when this back end acts as root ([`crate::Files::start_as_root`]): saves are stricter then.
    fn as_root(&self) -> Option<&crate::root::AsRoot> {
        None
    }

    /// The server's canonical form of `path` (SFTP realpath).
    async fn canonicalize(&self, path: &str) -> Result<String, FsError>;
    /// The entries of a folder (bounded by the back end's listing cap), names as the server sent them.
    async fn list(&self, path: &str) -> Result<DirList, FsError>;
    /// Attributes, following links.
    async fn stat(&self, path: &str) -> Result<Meta, FsError>;
    /// Attributes of the path itself (a link is a link).
    async fn lstat(&self, path: &str) -> Result<Meta, FsError>;
    async fn exists(&self, path: &str) -> Result<bool, FsError>;

    async fn open_read(&self, path: &str) -> Result<Self::Reader, FsError>;
    /// The same after the first `offset` bytes; only asked where [`Caps::read_from`].
    async fn open_read_from(&self, path: &str, _offset: u64) -> Result<Self::Reader, FsError> {
        self.open_read(path).await
    }
    /// `reader` reads nothing ahead while the limit is low ([`crate::Limiter`]); for back ends that would.
    fn pace(
        &self,
        _reader: &mut Self::Reader,
        _limiter: Option<std::sync::Arc<crate::limit::Limiter>>,
    ) {
    }
    /// After the reader returned end of file: the server's final word on the download (FTP: the 226 reply). The reader
    /// is kept by the caller and dropped where it always was.
    async fn finish_read(&self, reader: &mut Self::Reader) -> Result<(), FsError>;
    /// [`RemoteFs::open_read`] of exactly this [`Meta::version`]: another one is an error, also half-way.
    async fn open_exact(&self, path: &str, version: Option<&str>) -> Result<Self::Reader, FsError> {
        let _ = version;
        self.open_read(path).await
    }

    /// Whether an existing file is replaced in one step here, asked without touching one. `true` also where only the
    /// attempt tells.
    async fn replaces_at_once(&self) -> bool {
        true
    }

    /// Creates `path` for writing, exclusively where [`Caps::exclusive_create`] (an existing file is never opened).
    async fn create_temp(&self, path: &str) -> Result<Self::Handle, FsError>;
    /// Opens the **final** name for writing, replacing what is there: only for an in-place write the user chose
    /// explicitly (R1 B6). Back ends that can always write a temporary file first refuse it.
    /// `size` and `mode` are what will be written (SCP announces both before the data; others ignore them).
    async fn create_direct(
        &self,
        path: &str,
        size: u64,
        mode: Option<u32>,
    ) -> Result<Self::Handle, FsError>;
    /// Opens the file that is there for writing, changing nothing yet: never creates one. With its attributes now.
    async fn open_existing(&self, path: &str) -> Result<(Self::Handle, Meta), FsError> {
        let _ = path;
        Err(FsError::new(
            ErrorKind::Unsupported,
            "this server can't write into a file that is there",
        ))
    }
    /// The file of `handle` ends after `len` bytes.
    async fn cut(&self, handle: &mut Self::Handle, len: u64) -> Result<(), FsError> {
        let _ = (handle, len);
        Err(FsError::new(
            ErrorKind::Unsupported,
            "this server can't shorten a file",
        ))
    }
    /// Gives the file `to` what `from` has and SFTP doesn't carry, as far as this account may. What it hasn't after that;
    /// `None`: nobody can tell.
    async fn keep(&self, from: &str, to: &str) -> Option<Vec<crate::root::Lost>> {
        let _ = (from, to);
        None
    }
    /// After the last byte was written and flushed: the size the server reports for what this handle wrote.
    async fn finish(&self, handle: &mut Self::Handle) -> Result<u64, FsError>;
    /// Applies times, mode and owner (owner may fail silently: it needs privileges), makes the data durable and
    /// closes the handle. `Ok(true)` when the modification time was set.
    async fn seal(
        &self,
        handle: &mut Self::Handle,
        path: &str,
        seal: Seal,
    ) -> Result<bool, FsError>;
    /// Stops writing (error or cancel). Never removes anything: cleanup is the caller's.
    async fn abort(&self, handle: &mut Self::Handle);

    /// Starts an upload of `size` bytes to `path` that appears only when it is committed ([`Caps::staged_upload`]).
    async fn stage(&self, path: &str, size: u64, onto: Onto<'_>) -> Result<Self::Handle, FsError> {
        let _ = (path, size, onto);
        Err(FsError::new(
            ErrorKind::Unsupported,
            "this server has no staged uploads",
        ))
    }
    /// Ends a staged upload: `commit` after every byte was written, or gives it up and removes what the server stores
    /// of it. May be dropped and called again. `Ok` also from giving up when the commit had already happened.
    async fn end_stage(
        &self,
        handle: &mut Self::Handle,
        commit: bool,
    ) -> Result<Staged, StageError> {
        let _ = (handle, commit);
        Err(StageError {
            end: StageEnd::Failed,
            message: "this server has no staged uploads".into(),
            leftover: None,
        })
    }

    /// The no-clobber primitive: make `to` name the file at `from` without ever replacing an existing `to`.
    /// `Ok(false)` = not offered by this server; `Err` = it failed (perhaps because `to` exists).
    async fn commit_free(&self, from: &str, to: &str) -> Result<bool, FsError>;
    /// The atomic-replace primitive: rename `from` over `to`. `Ok(false)` = not offered by this server.
    async fn commit_replace(&self, from: &str, to: &str) -> Result<bool, FsError>;
    /// A plain rename. Whether an existing `to` is replaced depends on the server: callers probe first.
    async fn rename(&self, from: &str, to: &str) -> Result<(), FsError>;
    async fn remove(&self, path: &str) -> Result<(), FsError>;
    /// Removes the file only while it is this [`Meta::version`].
    async fn remove_exact(&self, path: &str, version: Option<&str>) -> Result<(), FsError> {
        let _ = version;
        self.remove(path).await
    }
    /// Why `path` can never be deleted or renamed here (S3: a bucket). Asked before anything in it is touched.
    fn fixed(&self, path: &str) -> Option<&'static str> {
        let _ = path;
        None
    }
    async fn rmdir(&self, path: &str) -> Result<(), FsError>;
    async fn mkdir(&self, path: &str) -> Result<(), FsError>;
    /// Permission bits of `path` (follows links on SFTP: callers refuse links first).
    async fn set_mode(&self, path: &str, mode: u32) -> Result<(), FsError>;

    /// Starts a SHA-256 of the remote file at `path`. `Err` = known to be unavailable before anything is sent. It may
    /// run for `limit` ([`within`]); waiting for its turn doesn't count. The caller stops it on cancel.
    #[allow(clippy::type_complexity)]
    fn hash<'s>(
        &'s self,
        path: &'s str,
        limit: Duration,
    ) -> Result<impl Future<Output = Result<String, NoHash>> + 's, NoHash>;

    /// The same of its first `size` bytes, for a file that grew while it was read.
    #[allow(clippy::type_complexity)]
    fn hash_first<'s>(
        &'s self,
        path: &'s str,
        size: u64,
        limit: Duration,
    ) -> Result<impl Future<Output = Result<String, NoHash>> + 's, NoHash> {
        let _ = (path, size, limit);
        Err::<std::future::Ready<_>, _>(NoHash::Unavailable(
            "this server can't checksum the first part of a file".into(),
        ))
    }

    /// A transfer starts (`true`) or ended (`false`). Back ends whose requests time out by the clock (SFTP) allow
    /// a reply to wait longer while a transfer fills the link: the transfer's own stall check bounds a dead peer.
    fn transferring(&self, on: bool) {
        let _ = on;
    }

    /// `true`: a rename that is running, or starts before `false`, stops as soon as it can. Only for back ends where
    /// one can take long.
    fn stop_operation(&self, stop: bool) {
        let _ = stop;
    }

    /// The way to run constant commands on the server that see the same files, for many small files as one stream
    /// (XFER-106). `None`: file by file.
    fn commands(&self) -> Option<&crate::Transport> {
        None
    }

    /// Makes the data of the file at `path` durable, as far as the server offers it.
    async fn sync(&self, path: &str) -> Result<(), FsError> {
        let _ = path;
        Ok(())
    }

    /// Removes what is stored of an upload that never became a file.
    async fn remove_unfinished(&self, upload: &crate::UnfinishedUpload) -> crate::UploadState {
        let _ = upload;
        crate::UploadState::Failed("this server has no unfinished uploads".into())
    }

    /// Ends the session (best effort).
    async fn close(&self);
}
