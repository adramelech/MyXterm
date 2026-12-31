//! Files panel engine (SFTP-001/003, v0.3 transport).
//!
//! The terminal's `ssh` runs as an OpenSSH *master* (ControlMaster) with a private control socket. This engine opens the
//! SFTP subsystem **through that existing connection** (`ssh -s … sftp` with `ControlMaster=no` and `BatchMode=yes`), so it
//! can never ask for a password or MFA code a second time (pain point 2, REG-008), and speaks the SFTP protocol with
//! `russh-sftp` over the child's stdio. Everything runs on a dedicated thread with its own Tokio runtime: a slow or broken
//! SFTP server can never block the terminal or the UI (REG-001/002), and a missing subsystem is reported within a timeout
//! (REG-059).
//!
//! The same engine also runs over the built-in SSH engine's own connection (SSH-013): the caller hands it a
//! [`Channels`] provider ([`Files::start_on`]) that opens the SFTP subsystem and the two constant helper commands as new
//! channels on the terminal's authenticated connection. Listing, transfers, temp files, verification and the conflict
//! policy are the same code for both transports; only how bytes reach the server differs.
//!
//! Browsing and transfers are served concurrently on that thread: listings never wait behind a large download, and
//! transfers start in order from a bounded FIFO queue, two at a time over SFTP. Every transfer is cancellable and never leaves a partial file.

#![forbid(unsafe_code)]

mod batch;
pub mod compare;
mod content_type;
pub mod drives;
mod edit;
mod ftp;
pub mod ftp_signin;
mod insides;
mod kept;
mod limit;
pub mod local;
mod local_edit;
mod preview;
mod relay;
mod remote;
pub mod root;
mod s3;
pub mod s3_signin;
mod scp;
mod sftp;
mod tar;
mod tree;

pub use edit::{
    Contents, EditAnswer, EditBaseline, EditFound, EditQuestionKind, EditRead, EditStep,
    MAX_EDIT_BYTES,
};
use edit::{EditApprovals, EditShown};
pub use insides::{Inside, MAX_INSIDES, NoInsides};
pub use kept::Kept;
use kept::{Part, Rest, Stranded, Taken};
pub use limit::Limiter;
pub use local_edit::{
    LocalBaseline, LocalRead, LocalSave, LocalSaved, read_local, read_local_part, save_local,
    sweep_local,
};
use myxterm_spawn_lock::SpawnAlone as _;
pub use preview::{MAX_PART_BYTES, MAX_PREVIEW_BYTES, Preview, Want};
pub use relay::Lender;
pub use remote::{Caps, HashCap, NoclobberCommit, NotShown};
use remote::{
    ErrorKind, FsError, Meta, NoHash, Onto, RemoteFs, Seal, Seen, Since, StageEnd, StageError,
    Staged,
};
use russh_sftp::client::SftpSession;
pub use s3_signin::{S3Login, S3SignedIn, S3Stop};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

/// How to reach the remote through the terminal's master connection.
#[derive(Debug, Clone)]
pub struct Remote {
    /// `ssh` options identical to the terminal's (ControlPath, -p, -J, -l …), so `%C` resolves to the same socket.
    pub options: Vec<String>,
    /// `[user@]host`.
    pub destination: String,
    /// Human label for messages, e.g. `tester@127.0.0.1:2201`.
    pub label: String,
}

/// A future returned by a [`Channels`] provider (boxed so the trait stays object-safe).
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// The SFTP subsystem's byte stream.
pub trait SftpIo: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static> SftpIo for T {}

/// Why [`Channels::open_sftp`] gave no stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// The server has no SFTP subsystem or refused it (switches, routers, firewalls): an expected, calm answer.
    NoSftp(String),
    /// The connection or the channel failed.
    Failed(String),
}

/// What one of the engine's constant helper commands printed (stdout only, capped) and its exit status.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    pub stdout: Vec<u8>,
    pub exit_status: Option<u32>,
}

/// New channels on a connection the caller owns and has already authenticated (the built-in engine's terminal
/// connection). The engine never signs in through this: it only opens channels, so there is no second login and no
/// second host-key prompt. The provider must not keep the connection alive on its own: closing the terminal tab
/// closes the connection, and with it every channel opened here.
pub trait Channels: Send + Sync + 'static {
    /// True once the connection is signed in and the terminal's shell is open.
    fn is_ready(&self) -> bool;
    /// Resolves `Ok` once ready, or `Err(reason)` when it never will be (sign-in failed, tab closed).
    fn ready(&self) -> BoxFuture<'_, Result<(), String>>;
    /// Opens a new `sftp` subsystem channel.
    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>>;
    /// Runs `argv` (no PTY; quoted for a POSIX shell by the provider), writes `stdin` then EOF, and collects at most
    /// `max_stdout` bytes of stdout. Dropping the future closes the channel.
    fn exec(
        &self,
        argv: Vec<String>,
        stdin: Vec<u8>,
        max_stdout: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>>;
    /// Resolves, with a reason, when the connection ends.
    fn closed(&self) -> BoxFuture<'static, String>;
    /// Runs `command` without a PTY and returns its stdin/stdout as one byte stream (SCP mode, SFTP-002). The
    /// command string reaches the remote shell **verbatim**: the engine builds it from constants and one path quoted
    /// for a POSIX shell. Dropping the stream closes the channel. Providers that can't do this keep the default.
    fn open_exec(&self, command: String) -> BoxFuture<'_, Result<Box<dyn SftpIo>, String>> {
        let _ = command;
        Box::pin(std::future::ready(Err(
            "this connection can't open command channels".to_string(),
        )))
    }
    /// [`Channels::open_exec`] with what the command prints on stderr beside the stream (bounded, handed over as the
    /// stream is read): Files as root reads sudo's questions there.
    fn open_exec_with_errors(
        &self,
        command: String,
    ) -> BoxFuture<'_, Result<root::Command, String>> {
        let _ = command;
        Box::pin(std::future::ready(Err(
            "this connection can't open command channels".to_string(),
        )))
    }
    /// The server's SSH identification (`SSH-2.0-OpenSSH_for_Windows_9.5`), when known. SCP mode sends only plain
    /// paths to Windows OpenSSH, whose command shell doesn't follow POSIX quoting.
    fn server_software(&self) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub mtime: Option<u32>,
    pub permissions: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Waiting for the terminal to finish signing in.
    Waiting,
    /// SFTP is up; `home` is the remote start directory.
    Ready { home: String },
    /// What `hostname` prints on the bound host (validated host-name characters only), for matching the terminal's
    /// OSC 7 reports (SFTP-003). Not sent when the server can't run commands.
    RemoteHost { name: String },
    /// The answer to [`Files::probe_terminal_folder`]: where the terminal's foreground program is, read from the
    /// server's `/proc` through the same connection (for shells that send no OSC 7).
    TermFolder(TermFolder),
    /// The answer to [`Files::temp_folder`]: the login's folder for temporary files (absolute, no control characters,
    /// a real folder for SFTP too). `None`: there is none to be found.
    TempFolder(Option<String>),
    /// A listing for request `generation` (stale generations are ignored by the UI: REG-004).
    Listing {
        generation: u64,
        path: String,
        entries: Vec<FileEntry>,
        not_shown: NotShown,
    },
    /// A request failed; the panel stays usable.
    Error { generation: u64, message: String },
    /// The requested path exists but is not a folder (e.g. a symlink to a file); the UI decides what to do with it.
    NotADirectory {
        generation: u64,
        path: String,
        size: u64,
    },
    /// SFTP can't be used on this connection (connection gone, not signed in, channel failed). The terminal is
    /// unaffected.
    Unavailable { reason: String },
    /// Files as root runs ([`Files::start_as_root`]); sent just before [`Event::Ready`]. `keeps`: ACL, extended
    /// attributes and SELinux labels are carried over by a save; else nobody can tell whether they are.
    RootReady { keeps: bool },
    /// Files as root didn't start, or ended by itself: nothing runs on this handle any more.
    RootStopped(root::RootStop),
    /// An FTP/FTPS connection signed in; sent just before [`Event::Ready`].
    FtpSignedIn(Box<FtpSignedIn>),
    /// An FTP/FTPS sign-in failed, or (after [`Event::Unavailable`]) the connection broke for good: nothing runs on
    /// this handle any more. What was not sent, and what the user may do next, follows from the reason.
    FtpStopped(FtpStop),
    /// An S3 access key works; sent just before [`Event::Ready`].
    S3SignedIn(Box<S3SignedIn>),
    /// An S3 sign-in failed, or (after [`Event::Unavailable`]) the server doesn't take the key any more: nothing runs
    /// on this handle any more.
    S3Stopped(S3Stop),
    /// The server has no SFTP subsystem or refused it (network devices). Not an error: the UI stays quiet unless the
    /// user opened Files on this tab. The terminal is unaffected. Followed by [`Event::ScpMode`] on SSH connections.
    NoSftp { reason: String },
    /// SCP mode (SFTP-002): after [`Event::NoSftp`], the engine serves single-file transfers over SCP on separate
    /// exec channels. There is no browsing: [`Files::download`] takes a typed remote file path and [`Files::upload`]
    /// a typed remote folder. An upload onto a free name is written in place (no temporary file on the device); one
    /// that would replace a file asks first ([`Event::NeedsDirectWrite`], then [`Files::upload_direct`]). The
    /// terminal is unaffected by anything that happens here.
    ScpMode { reason: String },
    /// The transfer left the queue: its place can't be changed any more ([`Files::move_waiting`]).
    TransferStarted { id: u64 },
    /// What waits in the queue, in the order in which it will be copied: the answer to every [`Files::move_waiting`], also to
    /// one that was refused. One that was asked for and isn't in it comes behind.
    TransferOrder { ids: Vec<u64> },
    TransferProgress {
        id: u64,
        name: String,
        done: u64,
        total: u64,
    },
    /// Only sent after verification passed and the temporary file was moved into place (XFER-002).
    TransferDone {
        id: u64,
        name: String,
        local_or_remote: String,
        bytes: u64,
        verified: Verified,
        commit: Commit,
        /// For a move ([`Mode::Move`]): whether the source was removed after the verified commit.
        source: SourceAfter,
        /// A download that didn't simply run from start to end.
        continued: Option<Continued>,
        /// The source grew while it was read: what arrived is its first part.
        changed: bool,
    },
    /// Nothing moved for too long, or the server didn't answer: transfer `id` (a folder: one of its files) starts
    /// again from zero in `wait`, at most `of` times.
    TransferRetry {
        id: u64,
        name: String,
        message: String,
        attempt: u32,
        of: u32,
        wait: Duration,
    },
    TransferFailed {
        id: u64,
        name: String,
        message: String,
    },
    /// The server never answered the last step of an upload: the file may or may not be there now (`target`). Neither
    /// done nor failed, and never tried again by itself; the user has to look.
    TransferUnknown {
        id: u64,
        name: String,
        target: String,
        message: String,
    },
    /// An upload replaced an object that had more than the new one has now (`what`: "tags"): sent just before its
    /// [`Event::TransferDone`]. `id` is the transfer, or the folder transfer it is part of.
    SettingsLost {
        id: u64,
        target: String,
        what: Vec<&'static str>,
    },
    /// Parts of an upload that never became a file are stored on the server, invisible in listings and paid for:
    /// told when it happens ([`UploadState::Kept`]) and again when it changes.
    UnfinishedUpload {
        upload: UnfinishedUpload,
        state: UploadState,
    },
    /// An S3 bucket is in another region than the one in use so far ([`S3SignedIn::region`]): what the connection's
    /// identity shows while the bucket is open.
    S3Region { bucket: String, region: String },
    /// Cancelled by the user; any partial file was removed.
    TransferCancelled { id: u64, name: String },
    /// The upload can't go through a temporary file on this server (FTP without `RNFR`/`RNTO`, R1 B6), so it
    /// stopped before anything was written. Writing straight onto `target` is possible with
    /// [`Files::upload_direct`], but an interrupted in-place write destroys the old file: the UI must ask (a card
    /// naming host and path, no default button, never remembered for PROD). Never done automatically.
    NeedsDirectWrite {
        id: u64,
        name: String,
        /// The remote path an in-place write would replace or create.
        target: String,
        reason: String,
    },
    /// The target already exists and the policy is Ask: the transfer waits (browsing goes on) until
    /// [`Files::resolve`] or [`Files::cancel`]. Nothing has been written yet (XFER-102).
    Conflict {
        id: u64,
        name: String,
        /// Upload (the existing file is on the server) or download (it is local).
        upload: bool,
        /// The full path that would be replaced (remote POSIX path or local path).
        target: String,
        local_size: u64,
        local_mtime: Option<u32>,
        remote_size: u64,
        remote_mtime: Option<u32>,
        /// The folder transfer (its id) this file belongs to, when it is part of one.
        folder: Option<u64>,
        /// An upload of one file to a server that can't replace it in one step: the old one is renamed first, then the
        /// new one takes its place, and between the two there is no file at `target`.
        two_steps: bool,
    },
    /// The last connection of this tab ended while the file at `target` was replaced in two steps, and there is none
    /// now. What of the two is there still: the old one and the upload, both under names of our own. Nothing was moved
    /// or removed.
    ReplaceCut {
        target: String,
        old: Option<String>,
        new: Option<String>,
    },
    /// A folder transfer made progress: one more file of it finished (verified, skipped or failed).
    FolderProgress {
        id: u64,
        name: String,
        files_done: u64,
        files_seen: u64,
        bytes_done: u64,
    },
    /// A folder transfer ended (all files verified, or with the failures it lists). Files that finished are complete
    /// and verified; nothing is left half-written.
    FolderDone {
        id: u64,
        name: String,
        upload: bool,
        /// Where the folder landed (local path or remote path).
        at: String,
        summary: FolderSummary,
    },
    /// The target existed and the policy (or the user) chose not to replace it; nothing was written.
    TransferSkipped {
        id: u64,
        name: String,
        reason: String,
    },
    /// A file operation (new folder, …) failed. The current listing stays valid; a fresh one follows.
    OperationFailed { message: String },
    /// Answer to [`Files::count`]: entries a delete would remove (the selected ones and everything below them),
    /// stopped at [`MAX_DELETE_ENTRIES`] (`truncated`).
    Counted {
        generation: u64,
        items: u64,
        truncated: bool,
    },
    /// Answer to [`Files::insides`].
    Insides {
        generation: u64,
        found: Result<Vec<Vec<Inside>>, NoInsides>,
    },
    /// Answer to [`Files::preview`].
    Preview {
        generation: u64,
        result: Result<Preview, String>,
    },
    /// [`Files::download_edit`] finished: `local` is the private copy (0600 on Unix), `baseline` what the server's file
    /// was (canonical path, size, time, owner, mode, SHA-256 of the bytes copied). Keep the baseline for
    /// [`Files::upload_edit`].
    EditDownloaded {
        id: u64,
        name: String,
        local: String,
        baseline: EditBaseline,
        verified: Verified,
    },
    /// [`Files::upload_edit`] replaced (or created again) the server's file with the local copy. `baseline` is the new
    /// one, from our own temporary file before the rename and the SHA-256 we sent (R1 M3): pass it to the next save.
    EditUploaded {
        id: u64,
        name: String,
        baseline: EditBaseline,
        verified: Verified,
        commit: Commit,
    },
    /// A save from memory reaches the file itself now. If it doesn't end with [`Event::EditUploaded`] after this, nobody knows
    /// what is there: [`Files::look_edit`].
    EditBegins { id: u64, step: EditStep },
    /// [`Files::look_edit`] or [`Files::put_back`] finished.
    EditLooked { id: u64, found: EditFound },
    /// [`Files::read_edit`] finished.
    EditRead { id: u64, read: EditRead },
    /// An edit upload stopped before replacing anything and waits for [`Files::answer_edit`] (or [`Files::cancel`]); a
    /// save from memory for [`Files::answer_save`] (or [`Files::cancel_save`]).
    /// Never answered by a conflict policy or an "apply to all" answer. `path` is the server path the save is for;
    /// `detail` a sentence naming what was found. [`EditQuestionKind::Retargeted`] accepts only "keep".
    EditQuestion {
        id: u64,
        name: String,
        kind: EditQuestionKind,
        path: String,
        detail: String,
    },
}

/// A file operation in one folder (SFTP-004). Names are single names in that folder, never paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// Refused when `to` already exists: a rename never replaces anything.
    Rename { from: String, to: String },
    /// Files and symlinks are removed (a link, never its target). Folders only with `recursive`, which removes
    /// at most [`MAX_DELETE_ENTRIES`] entries and refuses (deleting nothing more) beyond that.
    ///
    /// Each item carries the kind the user saw when confirming. Before anything is removed, every item is checked
    /// again: one that is gone, or is now a folder where a file was shown (or the other way round), stops the whole
    /// delete with nothing removed. Only items shown as folders are ever descended into.
    Delete {
        items: Vec<DeleteItem>,
        recursive: bool,
    },
    /// Permission bits (`mode & 0o7777`).
    Chmod { name: String, mode: u32 },
}

/// One entry of an [`Op::Delete`], as the confirmation showed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteItem {
    pub name: String,
    /// Shown as a folder (a real folder, not a link to one).
    pub is_dir: bool,
}

impl DeleteItem {
    pub fn new(name: impl Into<String>, is_dir: bool) -> DeleteItem {
        DeleteItem {
            name: name.into(),
            is_dir,
        }
    }
}

/// What a downloaded folder does when `local_dir` already holds a folder of its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExistingFolder {
    /// Copy into it: files that exist there are conflicts (asked per the policy), new files are added.
    #[default]
    Merge,
    /// Never write into it: the folder is copied beside it as `name (1)`, `name (2)` … (created atomically, so a
    /// folder that appears meanwhile is never merged into either). The Files dock uses this, because its target is
    /// any folder the user chose (a server-chosen tree must not add files to `.ssh` or a repository unasked).
    KeepBoth,
}

/// Most entries one recursive delete removes; bigger trees are refused with a message.
pub const MAX_DELETE_ENTRIES: u64 = 10_000;
/// Deepest folder level a recursive delete or count descends to.
const MAX_DELETE_DEPTH: usize = 64;

/// What to do when a transfer's target already exists (XFER-102). The default is [`ConflictPolicy::Ask`]: nothing is
/// ever overwritten silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConflictPolicy {
    #[default]
    Ask,
    Overwrite,
    Skip,
    /// Keep both: the new file gets the first free `name (1).ext`.
    Rename,
    /// Replace only when the source is strictly newer (mtime); otherwise skip. Unknown dates skip.
    NewerOnly,
}

/// An answer to [`Event::Conflict`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictChoice {
    Overwrite,
    Skip,
    Rename,
    NewerOnly,
}

impl From<ConflictChoice> for ConflictPolicy {
    fn from(c: ConflictChoice) -> ConflictPolicy {
        match c {
            ConflictChoice::Overwrite => ConflictPolicy::Overwrite,
            ConflictChoice::Skip => ConflictPolicy::Skip,
            ConflictChoice::Rename => ConflictPolicy::Rename,
            ConflictChoice::NewerOnly => ConflictPolicy::NewerOnly,
        }
    }
}

impl ConflictPolicy {
    fn to_u8(self) -> u8 {
        self as u8
    }

    fn from_u8(v: u8) -> ConflictPolicy {
        match v {
            1 => ConflictPolicy::Overwrite,
            2 => ConflictPolicy::Skip,
            3 => ConflictPolicy::Rename,
            4 => ConflictPolicy::NewerOnly,
            _ => ConflictPolicy::Ask,
        }
    }
}

/// What was checked before a transfer was reported as done (XFER-002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verified {
    /// The SHA-256 of the local file equals the server's (`sha256sum` / `shasum -a 256` through the same connection).
    Sha256(String),
    /// Size matched, and the modification time too where the server reports one ("size verified"). No checksum was
    /// computed; `checksum_unavailable` says why when one was asked for (pure-SFTP server, no exec, …).
    Size {
        checksum_unavailable: Option<String>,
    },
    /// An upload to a back end without file handles (FTP): size (and the SHA-256, where the server has `HASH` or
    /// `XSHA256`) were checked **by name**, so someone else with write access to the folder could have swapped the
    /// temporary file between the checks (R1 Q1).
    ByName {
        sha256: Option<String>,
        checksum_unavailable: Option<String>,
    },
    /// Written, but nothing was checked (SCP upload whose read-back failed or wasn't asked for): the device only
    /// acknowledged the bytes. `reason` says why. Never shown as a verification.
    NotVerified { reason: String },
}

impl Verified {
    /// Short label for the transfer strip.
    pub fn label(&self) -> &'static str {
        match self {
            Verified::Sha256(_) => "SHA-256 verified",
            Verified::Size { .. } => "size verified",
            Verified::ByName {
                sha256: Some(_), ..
            } => "SHA-256 verified (checked by name)",
            Verified::ByName { sha256: None, .. } => "size verified (checked by name)",
            Verified::NotVerified { .. } => "written, not verified",
        }
    }

    /// The same result, checked by name rather than through a handle.
    fn by_name(self) -> Verified {
        match self {
            Verified::Sha256(h) => Verified::ByName {
                sha256: Some(h),
                checksum_unavailable: None,
            },
            Verified::Size {
                checksum_unavailable,
            } => Verified::ByName {
                sha256: None,
                checksum_unavailable,
            },
            v @ (Verified::ByName { .. } | Verified::NotVerified { .. }) => v,
        }
    }
}

/// How the finished temporary file was moved into place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Commit {
    /// Remote, onto a free name: `hardlink@openssh.com` then removal of the temporary name. A link can't replace
    /// anything on any server, so this never clobbers a file that appeared meanwhile.
    Link,
    /// Remote, onto a free name, on a server without the hardlink extension (or a file system without links): the
    /// name was checked free immediately before a plain SFTP rename. OpenSSH refuses to rename onto an existing
    /// file; other servers may not, so a file created in the instant between the check and the rename could be
    /// replaced. Not guaranteed no-clobber on such servers.
    Rename,
    /// Remote, replacing a file: `posix-rename@openssh.com`, atomic.
    PosixRename,
    /// Remote, replacing a file on a server without posix-rename: the old file is renamed aside (unique name), the new
    /// one is renamed in, then the old one is deleted. Not atomic (a reader may briefly see no file); if the second
    /// step fails the old file is put back, and if that fails too the transfer fails and says where both files are.
    ReplaceFallback,
    /// Local: atomic rename over the old file, or a hard link onto a free name (never clobbers; on file systems without
    /// hard links a checked rename, with the same small window as [`Commit::Rename`]).
    Local,
    /// Remote, replacing a file on a server that renames over an existing file when asked (FTP `RNTO`): one step,
    /// but whether it is atomic depends on the server ("replaced by rename; atomic only if the server's rename is").
    RenameOver,
    /// Remote, written straight onto the final name because the user chose it for a server that can't take a
    /// temporary file (R1 B6): "written in place, not atomic". An interrupted write would have destroyed the old file.
    Direct,
    /// Remote, on a server where a file appears complete or not at all (S3): in one step, and the server made sure
    /// that the name was free, or that exactly the approved version was replaced.
    Object,
    /// The same step, but the server doesn't promise the condition: the target was only checked just before, so
    /// something written in that instant could be replaced.
    ObjectChecked,
}

/// An upload that was begun on the server and neither finished nor removed (S3). Nothing secret.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UnfinishedUpload {
    /// Where the file would have appeared.
    pub path: String,
    pub upload_id: String,
}

/// What is known of an [`UnfinishedUpload`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadState {
    /// Its parts are stored. The engine looks again once the server must be through with it, and when the connection
    /// is closed, and then removes them; [`Files::remove_unfinished`] does it now.
    Kept,
    /// The parts were removed.
    Removed,
    /// The server doesn't have it any more: it became the file, or was removed by somebody else.
    Gone,
    /// It couldn't be asked about or removed, and may still be there: why.
    Failed(String),
}

/// Copy, or move (copy, verify, then remove the source).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Copy,
    /// The source of each file is removed only after that file's verified commit, and only if it is still the file
    /// that was copied (same size and time, a regular file). A folder is removed only once it is empty.
    Move,
}

/// What happened to the source after a transfer.
/// A download that found a part of the file from an interrupted try ([`Kept`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Continued {
    /// It went on after this many bytes; the whole file was then checked by SHA-256.
    From(u64),
    /// The part couldn't be used (the server can't checksum, or the contents differ): it ran from zero.
    StartedOver,
    /// The server's file has another size or time than the part's: it ran from zero.
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SourceAfter {
    /// A copy: the source is untouched.
    #[default]
    Kept,
    /// A move: the source was removed after the verified commit.
    Removed,
    /// A move, but the source was left in place (it changed, is a link, or couldn't be removed): why.
    KeptBecause(String),
}

/// The result of a folder transfer (M1 of FTP_COMMANDER_R1).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FolderSummary {
    /// Files copied and verified.
    pub files: u64,
    /// Folders created or merged into (including the top folder).
    pub folders: u64,
    pub bytes: u64,
    /// Files whose target existed and was kept (policy or answer).
    pub skipped: u64,
    pub failed: u64,
    /// Files that may or may not have arrived ([`Event::TransferUnknown`]).
    pub unknown: u64,
    /// Symbolic links found and not followed (never copied: links are not followed in folder copies).
    pub links_skipped: u64,
    /// Sockets, devices, pipes: never copied.
    pub special_skipped: u64,
    /// Names that can't be represented on the other side (not UTF-8, unsafe on this OS).
    pub names_skipped: u64,
    /// The server may leave names that start with a dot out of its listings: such files, if any, were not copied.
    pub dots_unlisted: bool,
    pub cancelled: bool,
    /// The walk stopped at a limit (entries or depth), or because the connection ended: why.
    pub stopped: Option<String>,
    /// The first failures, at most [`MAX_FOLDER_ERRORS`].
    pub errors: Vec<String>,
    /// Files that arrived and whose source is another one by now: it grew while it was read (the copy has its first
    /// part), or, for big ones, it changed after its own copy was done and before the folder was.
    pub changed: u64,
    /// The first of them, at most [`MAX_CHANGED_FILES`].
    pub changed_files: Vec<ChangedFile>,
    /// A move: sources removed (files and folders) and items left in place.
    pub moved: Option<(u64, u64)>,
}

/// What to ask for to copy a file of [`FolderSummary::changed_files`] again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub name: String,
    /// The file (upload), or the folder it went into (download).
    pub local: PathBuf,
    /// The file (download), or the folder it went into (upload).
    pub remote: String,
    pub size: u64,
}

/// Failures listed in a [`FolderSummary`] (more are counted, not listed).
pub const MAX_FOLDER_ERRORS: usize = 20;
/// Files listed in [`FolderSummary::changed_files`] (more are counted, not listed).
pub const MAX_CHANGED_FILES: usize = 200;
/// Entries one folder transfer walks at most (files, folders, links); the walk stops there and says so.
pub const MAX_FOLDER_ENTRIES: u64 = 100_000;
/// Deepest folder level a folder transfer descends to.
pub const MAX_FOLDER_DEPTH: usize = 64;

impl FolderSummary {
    /// True when every file arrived (nothing failed, skipped, left out or stopped).
    pub fn complete(&self) -> bool {
        self.failed == 0
            && self.unknown == 0
            && self.skipped == 0
            && self.links_skipped == 0
            && self.special_skipped == 0
            && self.names_skipped == 0
            && !self.cancelled
            && self.stopped.is_none()
    }

    /// One line for the transfer strip, e.g. "12 files, 3 folders, 4.1 MB · 2 links not followed".
    pub fn describe(&self) -> String {
        let plural =
            |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let mut parts = vec![format!(
            "{}, {}",
            plural(self.files, "file", "files"),
            plural(self.folders, "folder", "folders")
        )];
        if let Some((removed, left)) = self.moved {
            parts = vec![if left == 0 {
                format!("moved {}", plural(removed, "item", "items"))
            } else {
                format!(
                    "moved {removed} of {}, {left} left in place",
                    removed + left
                )
            }];
        }
        if self.cancelled {
            parts.push("cancelled".into());
        }
        if self.failed > 0 {
            parts.push(format!("{} failed", self.failed));
        }
        if self.unknown > 0 {
            parts.push(format!("{} with an unknown outcome", self.unknown));
        }
        if self.skipped > 0 {
            parts.push(format!("{} skipped (already there)", self.skipped));
        }
        if self.links_skipped > 0 {
            parts.push(plural(
                self.links_skipped,
                "link not followed",
                "links not followed",
            ));
        }
        if self.special_skipped > 0 {
            parts.push(format!("{} special files skipped", self.special_skipped));
        }
        if self.names_skipped > 0 {
            parts.push(format!("{} names not representable", self.names_skipped));
        }
        if self.dots_unlisted {
            parts.push("names starting with a dot, if any, not listed by the server".into());
        }
        if let Some(why) = &self.stopped {
            parts.push(format!("stopped: {why}"));
        }
        parts.join(" · ")
    }
}

#[derive(Debug)]
enum Request {
    List {
        path: String,
        generation: u64,
    },
    MakeDir {
        dir: String,
        name: String,
        generation: u64,
    },
    /// Rename, delete, chmod (SFTP-004): one operation in `dir`, then a fresh listing of `dir`.
    Op {
        dir: String,
        op: Op,
        generation: u64,
    },
    /// Every operation asked for before [`Files::cancel_operation`] of this generation is over.
    Ended(u64),
    /// [`Files::remove_unfinished`].
    RemoveUnfinished(UnfinishedUpload),
    /// Count what deleting `names` would remove (for the confirmation).
    Count {
        dir: String,
        names: Vec<String>,
        generation: u64,
    },
    /// What is inside folders ([`Files::insides`]).
    Insides {
        dir: String,
        names: Vec<String>,
        generation: u64,
    },
    /// Read the start of a file to look at it, or stop doing so.
    Preview(preview::Ask),
    /// A file edited in memory.
    Edit(edit::Ask),
    /// Another connection reads from this server ([`Files::lender`]).
    Lend(relay::Ask),
    Transfer(TransferRequest),
    /// The user answered a parked conflict, or cancelled a transfer (forwarded to the transfer loop).
    Answer(Answer),
    /// Where is the terminal's foreground program? (answered with [`Event::TermFolder`]).
    TermFolder,
    /// Which folder does the login use for temporary files? (answered with [`Event::TempFolder`]).
    TempFolder,
    #[cfg(test)]
    KillTransport,
}

/// Where the terminal on this connection is, as the server's `/proc` tells it ([`Files::probe_terminal_folder`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermFolder {
    /// The folder of the terminal's foreground program on the bound host (absolute, no control characters).
    Here(String),
    /// The foreground program is a client for another machine or container (`ssh`, `telnet`, `docker` …): its name.
    Elsewhere(String),
    /// Can't tell: not Linux, no `/proc`, a shell that can't run commands, another user's process (`sudo -i`), or
    /// more than one terminal on this connection.
    Unknown,
}

/// Where a waiting transfer goes ([`Files::move_waiting`]). Never "one up": whoever asks may not have heard yet that another
/// one started or was cancelled, and would mean another place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    /// Before all others that wait.
    First,
    /// Before this one. If that doesn't wait any more, nothing moves.
    Before(u64),
    /// Behind all others that wait.
    Last,
}

/// Moves `id` within `waiting`. Both transfers it is about have to be there, else nothing moves.
pub fn move_in_queue<T>(waiting: &mut VecDeque<T>, id_of: impl Fn(&T) -> u64, id: u64, to: Turn) {
    let at = |id| waiting.iter().position(|t| id_of(t) == id);
    let place = match to {
        Turn::First => Some(0),
        Turn::Before(other) => at(other),
        Turn::Last => Some(waiting.len()),
    };
    if let (Some(from), Some(place)) = (at(id), place)
        && let Some(t) = waiting.remove(from)
    {
        waiting.insert(place - usize::from(from < place), t);
    }
}

/// Puts the rows of a list into the order of [`Event::TransferOrder`]. `waits` gives the id of a row that waits: the others keep
/// their places. One that waits and isn't in `ids` comes behind; the engine hadn't got it yet.
pub fn in_queue_order<T>(rows: &mut [T], waits: impl Fn(&T) -> Option<u64>, ids: &[u64]) {
    let place: HashMap<u64, usize> = ids.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let slots: Vec<usize> = (0..rows.len())
        .filter(|i| waits(&rows[*i]).is_some())
        .collect();
    let mut order: Vec<u64> = slots.iter().filter_map(|i| waits(&rows[*i])).collect();
    order.sort_by_key(|id| place.get(id).copied().unwrap_or(usize::MAX));
    for (slot, id) in slots.into_iter().zip(order) {
        // Everything before the slot is in its place already.
        if let Some(now) = (slot..rows.len()).find(|i| waits(&rows[*i]) == Some(id)) {
            rows.swap(slot, now);
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Answer {
    Resolve {
        id: u64,
        choice: ConflictChoice,
        apply_all: bool,
    },
    Cancel(u64),
    /// The waiting transfer goes to another place in the queue.
    Move(u64, Turn),
    /// The user answered an [`Event::EditQuestion`].
    Edit {
        id: u64,
        answer: EditAnswer,
    },
}

/// The user's answer and the state of the existing file the question showed: the answer only applies while the file is
/// still exactly that one (M1).
type Given = (ConflictChoice, Seen);

#[derive(Debug, Clone)]
enum TransferRequest {
    Download {
        id: u64,
        remote: String,
        local_dir: PathBuf,
        /// The user's answer to this transfer's conflict question, once given (re-run after parking).
        answer: Option<Given>,
        mode: Mode,
        /// The folder transfer this file belongs to (its files never follow links, see [`tree`]).
        folder: Option<u64>,
        /// A top-level folder whose local target already exists: merged into, or copied beside it.
        existing: ExistingFolder,
    },
    Upload {
        id: u64,
        local: PathBuf,
        remote_dir: String,
        answer: Option<Given>,
        mode: Mode,
        folder: Option<u64>,
        /// Write straight onto the final name (R1 B6), only when the user chose it after [`Event::NeedsDirectWrite`].
        direct: bool,
        /// [`Files::upload_new`]: a taken name gives a free one, whatever the conflict policy says.
        fresh: Option<Fresh>,
    },
    /// [`Files::copy_from`]: `path` of the server behind `from`, written here like an upload.
    Relay {
        id: u64,
        from: relay::Lender,
        path: String,
        remote_dir: String,
        answer: Option<Given>,
        folder: Option<u64>,
    },
    /// [`Files::download_edit`]: one regular file to exactly `local_file`.
    EditDownload {
        id: u64,
        remote: String,
        local_file: PathBuf,
    },
    /// [`Files::upload_edit`]: `local` onto `baseline.path`, checked against the baseline; `approvals` are the user's
    /// answers to its questions so far.
    EditUpload {
        id: u64,
        local: PathBuf,
        baseline: Box<EditBaseline>,
        approvals: EditApprovals,
    },
}

/// How [`Files::upload_new`] uploads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fresh {
    /// Permission bits of the new file; `None`: the local file's, as every upload.
    pub mode: Option<u32>,
    /// The target folder is a private one of this program: made if it is missing (0700), refused if anybody else can
    /// get into it.
    pub private_folder: bool,
}

/// Equal for names that any usual disk could take for one.
fn folded(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    // Lower case first: "ẞ" is an upper case of its own, "ß" becomes "SS".
    let name: String = name.nfd().collect();
    name.to_lowercase().to_uppercase().to_lowercase()
}

impl TransferRequest {
    fn id(&self) -> u64 {
        match self {
            TransferRequest::Download { id, .. }
            | TransferRequest::Upload { id, .. }
            | TransferRequest::Relay { id, .. }
            | TransferRequest::EditDownload { id, .. }
            | TransferRequest::EditUpload { id, .. } => *id,
        }
    }

    fn folder(&self) -> Option<u64> {
        match self {
            TransferRequest::Download { folder, .. }
            | TransferRequest::Upload { folder, .. }
            | TransferRequest::Relay { folder, .. } => *folder,
            TransferRequest::EditDownload { .. } | TransferRequest::EditUpload { .. } => None,
        }
    }

    fn mode(&self) -> Mode {
        match self {
            TransferRequest::Download { mode, .. } | TransferRequest::Upload { mode, .. } => *mode,
            TransferRequest::Relay { .. }
            | TransferRequest::EditDownload { .. }
            | TransferRequest::EditUpload { .. } => Mode::Copy,
        }
    }

    fn name(&self) -> String {
        match self {
            TransferRequest::Download { remote, .. }
            | TransferRequest::EditDownload { remote, .. } => basename(remote),
            TransferRequest::Relay { path, .. } => basename(path),
            TransferRequest::Upload { local, .. } => local
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            // The server's name, never the local copy's (R1 B2).
            TransferRequest::EditUpload { baseline, .. } => basename(&baseline.path),
        }
    }

    fn set_id(&mut self, new: u64) {
        match self {
            TransferRequest::Download { id, .. }
            | TransferRequest::Upload { id, .. }
            | TransferRequest::Relay { id, .. }
            | TransferRequest::EditDownload { id, .. }
            | TransferRequest::EditUpload { id, .. } => *id = new,
        }
    }

    /// Sets the answer to a conflict question. Edit transfers take no conflict answers (R1 M1).
    fn set_answer(&mut self, choice: Option<Given>) {
        match self {
            TransferRequest::Download { answer, .. }
            | TransferRequest::Upload { answer, .. }
            | TransferRequest::Relay { answer, .. } => *answer = choice,
            TransferRequest::EditDownload { .. } | TransferRequest::EditUpload { .. } => {}
        }
    }

    /// Runs with nothing beside it: an edit (its baseline must not move) and a write straight onto the final name.
    fn alone(&self) -> bool {
        self.is_edit() || matches!(self, TransferRequest::Upload { direct: true, .. })
    }

    /// The file on this computer and the one on the server, as compared by [`TransferRequest::shares_file`].
    fn ends(&self) -> (String, String) {
        let (local, remote) = match self {
            TransferRequest::Download {
                remote, local_dir, ..
            } => {
                let name = self.name();
                let local = local_dir.join(local_name(&name).unwrap_or(name));
                (local, remote.clone())
            }
            TransferRequest::Upload {
                local, remote_dir, ..
            } => (
                local.clone(),
                format!("{}/{}", remote_dir.trim_end_matches('/'), self.name()),
            ),
            // Read from another server: never a file of this computer.
            TransferRequest::Relay {
                path, remote_dir, ..
            } => (
                PathBuf::from(format!("\0{path}")),
                format!("{}/{}", remote_dir.trim_end_matches('/'), self.name()),
            ),
            TransferRequest::EditDownload {
                remote, local_file, ..
            } => (local_file.clone(), remote.clone()),
            TransferRequest::EditUpload {
                local, baseline, ..
            } => (local.clone(), baseline.path.clone()),
        };
        // Either side may take names for one that differ in case or in how letters with accents are written; waiting
        // for such a file costs nothing.
        (folded(&local.to_string_lossy()), folded(&remote))
    }

    /// Reads or writes a file that `other` reads or writes: they run one after the other, in the order asked for.
    fn shares_file(&self, other: &TransferRequest) -> bool {
        let (a, b) = (self.ends(), other.ends());
        a.0 == b.0 || a.1 == b.1
    }

    fn is_edit(&self) -> bool {
        matches!(
            self,
            TransferRequest::EditDownload { .. } | TransferRequest::EditUpload { .. }
        )
    }
}

/// One queued or running transfer.
#[derive(Debug, Clone, Copy)]
struct Entry {
    cancelled: bool,
    batch: u64,
    /// The folder transfer this file belongs to: cancelling the folder stops it too.
    parent: Option<u64>,
    /// The copy waited in the middle while transfers were paused ([`Files::set_paused`]).
    waited: bool,
    /// What an interrupted try had received was of no use: the server's file has changed since.
    changed: bool,
}

/// Transfers started together ("apply to all in this batch").
#[derive(Debug, Default)]
struct Batch {
    remaining: usize,
    choice: Option<ConflictChoice>,
    /// Files this batch saved on this computer, with a hash of the remote path each came from: two names that the
    /// disk takes for one must not replace each other, whatever was answered about existing files.
    saved: HashMap<LocalFile, u64>,
}

/// Which file a local path is, however it is spelled.
#[cfg(unix)]
type LocalFile = FileId;
/// Elsewhere the path as the disk itself spells it.
#[cfg(not(unix))]
type LocalFile = PathBuf;

async fn local_file(path: &Path) -> Option<LocalFile> {
    #[cfg(unix)]
    return tokio::fs::symlink_metadata(path)
        .await
        .ok()
        .map(|m| file_id(&m));
    #[cfg(not(unix))]
    tokio::fs::canonicalize(path).await.ok()
}

fn hash_of(remote: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    remote.hash(&mut h);
    h.finish()
}

/// Shared between the UI handle and the worker: transfers that are queued, parked or running, whether the user
/// cancelled them, and their batches. Entries are removed when a transfer ends, so all of it is bounded by the
/// transfer queue.
struct Control {
    transfers: Mutex<HashMap<u64, Entry>>,
    batches: Mutex<HashMap<u64, Batch>>,
    closed: AtomicBool,
    /// Transfers are held ([`Files::set_paused`]); nothing is paused once the connection is `gone`.
    paused: AtomicBool,
    gone: AtomicBool,
    /// An FTP connection to a PROD host ([`Files::set_ftp_prod`]).
    ftp_prod: Arc<AtomicBool>,
    /// Wakes whoever waits for the end of a pause: resumed, a transfer cancelled, the handle dropped, the connection
    /// gone. No timer runs while transfers are paused.
    wake: tokio::sync::Notify,
    /// Tests: pauses by itself once a copy has moved this many bytes (0: never).
    #[cfg(test)]
    pause_at: AtomicU64,
    /// Tests: this many copies stop moving after their first chunk.
    #[cfg(test)]
    stalls: AtomicU64,
    /// Tests: the most copies that moved data at once.
    #[cfg(test)]
    most: AtomicU64,
    #[cfg(test)]
    now: AtomicU64,
    /// Verify transfers with SHA-256 on both sides (off: size + mtime only). On by default; servers that can't run
    /// the checksum command fall back to "size verified" with the reason.
    checksum: AtomicBool,
    /// Downloaded files keep the server's modification time (off: the time of the download). On by default.
    keep_dates: AtomicBool,
    /// Many small files of a folder may go as one stream ([`batch`]).
    tar: AtomicBool,
    /// [`ConflictPolicy`] as `u8`.
    policy: std::sync::atomic::AtomicU8,
    /// [`STALL_TIMEOUT`] in milliseconds (tests shorten it).
    stall_ms: AtomicU64,
    /// The first wait before a stalled transfer is tried again, in milliseconds; three times longer each time.
    retry_ms: AtomicU64,
    /// Held shared by a copy that moves into place under the name asked for, alone by one that took a free name: the
    /// name it found free stays free until it is there (QUEUE2_FTPLAB_R1 B4).
    committing: tokio::sync::RwLock<()>,
    /// Copies whose question was sent in this run: only they take an answer before they wait for it (B5).
    asked: Mutex<std::collections::HashSet<u64>>,
    /// Where parts of interrupted downloads are kept ([`Files::set_kept`]).
    kept: Mutex<Option<Arc<Kept>>>,
    /// The speed limit, shared with other connections ([`Files::set_limiter`]).
    limiter: Mutex<Option<Arc<Limiter>>>,
    /// Transfers in the queue that haven't started: at most [`MAX_QUEUED_TRANSFERS`].
    waiting: std::sync::atomic::AtomicUsize,
    /// Operations to stop ([`Files::cancel_operation`]), by their generation; forgotten when they end.
    stop_ops: Mutex<std::collections::HashSet<u64>>,
    /// Files of folder transfers being copied now, as (folder, file): the first of a folder reports the progress.
    copying: Mutex<std::collections::BTreeSet<(u64, u64)>>,
    /// Tests: how a batch made its files durable.
    #[cfg(test)]
    flushes: batch::FlushLog,
    /// Tests: moves of batches so far.
    #[cfg(test)]
    placed: AtomicU64,
    /// Tests: runs before a folder is made on the server.
    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    before_mkdir: std::sync::OnceLock<Box<dyn Fn(&str) + Send + Sync>>,
    /// Tests: runs after each piece of a file (its name, the bytes so far).
    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    after_piece: std::sync::OnceLock<Box<dyn Fn(&str, u64) + Send + Sync>>,
}

struct Placing<'a>(
    #[allow(dead_code)] Option<tokio::sync::RwLockReadGuard<'a, ()>>,
    #[allow(dead_code)] Option<tokio::sync::RwLockWriteGuard<'a, ()>>,
);

impl Default for Control {
    fn default() -> Control {
        Control {
            transfers: Mutex::default(),
            batches: Mutex::default(),
            closed: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            gone: AtomicBool::new(false),
            ftp_prod: Arc::default(),
            wake: tokio::sync::Notify::new(),
            #[cfg(test)]
            pause_at: AtomicU64::new(0),
            #[cfg(test)]
            stalls: AtomicU64::new(0),
            #[cfg(test)]
            most: AtomicU64::new(0),
            #[cfg(test)]
            now: AtomicU64::new(0),
            checksum: AtomicBool::new(true),
            keep_dates: AtomicBool::new(true),
            tar: AtomicBool::new(true),
            policy: std::sync::atomic::AtomicU8::new(ConflictPolicy::Ask.to_u8()),
            stall_ms: AtomicU64::new(STALL_TIMEOUT.as_millis() as u64),
            retry_ms: AtomicU64::new(5000),
            committing: tokio::sync::RwLock::new(()),
            asked: Mutex::default(),
            kept: Mutex::default(),
            limiter: Mutex::default(),
            waiting: std::sync::atomic::AtomicUsize::new(0),
            stop_ops: Mutex::default(),
            copying: Mutex::default(),
            #[cfg(test)]
            flushes: batch::FlushLog::default(),
            #[cfg(test)]
            placed: AtomicU64::new(0),
            #[cfg(test)]
            before_mkdir: std::sync::OnceLock::new(),
            #[cfg(test)]
            after_piece: std::sync::OnceLock::new(),
        }
    }
}

impl Control {
    /// The batch of `id` already saved another remote file as the one `path` names.
    async fn saved_by_another(&self, id: u64, path: &Path, remote: &str) -> bool {
        let (Some(file), Some(batch)) = (local_file(path).await, self.batch_of(id)) else {
            return false;
        };
        self.batches.lock().is_ok_and(|b| {
            let saved = b.get(&batch).and_then(|b| b.saved.get(&file));
            saved.is_some_and(|by| *by != hash_of(remote))
        })
    }

    async fn note_saved(&self, id: u64, path: &Path, remote: &str) {
        if let (Some(file), Some(batch)) = (local_file(path).await, self.batch_of(id))
            && let Ok(mut b) = self.batches.lock()
            && let Some(b) = b.get_mut(&batch)
        {
            b.saved.insert(file, hash_of(remote));
        }
    }

    /// Resolves once operation `generation` is to stop.
    async fn op_stopped(&self, generation: u64) {
        loop {
            let wake = self.wake.notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            if (self.stop_ops.lock()).is_ok_and(|s| s.contains(&generation)) {
                return;
            }
            wake.await;
        }
    }

    /// Unique in this process, not only on this connection: what an old connection still says about a transfer is
    /// never taken for one of the next.
    fn fresh_id(&self) -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    fn register(&self, id: u64, batch: u64) {
        self.register_in(id, batch, None);
    }

    fn register_in(&self, id: u64, batch: u64, parent: Option<u64>) {
        if let Ok(mut t) = self.transfers.lock() {
            t.insert(
                id,
                Entry {
                    cancelled: false,
                    batch,
                    parent,
                    waited: false,
                    changed: false,
                },
            );
        }
        if let Ok(mut b) = self.batches.lock() {
            b.entry(batch).or_default().remaining += 1;
        }
    }

    /// Registers a file of folder transfer `parent`, in the folder's batch ("apply to all" covers the whole folder).
    fn register_child(&self, parent: u64) -> u64 {
        let id = self.fresh_id();
        let batch = self.batch_of(parent).unwrap_or(parent);
        self.register_in(id, batch, Some(parent));
        id
    }

    fn parent_of(&self, id: u64) -> Option<u64> {
        self.transfers.lock().ok()?.get(&id).and_then(|e| e.parent)
    }

    fn cancel(&self, id: u64) {
        if let Ok(mut t) = self.transfers.lock()
            && let Some(e) = t.get_mut(&id)
        {
            e.cancelled = true;
        }
        self.wake.notify_waiters();
    }

    fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
            && !self.gone.load(Ordering::Relaxed)
            && !self.closed.load(Ordering::Relaxed)
    }

    fn set_paused(&self, on: bool) {
        self.paused.store(on, Ordering::Relaxed);
        self.wake.notify_waiters();
    }

    /// Resolves when the UI dropped the handle.
    async fn handle_dropped(&self) {
        loop {
            let wake = self.wake.notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            if self.closed.load(Ordering::Relaxed) {
                return;
            }
            wake.await;
        }
    }

    /// The connection ended: a held transfer goes on, and so fails like a running one.
    fn connection_gone(&self) {
        self.gone.store(true, Ordering::Relaxed);
        self.wake.notify_waiters();
    }

    /// The limiter, also while it sets no limit.
    fn shared_limiter(&self) -> Option<Arc<Limiter>> {
        self.limiter.lock().ok()?.clone()
    }

    fn limiter(&self) -> Option<Arc<Limiter>> {
        self.shared_limiter().filter(|l| l.rate() > 0)
    }

    /// Waits until the `bytes` that `id` just moved are paid for, or until it is stopped.
    async fn pay(&self, id: u64, bytes: usize) {
        let Some(limiter) = self.limiter() else {
            return;
        };
        let paid = limiter.paid(bytes);
        tokio::pin!(paid);
        loop {
            let wake = self.wake.notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            if self.stopped(id) || self.gone.load(Ordering::Relaxed) {
                return;
            }
            tokio::select! {
                () = &mut paid => return,
                () = wake => {}
            }
        }
    }

    /// A transfer enters the queue; `false`: it is full.
    fn enters(&self) -> bool {
        let one_more = |n| (n < MAX_QUEUED_TRANSFERS).then_some(n + 1);
        (self.waiting)
            .try_update(Ordering::Relaxed, Ordering::Relaxed, one_more)
            .is_ok()
    }

    /// `n` transfers left the queue: they start, or ended while they waited.
    fn left(&self, n: usize) {
        self.waiting.fetch_sub(n, Ordering::Relaxed);
    }

    /// Waits while transfers are paused, or until `id` is stopped. `true` if it waited.
    async fn hold(&self, id: u64) -> bool {
        let mut waited = false;
        loop {
            let wake = self.wake.notified();
            tokio::pin!(wake);
            // Registered before the look: a resume between the two isn't missed.
            wake.as_mut().enable();
            if !self.paused() || self.stopped(id) {
                break;
            }
            if !waited
                && let Ok(mut t) = self.transfers.lock()
                && let Some(e) = t.get_mut(&id)
            {
                e.waited = true;
            }
            waited = true;
            wake.await;
        }
        waited
    }

    /// Whether the copy of `id` waited in the middle for the end of a pause.
    fn waited(&self, id: u64) -> bool {
        self.transfers
            .lock()
            .is_ok_and(|t| t.get(&id).is_some_and(|e| e.waited))
    }

    /// The server's file isn't the one that `id` had begun to receive. Remembered with the transfer: it can run again
    /// before it is done (a question, a stall).
    fn note_changed(&self, id: u64) {
        if let Ok(mut t) = self.transfers.lock()
            && let Some(e) = t.get_mut(&id)
        {
            e.changed = true;
        }
    }

    fn changed(&self, id: u64) -> bool {
        (self.transfers.lock()).is_ok_and(|t| t.get(&id).is_some_and(|e| e.changed))
    }

    /// How long one read or write of a transfer may move nothing.
    fn stall(&self) -> Duration {
        Duration::from_millis(self.stall_ms.load(Ordering::Relaxed))
    }

    /// True once the user cancelled `id` or dropped the handle: the transfer stops before its next chunk.
    fn stopped(&self, id: u64) -> bool {
        self.closed.load(Ordering::Relaxed)
            || self
                .transfers
                .lock()
                .map(|t| {
                    t.get(&id).is_some_and(|e| {
                        e.cancelled
                            || e.parent
                                .and_then(|p| t.get(&p))
                                .is_some_and(|p| p.cancelled)
                    })
                })
                .unwrap_or(true)
    }

    /// Whether the user cancelled `id` itself (not: the handle was dropped).
    fn cancelled(&self, id: u64) -> bool {
        (self.transfers.lock()).map_or(true, |t| t.get(&id).is_some_and(|e| e.cancelled))
    }

    /// `id` starts to copy (`false`), or has sent its question (`true`).
    fn set_asked(&self, id: u64, on: bool) {
        if let Ok(mut a) = self.asked.lock() {
            if on {
                a.insert(id);
            } else {
                a.remove(&id);
            }
        }
    }

    fn has_asked(&self, id: u64) -> bool {
        self.asked.lock().is_ok_and(|a| a.contains(&id))
    }

    /// The right to move a file into place ([`Control::committing`]).
    async fn turn(&self, alone: bool) -> Placing<'_> {
        if alone {
            Placing(None, Some(self.committing.write().await))
        } else {
            Placing(Some(self.committing.read().await), None)
        }
    }

    /// What couldn't be removed from the server is removed by the next connection ([`sweep`]).
    fn strand(&self, s: Stranded) {
        if let Some(k) = self.kept() {
            k.strand(s);
        }
    }

    fn kept(&self) -> Option<Arc<Kept>> {
        self.kept.lock().ok()?.clone()
    }

    fn finish(&self, id: u64) {
        let batch = self
            .transfers
            .lock()
            .ok()
            .and_then(|mut t| t.remove(&id))
            .map(|e| e.batch);
        if let Some(batch) = batch
            && let Ok(mut b) = self.batches.lock()
            && let Some(entry) = b.get_mut(&batch)
        {
            entry.remaining = entry.remaining.saturating_sub(1);
            if entry.remaining == 0 {
                b.remove(&batch);
            }
        }
    }

    fn batch_of(&self, id: u64) -> Option<u64> {
        self.transfers.lock().ok()?.get(&id).map(|e| e.batch)
    }

    /// The batch's "apply to all" answer, else the handle's policy.
    fn policy_for(&self, id: u64) -> ConflictPolicy {
        let sticky = self
            .batch_of(id)
            .and_then(|batch| self.batches.lock().ok()?.get(&batch).and_then(|b| b.choice));
        sticky.map_or_else(
            || ConflictPolicy::from_u8(self.policy.load(Ordering::Relaxed)),
            ConflictPolicy::from,
        )
    }

    fn remember(&self, id: u64, choice: ConflictChoice) {
        if let Some(batch) = self.batch_of(id)
            && let Ok(mut b) = self.batches.lock()
            && let Some(entry) = b.get_mut(&batch)
        {
            entry.choice = Some(choice);
        }
    }
}

/// An FTP or FTPS login for [`Files::start_ftp`]: where, how it is protected, and who signs in. The credentials stay
/// in memory (zeroed on drop) so a broken connection can log in again on the next operation.
#[derive(Debug)]
pub struct FtpSource {
    pub config: myxterm_ftp::Config,
    pub credentials: myxterm_ftp::Credentials,
}

/// An FTP or FTPS sign-in for [`Files::start_ftp_sign_in`].
pub struct FtpLogin {
    pub config: myxterm_ftp::Config,
    /// The login name (a stored credential's own name wins; unused for [`FtpWho::Anonymous`]).
    pub user: String,
    pub who: FtpWho,
    /// A PROD session: no any-host or unencrypted credential, and never a second login by itself.
    pub prod: bool,
    pub vault: Arc<dyn ftp_signin::FtpVault>,
}

/// Who signs in.
pub enum FtpWho {
    Anonymous,
    Password(ftp_signin::FtpPassword),
}

/// What the UI needs to know about an FTP connection that signed in ([`Event::FtpSignedIn`], before
/// [`Event::Ready`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FtpSignedIn {
    pub caps: Caps,
    /// The login name the server got.
    pub user: String,
    /// See [`ftp_signin::SignedIn::unencrypted_credential`].
    pub unencrypted_credential: bool,
    /// "Remember", when it was ticked: the new credential (id, label) to assign to the saved session, or why nothing was
    /// stored ([`ftp_signin::ToRemember::store`]).
    pub remembered: Option<Result<(String, String), String>>,
}

/// Why an FTP connection didn't come up, or why it is over ([`Event::FtpStopped`]). Never holds a password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FtpStop {
    /// The certificate is not trusted and not pinned. No user name or password was sent.
    Untrusted(Box<myxterm_ftp::CertInfo>),
    /// Another certificate than the pinned one. No user name or password was sent.
    CertificateChanged {
        pinned: [u8; 32],
        presented: Box<myxterm_ftp::CertInfo>,
    },
    /// The server refused the login. `stored`: the credential it was (marked rejected, not sent again).
    Refused {
        reason: String,
        stored: Option<String>,
    },
    /// The stored credential may not be used here. Nothing was sent.
    Vault { reason: String },
    /// Anything else: no route, a server that refuses TLS, a lost connection.
    Failed { reason: String },
}

impl FtpStop {
    fn from_error(e: myxterm_ftp::Error) -> FtpStop {
        use myxterm_ftp::Error;
        match e {
            Error::UntrustedCertificate(info) => FtpStop::Untrusted(info),
            Error::CertificateChanged { pinned, presented } => {
                FtpStop::CertificateChanged { pinned, presented }
            }
            Error::LoginFailed(reply) => FtpStop::Refused {
                reason: reply.to_string(),
                stored: None,
            },
            e => FtpStop::Failed {
                reason: e.to_string(),
            },
        }
    }

    fn from_sign_in(e: ftp_signin::SignInError) -> FtpStop {
        use ftp_signin::SignInError;
        match e {
            SignInError::Vault(e) => FtpStop::Vault {
                reason: e.to_string(),
            },
            e @ SignInError::NotConfirmed => FtpStop::Vault {
                reason: e.to_string(),
            },
            SignInError::StoredRejected { credential, reason } => FtpStop::Refused {
                reason,
                stored: Some(credential),
            },
            SignInError::Ftp(e) => FtpStop::from_error(e),
        }
    }

    /// One sentence for a status line.
    pub fn reason(&self) -> String {
        match self {
            FtpStop::Untrusted(i) => {
                format!("the server's certificate is not trusted: {}", i.error)
            }
            FtpStop::CertificateChanged { .. } => {
                "the server's certificate changed since it was trusted".into()
            }
            FtpStop::Refused { reason, .. } => format!("login failed: {reason}"),
            FtpStop::Vault { reason } | FtpStop::Failed { reason } => reason.clone(),
        }
    }
}

/// What an FTP worker starts from.
enum FtpStart {
    Source(FtpSource),
    SignIn(FtpLogin),
}

/// How the worker reaches the server.
enum Transport {
    /// Through the terminal's OpenSSH master connection (system ssh tabs).
    Ssh(Remote),
    /// New channels on the built-in engine's connection (built-in-engine tabs).
    Channels(Arc<dyn Channels>),
    /// An FTP/FTPS login of its own (no SSH, no helper commands).
    Ftp(Box<FtpStart>),
    /// An S3 access key (no SSH, no helper commands).
    S3(Box<S3Login>),
    /// `sftp-server` through `sudo` on the built-in engine's connection (no helper commands: they wouldn't be root's).
    Root(Box<root::RootLogin>),
    /// A local `sftp-server` binary on stdio (unit tests only: no SSH, no network).
    #[cfg(test)]
    Local(PathBuf),
}

/// Engine switches; production uses [`Options::default`]. Tests turn features off to simulate older servers and inject
/// failures into single steps.
#[derive(Debug, Clone, Copy)]
struct Options {
    /// Use `posix-rename@openssh.com` when the server offers it.
    posix_rename: bool,
    /// Use `hardlink@openssh.com` for no-clobber commits when the server offers it.
    hardlink: bool,
    /// Many small files of a folder as one `tar` stream where the server can ([`batch`]).
    tar: bool,
    /// The connection carries files only (SFTP-110): nothing runs on the server but `sftp` (or `scp`), so no helper
    /// command ever does, and no reason speaks of a terminal.
    files_only: bool,
    #[cfg(test)]
    fail: Fail,
}

/// Test-only fault injection in the replace fallback (M2).
#[cfg(test)]
#[derive(Debug, Clone, Copy, Default)]
struct Fail {
    /// Renaming the new file onto the target fails.
    second_rename: bool,
    /// Putting the old file back fails too.
    restore: bool,
    /// The answer to this many-th move of a batch is lost (counted from 1; 0: none).
    lost: u64,
    /// The folder is cancelled while this many-th move of a batch is under way (counted from 1; 0: none).
    cancel: u64,
    /// As a client without file modes (Windows).
    no_modes: bool,
    /// Files are named here as on Windows.
    windows_names: bool,
}

#[cfg(test)]
thread_local! {
    /// [`Fail::windows_names`], on the engine's own thread.
    static WINDOWS_NAMES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl Options {
    fn files_only() -> Options {
        Options {
            tar: false,
            files_only: true,
            ..Options::default()
        }
    }

    /// `reason`, and what it means for the terminal where one shares the connection.
    fn says(&self, reason: String) -> String {
        if self.files_only {
            reason
        } else {
            reason + "; the terminal keeps working"
        }
    }
}

impl Default for Options {
    fn default() -> Options {
        Options {
            posix_rename: true,
            hardlink: true,
            tar: true,
            files_only: false,
            #[cfg(test)]
            fail: Fail::default(),
        }
    }
}

/// Handle owned by the UI. Dropping it stops the worker, any running transfer (its partial file is removed) and the
/// `ssh` child.
pub struct Files {
    tx: mpsc::UnboundedSender<Request>,
    control: Arc<Control>,
}

const SFTP_INIT_TIMEOUT: Duration = Duration::from_secs(5);
/// Upload pipelining: writes in flight per file. 64 x 32 KiB = 2 MiB, the receive window OpenSSH gives a session
/// channel, so an upload fills the link at any RTT the window allows (16, the library default, capped uploads at
/// 512 KiB per round trip: about 10 MiB/s at 50 ms). 32 KiB writes are what every SFTP server must accept.
const SFTP_WRITES_IN_FLIGHT: usize = 64;
/// Reads in flight per file, as OpenSSH's own client keeps (F-PERF-6). Servers without `limits@openssh.com` (older
/// OpenSSH, most network gear, many non-OpenSSH servers) answer 32 KiB reads: 64 x 32 KiB = 2 MiB fills the window
/// at any RTT, where 16 capped downloads at 512 KiB per round trip (about 10 MiB/s at 50 ms). With 255 KiB reads the
/// 2 MiB SSH window still bounds what is on the wire; replies that arrived but are not yet written to disk are bounded
/// by 64 x 255 KiB = 16 MiB for the one running transfer (they pile up only when the local disk is slower than the
/// link). russh-sftp fixes this count when the session starts, before the read size is known, so it can't follow the
/// negotiated read length (`clamp(window / read_len, 16, 64)` needs an API russh-sftp 4.0 doesn't have).
const SFTP_READS_IN_FLIGHT: usize = 64;

/// How long one SFTP request may wait for its reply while no transfer runs (listing, stat, mkdir …).
pub(crate) const SFTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The same while a transfer runs. The SFTP layer starts a request's clock when the request enters the stream, so a
/// request waits for everything queued ahead of it: up to 64 reads of 255 KiB (16 MiB) or 64 writes of 32 KiB (plus
/// what the SSH channel buffers). On a 200 kbit/s link that is far more than 30 s although bytes move all the time; a
/// fixed 30 s failed such transfers with "Timeout". The long limit keeps links down to about 7 KB/s working with 16 MiB
/// queued; a peer that really stopped is caught by the transfer's own stall check (`STALL_TIMEOUT`) instead.
pub(crate) const SFTP_TRANSFER_REQUEST_TIMEOUT: Duration = Duration::from_secs(2400);
/// How long an upload may wait for the server to confirm its last writes. Writes in flight are still 64 x 32 KiB
/// (2 MiB), so this keeps the limit the request timeout had before reads went to 64 (FLOW_CONTROL_R2 S2).
const SFTP_DRAIN_TIMEOUT: Duration = Duration::from_secs(600);
/// A transfer fails when one read or write of its data moves no byte for this long (an SFTP read completes per data
/// packet of up to 255 KiB, so links below about 2 KB/s read as stalled; [`Files::set_stall_timeout`]).
/// How long removing an upload's temporary file after a failure or cancel may take before the queue moves on.
const CLEANUP_WAIT: Duration = Duration::from_secs(10);
const STALL_TIMEOUT: Duration = Duration::from_secs(120);

fn sftp_config() -> russh_sftp::client::Config {
    russh_sftp::client::Config {
        max_concurrent_writes: SFTP_WRITES_IN_FLIGHT,
        max_concurrent_reads: SFTP_READS_IN_FLIGHT,
        max_write_packet_len: 32 * 1024,
        ..russh_sftp::client::Config::default()
    }
}
const MASTER_WAIT: Duration = Duration::from_secs(120);
/// The longest pause between two checks of the terminal's master while waiting for its sign-in.
const MASTER_CHECK_MAX: Duration = Duration::from_secs(2);
const CHUNK: usize = 256 * 1024;
/// Hard cap on queued transfers (bounded queues, ENGINEERING_RULES §4). More are reported as failed, never dropped silently.
pub const MAX_QUEUED_TRANSFERS: usize = 1000;

/// Why a transfer stopped early.
#[derive(Debug)]
enum Stop {
    Cancelled,
    /// The target existed and was kept; nothing was written.
    Skipped(String),
    /// The policy is Ask and the user hasn't answered: an [`Event::Conflict`] was sent and the transfer waits aside
    /// so the rest of the queue keeps moving (M7). Nothing has been committed.
    Park(Seen),
    Failed(String),
    /// Nothing moved for too long and the temporary file is gone: may be tried again from zero (TRANSFER_QUEUE_R1 M8).
    /// Never a refused or failed write: a full disk looks like one.
    Stalled(String),
    /// The server stopped sending in the middle of a download; what arrived is good as far as it goes.
    Cut(String),
    /// A continued download can't be proven: it must run from zero.
    StartOver(String),
    /// The source changed while it was read, so what arrived may be old and new content. Nothing was kept of it; it is
    /// read once more.
    Changed(String),
    /// Failed, and the temporary file must be kept (it may be the only copy of the data; the message says where).
    FailedKeep(String),
    /// The write was sent and its answer lost: done or not, nobody knows. Never tried again by itself.
    Unknown {
        target: String,
        message: String,
    },
    /// Only an explicitly chosen in-place write could upload this (R1 B6); nothing was written.
    NeedsDirect {
        target: String,
        reason: String,
    },
    /// An edit upload sent an [`Event::EditQuestion`] about this and waits aside for [`Files::answer_edit`]. Nothing
    /// has been committed.
    Ask(Box<EditShown>),
}

impl Stop {
    /// What went wrong, for a transfer that isn't tried again.
    fn into_message(self) -> String {
        match self {
            Stop::Skipped(m)
            | Stop::Failed(m)
            | Stop::Stalled(m)
            | Stop::Cut(m)
            | Stop::StartOver(m)
            | Stop::Changed(m)
            | Stop::FailedKeep(m)
            | Stop::Unknown { message: m, .. }
            | Stop::NeedsDirect { reason: m, .. } => m,
            Stop::Cancelled => "cancelled".into(),
            Stop::Park(_) | Stop::Ask(_) => "it waits for an answer".into(),
        }
    }
}

/// A step before any data was copied: worth another try when the server just didn't answer.
fn not_yet(e: FsError) -> Stop {
    if e.kind == ErrorKind::TimedOut {
        Stop::Stalled(e.message)
    } else {
        Stop::Failed(e.message)
    }
}

impl From<String> for Stop {
    fn from(s: String) -> Stop {
        Stop::Failed(s)
    }
}

impl From<&str> for Stop {
    fn from(s: &str) -> Stop {
        Stop::Failed(s.to_string())
    }
}

impl Files {
    /// Runs the engine over an FTP or FTPS login (PROTO-006). `label` names the host in messages. The integrity
    /// rules are the same as for SFTP where FTP allows; where it doesn't, the results say so
    /// ([`Verified::ByName`], [`Commit::Rename`], [`Event::NeedsDirectWrite`]).
    pub fn start_ftp(
        source: FtpSource,
        label: impl Into<String>,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Files {
        Files::spawn(
            Transport::Ftp(Box::new(FtpStart::Source(source))),
            label.into(),
            Options::default(),
            notify,
        )
    }

    /// [`Files::start_ftp`] with the sign-in rules of [`ftp_signin`]: [`Event::FtpSignedIn`] then [`Event::Ready`], or
    /// [`Event::FtpStopped`] and nothing runs on this handle. Dropping the handle stops a sign-in that is under way.
    pub fn start_ftp_sign_in(
        login: FtpLogin,
        label: impl Into<String>,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Files {
        let prod = login.prod;
        let files = Files::spawn(
            Transport::Ftp(Box::new(FtpStart::SignIn(login))),
            label.into(),
            Options::default(),
            notify,
        );
        files.set_ftp_prod(prod);
        files
    }

    /// Runs the engine over an S3 access key (PROTO-007), with the sign-in rules of [`s3_signin`]:
    /// [`Event::S3SignedIn`] then [`Event::Ready`], or [`Event::S3Stopped`] and nothing runs on this handle. Paths are
    /// `/bucket/key`. Dropping the handle stops a sign-in that is under way.
    pub fn start_s3_sign_in(
        login: S3Login,
        label: impl Into<String>,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Files {
        Files::spawn(
            Transport::S3(Box::new(login)),
            label.into(),
            Options::default(),
            notify,
        )
    }

    /// Whether this FTP connection is a PROD one now (its session was edited while it is open): a PROD connection that
    /// breaks is not signed in to again by itself. No effect on SFTP, which never reconnects.
    pub fn set_ftp_prod(&self, prod: bool) {
        self.control.ftp_prod.store(prod, Ordering::Relaxed);
    }

    pub fn start(remote: Remote, notify: impl Fn(Event) + Send + Sync + 'static) -> Files {
        let label = remote.label.clone();
        Files::spawn(Transport::Ssh(remote), label, Options::default(), notify)
    }

    /// Runs the engine over channels of a connection the caller already signed in (the built-in SSH engine). `label`
    /// names the bound host in messages, e.g. `alice@db01:22`.
    pub fn start_on(
        channels: Arc<dyn Channels>,
        label: impl Into<String>,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Files {
        Files::spawn(
            Transport::Channels(channels),
            label.into(),
            Options::default(),
            notify,
        )
    }

    /// [`Files::start`] over a connection made for files only (SFTP-110): the server is asked
    /// for `sftp` (or `scp`) and runs no helper command, so a copy over SFTP is checked by its size.
    pub fn start_files_only(
        remote: Remote,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Files {
        let label = remote.label.clone();
        Files::spawn(Transport::Ssh(remote), label, Options::files_only(), notify)
    }

    /// [`Files::start_on`] over a connection made for files only.
    pub fn start_files_only_on(
        channels: Arc<dyn Channels>,
        label: impl Into<String>,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Files {
        Files::spawn(
            Transport::Channels(channels),
            label.into(),
            Options::files_only(),
            notify,
        )
    }

    /// Files as root (SFTP-101): asks sudo through `login`, then lists folders and opens and saves single files as root
    /// ([`Event::RootReady`], [`Event::Ready`]) until the handle is dropped, nothing was asked for [`root::ROOT_IDLE`]
    /// or the connection ends ([`Event::RootStopped`], [`Event::Unavailable`]). Every other request is refused.
    pub fn start_as_root(
        login: root::RootLogin,
        label: impl Into<String>,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Files {
        Files::spawn(
            Transport::Root(Box::new(login)),
            label.into(),
            Options {
                // A file that is gone is not made again as root.
                hardlink: false,
                ..Options::default()
            },
            notify,
        )
    }

    fn spawn(
        transport: Transport,
        label: String,
        options: Options,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Files {
        let (tx, rx) = mpsc::unbounded_channel();
        let control = Arc::new(Control::default());
        let worker_control = control.clone();
        std::thread::Builder::new()
            .name(format!("files {label}"))
            .spawn(move || {
                #[cfg(test)]
                WINDOWS_NAMES.set(options.fail.windows_names);
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        notify(Event::Unavailable {
                            reason: format!("runtime: {e}"),
                        });
                        return;
                    }
                };
                rt.block_on(heap(|| {
                    worker(transport, options, rx, &notify, &worker_control)
                }));
            })
            .ok();
        Files { tx, control }
    }

    /// Asks where the terminal on this connection is (answered with [`Event::TermFolder`]). For shells that send no
    /// OSC 7: reads the foreground program's folder from `/proc` on the server with a constant command on its own
    /// channel. Nothing is typed into the terminal. At most one probe is queued; extra calls are dropped.
    pub fn probe_terminal_folder(&self) {
        let _ = self.tx.send(Request::TermFolder);
    }

    /// Asks which folder the login uses for temporary files (answered with [`Event::TempFolder`]): `$TMPDIR` there, or
    /// `/tmp`, read with a constant command on its own channel, and looked at through SFTP too.
    pub fn temp_folder(&self) {
        let _ = self.tx.send(Request::TempFolder);
    }

    pub fn list(&self, path: impl Into<String>, generation: u64) {
        let _ = self.tx.send(Request::List {
            path: path.into(),
            generation,
        });
    }

    /// Creates folder `name` (a single name, never a path or `..`) in `dir`, then sends a fresh `Listing` of `dir`
    /// for `generation`. A failure is reported as `OperationFailed`; the listing still follows.
    pub fn mkdir(&self, dir: impl Into<String>, name: impl Into<String>, generation: u64) {
        let _ = self.tx.send(Request::MakeDir {
            dir: dir.into(),
            name: name.into(),
            generation,
        });
    }

    /// Runs a file operation in `dir`, then sends a fresh `Listing` of `dir` for `generation`; a failure is reported
    /// as `OperationFailed` first.
    pub fn operate(&self, dir: impl Into<String>, op: Op, generation: u64) {
        let _ = self.tx.send(Request::Op {
            dir: dir.into(),
            op,
            generation,
        });
    }

    /// Stops the operation started with `generation`, waiting or running, where that can take long: a rename on S3
    /// copies the object on the server. How far it had come is in the `OperationFailed` that follows. Quick
    /// operations just finish.
    pub fn cancel_operation(&self, generation: u64) {
        if let Ok(mut s) = self.control.stop_ops.lock() {
            s.insert(generation);
        }
        self.control.wake.notify_waiters();
        // Behind the operation, wherever it is: nothing to stop any more.
        let _ = self.tx.send(Request::Ended(generation));
    }

    /// Removes the parts of an upload that never became a file ([`Event::UnfinishedUpload`], which also answers).
    pub fn remove_unfinished(&self, upload: UnfinishedUpload) {
        let _ = self.tx.send(Request::RemoveUnfinished(upload));
    }

    /// Everything inside the folders `names` of `dir`, one list each: names, sizes and times, no contents. Answered by
    /// [`Event::Insides`] for `generation`.
    pub fn insides(&self, dir: impl Into<String>, names: Vec<String>, generation: u64) {
        let _ = self.tx.send(Request::Insides {
            dir: dir.into(),
            names,
            generation,
        });
    }

    /// Counts what deleting `names` in `dir` would remove; answered by `Event::Counted` for `generation`.
    pub fn count(&self, dir: impl Into<String>, names: Vec<String>, generation: u64) {
        let _ = self.tx.send(Request::Count {
            dir: dir.into(),
            names,
            generation,
        });
    }

    /// Reads the start of `path` into memory to look at it: `want` says from the first bytes how much is wanted, at most
    /// [`MAX_PREVIEW_BYTES`]. Answered by [`Event::Preview`] for `generation`, unless forgotten before.
    pub fn preview(&self, path: impl Into<String>, generation: u64, want: Want) {
        let _ = self.tx.send(Request::Preview(preview::Ask::Read {
            path: path.into(),
            generation,
            what: preview::What::Start(want),
        }));
    }

    /// At most `len` bytes of `path` from byte `from` on ([`MAX_PART_BYTES`]), for a file that is too big to be read whole.
    /// Answered as [`Files::preview`]; only SFTP can start in the middle of a file.
    pub fn preview_part(&self, path: impl Into<String>, from: u64, len: usize, generation: u64) {
        let _ = self.tx.send(Request::Preview(preview::Ask::Read {
            path: path.into(),
            generation,
            what: preview::What::Part { from, len },
        }));
    }

    /// Nobody waits for this preview any more: its read stops.
    pub fn forget_preview(&self, generation: u64) {
        let _ = self
            .tx
            .send(Request::Preview(preview::Ask::Forget(generation)));
    }

    fn next_id(&self, batch: u64) -> u64 {
        let id = self.control.fresh_id();
        self.control.register(id, batch);
        id
    }

    fn next_batch(&self) -> u64 {
        self.control.fresh_id()
    }

    pub fn download(&self, remote: impl Into<String>, local_dir: PathBuf) -> u64 {
        self.download_batch(vec![remote.into()], local_dir)[0]
    }

    /// Downloads several remote files or folders into `local_dir` as one batch (one "apply to all" scope). Returns
    /// their ids. A folder is copied with everything below it (links are never followed) and ends with
    /// [`Event::FolderDone`] instead of [`Event::TransferDone`].
    pub fn download_batch(&self, remotes: Vec<String>, local_dir: PathBuf) -> Vec<u64> {
        self.download_batch_as(remotes, local_dir, Mode::Copy)
    }

    /// [`Files::download_batch`], copying or moving.
    pub fn download_batch_as(
        &self,
        remotes: Vec<String>,
        local_dir: PathBuf,
        mode: Mode,
    ) -> Vec<u64> {
        self.download_batch_with(remotes, local_dir, mode, ExistingFolder::Merge)
    }

    /// [`Files::download_batch_as`], choosing what a folder does when a folder of its name is already in
    /// `local_dir` ([`ExistingFolder`]).
    pub fn download_batch_with(
        &self,
        remotes: Vec<String>,
        local_dir: PathBuf,
        mode: Mode,
        existing: ExistingFolder,
    ) -> Vec<u64> {
        let batch = self.next_batch();
        remotes
            .into_iter()
            .map(|remote| self.download_in(batch, remote, local_dir.clone(), mode, existing))
            .collect()
    }

    /// A new batch (one "apply to all" scope) for downloads whose destinations arrive one by one, as a drag out to
    /// Finder asks for each dropped item separately (SFTP-108). Pass it to [`Files::download_in`].
    pub fn begin_batch(&self) -> u64 {
        self.next_batch()
    }

    /// Downloads one remote file or folder into `local_dir` as part of `batch` (from [`Files::begin_batch`]): the
    /// same transfer as [`Files::download_batch_with`] (temporary file, verify, no-replace commit, conflict policy),
    /// sharing the batch's "apply to all". Returns its id.
    pub fn download_in(
        &self,
        batch: u64,
        remote: impl Into<String>,
        local_dir: PathBuf,
        mode: Mode,
        existing: ExistingFolder,
    ) -> u64 {
        let id = self.next_id(batch);
        let _ = self.tx.send(Request::Transfer(TransferRequest::Download {
            id,
            remote: remote.into(),
            local_dir,
            answer: None,
            mode,
            folder: None,
            existing,
        }));
        id
    }

    pub fn upload(&self, local: PathBuf, remote_dir: impl Into<String>) -> u64 {
        self.upload_batch(vec![local], remote_dir)[0]
    }

    /// Uploads several local files or folders into `remote_dir` as one batch (one "apply to all" scope). Returns
    /// their ids. Folders are copied as [`Files::download_batch`] copies them.
    pub fn upload_batch(&self, locals: Vec<PathBuf>, remote_dir: impl Into<String>) -> Vec<u64> {
        self.upload_batch_as(locals, remote_dir, Mode::Copy)
    }

    /// [`Files::upload_batch`], copying or moving.
    pub fn upload_batch_as(
        &self,
        locals: Vec<PathBuf>,
        remote_dir: impl Into<String>,
        mode: Mode,
    ) -> Vec<u64> {
        let remote_dir = remote_dir.into();
        let batch = self.next_batch();
        locals
            .into_iter()
            .map(|local| {
                let id = self.next_id(batch);
                let _ = self.tx.send(Request::Transfer(TransferRequest::Upload {
                    id,
                    local,
                    remote_dir: remote_dir.clone(),
                    answer: None,
                    mode,
                    folder: None,
                    direct: false,
                    fresh: None,
                }));
                id
            })
            .collect()
    }

    /// Uploads one local **file** straight onto its final name in `remote_dir`, without a temporary file: only after
    /// the user explicitly chose it in answer to [`Event::NeedsDirectWrite`] (R1 B6). The conflict policy still
    /// applies to an existing file. Reported as [`Commit::Direct`]; if it fails or is cancelled half-way, the file on
    /// the server may be incomplete and the message says so. Back ends that can always use a temporary file (SFTP)
    /// refuse it.
    pub fn upload_direct(&self, local: PathBuf, remote_dir: impl Into<String>) -> u64 {
        let id = self.next_id(self.next_batch());
        let _ = self.tx.send(Request::Transfer(TransferRequest::Upload {
            id,
            local,
            remote_dir: remote_dir.into(),
            answer: None,
            mode: Mode::Copy,
            folder: None,
            direct: true,
            fresh: None,
        }));
        id
    }

    /// Uploads `locals` as one batch into `remote_dir` under names that are free there: a taken name gets a number
    /// ("name (1).png"), a taken folder too, and nothing is ever asked, merged into or replaced. A link in the way is a
    /// taken name: it is not followed.
    pub fn upload_new(
        &self,
        locals: Vec<PathBuf>,
        remote_dir: impl Into<String>,
        how: Fresh,
    ) -> Vec<u64> {
        let remote_dir = remote_dir.into();
        let batch = self.next_batch();
        locals
            .into_iter()
            .map(|local| {
                let id = self.next_id(batch);
                let _ = self.tx.send(Request::Transfer(TransferRequest::Upload {
                    id,
                    local,
                    remote_dir: remote_dir.clone(),
                    answer: None,
                    mode: Mode::Copy,
                    folder: None,
                    direct: false,
                    fresh: Some(how),
                }));
                id
            })
            .collect()
    }

    /// Lends the files of this connection to another one's [`Files::copy_from`].
    pub fn lender(&self) -> Lender {
        Lender(self.tx.downgrade())
    }

    /// Copies files or folders of another server into `remote_dir` here, as one batch (SFTP-112). Everything is as in
    /// [`Files::upload_batch`]; the bytes only pass through memory. Both servers need SFTP.
    pub fn copy_from(
        &self,
        from: &Lender,
        paths: Vec<String>,
        remote_dir: impl Into<String>,
    ) -> Vec<u64> {
        let remote_dir = remote_dir.into();
        let batch = self.next_batch();
        paths
            .into_iter()
            .map(|path| {
                let id = self.next_id(batch);
                let _ = self.tx.send(Request::Transfer(TransferRequest::Relay {
                    id,
                    from: from.clone(),
                    path,
                    remote_dir: remote_dir.clone(),
                    answer: None,
                    folder: None,
                }));
                id
            })
            .collect()
    }

    /// Copies one regular remote file to exactly `local_file` for editing in a local editor (SFTP-006). `local_file`
    /// must not exist: it is created exclusively, mode 0600 on Unix (never the remote mode). A link is resolved and
    /// the canonical path reported, folders and special files are refused, and so are files over [`MAX_EDIT_BYTES`]
    /// (by the size when opened and by the bytes that arrive). Ends with [`Event::EditDownloaded`] carrying the
    /// [`EditBaseline`], or `TransferFailed` (the local file is then removed). FTP and SCP refuse it.
    pub fn download_edit(&self, remote_path: impl Into<String>, local_file: PathBuf) -> u64 {
        let id = self.next_id(self.next_batch());
        let _ = self
            .tx
            .send(Request::Transfer(TransferRequest::EditDownload {
                id,
                remote: remote_path.into(),
                local_file,
            }));
        id
    }

    /// Saves the edited local copy `local_file` back onto `baseline.path` (never onto a name taken from the local file).
    /// Ignores the conflict policy and "apply to all" answers: whenever the server's file is not the baseline any more
    /// (changed, missing, a link or resolving elsewhere now) or its owner would change, it asks with
    /// [`Event::EditQuestion`] and waits for [`Files::answer_edit`]. Written through a temporary file and a checked
    /// rename, from a snapshot of the local copy; ends with [`Event::EditUploaded`] (the new baseline),
    /// `TransferSkipped` (answered "keep"), `TransferFailed` or `TransferCancelled`. The local copy is never changed.
    /// FTP and SCP refuse it (no checked replace there).
    pub fn upload_edit(&self, local_file: PathBuf, baseline: EditBaseline) -> u64 {
        let id = self.next_id(self.next_batch());
        let _ = self.tx.send(Request::Transfer(TransferRequest::EditUpload {
            id,
            local: local_file,
            baseline: Box::new(baseline),
            approvals: EditApprovals::default(),
        }));
        id
    }

    /// Answers [`Event::EditQuestion`] for `id`. [`EditAnswer::Proceed`] goes on only while the server still shows
    /// what the question showed (else it asks again) and is ignored for [`EditQuestionKind::Retargeted`];
    /// [`EditAnswer::Keep`] ends the transfer with nothing written. Unknown ids, and ids of ordinary conflicts, are
    /// ignored.
    pub fn answer_edit(&self, id: u64, answer: EditAnswer) {
        let _ = self.tx.send(Request::Answer(Answer::Edit { id, answer }));
    }

    /// Reads one regular remote file into memory to edit it here (EDIT-001): never a copy on this computer's disk. It
    /// doesn't wait for the transfers of the queue, paused or not. Links are resolved, folders and special files refused.
    /// Ends with [`Event::EditRead`], `TransferFailed` or `TransferCancelled`. FTP, SCP and S3 refuse it.
    pub fn read_edit(&self, remote_path: impl Into<String>) -> u64 {
        let id = self.next_id(self.next_batch());
        let remote = remote_path.into();
        let _ = self.tx.send(Request::Edit(edit::Ask::Read { id, remote }));
        id
    }

    /// Writes `contents` onto `baseline.path` with the questions, checks and endings of [`Files::upload_edit`]; questions
    /// are answered with [`Files::answer_save`].
    pub fn save_edit(&self, contents: Contents, baseline: EditBaseline) -> u64 {
        let id = self.next_id(self.next_batch());
        let _ = self.tx.send(Request::Edit(edit::Ask::Save(edit::Save {
            id,
            contents,
            baseline: Box::new(baseline),
            approvals: EditApprovals::from_memory(),
        })));
        id
    }

    /// After a save that nobody knows the end of ([`Event::EditBegins`]): is the file of `baseline` still that, or what was
    /// `sent`? `aside`: where the old file was put. It changes nothing, but removes the old file when the new one is in its
    /// place. Ends with [`Event::EditLooked`], `TransferFailed` or `TransferCancelled`.
    pub fn look_edit(&self, baseline: EditBaseline, sent: Contents, aside: Option<String>) -> u64 {
        let id = self.next_id(self.next_batch());
        let _ = self.tx.send(Request::Edit(edit::Ask::Look(edit::Look {
            id,
            baseline: Box::new(baseline),
            sent,
            aside,
        })));
        id
    }

    /// Gives the old file at `aside` its name again, if nothing has it and it is the file of `baseline`. Ends as
    /// [`Files::look_edit`], with [`EditFound::Old`].
    pub fn put_back(&self, baseline: EditBaseline, aside: String) -> u64 {
        let id = self.next_id(self.next_batch());
        let baseline = Box::new(baseline);
        let _ = self.tx.send(Request::Edit(edit::Ask::PutBack {
            id,
            baseline,
            aside,
        }));
        id
    }

    /// Answers the [`Event::EditQuestion`] of a save from memory, by the rules of [`Files::answer_edit`].
    pub fn answer_save(&self, id: u64, answer: EditAnswer) {
        let _ = self
            .tx
            .send(Request::Edit(edit::Ask::Answer { id, answer }));
    }

    /// Stops a [`Files::read_edit`] or [`Files::save_edit`]: the file on the server stays as it was, unless the new one
    /// is in its place already.
    pub fn cancel_save(&self, id: u64) {
        self.control.cancel(id);
        let _ = self.tx.send(Request::Edit(edit::Ask::Cancel(id)));
    }

    /// Cancels a queued or running transfer (or one waiting on a conflict): it ends with `TransferCancelled` and
    /// leaves no partial file. A transfer that already finished is unaffected.
    pub fn cancel(&self, id: u64) {
        self.control.cancel(id);
        let _ = self.tx.send(Request::Answer(Answer::Cancel(id)));
    }

    /// Holds (or lets go) every transfer of this connection: nothing new starts, and the copy that runs waits where it
    /// is, its files open. A back end with one connection for everything (FTP) or without temporary files (SCP)
    /// finishes the file it is copying first. Checking and putting a complete file into place is never held.
    pub fn set_paused(&self, on: bool) {
        self.control.set_paused(on);
    }

    /// Moves a transfer that waits in the queue to another place in it. One that has started already isn't touched. The answer
    /// is [`Event::TransferOrder`]: only that says what the order is.
    pub fn move_waiting(&self, id: u64, to: Turn) {
        let _ = self.tx.send(Request::Answer(Answer::Move(id, to)));
    }

    /// The speed limit for the transfers of this connection, together with all others that got the same one. What the
    /// SSH, TCP or HTTP layer adds isn't counted, and neither are listings, previews and checksums. Folders don't go as
    /// one stream while there is a limit; a stream that runs when it is set ends as it began.
    pub fn set_limiter(&self, limiter: Arc<Limiter>) {
        if let Ok(mut l) = self.control.limiter.lock() {
            *l = Some(limiter);
        }
    }

    /// Answers [`Event::Conflict`] for `id`: the parked transfer runs again with this answer. `apply_all` = use the
    /// same answer for the rest of its batch, including other questions of the batch already waiting. Unknown or
    /// already answered ids are ignored.
    pub fn resolve(&self, id: u64, choice: ConflictChoice, apply_all: bool) {
        let _ = self.tx.send(Request::Answer(Answer::Resolve {
            id,
            choice,
            apply_all,
        }));
    }

    /// The policy for conflicts not covered by an "apply to all" answer (default: Ask).
    pub fn set_conflict_policy(&self, policy: ConflictPolicy) {
        self.control.policy.store(policy.to_u8(), Ordering::Relaxed);
    }

    /// How long one read or write of a running transfer may move no byte before the transfer fails ("no data moved
    /// for N s while sending to the server"). Default 120 s; tests shorten it.
    #[doc(hidden)]
    pub fn set_stall_timeout(&self, limit: Duration) {
        self.control
            .stall_ms
            .store(limit.as_millis().max(1) as u64, Ordering::Relaxed);
    }

    /// The first wait before a stalled transfer is tried again. Default 5 s; tests shorten it.
    #[doc(hidden)]
    pub fn set_retry_wait(&self, first: Duration) {
        (self.control.retry_ms).store(first.as_millis() as u64, Ordering::Relaxed);
    }

    /// Also verify transfers by SHA-256 on both sides (the remote side runs `sha256sum`/`shasum -a 256` through the
    /// terminal's connection; servers that only allow SFTP fall back to size + mtime, labelled "size verified").
    /// Applies to transfers that start after the call.
    pub fn set_checksum(&self, on: bool) {
        self.control.checksum.store(on, Ordering::Relaxed);
    }

    /// Whether downloaded files keep the server's modification time (the default) or get the time of the download
    /// (issue #434). Applies to files that finish after the call.
    pub fn set_keep_dates(&self, on: bool) {
        self.control.keep_dates.store(on, Ordering::Relaxed);
    }

    /// Whether many small files of a folder may go as one `tar` stream (on unless this is called; XFER-106). Off: no
    /// command but the checksums' runs on the server. Applies to what hasn't started yet.
    pub fn set_one_stream(&self, on: bool) {
        self.control.tar.store(on, Ordering::Relaxed);
    }

    pub fn one_stream(&self) -> bool {
        self.control.tar.load(Ordering::Relaxed)
    }

    /// Where downloads cut off by the connection leave what they received, for the next try to go on from. Without it
    /// nothing is kept. The owner clears it when no further try can come.
    pub fn set_kept(&self, kept: Arc<Kept>) {
        if let Ok(mut k) = self.control.kept.lock() {
            *k = Some(kept);
        }
    }

    #[cfg(test)]
    fn kill_transport(&self) {
        let _ = self.tx.send(Request::KillTransport);
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        self.control.closed.store(true, Ordering::Relaxed);
        self.control.wake.notify_waiters();
    }
}

/// None in the App Store edition, which starts no program (the spawn lock refuses): a bare name could be found in `PATH`.
const SSH: &str = if cfg!(all(feature = "mac-app-store", target_os = "macos")) {
    ""
} else {
    "/usr/bin/ssh"
};

fn ssh(remote: &Remote, extra: &[&str]) -> tokio::process::Command {
    let mut c = tokio::process::Command::new(SSH);
    c.args(&remote.options)
        // Never authenticate here: reuse the terminal's master or fail. No second prompt, ever.
        .args(["-o", "ControlMaster=no", "-o", "BatchMode=yes"])
        .args(extra)
        .arg("--")
        .arg(&remote.destination)
        // Never inherit a Bitwarden session key from MyXterm's launch environment (VAULT-102 F10).
        .env_remove("BW_SESSION")
        .kill_on_drop(true);
    c
}

/// The terminal's ControlMaster socket, fully expanded: from the options when they name it literally, else from
/// `ssh -G` (one run, bounded). `None` when it can't be known (then every check runs `ssh -O check`).
async fn control_socket(remote: &Remote) -> Option<PathBuf> {
    let usable =
        |p: &str| (!p.contains('%') && Path::new(p).is_absolute()).then(|| PathBuf::from(p));
    // OpenSSH keeps the first value given for an option.
    let given = remote
        .options
        .iter()
        .find_map(|o| o.strip_prefix("ControlPath="))?;
    if let Some(p) = usable(given) {
        return Some(p);
    }
    let mut c = ssh(remote, &["-G"]);
    c.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let child = c.spawn_alone().ok()?;
    let out = tokio::time::timeout(Duration::from_secs(5), child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("controlpath "))
        .and_then(usable)
}

/// Whether the terminal's master is up. OpenSSH creates the control socket only after signing in, so a known socket
/// path that doesn't exist answers "no" without starting `ssh` (F-PERF-7).
async fn master_ready(remote: &Remote, socket: Option<&Path>) -> bool {
    if let Some(p) = socket
        && matches!(std::fs::symlink_metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return false;
    }
    let mut c = ssh(remote, &["-O", "check"]);
    c.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    match c.spawn_alone() {
        Ok(mut child) => matches!(child.wait().await, Ok(s) if s.success()),
        Err(_) => false,
    }
}

/// What carries the SFTP session, and how its end shows.
enum Link {
    /// The `ssh -s sftp` child (or the test `sftp-server`): its exit is the end. Boxed: a process handle is
    /// 272 bytes on Windows (clippy `large_enum_variant`).
    Child(Box<tokio::process::Child>),
    /// A channel on the built-in engine's connection: the connection ending, or the SFTP channel alone closing.
    Stream {
        closed: BoxFuture<'static, String>,
        eof: tokio::sync::oneshot::Receiver<()>,
    },
    /// The back end says when it is over: an FTP login that broke and was not replaced ([`ftp::Relogin`]), an S3
    /// access key the server doesn't take any more.
    Told { lost: BoxFuture<'static, String> },
    /// Nothing to watch.
    Never,
}

impl Link {
    /// Resolves with a reason when the transport has ended. Cancel-safe: called again on every request loop turn.
    async fn ended(&mut self, options: Options) -> String {
        match self {
            Link::Child(child) => match child.wait().await {
                Ok(s) if s.success() => "the SSH connection ended".to_string(),
                Ok(s) => format!("the SSH connection ended ({s})"),
                Err(e) => format!("the SSH connection ended ({e})"),
            },
            Link::Stream { closed, eof } => tokio::select! {
                reason = closed => format!("the SSH connection ended ({reason})"),
                _ = eof => options.says("the SFTP channel closed".into()),
            },
            Link::Told { lost } => lost.await,
            Link::Never => std::future::pending().await,
        }
    }

    async fn shutdown(&mut self) {
        if let Link::Child(child) = self {
            let _ = child.kill().await;
        }
    }
}

/// The SFTP byte stream as lent to `russh_sftp` (issue #348): [`Lent::take_back`] gets it back, after which the client
/// sees end of stream, so a channel the server answered with something other than SFTP is never closed by MyXterm.
#[derive(Clone)]
struct Lent(Arc<Mutex<Option<Box<dyn SftpIo>>>>, Arc<sftp::Heard>);

impl Lent {
    fn new(io: Box<dyn SftpIo>) -> Lent {
        Lent(Arc::new(Mutex::new(Some(io))), Arc::default())
    }

    fn take_back(&self) -> Option<Box<dyn SftpIo>> {
        self.0.lock().ok()?.take()
    }

    fn with<T>(
        &self,
        gone: T,
        f: impl FnOnce(std::pin::Pin<&mut (dyn SftpIo + 'static)>) -> std::task::Poll<T>,
    ) -> std::task::Poll<T> {
        match self.0.lock() {
            Ok(mut g) => match g.as_mut() {
                Some(io) => f(std::pin::Pin::new(&mut **io)),
                None => std::task::Poll::Ready(gone),
            },
            Err(_) => std::task::Poll::Ready(gone),
        }
    }
}

impl tokio::io::AsyncRead for Lent {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let r = self.with(Ok(()), |io| io.poll_read(cx, buf));
        if buf.filled().len() > before {
            self.1.now();
        }
        r
    }
}

impl tokio::io::AsyncWrite for Lent {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.with(Err(std::io::ErrorKind::BrokenPipe.into()), |io| {
            io.poll_write(cx, buf)
        })
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.with(Ok(()), |io| io.poll_flush(cx))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        self.with(Ok(()), |io| io.poll_shutdown(cx))
    }
}

/// Reports end of stream, a read or write error, or the stream being dropped (the SFTP client stopped) once, so a
/// channel that closes by itself is noticed even while no request is running.
struct Watched {
    inner: Box<dyn SftpIo>,
    eof: Option<tokio::sync::oneshot::Sender<()>>,
}

impl tokio::io::AsyncRead for Watched {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let want = buf.remaining() > 0;
        let r = std::pin::Pin::new(&mut self.inner).poll_read(cx, buf);
        let ended = match &r {
            std::task::Poll::Ready(Ok(())) => want && buf.filled().len() == before,
            std::task::Poll::Ready(Err(_)) => true,
            std::task::Poll::Pending => false,
        };
        if ended {
            self.ended();
        }
        r
    }
}

impl Watched {
    /// The stream is over: tell the link (once).
    fn ended(&mut self) {
        if let Some(tx) = self.eof.take() {
            let _ = tx.send(());
        }
    }
}

impl tokio::io::AsyncWrite for Watched {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let r = std::pin::Pin::new(&mut self.inner).poll_write(cx, buf);
        if matches!(r, std::task::Poll::Ready(Err(_))) {
            self.ended();
        }
        r
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let r = std::pin::Pin::new(&mut self.inner).poll_flush(cx);
        if matches!(r, std::task::Poll::Ready(Err(_))) {
            self.ended();
        }
        r
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// A child's stdio as one stream; the child lives (and is killed on drop) with it. Shutting down the write side
/// closes the child's stdin (end of input), which a pipe's own shutdown doesn't do.
pub(crate) struct ChildIo {
    _child: tokio::process::Child,
    stdout: tokio::process::ChildStdout,
    stdin: Option<tokio::process::ChildStdin>,
}

impl ChildIo {
    fn spawn(mut cmd: tokio::process::Command) -> Result<ChildIo, String> {
        let child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn_alone()
            .map_err(|e| e.to_string())?;
        ChildIo::from_child(child)
    }

    pub(crate) fn from_child(mut child: tokio::process::Child) -> Result<ChildIo, String> {
        let (Some(stdout), Some(stdin)) = (child.stdout.take(), child.stdin.take()) else {
            return Err("no stdio from the child".into());
        };
        Ok(ChildIo {
            _child: child,
            stdout,
            stdin: Some(stdin),
        })
    }
}

impl tokio::io::AsyncRead for ChildIo {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.stdout).poll_read(cx, buf)
    }
}

impl tokio::io::AsyncWrite for ChildIo {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        match self.stdin.as_mut() {
            Some(w) => std::pin::Pin::new(w).poll_write(cx, buf),
            None => std::task::Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into())),
        }
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.stdin.as_mut() {
            Some(w) => std::pin::Pin::new(w).poll_flush(cx),
            None => std::task::Poll::Ready(Ok(())),
        }
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if let Some(w) = self.stdin.as_mut() {
            std::task::ready!(std::pin::Pin::new(w).poll_flush(cx))?;
        }
        self.stdin = None; // dropped: the child reads end of input
        std::task::Poll::Ready(Ok(()))
    }
}

/// SCP mode's exec channels (SFTP-002), always on the terminal's own connection: a new channel on the built-in
/// engine's connection, or (system OpenSSH) `ssh -T … -- <dest> <command>` through the terminal's control master with
/// `ControlMaster=no` and `BatchMode=yes`, so it never signs in again. The protocol is spoken by our own code in both
/// cases (not the local `scp` binary), so remote replies get the same strict parsing whichever engine the tab uses.
impl scp::Opener for Transport {
    fn open(&self, command: String) -> scp::OpenFuture<'_> {
        Box::pin(async move {
            match self {
                Transport::Channels(ch) => ch.open_exec(command).await,
                Transport::Ssh(remote) => {
                    // Only through the terminal's live master: with the socket gone, ssh would fall back to a new
                    // direct connection (a second sign-in, maybe as someone else). Refuse instead (review R1 S3).
                    if !master_ready(remote, None).await {
                        return Err(
                            "the tab's SSH connection has ended; SCP never signs in on its own"
                                .into(),
                        );
                    }
                    let mut c = ssh(
                        remote,
                        &[
                            "-T",
                            "-a",
                            "-x",
                            "-o",
                            "ClearAllForwardings=yes",
                            "-o",
                            "RemoteCommand=none",
                        ],
                    );
                    // One argument after the destination: ssh sends it as the command string, unchanged.
                    c.arg(command);
                    Ok(Box::new(ChildIo::spawn(c)?) as Box<dyn SftpIo>)
                }
                Transport::Ftp(_) | Transport::S3(_) | Transport::Root(_) => {
                    Err("this connection can't run SCP".into())
                }
                #[cfg(test)]
                Transport::Local(_) => {
                    // Tests: the command goes through a real POSIX shell and the machine's own `scp`.
                    let mut c = tokio::process::Command::new("/bin/sh");
                    c.arg("-c").arg(command);
                    Ok(Box::new(ChildIo::spawn(c)?) as Box<dyn SftpIo>)
                }
            }
        })
    }
}

/// Why [`open_transport`] gave no SFTP stream.
enum Unopened {
    /// Already reported (not signed in, tab closed, couldn't start ssh …): nothing more to do.
    Reported,
    /// The server has no SFTP subsystem or refused it: SCP mode may still work.
    NoSftp(String),
}

/// Waits until the terminal's connection is signed in, then opens the SFTP byte stream on it: the `ssh -s sftp` child
/// through the master, or a new subsystem channel on the built-in engine's connection.
async fn open_transport(
    transport: &Transport,
    options: Options,
    rx: &mpsc::UnboundedReceiver<Request>,
    notify: &(dyn Fn(Event) + Send + Sync),
) -> Result<(Link, Box<dyn SftpIo>), Unopened> {
    let mut cmd = match transport {
        Transport::Ssh(remote) => {
            // 1. Wait for the terminal's connection to be signed in (the user may be typing a password or OTP now).
            let started = std::time::Instant::now();
            let mut announced = false;
            let socket = control_socket(remote).await;
            // 250 ms doubling to 2 s: quick right after the terminal signs in, a few checks a minute later (F-PERF-7).
            let mut delay = Duration::from_millis(250);
            while !master_ready(remote, socket.as_deref()).await {
                if !announced {
                    notify(Event::Waiting);
                    announced = true;
                }
                if started.elapsed() > MASTER_WAIT {
                    notify(Event::Unavailable {
                        reason: "the tab's SSH connection isn't signed in (or has ended)".into(),
                    });
                    return Err(Unopened::Reported);
                }
                if rx.is_closed() {
                    return Err(Unopened::Reported);
                }
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(MASTER_CHECK_MAX);
            }
            // 2. Open the SFTP subsystem through the master connection.
            let mut c = ssh(remote, &["-T", "-s"]);
            c.arg("sftp");
            c
        }
        Transport::Channels(ch) => {
            // The tab's own connection: wait for its sign-in and shell (no polling: the provider wakes us).
            if !ch.is_ready() {
                notify(Event::Waiting);
            }
            if let Err(reason) = ch.ready().await {
                notify(Event::Unavailable { reason });
                return Err(Unopened::Reported);
            }
            return match ch.open_sftp().await {
                Ok(stream) => {
                    let (tx, eof) = tokio::sync::oneshot::channel();
                    let link = Link::Stream {
                        closed: ch.closed(),
                        eof,
                    };
                    let watched: Box<dyn SftpIo> = Box::new(Watched {
                        inner: stream,
                        eof: Some(tx),
                    });
                    Ok((link, watched))
                }
                Err(OpenError::NoSftp(reason)) => Err(Unopened::NoSftp(reason)),
                Err(OpenError::Failed(reason)) => {
                    notify(Event::Unavailable {
                        reason: options.says(format!("couldn't open SFTP ({reason})")),
                    });
                    Err(Unopened::Reported)
                }
            };
        }
        Transport::Ftp(_) | Transport::S3(_) | Transport::Root(_) => {
            notify(Event::Unavailable {
                reason: "this connection has no SFTP subsystem".into(),
            });
            return Err(Unopened::Reported);
        }
        #[cfg(test)]
        Transport::Local(server) => {
            let mut c = tokio::process::Command::new(server);
            c.kill_on_drop(true);
            c
        }
    };
    let mut child = match cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn_alone()
    {
        Ok(c) => c,
        Err(e) => {
            notify(Event::Unavailable {
                reason: format!("couldn't start ssh: {e}"),
            });
            return Err(Unopened::Reported);
        }
    };
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        notify(Event::Unavailable {
            reason: "no stdio from ssh".into(),
        });
        return Err(Unopened::Reported);
    };
    Ok((
        Link::Child(Box::new(child)),
        Box::new(tokio::io::join(stdout, stdin)),
    ))
}

/// Puts the future that `make` returns on the heap without a copy of it in the caller's frame: `Box::pin(f())` leaves
/// one there in a debug build, and those frames lie on top of each other while a file is copied. A connection lives on
/// a thread with the usual 2 MiB.
#[inline(never)]
pub(crate) fn heap<F: Future>(make: impl FnOnce() -> F) -> std::pin::Pin<Box<F>> {
    const {
        assert!(
            size_of::<F>() <= 32 * 1024,
            "a future this big needs a part of it on the heap by itself"
        )
    }
    Box::pin(make())
}

async fn worker(
    transport: Transport,
    options: Options,
    mut rx: mpsc::UnboundedReceiver<Request>,
    notify: &(dyn Fn(Event) + Send + Sync),
    control: &Control,
) {
    let transport = match transport {
        Transport::Ftp(source) => {
            return heap(|| ftp_worker(*source, options, rx, notify, control)).await;
        }
        Transport::S3(login) => {
            return heap(|| s3_worker(*login, options, rx, notify, control)).await;
        }
        Transport::Root(login) => {
            return heap(|| root_worker(*login, options, rx, notify, control)).await;
        }
        t => t,
    };
    let (mut link, stream) = match open_transport(&transport, options, &rx, notify).await {
        Ok(opened) => opened,
        Err(Unopened::Reported) => return,
        Err(Unopened::NoSftp(reason)) => {
            return heap(|| scp_worker(&transport, options, rx, notify, control, reason)).await;
        }
    };
    // Issue #348: the stream is lent to the SFTP client so it can be taken back if the server doesn't speak SFTP.
    let slot = Lent::new(stream);
    let failed = match tokio::time::timeout(
        SFTP_INIT_TIMEOUT,
        SftpSession::new_with_config(slot.clone(), sftp_config()),
    )
    .await
    {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(e)) => Err(options.says(format!("this server doesn't offer SFTP ({e})"))),
        Err(_) => Err(options.says("SFTP didn't answer within 5 s (no SFTP subsystem?)".into())),
    };
    let heard = slot.1.clone();
    let sftp = match failed {
        Ok(s) => {
            // BUG-170: from here on only the SFTP client holds the stream. It stops both halves when either one
            // fails, and a write that fails first ends the read half before it sees an end of stream; dropping the
            // last holder is then what tells `link.ended()` (an extra holder here kept the channel "alive" forever).
            drop(slot);
            s
        }
        Err(reason) => {
            // Issue #348: a switch or router that accepted the `sftp` request but answers with its CLI (or
            // nothing) may end the whole SSH connection, the terminal's included, when that channel is closed. So the
            // channel (system ssh: its `ssh -s sftp` client) stays open, unused, until Files stops with the tab.
            let parked = (slot.take_back(), link);
            heap(|| scp_worker(&transport, options, rx, notify, control, reason)).await;
            drop(parked);
            return;
        }
    };
    sftp.set_timeout(SFTP_REQUEST_TIMEOUT.as_secs());
    let fs = sftp::SftpFs::new(&sftp, &transport, heard);
    let fs = if options.files_only {
        fs.without_commands()
    } else {
        fs
    };
    let home = fs.canonicalize(".").await.unwrap_or_else(|_| "/".into());
    notify(Event::Ready { home });
    heap(|| {
        serve(
            &fs,
            options,
            &mut rx,
            notify,
            control,
            &mut link,
            if options.files_only {
                Commands::None
            } else {
                Commands::WithHostname(&transport)
            },
        )
    })
    .await;
    fs.close().await;
    link.shutdown().await;
}

/// Files as root ([`Files::start_as_root`]): sudo's questions, then the usual request loop behind a gate that lets
/// only listings and edits through and ends the mode when it isn't used (R1 M4).
async fn root_worker(
    mut login: root::RootLogin,
    options: Options,
    mut rx: mpsc::UnboundedReceiver<Request>,
    notify: &(dyn Fn(Event) + Send + Sync),
    control: &Control,
) {
    use root::RootStop;
    let channels = login.channels.clone();
    let starting = async {
        channels.ready().await.map_err(RootStop::Failed)?;
        let (stream, as_root) = root::start(&*channels, &*login.ask, &login.place).await?;
        let (tx, eof) = tokio::sync::oneshot::channel();
        let slot = Lent::new(Box::new(Watched {
            inner: stream,
            eof: Some(tx),
        }));
        let heard = slot.1.clone();
        let client = SftpSession::new_with_config(slot, sftp_config());
        let sftp = tokio::time::timeout(SFTP_INIT_TIMEOUT, client)
            .await
            .map_err(|_| RootStop::Failed("sftp-server didn't answer".into()))?
            .map_err(|e| RootStop::Failed(e.to_string()))?;
        Ok::<_, RootStop>((sftp, as_root, heard, eof))
    };
    let started = tokio::select! {
        r = starting => r,
        () = control.handle_dropped() => return,
    };
    let asking = login.asking.take();
    match &started {
        Err(RootStop::Cancelled) => asking.into_iter().for_each(root::Asking::cancelled),
        _ => drop(asking),
    }
    let (sftp, as_root, heard, eof) = match started {
        Ok(s) => s,
        Err(stop) => {
            notify(Event::RootStopped(stop));
            return;
        }
    };
    sftp.set_timeout(SFTP_REQUEST_TIMEOUT.as_secs());
    let mut link = Link::Stream {
        closed: channels.closed(),
        eof,
    };
    let idle = login.idle;
    let transport = Transport::Root(Box::new(login));
    let keeps = as_root.keeps();
    let fs = sftp::SftpFs::new(&sftp, &transport, heard).with_root(as_root);
    let home = fs.canonicalize("/").await.unwrap_or_else(|_| "/".into());
    notify(Event::RootReady { keeps });
    notify(Event::Ready { home });
    let (through, passed) = mpsc::unbounded_channel();
    let gate = async move {
        let mut used = root::Used::now(idle);
        loop {
            let request = tokio::select! {
                r = rx.recv() => r?,
                () = tokio::time::sleep_until(used.ends()) => return Some(RootStop::Idle),
                () = through.closed() => return None,
            };
            if used.over(std::time::SystemTime::now()) {
                root::end(request, control, notify);
                return Some(RootStop::Idle);
            }
            if let Some(request) = root::refuse(request, control, notify) {
                // Only what the mode does counts as use (R2 S7).
                used.again();
                let _ = through.send(request);
            }
        }
    };
    let serving = async {
        // Dropped with the connection's end, which ends the gate.
        let mut passed = passed;
        let commands = Commands::None;
        heap(|| {
            serve(
                &fs,
                options,
                &mut passed,
                notify,
                control,
                &mut link,
                commands,
            )
        })
        .await;
    };
    // The gate's end lets a save that is under way finish; nothing new gets in.
    let (over, ()) = tokio::join!(gate, serving);
    let _ = tokio::time::timeout(CLEANUP_WAIT, fs.close()).await;
    if let Some(stop) = over {
        notify(Event::RootStopped(stop));
    }
}

/// SCP mode (SFTP-002): the server refused SFTP (not the sign-in: that never gets here). Says so ([`Event::NoSftp`],
/// then [`Event::ScpMode`]) and serves single-file transfers over SCP on separate exec channels with the same
/// integrity layer. Each transfer is its own channel, so nothing here can reach the terminal's shell channel.
async fn scp_worker(
    transport: &Transport,
    options: Options,
    mut rx: mpsc::UnboundedReceiver<Request>,
    notify: &(dyn Fn(Event) + Send + Sync),
    control: &Control,
    reason: String,
) {
    notify(Event::NoSftp {
        reason: reason.clone(),
    });
    notify(Event::ScpMode { reason });
    let windows = match transport {
        Transport::Channels(ch) => ch
            .server_software()
            .is_some_and(|id| id.to_ascii_lowercase().contains("windows")),
        // System OpenSSH: the control master doesn't tell; paths are quoted for POSIX shells (ADR-0011).
        _ => false,
    };
    let fs = scp::ScpFs::new(transport);
    let fs = if windows { fs.windows_server() } else { fs };
    // Built-in engine: the connection ending ends SCP mode too. There is no SFTP channel whose end to watch, so the
    // channel-end signal is held open for as long as this runs. System ssh: noticed on the next transfer.
    let (keep_open, eof) = tokio::sync::oneshot::channel::<()>();
    let mut link = match transport {
        Transport::Channels(ch) => Link::Stream {
            closed: ch.closed(),
            eof,
        },
        _ => Link::Never,
    };
    heap(|| {
        serve(
            &fs,
            options,
            &mut rx,
            notify,
            control,
            &mut link,
            if options.files_only {
                Commands::None
            } else {
                Commands::Run(transport)
            },
        )
    })
    .await;
    drop(keep_open);
}

/// The FTP/FTPS worker: one login (FTP_COMMANDER_R1 step 3), then the same request loop and integrity layer.
async fn ftp_worker(
    start: FtpStart,
    options: Options,
    mut rx: mpsc::UnboundedReceiver<Request>,
    notify: &(dyn Fn(Event) + Send + Sync),
    control: &Control,
) {
    let (lost, over) = tokio::sync::oneshot::channel::<FtpStop>();
    let connecting = heap(|| async {
        let mut signing_in = None;
        let (config, signed) = match start {
            FtpStart::Source(FtpSource {
                config,
                credentials,
            }) => {
                let session = myxterm_ftp::Session::connect(&config, &credentials)
                    .await
                    .map_err(|e| Event::Unavailable {
                        reason: e.to_string(),
                    })?;
                let signed = ftp_signin::SignedIn {
                    session,
                    credentials: Some(credentials),
                    stored: None,
                    user: String::new(),
                    unencrypted_credential: false,
                    to_remember: ftp_signin::ToRemember::nothing(),
                };
                (config, Ok(signed))
            }
            FtpStart::SignIn(FtpLogin {
                config,
                user,
                who,
                prod,
                vault,
            }) => {
                signing_in = Some(vault.clone());
                let signed = match who {
                    FtpWho::Anonymous => ftp_signin::sign_in_anonymous(&config, prod).await,
                    FtpWho::Password(p) => {
                        ftp_signin::sign_in(&config, &user, p, prod, vault).await
                    }
                };
                (config, signed.map_err(FtpStop::from_sign_in))
            }
        };
        let signed = signed.map_err(Event::FtpStopped)?;
        let told = (
            signed.user,
            signed.unencrypted_credential,
            signed.to_remember,
        );
        let relogin = ftp::Relogin {
            credentials: signed.credentials,
            stored: signed.stored.zip(signing_in.clone()),
            prod: control.ftp_prod.clone(),
            lost: Some(lost),
        };
        let fs = ftp::FtpFs::over(signed.session, config, relogin).await;
        Ok::<_, Event>((fs, told, signing_in))
    });
    let (fs, (user, unencrypted_credential, to_remember), signing_in) = tokio::select! {
        r = connecting => match r {
            Ok(v) => v,
            Err(event) => {
                notify(event);
                return;
            }
        },
        () = control.handle_dropped() => return,
    };
    let fs = match fs {
        Ok(fs) => fs,
        Err(reason) => {
            notify(Event::Unavailable { reason });
            return;
        }
    };
    if let Some(vault) = signing_in {
        // Only now: a password stored for a connection that never came up would belong to no session.
        let remembered = to_remember.store(&vault).await;
        notify(Event::FtpSignedIn(Box::new(FtpSignedIn {
            caps: fs.caps(),
            user,
            unencrypted_credential,
            remembered,
        })));
    }
    notify(Event::Ready {
        home: fs.home().to_string(),
    });
    // An idle connection is not polled (M12): a dropped one is noticed by the next operation, which then says why it
    // couldn't be replaced. A certificate or login problem is told in full after the plain reason.
    let (mut link, why) = told(over, FtpStop::reason);
    heap(|| {
        serve(
            &fs,
            options,
            &mut rx,
            notify,
            control,
            &mut link,
            Commands::None,
        )
    })
    .await;
    if let Some(stop) = why.lock().ok().and_then(|mut w| w.take()) {
        notify(Event::FtpStopped(stop));
    }
    fs.close().await;
}

/// A link whose back end says when it is over, and where the full reason is kept for afterwards.
fn told<S: Send + 'static>(
    over: tokio::sync::oneshot::Receiver<S>,
    reason: fn(&S) -> String,
) -> (Link, Arc<Mutex<Option<S>>>) {
    let why = Arc::new(Mutex::new(None));
    let keep = why.clone();
    let lost = Box::pin(async move {
        let Ok(stop) = over.await else {
            return std::future::pending().await;
        };
        let reason = reason(&stop);
        if let Ok(mut w) = keep.lock() {
            *w = Some(stop);
        }
        reason
    });
    (Link::Told { lost }, why)
}

/// How many S3 connections are open, or closing: closing takes the parts of unfinished uploads off the server.
static S3_OPEN: (Mutex<usize>, std::sync::Condvar) = (Mutex::new(0), std::sync::Condvar::new());

struct S3Open;

impl S3Open {
    fn new() -> S3Open {
        *S3_OPEN.0.lock().unwrap_or_else(|p| p.into_inner()) += 1;
        S3Open
    }
}

impl Drop for S3Open {
    fn drop(&mut self) {
        *S3_OPEN.0.lock().unwrap_or_else(|p| p.into_inner()) -= 1;
        S3_OPEN.1.notify_all();
    }
}

/// Waits until every S3 connection whose handle was dropped has cleared up behind it, at most `limit`: the app is
/// about to end, and with it their threads. `false`: some are not through.
pub fn wait_s3_closed(limit: Duration) -> bool {
    let open = S3_OPEN.0.lock().unwrap_or_else(|p| p.into_inner());
    match S3_OPEN.1.wait_timeout_while(open, limit, |n| *n > 0) {
        Ok((_, t)) => !t.timed_out(),
        Err(_) => false,
    }
}

/// The S3 worker: one signed request as the sign-in, then the same request loop and integrity layer.
async fn s3_worker(
    mut login: S3Login,
    options: Options,
    mut rx: mpsc::UnboundedReceiver<Request>,
    notify: &(dyn Fn(Event) + Send + Sync),
    control: &Control,
) {
    let _open = S3Open::new();
    let signed = tokio::select! {
        r = s3_signin::sign_in(&mut login) => match r {
            Ok(s) => s,
            Err(stop) => {
                notify(Event::S3Stopped(stop));
                return;
            }
        },
        () = control.handle_dropped() => return,
    };
    let (lost, over) = tokio::sync::oneshot::channel::<S3Stop>();
    let fs = s3::S3Fs::new(
        signed.client,
        login.bucket.take(),
        &login.folder,
        lost,
        notify,
    );
    notify(Event::S3SignedIn(Box::new(S3SignedIn {
        caps: fs.caps(),
        user: signed.user,
        unencrypted_credential: signed.unencrypted_credential,
        remembered: signed.to_remember.store(&login.vault).await,
        region: fs.region(),
    })));
    notify(Event::Ready {
        home: fs.home().to_string(),
    });
    let (mut link, why) = told(over, S3Stop::reason);
    let closing = fs.closing();
    let serving = heap(|| {
        serve(
            &fs,
            options,
            &mut rx,
            notify,
            control,
            &mut link,
            Commands::None,
        )
    });
    // A large copy on the server (a rename) holds the request loop: closing the tab must stop it.
    let closed = async {
        control.handle_dropped().await;
        closing.cancel();
        std::future::pending::<()>().await
    };
    tokio::select! {
        () = serving => {}
        () = closed => {}
        () = fs.watch_unfinished() => {}
    }
    if let Some(mut stop) = why.lock().ok().and_then(|mut w| w.take()) {
        if let S3Stop::Refused { stored, .. } = &mut stop {
            *stored = signed.stored;
        }
        s3_signin::reject(&login.vault, &stop).await;
        notify(Event::S3Stopped(stop));
    }
    fs.close().await;
}

/// Step 3: serves requests on back end `fs` until the UI drops the handle or the connection ends. Transfers run in their
/// own FIFO loop on the same task, so browsing never waits behind a large download. `commands` says what may run on the
/// server: `hostname` once (sent as [`Event::RemoteHost`] when it resolves to a name) and terminal-folder probes.
async fn serve<F: RemoteFs>(
    fs: &F,
    options: Options,
    rx: &mut mpsc::UnboundedReceiver<Request>,
    notify: &(dyn Fn(Event) + Send + Sync),
    control: &Control,
    link: &mut Link,
    commands: Commands<'_>,
) {
    let host = async {
        match commands {
            Commands::WithHostname(t) => remote_hostname(t).await,
            _ => None,
        }
    };
    let commands = match commands {
        Commands::None => None,
        Commands::Run(t) | Commands::WithHostname(t) => Some(t),
    };
    let (queue_tx, queue_rx) = mpsc::channel::<TransferRequest>(MAX_QUEUED_TRANSFERS);
    // Terminal-folder probes: one running and one waiting at most (a burst of Enter presses needs one answer).
    let (probe_tx, mut probe_rx) = mpsc::channel::<()>(1);
    let (temp_tx, mut temp_rx) = mpsc::channel::<()>(1);
    // Answers and cancels for parked transfers, and moves of waiting ones; bounded by the queue cap too, extras are dropped.
    // A cancel is known without it, and a dropped move leaves the order that was published last.
    let (answer_tx, answer_rx) = mpsc::channel::<Answer>(MAX_QUEUED_TRANSFERS);
    let (preview_tx, preview_rx) = mpsc::channel::<preview::Ask>(2 * preview::MAX_WAITING);
    let (edit_tx, edit_rx) = mpsc::channel::<edit::Ask>(edit::MAX_ASKS);
    let (lend_tx, lend_rx) = mpsc::channel::<relay::Ask>(relay::MAX_ASKS);
    let ended = std::cell::Cell::new(false);
    let (stop_host, host_stopped) = tokio::sync::oneshot::channel::<()>();
    let requests = heap(|| async {
        loop {
            let req = tokio::select! {
                req = rx.recv() => req,
                reason = link.ended(options) => {
                    ended.set(true);
                    notify(Event::Unavailable { reason });
                    break;
                }
            };
            let Some(req) = req else { break };
            match req {
                Request::List { path, generation } => {
                    notify(list_event(fs, &path, generation).await);
                }
                Request::MakeDir {
                    dir,
                    name,
                    generation,
                } => {
                    if let Err(message) = make_dir(fs, &dir, &name).await {
                        notify(Event::OperationFailed { message });
                    }
                    notify(list_event(fs, &dir, generation).await);
                }
                Request::Op {
                    dir,
                    op,
                    generation,
                } => {
                    let run = async {
                        let r = heap(|| run_op(fs, &dir, &op, options)).await;
                        fs.stop_operation(false);
                        r
                    };
                    let stop = async {
                        control.op_stopped(generation).await;
                        fs.stop_operation(true);
                        std::future::pending::<()>().await;
                    };
                    let ended = tokio::select! {
                        biased;
                        () = stop => unreachable!("it never ends"),
                        r = run => r,
                    };
                    if let Err(message) = ended {
                        notify(Event::OperationFailed { message });
                    }
                    notify(list_event(fs, &dir, generation).await);
                }
                Request::Ended(generation) => {
                    if let Ok(mut s) = control.stop_ops.lock() {
                        s.remove(&generation);
                    }
                }
                Request::RemoveUnfinished(upload) => {
                    let state = fs.remove_unfinished(&upload).await;
                    notify(Event::UnfinishedUpload { upload, state });
                }
                Request::Count {
                    dir,
                    names,
                    generation,
                } => {
                    let (items, truncated) = count_tree(fs, &dir, &names).await;
                    notify(Event::Counted {
                        generation,
                        items,
                        truncated,
                    });
                }
                Request::Insides {
                    dir,
                    names,
                    generation,
                } => {
                    let found = insides::look(fs, &dir, &names).await;
                    notify(Event::Insides { generation, found });
                }
                Request::Preview(ask) => {
                    if let Err(e) = preview_tx.try_send(ask)
                        && let preview::Ask::Read { generation, .. } = e.into_inner()
                    {
                        let result = Err("too many files are being opened".into());
                        notify(Event::Preview { generation, result });
                    }
                }
                Request::Edit(ask) => {
                    if let Err(e) = edit_tx.try_send(ask)
                        && let Some((id, name)) = e.into_inner().starts()
                    {
                        control.finish(id);
                        let message = "too many files are being opened or saved".into();
                        notify(Event::TransferFailed { id, name, message });
                    }
                }
                Request::Lend(ask) => {
                    if let Err(e) = lend_tx.try_send(ask) {
                        (e.into_inner()).refuse("too many files are being read from this server");
                    }
                }
                Request::Transfer(t) => {
                    let refused = match control.enters() {
                        false => Some(t),
                        true => queue_tx.try_send(t).err().map(|e| {
                            control.left(1);
                            e.into_inner()
                        }),
                    };
                    if let Some(t) = refused {
                        control.finish(t.id());
                        notify(Event::TransferFailed {
                            id: t.id(),
                            name: t.name(),
                            message: format!(
                                "more than {MAX_QUEUED_TRANSFERS} transfers queued; try again when some finish"
                            ),
                        });
                    }
                }
                Request::Answer(a) => {
                    let _ = answer_tx.try_send(a);
                }
                Request::TermFolder => {
                    if commands.is_some() {
                        let _ = probe_tx.try_send(());
                    } else {
                        notify(Event::TermFolder(TermFolder::Unknown));
                    }
                }
                Request::TempFolder => {
                    let _ = temp_tx.try_send(());
                }
                #[cfg(test)]
                Request::KillTransport => match link {
                    Link::Child(child) => {
                        let _ = child.start_kill();
                    }
                    Link::Stream { .. } | Link::Told { .. } | Link::Never => {
                        ended.set(true);
                        notify(Event::Unavailable {
                            reason: "the SSH connection ended (killed by the test)".into(),
                        });
                        break;
                    }
                },
            }
        }
        control.connection_gone();
        drop(stop_host);
        drop(queue_tx);
        drop(answer_tx);
        drop(probe_tx);
        drop(temp_tx);
        drop(preview_tx);
        drop(edit_tx);
        drop(lend_tx);
    });
    let ctx = Ctx {
        fs,
        options,
        notify,
        control,
        again: false,
        holds: true,
        relayed: false,
    };
    // Transfers (files and folder walks) run in their own FIFO loop on this task (tree.rs).
    let transfers = heap(|| tree::run(&ctx, queue_rx, answer_rx, &ended));
    let swept = async {
        tokio::select! {
            () = sweep(fs, control, notify) => {}
            () = control.handle_dropped() => {}
        }
    };
    // Asked once, alongside browsing; abandoned when the handle goes away or the connection ends.
    let host = async {
        tokio::select! {
            name = host => {
                if let Some(name) = name {
                    notify(Event::RemoteHost { name });
                }
            }
            _ = host_stopped => {}
        }
    };
    let probes = async {
        if let Some(transport) = commands {
            while probe_rx.recv().await.is_some() {
                notify(Event::TermFolder(terminal_folder(transport).await));
            }
        }
    };
    let temps = async {
        while temp_rx.recv().await.is_some() {
            notify(Event::TempFolder(temp_folder(fs, commands).await));
        }
    };
    let previews = heap(|| {
        preview::run(fs, preview_rx, |generation, result| {
            notify(Event::Preview { generation, result })
        })
    });
    let urgent = Ctx {
        holds: false,
        ..ctx
    };
    let edits = heap(|| edit::serve(&urgent, edit_rx));
    tokio::join!(
        requests,
        transfers,
        host,
        probes,
        temps,
        previews,
        edits,
        swept,
        heap(|| relay::lend(fs, control, lend_rx))
    );
}

/// Removes what uploads of this tab's earlier connections left on the server: their own temporary names only. Never as
/// root, who would follow somebody else's swapped folder.
async fn sweep<F: RemoteFs>(fs: &F, control: &Control, notify: &(dyn Fn(Event) + Send + Sync)) {
    if fs.as_root().is_some() {
        return;
    }
    let Some(kept) = control.kept() else { return };
    for s in kept.stranded() {
        let again = s.clone();
        let work = async {
            if let Rest::Replaced { .. } = &s.what {
                return !settle(fs, &s, notify).await;
            }
            let Ok(m) = fs.lstat(&s.path).await else {
                // Gone, or the connection is: that ends this loop soon, and what is left then is only clutter.
                return control.gone.load(Ordering::Relaxed);
            };
            match &s.what {
                Rest::Folder { marker, sizes } => {
                    !batch::clear_folder(fs, &s.path, s.owner, marker, sizes).await
                }
                _ => m.is_regular() && fs.remove(&s.path).await.is_err(),
            }
        };
        if tokio::time::timeout(CLEANUP_WAIT, work).await != Ok(false) {
            kept.strand(again);
        }
    }
}

/// Looks what became of a file whose replacement in two steps wasn't seen to its end. `false`: it couldn't look.
async fn settle<F: RemoteFs>(fs: &F, s: &Stranded, notify: &(dyn Fn(Event) + Send + Sync)) -> bool {
    let (
        aside,
        Rest::Replaced {
            target,
            part,
            size,
            told,
        },
    ) = (&s.path, &s.what)
    else {
        return true;
    };
    let (Ok(there), Ok(old), Ok(new)) = (
        fs.exists(target).await,
        fs.exists(aside).await,
        fs.exists(part).await,
    ) else {
        return false;
    };
    match (there, old, new) {
        // Both steps were done: the upload is in place, and the old file only wasn't removed yet.
        (true, true, false) if !told => {
            let done = fs.lstat(target).await;
            if done.is_ok_and(|m| m.is_regular() && m.size.is_some() && m.size == *size) {
                let _ = fs.remove(aside).await;
            }
        }
        // Not begun, or taken back: the upload is of no use.
        (true, false, true) if !told => {
            let _ = fs.remove(part).await;
        }
        // The person was told that nothing is deleted.
        (true, ..) => {}
        (false, ..) => notify(Event::ReplaceCut {
            target: target.to_string(),
            old: old.then(|| aside.to_string()),
            new: new.then(|| part.to_string()),
        }),
    }
    true
}

/// What [`serve`] may run on the server besides file operations (helper commands on their own channels).
#[derive(Clone, Copy)]
enum Commands<'a> {
    /// Nothing (FTP, a connection for files only).
    None,
    /// Terminal-folder probes (SCP mode: the device may refuse them, which just answers "can't tell").
    Run(&'a Transport),
    /// Probes, and `hostname` once at the start (SFTP).
    WithHostname(&'a Transport),
}

/// Runs `hostname` on the bound host through the terminal's connection (a constant command: nothing is quoted or
/// interpolated). `None` if it can't run there (SFTP-only accounts) or prints anything that isn't a host name.
async fn remote_hostname(transport: &Transport) -> Option<String> {
    let out = tokio::time::timeout(
        Duration::from_secs(10),
        run_helper(transport, Helper::Hostname, b"", 512),
    )
    .await
    .ok()?
    .ok()?;
    parse_hostname(&out.stdout)
}

/// The engine's constant helper commands (nothing is quoted or interpolated into them; data travels on stdin).
#[derive(Debug, Clone, Copy)]
enum Helper {
    Hostname,
    Hash,
    HashFirst,
    TermFolder,
    TempFolder,
    Keep,
}

/// Runs a helper on the bound host through the terminal's connection: writes `stdin`, then EOF, and reads at most
/// `max` bytes of stdout. `Err` = it couldn't be started at all. Dropping the future kills the child or closes the
/// channel.
async fn run_helper(
    transport: &Transport,
    helper: Helper,
    stdin: &[u8],
    max: usize,
) -> Result<CommandOutput, String> {
    let mut cmd = match transport {
        Transport::Ssh(remote) => {
            let mut c = ssh(remote, &["-T"]);
            match helper {
                Helper::Hostname => c.arg("hostname"),
                // The script has no quote, backslash or `!`: single quotes are literal in every login shell.
                Helper::Hash => c.arg(format!("sh -c '{HASH_SCRIPT}'")),
                Helper::HashFirst => c.arg(format!("sh -c '{HASH_FIRST_SCRIPT}'")),
                Helper::TermFolder => c.arg(format!("sh -c '{TERM_FOLDER_SCRIPT}'")),
                Helper::TempFolder => c.arg(format!("sh -c '{TEMP_FOLDER_SCRIPT}'")),
                Helper::Keep => c.arg(format!("sh -c '{KEEP_SCRIPT}'")),
            };
            c
        }
        Transport::Ftp(_) | Transport::S3(_) | Transport::Root(_) => {
            return Err("this connection can't run commands".into());
        }
        Transport::Channels(ch) => {
            let argv = match helper {
                Helper::Hostname => vec!["hostname".to_string()],
                Helper::Hash => vec!["sh".into(), "-c".into(), HASH_SCRIPT.into()],
                Helper::HashFirst => vec!["sh".into(), "-c".into(), HASH_FIRST_SCRIPT.into()],
                Helper::TermFolder => vec!["sh".into(), "-c".into(), TERM_FOLDER_SCRIPT.into()],
                Helper::TempFolder => vec!["sh".into(), "-c".into(), TEMP_FOLDER_SCRIPT.into()],
                Helper::Keep => vec!["sh".into(), "-c".into(), KEEP_SCRIPT.into()],
            };
            return ch.exec(argv, stdin.to_vec(), max).await;
        }
        #[cfg(test)]
        Transport::Local(_) => {
            let mut c = tokio::process::Command::new("/bin/sh");
            c.arg("-c")
                .arg(match helper {
                    Helper::Hostname => "hostname",
                    Helper::Hash => HASH_SCRIPT,
                    Helper::HashFirst => HASH_FIRST_SCRIPT,
                    Helper::TermFolder => TERM_FOLDER_SCRIPT,
                    Helper::TempFolder => TEMP_FOLDER_SCRIPT,
                    Helper::Keep => KEEP_SCRIPT,
                })
                .kill_on_drop(true);
            c
        }
    };
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = cmd.spawn_alone().map_err(|e| e.to_string())?;
    if let Some(mut input) = child.stdin.take() {
        let _ = input.write_all(stdin).await;
        // Dropped here: EOF.
    }
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "no output pipe".to_string())?;
    let mut out = Vec::with_capacity(160);
    let _ = stdout.take(max as u64).read_to_end(&mut out).await;
    let status = child.wait().await.ok();
    Ok(CommandOutput {
        stdout: out,
        exit_status: status
            .and_then(|s| s.code())
            .and_then(|c| u32::try_from(c).ok()),
    })
}

/// Finds the terminal's folder on a Linux server without the shell's help (for shells that send no OSC 7). It runs on
/// its own channel of the terminal's connection, so the connection's sshd process is an ancestor (one or two levels up,
/// past the login shell running `sh -c`). That process's child with a controlling terminal is the terminal's shell;
/// the terminal's foreground process group leader (`tpgid`) is what the user is in now (`expert` → bash, a nested
/// `ssh` …). Prints its name and folder. Exit 3: more than one terminal on this connection (can't tell which).
/// A constant: nothing is quoted or interpolated, one line, and no `'`, `\` or `!` (every login shell passes it
/// through unchanged, as [`HASH_SCRIPT`]).
const TERM_FOLDER_SCRIPT: &str = concat!(
    "p=$PPID; i=0; ",
    "while [ $i -lt 3 ]; do read -r c < /proc/$p/comm || exit 2; ",
    "case $c in sshd*|dropbear*) break;; esac; ",
    "read -r l < /proc/$p/stat || exit 2; set -- ${l##*\") \"}; p=$2; i=$((i+1)); done; ",
    "[ $i -lt 3 ] || exit 2; t=; f=; ",
    "for s in /proc/[0-9]*/stat; do read -r l 2>/dev/null < $s || continue; set -- ${l##*\") \"}; ",
    "[ \"$2\" = \"$p\" ] || continue; [ \"$5\" = 0 ] && continue; ",
    "[ -z \"$t\" ] || [ \"$t\" = \"$5\" ] || exit 3; t=$5; f=$6; done; ",
    "[ -n \"$f\" ] && [ \"$f\" -gt 0 ] || exit 2; ",
    "read -r c < /proc/$f/comm || exit 2; d=$(readlink /proc/$f/cwd) || exit 4; ",
    "printf %s \"$c\"; echo; printf %s \"$d\""
);

/// Programs whose terminal is somewhere else: another host, a container or a serial device. Their own folder is not
/// where the user is.
const REMOTE_CLIENTS: &[&str] = &[
    "ssh",
    "telnet",
    "mosh-client",
    "rlogin",
    "rsh",
    "sshpass",
    "autossh",
    "docker",
    "podman",
    "kubectl",
    "oc",
    "lxc-attach",
    "lxc",
    "nsenter",
    "chroot",
    "machinectl",
    "virsh",
    "minicom",
    "picocom",
    "cu",
];
/// Terminal multiplexers: the shell the user sees runs inside them, and their own folder says nothing about it.
const MULTIPLEXERS: &[&str] = &["tmux", "tmux: client", "screen", "zellij", "byobu"];

/// Runs [`TERM_FOLDER_SCRIPT`] on the bound host (5 s at most) and reads its answer.
async fn terminal_folder(transport: &Transport) -> TermFolder {
    match tokio::time::timeout(
        Duration::from_secs(5),
        run_helper(transport, Helper::TermFolder, b"", 4096 + 64),
    )
    .await
    {
        Ok(Ok(out)) if out.exit_status == Some(0) => parse_term_folder(&out.stdout),
        _ => TermFolder::Unknown,
    }
}

/// Prints the login's folder for temporary files if it can be written to. Constant, like [`TERM_FOLDER_SCRIPT`].
const TEMP_FOLDER_SCRIPT: &str =
    "d=${TMPDIR:-/tmp}; test -d \"$d\" && test -w \"$d\" && printf %s \"$d\"";

/// The login's folder for temporary files, or `/tmp` where no command runs. Only one that is a folder for the file
/// channel too: an account shut into a folder of its own sees other paths there than its commands do.
async fn temp_folder<F: RemoteFs>(fs: &F, commands: Option<&Transport>) -> Option<String> {
    let told = match commands {
        Some(t) => tokio::time::timeout(
            Duration::from_secs(5),
            run_helper(t, Helper::TempFolder, b"", 1024 + 1),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .filter(|out| out.exit_status == Some(0))
        .and_then(|out| parse_temp_folder(&out.stdout)),
        None => None,
    };
    for path in told.into_iter().chain(["/tmp".to_string()]) {
        if fs.stat(&path).await.is_ok_and(|m| m.is_dir()) {
            return Some(path);
        }
    }
    None
}

/// Remote data: an absolute path without control characters and without `..`, or nothing.
fn parse_temp_folder(out: &[u8]) -> Option<String> {
    let path = std::str::from_utf8(out).ok()?;
    let fine = path.starts_with('/')
        && path.len() <= 1024
        && !path.chars().any(char::is_control)
        && !path.split('/').any(|p| p == "..");
    let path = path.trim_end_matches('/');
    (fine && !path.is_empty()).then(|| path.to_string())
}

/// `name\nfolder` → where the terminal is. Remote data: anything odd is [`TermFolder::Unknown`].
fn parse_term_folder(out: &[u8]) -> TermFolder {
    let Ok(text) = std::str::from_utf8(out) else {
        return TermFolder::Unknown;
    };
    let Some((name, path)) = text.split_once('\n') else {
        return TermFolder::Unknown;
    };
    if name.is_empty() || name.len() > 64 || name.chars().any(|c| c.is_control()) {
        return TermFolder::Unknown;
    }
    if MULTIPLEXERS.contains(&name) {
        return TermFolder::Unknown;
    }
    if REMOTE_CLIENTS.contains(&name) {
        return TermFolder::Elsewhere(name.to_string());
    }
    let ok = path.starts_with('/')
        && path.len() <= 4096
        && !path.ends_with(" (deleted)")
        && !path
            .chars()
            .any(|c| c.is_control() || is_invisible_format(c))
        && path.split('/').all(|seg| seg != "." && seg != "..");
    if ok {
        TermFolder::Here(path.to_string())
    } else {
        TermFolder::Unknown
    }
}

/// Bidi overrides and other invisible format characters (a folder name must not reorder what the panel shows).
fn is_invisible_format(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

fn parse_hostname(out: &[u8]) -> Option<String> {
    let line = std::str::from_utf8(out).ok()?.lines().next()?.trim();
    (!line.is_empty()
        && line.len() <= 253
        && line
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')))
    .then(|| line.to_ascii_lowercase())
}

/// The constant part of "Open terminal here" (SFTP-105, design review R1 B2). SSH has no remote argv: the command string is
/// parsed by the user's login shell, which may be bash, zsh, dash, busybox sh, fish or tcsh, and no single quoting
/// scheme is data-safe in all of them (fish reads `\'` inside single quotes). So the command is a constant with no
/// `'`, `\`, `!` or newline inside the quotes, and the folder travels as base64 (`[A-Za-z0-9+/=]`, inert in every
/// shell) in a separate word, decoded by `sh`. The encoded path ends in `/.` so `$(…)` can't eat trailing newlines.
/// A failed decode or `cd` still opens the shell (in the home folder) rather than closing the pane.
const TERMINAL_HERE_SCRIPT: &str = r#"d=$(printf %s "$1" | base64 -d 2>/dev/null) || d=$(printf %s "$1" | base64 -D 2>/dev/null); cd -- "$d"; exec "${SHELL:-/bin/sh}" -l"#;

/// Standard base64 (RFC 4648, with padding).
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (i, shift) in [18u32, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(T[((n >> shift) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The remote command for "Open terminal here": [`TERMINAL_HERE_SCRIPT`] plus the folder as one base64 word.
/// `None` unless `dir` is absolute and free of NUL.
pub fn terminal_here_command(dir: &str) -> Option<String> {
    if !dir.starts_with('/') || dir.contains('\0') {
        return None;
    }
    let marked = if dir.ends_with('/') {
        format!("{dir}.")
    } else {
        format!("{dir}/.")
    };
    Some(format!(
        "exec sh -c '{TERMINAL_HERE_SCRIPT}' sh {}",
        base64(marked.as_bytes())
    ))
}

/// Remote paths are POSIX; names from the server are untrusted (no '/', no "." / "..").
pub fn join_remote(dir: &str, name: &str) -> Option<String> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') {
        return None;
    }
    Some(if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    })
}

/// Parent of a POSIX path (`/a/b` → `/a`, `/a` → `/`).
pub fn parent_remote(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => trimmed[..i].to_string(),
    }
}

fn basename(path: &str) -> String {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string()
}

enum ListError {
    NotADirectory { path: String, size: u64 },
    Other(String),
}

async fn list_event<F: RemoteFs>(fs: &F, path: &str, generation: u64) -> Event {
    match list(fs, path).await {
        Ok((path, entries, not_shown)) => Event::Listing {
            generation,
            path,
            entries,
            not_shown,
        },
        Err(ListError::NotADirectory { path, size }) => Event::NotADirectory {
            generation,
            path,
            size,
        },
        Err(ListError::Other(message)) => Event::Error {
            generation,
            message,
        },
    }
}

async fn list<F: RemoteFs>(
    fs: &F,
    path: &str,
) -> Result<(String, Vec<FileEntry>, NotShown), ListError> {
    let path = fs
        .canonicalize(path)
        .await
        .map_err(|e| ListError::Other(format!("{path}: {e}")))?;
    let dir = match fs.list(&path).await {
        Ok(d) => d,
        Err(e) => {
            // Only on failure: one stat to tell "a file" from "no access" (no extra round trip on the happy path).
            return Err(match fs.stat(&path).await {
                Ok(m) if !m.is_dir() => ListError::NotADirectory {
                    size: m.size.unwrap_or(0),
                    path,
                },
                _ => ListError::Other(format!("{path}: {e}")),
            });
        }
    };
    let not_shown = dir.not_shown;
    let mut entries: Vec<FileEntry> = dir
        .entries
        .into_iter()
        .filter_map(|e| {
            let name = e.name;
            if name == "." || name == ".." || name.contains('/') {
                return None;
            }
            let m = e.meta;
            let is_symlink = m.is_symlink();
            Some(FileEntry {
                is_dir: m.is_dir(),
                is_symlink,
                size: m.size.unwrap_or(0),
                mtime: m.mtime,
                permissions: m.permissions,
                name,
            })
        })
        .collect();
    sort_entries(&mut entries);
    Ok((path, entries, not_shown))
}

async fn run_op<F: RemoteFs>(fs: &F, dir: &str, op: &Op, options: Options) -> Result<(), String> {
    let path = |name: &str| {
        join_remote(dir, name)
            .ok_or_else(|| format!("“{name}” isn't a valid name (no “/”, “.” or “..”)"))
    };
    match op {
        Op::Rename { from, to } => {
            let (src, dst) = (path(from)?, path(to.trim())?);
            if src == dst {
                return Ok(());
            }
            if let Some(why) = fs.fixed(&src) {
                return Err(format!("{src}: {why}; nothing was renamed"));
            }
            let m = fs.lstat(&src).await.map_err(|e| format!("{src}: {e}"))?;
            // M1: a link can't replace anything on any server; a checked rename otherwise.
            if options.hardlink && !m.is_dir() {
                match fs.commit_free(&src, &dst).await {
                    Ok(true) => {
                        return fs.remove(&src).await.map_err(|e| {
                            format!("renamed, but couldn't remove the old name {src}: {e}")
                        });
                    }
                    Ok(false) => {}
                    Err(_) if fs.lstat(&dst).await.is_ok() => {
                        return Err(format!("{dst} already exists; nothing was renamed"));
                    }
                    Err(_) => {} // no hard links on this file system
                }
            }
            if fs.lstat(&dst).await.is_ok() {
                return Err(format!("{dst} already exists; nothing was renamed"));
            }
            fs.rename(&src, &dst)
                .await
                .map_err(|e| format!("couldn't rename {src}: {e}"))
        }
        Op::Chmod { name, mode } => {
            let p = path(name)?;
            // Minor 7: SETSTAT follows links, so a link (or a file swapped for one) is refused.
            let m = fs.lstat(&p).await.map_err(|e| format!("{p}: {e}"))?;
            if m.is_symlink() {
                return Err(format!(
                    "{p} is a symbolic link; change the permissions of the file it points to instead"
                ));
            }
            fs.set_mode(&p, mode & 0o7777)
                .await
                .map_err(|e| format!("couldn't change permissions of {p}: {e}"))
        }
        Op::Delete { items, recursive } => {
            let targets: Vec<(String, &DeleteItem)> = items
                .iter()
                .map(|i| path(&i.name).map(|p| (p, i)))
                .collect::<Result<_, _>>()?;
            // Bound to what the confirmation showed: every item still exists and is still the kind it was shown as,
            // or nothing is deleted (a file replaced by a same-named folder is never deleted with its contents).
            for (p, item) in &targets {
                if let Some(why) = fs.fixed(p) {
                    return Err(format!("{p}: {why}; nothing was deleted"));
                }
                let m = fs
                    .lstat(p)
                    .await
                    .map_err(|e| format!("{p}: {e}; nothing was deleted"))?;
                if m.is_dir() != item.is_dir {
                    let now = if m.is_dir() {
                        "a folder"
                    } else {
                        "not a folder"
                    };
                    return Err(format!(
                        "{p} changed since it was selected (it is now {now}); nothing was deleted"
                    ));
                }
            }
            let folders: Vec<String> = items
                .iter()
                .filter(|i| i.is_dir)
                .map(|i| i.name.clone())
                .collect();
            if *recursive && !folders.is_empty() {
                let (count, truncated) = count_tree(fs, dir, &folders).await;
                let count = count + (items.len() - folders.len()) as u64;
                if truncated || count > MAX_DELETE_ENTRIES {
                    return Err(format!(
                        "more than {MAX_DELETE_ENTRIES} items ({count}+); nothing was deleted. Delete it from the terminal instead."
                    ));
                }
            }
            // M4: the cap is enforced while deleting too (a tree that grew after the count stops, and says so).
            let mut budget = MAX_DELETE_ENTRIES;
            let total = targets.len();
            for (done, (p, item)) in targets.iter().enumerate() {
                // Only an item shown as a folder is ever descended into.
                let deep = *recursive && item.is_dir;
                if let Err(e) = remove_tree(fs, p, deep, &mut budget).await {
                    return Err(if total > 1 {
                        format!("deleted {done} of {total}; stopped at {p}: {e}")
                    } else {
                        e
                    });
                }
            }
            Ok(())
        }
    }
}

/// Removes `path`: a file or symlink directly (the link, never its target); a folder only when `recursive`
/// (depth-first, bounded depth and count), else only if empty.
///
/// M4: right before reading or removing a folder it is checked again with `lstat` and its canonical path must still be
/// `path` (paths here are built from a canonical folder plus names), so a folder swapped for a link to elsewhere is
/// refused. SFTP v3 has no `openat`/`O_NOFOLLOW`, so a swap in the instant between that check and the server's own
/// `opendir` can't be excluded; the window is one round trip, not the whole delete.
async fn remove_tree<F: RemoteFs>(
    fs: &F,
    path: &str,
    recursive: bool,
    budget: &mut u64,
) -> Result<(), String> {
    // On the heap: how deep it goes is the server's choice.
    let mut open: Vec<Emptied> = Vec::new();
    let mut next = Some(path.to_string());
    loop {
        if let Some(path) = next.take()
            && let Some(folder) = enter(fs, path, recursive, open.len(), budget).await?
        {
            open.push(folder);
        }
        let Some(folder) = open.last_mut() else {
            return Ok(());
        };
        next = (folder.names).find_map(|name| join_remote(&folder.path, &name));
        if next.is_none()
            && let Some(folder) = open.pop()
        {
            leave(fs, folder, recursive).await?;
        }
    }
}

/// A folder that is being emptied: what is left in it to delete.
struct Emptied {
    path: String,
    names: std::vec::IntoIter<String>,
    not_shown: u64,
}

/// Deletes `path`, or lists it if it is a folder.
async fn enter<F: RemoteFs>(
    fs: &F,
    path: String,
    recursive: bool,
    depth: usize,
    budget: &mut u64,
) -> Result<Option<Emptied>, String> {
    if *budget == 0 {
        return Err(format!(
            "stopped after {MAX_DELETE_ENTRIES} items (the folder grew after it was counted); some items were deleted"
        ));
    }
    *budget -= 1;
    let m = (fs.lstat(&path).await).map_err(|e| format!("{path}: {e}"))?;
    if !m.is_dir() {
        return match fs.remove(&path).await {
            Ok(()) => Ok(None),
            Err(e) => Err(format!("couldn't delete {path}: {e}")),
        };
    }
    let mut folder = Emptied {
        path,
        names: Vec::new().into_iter(),
        not_shown: 0,
    };
    if recursive {
        let path = &folder.path;
        if depth >= MAX_DELETE_DEPTH {
            return Err(format!("{path} is nested too deeply; stopped"));
        }
        still_this_dir(fs, path).await?;
        let listed = fs.list(path).await.map_err(|e| format!("{path}: {e}"))?;
        folder.not_shown = listed.not_shown.entries;
        let most = usize::try_from(*budget).unwrap_or(usize::MAX);
        let names = listed.entries.into_iter().map(|e| e.name);
        let names: Vec<String> = names.take(most.saturating_add(1)).collect();
        still_this_dir(fs, path).await?;
        folder.names = names.into_iter();
    }
    Ok(Some(folder))
}

/// Removes a folder that is empty now.
async fn leave<F: RemoteFs>(fs: &F, folder: Emptied, recursive: bool) -> Result<(), String> {
    let Emptied {
        path, not_shown, ..
    } = folder;
    if recursive && fs.caps().implicit_folders && gone(fs, &path).await {
        return Ok(());
    }
    still_this_dir(fs, &path).await?;
    fs.rmdir(&path).await.map_err(|e| {
        if not_shown > 0 {
            format!(
                "couldn't delete folder {path}: {e} (the server listed {not_shown} entries MyXterm can't read; they are still there)"
            )
        } else {
            format!("couldn't delete folder {path}: {e} (is it empty?)")
        }
    })
}

/// See [`remove_tree`], M4.
async fn still_this_dir<F: RemoteFs>(fs: &F, path: &str) -> Result<(), String> {
    let m = fs.lstat(path).await.map_err(|e| format!("{path}: {e}"))?;
    let canon = (fs.canonicalize(path).await).map_err(|e| format!("{path}: {e}"))?;
    if !m.is_dir() || canon != path {
        return Err(format!(
            "{path} changed into a link while deleting; stopped without following it"
        ));
    }
    Ok(())
}

/// Where folders are only the common start of names: whether the last file took its folder with it. (A file of the
/// same name can come to light then; it wasn't what was to be deleted.)
async fn gone<F: RemoteFs>(fs: &F, dir: &str) -> bool {
    match fs.lstat(dir).await {
        Ok(m) => !m.is_dir(),
        Err(e) => e.kind == ErrorKind::NotFound,
    }
}

/// Entries under (and including) `names` in `dir`, counted without following symlinks; stops at
/// [`MAX_DELETE_ENTRIES`] + 1 (`truncated`).
async fn count_tree<F: RemoteFs>(fs: &F, dir: &str, names: &[String]) -> (u64, bool) {
    let mut count = 0u64;
    let mut stack: Vec<(String, usize)> = names
        .iter()
        .filter_map(|n| join_remote(dir, n))
        .map(|p| (p, 0))
        .collect();
    while let Some((path, depth)) = stack.pop() {
        count += 1;
        if count > MAX_DELETE_ENTRIES {
            return (count - 1, true);
        }
        let Ok(m) = fs.lstat(&path).await else {
            continue;
        };
        if m.is_dir()
            && depth < MAX_DELETE_DEPTH
            && let Ok(rd) = fs.list(&path).await
        {
            for e in rd.entries {
                // Every look is a request of its own there, and there are no links.
                if fs.caps().implicit_folders && !e.meta.is_dir() {
                    count += 1;
                    if count > MAX_DELETE_ENTRIES {
                        return (count - 1, true);
                    }
                } else if let Some(child) = join_remote(&path, &e.name) {
                    stack.push((child, depth + 1));
                }
            }
        }
    }
    (count, false)
}

async fn make_dir<F: RemoteFs>(fs: &F, dir: &str, name: &str) -> Result<(), String> {
    let name = name.trim();
    let target =
        join_remote(dir, name).ok_or_else(|| format!("“{name}” isn't a valid folder name"))?;
    if fs.exists(&target).await.unwrap_or(false) {
        return Err(format!("{target} already exists"));
    }
    fs.mkdir(&target)
        .await
        .map_err(|e| format!("couldn't create {target}: {e}"))
}

/// Directories first, then case-insensitive by name.
pub fn sort_entries(entries: &mut [FileEntry]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

/// Everything a transfer needs, shared by the transfer loop. `fs` is the remote back end (mechanism only); all the
/// policy below (temp names, conflicts, which commit, verification, cleanup) is written once against it.
struct Ctx<'a, F> {
    fs: &'a F,
    options: Options,
    notify: &'a (dyn Fn(Event) + Send + Sync),
    control: &'a Control,
    /// The source changed while it was read the first time, so it is read again now.
    again: bool,
    /// Pausing the queue holds it ([`Files::set_paused`]).
    holds: bool,
    /// The bytes come from another server, not from this computer.
    relayed: bool,
}

impl<F> Clone for Ctx<'_, F> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<F> Copy for Ctx<'_, F> {}

/// A finished, verified transfer.
struct Done {
    at: String,
    bytes: u64,
    verified: Verified,
    commit: Commit,
    /// The source as it was copied: a move removes it only while it is still exactly that.
    source: Seen,
    /// Edit transfers: the baseline to report (downloaded, or the new one after an edit upload).
    edit: Option<EditBaseline>,
    continued: Option<Continued>,
    /// See [`Event::TransferDone`].
    changed: bool,
}

/// Suffix of the temporary file a transfer writes before it is moved into place.
pub const PART_SUFFIX: &str = ".part";

/// A file name from the server, made safe for the local file system: never a path, never `.`/`..`; on Windows the
/// characters Windows forbids are replaced and reserved device names get a `_` prefix (REG-016, REG-023).
pub fn local_name(remote_name: &str) -> Option<String> {
    if remote_name.is_empty()
        || remote_name == "."
        || remote_name == ".."
        || remote_name.contains('/')
        || remote_name.contains('\0')
    {
        return None;
    }
    #[cfg(test)]
    if WINDOWS_NAMES.get() {
        return windows_safe_name(remote_name);
    }
    if !cfg!(windows) {
        return Some(remote_name.to_string());
    }
    windows_safe_name(remote_name)
}

/// A name Windows opens as a device instead of a file (`CON`, `NUL.txt`, `COM1`, `LPT³.log`, `CONIN$`...). Windows
/// matches on the part before the first dot, ignoring spaces at its end ("CON .txt" is the console), case-blind, and
/// the superscript digits ¹ ² ³ count as port digits.
pub fn windows_device_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let port = |p: &str| {
        stem.strip_prefix(p).is_some_and(|d| {
            let mut c = d.chars();
            matches!(
                (c.next(), c.next()),
                (Some('0'..='9' | '¹' | '²' | '³'), None)
            )
        })
    };
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || port("COM")
        || port("LPT")
}

/// The Windows rules of [`local_name`], testable on every platform.
fn windows_safe_name(name: &str) -> Option<String> {
    let mut s: String = name
        .chars()
        .map(|ch| match ch {
            '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 32 => '_',
            c => c,
        })
        .collect();
    // Windows drops trailing dots and spaces, which would silently change the name.
    let keep = s.trim_end_matches(['.', ' ']).len();
    if keep < s.len() {
        let n = s.len() - keep;
        s.truncate(keep);
        s.extend(std::iter::repeat_n('_', n));
    }
    if windows_device_name(&s) {
        s.insert(0, '_');
    }
    (!s.is_empty() && s != "." && s != "..").then_some(s)
}

/// `name`, or `name (1)`, `name (2)`… so a download never overwrites an existing local file.
pub fn unique_local(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if std::fs::symlink_metadata(&candidate).is_err() {
        return candidate;
    }
    (1..10_000)
        .map(|i| dir.join(numbered(name, i)))
        .find(|p| std::fs::symlink_metadata(p).is_err())
        .unwrap_or(candidate)
}

/// `report.txt` → `report (3).txt`; `.bashrc` → `.bashrc (3)`; `archive` → `archive (3)`.
pub fn numbered(name: &str, i: u32) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({i}).{ext}"),
        _ => format!("{name} ({i})"),
    }
}

fn mtime_secs(m: &std::fs::Metadata) -> Option<u32> {
    m.modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| u32::try_from(d.as_secs()).ok())
}

/// Copies `src` to `dst` in chunks, reporting progress at most every 200 ms; feeds `hasher` with exactly the bytes
/// written. `upload` says which side is the server (for messages).
///
/// Every single read and write is watched: a cancel is seen while it waits (not only between chunks), and one that
/// moves no byte for the stall limit fails the transfer naming the side that stopped. The back end is marked as
/// transferring meanwhile ([`RemoteFs::transferring`]): SFTP then lets a reply wait behind the data queued ahead of
/// it, and this watch is what bounds a dead peer.
#[allow(clippy::too_many_arguments)]
async fn pump<F: RemoteFs, R, W>(
    ctx: &Ctx<'_, F>,
    src: &mut R,
    dst: &mut W,
    id: u64,
    name: &str,
    total: u64,
    mut hasher: Option<&mut sha2::Sha256>,
    upload: bool,
) -> Result<u64, Stop>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    use sha2::Digest;
    let _transferring = Transferring::start(ctx.fs);
    #[cfg(test)]
    let _copy = tests::Copying::start(ctx.control);
    let stall = ctx.control.stall();
    let (reading, writing) = if upload && ctx.relayed {
        ("reading from the other server", "sending to the server")
    } else if upload {
        ("reading the local file", "sending to the server")
    } else {
        ("receiving from the server", "writing the local file")
    };
    let caps = ctx.fs.caps();
    // A staged upload takes a whole part before it takes more, which can last minutes on a slow link. Its client
    // watches the bytes on the wire itself.
    let write_stall = if upload && caps.staged_upload {
        Duration::MAX
    } else {
        stall
    };
    let holds = ctx.holds && caps.concurrent_ops && !caps.in_place_new;
    let mut buf = vec![0u8; CHUNK];
    let mut done = 0u64;
    let mut last = std::time::Instant::now();
    loop {
        // A server sends whole packets: a part of one would have to be asked for again.
        let most = match ctx.control.limiter() {
            Some(l) if upload && ctx.holds => l.piece(CHUNK),
            _ => CHUNK,
        };
        #[cfg(test)]
        if done > 0 && done >= ctx.control.pause_at.load(Ordering::Relaxed).max(1) {
            let at = ctx.control.pause_at.swap(0, Ordering::Relaxed);
            if at > 0 {
                ctx.control.set_paused(true);
                (ctx.notify)(Event::OperationFailed {
                    message: "test: paused".into(),
                });
            }
        }
        #[cfg(test)]
        if done > 0
            && (ctx.control.stalls)
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                .is_ok()
        {
            return Err(Stop::Stalled("test: stalled".into()));
        }
        if holds {
            ctx.control.hold(id).await;
        }
        if ctx.control.stopped(id) {
            return Err(Stop::Cancelled);
        }
        let n = match watched(ctx, id, stall, src.read(&mut buf[..most]), reading).await {
            Err(Stop::Failed(message)) if !upload => return Err(Stop::Cut(message)),
            r => r?,
        };
        if n == 0 {
            return Ok(done);
        }
        let mut at = 0;
        while at < n {
            let w = watched(ctx, id, write_stall, dst.write(&buf[at..n]), writing).await?;
            if w == 0 {
                return Err(format!("{writing} stopped: nothing more could be written").into());
            }
            at += w;
        }
        if let Some(h) = hasher.as_deref_mut() {
            h.update(&buf[..n]);
        }
        done += n as u64;
        #[cfg(test)]
        if let Some(f) = ctx.control.after_piece.get() {
            f(name, done);
        }
        if last.elapsed() > Duration::from_millis(200) {
            (ctx.notify)(Event::TransferProgress {
                id,
                name: name.to_string(),
                done,
                total,
            });
            last = std::time::Instant::now();
        }
        // A save from the editor doesn't stand in the queue, and somebody waits for it.
        if ctx.holds {
            ctx.control.pay(id, n).await;
        }
    }
}

/// Waits for one I/O step of transfer `id`: its result, or `Cancelled` as soon as the transfer is cancelled, or a
/// failure when it moved nothing for `limit` while `doing` (e.g. "sending to the server").
async fn watched<T>(
    ctx: &Ctx<'_, impl RemoteFs>,
    id: u64,
    limit: Duration,
    step: impl std::future::Future<Output = std::io::Result<T>>,
    doing: &str,
) -> Result<T, Stop> {
    tokio::select! {
        r = step => r.map_err(|e| {
            let e = e.to_string();
            let message = io_message(&e);
            if e == TIMED_OUT { Stop::Stalled(message) } else { Stop::Failed(message) }
        }),
        () = until_stopped(ctx.control, id) => Err(Stop::Cancelled),
        () = tokio::time::sleep(limit) => Err(Stop::Stalled(format!(
            "no data moved for {} s while {doing}; the transfer was stopped",
            limit.as_secs()
        ))),
    }
}

/// After the last byte of an upload was queued: waits until the server confirmed every write (SFTP drains its
/// writes in flight here, then syncs), cancellable and bounded like the data itself.
async fn drain<F: RemoteFs, W: tokio::io::AsyncWrite + Unpin>(
    ctx: &Ctx<'_, F>,
    dst: &mut W,
    id: u64,
) -> Result<(), Stop> {
    let _transferring = Transferring::start(ctx.fs);
    watched(
        ctx,
        id,
        SFTP_DRAIN_TIMEOUT,
        dst.flush(),
        "waiting for the server to confirm the written data",
    )
    .await
}

/// What the SFTP library says when a request got no answer in time.
const TIMED_OUT: &str = "Timeout";

/// The library's bare "Timeout" as a sentence.
fn io_message(message: &str) -> String {
    if message == TIMED_OUT {
        "the server didn't answer in time (request timed out)".into()
    } else {
        message.to_string()
    }
}

/// Marks a transfer as running on the back end for as long as it lives ([`RemoteFs::transferring`]); every way out
/// of a transfer (done, failed, cancelled, parked) drops it.
struct Transferring<'a, F: RemoteFs>(&'a F);

impl<'a, F: RemoteFs> Transferring<'a, F> {
    fn start(fs: &'a F) -> Self {
        fs.transferring(true);
        Transferring(fs)
    }
}

impl<F: RemoteFs> Drop for Transferring<'_, F> {
    fn drop(&mut self) {
        self.0.transferring(false);
    }
}

/// Resolves once transfer `id` is cancelled (checked every 200 ms, like the checksum wait).
async fn until_stopped(control: &Control, id: u64) {
    while !control.stopped(id) {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// SHA-256 of an open local file, read through that same handle from the start (B1: what was written, not whatever the
/// path names now). Streamed in chunks, cancellable.
async fn hash_handle<F>(
    ctx: &Ctx<'_, F>,
    f: &mut tokio::fs::File,
    id: u64,
) -> Result<String, Stop> {
    hash_handle_to(ctx, f, u64::MAX, id).await
}

/// The same of at most its first `most` bytes.
async fn hash_handle_to<F>(
    ctx: &Ctx<'_, F>,
    f: &mut tokio::fs::File,
    most: u64,
    id: u64,
) -> Result<String, Stop> {
    use sha2::Digest;
    use tokio::io::AsyncSeekExt;
    f.seek(std::io::SeekFrom::Start(0))
        .await
        .map_err(|e| e.to_string())?;
    let mut f = f.take(most);
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        if ctx.control.stopped(id) {
            return Err(Stop::Cancelled);
        }
        let n = f.read(&mut buf).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(hex(&h.finalize()));
        }
        h.update(&buf[..n]);
    }
}

/// The remote checksum command. It is a constant: the path is sent on stdin, never put into the command line, so no
/// quoting of untrusted names is needed and every login shell (sh, bash, zsh, fish, csh) passes it through unchanged
/// (no `'`, `\`, `!` inside). Exit status 127 means neither tool exists.
const HASH_SCRIPT: &str =
    r#"IFS= read -r p && { sha256sum -- "$p" 2>/dev/null || shasum -a 256 -- "$p"; }"#;

/// Gives the file named in the second line the extended attributes, the ACL and the SELinux label of the one in the first
/// line, as far as this account may, and says what is still missing in the words of `root::parse_kept`. Without the tools
/// to tell it says "cannot". Made for GNU's tools; on macOS and the BSDs it only compares.
const KEEP_SCRIPT: &str = concat!(
    "set -f; LC_ALL=C; export LC_ALL; IFS= read -r a && IFS= read -r b || exit 2; ",
    "one() { \"$@\" 2>/dev/null </dev/null; }; r=; ",
    "end() { if [ -n \"$r\" ]; then echo MYXKEEP1 lost$r; else echo MYXKEEP1 kept; fi; exit 0; }; ",
    "if [ -L \"$b\" ]; then echo MYXKEEP1 cannot; exit 0; fi; ",
    "[ -f \"$a\" ] && [ -f \"$b\" ] || { echo MYXKEEP1 cannot; exit 0; }; ",
    "case $(one uname) in ",
    "Darwin) x=$(one xattr \"$a\" | grep -v com.apple.provenance); y=$(one xattr \"$b\" | grep -v com.apple.provenance); ",
    "[ \"$x\" = \"$y\" ] || r=\"$r attributes\"; ",
    "x=$(one ls -lde \"$a\" | tail -n +2); y=$(one ls -lde \"$b\" | tail -n +2); [ \"$x\" = \"$y\" ] || r=\"$r acl\"; ",
    "[ \"$(one stat -f %l \"$a\")\" = 1 ] || r=\"$r links\"; end;; ",
    "*BSD) case $(one ls -ld \"$a\") in ??????????+*) r=\"$r acl\";; esac; ",
    "[ \"$(one stat -f %l \"$a\")\" = 1 ] || r=\"$r links\"; end;; esac; ",
    "case $(one cp --help) in *--attributes-only*) ;; *) echo MYXKEEP1 cannot; exit 0;; esac; ",
    "one cp --attributes-only --preserve=mode,xattr -- \"$a\" \"$b\" >/dev/null || r=\"$r attributes\"; ",
    "x=$(one stat -c %C -- \"$a\"); y=$(one stat -c %C -- \"$b\"); ",
    "[ \"$x\" = \"$y\" ] || { one chcon --reference=\"$a\" -- \"$b\" >/dev/null; ",
    "y=$(one stat -c %C -- \"$b\"); [ \"$x\" = \"$y\" ] || r=\"$r label\"; }; ",
    "x=$(one getfacl -cpn -- \"$a\"); y=$(one getfacl -cpn -- \"$b\"); [ \"$x\" = \"$y\" ] || r=\"$r acl\"; ",
    "[ \"$(one stat -c %h -- \"$a\")\" = 1 ] || r=\"$r links\"; end"
);

/// The same for the first bytes of a file: their number, then the path.
const HASH_FIRST_SCRIPT: &str = r#"IFS= read -r n && IFS= read -r p && head -c "$n" < "$p" | { sha256sum 2>/dev/null || shasum -a 256; }"#;

fn sha256_of_nothing() -> String {
    use sha2::Digest;
    hex(&sha2::Sha256::digest([]))
}

/// SHA-256 of a remote file, computed on the server (SFTP: through the terminal's connection). `Err` means cancelled.
async fn hash_remote<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    path: &str,
    size: u64,
    id: u64,
) -> Result<Result<String, NoHash>, Stop> {
    match ctx.fs.hash(path, hash_limit(size)) {
        Ok(run) => wait_hash(ctx, run, id).await,
        Err(no) => Ok(Err(no)),
    }
}

/// How long the server may take to hash a file of `size`: generous for big files (it reads the whole file), bounded so
/// a stuck server can't hold the queue forever.
fn hash_limit(size: u64) -> Duration {
    Duration::from_secs(30 + size / 50_000_000).min(Duration::from_secs(1800))
}

/// Waits for a started remote checksum, stopped on cancel. `Err` means cancelled.
async fn wait_hash<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    run: impl std::future::Future<Output = Result<String, NoHash>>,
    id: u64,
) -> Result<Result<String, NoHash>, Stop> {
    let cancelled = async {
        while !ctx.control.stopped(id) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    tokio::select! {
        r = run => Ok(r),
        _ = cancelled => Err(Stop::Cancelled),
    }
}

/// The hash from `sha256sum`/`shasum` output: the first line that starts with 64 hex digits and a space (a login
/// banner or greeting printed before it is skipped).
fn parse_sha256(out: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(out).ok()?;
    text.lines().find_map(|line| {
        let line = line.strip_prefix('\\').unwrap_or(line);
        let word = line.get(..64)?;
        let next = line[64..].chars().next();
        (word.bytes().all(|b| b.is_ascii_hexdigit()) && matches!(next, Some(' ' | '\t') | None))
            .then(|| word.to_ascii_lowercase())
    })
}

/// Checksum step shared by both directions: `local` is the local hash (when checksums are on), `remote` the remote
/// file to hash. A mismatch is a failure, never a success.
async fn verify_checksum<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    local: Option<String>,
    remote: &str,
    size: u64,
    id: u64,
) -> Result<Verified, Stop> {
    let Some(local) = local else {
        return Ok(Verified::Size {
            checksum_unavailable: None,
        });
    };
    judge(local, hash_remote(ctx, remote, size, id).await?)
}

/// The verdict on a local hash and the server's answer: a mismatch is a failure, never a success; a server that
/// couldn't hash leaves "size verified" with the reason.
fn judge(local: String, remote: Result<String, NoHash>) -> Result<Verified, Stop> {
    match remote {
        Ok(theirs) if theirs == local => Ok(Verified::Sha256(local)),
        Ok(theirs) => Err(Stop::Failed(format!(
            "checksum mismatch: local {local}, server {theirs}; the transfer is not trusted"
        ))),
        Err(NoHash::Unavailable(reason) | NoHash::ThisFile(reason)) => Ok(Verified::Size {
            checksum_unavailable: Some(reason),
        }),
    }
}

/// 96 random bits as hex, for temporary names nobody else can predict or share (B1).
fn random_tag() -> String {
    random_hex::<12>()
}

/// `N` random bytes as hex.
fn random_hex<const N: usize>() -> String {
    let mut b = [0u8; N];
    if getrandom::fill(&mut b).is_err() {
        // Uniqueness still holds (exclusive create + retry); only unpredictability is lost.
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
            .to_le_bytes();
        for (i, x) in b.iter_mut().enumerate() {
            *x = t[i % t.len()];
        }
    }
    hex(&b)
}

/// `.name.myxterm-<random>.part`: hidden, per transfer, never shared with another transfer (B1).
fn part_name(name: &str) -> String {
    format!(".{name}.myxterm-{}{PART_SUFFIX}", random_tag())
}

/// Whether `name` is that of a temporary folder an upload of many small files works in ([`batch`]). It stays behind
/// only when the connection was lost.
pub fn is_staging_name(name: &str) -> bool {
    name.starts_with(".tar.myxterm-") && name.ends_with(PART_SUFFIX) && is_temp_name(name)
}

/// Whether `name` looks like a MyXterm temporary (`.x.myxterm-<hex>.part`) or set-aside (`.x.myxterm-<hex>.old`)
/// file. Such files are never removed automatically by a new transfer; this is for listing them.
pub fn is_temp_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('.') else {
        return false;
    };
    let Some(stem) = rest
        .strip_suffix(PART_SUFFIX)
        .or_else(|| rest.strip_suffix(".old"))
    else {
        return false;
    };
    // 96-bit tags (SFTP, local) and 128-bit tags (FTP, no exclusive create).
    stem.rsplit_once(".myxterm-").is_some_and(|(base, tag)| {
        !base.is_empty()
            && (tag.len() == 24 || tag.len() == 32)
            && tag.bytes().all(|b| b.is_ascii_hexdigit())
    })
}

/// Identity of an open local file, to check that a path still names the file this transfer wrote (B1).
#[cfg(unix)]
type FileId = (u64, u64);
/// Windows: stable `std` exposes no file identity (`file_index` is unstable, and creation times survive "file
/// tunneling" when a name is recreated), so there is no identity check there; the exclusive create of a random temp
/// name is the protection. This type always compares equal and says so, instead of a unit value.
#[cfg(not(unix))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileId;

#[cfg(unix)]
fn file_id(m: &std::fs::Metadata) -> FileId {
    use std::os::unix::fs::MetadataExt;
    (m.dev(), m.ino())
}
#[cfg(not(unix))]
fn file_id(_: &std::fs::Metadata) -> FileId {
    FileId
}

/// True when `path` (not following links) is still the file with identity `id`.
async fn still_ours(path: &Path, id: FileId) -> bool {
    match tokio::fs::symlink_metadata(path).await {
        Ok(m) => m.file_type().is_file() && file_id(&m) == id,
        Err(_) => false,
    }
}

/// Creates this transfer's own temporary file in `dir`: a fresh random name, exclusive create, mode 0600 on Unix
/// (a private file is never world-readable while in flight, M3). A collision is retried with a new name; an existing
/// file is never deleted (B1).
async fn create_local_part(dir: &Path, name: &str) -> Result<(PathBuf, tokio::fs::File), String> {
    let mut last = String::new();
    for _ in 0..8 {
        let part = dir.join(part_name(name));
        let mut o = tokio::fs::OpenOptions::new();
        o.read(true).write(true).create_new(true);
        #[cfg(unix)]
        o.mode(0o600);
        match o.open(&part).await {
            Ok(f) => return Ok((part, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => last = format!("{}: {e}", part.display()),
        }
    }
    Err(if last.is_empty() {
        format!("couldn't create a temporary file in {}", dir.display())
    } else {
        last
    })
}

/// Remote counterpart: a fresh random name opened `CREATE | EXCLUDE` (no TRUNCATE: on a server that ignored EXCLUDE a
/// planted file must not be emptied), then checked to be a regular, empty file. Nothing existing is ever deleted.
async fn create_remote_part<F: RemoteFs>(
    fs: &F,
    dir: &str,
    name: &str,
) -> Result<(String, F::Handle), String> {
    if !fs.caps().exclusive_create {
        return create_remote_part_probed(fs, dir, name).await;
    }
    let mut last = String::new();
    for _ in 0..8 {
        let part = join_remote(dir, &part_name(name)).ok_or("invalid file name")?;
        if fs.lstat(&part).await.is_ok() {
            continue; // taken (astronomically unlikely): another random name
        }
        match fs.create_temp(&part).await {
            Ok(f) => {
                return match fs.lstat(&part).await {
                    Ok(m) if m.is_regular() && m.size.unwrap_or(0) == 0 => Ok((part, f)),
                    _ => Err(format!(
                        "{part} isn't the new empty file that was just created; stopped without touching it"
                    )),
                };
            }
            Err(e) => last = format!("couldn't create {part}: {e}"),
        }
    }
    Err(last)
}

/// Without exclusive create (FTP): a 128-bit random name, probed free right before the upload starts. Only a "not
/// found" answer counts as free, never "couldn't check". There is no O_EXCL, so the name's unpredictability is the
/// protection (R1 Q1: "practically equal"); the file is checked by name once written.
async fn create_remote_part_probed<F: RemoteFs>(
    fs: &F,
    dir: &str,
    name: &str,
) -> Result<(String, F::Handle), String> {
    let mut last = String::new();
    for _ in 0..8 {
        let tagged = format!(".{name}.myxterm-{}{PART_SUFFIX}", random_hex::<16>());
        let part = join_remote(dir, &tagged).ok_or("invalid file name")?;
        match fs.lstat(&part).await {
            Ok(_) => continue,
            Err(e) if e.kind == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("couldn't check {part}: {e}")),
        }
        match fs.create_temp(&part).await {
            Ok(f) => return Ok((part, f)),
            Err(e) => last = format!("couldn't create {part}: {e}"),
        }
    }
    Err(last)
}

/// What happens to an existing target.
#[derive(Debug, PartialEq, Eq)]
enum Resolved {
    Overwrite,
    Rename,
    Skip(String),
}

/// The two sides of a conflict: the file being sent and the one already there.
#[derive(Debug, Clone, Copy)]
struct Sides {
    source: Seen,
    existing: Seen,
    /// See [`Event::Conflict`].
    two_steps: bool,
}

/// Applies the conflict policy to an existing target. `answer` is the user's reply when this transfer was parked and
/// re-run. With Ask and no answer it emits [`Event::Conflict`] and returns [`Stop::Park`]: the transfer waits aside
/// and the queue keeps moving (M7).
fn decide<F>(
    ctx: &Ctx<'_, F>,
    id: u64,
    name: &str,
    upload: bool,
    target: &str,
    sides: Sides,
    answer: Option<Given>,
) -> Result<Resolved, Stop> {
    let policy = match answer {
        // M1: the answer covers the file the question showed; if it has changed since, ask again.
        Some((choice, shown)) if shown == sides.existing => choice.into(),
        _ => ctx.control.policy_for(id),
    };
    if policy == ConflictPolicy::Ask {
        let (local, remote) = if upload {
            (sides.source, sides.existing)
        } else {
            (sides.existing, sides.source)
        };
        ctx.control.set_asked(id, true);
        (ctx.notify)(Event::Conflict {
            id,
            name: name.to_string(),
            upload,
            target: target.to_string(),
            local_size: local.size,
            local_mtime: local.mtime,
            remote_size: remote.size,
            remote_mtime: remote.mtime,
            folder: ctx.control.parent_of(id),
            two_steps: sides.two_steps,
        });
        return Err(Stop::Park(sides.existing));
    }
    Ok(match policy {
        ConflictPolicy::Overwrite => Resolved::Overwrite,
        ConflictPolicy::Rename => Resolved::Rename,
        ConflictPolicy::Skip | ConflictPolicy::Ask => Resolved::Skip("it already exists".into()),
        ConflictPolicy::NewerOnly => match (sides.source.mtime, sides.existing.mtime) {
            (Some(new), Some(old)) if new > old => Resolved::Overwrite,
            (Some(_), Some(_)) => Resolved::Skip("the existing file is as new or newer".into()),
            _ => Resolved::Skip("the dates can't be compared, so nothing was replaced".into()),
        },
    })
}

/// The first free `name (N).ext` in a remote folder.
async fn unique_remote<F: RemoteFs>(fs: &F, dir: &str, name: &str) -> Result<String, String> {
    for i in 1..1000 {
        let candidate =
            join_remote(dir, &numbered(name, i)).ok_or_else(|| "invalid file name".to_string())?;
        if fs.lstat(&candidate).await.is_err() {
            return Ok(candidate);
        }
    }
    Err(format!("no free name for {name} in {dir}"))
}

/// What the user approved for the target: `None` = it was free; `Some` = replace exactly that file.
type Approved = Option<Seen>;

/// The state of a target right now, for [`Approved`] comparisons.
fn same_state(now: Option<Seen>, approved: Approved) -> bool {
    now == approved
}

/// Moves `part` onto the free name `to`: a hard link, which fails rather than clobber a file that appeared meanwhile
/// (with a checked rename for file systems without hard links). `AlreadyExists`: the name is taken.
fn place_new(part: &Path, to: &Path) -> std::io::Result<()> {
    match std::fs::hard_link(part, to) {
        Ok(()) => {
            let _ = std::fs::remove_file(part);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
        Err(_) if std::fs::symlink_metadata(to).is_ok() => {
            Err(std::io::ErrorKind::AlreadyExists.into())
        }
        Err(_) => std::fs::rename(part, to),
    }
}

/// Moves a finished local temporary file into place. `replace` = the user chose to overwrite `final_path`: an atomic
/// rename. Otherwise [`place_new`]. The folder entry is synced afterwards (Unix).
async fn commit_local(part: &Path, final_path: &Path, replace: bool) -> Result<(), CommitError> {
    let appeared = || {
        CommitError::appeared(format!(
            "{} appeared while downloading; it was not overwritten",
            final_path.display()
        ))
    };
    if replace {
        tokio::fs::rename(part, final_path)
            .await
            .map_err(|e| format!("{}: {e}", final_path.display()))?;
    } else {
        let (from, to) = (part.to_path_buf(), final_path.to_path_buf());
        let placed = tokio::task::spawn_blocking(move || place_new(&from, &to))
            .await
            .map_err(|e| e.to_string())?;
        match placed {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(appeared()),
            Err(e) => return Err(format!("{}: {e}", final_path.display()).into()),
        }
    }
    #[cfg(unix)]
    if let Some(dir) = final_path.parent()
        && let Ok(d) = tokio::fs::File::open(dir).await
    {
        let _ = d.sync_all().await;
    }
    Ok(())
}

/// A failed commit, and whether the temporary file must survive it (it may be the only copy of the data, M2).
#[derive(Debug)]
struct CommitError {
    message: String,
    keep_part: bool,
    /// The free name was taken in the meantime (nothing was replaced): the caller decides again.
    appeared: bool,
    /// The server can't rename at all: only an explicitly chosen in-place write onto this target can upload (B6).
    direct: Option<String>,
    /// It takes two steps here, and the caller didn't want that: nothing was replaced.
    two_steps: bool,
}

impl CommitError {
    fn appeared(message: String) -> CommitError {
        CommitError {
            message,
            keep_part: false,
            appeared: true,
            direct: None,
            two_steps: false,
        }
    }

    fn needs_direct(target: &str, message: String) -> CommitError {
        CommitError {
            message,
            keep_part: false,
            appeared: false,
            direct: Some(target.to_string()),
            two_steps: false,
        }
    }
}

impl From<String> for CommitError {
    fn from(message: String) -> CommitError {
        CommitError {
            message,
            keep_part: false,
            appeared: false,
            direct: None,
            two_steps: false,
        }
    }
}

impl From<CommitError> for Stop {
    fn from(e: CommitError) -> Stop {
        if let Some(target) = e.direct {
            Stop::NeedsDirect {
                target,
                reason: e.message,
            }
        } else if e.keep_part {
            Stop::FailedKeep(e.message)
        } else {
            Stop::Failed(e.message)
        }
    }
}

/// Moves a finished remote temporary file into place (see [`Commit`]). `begin` hears of each step right before it: what is
/// at `target` is certain again only when that has ended. It may refuse one ([`CommitError::two_steps`]).
async fn commit_remote<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    part: &str,
    target: &str,
    replace: bool,
    begin: &dyn Fn(EditStep) -> TwoSteps,
) -> Result<Commit, CommitError> {
    let fs = ctx.fs;
    let caps = fs.caps();
    begin(EditStep::Replace);
    if !replace {
        if ctx.options.hardlink && caps.noclobber_commit == NoclobberCommit::Link {
            match fs.commit_free(part, target).await {
                Ok(true) => {
                    let _ = fs.remove(part).await;
                    return Ok(Commit::Link);
                }
                Ok(false) => {} // the server doesn't offer it
                Err(_) => {
                    if fs.lstat(target).await.is_ok() {
                        return Err(CommitError::appeared(format!(
                            "{target} appeared during the upload; it was not replaced"
                        )));
                    }
                    // A file system without hard links: fall through to the checked rename.
                }
            }
        }
        if caps.lstat {
            if fs.lstat(target).await.is_ok() {
                return Err(CommitError::appeared(format!(
                    "{target} appeared during the upload; it was not replaced"
                )));
            }
        } else {
            // Without lstat (FTP) only "not found" means free; "couldn't check" never does.
            match fs.lstat(target).await {
                Ok(_) => {
                    return Err(CommitError::appeared(format!(
                        "{target} appeared during the upload; it was not replaced"
                    )));
                }
                Err(e) if e.kind == ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(format!(
                        "couldn't check {target} before moving the upload into place: {e}"
                    )
                    .into());
                }
            }
        }
        if let Err(e) = fs.rename(part, target).await {
            let message = format!("couldn't move the upload into place at {target}: {e}");
            return Err(if e.kind == ErrorKind::Unsupported {
                CommitError::needs_direct(target, message)
            } else {
                message.into()
            });
        }
        return Ok(Commit::Rename);
    }
    if !caps.atomic_replace {
        // One rename over the old file where the server allows it (not claimed atomic).
        match fs.commit_replace(part, target).await {
            Ok(true) => return Ok(Commit::RenameOver),
            Ok(false) => {} // refused over an existing file: the old one is put aside instead
            Err(e) if e.kind == ErrorKind::Unsupported => {
                return Err(CommitError::needs_direct(
                    target,
                    format!("couldn't replace {target}: {e}"),
                ));
            }
            Err(e) => return Err(format!("couldn't replace {target}: {e}").into()),
        }
    }
    if ctx.options.posix_rename && caps.atomic_replace {
        match fs.commit_replace(part, target).await {
            Ok(true) => return Ok(Commit::PosixRename),
            Ok(false) => {}
            Err(e) => return Err(format!("couldn't replace {target}: {e}").into()),
        }
    }
    if fs.as_root().is_some() {
        // Not in two steps: a connection lost between them leaves no `/etc/passwd`.
        return Err(format!(
            "this server can't replace {target} in one step; nothing was replaced"
        )
        .into());
    }
    // No posix-rename: move the old file aside under a unique name, rename the new one in, then delete the old one.
    let dir = parent_remote(target);
    let aside = join_remote(
        &dir,
        &format!(".{}.myxterm-{}.old", basename(target), random_tag()),
    )
    .ok_or_else(|| format!("{target}: invalid name"))?;
    if fs.lstat(&aside).await.is_ok() {
        return Err(format!("{aside} exists; nothing was replaced").into());
    }
    let left = match begin(EditStep::Aside(aside.clone())) {
        TwoSteps::No => {
            return Err(CommitError {
                two_steps: true,
                ..CommitError::from(format!(
                    "this server can't replace {target} in one step; nothing was replaced"
                ))
            });
        }
        TwoSteps::Watched => None,
        TwoSteps::Look => Some(Stranded {
            path: aside.clone(),
            owner: None,
            what: Rest::Replaced {
                target: target.to_string(),
                part: part.to_string(),
                size: fs.lstat(part).await.ok().and_then(|m| m.size),
                told: false,
            },
        }),
    };
    // Known before the first step, so that the next connection looks when this one ends in between.
    if let Some(l) = &left {
        ctx.control.strand(l.clone());
    }
    let settled = || {
        if let Some((l, k)) = left.as_ref().zip(ctx.control.kept()) {
            k.settled(l);
        }
    };
    // Whatever became of them: said by name, and the upload is kept (it may be the only copy of the new data).
    let unsure = |why: String| {
        settled();
        if let Some(Stranded {
            what: Rest::Replaced {
                target, part, size, ..
            },
            ..
        }) = &left
        {
            ctx.control.strand(Stranded {
                path: aside.clone(),
                owner: None,
                what: Rest::Replaced {
                    target: target.clone(),
                    part: part.clone(),
                    size: *size,
                    told: true,
                },
            });
        }
        CommitError {
            keep_part: true,
            ..CommitError::from(format!(
                "{why}. {target} may be missing now: then the old file is at {aside} and the upload at {part}; \
                 nothing was deleted"
            ))
        }
    };
    if let Err(e) = fs.rename(target, &aside).await {
        let why = format!("couldn't move {target} aside: {e}");
        // An error can also be an answer that didn't come: only a file that is still there says that nothing happened.
        return Err(match fs.exists(target).await {
            Ok(true) => {
                settled();
                format!("{why}; nothing was replaced").into()
            }
            _ => unsure(why),
        });
    }
    #[cfg(test)]
    let second: Result<(), String> = if ctx.options.fail.second_rename {
        Err("injected failure".into())
    } else {
        fs.rename(part, target).await.map_err(|e| e.to_string())
    };
    #[cfg(not(test))]
    let second: Result<(), String> = fs.rename(part, target).await.map_err(|e| e.to_string());
    match second {
        Ok(()) => {
            // Before the old one goes: the new one is there.
            match fs.exists(target).await {
                Ok(true) => {
                    let _ = fs.remove(&aside).await;
                    settled();
                }
                Ok(false) => {
                    return Err(unsure(format!(
                        "{target} isn't there after it was replaced"
                    )));
                }
                // It was moved there; the next connection looks and removes the old one.
                Err(_) => {}
            }
            Ok(Commit::ReplaceFallback)
        }
        Err(e) => {
            #[cfg(test)]
            let restored: Result<(), String> = if ctx.options.fail.restore {
                Err("injected failure".into())
            } else {
                fs.rename(&aside, target).await.map_err(|e| e.to_string())
            };
            #[cfg(not(test))]
            let restored: Result<(), String> =
                fs.rename(&aside, target).await.map_err(|e| e.to_string());
            match restored {
                Ok(()) => {
                    settled();
                    Err(
                        format!("couldn't replace {target}: {e}; the old file is back in place")
                            .into(),
                    )
                }
                // M2: the real state.
                Err(e2) => Err(unsure(format!(
                    "couldn't replace {target}: {e}; putting the old file back failed too ({e2})"
                ))),
            }
        }
    }
}

/// What the caller of [`commit_remote`] says to a replacement in two steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TwoSteps {
    /// Not without asking.
    No,
    /// It was agreed to, and the caller looks at the file itself after a loss.
    Watched,
    /// The next connection of the tab looks at the file after a loss ([`sweep`]).
    Look,
}

/// Whether a file there is replaced in one step, as far as that is known.
async fn replaces_at_once<F: RemoteFs>(ctx: &Ctx<'_, F>) -> bool {
    ctx.options.posix_rename && ctx.fs.replaces_at_once().await
}

/// A remote target as it is now, for comparing with what the user approved.
async fn remote_state<F: RemoteFs>(fs: &F, target: &str) -> Option<Seen> {
    fs.lstat(target).await.ok().map(|m| m.seen())
}

/// A local target as it is now (not following links).
async fn local_state(path: &Path) -> Option<Seen> {
    tokio::fs::symlink_metadata(path)
        .await
        .ok()
        .map(|m| Seen::new(m.len(), mtime_secs(&m)))
}

/// The mode for a downloaded file: the server's permission bits as if under umask 022 (`0600` stays `0600`, `0666`
/// becomes `0644`). The real umask isn't read (no libc); 022 is the common default.
#[cfg(unix)]
fn local_mode(remote: Option<u32>) -> u32 {
    remote.map_or(0o644, |m| m & 0o777 & !0o022)
}

/// What a download belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownloadKind {
    /// A file on its own: what an interrupted copy received is kept for the next try, where [`Files::set_kept`] says.
    File,
    /// A file that is moved. The list offers no second try of a move, so nothing is kept.
    Moved,
    /// A file of a folder transfer: links are never followed, neither the source nor an existing target.
    InFolder,
}

async fn download<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    remote: &str,
    local_dir: &Path,
    id: u64,
    name: &str,
    answer: Option<Given>,
    kind: DownloadKind,
) -> Result<Done, Stop> {
    let mut ctx = *ctx;
    let mut over = false;
    loop {
        let mut end = fetch(&ctx, remote, local_dir, id, name, answer, kind).await;
        match &mut end {
            // The part is gone, so this one starts from zero.
            Err(Stop::StartOver(_)) if !over => over = true,
            Err(Stop::Changed(_)) if !ctx.again => (ctx.again, over) = (true, true),
            Ok(done) if over => {
                done.continued = Some(Continued::StartedOver);
                return end;
            }
            _ => return end,
        }
    }
}

/// What the server's checksum said of what was just written here.
enum Compared {
    Same(String),
    Differs { ours: String, theirs: String },
    Not(String),
}

/// Compares the file that was just written with the one on the server, or with its `first` bytes.
async fn compare<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    dst: &mut tokio::fs::File,
    remote: &str,
    first: Option<u64>,
    total: u64,
    id: u64,
) -> Result<Compared, Stop> {
    let limit = hash_limit(total);
    // Known before anything runs (SFTP-only account): no point reading the local file again.
    let not = |(NoHash::Unavailable(why) | NoHash::ThisFile(why))| Ok(Compared::Not(why));
    let (ours, theirs) = match first {
        Some(n) => match ctx.fs.hash_first(remote, n, limit) {
            Err(no) => return not(no),
            Ok(run) => tokio::try_join!(hash_handle(ctx, dst, id), wait_hash(ctx, run, id))?,
        },
        None => match ctx.fs.hash(remote, limit) {
            Err(no) => return not(no),
            Ok(run) => tokio::try_join!(hash_handle(ctx, dst, id), wait_hash(ctx, run, id))?,
        },
    };
    match theirs {
        Ok(theirs) if theirs == ours => Ok(Compared::Same(ours)),
        Ok(theirs) => Ok(Compared::Differs { ours, theirs }),
        Err(no) => not(no),
    }
}

const CHANGED_THERE: &str = "the file kept changing on the server while it was copied; not saved";
const CHANGED_HERE: &str = "the local file kept changing while it was copied; nothing was replaced";

fn same_name(path: &Path) -> Stop {
    Stop::Failed(format!(
        "another file of this transfer was just saved as {}: this computer takes both for the same name; not copied, the original is untouched",
        path.display()
    ))
}

async fn fetch<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    remote: &str,
    local_dir: &Path,
    id: u64,
    name: &str,
    answer: Option<Given>,
    kind: DownloadKind,
) -> Result<Done, Stop> {
    let fs = ctx.fs;
    let strict = kind == DownloadKind::InFolder;
    let kept = (ctx.control.kept()).filter(|_| kind == DownloadKind::File && fs.caps().read_from);
    let local = local_name(name).ok_or("invalid file name")?;
    let meta: Meta = if strict {
        let m = fs.lstat(remote).await.map_err(not_yet)?;
        if !m.is_regular() {
            return Err(format!("{remote} is no longer a regular file; not copied").into());
        }
        m
    } else {
        fs.stat(remote).await.map_err(not_yet)?
    };
    if meta.is_dir() {
        return Err("a folder is copied as a folder transfer, not as a file".into());
    }
    let total = meta.size.unwrap_or(0);
    let mut final_path = local_dir.join(&local);
    let mut renamed = false;
    let mut replace = false;
    let mut approved: Approved = None;
    if let Ok(mut existing) = tokio::fs::symlink_metadata(&final_path).await {
        if strict && existing.file_type().is_symlink() {
            return Err(format!(
                "{} is a link; not replaced inside a folder copy",
                final_path.display()
            )
            .into());
        }
        // M3: a symlink is not severed: the file it points to is the one replaced (or the transfer refuses).
        if existing.file_type().is_symlink() {
            let real = tokio::fs::canonicalize(&final_path).await.map_err(|_| {
                format!(
                    "{} is a link to a missing file; not replaced",
                    final_path.display()
                )
            })?;
            existing = tokio::fs::symlink_metadata(&real)
                .await
                .map_err(|e| e.to_string())?;
            final_path = real;
        }
        if existing.is_dir() {
            return Err(format!(
                "a folder named {local} is already in {}",
                local_dir.display()
            )
            .into());
        }
        let sides = Sides {
            source: meta.seen(),
            existing: Seen::new(existing.len(), mtime_secs(&existing)),
            two_steps: false,
        };
        let shown = final_path.display().to_string();
        match decide(ctx, id, name, false, &shown, sides, answer)? {
            Resolved::Overwrite if ctx.control.saved_by_another(id, &final_path, remote).await => {
                return Err(same_name(&final_path));
            }
            Resolved::Overwrite => {
                replace = true;
                approved = Some(sides.existing);
            }
            Resolved::Rename => {
                final_path = unique_local(local_dir, &local);
                renamed = true;
            }
            Resolved::Skip(why) => return Err(Stop::Skipped(why)),
        }
    }
    let dir = final_path
        .parent()
        .map_or_else(|| local_dir.to_path_buf(), Path::to_path_buf);
    let version = (total, meta.mtime);
    let mut src = None;
    let mut begun = None;
    let taken = (kept.as_ref()).map_or(Taken::Nothing, |k| k.take(remote, &dir, version));
    if let Taken::Changed = taken {
        ctx.control.note_changed(id);
    }
    if let Taken::Part(p) = taken {
        match fs.open_read_from(remote, p.received).await {
            Ok(r) => {
                begun = p.reopen();
                src = begun.is_some().then_some(r);
            }
            Err(e) => {
                if let Some(k) = &kept {
                    k.put(p);
                }
                return Err(not_yet(e));
            }
        }
    }
    let mut src = match src {
        Some(r) => r,
        None => (fs.open_exact(remote, meta.version.as_deref()).await).map_err(not_yet)?,
    };
    fs.pace(&mut src, ctx.control.shared_limiter());
    let (part, mut dst, ident, from) = match begun {
        Some((part, dst, ident, from)) => (part, dst, Ok(ident), from),
        None => {
            let (part, dst) = create_local_part(&dir, &local).await?;
            let ident = dst.metadata().await.map(|m| file_id(&m));
            (part, dst, ident.map_err(|e| e.to_string()), 0)
        }
    };
    let result: Result<(Verified, bool), Stop> = async {
        let ident = ident.clone()?;
        // The server's checksum of the whole file, computed while the rest arrives (continued downloads only).
        let mut theirs = None;
        // Never more than one byte past the reported size reaches the disk (a server, or an SCP device whose second
        // answer differs from the first, can't fill the local disk).
        let done = {
            let mut capped = (&mut src).take((total - from).saturating_add(1));
            if from == 0 {
                pump(ctx, &mut capped, &mut dst, id, name, total, None, false).await?
            } else {
                let whole = |e: Event| {
                    (ctx.notify)(match e {
                        Event::TransferProgress {
                            id,
                            name,
                            done,
                            total,
                        } => Event::TransferProgress {
                            id,
                            name,
                            done: from + done,
                            total,
                        },
                        e => e,
                    })
                };
                let ctx = &Ctx {
                    notify: &whole,
                    ..*ctx
                };
                let check = async {
                    match fs.hash(remote, hash_limit(total)) {
                        Ok(run) => match wait_hash(ctx, run, id).await? {
                            Err(NoHash::Unavailable(why)) => Err(Stop::StartOver(why)),
                            // Receiving the rest would be for nothing, unless the link went and took the command along.
                            Err(NoHash::ThisFile(why)) if fs.stat(remote).await.is_ok() => {
                                Err(Stop::StartOver(why))
                            }
                            r => Ok(r.ok()),
                        },
                        Err(NoHash::Unavailable(why) | NoHash::ThisFile(why)) => {
                            Err(Stop::StartOver(why))
                        }
                    }
                };
                let copy = pump(ctx, &mut capped, &mut dst, id, name, total, None, false);
                let (rest, hash) = tokio::try_join!(copy, check)?;
                theirs = hash;
                from + rest
            }
        };
        // Every byte that was asked for is here. The reader goes first where more was sent: FTP can't ask anything
        // before that.
        let ended = if done > total {
            drop(src);
            Ok(())
        } else {
            fs.finish_read(&mut src).await
        };
        dst.flush().await.map_err(|e| e.to_string())?;
        // The file must not have changed on the server while it was read.
        let after = match fs.stat(remote).await {
            Ok(m) => m.seen(),
            Err(_) if matches!(fs.exists(remote).await, Ok(false)) => {
                return Err(
                    "the file was deleted on the server while it was copied; not saved".into(),
                );
            }
            Err(e) => return Err(Stop::Cut(ended.err().map_or(e.message, |e| e.to_string()))),
        };
        let changed = || {
            if from > 0 {
                Stop::StartOver("the file changed on the server".into())
            } else {
                Stop::Changed(CHANGED_THERE.into())
            }
        };
        let mut grown = match meta.seen().since(after) {
            Since::Same => false,
            Since::Grown if done >= total && from == 0 => true,
            _ => return Err(changed()),
        };
        if grown {
            // What was there when the copy began.
            dst.set_len(total).await.map_err(|e| e.to_string())?;
        } else if done > total {
            return Err(if total == 0 {
                "the server reported 0 bytes but sent data (a special file?); not saved".into()
            } else {
                format!("the server sent more than the {total} bytes it reported; not saved").into()
            });
        }
        if !grown {
            ended.map_err(|e| e.to_string())?;
        }
        if !grown && done != total {
            return Err(format!("size mismatch: got {done} bytes, server reports {total}").into());
        }
        // Keep the server's modification time (unless the user wants the download's), then make the data durable before it is moved into place.
        let file = dst
            .try_clone()
            .await
            .map_err(|e| e.to_string())?
            .into_std()
            .await;
        let mtime = meta
            .mtime
            .filter(|_| ctx.control.keep_dates.load(Ordering::Relaxed));
        tokio::task::spawn_blocking(move || {
            if let Some(m) = mtime {
                let _ = file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(m.into()));
            }
            file.sync_all()
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
        // B1: hash what this transfer wrote, through its own handle. The server hashes its copy at the same time
        // (its own channel or process): the two full reads overlap instead of adding up. The first failure or a
        // cancel stops both.
        let verified = if from > 0 {
            // Whatever the setting says: the beginning came over another connection, and nothing else proves the whole.
            let ours = hash_handle(ctx, &mut dst, id).await?;
            let theirs = match theirs {
                Some(h) => Ok(h),
                // It couldn't be asked beside the copy: once more.
                None => hash_remote(ctx, remote, total, id).await?,
            };
            match theirs {
                Ok(h) if h == ours => Verified::Sha256(ours),
                Ok(_) => return Err(Stop::StartOver("the contents differ".into())),
                Err(NoHash::Unavailable(why) | NoHash::ThisFile(why)) => {
                    return Err(Stop::StartOver(why));
                }
            }
        } else if ctx.control.checksum.load(Ordering::Relaxed) {
            let first = grown.then_some(total);
            let mut said = compare(ctx, &mut dst, remote, first, total, id).await?;
            if let (false, Compared::Differs { .. }) = (grown, &said)
                && let Ok(m) = fs.stat(remote).await
            {
                // It may have changed since it was read.
                match meta.seen().since(m.seen()) {
                    Since::Same => {}
                    Since::Grown => {
                        grown = true;
                        said = compare(ctx, &mut dst, remote, Some(total), total, id).await?;
                    }
                    Since::Changed => return Err(changed()),
                }
            }
            match said {
                Compared::Same(h) => Verified::Sha256(h),
                Compared::Differs { .. } if grown => return Err(changed()),
                Compared::Differs { ours, theirs } => judge(ours, Ok(theirs))?,
                Compared::Not(_) if grown && !ctx.again => return Err(changed()),
                Compared::Not(why) => Verified::Size {
                    checksum_unavailable: Some(why),
                },
            }
        } else if grown && !ctx.again {
            // Nothing proves that it only got longer. Read again: if it grows once more, it is written to all the time.
            return Err(changed());
        } else {
            Verified::Size {
                checksum_unavailable: None,
            }
        };
        if !still_ours(&part, ident).await {
            return Err(
                "the temporary file was replaced by something else; nothing was saved".into(),
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = local_mode(meta.permissions);
            tokio::fs::set_permissions(&part, std::fs::Permissions::from_mode(mode))
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok((verified, grown))
    }
    .await;
    // The connection stopped it, not the user and not the file: what arrived may serve the next try.
    let cut = match &result {
        Err(Stop::Cut(_) | Stop::Stalled(_)) => true,
        Err(Stop::Cancelled) => !ctx.control.cancelled(id),
        _ => false,
    };
    // Nothing would come of it on a server that is known not to checksum.
    let useful = cut
        && !matches!(
            fs.hash(remote, hash_limit(total)),
            Err(NoHash::Unavailable(_))
        );
    if let (true, Some(kept), Ok(ident)) = (useful, &kept, &ident) {
        if let Some(p) = Part::keep(remote, local_dir, version, &part, *ident, dst).await {
            // The message doesn't say so: whoever shows it asks `Kept::received`, which also knows when it is gone.
            kept.put(p);
            return Err(result.err().unwrap_or(Stop::Cancelled));
        }
    } else {
        drop(dst);
    }
    let cleanup = async || {
        // Only this transfer's own file is ever removed (B1).
        if let Ok(ident) = &ident
            && still_ours(&part, *ident).await
        {
            let _ = tokio::fs::remove_file(&part).await;
        }
    };
    let (verified, changed) = match result {
        Ok(v) => v,
        Err(e) => {
            cleanup().await;
            return Err(e);
        }
    };
    // M1: replace only the file the user approved; a target that appeared or changed meanwhile is asked about again.
    for attempt in 0.. {
        let _turn = ctx.control.turn(renamed).await;
        let now = local_state(&final_path).await;
        if !same_state(now, approved) {
            match now {
                Some(existing) => {
                    let sides = Sides {
                        source: meta.seen(),
                        existing,
                        two_steps: false,
                    };
                    let shown = final_path.display().to_string();
                    match decide(ctx, id, name, false, &shown, sides, None) {
                        // The policy (not a stale answer) covers the file as it is now.
                        Ok(Resolved::Overwrite) => {
                            replace = true;
                            approved = Some(existing);
                        }
                        Ok(Resolved::Rename) => {
                            final_path = unique_local(&dir, &local);
                            renamed = true;
                            replace = false;
                            approved = None;
                            continue;
                        }
                        Ok(Resolved::Skip(why)) => {
                            cleanup().await;
                            return Err(Stop::Skipped(why));
                        }
                        // Asked again: the transfer runs again once answered.
                        Err(e) => {
                            cleanup().await;
                            return Err(e);
                        }
                    }
                }
                // The approved file went away: nothing to replace any more, so commit without clobbering.
                None => {
                    replace = false;
                    approved = None;
                }
            }
        }
        if replace && ctx.control.saved_by_another(id, &final_path, remote).await {
            cleanup().await;
            return Err(same_name(&final_path));
        }
        match commit_local(&part, &final_path, replace).await {
            Ok(()) => {
                ctx.control.note_saved(id, &final_path, remote).await;
                break;
            }
            Err(e) if e.appeared && attempt < 3 => continue,
            Err(e) => {
                cleanup().await;
                return Err(e.into());
            }
        }
    }
    Ok(Done {
        at: final_path.display().to_string(),
        bytes: total,
        verified,
        commit: Commit::Local,
        source: meta.seen(),
        edit: None,
        continued: match from {
            0 => ctx.control.changed(id).then_some(Continued::Changed),
            _ => Some(Continued::From(from)),
        },
        changed,
    })
}

/// How an upload is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UploadKind {
    /// A file the user picked: temporary file, verify, commit.
    File,
    /// A file of a folder transfer: the same, and links are never followed (`strict`).
    InFolder,
    /// Straight onto the final name, only when the user chose it (R1 B6).
    InPlace,
    /// Under a free name, never a question ([`Files::upload_new`]), with these permission bits if given.
    New(Option<u32>),
}

/// Where the bytes of an upload come from.
#[derive(Clone, Copy)]
enum Origin<'p> {
    Here(&'p Path),
    /// Another server.
    There(&'p relay::Lender, &'p str),
}

enum Bytes {
    Here(tokio::fs::File),
    There(relay::Incoming),
}

impl tokio::io::AsyncRead for Bytes {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            Bytes::Here(f) => std::pin::Pin::new(f).poll_read(cx, buf),
            Bytes::There(f) => std::pin::Pin::new(f).poll_read(cx, buf),
        }
    }
}

async fn upload<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    from: Origin<'_>,
    remote_dir: &str,
    id: u64,
    name: &str,
    answer: Option<Given>,
    kind: UploadKind,
) -> Result<Done, Stop> {
    match send(ctx, from, remote_dir, id, name, answer, kind).await {
        Err(Stop::Changed(_)) => {
            let ctx = Ctx {
                again: true,
                ..*ctx
            };
            send(&ctx, from, remote_dir, id, name, answer, kind).await
        }
        r => r,
    }
}

/// What an upload copies, as it was before the first byte.
struct Facts {
    size: u64,
    mtime: Option<u32>,
    /// Permission bits for the new file.
    mode: Option<u32>,
}

/// Looks at the local file of an upload. In a folder a link is not followed.
async fn local_facts(local: &Path, strict: bool) -> Result<Facts, Stop> {
    let meta = if strict {
        let m = tokio::fs::symlink_metadata(local)
            .await
            .map_err(|e| e.to_string())?;
        if !m.file_type().is_file() {
            return Err(format!(
                "{} is no longer a regular file; not copied",
                local.display()
            )
            .into());
        }
        m
    } else {
        tokio::fs::metadata(local)
            .await
            .map_err(|e| e.to_string())?
    };
    if meta.is_dir() {
        return Err("a folder is copied as a folder transfer, not as a file".into());
    }
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o777)
    };
    #[cfg(not(unix))]
    let mode = None;
    Ok(Facts {
        size: meta.len(),
        mtime: mtime_secs(&meta),
        mode,
    })
}

async fn send<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    from: Origin<'_>,
    remote_dir: &str,
    id: u64,
    name: &str,
    answer: Option<Given>,
    kind: UploadKind,
) -> Result<Done, Stop> {
    use sha2::Digest;
    let fs = ctx.fs;
    let caps = fs.caps();
    let strict = kind == UploadKind::InFolder;
    let direct = kind == UploadKind::InPlace;
    let mut target = join_remote(remote_dir, name).ok_or("invalid file name")?;
    let mut dir = remote_dir.to_string();
    let facts = match from {
        Origin::Here(local) => local_facts(local, strict).await?,
        Origin::There(peer, path) => {
            relay::takes(fs)?;
            let m = relay::source(ctx, (peer, path), strict, id).await?;
            Facts {
                size: m.size.unwrap_or(0),
                mtime: m.mtime,
                mode: m.permissions.map(|p| p & 0o777),
            }
        }
    };
    if direct && (caps.exclusive_create || caps.staged_upload) {
        return Err(
            "in-place writes are only offered for servers that can't take a temporary file; this one can".into(),
        );
    }
    if matches!(kind, UploadKind::New(_))
        && (caps.staged_upload || caps.noclobber_commit == NoclobberCommit::None)
    {
        return Err(
            "this server can't promise to leave a file that is there alone; nothing was written"
                .into(),
        );
    }
    // B6: never fall back to writing over the final name on our own; stop before anything is written. SCP
    // (`in_place_new`) writes onto a name only once the device said that name is free.
    let mut new_in_place = false;
    if !direct && caps.noclobber_commit == NoclobberCommit::None {
        let free = if caps.in_place_new {
            match fs.lstat(&target).await {
                Err(e) if e.kind == ErrorKind::NotFound => true,
                // A name that can't be sent safely: nothing to ask about.
                Err(e) if e.kind == ErrorKind::Unsupported => return Err(e.message.into()),
                // The device sent a file record: there is a file to replace (asked below).
                Ok(m) if m.is_regular() => false,
                // A folder, "not a regular file", a refusal or no answer: we can't tell what is there, so there is
                // nothing to offer replacing (review R1 M2: `scp -t <folder>` would write inside it).
                Ok(_) => {
                    return Err(format!("{target} isn't a file; nothing was written").into());
                }
                Err(e) => {
                    return Err(format!(
                        "couldn't tell what is at {target} ({e}); nothing was written"
                    )
                    .into());
                }
            }
        } else {
            false
        };
        if !free {
            return Err(Stop::NeedsDirect {
                reason: if caps.in_place_new {
                    format!(
                        "SCP writes straight onto the file name (no temporary file), so replacing {target} in place would leave it incomplete if the upload is interrupted"
                    )
                } else {
                    "the server can't rename files, so the upload can't be written to a temporary name first"
                        .into()
                },
                target,
            });
        }
        new_in_place = true;
    }
    let mut renamed = false;
    let mut replace = false;
    let mut approved: Approved = None;
    // Mode for the new file: the local file's permission bits, or the replaced file's (M3).
    let mut mode = facts.mode;
    let fresh = matches!(kind, UploadKind::New(_));
    if let UploadKind::New(Some(bits)) = kind {
        mode = Some(bits);
    }
    let mut owner: Option<(u32, u32)> = None;
    let mut version = None;
    // A name the device just reported free isn't probed again here (the in-place write re-checks it).
    let existing = if new_in_place {
        Err(FsError::other("free"))
    } else {
        fs.lstat(&target).await
    };
    if fresh && existing.is_ok() {
        // Whatever has the name (a link, a folder) keeps it.
        target = unique_remote(fs, &dir, name).await?;
        renamed = true;
    } else if let Ok(mut existing) = existing {
        if strict && existing.is_symlink() {
            return Err(format!("{target} is a link; not replaced inside a folder copy").into());
        }
        // M3: never sever a symlink: replace the file it points to, in its own folder, or refuse.
        if existing.is_symlink() {
            let real = fs
                .canonicalize(&target)
                .await
                .map_err(|_| format!("{target} is a link to a missing file; not replaced"))?;
            existing = fs
                .lstat(&real)
                .await
                .map_err(|_| format!("{target} is a link to a missing file; not replaced"))?;
            dir = parent_remote(&real);
            target = real;
        }
        if existing.is_dir() {
            return Err(format!("a folder named {name} is already in {remote_dir}").into());
        }
        let sides = Sides {
            source: Seen::new(facts.size, facts.mtime),
            existing: existing.seen(),
            two_steps: !strict && !direct && !replaces_at_once(ctx).await,
        };
        match decide(ctx, id, name, true, &target, sides, answer)? {
            Resolved::Overwrite => {
                replace = true;
                approved = Some(sides.existing);
                version = existing.version;
                if let Some(p) = existing.permissions {
                    mode = Some(p & 0o7777);
                }
                owner = existing.uid.zip(existing.gid);
            }
            Resolved::Rename => {
                target = unique_remote(fs, &dir, name).await?;
                renamed = true;
            }
            Resolved::Skip(why) => return Err(Stop::Skipped(why)),
        }
    }
    let total = facts.size;
    let local_mtime = facts.mtime;
    let mut src = match from {
        Origin::Here(local) => {
            Bytes::Here((tokio::fs::File::open(local).await).map_err(|e| e.to_string())?)
        }
        Origin::There(peer, path) => Bytes::There(peer.read(path)),
    };
    let source = Source {
        from,
        total,
        mtime: local_mtime,
        mode,
        strict,
    };
    if caps.staged_upload {
        let to = StagedTarget {
            path: target,
            dir,
            name,
            replace: if replace { Some(version) } else { None },
        };
        let Bytes::Here(src) = &mut src else {
            return Err(relay::takes(fs).unwrap_err().into());
        };
        return upload_staged(ctx, src, source, to, id).await;
    }
    if direct || new_in_place {
        let Bytes::Here(src) = &mut src else {
            return Err(relay::takes(fs).unwrap_err().into());
        };
        return upload_in_place(ctx, src, source, target, approved, id, name).await;
    }
    let (part, mut dst) = create_remote_part(fs, &dir, &basename(&target)).await?;
    let result: Result<(Verified, Commit, bool), Stop> = async {
        let mut hasher = ctx
            .control
            .checksum
            .load(Ordering::Relaxed)
            .then(sha2::Sha256::new);
        let done = pump(
            ctx,
            // What was there when the copy began.
            &mut (&mut src).take(total),
            &mut dst,
            id,
            name,
            total,
            hasher.as_mut(),
            true,
        )
        .await?;
        drain(ctx, &mut dst, id).await?;
        let changed = match &mut src {
            Bytes::Here(src) => (source.still_as_sent(ctx, src, done, hasher.as_ref(), id)).await?,
            Bytes::There(_) => source.lent_as_sent(ctx, done, hasher.as_ref(), id).await?,
        };
        // B1: size by the open handle (where the back end has handles), not by a path someone else could swap.
        let written = fs.finish(&mut dst).await.map_err(|e| e.to_string())?;
        if written != total {
            return Err(format!("size mismatch on the server: {written} of {total} bytes").into());
        }
        // Times, mode and (if allowed) owner (M3), then durable and closed.
        let seal = Seal {
            mtime: local_mtime,
            mode,
            owner,
        };
        let times_set = fs
            .seal(&mut dst, &part, seal)
            .await
            .map_err(|e| e.to_string())?;
        // Re-check the exact temporary path this transfer created, right before using it by path.
        let m = fs.lstat(&part).await.map_err(|e| e.to_string())?;
        if !m.is_regular() || m.size.unwrap_or(0) != total {
            return Err("the temporary file changed on the server; nothing was replaced".into());
        }
        // Minor 11: servers with coarse timestamps round; 2 s is tolerated.
        if times_set
            && let (Some(got), Some(want)) = (m.mtime, local_mtime)
            && got.abs_diff(want) > 2
        {
            return Err(
                "the server didn't keep the modification time; the upload is not trusted".into(),
            );
        }
        let local_hash = hasher.map(|h| hex(&h.finalize()));
        let verified = match from {
            Origin::Here(_) => verify_checksum(ctx, local_hash, &part, total, id).await?,
            Origin::There(peer, path) => {
                relay::verify(ctx, (peer, path), local_hash, &part, (total, changed), id).await?
            }
        };
        // Without handles the checks above went by name: say so (R1 Q1).
        let verified = if caps.verify_by_handle {
            verified
        } else {
            verified.by_name()
        };
        // M1: replace only the file the user approved; ask again if it changed or appeared meanwhile (also when it
        // appears in the instant before the no-clobber commit, which then refuses).
        for attempt in 0.. {
            let _turn = ctx.control.turn(renamed).await;
            let now = remote_state(fs, &target).await;
            if !same_state(now, approved) {
                match now {
                    Some(_) if fresh => {
                        target = unique_remote(fs, &dir, name).await?;
                        renamed = true;
                        continue;
                    }
                    Some(existing) => {
                        let sides = Sides {
                            source: Seen::new(total, local_mtime),
                            existing,
                            two_steps: !strict && !replaces_at_once(ctx).await,
                        };
                        // The policy covers the file as it is now; Ask parks and the transfer runs again when answered.
                        match decide(ctx, id, name, true, &target, sides, None)? {
                            Resolved::Overwrite => {
                                replace = true;
                                approved = Some(existing);
                            }
                            Resolved::Rename => {
                                target = unique_remote(fs, &dir, name).await?;
                                renamed = true;
                                replace = false;
                                approved = None;
                                continue;
                            }
                            Resolved::Skip(why) => return Err(Stop::Skipped(why)),
                        }
                    }
                    None => {
                        replace = false;
                        approved = None;
                    }
                }
            }
            match commit_remote(ctx, &part, &target, replace, &|_| TwoSteps::Look).await {
                Err(e) if e.appeared && attempt < 3 => continue,
                Err(e) => return Err(e.into()),
                Ok(commit) => return Ok((verified, commit, changed)),
            }
        }
        unreachable!("the loop returns")
    }
    .await;
    match result {
        Ok((verified, commit, changed)) => Ok(Done {
            at: target,
            bytes: total,
            verified,
            commit,
            source: Seen::new(total, local_mtime),
            edit: None,
            continued: None,
            changed,
        }),
        Err(e) => {
            fs.abort(&mut dst).await;
            drop(dst);
            // Only the exact temporary path this transfer created is removed, and never when it may be the only copy.
            if !matches!(e, Stop::FailedKeep(_)) {
                let removed = matches!(
                    tokio::time::timeout(CLEANUP_WAIT, fs.remove(&part)).await,
                    Ok(Ok(()))
                );
                if !removed {
                    ctx.control.strand(Stranded {
                        path: part.clone(),
                        owner: None,
                        what: Rest::File,
                    });
                }
                // Say so when it stays behind (a link that stopped can't remove it), so nobody wonders what it is.
                if !removed
                    && let Stop::Failed(message) | Stop::Stalled(message) | Stop::Changed(message) =
                        e
                {
                    return Err(Stop::Failed(format!(
                        "{message}; the temporary file {part} couldn't be removed"
                    )));
                }
            }
            Err(e)
        }
    }
}

/// The file of an upload, as it was checked before the transfer started.
struct Source<'p> {
    from: Origin<'p>,
    total: u64,
    mtime: Option<u32>,
    mode: Option<u32>,
    /// A file of a folder: links are not followed.
    strict: bool,
}

impl Source<'_> {
    /// [`Source::still_as_sent`] for a file of another server.
    async fn lent_as_sent<F>(
        &self,
        ctx: &Ctx<'_, F>,
        done: u64,
        hasher: Option<&sha2::Sha256>,
        id: u64,
    ) -> Result<bool, Stop> {
        let Origin::There(peer, path) = self.from else {
            return Err("this file isn't on another server".into());
        };
        let was = Seen::new(self.total, self.mtime);
        relay::still_as_sent(ctx, (peer, path), self.strict, was, done, hasher, id).await
    }

    /// Before a commit: the local file is still the one that was read (`done` bytes, hashed on the way). `true`: it
    /// grew, and what was read is its first part.
    async fn still_as_sent<F>(
        &self,
        ctx: &Ctx<'_, F>,
        src: &mut tokio::fs::File,
        done: u64,
        hasher: Option<&sha2::Sha256>,
        id: u64,
    ) -> Result<bool, Stop> {
        use sha2::Digest;
        // Minor 9: a local file changed in place while it was read is not "verified".
        let Origin::Here(local) = self.from else {
            return Err("this file isn't on this computer".into());
        };
        let after = tokio::fs::metadata(local)
            .await
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => {
                    "the local file was deleted while it was copied; nothing was replaced".into()
                }
                _ => e.to_string(),
            })?;
        let now = Seen::new(after.len(), mtime_secs(&after));
        match Seen::new(self.total, self.mtime).since(now) {
            Since::Same if done == self.total => {}
            Since::Grown if done == self.total => {
                let only_longer = match hasher {
                    Some(h) => {
                        let sent = hex(&h.clone().finalize());
                        hash_handle_to(ctx, src, self.total, id).await? == sent
                    }
                    // Nothing proves it. If it grows once more, it is written to all the time.
                    None => ctx.again,
                };
                return if only_longer {
                    Ok(true)
                } else {
                    Err(Stop::Changed(CHANGED_HERE.into()))
                };
            }
            _ => return Err(Stop::Changed(CHANGED_HERE.into())),
        }
        // The hash is of the bytes that were sent. After a pause in the middle the file may have been written anew
        // under the same size and time: then those bytes are two versions, and the hash proves nothing.
        if ctx.control.waited(id)
            && let Some(h) = hasher
            && hash_handle(ctx, src, id).await? != hex(&h.clone().finalize())
        {
            return Err(
                "the local file changed while the upload was paused; nothing was replaced".into(),
            );
        }
        Ok(false)
    }
}

/// Where a staged upload goes.
struct StagedTarget<'n> {
    path: String,
    dir: String,
    name: &'n str,
    /// `Some`: the user approved replacing the existing file, and its [`Meta::version`].
    replace: Option<Option<String>>,
}

/// An upload to a back end where a file appears complete, at its commit ([`Caps::staged_upload`]): the condition that
/// protects the target is part of the commit itself, so there is no window between a last look and a rename where the
/// server enforces it. A target that appeared or changed is decided about again, with the bytes sent anew.
async fn upload_staged<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    src: &mut tokio::fs::File,
    source: Source<'_>,
    mut to: StagedTarget<'_>,
    id: u64,
) -> Result<Done, Stop> {
    let mut checked_only = false;
    let mut changes = 0;
    loop {
        let version = match &to.replace {
            None => None,
            Some(Some(v)) => Some(v.clone()),
            Some(None) => {
                return Err(format!(
                    "the server doesn't say which version of {} it has, so replacing exactly that one isn't possible; nothing was written",
                    to.path
                )
                .into());
            }
        };
        let onto = Onto {
            version: version.as_deref(),
            checked_only,
        };
        let e = match send_staged(ctx, src, &source, &to, onto, id).await? {
            Ok((staged, hash, changed)) => {
                if !staged.lost.is_empty() {
                    (ctx.notify)(Event::SettingsLost {
                        id: ctx.control.parent_of(id).unwrap_or(id),
                        target: to.path.clone(),
                        what: staged.lost,
                    });
                }
                let verified = verify_staged(ctx, &to.path, &staged.version, &source, hash, id);
                return Ok(Done {
                    verified: verified.await?,
                    at: to.path,
                    bytes: source.total,
                    commit: if staged.enforced {
                        Commit::Object
                    } else {
                        Commit::ObjectChecked
                    },
                    source: Seen::new(source.total, source.mtime),
                    edit: None,
                    continued: None,
                    changed,
                });
            }
            Err(e) => e,
        };
        let said = match &e.leftover {
            Some(l) => format!("{}; {l}", e.message),
            None => e.message.clone(),
        };
        match e.end {
            StageEnd::Cancelled if e.leftover.is_none() => return Err(Stop::Cancelled),
            StageEnd::Unknown => {
                return Err(Stop::Unknown {
                    target: to.path,
                    message: said,
                });
            }
            // As for a temporary file: what stays behind is said, and nothing is repeated on top of it.
            StageEnd::TimedOut if e.leftover.is_none() => return Err(Stop::Stalled(said)),
            StageEnd::NotEnforced if !checked_only && e.leftover.is_none() => checked_only = true,
            StageEnd::Changed if changes < 3 && e.leftover.is_none() => {
                changes += 1;
                look_again(ctx, &source, &mut to, version, id).await?;
            }
            _ => return Err(Stop::Failed(said)),
        }
    }
}

/// The target isn't what was approved any more: decides about it as it is now (M1).
async fn look_again<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    source: &Source<'_>,
    to: &mut StagedTarget<'_>,
    approved: Option<String>,
    id: u64,
) -> Result<(), Stop> {
    let now = match ctx.fs.lstat(&to.path).await {
        Ok(m) if m.is_dir() => {
            return Err(format!("a folder named {} is already in {}", to.name, to.dir).into());
        }
        Ok(m) => m,
        // The approved file went away: nothing to replace any more.
        Err(e) if e.kind == ErrorKind::NotFound => {
            to.replace = None;
            return Ok(());
        }
        Err(e) => {
            return Err(format!(
                "{} changed during the upload and couldn't be checked ({e}); nothing was replaced",
                to.path
            )
            .into());
        }
    };
    // Still the approved one: somebody else's write to it just failed.
    if approved.is_some() && now.version == approved {
        return Ok(());
    }
    let sides = Sides {
        source: Seen::new(source.total, source.mtime),
        existing: now.seen(),
        two_steps: false,
    };
    match decide(ctx, id, to.name, true, &to.path, sides, None)? {
        Resolved::Overwrite => to.replace = Some(now.version),
        Resolved::Rename => {
            to.path = unique_remote(ctx.fs, &to.dir, to.name).await?;
            to.replace = None;
        }
        Resolved::Skip(why) => return Err(Stop::Skipped(why)),
    }
    Ok(())
}

/// One attempt: the bytes, then the commit. The outer error is about this side (the local file, a cancel), the inner
/// one about the server's.
async fn send_staged<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    src: &mut tokio::fs::File,
    source: &Source<'_>,
    to: &StagedTarget<'_>,
    onto: Onto<'_>,
    id: u64,
) -> Result<Result<(Staged, Option<String>, bool), StageError>, Stop> {
    use sha2::Digest;
    use tokio::io::AsyncSeekExt;
    let fs = ctx.fs;
    src.seek(std::io::SeekFrom::Start(0))
        .await
        .map_err(|e| e.to_string())?;
    let mut dst = fs
        .stage(&to.path, source.total, onto)
        .await
        .map_err(not_yet)?;
    let mut hasher = ctx
        .control
        .checksum
        .load(Ordering::Relaxed)
        .then(sha2::Sha256::new);
    let sent: Result<bool, Stop> = async {
        let hash = hasher.as_mut();
        let mut now = (&mut *src).take(source.total);
        let done = pump(
            ctx,
            &mut now,
            &mut dst,
            id,
            to.name,
            source.total,
            hash,
            true,
        )
        .await?;
        dst.flush().await.map_err(|e| e.to_string())?;
        source
            .still_as_sent(ctx, src, done, hasher.as_ref(), id)
            .await
    }
    .await;
    let ended = match &sent {
        Ok(_) => tokio::select! {
            r = fs.end_stage(&mut dst, true) => r,
            // Cancelled while the server is at it: what comes back says whether it was too late.
            () = until_stopped(ctx.control, id) => fs.end_stage(&mut dst, false).await,
        },
        Err(_) => fs.end_stage(&mut dst, false).await,
    };
    let hash = hasher.map(|h| hex(&h.finalize()));
    match (ended, sent) {
        (Ok(staged), sent) => Ok(Ok((staged, hash, sent.unwrap_or_default()))),
        // The upload was given up because of this side's error: that is the reason to tell.
        (Err(e), Err(stop)) if e.end == StageEnd::Cancelled || matches!(stop, Stop::Cancelled) => {
            Err(match (stop, e.leftover) {
                (Stop::Failed(m) | Stop::Stalled(m) | Stop::Changed(m), Some(l)) => {
                    Stop::Failed(format!("{m}; {l}"))
                }
                (Stop::Cancelled, Some(l)) => Stop::Failed(format!("cancelled; {l}")),
                (stop, _) => stop,
            })
        }
        (Err(e), _) => Ok(Err(e)),
    }
}

/// The commit is done: what can be said about it. Another version under the name by now is no failure of this upload.
async fn verify_staged<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    target: &str,
    version: &str,
    source: &Source<'_>,
    hash: Option<String>,
    id: u64,
) -> Result<Verified, Stop> {
    let now = match ctx.fs.lstat(target).await {
        Ok(m) => m,
        Err(e) => {
            return Ok(Verified::NotVerified {
                reason: format!("the server confirmed it, but it couldn't be looked at: {e}"),
            });
        }
    };
    if now.version.as_deref() != Some(version) {
        return Ok(Verified::NotVerified {
            reason: "the server confirmed it, but another version is there now".into(),
        });
    }
    if now.size != Some(source.total) {
        return Err(format!(
            "size mismatch: {target} has {} of {} bytes on the server now",
            now.size.unwrap_or(0),
            source.total
        )
        .into());
    }
    if hash.is_some() && ctx.fs.caps().hash == HashCap::None {
        return Ok(Verified::Size {
            checksum_unavailable: Some(
                "the server checked the data's SHA-256 while it received it, but keeps none to compare with".into(),
            ),
        });
    }
    match verify_checksum(ctx, hash, target, source.total, id).await {
        // It is there, whatever was pressed since.
        Err(Stop::Cancelled) => Ok(Verified::Size {
            checksum_unavailable: Some("cancelled before the checksum was compared".into()),
        }),
        Err(Stop::Failed(m)) => Err(format!("{m}; it is already at {target}").into()),
        r => r,
    }
}

/// R1 B6, only when the user chose it: writes straight onto `target` (no temporary file), then verifies by name.
/// Nothing here ever deletes: if the write fails or is cancelled half-way, `target` may be incomplete and the message
/// says so (the old file is gone either way).
async fn upload_in_place<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    src: &mut tokio::fs::File,
    source: Source<'_>,
    target: String,
    approved: Approved,
    id: u64,
    name: &str,
) -> Result<Done, Stop> {
    use sha2::Digest;
    let fs = ctx.fs;
    let total = source.total;
    // The approved state must still hold right before the old file is overwritten. A back end that writes new names
    // without asking (SCP) must see the name reported missing again: any other answer is not "still free" (R1 M3).
    let in_place_new = fs.caps().in_place_new;
    if in_place_new && approved.is_none() {
        match fs.lstat(&target).await {
            Err(e) if e.kind == ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(
                    format!("{target} appeared since it was checked; nothing was written").into(),
                );
            }
            Err(e) => {
                return Err(format!(
                    "couldn't confirm {target} is still free ({e}); nothing was written"
                )
                .into());
            }
        }
    } else if !same_state(remote_state(fs, &target).await, approved) {
        return Err(format!("{target} changed since it was checked; nothing was written").into());
    }
    let mut dst = fs
        .create_direct(&target, total, source.mode)
        .await
        .map_err(|e| format!("couldn't write {target}: {e}"))?;
    let result: Result<(Verified, bool), Stop> = async {
        // The old file is overwritten already: there is no second try.
        let ctx = &Ctx {
            again: true,
            ..*ctx
        };
        let mut hasher = ctx
            .control
            .checksum
            .load(Ordering::Relaxed)
            .then(sha2::Sha256::new);
        let mut now = (&mut *src).take(total);
        let hash = hasher.as_mut();
        let done = pump(ctx, &mut now, &mut dst, id, name, total, hash, true).await?;
        tokio::time::timeout(Duration::from_secs(120), dst.flush())
            .await
            .map_err(|_| "the server didn't take the last bytes within 120 s".to_string())?
            .map_err(|e| e.to_string())?;
        let changed = match source
            .still_as_sent(ctx, src, done, hasher.as_ref(), id)
            .await
        {
            Err(Stop::Cancelled) => return Err(Stop::Cancelled),
            r => r.map_err(|_| "the local file changed during the upload".to_string())?,
        };
        let written = fs.finish(&mut dst).await.map_err(|e| e.to_string())?;
        if written != total {
            return Err(format!("size mismatch on the server: {written} of {total} bytes").into());
        }
        let seal = Seal {
            mtime: source.mtime,
            mode: source.mode,
            owner: None,
        };
        fs.seal(&mut dst, &target, seal)
            .await
            .map_err(|e| e.to_string())?;
        let local_hash = hasher.map(|h| hex(&h.finalize()));
        let verified = verify_checksum(ctx, local_hash, &target, total, id).await?;
        // SCP: the only size we have is our own count and one ack byte, so without a read-back nothing was verified,
        // and saying "size verified" would be untrue (review R1 M2).
        let verified = match verified {
            Verified::Size {
                checksum_unavailable,
            } if in_place_new => Verified::NotVerified {
                reason: checksum_unavailable
                    .unwrap_or_else(|| "checksums are off, and SCP reports no size".to_string()),
            },
            v => v.by_name(),
        };
        Ok((verified, changed))
    }
    .await;
    match result {
        Ok((verified, changed)) => Ok(Done {
            at: target,
            bytes: total,
            verified,
            commit: Commit::Direct,
            source: Seen::new(total, source.mtime),
            edit: None,
            continued: None,
            changed,
        }),
        Err(e) => {
            fs.abort(&mut dst).await;
            let why = match e {
                Stop::Cancelled => "cancelled".to_string(),
                Stop::Failed(m) | Stop::Stalled(m) | Stop::FailedKeep(m) => m,
                other => return Err(other),
            };
            Err(Stop::Failed(format!(
                "{why}; {target} was being written in place and may now be incomplete"
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod limit_tests;
    mod relay_tests;

    /// Counts the copies that move data at once.
    pub(super) struct Copying<'a>(&'a Control);

    impl<'a> Copying<'a> {
        pub(super) fn start(c: &'a Control) -> Copying<'a> {
            let n = c.now.fetch_add(1, Ordering::Relaxed) + 1;
            c.most.fetch_max(n, Ordering::Relaxed);
            Copying(c)
        }
    }

    impl Drop for Copying<'_> {
        fn drop(&mut self) {
            self.0.now.fetch_sub(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn names_a_disk_may_take_for_one_are_equal() {
        for (a, b) in [
            ("Report", "report"),
            ("caf\u{e9}", "CAFE\u{301}"),
            ("ß", "ẞ"),
        ] {
            assert_eq!(folded(a), folded(b), "{a} {b}");
        }
        assert_ne!(folded("e"), folded("\u{e9}"));
    }

    #[test]
    fn remote_path_helpers_reject_traversal() {
        assert_eq!(
            join_remote("/home/a", "f.txt").as_deref(),
            Some("/home/a/f.txt")
        );
        assert_eq!(join_remote("/", "etc").as_deref(), Some("/etc"));
        assert_eq!(join_remote("/x", "../../etc/passwd"), None);
        assert_eq!(join_remote("/x", ".."), None);
        assert_eq!(join_remote("/x", "a\0b"), None);
        assert_eq!(parent_remote("/a/b/c"), "/a/b");
        assert_eq!(parent_remote("/a"), "/");
        assert_eq!(parent_remote("/"), "/");
        assert_eq!(basename("/a/b.txt"), "b.txt");
    }

    #[test]
    fn directories_sort_first() {
        let e = |name: &str, is_dir| FileEntry {
            name: name.into(),
            is_dir,
            is_symlink: false,
            size: 0,
            mtime: None,
            permissions: None,
        };
        let mut v = vec![
            e("b.txt", false),
            e("Zeta", true),
            e("a.txt", false),
            e("alpha", true),
        ];
        sort_entries(&mut v);
        let names: Vec<&str> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, vec!["alpha", "Zeta", "a.txt", "b.txt"]);
    }

    #[test]
    fn downloads_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("myxterm-files-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("report.txt"), "x").expect("write");
        std::fs::write(dir.join("report (1).txt"), "x").expect("write");
        assert_eq!(unique_local(&dir, "report.txt"), dir.join("report (2).txt"));
        assert_eq!(unique_local(&dir, "new.log"), dir.join("new.log"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_only_affects_known_transfers() {
        let c = Control::default();
        c.register(1, 100);
        assert!(!c.stopped(1));
        c.cancel(1);
        assert!(c.stopped(1));
        c.finish(1);
        c.cancel(1); // already finished: no entry is created, so the map stays bounded
        assert!(c.transfers.lock().expect("lock").is_empty());
        assert!(
            c.batches.lock().expect("lock").is_empty(),
            "a finished batch is forgotten"
        );
        c.register(2, 100);
        c.closed.store(true, Ordering::Relaxed);
        assert!(c.stopped(2), "dropping the handle stops running transfers");
    }

    // ---- Engine tests against the system's own `sftp-server` on stdio: no SSH, no network, no fixtures. ----

    fn sftp_server() -> Option<PathBuf> {
        [
            "/usr/libexec/sftp-server",
            "/usr/lib/openssh/sftp-server",
            "/usr/lib/ssh/sftp-server",
            "/usr/libexec/openssh/sftp-server",
        ]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
    }

    struct Harness {
        files: Files,
        rx: std::sync::mpsc::Receiver<Event>,
        dir: PathBuf,
    }

    impl Harness {
        fn start(tag: &str) -> Option<Harness> {
            Harness::with(tag, Options::default())
        }

        fn with(tag: &str, options: Options) -> Option<Harness> {
            let Some(server) = sftp_server() else {
                eprintln!("no sftp-server on this machine; engine test skipped");
                return None;
            };
            let h = Harness::over(tag, Transport::Local(server), options);
            assert!(matches!(h.next(), Event::Ready { .. }));
            Some(h)
        }

        /// A fresh fixture folder and an engine on `transport`; no event consumed yet.
        fn over(tag: &str, transport: Transport, options: Options) -> Harness {
            let dir = std::env::temp_dir().join(format!("mx-files-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("remote")).expect("mkdir");
            std::fs::create_dir_all(dir.join("local")).expect("mkdir");
            let dir = dir.canonicalize().expect("canonical");
            let (tx, rx) = std::sync::mpsc::channel();
            let files = Files::spawn(transport, tag.into(), options, move |e| {
                let _ = tx.send(e);
            });
            Harness { files, rx, dir }
        }

        fn remote(&self) -> String {
            self.dir.join("remote").display().to_string()
        }

        fn local(&self) -> PathBuf {
            self.dir.join("local")
        }

        /// The next event that isn't progress.
        fn next(&self) -> Event {
            loop {
                let e = self
                    .rx
                    .recv_timeout(Duration::from_secs(20))
                    .expect("event in time");
                if !matches!(
                    e,
                    Event::TransferProgress { .. }
                        | Event::TransferStarted { .. }
                        | Event::RemoteHost { .. }
                        | Event::FolderProgress { .. }
                        | Event::EditBegins { .. }
                ) {
                    return e;
                }
            }
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn previewed(h: &Harness, name: &str, want: Want) -> Result<Preview, String> {
        h.files.preview(format!("{}/{name}", h.remote()), 5, want);
        match h.next() {
            Event::Preview {
                generation: 5,
                result,
            } => result,
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn a_preview_reads_only_what_is_wanted_and_leaves_no_copy() {
        let Some(h) = Harness::start("preview") else {
            return;
        };
        let at = h.dir.join("remote");
        let big: Vec<u8> = (0..300_000u32).map(|i| i as u8).collect();
        std::fs::write(at.join("small"), b"hello\n").expect("write");
        std::fs::write(at.join("exact"), &big[..100_000]).expect("write");
        std::fs::write(at.join("big"), &big).expect("write");
        std::fs::write(at.join("empty"), b"").expect("write");

        let small = previewed(&h, "small", |_| 100_000).expect("small");
        assert_eq!((&small.data[..], small.complete), (&b"hello\n"[..], true));
        assert_eq!(small.size, Some(6));
        assert!(previewed(&h, "empty", |_| 100_000).expect("empty").complete);
        let exact = previewed(&h, "exact", |_| 100_000).expect("exact");
        assert_eq!((exact.data.len(), exact.complete), (100_000, true));
        let cut = previewed(&h, "big", |head| {
            assert_eq!(head.len(), 4096, "decides on the first piece");
            100_000
        })
        .expect("big");
        assert_eq!((cut.data.len(), cut.complete), (100_000, false));
        assert_eq!(cut.data, big[..100_000]);
        assert!(!format!("{small:?}").contains("hello"), "never in a log");
        assert_eq!(std::fs::read_dir(h.local()).expect("dir").count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_preview_names_the_real_file_and_refuses_folders_and_pipes() {
        let Some(h) = Harness::start("preview-kind") else {
            return;
        };
        let at = h.dir.join("remote");
        std::fs::create_dir(at.join("dir")).expect("mkdir");
        std::fs::write(at.join("real"), b"x").expect("write");
        std::os::unix::fs::symlink(at.join("real"), at.join("link")).expect("link");
        let made = std::process::Command::new("mkfifo")
            .arg(at.join("pipe"))
            .status();
        assert!(made.expect("mkfifo").success());

        let link = previewed(&h, "link", |_| 10).expect("link");
        assert!(link.path.ends_with("/real"), "{}", link.path);
        let why = previewed(&h, "dir", |_| 10).unwrap_err();
        assert!(why.ends_with("is a folder"), "{why}");
        let why = previewed(&h, "pipe", |_| 10).unwrap_err();
        assert!(why.ends_with("isn't a regular file"), "{why}");
        assert!(previewed(&h, "missing", |_| 10).is_err());
        // Browsing goes on.
        h.files.list(h.remote(), 9);
        assert!(matches!(h.next(), Event::Listing { generation: 9, .. }));
    }

    #[test]
    fn a_forgotten_preview_is_not_answered() {
        let Some(server) = sftp_server() else {
            return;
        };
        // Asked before the connection is up, so all four are taken in one go.
        let h = Harness::over(
            "preview-forget",
            Transport::Local(server),
            Options::default(),
        );
        std::fs::write(h.dir.join("remote/f"), b"x").expect("write");
        let path = format!("{}/f", h.remote());
        h.files.preview(&path, 1, |_| 10);
        h.files.preview(&path, 2, |_| 10);
        h.files.forget_preview(2);
        h.files.preview(&path, 3, |_| 10);
        let mut answered = Vec::new();
        while answered.last() != Some(&3) {
            if let Event::Preview { generation, .. } = h.next() {
                answered.push(generation);
            }
        }
        assert!(!answered.contains(&2), "{answered:?}");
    }

    #[cfg(unix)]
    fn mode_of(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::symlink_metadata(p)
            .expect("there")
            .permissions()
            .mode()
            & 0o777
    }

    /// Nothing that has the name already is replaced, merged into, followed or asked about, whatever the policy says.
    #[cfg(unix)]
    #[test]
    fn a_new_upload_never_touches_what_has_its_name() {
        let Some(h) = Harness::start("upload-new") else {
            return;
        };
        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        let remote = h.dir.join("remote");
        std::fs::write(h.local().join("a.png"), "new").expect("write");
        std::fs::write(h.local().join("b.png"), "link").expect("write");
        std::fs::create_dir(h.local().join("logs")).expect("mkdir");
        std::fs::write(h.local().join("logs/x"), "inner").expect("write");
        std::fs::write(remote.join("a.png"), "old").expect("write");
        std::fs::write(remote.join("a (1).png"), "older").expect("write");
        std::fs::write(h.dir.join("elsewhere"), "kept").expect("write");
        std::os::unix::fs::symlink(h.dir.join("elsewhere"), remote.join("b.png")).expect("link");
        std::fs::create_dir(remote.join("logs")).expect("mkdir");
        let ids = h.files.upload_new(
            ["a.png", "b.png", "logs"]
                .map(|n| h.local().join(n))
                .to_vec(),
            h.remote(),
            Fresh {
                mode: Some(0o600),
                private_folder: false,
            },
        );
        let mut at = HashMap::new();
        while at.len() < ids.len() {
            match h.next() {
                Event::TransferDone {
                    id,
                    local_or_remote,
                    ..
                } => at.insert(id, local_or_remote),
                Event::FolderDone { id, at: a, .. } => at.insert(id, a),
                e => panic!("{e:?}"),
            };
        }
        let named = |n: &str| format!("{}/{n}", h.remote());
        assert_eq!(at[&ids[0]], named("a (2).png"));
        assert_eq!(at[&ids[1]], named("b (1).png"));
        assert_eq!(at[&ids[2]], named("logs (1)"));
        let read = |n: &str| std::fs::read_to_string(remote.join(n)).expect("read");
        assert_eq!(
            [read("a.png"), read("a (1).png"), read("a (2).png")],
            ["old", "older", "new"]
        );
        assert_eq!(read("logs (1)/x"), "inner");
        assert_eq!(
            std::fs::read_to_string(h.dir.join("elsewhere")).expect("read"),
            "kept"
        );
        assert!(!remote.join("logs/x").exists(), "not merged into");
        assert_eq!(mode_of(&remote.join("a (2).png")), 0o600);
    }

    /// The private folder is made for this account alone; one that others get into, or a link, is refused.
    #[cfg(unix)]
    #[test]
    fn a_private_folder_is_made_private_or_refused() {
        use std::os::unix::fs::PermissionsExt;
        let Some(h) = Harness::start("upload-private") else {
            return;
        };
        std::fs::write(h.local().join("a"), "1").expect("write");
        std::fs::write(h.local().join("b"), "2").expect("write");
        let how = Fresh {
            mode: Some(0o600),
            private_folder: true,
        };
        let mine = h.dir.join("remote/mine");
        let ids = h.files.upload_new(
            vec![h.local().join("a"), h.local().join("b")],
            mine.display().to_string(),
            how,
        );
        for _ in &ids {
            assert!(matches!(h.next(), Event::TransferDone { .. }));
        }
        assert_eq!(mode_of(&mine), 0o700);
        assert_eq!(mode_of(&mine.join("a")), 0o600);
        let open = h.dir.join("remote/open");
        std::fs::create_dir(&open).expect("mkdir");
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let link = h.dir.join("remote/link");
        std::os::unix::fs::symlink(&mine, &link).expect("link");
        for bad in [&open, &link] {
            h.files
                .upload_new(vec![h.local().join("a")], bad.display().to_string(), how);
            let e = h.next();
            assert!(matches!(e, Event::TransferFailed { .. }), "{e:?}");
        }
        assert_eq!(std::fs::read_dir(&open).expect("dir").count(), 0);
        assert!(!mine.join("a (1)").exists());
    }

    #[test]
    fn the_temporary_folder_is_told_and_checked() {
        for (out, want) in [
            ("/tmp", Some("/tmp")),
            ("/var/folders/x/T/", Some("/var/folders/x/T")),
            ("/", None),
            ("tmp", None),
            ("", None),
            ("/a/../b", None),
            ("/tmp\n", None),
            ("/t\u{1b}[2J", None),
        ] {
            assert_eq!(parse_temp_folder(out.as_bytes()).as_deref(), want, "{out}");
        }
        assert_eq!(parse_temp_folder(&[b'/', 0xff]), None);
        assert!(!TEMP_FOLDER_SCRIPT.contains(['\'', '\\', '!']));
        let Some(h) = Harness::start("temp-folder") else {
            return;
        };
        h.files.temp_folder();
        let Event::TempFolder(Some(at)) = h.next() else {
            panic!("a folder")
        };
        assert!(Path::new(&at).is_dir(), "{at}");
    }

    #[test]
    fn mkdir_lists_again_and_refuses_bad_names() {
        let Some(h) = Harness::start("mkdir") else {
            return;
        };
        h.files.mkdir(h.remote(), "logs", 7);
        let Event::Listing {
            generation,
            entries,
            ..
        } = h.next()
        else {
            panic!("expected a listing after mkdir")
        };
        assert_eq!(generation, 7);
        assert!(entries.iter().any(|e| e.name == "logs" && e.is_dir));
        assert!(h.dir.join("remote/logs").is_dir());

        for bad in ["..", "a/b", "", "logs"] {
            h.files.mkdir(h.remote(), bad, 8);
            assert!(
                matches!(h.next(), Event::OperationFailed { .. }),
                "{bad:?} must be refused"
            );
            assert!(matches!(h.next(), Event::Listing { generation: 8, .. }));
        }
        assert!(!h.dir.join("a").exists(), "no traversal outside the folder");
    }

    #[test]
    fn listing_a_file_reports_not_a_directory() {
        let Some(h) = Harness::start("notdir") else {
            return;
        };
        std::fs::write(h.dir.join("remote/notes.txt"), b"12345").expect("write");
        h.files.list(format!("{}/notes.txt", h.remote()), 3);
        match h.next() {
            Event::NotADirectory {
                generation, size, ..
            } => assert_eq!((generation, size), (3, 5)),
            other => panic!("expected NotADirectory, got {other:?}"),
        }
        h.files.list(format!("{}/missing", h.remote()), 4);
        assert!(matches!(h.next(), Event::Error { generation: 4, .. }));
    }

    /// `h` paused in the middle of the next file (after 1 MiB of 4).
    fn paused_midway(h: &Harness) {
        assert!(
            matches!(h.next(), Event::OperationFailed { message } if message == "test: paused")
        );
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .expect("dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn a_paused_copy_waits_where_it_is_and_then_arrives_whole() {
        let Some(h) = Harness::start("pause") else {
            return;
        };
        let data: Vec<u8> = (0..4u32 << 20).map(|i| (i / 7) as u8).collect();
        let local = h.local().join("up.bin");
        std::fs::write(&local, &data).expect("write");
        std::fs::write(h.dir.join("remote/down.bin"), &data).expect("write");
        for upload in [true, false] {
            h.files.control.pause_at.store(1 << 20, Ordering::Relaxed);
            let into = if upload {
                h.files.upload(local.clone(), h.remote());
                h.dir.join("remote")
            } else {
                h.files
                    .download(format!("{}/down.bin", h.remote()), h.local());
                h.local()
            };
            paused_midway(&h);
            assert!(
                h.rx.recv_timeout(Duration::from_millis(400))
                    .map_or(true, |e| matches!(e, Event::RemoteHost { .. })),
                "nothing moves and nothing ends while paused"
            );
            let name = if upload { "up.bin" } else { "down.bin" };
            assert!(!into.join(name).exists(), "never under its final name");
            h.files.set_paused(false);
            match h.next() {
                Event::TransferDone { verified, .. } => {
                    assert!(
                        !matches!(verified, Verified::NotVerified { .. }),
                        "{verified:?}"
                    )
                }
                e => panic!("{e:?}"),
            }
            assert_eq!(std::fs::read(into.join(name)).expect("read"), data);
        }
        assert_eq!(names(&h.local()), ["down.bin", "up.bin"], "no leftovers");
        assert_eq!(names(&h.dir.join("remote")), ["down.bin", "up.bin"]);
    }

    /// TRANSFER_QUEUE_R1 M1: the hash is of the bytes sent, so half of one version and half of another would pass.
    #[test]
    fn a_file_rewritten_during_a_pause_is_not_uploaded_as_a_mix() {
        let Some(h) = Harness::start("pause-rewritten") else {
            return;
        };
        let local = h.local().join("up.bin");
        std::fs::write(&local, vec![1u8; 4 << 20]).expect("write");
        let time = std::fs::metadata(&local)
            .and_then(|m| m.modified())
            .expect("time");
        h.files.control.pause_at.store(1 << 20, Ordering::Relaxed);
        h.files.upload(local.clone(), h.remote());
        paused_midway(&h);
        // In place, same size, same time.
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .open(&local)
            .expect("open");
        std::io::Write::write_all(&mut f, &vec![2u8; 4 << 20]).expect("write");
        f.set_modified(time).expect("time");
        drop(f);
        h.files.set_paused(false);
        match h.next() {
            Event::TransferFailed { message, .. } => {
                assert!(
                    message.contains("changed while the upload was paused"),
                    "{message}"
                )
            }
            e => panic!("{e:?}"),
        }
        assert!(
            names(&h.dir.join("remote")).is_empty(),
            "nothing left there"
        );
    }

    #[test]
    fn while_paused_waiting_transfers_can_be_cancelled_and_nothing_starts() {
        let Some(h) = Harness::start("pause-queue") else {
            return;
        };
        for n in ["a", "b", "c"] {
            std::fs::write(h.local().join(n), n).expect("write");
        }
        h.files.set_paused(true);
        let ids = h.files.upload_batch(
            ["a", "b", "c"].map(|n| h.local().join(n)).to_vec(),
            h.remote(),
        );
        while let Ok(e) = h.rx.recv_timeout(Duration::from_millis(300)) {
            assert!(matches!(e, Event::RemoteHost { .. }), "started: {e:?}");
        }
        h.files.cancel(ids[1]);
        assert!(
            matches!(h.next(), Event::TransferCancelled { id, .. } if id == ids[1]),
            "at once, not after the pause"
        );
        h.files.set_paused(false);
        // Both run at once, so either may be done first.
        let mut done = [h.next(), h.next()].map(|e| match e {
            Event::TransferDone { id, .. } => id,
            e => panic!("{e:?}"),
        });
        done.sort_unstable();
        assert_eq!(done, [ids[0], ids[2]]);
        assert_eq!(names(&h.dir.join("remote")), ["a", "c"]);

        // Cancelled, or the connection lost, in the middle of a held copy: it ends and leaves nothing.
        for lost in [false, true] {
            std::fs::write(h.local().join("big"), vec![3u8; 4 << 20]).expect("write");
            h.files.control.pause_at.store(1 << 20, Ordering::Relaxed);
            let id = h.files.upload(h.local().join("big"), h.remote());
            paused_midway(&h);
            if lost {
                h.files.kill_transport();
                loop {
                    match h.next() {
                        Event::Unavailable { .. } => {}
                        Event::TransferFailed { id: failed, .. } => {
                            assert_eq!(failed, id);
                            break;
                        }
                        e => panic!("{e:?}"),
                    }
                }
            } else {
                h.files.cancel(id);
                assert!(matches!(h.next(), Event::TransferCancelled { .. }));
                assert_eq!(names(&h.dir.join("remote")), ["a", "c"]);
                h.files.set_paused(false);
            }
        }
    }

    #[test]
    fn transfers_round_trip_and_cancel_without_leftovers() {
        let Some(h) = Harness::start("xfer") else {
            return;
        };
        // Upload, then download it back.
        let src = h.dir.join("hello.txt");
        std::fs::write(&src, b"hello from myxterm").expect("write");
        let up = h.files.upload(src.clone(), h.remote());
        match h.next() {
            Event::TransferDone { id, bytes, .. } => assert_eq!((id, bytes), (up, 18)),
            other => panic!("expected upload done, got {other:?}"),
        }
        let down = h
            .files
            .download(format!("{}/hello.txt", h.remote()), h.local());
        match h.next() {
            Event::TransferDone {
                id,
                local_or_remote,
                ..
            } => {
                assert_eq!(id, down);
                assert_eq!(
                    std::fs::read(local_or_remote).expect("read"),
                    b"hello from myxterm"
                );
            }
            other => panic!("expected download done, got {other:?}"),
        }

        // A big transfer and a queued one, both cancelled at once: neither completes, no partial file remains.
        let big = h.dir.join("big.bin");
        std::fs::write(&big, vec![7u8; 48 << 20]).expect("write");
        let a = h.files.upload(big.clone(), h.remote());
        let b = h
            .files
            .download(format!("{}/hello.txt", h.remote()), h.local());
        h.files.cancel(a);
        h.files.cancel(b);
        let mut cancelled = Vec::new();
        for _ in 0..2 {
            match h.next() {
                Event::TransferCancelled { id, .. } => cancelled.push(id),
                other => panic!("expected cancellation, got {other:?}"),
            }
        }
        // Which of the two answers first is chance: they don't wait for each other.
        cancelled.sort_unstable();
        assert_eq!(cancelled, vec![a, b]);
        let leftovers: Vec<_> = std::fs::read_dir(h.dir.join("remote"))
            .expect("ls")
            .chain(std::fs::read_dir(h.local()).expect("ls"))
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| is_temp_name(n) || n == "big.bin" || n == "hello (1).txt")
            .collect();
        assert!(leftovers.is_empty(), "left behind: {leftovers:?}");

        // An (empty) folder is a folder transfer now (FTP_COMMANDER_R1 M1): it is created on the other side.
        let folder = h.dir.join("folder");
        std::fs::create_dir_all(&folder).expect("mkdir");
        h.files.upload(folder, h.remote());
        assert!(matches!(h.next(), Event::FolderDone { .. }));
        assert!(h.dir.join("remote/folder").is_dir());

        // Browsing still works while a transfer is queued behind nothing: a listing answers.
        h.files.list(h.remote(), 9);
        assert!(matches!(h.next(), Event::Listing { generation: 9, .. }));
    }

    #[test]
    fn browsing_does_not_wait_behind_a_running_transfer() {
        let Some(h) = Harness::start("concurrent") else {
            return;
        };
        let big = h.dir.join("sparse.bin");
        std::fs::File::create(&big)
            .and_then(|f| f.set_len(256 << 20))
            .expect("sparse file");
        let id = h.files.upload(big, h.remote());
        h.files.list(h.remote(), 11);
        assert!(
            matches!(h.next(), Event::Listing { generation: 11, .. }),
            "the listing answers before the 256 MiB upload ends"
        );
        h.files.cancel(id);
        assert!(matches!(h.next(), Event::TransferCancelled { .. }));
    }

    #[test]
    fn connection_loss_is_reported_as_unavailable() {
        let Some(h) = Harness::start("drop") else {
            return;
        };
        h.files.kill_transport();
        match h.next() {
            Event::Unavailable { reason } => assert!(reason.contains("ended"), "{reason}"),
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    // ---- XFER-002: temp + rename, verification, no partial files ----

    impl Harness {
        /// Temporary and set-aside files left anywhere in the fixture.
        fn leftovers(&self) -> Vec<String> {
            std::fs::read_dir(self.dir.join("remote"))
                .expect("ls")
                .chain(std::fs::read_dir(self.local()).expect("ls"))
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| is_temp_name(n))
                .collect()
        }

        fn done(&self) -> (String, Verified, Commit) {
            match self.next() {
                Event::TransferDone {
                    local_or_remote,
                    verified,
                    commit,
                    ..
                } => (local_or_remote, verified, commit),
                other => panic!("expected TransferDone, got {other:?}"),
            }
        }
    }

    fn sha256_hex(data: &[u8]) -> String {
        use sha2::Digest;
        hex(&sha2::Sha256::digest(data))
    }

    #[test]
    fn temp_names_are_random_hidden_and_recognisable() {
        let a = part_name("report.txt");
        let b = part_name("report.txt");
        assert_ne!(a, b, "every transfer has its own temporary name");
        assert!(
            a.starts_with(".report.txt.myxterm-") && a.ends_with(".part"),
            "{a}"
        );
        assert!(is_temp_name(&a));
        assert!(
            !is_temp_name("report.txt.myxterm-part"),
            "an old-style name is not ours"
        );
        assert!(!is_temp_name(".x.myxterm-zz.part"));
        assert!(!is_temp_name("notes.part"));
    }

    #[test]
    fn transfers_write_a_temp_file_then_link_into_place_and_keep_mtime() {
        let Some(h) = Harness::start("temp") else {
            return;
        };
        let src = h.dir.join("data.bin");
        let data: Vec<u8> = (0..(3 * CHUNK as u32 + 17))
            .map(|i| (i % 251) as u8)
            .collect();
        std::fs::write(&src, &data).expect("write");
        let old = std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        set_mtime(&src, 1_600_000_000);

        // SHA-256 is on by default where the server can run it (the local fixture can).
        h.files.upload(src, h.remote());
        let (at, verified, commit) = h.done();
        assert_eq!(at, format!("{}/data.bin", h.remote()));
        assert_eq!(
            commit,
            Commit::Link,
            "a free name is committed with a hard link"
        );
        assert_eq!(verified, Verified::Sha256(sha256_hex(&data)));
        let remote = h.dir.join("remote/data.bin");
        assert_eq!(std::fs::read(&remote).expect("read"), data);
        let m = std::fs::metadata(&remote).expect("stat");
        assert_eq!(m.modified().expect("mtime"), old, "upload keeps the mtime");

        h.files.set_checksum(false);
        h.files
            .download(format!("{}/data.bin", h.remote()), h.local());
        let (at, verified, commit) = h.done();
        assert_eq!(commit, Commit::Local);
        assert_eq!(
            verified,
            Verified::Size {
                checksum_unavailable: None
            }
        );
        assert_eq!(std::fs::read(&at).expect("read"), data);
        assert_eq!(
            std::fs::metadata(&at)
                .and_then(|m| m.modified())
                .expect("mtime"),
            old,
            "download keeps the server's mtime"
        );

        // Issue #434: the time of the download instead, when asked for.
        std::fs::remove_file(&at).expect("remove");
        h.files.set_keep_dates(false);
        h.files
            .download(format!("{}/data.bin", h.remote()), h.local());
        let (at, ..) = h.done();
        assert_eq!(std::fs::read(&at).expect("read"), data);
        let age = std::fs::metadata(&at)
            .and_then(|m| m.modified())
            .expect("mtime")
            .elapsed()
            .unwrap_or_default();
        assert!(
            age < Duration::from_secs(600),
            "stamped now, not {age:?} ago"
        );
        assert!(h.leftovers().is_empty(), "left behind: {:?}", h.leftovers());
    }

    #[cfg(unix)]
    #[test]
    fn modes_are_kept_and_private_files_stay_private() {
        use std::os::unix::fs::PermissionsExt;
        let Some(h) = Harness::start("modes") else {
            return;
        };
        let key = h.dir.join("id_test");
        std::fs::write(&key, b"secret").expect("write");
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        let script = h.dir.join("run.sh");
        std::fs::write(&script, b"#!/bin/sh").expect("write");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        for f in [&key, &script] {
            h.files.upload(f.clone(), h.remote());
            h.done();
        }
        let mode = |p: PathBuf| std::fs::metadata(p).expect("stat").permissions().mode() & 0o777;
        assert_eq!(mode(h.dir.join("remote/id_test")), 0o600);
        assert_eq!(mode(h.dir.join("remote/run.sh")), 0o755);
        h.files
            .download(format!("{}/id_test", h.remote()), h.local());
        let (at, ..) = h.done();
        assert_eq!(
            mode(PathBuf::from(at)),
            0o600,
            "a private file stays private locally"
        );

        // Overwriting keeps the replaced file's mode (M3).
        std::fs::set_permissions(
            h.dir.join("remote/run.sh"),
            std::fs::Permissions::from_mode(0o700),
        )
        .expect("chmod");
        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        std::fs::write(&script, b"#!/bin/sh\necho v2").expect("write");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644)).expect("chmod");
        h.files.upload(script, h.remote());
        h.done();
        assert_eq!(mode(h.dir.join("remote/run.sh")), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn overwriting_a_symlink_replaces_its_target_not_the_link() {
        let Some(h) = Harness::start("link") else {
            return;
        };
        std::fs::create_dir_all(h.dir.join("remote/available")).expect("mkdir");
        std::fs::write(h.dir.join("remote/available/site.conf"), b"old").expect("write");
        std::os::unix::fs::symlink("available/site.conf", h.dir.join("remote/site.conf"))
            .expect("symlink");
        let src = h.dir.join("site.conf");
        std::fs::write(&src, b"new config").expect("write");
        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        h.files.upload(src, h.remote());
        let (at, ..) = h.done();
        assert_eq!(at, format!("{}/available/site.conf", h.remote()));
        assert!(
            std::fs::symlink_metadata(h.dir.join("remote/site.conf"))
                .expect("lstat")
                .file_type()
                .is_symlink(),
            "the link survives"
        );
        assert_eq!(h.remote_file("available/site.conf"), b"new config");
    }

    #[test]
    fn checksums_verify_both_directions_including_empty_and_odd_names() {
        let Some(h) = Harness::start("sha") else {
            return;
        };
        for (name, data) in [
            ("empty", Vec::new()),
            ("one byte", vec![0x42]),
            ("it's $(echo x) `ok` \"q\" ü.bin", vec![9u8; 70_000]),
        ] {
            let src = h.dir.join(name);
            std::fs::write(&src, &data).expect("write");
            h.files.upload(src, h.remote());
            let (_, verified, _) = h.done();
            assert_eq!(
                verified,
                Verified::Sha256(sha256_hex(&data)),
                "upload {name:?}"
            );
            h.files
                .download(format!("{}/{name}", h.remote()), h.local());
            let (at, verified, _) = h.done();
            assert_eq!(
                verified,
                Verified::Sha256(sha256_hex(&data)),
                "download {name:?}"
            );
            assert_eq!(std::fs::read(at).expect("read"), data);
        }
        assert!(h.leftovers().is_empty());
        assert!(
            !h.dir.join("x").exists(),
            "the name was never run as a command"
        );
    }

    #[test]
    fn existing_files_with_temp_like_names_are_never_touched() {
        let Some(h) = Harness::start("stale") else {
            return;
        };
        // B1: a file that looks like a temporary file (old style, or ours from a crash) is never deleted or reused.
        let old_style = h.dir.join("remote/a.txt.myxterm-part");
        std::fs::write(&old_style, b"someone's file").expect("write");
        let ours = h.dir.join(format!("remote/{}", part_name("a.txt")));
        std::fs::write(&ours, b"leftover").expect("write");
        let victim = h.dir.join("victim");
        std::fs::write(&victim, b"precious").expect("write");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&victim, h.dir.join("remote/.a.txt.myxterm-part"))
            .expect("symlink");
        let src = h.dir.join("a.txt");
        std::fs::write(&src, b"new").expect("write");
        h.files.upload(src, h.remote());
        h.done();
        assert_eq!(h.remote_file("a.txt"), b"new");
        assert_eq!(std::fs::read(&old_style).expect("read"), b"someone's file");
        assert_eq!(std::fs::read(&ours).expect("read"), b"leftover");
        assert_eq!(std::fs::read(&victim).expect("read"), b"precious");
    }

    /// B1: two engines (two tabs) downloading the same name into one folder, and uploading the same name into one
    /// remote folder, at the same time: each result holds exactly its own source's bytes.
    #[test]
    fn concurrent_transfers_of_one_name_never_mix() {
        let (Some(a), Some(b)) = (Harness::start("mix-a"), Harness::start("mix-b")) else {
            return;
        };
        let big = |seed: u8| -> Vec<u8> {
            (0..(6usize << 20))
                .map(|i| (i as u8).wrapping_mul(seed))
                .collect()
        };
        let (da, db) = (big(3), big(7));
        std::fs::write(a.dir.join("remote/syslog"), &da).expect("write");
        std::fs::write(b.dir.join("remote/syslog"), &db).expect("write");
        for h in [&a, &b] {
            h.files.set_conflict_policy(ConflictPolicy::Rename);
        }
        // Same local folder for both.
        let shared = a.local();
        a.files
            .download(format!("{}/syslog", a.remote()), shared.clone());
        b.files
            .download(format!("{}/syslog", b.remote()), shared.clone());
        let (pa, ..) = a.done();
        let (pb, ..) = b.done();
        assert_ne!(pa, pb);
        assert_eq!(std::fs::read(&pa).expect("read"), da, "tab A got A's bytes");
        assert_eq!(std::fs::read(&pb).expect("read"), db, "tab B got B's bytes");

        // Two uploads of one name into one remote folder (A's remote).
        let (ua, ub) = (a.dir.join("u.bin"), b.dir.join("u.bin"));
        std::fs::write(&ua, &da).expect("write");
        std::fs::write(&ub, &db).expect("write");
        a.files.upload(ua, a.remote());
        b.files.upload(ub, a.remote());
        let (ra, ..) = a.done();
        let (rb, ..) = b.done();
        assert_ne!(ra, rb);
        assert_eq!(std::fs::read(&ra).expect("read"), da);
        assert_eq!(std::fs::read(&rb).expect("read"), db);
        assert!(a.leftovers().is_empty() && b.leftovers().is_empty());
    }

    /// TRANSFER_QUEUE_R1 S8: two files move at once, never three, and all arrive whole.
    #[test]
    fn two_files_are_copied_at_once_and_never_more() {
        let Some(h) = Harness::start("par") else {
            return;
        };
        let mut want = Vec::new();
        // Large enough that the first is still being copied when the second starts, on a busy computer too.
        for i in 0..6u8 {
            let data: Vec<u8> = (0..12usize << 20).map(|n| (n as u8) ^ i).collect();
            std::fs::write(h.dir.join(format!("p{i}.bin")), &data).expect("write");
            want.push(data);
        }
        for i in 0..6 {
            h.files.upload(h.dir.join(format!("p{i}.bin")), h.remote());
        }
        for _ in 0..6 {
            let (_, verified, _) = h.done();
            assert!(matches!(verified, Verified::Sha256(_)), "{verified:?}");
        }
        for (i, data) in want.iter().enumerate() {
            assert_eq!(&h.remote_file(&format!("p{i}.bin")), data);
        }
        assert_eq!(h.files.control.most.load(Ordering::Relaxed), 2);
        assert!(h.leftovers().is_empty());
        assert!(h.files.control.copying.lock().expect("lock").is_empty());
    }

    /// The same target: one after the other in the order asked for, whatever the sizes, so the last one stays.
    #[test]
    fn two_transfers_of_one_file_run_in_order() {
        let Some(h) = Harness::start("par-same") else {
            return;
        };
        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        for d in ["old", "new"] {
            std::fs::create_dir_all(h.dir.join(d)).expect("mkdir");
        }
        std::fs::write(h.dir.join("old/a.cfg"), vec![1u8; 5 << 20]).expect("write");
        std::fs::write(h.dir.join("new/a.cfg"), b"new").expect("write");
        h.files.upload(h.dir.join("old/a.cfg"), h.remote());
        h.files.upload(h.dir.join("new/a.cfg"), h.remote());
        // And a download of it gets what was put there before.
        h.files.download(format!("{}/a.cfg", h.remote()), h.local());
        for _ in 0..3 {
            h.done();
        }
        assert_eq!(h.remote_file("a.cfg"), b"new");
        assert_eq!(
            std::fs::read(h.local().join("a.cfg")).expect("read"),
            b"new"
        );
    }

    /// Two "Keep both" answers for one name can't take the same free name.
    #[test]
    fn two_files_kept_beside_the_same_one_both_survive() {
        let Some(h) = Harness::start("par-both") else {
            return;
        };
        h.files.set_conflict_policy(ConflictPolicy::Rename);
        for (d, data) in [("x", b"from x"), ("y", b"from y")] {
            std::fs::create_dir_all(h.dir.join("remote").join(d)).expect("mkdir");
            std::fs::write(h.dir.join("remote").join(d).join("n.txt"), data).expect("write");
        }
        std::fs::write(h.local().join("n.txt"), b"mine").expect("write");
        for d in ["x", "y"] {
            h.files
                .download(format!("{}/{d}/n.txt", h.remote()), h.local());
        }
        let (a, ..) = h.done();
        let (b, ..) = h.done();
        assert_ne!(a, b);
        let mut got = [a, b].map(|p| std::fs::read(p).expect("read"));
        got.sort();
        assert_eq!(got, [b"from x", b"from y"]);
        assert_eq!(
            std::fs::read(h.local().join("n.txt")).expect("read"),
            b"mine"
        );
    }

    impl Harness {
        fn retry(&self) -> (u64, u32) {
            match self.next_quiet() {
                Event::TransferRetry {
                    id, attempt, of, ..
                } => {
                    assert_eq!(of, 3);
                    (id, attempt)
                }
                other => panic!("expected TransferRetry, got {other:?}"),
            }
        }
    }

    /// TRANSFER_QUEUE_R1 M8: from zero, three times at most, and the old file stays until a whole one is there.
    #[test]
    fn a_stalled_transfer_is_tried_again_and_then_given_up() {
        let Some(h) = Harness::start("retry") else {
            return;
        };
        h.files.set_retry_wait(Duration::from_millis(20));
        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        let data: Vec<u8> = (0..2usize << 20).map(|n| (n % 253) as u8).collect();
        let src = h.dir.join("r.bin");
        std::fs::write(&src, &data).expect("write");
        std::fs::write(h.dir.join("remote/r.bin"), b"old").expect("write");
        let stalls = &h.files.control.stalls;
        stalls.store(4, Ordering::Relaxed);
        let id = h.files.upload(src.clone(), h.remote());
        for n in 1..=3 {
            assert_eq!(h.retry(), (id, n));
            assert_eq!(h.remote_file("r.bin"), b"old");
        }
        match h.next() {
            Event::TransferFailed {
                id: got, message, ..
            } => {
                assert_eq!(got, id);
                assert!(message.contains("tried again 3 times"), "{message}");
            }
            other => panic!("expected the failure, got {other:?}"),
        }
        assert_eq!(h.remote_file("r.bin"), b"old");
        assert!(h.leftovers().is_empty());
        stalls.store(2, Ordering::Relaxed);
        let id = h.files.upload(src, h.remote());
        assert_eq!((h.retry(), h.retry()), ((id, 1), (id, 2)));
        let (_, verified, _) = h.done();
        assert_eq!(verified, Verified::Sha256(sha256_hex(&data)));
        assert_eq!(h.remote_file("r.bin"), data);
        assert!(h.leftovers().is_empty());
    }

    /// QUEUE2_FTPLAB_R1 B1: the file asked for last is the one that stays, also when the first had to wait.
    #[test]
    fn a_retry_never_puts_an_older_file_over_a_newer_one() {
        let Some(h) = Harness::start("retry-order") else {
            return;
        };
        h.files.set_retry_wait(Duration::from_millis(300));
        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        for (dir, byte) in [("old", 1u8), ("new", 2)] {
            std::fs::create_dir_all(h.dir.join(dir)).expect("mkdir");
            std::fs::write(h.dir.join(dir).join("a.cfg"), vec![byte; 1 << 20]).expect("write");
        }
        h.files.control.stalls.store(1, Ordering::Relaxed);
        let first = h.files.upload(h.dir.join("old/a.cfg"), h.remote());
        assert_eq!(h.retry(), (first, 1));
        let second = h.files.upload(h.dir.join("new/a.cfg"), h.remote());
        for want in [first, second] {
            assert!(matches!(h.next(), Event::TransferDone { id, .. } if id == want));
        }
        assert_eq!(h.remote_file("a.cfg"), vec![2; 1 << 20]);
    }

    /// B3: an account that may only do SFTP costs a few refused channels, not one or two per file.
    #[test]
    fn a_server_that_always_refuses_the_checksum_is_not_asked_forever() {
        let Some(server) = sftp_server() else {
            return;
        };
        let ch = FakeChannels::new(server, true, true);
        ch.no_exec.store(true, Ordering::Relaxed);
        let h = channels_harness("ch-never", ch.clone());
        assert!(matches!(h.next(), Event::Ready { .. }));
        let mut execs = Vec::new();
        for n in 0..6 {
            let f = h.dir.join(format!("f{n}.txt"));
            std::fs::write(&f, b"x").expect("write");
            h.files.upload(f, h.remote());
            let (_, verified, _) = h.done();
            assert!(matches!(verified, Verified::Size { .. }), "{verified:?}");
            execs.push(ch.execs.load(Ordering::Relaxed));
        }
        assert!(execs[2] > execs[0], "asked again at first: {execs:?}");
        assert_eq!(execs[2], execs[5], "then no more: {execs:?}");
    }

    /// B5: an answer nobody was asked for is dropped, also while the file runs.
    #[test]
    fn an_answer_without_a_question_is_not_kept() {
        let Some(h) = Harness::start("early") else {
            return;
        };
        std::fs::write(h.dir.join("e.bin"), vec![5u8; 4 << 20]).expect("write");
        h.files.control.pause_at.store(1 << 20, Ordering::Relaxed);
        let id = h.files.upload(h.dir.join("e.bin"), h.remote());
        paused_midway(&h);
        h.files.resolve(id, ConflictChoice::Overwrite, false);
        // Someone else's file appears under the name: the question must come.
        std::fs::write(h.dir.join("remote/e.bin"), b"theirs").expect("write");
        std::thread::sleep(Duration::from_millis(100));
        h.files.set_paused(false);
        assert!(matches!(h.next(), Event::Conflict { id: got, .. } if got == id));
        assert_eq!(h.remote_file("e.bin"), b"theirs");
    }

    #[test]
    fn a_waiting_retry_can_be_cancelled_and_does_not_hold_up_the_rest() {
        let Some(h) = Harness::start("retry-cancel") else {
            return;
        };
        h.files.set_retry_wait(Duration::from_secs(3600));
        for n in ["a.bin", "b.bin"] {
            std::fs::write(h.dir.join(n), vec![7u8; 1 << 20]).expect("write");
        }
        h.files.control.stalls.store(1, Ordering::Relaxed);
        let id = h.files.upload(h.dir.join("a.bin"), h.remote());
        assert_eq!(h.retry(), (id, 1));
        h.files.upload(h.dir.join("b.bin"), h.remote());
        h.done();
        h.files.cancel(id);
        assert!(matches!(h.next(), Event::TransferCancelled { id: got, .. } if got == id));
        // A folder waits for its file, and goes with it. Also while paused.
        let dir = h.dir.join("tree");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("c.bin"), vec![7u8; 1 << 20]).expect("write");
        for pause in [false, true] {
            h.files.control.stalls.store(1, Ordering::Relaxed);
            let id = h.files.upload(dir.clone(), h.remote());
            assert_eq!(h.retry(), (id, 1), "reported as the folder's");
            h.files.set_paused(pause);
            h.files.cancel(id);
            let (got, _, s) = h.folder_done();
            assert_eq!((got, s.cancelled, s.files), (id, true, 0));
            h.files.set_paused(false);
        }
        assert!(temp_files_under(&h.dir).is_empty());
    }

    /// TRANSFER_QUEUE_R1 M5: a server with room for one more channel still gets every file checked.
    #[test]
    fn a_refused_checksum_channel_is_tried_once_more_alone() {
        let Some(server) = sftp_server() else {
            return;
        };
        let ch = FakeChannels::new(server, true, true);
        let h = channels_harness("ch-few", ch.clone());
        assert!(matches!(h.next(), Event::Ready { .. }));
        h.files.list(h.remote(), 1);
        assert!(matches!(h.next(), Event::Listing { .. }));
        ch.one_exec.store(true, Ordering::Relaxed);
        for i in 0..12 {
            let src = h.dir.join(format!("f{i}"));
            std::fs::write(&src, vec![i as u8; 300_000]).expect("write");
            h.files.upload(src, h.remote());
        }
        for _ in 0..12 {
            let (at, verified, _) = h.done();
            assert!(
                matches!(verified, Verified::Sha256(_)),
                "{at}: {verified:?}"
            );
        }
        assert!(ch.refused.load(Ordering::Relaxed) > 0, "two ran at once");
    }

    #[test]
    fn local_commit_never_clobbers_a_file_that_appeared() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("rt");
        let dir = std::env::temp_dir().join(format!("mx-commit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let part = dir.join(part_name("f"));
        let target = dir.join("f");
        std::fs::write(&part, b"downloaded").expect("write");
        std::fs::write(&target, b"someone else's").expect("write");
        let r = rt.block_on(commit_local(&part, &target, false));
        assert!(r.is_err(), "must not clobber");
        assert_eq!(std::fs::read(&target).expect("read"), b"someone else's");
        // With the user's explicit overwrite it is an atomic replace.
        rt.block_on(commit_local(&part, &target, true))
            .expect("replace");
        assert_eq!(std::fs::read(&target).expect("read"), b"downloaded");
        assert!(!part.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checksum_output_parsing_and_the_script_needs_no_quoting() {
        let h = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(
            parse_sha256(format!("{h}  /x/y\n").as_bytes()).as_deref(),
            Some(h)
        );
        assert_eq!(
            parse_sha256(format!("\\{}  /x\\ny\n", h.to_uppercase()).as_bytes()).as_deref(),
            Some(h)
        );
        assert_eq!(parse_sha256(b"sha256sum: not found\n"), None);
        assert_eq!(
            parse_sha256(b"\x00\x00\x00\x05\x02"),
            None,
            "sftp-server noise"
        );
        assert_eq!(parse_sha256(b""), None);
        for bad in ['\'', '\\', '!', '\n'] {
            assert!(!HASH_SCRIPT.contains(bad), "{bad:?} would need quoting");
            assert!(!HASH_FIRST_SCRIPT.contains(bad), "{bad:?}");
            assert!(!KEEP_SCRIPT.contains(bad), "{bad:?}");
        }
    }

    #[test]
    fn term_folder_script_needs_no_quoting() {
        for bad in ['\'', '\\', '!', '\n'] {
            assert!(
                !TERM_FOLDER_SCRIPT.contains(bad),
                "{bad:?} would need quoting"
            );
        }
    }

    #[test]
    fn term_folder_answer_is_validated() {
        use TermFolder::*;
        let p = |b: &[u8]| parse_term_folder(b);
        assert_eq!(p(b"bash\n/var/log"), Here("/var/log".into()));
        assert_eq!(p(b"vim\n/opt/My Files"), Here("/opt/My Files".into()));
        assert_eq!(p(b"bash\n/"), Here("/".into()));
        // A remote client or container: the terminal is somewhere else.
        assert_eq!(p(b"ssh\n/home/admin"), Elsewhere("ssh".into()));
        assert_eq!(p(b"telnet\n/"), Elsewhere("telnet".into()));
        // A multiplexer's own folder says nothing about the shell inside it.
        assert_eq!(p(b"tmux: client\n/root"), Unknown);
        // Remote data: anything odd is ignored.
        for bad in [
            &b""[..],
            b"bash",
            b"bash\nrelative/path",
            b"bash\n/tmp/gone (deleted)",
            b"bash\n/a/../etc",
            b"bash\n/a\nb",
            b"bash\n/a\x1b[31m",
            "bash\n/a\u{202e}b".as_bytes(),
            b"\n/tmp",
            b"bash\n/\xff",
        ] {
            assert_eq!(p(bad), Unknown, "{bad:?}");
        }
        let long = format!("bash\n/{}", "a".repeat(5000));
        assert_eq!(p(long.as_bytes()), Unknown);
    }

    #[test]
    fn remote_hostname_is_reported_and_validated() {
        assert_eq!(
            parse_hostname(b"Web01.example.com\n").as_deref(),
            Some("web01.example.com")
        );
        assert_eq!(parse_hostname(b"box\nsecond line"), Some("box".into()));
        assert_eq!(
            parse_hostname(b"\x00\x00\x00\x05\x02"),
            None,
            "sftp-server noise"
        );
        assert_eq!(parse_hostname(b"evil host"), None);
        assert_eq!(parse_hostname(b""), None);
        let Some(server) = sftp_server() else {
            return;
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let _files = Files::spawn(
            Transport::Local(server),
            "host".into(),
            Options::default(),
            move |e| {
                let _ = tx.send(e);
            },
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let mut name = None;
        while name.is_none() && std::time::Instant::now() < deadline {
            if let Ok(Event::RemoteHost { name: n }) = rx.recv_timeout(Duration::from_millis(200)) {
                name = Some(n);
            }
        }
        let local = std::process::Command::new("hostname")
            .output()
            .ok()
            .and_then(|o| parse_hostname(&o.stdout));
        assert_eq!(name, local, "the bound host's own name");
    }

    // ---- SFTP-004: rename, delete, chmod ----

    #[test]
    fn rename_never_replaces_and_rejects_paths() {
        let Some(h) = Harness::start("op-rename") else {
            return;
        };
        std::fs::write(h.dir.join("remote/a.txt"), b"a").expect("write");
        std::fs::write(h.dir.join("remote/b.txt"), b"b").expect("write");
        let rename = |from: &str, to: &str| Op::Rename {
            from: from.into(),
            to: to.into(),
        };
        h.files.operate(h.remote(), rename("a.txt", "b.txt"), 1);
        assert!(matches!(h.next(), Event::OperationFailed { .. }));
        assert!(matches!(h.next(), Event::Listing { generation: 1, .. }));
        assert_eq!(h.remote_file("b.txt"), b"b", "existing target untouched");
        h.files.operate(h.remote(), rename("a.txt", "../escape"), 2);
        assert!(matches!(h.next(), Event::OperationFailed { .. }));
        h.next();
        h.files.operate(h.remote(), rename("a.txt", "c d.txt"), 3);
        let Event::Listing { entries, .. } = h.next() else {
            panic!("listing")
        };
        assert!(entries.iter().any(|e| e.name == "c d.txt"));
        assert!(!h.dir.join("escape").exists());
    }

    #[test]
    fn insides_lists_everything_below_and_follows_no_link() {
        let Some(h) = Harness::start("insides") else {
            return;
        };
        let tree = h.dir.join("remote/tree");
        std::fs::create_dir_all(tree.join("sub/deeper")).expect("mkdir");
        std::fs::create_dir_all(h.dir.join("remote/empty")).expect("mkdir");
        std::fs::write(tree.join("f1"), b"1").expect("write");
        std::fs::write(tree.join("sub/f2"), b"22").expect("write");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&h.dir, tree.join("link")).expect("symlink");
        h.files
            .insides(h.remote(), vec!["tree".into(), "empty".into()], 9);
        let Event::Insides {
            generation: 9,
            found: Ok(found),
        } = h.next()
        else {
            panic!("a list")
        };
        let short: Vec<Vec<(&str, bool, u64)>> = (found.iter())
            .map(|f| {
                f.iter()
                    .map(|i| (i.path.as_str(), i.is_dir, i.size))
                    .collect()
            })
            .collect();
        let of_tree = vec![
            ("f1", false, 1),
            ("sub", true, 0),
            ("sub/f2", false, 2),
            ("sub/deeper", true, 0),
        ];
        assert_eq!(short, [of_tree, vec![]]);
        h.files.insides(h.remote(), vec!["gone".into()], 10);
        assert!(matches!(
            h.next(),
            Event::Insides {
                generation: 10,
                found: Err(NoInsides::Unreadable(_))
            }
        ));
    }

    #[test]
    fn delete_counts_first_removes_links_not_targets_and_needs_recursive_for_folders() {
        let Some(h) = Harness::start("op-delete") else {
            return;
        };
        let tree = h.dir.join("remote/tree");
        std::fs::create_dir_all(tree.join("sub/deeper")).expect("mkdir");
        std::fs::write(tree.join("f1"), b"1").expect("write");
        std::fs::write(tree.join("sub/f2"), b"2").expect("write");
        let outside = h.dir.join("outside");
        std::fs::create_dir_all(&outside).expect("mkdir");
        std::fs::write(outside.join("keep"), b"keep").expect("write");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, tree.join("link")).expect("symlink");

        h.files.count(h.remote(), vec!["tree".into()], 5);
        match h.next() {
            Event::Counted {
                generation,
                items,
                truncated,
            } => {
                let expected = if cfg!(unix) { 6 } else { 5 };
                assert_eq!((generation, items, truncated), (5, expected, false));
            }
            other => panic!("expected Counted, got {other:?}"),
        }

        let delete = |recursive| Op::Delete {
            items: vec![DeleteItem::new("tree", true)],
            recursive,
        };
        h.files.operate(h.remote(), delete(false), 6);
        assert!(
            matches!(h.next(), Event::OperationFailed { .. }),
            "not empty"
        );
        h.next();
        assert!(tree.exists());
        h.files.operate(h.remote(), delete(true), 7);
        assert!(matches!(h.next(), Event::Listing { generation: 7, .. }));
        assert!(!tree.exists());
        assert_eq!(
            std::fs::read(outside.join("keep")).expect("read"),
            b"keep",
            "link target kept"
        );
    }

    /// M4: a folder reached through a link (or swapped for one) is refused, not followed; the cap holds while deleting.
    #[cfg(unix)]
    #[test]
    fn recursive_delete_never_descends_through_a_link() {
        let Some(h) = Harness::start("op-swap") else {
            return;
        };
        let outside = h.dir.join("outside");
        std::fs::create_dir_all(outside.join("sub")).expect("mkdir");
        std::fs::write(outside.join("sub/keep"), b"keep").expect("write");
        std::os::unix::fs::symlink(&outside, h.dir.join("remote/linkdir")).expect("symlink");
        h.files.operate(
            format!("{}/linkdir", h.remote()),
            Op::Delete {
                items: vec![DeleteItem::new("sub", true)],
                recursive: true,
            },
            1,
        );
        match h.next() {
            Event::OperationFailed { message } => {
                assert!(message.contains("link"), "{message}")
            }
            e => panic!("expected a refusal, got {e:?}"),
        }
        assert_eq!(
            std::fs::read(outside.join("sub/keep")).expect("read"),
            b"keep"
        );
        // chmod on a link is refused too (SETSTAT would change the target).
        h.next();
        h.files.operate(
            h.remote(),
            Op::Chmod {
                name: "linkdir".into(),
                mode: 0o777,
            },
            2,
        );
        assert!(matches!(h.next(), Event::OperationFailed { .. }));
    }

    #[test]
    fn chmod_sets_only_permission_bits() {
        let Some(h) = Harness::start("op-chmod") else {
            return;
        };
        let f = h.dir.join("remote/run.sh");
        std::fs::write(&f, b"#!/bin/sh").expect("write");
        h.files.operate(
            h.remote(),
            Op::Chmod {
                name: "run.sh".into(),
                mode: 0o100755,
            },
            1,
        );
        let Event::Listing { entries, .. } = h.next() else {
            panic!("listing")
        };
        let e = entries.iter().find(|e| e.name == "run.sh").expect("entry");
        assert_eq!(e.permissions.map(|p| p & 0o7777), Some(0o755));
    }

    #[test]
    fn open_terminal_here_command_is_constant_plus_base64() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"/var/log/."), "L3Zhci9sb2cvLg==");
        for bad in ['\'', '\\', '!', '\n'] {
            assert!(
                !TERMINAL_HERE_SCRIPT.contains(bad),
                "{bad:?} would need quoting"
            );
        }
        let cmd = terminal_here_command("/srv/x';id;'").expect("cmd");
        let (constant, word) = cmd.rsplit_once(' ').expect("two parts");
        assert_eq!(constant, format!("exec sh -c '{TERMINAL_HERE_SCRIPT}' sh"));
        assert!(
            word.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
        );
        assert_eq!(terminal_here_command("relative"), None);
        assert_eq!(terminal_here_command("-rf"), None);
        assert_eq!(terminal_here_command("/a\0b"), None);
    }

    /// B2: the command lands in exactly the hostile-named folder under every login shell installed here (sh, bash,
    /// zsh, dash, tcsh, fish, busybox sh), and nothing in the name ever runs.
    #[cfg(unix)]
    #[test]
    fn open_terminal_here_is_data_safe_under_every_installed_login_shell() {
        let root = std::env::temp_dir().join(format!("mx-term-here-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        let root = root.canonicalize().expect("canonical");
        // `$SHELL` for the opened pane: prints where it started, then exits.
        let probe = root.join("probe.sh");
        std::fs::write(&probe, "#!/bin/sh\npwd -P > \"$MX_OUT\"\n").expect("write");
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
        }
        let names = [
            "plain",
            "with space",
            "it's",
            "back\\slash",
            r"x\';id;\'",
            "$(touch PWNED)",
            "`touch PWNED`",
            "-leading-dash",
            "new\nline",
            "trailing-newline\n",
            "ü проект",
            "semi;colon && echo PWNED",
        ];
        let mut shells: Vec<Vec<String>> =
            ["/bin/sh", "/bin/bash", "/bin/zsh", "/bin/dash", "/bin/tcsh"]
                .iter()
                .filter(|s| std::path::Path::new(s).exists())
                .map(|s| vec![s.to_string()])
                .collect();
        for (name, args) in [("fish", vec![]), ("busybox", vec!["sh".to_string()])] {
            match std::process::Command::new("which").arg(name).output() {
                Ok(o) if o.status.success() => {
                    let mut v = vec![String::from_utf8_lossy(&o.stdout).trim().to_string()];
                    v.extend(args);
                    shells.push(v);
                }
                _ => eprintln!("{name} not installed; not tested here"),
            }
        }
        for shell in &shells {
            for name in names {
                let dir = root.join(name);
                std::fs::create_dir_all(&dir).expect("mkdir");
                let out = root.join("out");
                let _ = std::fs::remove_file(&out);
                let cmd = terminal_here_command(&dir.display().to_string()).expect("cmd");
                let status = std::process::Command::new(&shell[0])
                    .args(&shell[1..])
                    .arg("-c")
                    .arg(&cmd)
                    .current_dir(&root)
                    .env("SHELL", &probe)
                    .env("MX_OUT", &out)
                    .status()
                    .expect("run shell");
                assert!(status.success(), "{shell:?} {name:?}");
                let landed = std::fs::read_to_string(&out).expect("probe output");
                assert_eq!(
                    landed.strip_suffix('\n').unwrap_or(&landed),
                    dir.display().to_string(),
                    "{shell:?} {name:?}"
                );
                assert!(
                    !root.join("PWNED").exists(),
                    "{shell:?} ran part of {name:?}"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn local_names_are_safe_on_every_platform() {
        assert_eq!(local_name("report.txt").as_deref(), Some("report.txt"));
        assert_eq!(local_name(".."), None);
        assert_eq!(local_name("a/b"), None);
        assert_eq!(local_name(""), None);
        assert_eq!(windows_safe_name("a:b?.txt").as_deref(), Some("a_b_.txt"));
        assert_eq!(windows_safe_name("..\\evil").as_deref(), Some(".._evil"));
        assert_eq!(windows_safe_name("CON").as_deref(), Some("_CON"));
        assert_eq!(windows_safe_name("lpt1.log").as_deref(), Some("_lpt1.log"));
        // Device names Windows also opens as devices (a server can name a file anything).
        for (name, safe) in [
            ("CON .txt", "_CON .txt"),
            ("nul  .tar.gz", "_nul  .tar.gz"),
            ("COM0", "_COM0"),
            ("lpt0.txt", "_lpt0.txt"),
            ("COM¹", "_COM¹"),
            ("LPT³.log", "_LPT³.log"),
            ("CONIN$", "_CONIN$"),
            ("conout$.txt", "_conout$.txt"),
        ] {
            assert_eq!(windows_safe_name(name).as_deref(), Some(safe), "{name}");
        }
        // Not devices: longer stems, other characters, a device name later in the name.
        for name in [
            "CONSOLE",
            "COM10",
            "LPT",
            "COMX.txt",
            "my.CON",
            "AUXILIARY.doc",
            "COM1a",
        ] {
            assert_eq!(windows_safe_name(name).as_deref(), Some(name), "{name}");
        }
        assert_eq!(
            windows_safe_name("trailing. ").as_deref(),
            Some("trailing__")
        );
        assert_eq!(numbered("report.txt", 2), "report (2).txt");
        assert_eq!(numbered(".bashrc", 1), ".bashrc (1)");
        assert_eq!(numbered("archive", 3), "archive (3)");
    }

    // ---- XFER-102: conflict policy ----

    fn set_mtime(path: &Path, secs: u64) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .and_then(|f| f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(secs)))
            .expect("mtime");
    }

    impl Harness {
        /// A local source file and an existing remote file with the same name.
        fn clash(&self, name: &str, mine: &[u8], theirs: &[u8]) -> PathBuf {
            let src = self.dir.join(name);
            std::fs::write(&src, mine).expect("write");
            std::fs::write(self.dir.join("remote").join(name), theirs).expect("write");
            src
        }

        fn remote_file(&self, name: &str) -> Vec<u8> {
            std::fs::read(self.dir.join("remote").join(name)).unwrap_or_default()
        }

        fn conflict(&self) -> (u64, String, u64, u64) {
            match self.next() {
                Event::Conflict {
                    id,
                    target,
                    local_size,
                    remote_size,
                    ..
                } => (id, target, local_size, remote_size),
                other => panic!("expected Conflict, got {other:?}"),
            }
        }

        fn skipped(&self) -> u64 {
            match self.next() {
                Event::TransferSkipped { id, .. } => id,
                other => panic!("expected TransferSkipped, got {other:?}"),
            }
        }
    }

    #[test]
    fn upload_conflicts_ask_by_default_and_each_answer_lands_right() {
        let Some(h) = Harness::start("conflict-up") else {
            return;
        };
        let src = h.clash("c.txt", b"mine!", b"old");

        // Ask is the default; while the question waits, browsing still answers.
        let id = h.files.upload(src.clone(), h.remote());
        let (cid, target, local_size, remote_size) = h.conflict();
        assert_eq!((cid, local_size, remote_size), (id, 5, 3));
        assert_eq!(target, format!("{}/c.txt", h.remote()));
        h.files.list(h.remote(), 21);
        assert!(matches!(h.next(), Event::Listing { generation: 21, .. }));
        h.files.resolve(id, ConflictChoice::Skip, false);
        assert_eq!(h.skipped(), id);
        assert_eq!(
            h.remote_file("c.txt"),
            b"old",
            "skip keeps the server's file"
        );

        // Rename keeps both.
        let id = h.files.upload(src.clone(), h.remote());
        h.conflict();
        h.files.resolve(id, ConflictChoice::Rename, false);
        let (at, _, commit) = h.done();
        assert_eq!(at, format!("{}/c (1).txt", h.remote()));
        assert_eq!(commit, Commit::Link);
        assert_eq!(h.remote_file("c (1).txt"), b"mine!");
        assert_eq!(h.remote_file("c.txt"), b"old");

        // Overwrite replaces atomically with posix-rename.
        let id = h.files.upload(src.clone(), h.remote());
        h.conflict();
        h.files.resolve(id, ConflictChoice::Overwrite, false);
        let (_, _, commit) = h.done();
        assert_eq!(commit, Commit::PosixRename);
        assert_eq!(h.remote_file("c.txt"), b"mine!");

        // Newer only: the server's copy is newer → skipped; older → replaced.
        std::fs::write(&src, b"v2").expect("write");
        set_mtime(&src, 1_700_000_000);
        set_mtime(&h.dir.join("remote/c.txt"), 1_800_000_000);
        let id = h.files.upload(src.clone(), h.remote());
        h.conflict();
        h.files.resolve(id, ConflictChoice::NewerOnly, false);
        assert_eq!(h.skipped(), id);
        assert_eq!(h.remote_file("c.txt"), b"mine!");
        set_mtime(&h.dir.join("remote/c.txt"), 1_600_000_000);
        let id = h.files.upload(src, h.remote());
        h.conflict();
        h.files.resolve(id, ConflictChoice::NewerOnly, false);
        h.done();
        assert_eq!(h.remote_file("c.txt"), b"v2");
        assert!(h.leftovers().is_empty(), "left behind: {:?}", h.leftovers());
    }

    /// M1: an answer covers the file the question showed. If that file changes before the answer is applied, the
    /// user is asked again with the new size; nothing is replaced on the old answer.
    #[test]
    fn overwrite_applies_only_to_the_file_that_was_shown() {
        let Some(h) = Harness::start("conflict-stale") else {
            return;
        };
        let src = h.clash("s.txt", b"mine", b"theirs");
        let id = h.files.upload(src, h.remote());
        let (_, _, _, shown) = h.conflict();
        assert_eq!(shown, 6);
        // A colleague saves a new version while the question is open.
        std::fs::write(h.dir.join("remote/s.txt"), b"colleague's newer save").expect("write");
        h.files.resolve(id, ConflictChoice::Overwrite, false);
        let (again, _, _, now) = h.conflict();
        assert_eq!((again, now), (id, 22), "asked again about the changed file");
        assert_eq!(h.remote_file("s.txt"), b"colleague's newer save");
        h.files.resolve(id, ConflictChoice::Overwrite, false);
        h.done();
        assert_eq!(h.remote_file("s.txt"), b"mine");
    }

    /// M7: a question doesn't hold up the queue: a later transfer without a conflict finishes first.
    #[test]
    fn an_unanswered_conflict_does_not_stall_other_transfers() {
        let Some(h) = Harness::start("conflict-park") else {
            return;
        };
        let clash = h.clash("x.txt", b"new", b"old");
        let free = h.dir.join("free.txt");
        std::fs::write(&free, b"no conflict").expect("write");
        let waiting = h.files.upload(clash, h.remote());
        let other = h.files.upload(free, h.remote());
        let (cid, ..) = h.conflict();
        assert_eq!(cid, waiting);
        match h.next() {
            Event::TransferDone { id, .. } => assert_eq!(id, other, "overtook the question"),
            e => panic!("expected the free upload to finish, got {e:?}"),
        }
        h.files.resolve(waiting, ConflictChoice::Overwrite, false);
        h.done();
        assert_eq!(h.remote_file("x.txt"), b"new");
    }

    #[test]
    fn download_conflicts_use_the_same_policy() {
        let Some(h) = Harness::start("conflict-down") else {
            return;
        };
        std::fs::write(h.dir.join("remote/d.txt"), b"server").expect("write");
        std::fs::write(h.local().join("d.txt"), b"local!").expect("write");
        let id = h.files.download(format!("{}/d.txt", h.remote()), h.local());
        let (_, target, local_size, remote_size) = h.conflict();
        assert_eq!(target, h.local().join("d.txt").display().to_string());
        assert_eq!((local_size, remote_size), (6, 6));
        h.files.resolve(id, ConflictChoice::Rename, false);
        let (at, ..) = h.done();
        assert_eq!(PathBuf::from(&at), h.local().join("d (1).txt"));
        assert_eq!(
            std::fs::read(h.local().join("d.txt")).expect("read"),
            b"local!"
        );

        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        h.files.download(format!("{}/d.txt", h.remote()), h.local());
        h.done();
        assert_eq!(
            std::fs::read(h.local().join("d.txt")).expect("read"),
            b"server"
        );
        assert!(h.leftovers().is_empty());
    }

    #[test]
    fn apply_to_all_covers_the_rest_of_the_batch_only() {
        let Some(h) = Harness::start("conflict-all") else {
            return;
        };
        let srcs: Vec<PathBuf> = ["a", "b", "c"]
            .iter()
            .map(|n| h.clash(n, b"new", b"old"))
            .collect();
        let ids = h.files.upload_batch(srcs.clone(), h.remote());
        // Every conflict of the batch is asked (the queue doesn't stop at the first one) …
        let asked: Vec<u64> = (0..3).map(|_| h.conflict().0).collect();
        assert_eq!(asked, ids);
        // … and one answer with "apply to all" settles all of them.
        h.files.resolve(ids[0], ConflictChoice::Skip, true);
        let mut skipped: Vec<u64> = (0..3).map(|_| h.skipped()).collect();
        skipped.sort_unstable();
        assert_eq!(skipped, ids);
        // A new batch asks again.
        let ids = h.files.upload_batch(srcs, h.remote());
        let asked: Vec<u64> = (0..3).map(|_| h.conflict().0).collect();
        assert_eq!(asked, ids);
        h.files.resolve(ids[0], ConflictChoice::Overwrite, false);
        h.done();
        h.files.cancel(ids[2]);
        assert!(matches!(h.next(), Event::TransferCancelled { .. }));
        h.files.resolve(ids[1], ConflictChoice::Overwrite, true);
        h.done();
        assert_eq!(
            (h.remote_file("a"), h.remote_file("b"), h.remote_file("c")),
            (b"new".to_vec(), b"new".to_vec(), b"old".to_vec())
        );
    }

    /// Drag-out (SFTP-108): items whose destinations arrive one by one still form one batch. Each existing name is
    /// asked about, one "apply to all" answer settles the rest of that batch, and a new batch asks again.
    #[test]
    fn download_in_shares_one_batch_across_calls() {
        let Some(h) = Harness::start("download-in-batch") else {
            return;
        };
        for n in ["a", "b", "c"] {
            std::fs::write(h.dir.join("remote").join(n), b"server").expect("write");
            std::fs::write(h.local().join(n), b"local").expect("write");
        }
        let batch = h.files.begin_batch();
        let ids: Vec<u64> = ["a", "b", "c"]
            .iter()
            .map(|n| {
                h.files.download_in(
                    batch,
                    format!("{}/{n}", h.remote()),
                    h.local(),
                    Mode::Copy,
                    ExistingFolder::KeepBoth,
                )
            })
            .collect();
        let asked: Vec<u64> = (0..3).map(|_| h.conflict().0).collect();
        assert_eq!(asked, ids);
        h.files.resolve(ids[0], ConflictChoice::Skip, true);
        let mut skipped: Vec<u64> = (0..3).map(|_| h.skipped()).collect();
        skipped.sort_unstable();
        assert_eq!(skipped, ids);
        // Another batch is another scope: it asks again.
        let other = h.files.begin_batch();
        let id = h.files.download_in(
            other,
            format!("{}/a", h.remote()),
            h.local(),
            Mode::Copy,
            ExistingFolder::KeepBoth,
        );
        assert_eq!(h.conflict().0, id);
        h.files.resolve(id, ConflictChoice::Skip, false);
        assert_eq!(h.skipped(), id);
        for n in ["a", "b", "c"] {
            assert_eq!(std::fs::read(h.local().join(n)).expect("read"), b"local");
        }
        assert!(h.leftovers().is_empty(), "{:?}", h.leftovers());
    }

    /// Drag-out (SFTP-108): a download into a dropped-on folder that is cancelled, or whose connection goes away,
    /// leaves no temporary file there and nothing under the final name.
    #[test]
    fn download_in_cancelled_or_dropped_leaves_no_temp_files() {
        for drop_engine in [false, true] {
            let Some(server) = sftp_server() else {
                eprintln!("no sftp-server on this machine; engine test skipped");
                return;
            };
            // Not the Harness: this test drops the engine and then looks at the folder.
            let dir = std::env::temp_dir().join(format!(
                "mx-files-download-in-stop-{drop_engine}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("remote")).expect("mkdir");
            std::fs::create_dir_all(dir.join("local")).expect("mkdir");
            let dir = dir.canonicalize().expect("canonical");
            let local = dir.join("local");
            std::fs::File::create(dir.join("remote/big.bin"))
                .and_then(|f| f.set_len(1 << 30))
                .expect("sparse file");
            // Removes the fixture even when an assertion fails (the copy may be large).
            struct Cleanup(PathBuf);
            impl Drop for Cleanup {
                fn drop(&mut self) {
                    let _ = std::fs::remove_dir_all(&self.0);
                }
            }
            let _cleanup = Cleanup(dir.clone());
            let (tx, rx) = std::sync::mpsc::channel();
            let files = Files::spawn(
                Transport::Local(server),
                "download-in-stop".into(),
                Options::default(),
                move |e| {
                    let _ = tx.send(e);
                },
            );
            let batch = files.begin_batch();
            let id = files.download_in(
                batch,
                dir.join("remote/big.bin").display().to_string(),
                local.clone(),
                Mode::Copy,
                ExistingFolder::KeepBoth,
            );
            loop {
                match rx.recv_timeout(Duration::from_secs(20)).expect("event") {
                    Event::TransferProgress { id: p, .. } if p == id => break,
                    Event::TransferDone { .. } => panic!("finished before it could be stopped"),
                    _ => {}
                }
            }
            if drop_engine {
                drop(files);
            } else {
                files.cancel(id);
                loop {
                    match rx.recv_timeout(Duration::from_secs(20)).expect("event") {
                        Event::TransferCancelled { id: c, .. } if c == id => break,
                        Event::TransferDone { .. } => panic!("finished after the cancel"),
                        _ => {}
                    }
                }
            }
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while !temp_files_under(&local).is_empty() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(
                temp_files_under(&local).is_empty(),
                "{:?}",
                temp_files_under(&local)
            );
            assert!(!local.join("big.bin").exists());
        }
    }

    #[test]
    fn cancelling_a_question_or_dropping_the_handle_writes_nothing() {
        let Some(h) = Harness::start("conflict-cancel") else {
            return;
        };
        let src = h.clash("q.txt", b"new", b"old");
        let id = h.files.upload(src.clone(), h.remote());
        h.conflict();
        h.files.cancel(id);
        assert!(matches!(h.next(), Event::TransferCancelled { .. }));
        // An answer after the cancel is ignored.
        h.files.resolve(id, ConflictChoice::Overwrite, false);
        h.files.list(h.remote(), 3);
        assert!(matches!(h.next(), Event::Listing { generation: 3, .. }));
        assert_eq!(h.remote_file("q.txt"), b"old");
        assert!(h.leftovers().is_empty());
    }

    fn fallback(tag: &str, fail: Fail) -> Option<Harness> {
        Harness::with(
            tag,
            Options {
                posix_rename: false,
                fail,
                ..Options::default()
            },
        )
    }

    #[test]
    fn replacing_without_posix_rename_uses_the_fallback_and_reports_it() {
        let Some(h) = fallback("conflict-fallback", Fail::default()) else {
            return;
        };
        let src = h.clash("r.txt", b"replacement", b"original");
        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        h.files.upload(src, h.remote());
        let (_, _, commit) = h.done();
        assert_eq!(commit, Commit::ReplaceFallback);
        assert_eq!(h.remote_file("r.txt"), b"replacement");
        assert!(h.leftovers().is_empty(), "left behind: {:?}", h.leftovers());
    }

    /// M2: a failed second rename puts the old file back and says so.
    #[test]
    fn a_failed_replace_restores_the_old_file() {
        let fail = Fail {
            second_rename: true,
            restore: false,
            ..Fail::default()
        };
        let Some(h) = fallback("fallback-restore", fail) else {
            return;
        };
        let src = h.clash("r.txt", b"replacement", b"original");
        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        h.files.upload(src, h.remote());
        match h.next() {
            Event::TransferFailed { message, .. } => {
                assert!(message.contains("old file is back"), "{message}")
            }
            e => panic!("expected failure, got {e:?}"),
        }
        assert_eq!(h.remote_file("r.txt"), b"original");
        assert!(h.leftovers().is_empty(), "left behind: {:?}", h.leftovers());
    }

    /// M2: when putting the old file back fails too, nothing is deleted and the message says where both files are.
    #[test]
    fn a_failed_restore_keeps_both_files_and_says_where() {
        let fail = Fail {
            second_rename: true,
            restore: true,
            ..Fail::default()
        };
        let Some(h) = fallback("fallback-lost", fail) else {
            return;
        };
        let src = h.clash("r.txt", b"replacement", b"original");
        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        h.files.upload(src, h.remote());
        let message = match h.next() {
            Event::TransferFailed { message, .. } => message,
            e => panic!("expected failure, got {e:?}"),
        };
        assert!(
            message.contains("putting the old file back failed"),
            "{message}"
        );
        let left = h.leftovers();
        assert_eq!(
            left.len(),
            2,
            "the set-aside old file and the upload: {left:?}"
        );
        for name in left {
            assert!(message.contains(&name), "{message} names {name}");
            let data = h.remote_file(&name);
            assert!(data == b"original" || data == b"replacement");
        }
    }

    /// One file that a person overwrites: the question says that there are two steps. Not for a file of a folder, nor where
    /// one step does it.
    #[test]
    fn the_question_says_that_it_takes_two_steps() {
        for (tag, posix_rename) in [("ask-one", true), ("ask-two", false)] {
            let options = Options {
                posix_rename,
                ..Options::default()
            };
            let Some(h) = Harness::with(tag, options) else {
                return;
            };
            let src = h.clash("r.txt", b"replacement", b"original");
            h.files.upload(src, h.remote());
            let Event::Conflict { id, two_steps, .. } = h.next() else {
                panic!("a question")
            };
            assert_eq!(two_steps, !posix_rename);
            h.files.resolve(id, ConflictChoice::Skip, false);
            assert!(matches!(h.next(), Event::TransferSkipped { .. }));

            let folder = h.dir.join("folder");
            std::fs::create_dir_all(&folder).expect("mkdir");
            std::fs::create_dir_all(h.dir.join("remote/folder")).expect("mkdir");
            std::fs::write(folder.join("in"), b"new one").expect("write");
            std::fs::write(h.dir.join("remote/folder/in"), b"old").expect("write");
            h.files.upload(folder, h.remote());
            let Event::Conflict { two_steps, .. } = h.next() else {
                panic!("a question")
            };
            assert!(!two_steps);
        }
    }

    /// The connection ends between the two steps: the next one looks, names what is there and removes nothing.
    #[test]
    fn the_next_connection_looks_at_a_replacement_that_was_cut() {
        let fail = Fail {
            second_rename: true,
            restore: true,
            ..Fail::default()
        };
        let Some(h) = fallback("fallback-cut", fail) else {
            return;
        };
        let kept = Arc::new(Kept::default());
        h.files.set_kept(kept.clone());
        let src = h.clash("r.txt", b"replacement", b"original");
        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        h.files.upload(src, h.remote());
        assert!(matches!(h.next(), Event::TransferFailed { .. }));
        assert_eq!(kept.len_stranded(), 1);
        let again = || {
            let (tx, rx) = std::sync::mpsc::channel();
            let server = Transport::Local(sftp_server().expect("there"));
            let files = Files::spawn(server, "again".into(), Options::default(), move |e| {
                let _ = tx.send(e);
            });
            files.set_kept(kept.clone());
            (files, rx)
        };
        let (_first, rx) = again();
        let cut = loop {
            match rx.recv_timeout(Duration::from_secs(20)).expect("event") {
                Event::ReplaceCut { target, old, new } => break (target, old, new),
                _ => continue,
            }
        };
        assert_eq!(cut.0, format!("{}/r.txt", h.remote()));
        let read = |p: Option<String>| std::fs::read(p.expect("there")).expect("read");
        assert_eq!(read(cut.1), b"original");
        assert_eq!(read(cut.2), b"replacement");
        assert_eq!((h.leftovers().len(), kept.len_stranded()), (2, 0));

        // Nobody was told: what is of no use goes, as long as the file is there.
        let at = |n: &str| format!("{}/{n}", h.remote());
        let (target, old, part) = (at("s.txt"), at(".s.old"), at(".s.part"));
        let replaced = |told| Stranded {
            path: old.clone(),
            owner: None,
            what: Rest::Replaced {
                target: target.clone(),
                part: part.clone(),
                size: Some(3),
                told,
            },
        };
        for (told, new, stays) in [
            (false, &b"new"[..], false),
            (true, b"new", true),
            (false, b"other", true),
        ] {
            std::fs::write(&target, new).expect("write");
            std::fs::write(&old, b"old").expect("write");
            kept.strand(replaced(told));
            assert_eq!(kept.replacing().len(), usize::from(!told));
            let (_files, rx) = again();
            while kept.len_stranded() > 0 {
                std::thread::sleep(Duration::from_millis(20));
            }
            // It is taken off the list before the look.
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(std::path::Path::new(&old).exists(), stays, "{told} {new:?}");
            assert!(!rx.try_iter().any(|e| matches!(e, Event::ReplaceCut { .. })));
        }
    }

    // ---- Folder transfers (FTP_COMMANDER_R1 M1, M9) ----

    impl Harness {
        fn folder_done(&self) -> (u64, String, FolderSummary) {
            match self.next() {
                Event::FolderDone {
                    id, at, summary, ..
                } => (id, at, summary),
                other => panic!("expected FolderDone, got {other:?}"),
            }
        }

        /// The next event that isn't folder progress.
        fn next_quiet(&self) -> Event {
            loop {
                match self.next() {
                    Event::FolderProgress { .. } => continue,
                    e => return e,
                }
            }
        }
    }

    /// Every MyXterm temporary or set-aside file anywhere below `dir`.
    fn temp_files_under(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.filter_map(Result::ok) {
                let name = e.file_name().to_string_lossy().into_owned();
                if is_temp_name(&name) {
                    out.push(e.path().display().to_string());
                }
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    stack.push(e.path());
                }
            }
        }
        out
    }

    /// A small tree: two files, an empty folder, a nested folder, a link to a folder and a link to a file.
    #[cfg(unix)]
    fn make_tree(root: &Path) -> Vec<u8> {
        let big: Vec<u8> = (0..(CHUNK as u32 + 4099))
            .map(|i| (i % 253) as u8)
            .collect();
        std::fs::create_dir_all(root.join("empty")).expect("mkdir");
        std::fs::create_dir_all(root.join("sub/deeper")).expect("mkdir");
        std::fs::write(root.join("a.txt"), b"alpha").expect("write");
        std::fs::write(root.join("sub/b.bin"), &big).expect("write");
        std::fs::write(root.join("sub/deeper/c.txt"), b"").expect("write");
        std::os::unix::fs::symlink("/", root.join("dirlink")).expect("symlink");
        std::os::unix::fs::symlink("a.txt", root.join("filelink")).expect("symlink");
        big
    }

    #[cfg(unix)]
    #[test]
    fn folders_copy_both_ways_with_empty_folders_and_links_never_followed() {
        let Some(h) = Harness::start("tree") else {
            return;
        };
        let src = h.dir.join("src");
        let big = make_tree(&src);
        let up = h.files.upload_batch(vec![src.clone()], h.remote())[0];
        let (id, at, s) = h.folder_done();
        assert_eq!(id, up);
        assert_eq!(at, format!("{}/src", h.remote()));
        assert_eq!((s.files, s.folders), (3, 4), "{s:?}");
        assert_eq!(
            s.links_skipped, 2,
            "links are counted, never followed: {s:?}"
        );
        assert_eq!(s.failed, 0, "{s:?}");
        assert_eq!(s.bytes, 5 + big.len() as u64);
        let r = h.dir.join("remote/src");
        assert_eq!(std::fs::read(r.join("a.txt")).expect("read"), b"alpha");
        assert_eq!(std::fs::read(r.join("sub/b.bin")).expect("read"), big);
        assert!(r.join("sub/deeper/c.txt").is_file());
        assert!(r.join("empty").is_dir(), "empty folders are created");
        assert!(std::fs::symlink_metadata(r.join("dirlink")).is_err());
        assert!(std::fs::symlink_metadata(r.join("filelink")).is_err());
        assert!(!s.complete(), "links left out are reported");
        assert!(
            s.describe().contains("2 links not followed"),
            "{}",
            s.describe()
        );

        // A link loop on the server is not followed either; the tree comes back byte for byte.
        std::os::unix::fs::symlink(".", r.join("sub/loop")).expect("symlink");
        h.files
            .download_batch(vec![format!("{}/src", h.remote())], h.local());
        let (_, at, s) = h.folder_done();
        assert_eq!(PathBuf::from(&at), h.local().join("src"));
        assert_eq!((s.files, s.folders, s.links_skipped), (3, 4, 1), "{s:?}");
        let l = h.local().join("src");
        assert_eq!(std::fs::read(l.join("sub/b.bin")).expect("read"), big);
        assert_eq!(
            sha256_hex(&std::fs::read(l.join("a.txt")).expect("read")),
            sha256_hex(b"alpha")
        );
        assert!(l.join("empty").is_dir());
        assert!(std::fs::symlink_metadata(l.join("sub/loop")).is_err());
        assert!(
            temp_files_under(&h.dir).is_empty(),
            "{:?}",
            temp_files_under(&h.dir)
        );

        // A link to a folder at the top is refused (links are never followed), and a file in the way of a folder too.
        h.files.upload_batch(vec![src.join("dirlink")], h.remote());
        match h.next_quiet() {
            Event::TransferFailed { message, .. } => assert!(message.contains("link"), "{message}"),
            e => panic!("expected the folder link to be refused, got {e:?}"),
        }
        std::fs::write(h.dir.join("remote/blocked"), b"x").expect("write");
        let blocked = h.dir.join("blocked");
        std::fs::create_dir_all(&blocked).expect("mkdir");
        h.files.upload(blocked, h.remote());
        assert!(matches!(h.next_quiet(), Event::TransferFailed { .. }));
        assert_eq!(
            std::fs::read(h.dir.join("remote/blocked")).expect("read"),
            b"x"
        );
    }

    #[test]
    fn folder_conflicts_are_asked_per_file_and_apply_to_all_covers_the_folder() {
        let Some(h) = Harness::start("tree-conflict") else {
            return;
        };
        let src = h.dir.join("docs");
        std::fs::create_dir_all(src.join("inner")).expect("mkdir");
        for (p, d) in [("one.txt", "1"), ("two.txt", "2"), ("inner/three.txt", "3")] {
            std::fs::write(src.join(p), d).expect("write");
        }
        let first = h.files.upload(src.clone(), h.remote());
        assert_eq!(h.folder_done().0, first);
        for (p, d) in [
            ("one.txt", "1!"),
            ("two.txt", "2!"),
            ("inner/three.txt", "3!"),
        ] {
            std::fs::write(src.join(p), d).expect("write");
        }
        // Again: the folder is merged into, and every existing file is a question of its own.
        let tree = h.files.upload(src, h.remote());
        let (child, folder) = match h.next_quiet() {
            Event::Conflict { id, folder, .. } => (id, folder),
            e => panic!("expected a conflict, got {e:?}"),
        };
        assert_eq!(folder, Some(tree), "the question names its folder transfer");
        assert_ne!(child, tree);
        h.files.resolve(child, ConflictChoice::Overwrite, true);
        let mut conflicts = 0;
        let s = loop {
            match h.next_quiet() {
                Event::Conflict { id, .. } => {
                    // Asked before the answer reached the loop: answering it covers the rest too.
                    conflicts += 1;
                    h.files.resolve(id, ConflictChoice::Overwrite, true);
                }
                Event::FolderDone { id, summary, .. } => {
                    assert_eq!(id, tree);
                    break summary;
                }
                e => panic!("unexpected {e:?}"),
            }
        };
        assert!(conflicts <= 2);
        assert_eq!((s.files, s.skipped, s.failed), (3, 0, 0), "{s:?}");
        assert!(s.complete());
        let r = h.dir.join("remote/docs");
        assert_eq!(
            std::fs::read(r.join("inner/three.txt")).expect("read"),
            b"3!"
        );
        assert_eq!(std::fs::read(r.join("one.txt")).expect("read"), b"1!");
    }

    /// Files dock (FABLE_FILES_MULTI M3): a downloaded folder never merges into a local folder of its name; it is
    /// copied beside it, and a file or a link in the way is never written through either.
    #[cfg(unix)]
    #[test]
    fn keep_both_never_merges_a_downloaded_folder_into_an_existing_one() {
        let Some(h) = Harness::start("tree-keep-both") else {
            return;
        };
        let r = h.dir.join("remote/logs");
        std::fs::create_dir_all(r.join("inner")).expect("mkdir");
        std::fs::write(r.join("new.txt"), b"server").expect("write");
        std::fs::write(r.join("inner/x"), b"x").expect("write");
        // What the user already has locally: a folder of that name with a file the server's tree doesn't have.
        let mine = h.local().join("logs");
        std::fs::create_dir_all(&mine).expect("mkdir");
        std::fs::write(mine.join("mine.txt"), b"mine").expect("write");
        // A link named like the next free name must not be written through.
        let outside = h.dir.join("outside");
        std::fs::create_dir_all(&outside).expect("mkdir");
        std::os::unix::fs::symlink(&outside, h.local().join("logs (1)")).expect("symlink");

        let remote = format!("{}/logs", h.remote());
        h.files.download_batch_with(
            vec![remote.clone()],
            h.local(),
            Mode::Copy,
            ExistingFolder::KeepBoth,
        );
        let (_, at, s) = h.folder_done();
        assert_eq!(PathBuf::from(&at), h.local().join("logs (2)"), "{s:?}");
        assert_eq!((s.files, s.failed), (2, 0), "{s:?}");
        let copy = h.local().join("logs (2)");
        assert_eq!(
            std::fs::read(copy.join("new.txt")).expect("read"),
            b"server"
        );
        assert_eq!(std::fs::read(copy.join("inner/x")).expect("read"), b"x");
        // The existing folder is exactly as it was; nothing went through the link.
        let names: Vec<String> = std::fs::read_dir(&mine)
            .expect("read_dir")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["mine.txt".to_string()]);
        assert_eq!(std::fs::read_dir(&outside).expect("read_dir").count(), 0);

        // The default (the Commander) still merges, asking only about files that exist.
        h.files.download_batch(vec![remote], h.local());
        let (_, at, s) = h.folder_done();
        assert_eq!(PathBuf::from(&at), mine);
        assert_eq!(s.failed, 0, "{s:?}");
        assert!(mine.join("new.txt").is_file() && mine.join("mine.txt").is_file());
    }

    /// Two picked files, and a file in two picked folders, that this computer's disk takes for one: "replace all" is
    /// about what was there before, so neither replaces the other and a move keeps what wasn't saved. (See also
    /// tests/s3.rs, where one remote folder has both names.)
    #[test]
    fn picked_names_the_disk_takes_for_one_never_replace_each_other() {
        let Some(h) = Harness::start("fold") else {
            return;
        };
        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        let r = h.dir.join("remote");
        let picks = [["x/F.txt", "y/f.txt"], ["x/Dir", "y/dir"]];
        for d in ["x/Dir", "y/dir"] {
            std::fs::create_dir_all(r.join(d)).expect("mkdir");
        }
        for (pick, files) in picks.iter().zip([picks[0], ["x/Dir/a", "y/dir/a"]]) {
            for f in files {
                std::fs::write(r.join(f), f).expect("write");
            }
            let picked = pick.map(|p| format!("{}/{p}", h.remote()));
            h.files
                .download_batch_as(picked.to_vec(), h.local(), Mode::Move);
            for _ in pick {
                h.next();
            }
            let here: Vec<String> = ["F.txt", "f.txt", "Dir/a", "dir/a"]
                .iter()
                .filter_map(|p| std::fs::read_to_string(h.local().join(p)).ok())
                .collect();
            for f in files {
                assert_ne!(here.iter().any(|d| d == f), r.join(f).exists(), "{f}");
            }
        }
    }

    /// FABLE_FILES_MULTI M1: a delete is bound to the kinds the confirmation showed. A name shown as a file that is a
    /// folder by now (or the other way round) stops the whole delete before anything is removed.
    #[test]
    fn delete_refuses_items_whose_kind_changed_and_reports_partial_progress() {
        let Some(h) = Harness::start("op-kinds") else {
            return;
        };
        let r = h.dir.join("remote");
        std::fs::write(r.join("a.txt"), b"a").expect("write");
        std::fs::create_dir_all(r.join("was-a-file/deep")).expect("mkdir");
        std::fs::write(r.join("was-a-file/deep/keep"), b"keep").expect("write");
        std::fs::write(r.join("b.txt"), b"b").expect("write");
        h.files.operate(
            h.remote(),
            Op::Delete {
                items: vec![
                    DeleteItem::new("a.txt", false),
                    // The user saw a file here; it is a folder now.
                    DeleteItem::new("was-a-file", false),
                    DeleteItem::new("b.txt", false),
                ],
                recursive: true,
            },
            1,
        );
        match h.next() {
            Event::OperationFailed { message } => {
                assert!(message.contains("changed since"), "{message}");
                assert!(message.contains("nothing was deleted"), "{message}");
            }
            e => panic!("expected a refusal, got {e:?}"),
        }
        h.next();
        assert!(r.join("a.txt").is_file(), "nothing was deleted");
        assert!(r.join("b.txt").is_file());
        assert!(r.join("was-a-file/deep/keep").is_file());

        // A name that is gone stops it too.
        h.files.operate(
            h.remote(),
            Op::Delete {
                items: vec![
                    DeleteItem::new("a.txt", false),
                    DeleteItem::new("gone.txt", false),
                ],
                recursive: false,
            },
            2,
        );
        assert!(matches!(h.next(), Event::OperationFailed { .. }));
        h.next();
        assert!(r.join("a.txt").is_file());

        // Several items as shown: all go; the folder only because it was shown as one.
        h.files.operate(
            h.remote(),
            Op::Delete {
                items: vec![
                    DeleteItem::new("a.txt", false),
                    DeleteItem::new("was-a-file", true),
                    DeleteItem::new("b.txt", false),
                ],
                recursive: true,
            },
            3,
        );
        assert!(matches!(h.next(), Event::Listing { generation: 3, .. }));
        assert!(!r.join("a.txt").exists() && !r.join("b.txt").exists());
        assert!(!r.join("was-a-file").exists());

        // A failure half-way says how far it got.
        std::fs::write(r.join("c.txt"), b"c").expect("write");
        std::fs::create_dir_all(r.join("full/x")).expect("mkdir");
        h.files.operate(
            h.remote(),
            Op::Delete {
                items: vec![
                    DeleteItem::new("c.txt", false),
                    // Shown as a folder, but deleted without `recursive`: refused because it isn't empty.
                    DeleteItem::new("full", true),
                ],
                recursive: false,
            },
            4,
        );
        match h.next() {
            Event::OperationFailed { message } => {
                assert!(message.starts_with("deleted 1 of 2"), "{message}");
            }
            e => panic!("expected a partial failure, got {e:?}"),
        }
    }

    #[test]
    fn cancelling_a_folder_stops_it_and_leaves_no_temp_files() {
        let Some(h) = Harness::start("tree-cancel") else {
            return;
        };
        let src = h.dir.join("bulk");
        std::fs::create_dir_all(&src).expect("mkdir");
        std::fs::File::create(src.join("a-big.bin"))
            .and_then(|f| f.set_len(512 << 20))
            .expect("sparse file");
        for i in 0..400 {
            std::fs::write(src.join(format!("z{i:03}.txt")), b"later").expect("write");
        }
        let id = h.files.upload(src, h.remote());
        // Wait until the big file is running, then cancel the folder. Small files go on beside it until then.
        loop {
            match h.rx.recv_timeout(Duration::from_secs(20)).expect("event") {
                Event::TransferProgress { id: p, .. } if p == id => break,
                Event::FolderDone { .. } => panic!("finished before it could be cancelled"),
                _ => {}
            }
        }
        h.files.cancel(id);
        let (_, _, s) = h.folder_done();
        assert!(s.cancelled, "{s:?}");
        assert!(s.files < 400, "nothing after the cancel was copied: {s:?}");
        assert!(!h.dir.join("remote/bulk/a-big.bin").exists());
        assert!(!h.dir.join("remote/bulk/z399.txt").exists());
        assert!(
            temp_files_under(&h.dir).is_empty(),
            "{:?}",
            temp_files_under(&h.dir)
        );
    }

    /// Folders are walked lazily, so a tree bigger than the transfer queue's cap is copied in full.
    #[test]
    fn a_folder_bigger_than_the_queue_cap_is_copied_in_full() {
        let Some(h) = Harness::start("tree-big") else {
            return;
        };
        h.files.set_checksum(false); // 1,200 helper processes would only slow the test down
        let src = h.dir.join("many");
        let n = MAX_QUEUED_TRANSFERS + 200;
        for i in 0..n {
            let d = src.join(format!("d{}", i % 10));
            std::fs::create_dir_all(&d).expect("mkdir");
            std::fs::write(d.join(format!("f{i}")), i.to_string()).expect("write");
        }
        h.files.upload(src, h.remote());
        let (_, _, s) = h.folder_done();
        assert_eq!((s.files, s.folders, s.failed), (n as u64, 11, 0), "{s:?}");
        assert_eq!(
            std::fs::read_to_string(h.dir.join("remote/many/d7/f1197")).expect("read"),
            "1197"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_move_removes_each_source_only_after_its_verified_commit() {
        use std::os::unix::fs::PermissionsExt;
        let Some(h) = Harness::start("tree-move") else {
            return;
        };
        // One file is already on the server (skipped by policy) and one can't be read: both stay where they are.
        let src = h.dir.join("outbox");
        std::fs::create_dir_all(src.join("nested")).expect("mkdir");
        for name in ["1.txt", "2.txt", "3.txt", "4.txt", "nested/5.txt"] {
            std::fs::write(src.join(name), name).expect("write");
        }
        std::fs::create_dir_all(h.dir.join("remote/outbox")).expect("mkdir");
        std::fs::write(h.dir.join("remote/outbox/2.txt"), b"server's").expect("write");
        std::fs::set_permissions(src.join("3.txt"), std::fs::Permissions::from_mode(0o000))
            .expect("chmod");
        let unreadable = std::fs::read(src.join("3.txt")).is_err(); // false when the tests run as root
        h.files.set_conflict_policy(ConflictPolicy::Skip);
        h.files
            .upload_batch_as(vec![src.clone()], h.remote(), Mode::Move);
        let (_, _, s) = h.folder_done();
        let _ = std::fs::set_permissions(src.join("3.txt"), std::fs::Permissions::from_mode(0o644));
        assert_eq!(s.skipped, 1, "{s:?}");
        assert!(
            src.join("2.txt").exists(),
            "a skipped file keeps its source"
        );
        assert!(!src.join("1.txt").exists() && !src.join("4.txt").exists());
        assert!(!src.join("nested").exists(), "an emptied folder is removed");
        assert!(src.exists(), "a folder that still holds files stays");
        if unreadable {
            assert_eq!(s.failed, 1, "{s:?}");
            assert!(src.join("3.txt").exists(), "a failed file keeps its source");
        }
        let (removed, left) = s.moved.expect("a move reports what moved");
        assert!(left >= 2 && removed >= 4, "{s:?}");
        assert!(s.describe().contains("left in place"), "{}", s.describe());
        assert_eq!(
            std::fs::read(h.dir.join("remote/outbox/2.txt")).expect("read"),
            b"server's"
        );
        assert_eq!(
            std::fs::read(h.dir.join("remote/outbox/nested/5.txt")).expect("read"),
            b"nested/5.txt"
        );

        // A single file moved down: the server's copy goes only after the local one is verified in place.
        std::fs::write(h.dir.join("remote/single.txt"), b"one").expect("write");
        h.files.download_batch_as(
            vec![format!("{}/single.txt", h.remote())],
            h.local(),
            Mode::Move,
        );
        match h.next_quiet() {
            Event::TransferDone { source, .. } => assert_eq!(source, SourceAfter::Removed),
            e => panic!("expected the move to finish, got {e:?}"),
        }
        assert!(!h.dir.join("remote/single.txt").exists());
        assert_eq!(
            std::fs::read(h.local().join("single.txt")).expect("read"),
            b"one"
        );
        assert!(temp_files_under(&h.dir).is_empty());
    }

    #[test]
    fn folder_summaries_read_like_the_strip() {
        let s = FolderSummary {
            files: 12,
            folders: 3,
            links_skipped: 2,
            ..FolderSummary::default()
        };
        assert_eq!(s.describe(), "12 files, 3 folders · 2 links not followed");
        assert!(!s.complete());
        let m = FolderSummary {
            files: 44,
            folders: 1,
            moved: Some((41, 3)),
            failed: 3,
            ..FolderSummary::default()
        };
        assert!(
            m.describe().starts_with("moved 41 of 44, 3 left in place"),
            "{}",
            m.describe()
        );
        let one = FolderSummary {
            files: 1,
            folders: 1,
            ..FolderSummary::default()
        };
        assert_eq!(one.describe(), "1 file, 1 folder");
        assert!(one.complete());
    }

    // ---- The Channels transport (built-in engine, SSH-013): the same engine over caller-provided channels. ----

    /// A fake connection: SFTP channels are local `sftp-server` children, exec runs `/bin/sh` locally. `ready` gates
    /// sign-in, `sftp` = whether the "server" offers the subsystem.
    struct FakeChannels {
        server: PathBuf,
        sftp: bool,
        ready: tokio::sync::watch::Sender<bool>,
        /// Pids of the SFTP children, so a test can make the channel fail.
        pids: Mutex<Vec<u32>>,
        execs: AtomicU64,
        /// After an `scp -t` channel, refuse every further `scp -f` (an SCP read-back that fails).
        fail_after_sink: AtomicBool,
        sink_opened: AtomicBool,
        /// What `server_software` answers.
        software: Option<String>,
        /// Refuse every command (an SFTP-only account: no checksum helper).
        no_exec: AtomicBool,
        /// Refuse a command while another runs (a server that allows few channels), and how many run or were refused.
        one_exec: AtomicBool,
        running_execs: Arc<AtomicU64>,
        refused: AtomicU64,
        /// Issue #348: the "server" accepts the subsystem but answers with its CLI; the test holds the device's end.
        cli: Mutex<Option<tokio::io::DuplexStream>>,
        cli_mode: AtomicBool,
        /// From now on the SFTP channel's writes fail and its reads never complete (a channel whose write half breaks
        /// before any end of stream is read).
        writes_die: Arc<AtomicBool>,
    }

    /// The SFTP stream of [`FakeChannels`], whose writes can be made to fail while reads hang (no end of stream).
    struct WritesDie {
        inner: ChildIo,
        dead: Arc<AtomicBool>,
    }

    impl tokio::io::AsyncRead for WritesDie {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            if self.dead.load(Ordering::Relaxed) {
                return std::task::Poll::Pending;
            }
            std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
        }
    }

    impl tokio::io::AsyncWrite for WritesDie {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            if self.dead.load(Ordering::Relaxed) {
                return std::task::Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()));
            }
            std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
        }
        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.inner).poll_flush(cx)
        }
        fn poll_shutdown(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
        }
    }

    impl FakeChannels {
        fn new(server: PathBuf, sftp: bool, ready: bool) -> Arc<FakeChannels> {
            Arc::new(FakeChannels {
                server,
                sftp,
                ready: tokio::sync::watch::channel(ready).0,
                pids: Mutex::default(),
                execs: AtomicU64::new(0),
                fail_after_sink: AtomicBool::new(false),
                sink_opened: AtomicBool::new(false),
                software: None,
                no_exec: AtomicBool::new(false),
                one_exec: AtomicBool::new(false),
                running_execs: Arc::default(),
                refused: AtomicU64::new(0),
                cli: Mutex::new(None),
                cli_mode: AtomicBool::new(false),
                writes_die: Arc::default(),
            })
        }
    }

    impl Channels for FakeChannels {
        fn is_ready(&self) -> bool {
            *self.ready.borrow()
        }
        fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
            let mut rx = self.ready.subscribe();
            Box::pin(async move {
                rx.wait_for(|r| *r)
                    .await
                    .map(|_| ())
                    .map_err(|_| "the tab was closed".to_string())
            })
        }
        fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
            Box::pin(async move {
                if self.cli_mode.load(Ordering::Relaxed) {
                    let (ours, device) = tokio::io::duplex(4096);
                    *self.cli.lock().unwrap() = Some(device);
                    return Ok(Box::new(ours) as Box<dyn SftpIo>);
                }
                if !self.sftp {
                    return Err(OpenError::NoSftp("the server has no SFTP subsystem".into()));
                }
                let child = tokio::process::Command::new(&self.server)
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|e| OpenError::Failed(e.to_string()))?;
                if let Some(pid) = child.id() {
                    self.pids.lock().unwrap().push(pid);
                }
                let io: Box<dyn SftpIo> = Box::new(WritesDie {
                    inner: ChildIo::from_child(child).map_err(OpenError::Failed)?,
                    dead: self.writes_die.clone(),
                });
                Ok(io)
            })
        }
        fn server_software(&self) -> Option<String> {
            self.software.clone()
        }
        fn open_exec(&self, command: String) -> BoxFuture<'_, Result<Box<dyn SftpIo>, String>> {
            self.execs.fetch_add(1, Ordering::Relaxed);
            if command.starts_with("scp -t") {
                self.sink_opened.store(true, Ordering::Relaxed);
            } else if self.fail_after_sink.load(Ordering::Relaxed)
                && self.sink_opened.load(Ordering::Relaxed)
            {
                return Box::pin(std::future::ready(Err("refused by the test".to_string())));
            }
            Box::pin(async move {
                let mut c = tokio::process::Command::new("/bin/sh");
                c.arg("-c").arg(command);
                Ok(Box::new(ChildIo::spawn(c)?) as Box<dyn SftpIo>)
            })
        }
        fn exec(
            &self,
            argv: Vec<String>,
            stdin: Vec<u8>,
            max_stdout: usize,
        ) -> BoxFuture<'_, Result<CommandOutput, String>> {
            self.execs.fetch_add(1, Ordering::Relaxed);
            if self.no_exec.load(Ordering::Relaxed) {
                return Box::pin(std::future::ready(Err("refused by the test".to_string())));
            }
            struct One(Arc<AtomicU64>);
            impl Drop for One {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::Relaxed);
                }
            }
            let beside = self.running_execs.fetch_add(1, Ordering::Relaxed);
            let one = One(self.running_execs.clone());
            if beside > 0 && self.one_exec.load(Ordering::Relaxed) {
                self.refused.fetch_add(1, Ordering::Relaxed);
                return Box::pin(std::future::ready(Err("too many channels".to_string())));
            }
            Box::pin(async move {
                let _one = one;
                let (prog, args) = match argv[0].as_str() {
                    "sh" => ("/bin/sh", &argv[1..]),
                    _ => ("/bin/sh", &argv[..0]),
                };
                let mut c = tokio::process::Command::new(prog);
                if args.is_empty() {
                    c.arg("-c").arg(&argv[0]);
                } else {
                    c.args(args);
                }
                let mut child = c
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .map_err(|e| e.to_string())?;
                if let Some(mut i) = child.stdin.take() {
                    let _ = i.write_all(&stdin).await;
                }
                let mut out = Vec::new();
                let _ = child
                    .stdout
                    .take()
                    .unwrap()
                    .take(max_stdout as u64)
                    .read_to_end(&mut out)
                    .await;
                let status = child.wait().await.ok().and_then(|s| s.code());
                Ok(CommandOutput {
                    stdout: out,
                    exit_status: status.and_then(|c| u32::try_from(c).ok()),
                })
            })
        }
        fn closed(&self) -> BoxFuture<'static, String> {
            Box::pin(std::future::pending())
        }
    }

    fn channels_harness(tag: &str, ch: Arc<FakeChannels>) -> Harness {
        Harness::over(tag, Transport::Channels(ch), Options::default())
    }

    #[test]
    fn channels_transport_lists_and_transfers_with_checksums() {
        let Some(server) = sftp_server() else {
            return;
        };
        let ch = FakeChannels::new(server, true, true);
        let h = channels_harness("ch-xfer", ch.clone());
        assert!(matches!(h.next(), Event::Ready { .. }));
        h.files.list(h.remote(), 1);
        match h.next() {
            Event::Listing {
                generation: 1,
                entries,
                ..
            } => assert!(entries.is_empty()),
            other => panic!("expected the empty listing, got {other:?}"),
        }
        let data = b"over the engine's own connection".to_vec();
        let src = h.dir.join("note.txt");
        std::fs::write(&src, &data).expect("write");
        h.files.upload(src, h.remote());
        let (at, verified, _) = h.done();
        assert_eq!(std::fs::read(&at).expect("uploaded"), data);
        assert_eq!(
            verified,
            Verified::Sha256(sha256_hex(&data)),
            "verified by the remote helper"
        );
        h.files
            .download(format!("{}/note.txt", h.remote()), h.local());
        let (at, verified, _) = h.done();
        assert_eq!(std::fs::read(&at).expect("downloaded"), data);
        assert_eq!(verified, Verified::Sha256(sha256_hex(&data)));
        assert!(h.leftovers().is_empty(), "{:?}", h.leftovers());
        assert!(
            ch.execs.load(Ordering::Relaxed) >= 2,
            "checksums ran as exec channels"
        );
    }

    /// Issue #348: a switch that accepts the `sftp` subsystem request and answers with its CLI. Files says there is no
    /// SFTP and never closes that channel while the tab lives (on such devices closing it can end the whole
    /// connection, terminal included); it closes when Files stops with the tab.
    #[test]
    fn a_cli_answering_the_sftp_request_keeps_its_channel_open() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let ch = FakeChannels::new(PathBuf::from("/nonexistent"), true, true);
        ch.cli_mode.store(true, Ordering::Relaxed);
        let h = channels_harness("ch-cli", ch.clone());
        // The device: reads the SFTP INIT, then prints its prompt.
        let mut device = loop {
            if let Some(d) = ch.cli.lock().unwrap().take() {
                break d;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        rt.block_on(async {
            let mut init = [0u8; 9];
            device.read_exact(&mut init).await.expect("SFTP INIT");
            assert_eq!(init[4], 1, "SSH_FXP_INIT");
            device.write_all(b"\r\nswitch-01>").await.expect("prompt");
        });
        match h.next() {
            Event::NoSftp { reason } => assert!(reason.contains("doesn't offer SFTP"), "{reason}"),
            other => panic!("expected NoSftp, got {other:?}"),
        }
        assert!(matches!(h.next(), Event::ScpMode { .. }));
        let mut buf = [0u8; 64];
        let still_open = rt.block_on(async {
            tokio::time::timeout(Duration::from_millis(300), device.read(&mut buf)).await
        });
        assert!(
            still_open.is_err(),
            "the channel stays open: {still_open:?}"
        );
        drop(h);
        let closed = rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), device.read(&mut buf)).await
        });
        assert!(matches!(closed, Ok(Ok(0))), "closed with Files: {closed:?}");
    }

    #[test]
    fn channels_without_sftp_say_so_quietly() {
        let Some(server) = sftp_server() else {
            return;
        };
        let h = channels_harness("ch-none", FakeChannels::new(server, false, true));
        match h.next() {
            Event::NoSftp { reason } => assert!(reason.contains("no SFTP"), "{reason}"),
            other => panic!("expected NoSftp, got {other:?}"),
        }
    }

    #[test]
    fn scp_upload_whose_read_back_fails_is_written_not_verified() {
        let Some(server) = sftp_server() else {
            return;
        };
        if !local_scp() {
            return;
        }
        let ch = FakeChannels::new(server, false, true);
        ch.fail_after_sink.store(true, Ordering::Relaxed);
        let h = channels_harness("ch-scp-unverified", ch);
        assert!(matches!(h.next(), Event::NoSftp { .. }));
        assert!(matches!(h.next(), Event::ScpMode { .. }));
        let src = h.dir.join("cfg.txt");
        std::fs::write(&src, b"hostname r1").expect("write");
        h.files.upload(src, h.remote());
        let (_, verified, commit) = h.done();
        assert_eq!(commit, Commit::Direct);
        match verified {
            Verified::NotVerified { reason } => assert!(reason.contains("read-back"), "{reason}"),
            other => panic!("a failed read-back must not read as verified: {other:?}"),
        }
        assert_eq!(
            Verified::NotVerified {
                reason: String::new()
            }
            .label(),
            "written, not verified"
        );
    }

    #[test]
    fn scp_to_windows_openssh_sends_only_plain_paths() {
        let Some(server) = sftp_server() else {
            return;
        };
        if !local_scp() {
            return;
        }
        let mut fake = Arc::try_unwrap(FakeChannels::new(server, false, true))
            .ok()
            .expect("unique");
        fake.software = Some("SSH-2.0-OpenSSH_for_Windows_9.5".into());
        let ch = Arc::new(fake);
        let h = channels_harness("ch-scp-win", ch.clone());
        assert!(matches!(h.next(), Event::NoSftp { .. }));
        assert!(matches!(h.next(), Event::ScpMode { .. }));
        let src = h.dir.join("a&b.txt");
        std::fs::write(&src, b"x").expect("write");
        h.files.upload(src, h.remote());
        match h.next() {
            Event::TransferFailed { message, .. } => {
                assert!(message.contains("Windows OpenSSH"), "{message}")
            }
            other => panic!("expected the refusal, got {other:?}"),
        }
        assert_eq!(ch.execs.load(Ordering::Relaxed), 0, "nothing was sent");
        // A plain name still works.
        let src = h.dir.join("plain.txt");
        std::fs::write(&src, b"ok").expect("write");
        h.files.upload(src, h.remote());
        let (at, _, _) = h.done();
        assert_eq!(std::fs::read(at).expect("uploaded"), b"ok");
    }

    #[test]
    fn channels_without_sftp_fall_back_to_scp_on_exec_channels() {
        let Some(server) = sftp_server() else {
            return;
        };
        if !local_scp() {
            return;
        }
        let ch = FakeChannels::new(server, false, true);
        let h = channels_harness("ch-scp", ch.clone());
        assert!(matches!(h.next(), Event::NoSftp { .. }));
        assert!(matches!(h.next(), Event::ScpMode { .. }));
        let data = random_bytes(300_001);
        let src = h.dir.join("over exec.bin");
        std::fs::write(&src, &data).expect("write");
        h.files.upload(src, h.remote());
        let (at, verified, _) = h.done();
        assert_eq!(std::fs::read(&at).expect("uploaded"), data);
        assert!(matches!(
            verified,
            Verified::ByName {
                sha256: Some(_),
                ..
            }
        ));
        h.files.download(at, h.local());
        let (got, verified, _) = h.done();
        assert_eq!(std::fs::read(&got).expect("downloaded"), data);
        assert_eq!(verified, Verified::Sha256(sha256_hex(&data)));
        assert!(
            ch.pids.lock().unwrap().is_empty(),
            "no SFTP channel was ever opened"
        );
        // Probe, write, read-back; then probe, probe, read, re-check, read-back.
        assert!(ch.execs.load(Ordering::Relaxed) >= 6);
    }

    #[test]
    fn channels_wait_for_the_shell_then_connect() {
        let Some(server) = sftp_server() else {
            return;
        };
        let ch = FakeChannels::new(server, true, false);
        let h = channels_harness("ch-wait", ch.clone());
        assert!(matches!(h.next(), Event::Waiting));
        assert!(
            ch.pids.lock().unwrap().is_empty(),
            "no SFTP channel before the shell is up"
        );
        ch.ready.send_replace(true);
        assert!(matches!(h.next(), Event::Ready { .. }));
    }

    #[test]
    fn a_closed_sftp_channel_is_reported_and_reconnects() {
        let Some(server) = sftp_server() else {
            return;
        };
        let ch = FakeChannels::new(server, true, true);
        let h = channels_harness("ch-close", ch.clone());
        assert!(matches!(h.next(), Event::Ready { .. }));
        let pid = ch.pids.lock().unwrap()[0];
        let _ = std::process::Command::new("kill")
            .arg("-9")
            .arg(pid.to_string())
            .status();
        match h.next() {
            Event::Unavailable { reason } => {
                assert!(reason.contains("SFTP channel closed"), "{reason}")
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
        // The connection is still there: a new engine on it opens a fresh channel.
        let again = channels_harness("ch-close2", ch.clone());
        assert!(matches!(again.next(), Event::Ready { .. }));
        assert_eq!(ch.pids.lock().unwrap().len(), 2);
    }

    /// BUG-170: the SFTP client stops both halves of the stream when a write fails, so the read half may never see the
    /// end of the stream. The engine still has to report the channel as gone (it reported nothing and the Files view
    /// stayed "connected" with every request failing; the transfer scale test waited for that report forever).
    #[test]
    fn an_sftp_channel_whose_write_half_breaks_first_is_reported() {
        let Some(server) = sftp_server() else {
            return;
        };
        let ch = FakeChannels::new(server, true, true);
        let h = channels_harness("ch-wdie", ch.clone());
        assert!(matches!(h.next(), Event::Ready { .. }));
        ch.writes_die.store(true, Ordering::Relaxed);
        h.files.list(h.remote(), 1);
        loop {
            match h.next() {
                Event::Unavailable { reason } => {
                    assert!(reason.contains("SFTP channel closed"), "{reason}");
                    break;
                }
                // The listing itself fails ("sender dropped"): the request found the session stopped.
                Event::Error { .. } | Event::Listing { .. } | Event::OperationFailed { .. } => {}
                other => panic!("expected Unavailable, got {other:?}"),
            }
        }
    }

    // ---- SCP mode (SFTP-002): a server without SFTP, the machine's own `scp` behind a real `/bin/sh` ----

    /// `scp` as the remote end of the protocol (`scp -t` / `scp -f`), like every OpenSSH server.
    fn local_scp() -> bool {
        std::path::Path::new("/usr/bin/scp").exists() || std::path::Path::new("/bin/scp").exists()
    }

    /// An engine whose SFTP subsystem fails (`false` exits at once), so it falls back to SCP mode.
    fn scp_harness(tag: &str) -> Option<Harness> {
        if !local_scp() {
            eprintln!("no scp on this machine; SCP engine test skipped");
            return None;
        }
        let h = Harness::over(
            tag,
            Transport::Local(PathBuf::from("/usr/bin/false")),
            Options::default(),
        );
        match h.next() {
            Event::NoSftp { .. } => {}
            other => panic!("expected NoSftp, got {other:?}"),
        }
        match h.next() {
            Event::ScpMode { reason } => assert!(reason.contains("SFTP"), "{reason}"),
            other => panic!("expected ScpMode, got {other:?}"),
        }
        Some(h)
    }

    fn random_bytes(n: usize) -> Vec<u8> {
        let mut v = vec![0u8; n];
        getrandom::fill(&mut v).expect("random");
        v
    }

    #[test]
    fn scp_mode_round_trips_random_binaries_with_identical_sha256() {
        let Some(h) = scp_harness("scp-sizes") else {
            return;
        };
        let sizes = [
            0usize,
            1,
            scp::CHUNK - 1,
            scp::CHUNK + 1,
            CHUNK - 1,
            CHUNK + 1,
            5 * 1024 * 1024 + 7,
        ];
        for (i, &size) in sizes.iter().enumerate() {
            let data = random_bytes(size);
            let want = sha256_hex(&data);
            let name = format!("blob-{i}-{size}.bin");
            let src = h.dir.join(&name);
            std::fs::write(&src, &data).expect("write");
            h.files.upload(src, h.remote());
            let (at, verified, commit) = h.done();
            assert_eq!(at, format!("{}/{name}", h.remote()));
            assert_eq!(commit, Commit::Direct, "SCP writes in place");
            assert_eq!(
                verified,
                Verified::ByName {
                    sha256: Some(want.clone()),
                    checksum_unavailable: None
                },
                "{size} B: read back over SCP"
            );
            assert_eq!(
                sha256_hex(&std::fs::read(&at).expect("uploaded")),
                want,
                "{size} B up"
            );

            h.files.download(at.clone(), h.local());
            let (got, verified, commit) = h.done();
            assert_eq!(commit, Commit::Local);
            assert_eq!(verified, Verified::Sha256(want.clone()), "{size} B down");
            assert_eq!(
                sha256_hex(&std::fs::read(&got).expect("downloaded")),
                want,
                "{size} B down"
            );
        }
        assert!(h.leftovers().is_empty(), "{:?}", h.leftovers());
    }

    #[test]
    fn scp_mode_names_reach_the_device_literally() {
        let Some(h) = scp_harness("scp-names") else {
            return;
        };
        let names = [
            "with space.bin",
            "it's.bin",
            "semi;colon.bin",
            "$(touch PWNED).bin",
            "`touch PWNED`.bin",
            "dollar $HOME.bin",
            "quote\"d.bin",
            "glob*?.bin",
            "ü-ñ-日本.bin",
        ];
        for name in names {
            let data = format!("payload of {name}").into_bytes();
            let src = h.dir.join(name);
            std::fs::write(&src, &data).expect("write");
            h.files.upload(src, h.remote());
            let (at, _, _) = h.done();
            assert_eq!(at, format!("{}/{name}", h.remote()));
            assert_eq!(
                std::fs::read(h.dir.join("remote").join(name)).expect(name),
                data
            );
            h.files.download(at, h.local());
            let (got, _, _) = h.done();
            assert_eq!(PathBuf::from(&got), h.local().join(name));
            assert_eq!(std::fs::read(&got).expect(name), data);
        }
        let mut remote: Vec<String> = std::fs::read_dir(h.dir.join("remote"))
            .expect("ls")
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        remote.sort();
        let mut want: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        want.sort();
        assert_eq!(remote, want, "exactly these names, nothing else created");
        assert!(
            !std::path::Path::new("PWNED").exists(),
            "a name ran as a command"
        );

        // Names no quoting keeps literal everywhere are refused, never sent (and never asked about).
        for bad in ["line\nbreak.bin", "back\\slash.bin", "bang!.bin"] {
            let src = h.dir.join(bad);
            std::fs::write(&src, b"x").expect("write");
            h.files.upload(src, h.remote());
            match h.next() {
                Event::TransferFailed { message, .. } => {
                    assert!(message.contains("safely"), "{bad:?}: {message}")
                }
                other => panic!("{bad:?}: expected TransferFailed, got {other:?}"),
            }
        }
        assert_eq!(
            std::fs::read_dir(h.dir.join("remote")).expect("ls").count(),
            names.len()
        );
    }

    #[test]
    fn scp_mode_asks_before_replacing_a_file_in_place() {
        let Some(h) = scp_harness("scp-replace") else {
            return;
        };
        let target = h.dir.join("remote/config.txt");
        std::fs::write(&target, b"old config").expect("write");
        let src = h.dir.join("config.txt");
        std::fs::write(&src, b"new config, longer").expect("write");
        let id = h.files.upload(src.clone(), h.remote());
        match h.next() {
            Event::NeedsDirectWrite {
                id: nid,
                target: t,
                reason,
                ..
            } => {
                assert_eq!(nid, id);
                assert_eq!(t, target.display().to_string());
                assert!(reason.contains("in place"), "{reason}");
            }
            other => panic!("expected NeedsDirectWrite, got {other:?}"),
        }
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"old config",
            "nothing written"
        );

        // The user chose the in-place write; the conflict policy (Ask) still applies to the existing file.
        let id = h.files.upload_direct(src, h.remote());
        match h.next() {
            Event::Conflict {
                id: cid, upload, ..
            } => {
                assert_eq!(cid, id);
                assert!(upload);
            }
            other => panic!("expected Conflict, got {other:?}"),
        }
        h.files.resolve(id, ConflictChoice::Overwrite, false);
        let (_, verified, commit) = h.done();
        assert_eq!(commit, Commit::Direct);
        assert!(
            matches!(
                verified,
                Verified::ByName {
                    sha256: Some(_),
                    ..
                }
            ),
            "{verified:?}"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"new config, longer");
    }

    #[test]
    fn scp_mode_has_no_listing_and_reports_missing_files() {
        let Some(h) = scp_harness("scp-missing") else {
            return;
        };
        h.files.list(h.remote(), 5);
        match h.next() {
            Event::Error {
                generation: 5,
                message,
            } => {
                assert!(message.contains("SCP can't list"), "{message}")
            }
            other => panic!("expected Error, got {other:?}"),
        }
        h.files
            .download(format!("{}/nope.bin", h.remote()), h.local());
        match h.next() {
            Event::TransferFailed { message, .. } => {
                assert!(message.contains("No such file"), "{message}")
            }
            other => panic!("expected TransferFailed, got {other:?}"),
        }
        // Uploading onto a name that is a folder on the device is refused, never offered as "replace": `scp -t` would
        // write inside it (review R1 M2).
        std::fs::create_dir_all(h.dir.join("remote/sub/sub")).expect("mkdir");
        std::fs::write(h.dir.join("remote/sub/sub/keep"), b"keep").expect("write");
        let src = h.dir.join("sub");
        std::fs::write(&src, b"would land inside").expect("write");
        h.files.upload(src, h.remote());
        match h.next() {
            Event::TransferFailed { message, .. } => {
                assert!(message.contains("nothing was written"), "{message}")
            }
            other => panic!("expected the refusal, got {other:?}"),
        }
        assert!(h.dir.join("remote/sub/sub").is_dir());
        // A folder is refused (SCP mode copies single files) and nothing is left locally.
        h.files.download(format!("{}/sub", h.remote()), h.local());
        assert!(matches!(h.next(), Event::TransferFailed { .. }));
        assert_eq!(std::fs::read_dir(h.local()).expect("ls").count(), 0);
    }

    // ---- SFTP-006: edit in a local editor, safe save (SFTP_EDIT_R1) ----

    impl Harness {
        fn edit_down(&self, remote: &str, local: &Path) -> EditBaseline {
            self.files.download_edit(remote, local.to_path_buf());
            match self.next() {
                Event::EditDownloaded {
                    local: at,
                    baseline,
                    ..
                } => {
                    assert_eq!(
                        at,
                        local.display().to_string(),
                        "exactly the path asked for"
                    );
                    baseline
                }
                other => panic!("expected EditDownloaded, got {other:?}"),
            }
        }

        fn edit_up(&self) -> (EditBaseline, Verified) {
            match self.next() {
                Event::EditUploaded {
                    baseline, verified, ..
                } => (baseline, verified),
                other => panic!("expected EditUploaded, got {other:?}"),
            }
        }

        fn edit_question(&self) -> (u64, EditQuestionKind, String) {
            match self.next() {
                Event::EditQuestion { id, kind, path, .. } => (id, kind, path),
                other => panic!("expected EditQuestion, got {other:?}"),
            }
        }

        fn failed(&self) -> String {
            match self.next() {
                Event::TransferFailed { message, .. } => message,
                other => panic!("expected TransferFailed, got {other:?}"),
            }
        }

        /// A fresh local folder for one edited file (as the app's private per-file folder).
        fn edit_dir(&self, tag: &str) -> PathBuf {
            let d = self.dir.join("edit").join(tag);
            std::fs::create_dir_all(&d).expect("mkdir");
            d
        }

        /// Names in a local folder.
        fn names_in(dir: &Path) -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(dir)
                .expect("ls")
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        }
    }

    #[cfg(unix)]
    fn my_ids(dir: &Path) -> (u32, u32) {
        use std::os::unix::fs::MetadataExt;
        let probe = dir.join("ids-probe");
        std::fs::write(&probe, b"").expect("write");
        let m = std::fs::metadata(&probe).expect("stat");
        let _ = std::fs::remove_file(&probe);
        (m.uid(), m.gid())
    }

    #[cfg(unix)]
    #[test]
    fn edit_download_is_private_exact_and_names_the_real_file() {
        use std::os::unix::fs::PermissionsExt;
        let Some(h) = Harness::start("edit-down") else {
            return;
        };
        let real = h.dir.join("remote/deploy.sh");
        std::fs::write(&real, b"#!/bin/sh\necho hi\n").expect("write");
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        set_mtime(&real, 1_600_000_000);
        std::os::unix::fs::symlink("deploy.sh", h.dir.join("remote/current.sh")).expect("link");
        // A link is resolved and reported as the real file (R1 B4/M7), never followed silently.
        let local = h.edit_dir("a").join("current.sh");
        let b = h.edit_down(&format!("{}/current.sh", h.remote()), &local);
        assert_eq!(b.path, real.display().to_string(), "canonical path");
        assert_eq!(b.size, 18);
        assert_eq!(b.mtime, Some(1_600_000_000));
        assert_eq!(b.sha256, sha256_hex(b"#!/bin/sh\necho hi\n"));
        assert_eq!(b.permissions.map(|p| p & 0o777), Some(0o755));
        let (uid, gid) = my_ids(&h.dir);
        assert_eq!((b.uid, b.gid), (Some(uid), Some(gid)));
        assert_eq!(
            std::fs::read(&local).expect("read"),
            b"#!/bin/sh\necho hi\n"
        );
        // 0600 whatever the remote mode: a remote script never lands executable (R1 B1, M9).
        let mode = std::fs::metadata(&local)
            .expect("stat")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        // Exclusive create: an existing local file is never overwritten, and it isn't removed either.
        std::fs::write(&local, b"my edits").expect("write");
        h.files
            .download_edit(format!("{}/deploy.sh", h.remote()), local.clone());
        let m = h.failed();
        assert!(m.contains("couldn't create"), "{m}");
        assert_eq!(std::fs::read(&local).expect("read"), b"my edits");
    }

    #[test]
    fn edit_download_refuses_folders_special_files_and_files_over_8_mib() {
        let Some(h) = Harness::start("edit-refuse") else {
            return;
        };
        std::fs::create_dir_all(h.dir.join("remote/conf.d")).expect("mkdir");
        let d = h.edit_dir("r");
        h.files
            .download_edit(format!("{}/conf.d", h.remote()), d.join("conf.d"));
        let m = h.failed();
        assert!(m.contains("is a folder"), "{m}");
        // By the server's real size, before anything is written locally.
        let big = h.dir.join("remote/big.log");
        std::fs::File::create(&big)
            .and_then(|f| f.set_len(MAX_EDIT_BYTES + 1))
            .expect("sparse file");
        h.files
            .download_edit(format!("{}/big.log", h.remote()), d.join("big.log"));
        let m = h.failed();
        assert!(
            m.contains("too large to edit") && m.contains("8 MiB"),
            "{m}"
        );
        h.files
            .download_edit(format!("{}/missing.txt", h.remote()), d.join("missing.txt"));
        h.failed();
        assert!(
            Harness::names_in(&d).is_empty(),
            "{:?}",
            Harness::names_in(&d)
        );
    }

    #[test]
    fn edit_upload_lands_on_its_own_remote_path_and_reports_our_baseline() {
        let Some(h) = Harness::start("edit-up") else {
            return;
        };
        // REG-044: two files with one name in two folders.
        for sub in ["a", "b"] {
            std::fs::create_dir_all(h.dir.join("remote").join(sub)).expect("mkdir");
            std::fs::write(
                h.dir.join("remote").join(sub).join("nginx.conf"),
                format!("server {sub}\n"),
            )
            .expect("write");
        }
        let la = h.edit_dir("1").join("nginx.conf");
        let lb = h.edit_dir("2").join("nginx.conf");
        let ba = h.edit_down(&format!("{}/a/nginx.conf", h.remote()), &la);
        let bb = h.edit_down(&format!("{}/b/nginx.conf", h.remote()), &lb);
        std::fs::write(&la, b"server a edited\n").expect("write");
        std::fs::write(&lb, b"server b edited, longer\n").expect("write");
        h.files.upload_edit(lb.clone(), bb.clone());
        let (nb, verified) = h.edit_up();
        h.files.upload_edit(la.clone(), ba.clone());
        let (na, _) = h.edit_up();
        assert_eq!(h.remote_file("a/nginx.conf"), b"server a edited\n");
        assert_eq!(h.remote_file("b/nginx.conf"), b"server b edited, longer\n");
        assert_eq!(
            verified,
            Verified::Sha256(sha256_hex(b"server b edited, longer\n"))
        );
        // R1 M3: the new baseline is our own upload (and matches the file as it now is).
        for (n, local, old) in [(&na, &la, &ba), (&nb, &lb, &bb)] {
            let data = std::fs::read(local).expect("read");
            assert_eq!(n.path, old.path);
            assert_eq!(n.sha256, sha256_hex(&data));
            assert_eq!(n.size, data.len() as u64);
            let m = std::fs::metadata(&n.path).expect("stat");
            assert_eq!(n.mtime, mtime_secs(&m));
            assert_eq!(
                (n.uid, n.gid, n.permissions),
                (old.uid, old.gid, old.permissions)
            );
        }
        // The snapshot is gone and nothing else was left beside the copy or on the server.
        assert_eq!(
            Harness::names_in(la.parent().expect("dir")),
            vec!["nginx.conf"]
        );
        assert!(h.leftovers().is_empty());
        for sub in ["a", "b"] {
            assert_eq!(
                Harness::names_in(&h.dir.join("remote").join(sub)),
                vec!["nginx.conf"]
            );
        }
        // The next save checks against our own upload: it goes straight through.
        std::fs::write(&la, b"server a, second save\n").expect("write");
        h.files.upload_edit(la.clone(), na);
        h.edit_up();
        assert_eq!(h.remote_file("a/nginx.conf"), b"server a, second save\n");

        // R1 B2: the remote name never comes from the local file name (Windows would store these as `_aux.conf`
        // and `a_b.txt`).
        for (remote, local) in [("aux.conf", "_aux.conf"), ("a:b.txt", "a_b.txt")] {
            std::fs::write(h.dir.join("remote").join(remote), b"original\n").expect("write");
            let l = h.edit_dir(remote).join(local);
            let b = h.edit_down(&format!("{}/{remote}", h.remote()), &l);
            std::fs::write(&l, b"edited\n").expect("write");
            h.files.upload_edit(l, b);
            let (nb, _) = h.edit_up();
            assert_eq!(nb.path, format!("{}/{remote}", h.remote()));
            assert_eq!(h.remote_file(remote), b"edited\n");
            assert!(
                !h.dir.join("remote").join(local).exists(),
                "{local} must not be created on the server"
            );
        }
    }

    #[test]
    fn edit_upload_asks_when_the_server_copy_changed_whatever_the_policy() {
        let Some(h) = Harness::start("edit-changed") else {
            return;
        };
        // R1 M1: a policy (or an "apply to all") never answers an edit question.
        for (i, policy) in [
            ConflictPolicy::Ask,
            ConflictPolicy::Overwrite,
            ConflictPolicy::NewerOnly,
        ]
        .into_iter()
        .enumerate()
        {
            h.files.set_conflict_policy(policy);
            let name = format!("app{i}.conf");
            let remote = h.dir.join("remote").join(&name);
            std::fs::write(&remote, b"key = 1\n").expect("write");
            set_mtime(&remote, 1_600_000_000);
            let local = h.edit_dir(&name).join(&name);
            let b = h.edit_down(&remote.display().to_string(), &local);
            std::fs::write(&local, b"key = mine\n").expect("write");

            // REG-010: someone else saved meanwhile (another size).
            std::fs::write(&remote, b"key = theirs, longer\n").expect("write");
            h.files.upload_edit(local.clone(), b.clone());
            let (id, kind, path) = h.edit_question();
            assert_eq!(path, remote.display().to_string());
            assert!(
                matches!(kind, EditQuestionKind::Changed { size: 21, .. }),
                "{policy:?}: {kind:?}"
            );
            h.files.answer_edit(id, EditAnswer::Keep);
            assert_eq!(h.skipped(), id);
            assert_eq!(
                h.remote_file(&name),
                b"key = theirs, longer\n",
                "{policy:?}"
            );
            assert_eq!(std::fs::read(&local).expect("read"), b"key = mine\n");

            // Same size, same second: only the SHA-256 tells (R1 M2).
            std::fs::write(&remote, b"key = 2\n").expect("write");
            set_mtime(&remote, 1_600_000_000);
            h.files.upload_edit(local.clone(), b.clone());
            let (id, kind, _) = h.edit_question();
            match &kind {
                EditQuestionKind::Changed {
                    size: 8,
                    mtime: Some(1_600_000_000),
                    sha256: Some(sha),
                } => assert_eq!(*sha, sha256_hex(b"key = 2\n")),
                other => panic!("{policy:?}: expected Changed by hash, got {other:?}"),
            }
            // A "proceed" applies only to what the question showed: it changed again, so it asks again.
            std::fs::write(&remote, b"key = 3\n").expect("write");
            set_mtime(&remote, 1_600_000_000);
            h.files.answer_edit(id, EditAnswer::Proceed);
            let (id2, kind, _) = h.edit_question();
            assert_eq!(id2, id);
            assert!(matches!(
                kind,
                EditQuestionKind::Changed {
                    sha256: Some(_),
                    ..
                }
            ));
            // A conflict answer (even "apply to all") is ignored for an edit question.
            h.files.resolve(id, ConflictChoice::Overwrite, true);
            h.files.answer_edit(id, EditAnswer::Proceed);
            let (_, verified) = h.edit_up();
            assert_eq!(verified, Verified::Sha256(sha256_hex(b"key = mine\n")));
            assert_eq!(h.remote_file(&name), b"key = mine\n");
        }
        assert!(h.leftovers().is_empty(), "{:?}", h.leftovers());
    }

    #[test]
    fn edit_upload_of_a_deleted_file_asks_and_never_recreates_it_silently() {
        let Some(h) = Harness::start("edit-missing") else {
            return;
        };
        let remote = h.dir.join("remote/rotated.log");
        std::fs::write(&remote, b"old\n").expect("write");
        let local = h.edit_dir("m").join("rotated.log");
        let b = h.edit_down(&remote.display().to_string(), &local);
        std::fs::write(&local, b"new\n").expect("write");
        std::fs::remove_file(&remote).expect("rm");
        h.files.upload_edit(local.clone(), b.clone());
        let (id, kind, _) = h.edit_question();
        assert_eq!(kind, EditQuestionKind::Missing);
        h.files.answer_edit(id, EditAnswer::Keep);
        assert_eq!(h.skipped(), id);
        assert!(!remote.exists(), "not created again without asking (R1 B4)");
        // Asked again, and this time created again.
        h.files.upload_edit(local.clone(), b);
        let (id, kind, _) = h.edit_question();
        assert_eq!(kind, EditQuestionKind::Missing);
        h.files.answer_edit(id, EditAnswer::Proceed);
        let (nb, _) = h.edit_up();
        assert_eq!(std::fs::read(&remote).expect("read"), b"new\n");
        assert_eq!(nb.sha256, sha256_hex(b"new\n"));
        assert!(h.leftovers().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn edit_upload_never_writes_through_a_path_that_now_leads_elsewhere() {
        let Some(h) = Harness::start("edit-retarget") else {
            return;
        };
        // 1. The file itself was replaced by a link.
        let remote = h.dir.join("remote/site.conf");
        let other = h.dir.join("remote/other.conf");
        std::fs::write(&remote, b"site\n").expect("write");
        std::fs::write(&other, b"other\n").expect("write");
        let local = h.edit_dir("l").join("site.conf");
        let b = h.edit_down(&remote.display().to_string(), &local);
        std::fs::write(&local, b"mine\n").expect("write");
        std::fs::remove_file(&remote).expect("rm");
        std::os::unix::fs::symlink("other.conf", &remote).expect("link");
        h.files.upload_edit(local.clone(), b);
        let (id, kind, path) = h.edit_question();
        assert_eq!(path, remote.display().to_string());
        assert_eq!(
            kind,
            EditQuestionKind::Retargeted {
                now: other.display().to_string()
            }
        );
        // "Proceed" can't follow it: the question stays until "keep".
        h.files.answer_edit(id, EditAnswer::Proceed);
        h.files.answer_edit(id, EditAnswer::Keep);
        assert_eq!(h.skipped(), id);
        assert_eq!(std::fs::read(&other).expect("read"), b"other\n");
        assert!(
            std::fs::symlink_metadata(&remote)
                .expect("lstat")
                .file_type()
                .is_symlink()
        );

        // 2. A folder on the way is a link now (a `releases/1` swapped for a link elsewhere).
        std::fs::create_dir_all(h.dir.join("remote/releases/1")).expect("mkdir");
        let app = h.dir.join("remote/releases/1/app.conf");
        std::fs::write(&app, b"v1\n").expect("write");
        let local = h.edit_dir("r").join("app.conf");
        let b = h.edit_down(&app.display().to_string(), &local);
        std::fs::write(&local, b"mine\n").expect("write");
        std::fs::rename(
            h.dir.join("remote/releases/1"),
            h.dir.join("remote/releases/0"),
        )
        .expect("mv");
        std::os::unix::fs::symlink("0", h.dir.join("remote/releases/1")).expect("link");
        h.files.upload_edit(local.clone(), b);
        let (id, kind, _) = h.edit_question();
        assert_eq!(
            kind,
            EditQuestionKind::Retargeted {
                now: h
                    .dir
                    .join("remote/releases/0/app.conf")
                    .display()
                    .to_string()
            }
        );
        h.files.answer_edit(id, EditAnswer::Keep);
        assert_eq!(h.skipped(), id);
        assert_eq!(
            std::fs::read(h.dir.join("remote/releases/0/app.conf")).expect("read"),
            b"v1\n"
        );

        // 3. A folder is there now.
        let remote = h.dir.join("remote/now-a-dir");
        std::fs::write(&remote, b"x\n").expect("write");
        let local = h.edit_dir("d").join("now-a-dir");
        let b = h.edit_down(&remote.display().to_string(), &local);
        std::fs::remove_file(&remote).expect("rm");
        std::fs::create_dir(&remote).expect("mkdir");
        h.files.upload_edit(local, b);
        let (id, kind, _) = h.edit_question();
        assert!(
            matches!(kind, EditQuestionKind::Retargeted { .. }),
            "{kind:?}"
        );
        // A cancel ends it too.
        h.files.cancel(id);
        assert!(matches!(h.next(), Event::TransferCancelled { .. }));
        assert!(h.leftovers().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn edit_upload_asks_before_the_owner_would_change() {
        let Some(h) = Harness::start("edit-owner") else {
            return;
        };
        let (uid, gid) = my_ids(&h.dir);
        if uid == 0 {
            eprintln!("running as root: the old owner can always be kept; owner test skipped");
            return;
        }
        let remote = h.dir.join("remote/www.conf");
        std::fs::write(&remote, b"listen 80\n").expect("write");
        let local = h.edit_dir("o").join("www.conf");
        let mut b = h.edit_down(&remote.display().to_string(), &local);
        // As if another user owned it: the server won't let us give the new file to them.
        b.uid = Some(uid + 1);
        std::fs::write(&local, b"listen 8080\n").expect("write");
        h.files.upload_edit(local.clone(), b.clone());
        let (id, kind, _) = h.edit_question();
        assert_eq!(
            kind,
            EditQuestionKind::OwnerChange {
                from: (Some(uid + 1), Some(gid)),
                to: (Some(uid), Some(gid)),
            }
        );
        h.files.answer_edit(id, EditAnswer::Keep);
        assert_eq!(h.skipped(), id);
        assert_eq!(h.remote_file("www.conf"), b"listen 80\n");
        assert!(h.leftovers().is_empty(), "the temporary file was removed");
        h.files.upload_edit(local, b);
        let (id, _, _) = h.edit_question();
        h.files.answer_edit(id, EditAnswer::Proceed);
        let (nb, _) = h.edit_up();
        assert_eq!(nb.uid, Some(uid), "the new baseline is the real owner");
        assert_eq!(h.remote_file("www.conf"), b"listen 8080\n");
        assert!(h.leftovers().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_edit_upload_leaves_the_local_copy_untouched() {
        use std::os::unix::fs::PermissionsExt;
        let Some(h) = Harness::start("edit-fail") else {
            return;
        };
        let sub = h.dir.join("remote/locked");
        std::fs::create_dir_all(&sub).expect("mkdir");
        let remote = sub.join("hosts");
        std::fs::write(&remote, b"127.0.0.1 localhost\n").expect("write");
        let local = h.edit_dir("f").join("hosts");
        let b = h.edit_down(&remote.display().to_string(), &local);
        std::fs::write(&local, b"edited hosts\n").expect("write");
        set_mtime(&local, 1_650_000_000);
        // No temporary file can be created next to it (the file itself is writable): R1 M11.
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o555)).expect("chmod");
        if std::fs::write(sub.join("probe"), b"").is_ok() {
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            eprintln!("running as root: folder permissions don't apply; test skipped");
            return;
        }
        h.files.upload_edit(local.clone(), b);
        let m = h.failed();
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        assert!(m.contains("couldn't create"), "{m}");
        assert_eq!(std::fs::read(&local).expect("read"), b"edited hosts\n");
        let lm = std::fs::metadata(&local).expect("stat");
        assert_eq!(mtime_secs(&lm), Some(1_650_000_000));
        assert_eq!(
            Harness::names_in(local.parent().expect("dir")),
            vec!["hosts"]
        );
        assert_eq!(
            std::fs::read(&remote).expect("read"),
            b"127.0.0.1 localhost\n"
        );
    }

    // ---- EDIT-001: edited in memory. ----

    impl Harness {
        fn read_whole(&self, remote: &Path) -> (Vec<u8>, EditBaseline) {
            self.files.read_edit(remote.display().to_string());
            match self.next() {
                Event::EditRead {
                    read:
                        EditRead::Whole {
                            contents, baseline, ..
                        },
                    ..
                } => (contents.bytes().to_vec(), *baseline),
                other => panic!("expected EditRead, got {other:?}"),
            }
        }
    }

    /// XFER-001: the limit holds both ways, the files arrive whole, and a new limit counts at once.
    #[test]
    fn a_speed_limit_holds_and_can_be_changed_in_the_middle() {
        let Some(h) = Harness::start("limit") else {
            return;
        };
        let limiter = Arc::new(Limiter::new(2 << 20));
        h.files.set_limiter(limiter.clone());
        let data: Vec<u8> = (0..3u32 << 20).map(|i| (i / 7) as u8).collect();
        let local = h.local().join("up.bin");
        std::fs::write(&local, &data).expect("write");
        std::fs::write(h.dir.join("remote/down.bin"), &data).expect("write");
        for upload in [true, false] {
            let begun = std::time::Instant::now();
            if upload {
                h.files.upload(local.clone(), h.remote());
            } else {
                h.files
                    .download(format!("{}/down.bin", h.remote()), h.local());
            }
            h.done();
            let took = begun.elapsed();
            assert!(took >= Duration::from_millis(1300), "{upload} {took:?}");
        }
        assert_eq!(h.remote_file("up.bin"), data);
        assert!(std::fs::read(h.local().join("down.bin")).is_ok_and(|d| d == data));
        // 3 MiB at 1 KiB a second would take most of an hour.
        limiter.set(1024);
        std::fs::remove_file(h.local().join("down.bin")).expect("rm");
        let id = h
            .files
            .download(format!("{}/down.bin", h.remote()), h.local());
        std::thread::sleep(Duration::from_millis(300));
        limiter.set(0);
        h.done();
        limiter.set(1024);
        std::fs::remove_file(h.local().join("down.bin")).expect("rm");
        let begun = std::time::Instant::now();
        let slow = h
            .files
            .download(format!("{}/down.bin", h.remote()), h.local());
        assert_ne!(slow, id);
        std::thread::sleep(Duration::from_millis(300));
        h.files.cancel(slow);
        while !matches!(h.next(), Event::TransferCancelled { id, .. } if id == slow) {}
        assert!(
            begun.elapsed() < Duration::from_secs(20),
            "cancelled at once"
        );
        assert!(h.leftovers().is_empty());
    }

    impl Harness {
        fn order(&self) -> Vec<u64> {
            match self.next() {
                Event::TransferOrder { ids } => ids,
                e => panic!("{e:?}"),
            }
        }
    }

    /// XFER-001: a move that comes after a cancel, and moves that come after a start, which the one who asks hasn't heard of.
    /// What runs is what was published last. The screen's half of it is a test of the desktop app.
    #[test]
    fn a_move_beside_one_that_is_gone_does_nothing() {
        let Some(h) = Harness::start("order-late") else {
            return;
        };
        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        let put = |i: usize| {
            let dir = h.local().join(i.to_string());
            std::fs::create_dir_all(&dir).expect("dir");
            std::fs::write(dir.join("x.txt"), i.to_string()).expect("write");
            h.files.upload(dir.join("x.txt"), h.remote())
        };
        let ends = |mut ids: Vec<u64>| {
            h.files.set_paused(false);
            while !ids.is_empty() {
                match h.next() {
                    Event::TransferDone { id, .. } => assert_eq!(id, ids.remove(0)),
                    Event::TransferProgress { .. } => {}
                    e => panic!("{e:?}"),
                }
            }
        };
        h.files.set_paused(true);
        let ids: Vec<u64> = (0..3).map(put).collect();
        h.files.cancel(ids[1]);
        // "One up" on a screen that still shows the cancelled one.
        h.files.move_waiting(ids[2], Turn::Before(ids[1]));
        assert!(matches!(h.next(), Event::TransferCancelled { id, .. } if id == ids[1]));
        assert_eq!(h.order(), [ids[0], ids[2]]);
        ends(vec![ids[0], ids[2]]);

        // The first one runs and is held in the middle.
        let big = h.local().join("big.bin");
        std::fs::write(&big, vec![7; 4 << 20]).expect("write");
        h.files.control.pause_at.store(1 << 20, Ordering::Relaxed);
        let mut ids = vec![h.files.upload(big, h.remote())];
        paused_midway(&h);
        ids.extend((0..2).map(put));
        // "One down" on it, then "one up" on the last.
        h.files.move_waiting(ids[0], Turn::Before(ids[2]));
        assert_eq!(h.order(), [ids[1], ids[2]]);
        h.files.move_waiting(ids[2], Turn::Before(ids[1]));
        assert_eq!(h.order(), [ids[2], ids[1]]);
        h.files.set_paused(false);
        let mut done = Vec::new();
        while done.len() < 3 {
            match h.next() {
                Event::TransferDone { id, .. } => done.push(id),
                Event::TransferProgress { .. } => {}
                e => panic!("{e:?}"),
            }
        }
        done.retain(|id| *id != ids[0]);
        assert_eq!(done, [ids[2], ids[1]]);
        assert_eq!(h.remote_file("x.txt"), b"0");
    }

    /// XFER-001: what waits can be moved. The copies have the same target, so they run one after the other. Ten times,
    /// because a move that is asked for at once must never overtake the transfer it is about.
    #[test]
    fn waiting_transfers_run_in_the_order_they_were_put_in() {
        let Some(h) = Harness::start("order") else {
            return;
        };
        h.files.set_conflict_policy(ConflictPolicy::Overwrite);
        for round in 0..10 {
            h.files.set_paused(true);
            let ids: Vec<u64> = (0..4)
                .map(|i| {
                    let dir = h.local().join(i.to_string());
                    std::fs::create_dir_all(&dir).expect("dir");
                    std::fs::write(dir.join("x.txt"), format!("{round} {i}")).expect("write");
                    h.files.upload(dir.join("x.txt"), h.remote())
                })
                .collect();
            // Each answer is the whole order, also when nothing moved.
            for (id, to, order) in [
                (3, Turn::First, [3, 0, 1, 2]),
                (0, Turn::Before(ids[2]), [3, 1, 0, 2]),
                (3, Turn::Before(ids[3]), [3, 1, 0, 2]),
                (2, Turn::Before(ids[3]), [2, 3, 1, 0]),
                (2, Turn::Last, [3, 1, 0, 2]),
                (1, Turn::Before(u64::MAX), [3, 1, 0, 2]),
            ] {
                h.files.move_waiting(ids[id], to);
                assert_eq!(h.order(), order.map(|i| ids[i]), "{round} {id} {to:?}");
            }
            h.files.move_waiting(u64::MAX, Turn::First);
            assert_eq!(h.order().len(), 4);
            h.files.set_paused(false);
            let mut done = Vec::new();
            while done.len() < 4 {
                match h.next() {
                    Event::TransferDone { id, .. } => done.push(id),
                    Event::TransferProgress { .. } => {}
                    other => panic!("{other:?}"),
                }
            }
            assert_eq!(done, [ids[3], ids[1], ids[0], ids[2]], "{round}");
            assert_eq!(h.remote_file("x.txt"), format!("{round} 2").as_bytes());
        }
    }

    /// Read, saved and saved again without a file on this computer, and the queue has no say in it.
    #[test]
    fn a_file_is_edited_in_memory_beside_a_paused_queue() {
        let Some(h) = Harness::start("edit-memory") else {
            return;
        };
        let remote = h.dir.join("remote/app.conf");
        std::fs::write(&remote, b"key = 1\n").expect("write");
        h.files.set_paused(true);
        let (text, b) = h.read_whole(&remote);
        assert_eq!(text, b"key = 1\n");
        assert_eq!(b.path, remote.display().to_string());
        assert_eq!(b.sha256, sha256_hex(b"key = 1\n"));
        let id = (h.files).save_edit(Contents::new(b"key = 22\n".to_vec()), b);
        let b = match h.next() {
            Event::EditUploaded {
                id: done, baseline, ..
            } => {
                assert_eq!(done, id);
                baseline
            }
            other => panic!("expected EditUploaded, got {other:?}"),
        };
        assert_eq!(h.remote_file("app.conf"), b"key = 22\n");
        // The new baseline is the file that is there: the next save asks nothing.
        h.files.save_edit(Contents::new(Vec::new()), b);
        let (b, _) = h.edit_up();
        assert_eq!((h.remote_file("app.conf"), b.size), (Vec::new(), 0));
        assert!(h.leftovers().is_empty());
        assert_eq!(Harness::names_in(&h.local()), Vec::<String>::new());
        assert_eq!(Harness::names_in(&h.dir), ["local", "remote"]);
        assert!(!format!("{:?}", Contents::new(b"secret".to_vec())).contains("secret"));
    }

    #[test]
    fn a_save_from_memory_asks_when_the_file_changed_and_takes_every_answer() {
        let Some(h) = Harness::start("edit-memory-ask") else {
            return;
        };
        let remote = h.dir.join("remote/app.conf");
        std::fs::write(&remote, b"key = 1\n").expect("write");
        let (_, b) = h.read_whole(&remote);
        std::fs::write(&remote, b"key = theirs\n").expect("write");
        let mine = Contents::new(b"key = mine\n".to_vec());
        h.files.save_edit(mine.clone(), b.clone());
        let (id, kind, _) = h.edit_question();
        assert!(matches!(kind, EditQuestionKind::Changed { size: 13, .. }));
        // The queue's answers are for the queue's questions.
        h.files.answer_edit(id, EditAnswer::Proceed);
        h.files.resolve(id, ConflictChoice::Overwrite, true);
        // Another file is saved while this one waits.
        let other = h.dir.join("remote/other.conf");
        std::fs::write(&other, b"o\n").expect("write");
        let (_, o) = h.read_whole(&other);
        h.files.save_edit(Contents::new(b"p\n".to_vec()), o);
        h.edit_up();
        assert_eq!(h.remote_file("app.conf"), b"key = theirs\n");
        h.files.answer_save(id, EditAnswer::Keep);
        assert_eq!(h.skipped(), id);
        // "Go on" is for what the question showed.
        h.files.save_edit(mine.clone(), b.clone());
        let (id, ..) = h.edit_question();
        std::fs::write(&remote, b"key = theirs again\n").expect("write");
        h.files.answer_save(id, EditAnswer::Proceed);
        let (again, kind, _) = h.edit_question();
        assert_eq!(again, id);
        assert!(matches!(kind, EditQuestionKind::Changed { size: 19, .. }));
        h.files.answer_save(id, EditAnswer::Proceed);
        h.edit_up();
        assert_eq!(h.remote_file("app.conf"), b"key = mine\n");
        // Taken back while it asks; and the end of the connection ends the one that waits.
        std::fs::remove_file(&remote).expect("rm");
        h.files.save_edit(mine.clone(), b.clone());
        let (id, kind, _) = h.edit_question();
        assert_eq!(kind, EditQuestionKind::Missing);
        h.files.cancel_save(id);
        assert!(matches!(h.next(), Event::TransferCancelled { id: c, .. } if c == id));
        assert!(!remote.exists() && h.leftovers().is_empty());
        h.files.save_edit(mine, b);
        let (id, ..) = h.edit_question();
        h.files.answer_save(id, EditAnswer::Proceed);
        h.edit_up();
        assert_eq!(h.remote_file("app.conf"), b"key = mine\n");
    }

    #[test]
    fn a_big_file_is_not_read_to_edit_but_in_parts() {
        let Some(h) = Harness::start("edit-parts") else {
            return;
        };
        let remote = h.dir.join("remote/big.log");
        std::fs::write(&remote, b"start\n").expect("write");
        std::fs::File::options()
            .append(true)
            .open(&remote)
            .and_then(|f| f.set_len(MAX_EDIT_BYTES + 1))
            .expect("grow");
        let path = remote.display().to_string();
        h.files.read_edit(path.clone());
        match h.next() {
            Event::EditRead {
                read: EditRead::TooLarge { path: at, size },
                ..
            } => assert_eq!((at, size), (path.clone(), MAX_EDIT_BYTES + 1)),
            other => panic!("expected TooLarge, got {other:?}"),
        }
        let part = |from: u64, len: usize| {
            h.files.preview_part(path.clone(), from, len, 9);
            match h.next() {
                Event::Preview {
                    generation: 9,
                    result: Ok(p),
                } => p,
                e => panic!("{e:?}"),
            }
        };
        let p = part(2, 5);
        assert_eq!((&p.data[..], p.complete), (&b"art\n\0"[..], false));
        assert_eq!(p.size, Some(MAX_EDIT_BYTES + 1));
        let p = part(MAX_EDIT_BYTES - 1, 100);
        assert_eq!((p.data.len(), p.complete), (2, true));
        // Far past the end, but a place that every file system has: Linux refuses one of 4 EB.
        assert!(part(MAX_EDIT_BYTES * 1000, 100).data.is_empty());
        for (name, says) in [("remote", "folder"), ("remote/none", "No such file")] {
            (h.files).read_edit(h.dir.join(name).display().to_string());
            let m = h.failed();
            assert!(m.contains(says), "{m}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_save_from_memory_that_fails_leaves_the_file_as_it_was() {
        use std::os::unix::fs::PermissionsExt;
        let Some(h) = Harness::start("edit-memory-fail") else {
            return;
        };
        let sub = h.dir.join("remote/locked");
        std::fs::create_dir_all(&sub).expect("mkdir");
        let remote = sub.join("hosts");
        std::fs::write(&remote, b"old\n").expect("write");
        std::fs::set_permissions(&remote, std::fs::Permissions::from_mode(0o640)).expect("chmod");
        let (_, b) = h.read_whole(&remote);
        let may = |mode| {
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(mode)).expect("chmod");
        };
        may(0o555);
        if std::fs::write(sub.join("probe"), b"").is_ok() {
            may(0o755);
            eprintln!("running as root: folder permissions don't apply; test skipped");
            return;
        }
        // The file itself can be written: that is asked, and "go on" is no answer to it.
        let new = |t: &str| Contents::new(t.as_bytes().to_vec());
        h.files.save_edit(new("new\n"), b.clone());
        let (id, kind, _) = h.edit_question();
        assert_eq!(kind, EditQuestionKind::OnlyInPlace);
        h.files.answer_save(id, EditAnswer::Proceed);
        h.files.answer_save(id, EditAnswer::Keep);
        assert_eq!(h.skipped(), id);
        assert_eq!(std::fs::read(&remote).expect("read"), b"old\n");
        let mode = |mode| {
            std::fs::set_permissions(&remote, std::fs::Permissions::from_mode(mode)).expect("chmod")
        };
        mode(0o440);
        h.files.save_edit(new("new\n"), b.clone());
        let m = h.failed();
        assert!(m.contains("couldn't create"), "{m}");
        mode(0o640);
        h.files.save_edit(new("new\n"), b.clone());
        let (id, ..) = h.edit_question();
        h.files.answer_save(id, EditAnswer::InPlace);
        let (b, _) = h.edit_up();
        assert_eq!(std::fs::read(&remote).expect("read"), b"new\n");
        // Shorter, and not asked again.
        h.files.save_edit(new("n"), b);
        let (b, _) = h.edit_up();
        assert_eq!(std::fs::read(&remote).expect("read"), b"n");
        assert_eq!(b.size, 1);
        may(0o755);
        assert_eq!(Harness::names_in(&sub), ["hosts"]);
        let mode = std::fs::metadata(&remote)
            .expect("stat")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    /// Other names of a file, its ACL and its attributes: kept, or asked about.
    #[cfg(unix)]
    #[test]
    fn a_save_from_memory_says_what_the_file_would_lose() {
        let Some(h) = Harness::start("edit-memory-links") else {
            return;
        };
        let remote = h.dir.join("remote/a.conf");
        let other = h.dir.join("remote/b.conf");
        std::fs::write(&remote, b"old\n").expect("write");
        std::fs::hard_link(&remote, &other).expect("link");
        let (_, b) = h.read_whole(&remote);
        let new = |t: &str| Contents::new(t.as_bytes().to_vec());
        h.files.save_edit(new("new\n"), b);
        let (id, kind, _) = h.edit_question();
        let lost = vec![crate::root::Lost::Links];
        assert_eq!(kind, EditQuestionKind::AttributesLost { lost });
        assert_eq!(std::fs::read(&remote).expect("read"), b"old\n");
        h.files.answer_save(id, EditAnswer::InPlace);
        let (b, _) = h.edit_up();
        assert_eq!(std::fs::read(&other).expect("read"), b"new\n");
        h.files.save_edit(new("newer\n"), b);
        h.edit_up();
        assert_eq!(std::fs::read(&other).expect("read"), b"newer\n");
        assert!(h.leftovers().is_empty());
    }

    fn two_steps(fail: Fail) -> Options {
        Options {
            posix_rename: false,
            fail,
            ..Options::default()
        }
    }

    #[test]
    fn a_replacement_in_two_steps_is_asked_about_first() {
        let Some(h) = Harness::with("edit-memory-two", two_steps(Fail::default())) else {
            return;
        };
        let remote = h.dir.join("remote/app.conf");
        std::fs::write(&remote, b"old\n").expect("write");
        let (_, b) = h.read_whole(&remote);
        let new = |t: &str| Contents::new(t.as_bytes().to_vec());
        h.files.save_edit(new("new\n"), b.clone());
        let (id, kind, _) = h.edit_question();
        assert_eq!(kind, EditQuestionKind::TwoSteps);
        assert_eq!(h.remote_file("app.conf"), b"old\n");
        // It tidies up while the question is there already.
        let since = std::time::Instant::now();
        while !h.leftovers().is_empty() {
            assert!(since.elapsed() < Duration::from_secs(20), "left behind");
            std::thread::sleep(Duration::from_millis(5));
        }
        h.files.answer_save(id, EditAnswer::Proceed);
        let mut steps = Vec::new();
        let b = loop {
            match h.rx.recv_timeout(Duration::from_secs(20)).expect("event") {
                Event::EditBegins { step, .. } => steps.push(step),
                Event::EditUploaded { baseline, .. } => break baseline,
                Event::TransferProgress { .. } => {}
                e => panic!("{e:?}"),
            }
        };
        assert!(
            matches!(&steps[..], [EditStep::Replace, EditStep::Aside(a)] if a.contains("app.conf")),
            "{steps:?}"
        );
        // Once for each file.
        h.files.save_edit(new("newer\n"), b);
        h.edit_up();
        assert_eq!(h.remote_file("app.conf"), b"newer\n");
        assert!(h.leftovers().is_empty());
    }

    /// After a save that nobody knows the end of.
    #[test]
    fn a_look_tells_ours_from_the_old_one_and_puts_that_back() {
        let fail = Fail {
            second_rename: true,
            restore: true,
            ..Fail::default()
        };
        let Some(h) = Harness::with("edit-memory-look", two_steps(fail)) else {
            return;
        };
        let looked = |h: &Harness| match h.next() {
            Event::EditLooked { found, .. } => found,
            e => panic!("{e:?}"),
        };
        let remote = h.dir.join("remote/app.conf");
        std::fs::write(&remote, b"old\n").expect("write");
        let (_, b) = h.read_whole(&remote);
        let sent = Contents::new(b"new\n".to_vec());
        h.files.look_edit(b.clone(), sent.clone(), None);
        assert_eq!(looked(&h), EditFound::Old);
        h.files.save_edit(sent.clone(), b.clone());
        let (id, ..) = h.edit_question();
        h.files.answer_save(id, EditAnswer::Proceed);
        let aside = loop {
            match h.rx.recv_timeout(Duration::from_secs(20)).expect("event") {
                Event::EditBegins {
                    step: EditStep::Aside(a),
                    ..
                } => break a,
                Event::EditBegins { .. } | Event::TransferProgress { .. } => {}
                e => panic!("{e:?}"),
            }
        };
        h.failed();
        assert!(!remote.exists());
        h.files
            .look_edit(b.clone(), sent.clone(), Some(aside.clone()));
        let there = Some(aside.clone());
        assert_eq!(looked(&h), EditFound::Missing { aside: there });
        // Never over a file that came into being, and only the old file itself.
        std::fs::write(&remote, b"theirs\n").expect("write");
        h.files.put_back(b.clone(), aside.clone());
        h.failed();
        assert_eq!(h.remote_file("app.conf"), b"theirs\n");
        h.files
            .look_edit(b.clone(), sent.clone(), Some(aside.clone()));
        assert_eq!(looked(&h), EditFound::Other);
        std::fs::remove_file(&remote).expect("rm");
        h.files.put_back(b.clone(), aside.clone());
        assert_eq!(looked(&h), EditFound::Old);
        assert_eq!(h.remote_file("app.conf"), b"old\n");
        assert!(!Path::new(&aside).exists());
        // Ours is there: the old one beside it goes.
        std::fs::rename(&remote, &aside).expect("aside");
        std::fs::write(&remote, b"new\n").expect("write");
        h.files.look_edit(b, sent, Some(aside.clone()));
        let EditFound::Ours(now) = looked(&h) else {
            panic!("ours")
        };
        assert_eq!((now.size, now.sha256), (4, sha256_hex(b"new\n")));
        assert!(!Path::new(&aside).exists());
    }

    #[test]
    fn edit_compare_reads_the_file_when_the_server_has_no_checksum_command() {
        let Some(server) = sftp_server() else {
            return;
        };
        let ch = FakeChannels::new(server, true, true);
        ch.no_exec.store(true, Ordering::Relaxed);
        let h = channels_harness("edit-noexec", ch);
        assert!(matches!(h.next(), Event::Ready { .. }));
        let remote = h.dir.join("remote/motd");
        std::fs::write(&remote, b"hello\n").expect("write");
        set_mtime(&remote, 1_600_000_000);
        let local = h.edit_dir("n").join("motd");
        h.files
            .download_edit(remote.display().to_string(), local.clone());
        let b = match h.next() {
            Event::EditDownloaded {
                baseline, verified, ..
            } => {
                assert!(
                    matches!(
                        verified,
                        Verified::Size {
                            checksum_unavailable: Some(_)
                        }
                    ),
                    "{verified:?}"
                );
                baseline
            }
            other => panic!("expected EditDownloaded, got {other:?}"),
        };
        assert_eq!(b.sha256, sha256_hex(b"hello\n"));
        std::fs::write(&local, b"bye!!\n").expect("write");
        // Same size, same second: the re-read catches it.
        std::fs::write(&remote, b"HELLO\n").expect("write");
        set_mtime(&remote, 1_600_000_000);
        h.files.upload_edit(local.clone(), b.clone());
        let (id, kind, _) = h.edit_question();
        assert_eq!(
            kind,
            EditQuestionKind::Changed {
                size: 6,
                mtime: Some(1_600_000_000),
                sha256: Some(sha256_hex(b"HELLO\n")),
            }
        );
        h.files.answer_edit(id, EditAnswer::Keep);
        h.skipped();
        // Unchanged: it goes through, and the new baseline carries the hash we sent.
        std::fs::write(&remote, b"hello\n").expect("write");
        set_mtime(&remote, 1_600_000_000);
        h.files.upload_edit(local, b);
        let (nb, _) = h.edit_up();
        assert_eq!(nb.sha256, sha256_hex(b"bye!!\n"));
        assert_eq!(std::fs::read(&remote).expect("read"), b"bye!!\n");
    }

    #[test]
    fn scp_mode_refuses_edit_transfers() {
        let Some(h) = scp_harness("edit-scp") else {
            return;
        };
        std::fs::write(h.dir.join("remote/a.conf"), b"x").expect("write");
        let local = h.local().join("a.conf");
        h.files
            .download_edit(format!("{}/a.conf", h.remote()), local.clone());
        let m = h.failed();
        assert!(m.contains("needs SFTP"), "{m}");
        assert!(!local.exists());
        std::fs::write(&local, b"y").expect("write");
        let baseline = EditBaseline {
            path: format!("{}/a.conf", h.remote()),
            size: 1,
            mtime: None,
            sha256: sha256_hex(b"x"),
            uid: None,
            gid: None,
            permissions: None,
        };
        h.files.upload_edit(local.clone(), baseline);
        let m = h.failed();
        assert!(m.contains("needs SFTP"), "{m}");
        assert_eq!(h.remote_file("a.conf"), b"x");
        assert_eq!(std::fs::read(&local).expect("read"), b"y");
    }

    // ---- Downloads that go on after a lost connection (TRANSFER_QUEUE_R1, build step 5) ----

    const BIG: usize = 9 << 20;

    fn big(seed: u8) -> Vec<u8> {
        (0..BIG)
            .map(|n| ((n / 5) as u8).wrapping_add(seed))
            .collect()
    }

    impl Harness {
        /// Another connection over the same folders, with the parts the last one left.
        fn reconnect(&mut self, transport: Transport, kept: &Arc<Kept>) {
            self.reconnect_with(transport, kept, Options::default());
        }

        fn reconnect_with(&mut self, transport: Transport, kept: &Arc<Kept>, options: Options) {
            let (tx, rx) = std::sync::mpsc::channel();
            self.files = Files::spawn(transport, "again".into(), options, move |e| {
                let _ = tx.send(e);
            });
            self.rx = rx;
            self.files.set_kept(kept.clone());
            assert!(matches!(self.next(), Event::Ready { .. }));
        }

        fn get_big(&self) -> u64 {
            (self.files).download(format!("{}/big.bin", self.remote()), self.local())
        }

        /// Downloads big.bin and ends the connection once `at` bytes of this try moved.
        fn cut_after(&self, at: u64) -> String {
            self.files.control.pause_at.store(at, Ordering::Relaxed);
            self.get_big();
            paused_midway(self);
            self.files.kill_transport();
            loop {
                match self.next() {
                    Event::TransferFailed { message, .. } => return message,
                    Event::Unavailable { .. } => {}
                    e => panic!("{e:?}"),
                }
            }
        }

        /// What a failed row can say is kept of big.bin.
        fn received(&self, kept: &Kept) -> Option<u64> {
            kept.received(&format!("{}/big.bin", self.remote()), &self.local())
        }

        fn continued(&self) -> (Option<Continued>, Verified) {
            loop {
                match self.next() {
                    Event::TransferDone {
                        continued,
                        verified,
                        ..
                    } => return (continued, verified),
                    Event::Unavailable { .. } => {}
                    e => panic!("{e:?}"),
                }
            }
        }
    }

    fn cut_harness(tag: &str, at: u64) -> Option<(Harness, PathBuf, Arc<Kept>)> {
        let server = sftp_server()?;
        let h = Harness::start(tag)?;
        let kept = Arc::new(Kept::default());
        h.files.set_kept(kept.clone());
        std::fs::write(h.dir.join("remote/big.bin"), big(0)).expect("write");
        h.cut_after(at);
        assert_eq!((kept.len(), h.leftovers().len()), (1, 1));
        let part = std::fs::metadata(h.local().join(&h.leftovers()[0])).expect("part");
        assert_eq!(h.received(&kept), Some(part.len()));
        assert!(part.len() >= at, "{}", part.len());
        assert!(!h.local().join("big.bin").exists());
        Some((h, server, kept))
    }

    #[test]
    fn a_cut_off_download_goes_on_where_it_stopped() {
        let Some((mut h, server, kept)) = cut_harness("cont", 2_500_000) else {
            return;
        };
        // Cut off again, further on.
        h.reconnect(Transport::Local(server.clone()), &kept);
        h.cut_after(1_300_000);
        assert_eq!((kept.len(), h.leftovers().len()), (1, 1));
        h.reconnect(Transport::Local(server), &kept);
        // The setting is about whole downloads: this one is checked in any case (M3).
        h.files.set_checksum(false);
        h.get_big();
        let (continued, verified) = h.continued();
        let Some(Continued::From(from)) = continued else {
            panic!("{continued:?}")
        };
        assert!(from >= 3_800_000 && from < BIG as u64, "{from}");
        assert_eq!(verified, Verified::Sha256(sha256_hex(&big(0))));
        assert_eq!(
            std::fs::read(h.local().join("big.bin")).expect("read"),
            big(0)
        );
        assert_eq!((kept.len(), h.leftovers().len()), (0, 0));
    }

    /// The server's file has other contents under the same size and time: only the checksum can tell.
    #[test]
    fn a_part_of_other_contents_is_never_used() {
        let Some((mut h, server, kept)) = cut_harness("cont-other", 2_500_000) else {
            return;
        };
        let at = h.dir.join("remote/big.bin");
        let time = std::fs::metadata(&at)
            .and_then(|m| m.modified())
            .expect("time");
        std::fs::write(&at, big(9)).expect("write");
        let f = std::fs::File::options()
            .write(true)
            .open(&at)
            .expect("open");
        f.set_modified(time).expect("set time");
        h.reconnect(Transport::Local(server), &kept);
        h.get_big();
        let (continued, verified) = h.continued();
        assert_eq!(continued, Some(Continued::StartedOver));
        assert_eq!(verified, Verified::Sha256(sha256_hex(&big(9))));
        assert_eq!(
            std::fs::read(h.local().join("big.bin")).expect("read"),
            big(9)
        );
        assert!(h.leftovers().is_empty());
    }

    #[test]
    fn a_part_of_an_older_version_is_removed() {
        let Some((mut h, server, kept)) = cut_harness("cont-old", 2_500_000) else {
            return;
        };
        let at = h.dir.join("remote/big.bin");
        let f = std::fs::File::options()
            .write(true)
            .open(&at)
            .expect("open");
        f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000_000))
            .expect("set time");
        h.reconnect(Transport::Local(server.clone()), &kept);
        // It stalls and runs once more before it is done: still said.
        h.files.set_retry_wait(Duration::from_millis(10));
        h.files.control.stalls.store(1, Ordering::Relaxed);
        let id = h.get_big();
        assert_eq!(h.retry(), (id, 1));
        assert_eq!(h.continued().0, Some(Continued::Changed));
        assert!(h.leftovers().is_empty());
        // Nothing kept, nothing to say.
        std::fs::remove_file(h.local().join("big.bin")).expect("remove");
        h.get_big();
        assert_eq!(h.continued().0, None);
    }

    /// The engine is given up under a running download (Disconnect of the terminal, a reconnect): no event tells how
    /// much is kept, the parts themselves do. Too little to keep: nothing.
    #[test]
    fn what_is_kept_is_known_however_the_connection_ended() {
        let (Some(server), Some(mut h)) = (sftp_server(), Harness::start("cont-gone")) else {
            return;
        };
        std::fs::write(h.dir.join("remote/big.bin"), big(0)).expect("write");
        for (at, some) in [(2_500_000, true), (300_000, false)] {
            let kept = Arc::new(Kept::default());
            h.reconnect(Transport::Local(server.clone()), &kept);
            h.files.control.pause_at.store(at, Ordering::Relaxed);
            h.get_big();
            paused_midway(&h);
            assert_eq!((h.received(&kept), h.leftovers().len()), (None, 1));
            h.reconnect(Transport::Local(server.clone()), &Arc::default());
            let mut settled = false;
            for _ in 0..100 {
                settled = match h.received(&kept) {
                    Some(n) => some && n >= at,
                    None => !some && h.leftovers().is_empty(),
                };
                if settled {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            assert!(settled, "{at}: {:?} {:?}", h.received(&kept), h.leftovers());
            kept.clear();
            assert_eq!(h.received(&kept), None);
        }
    }

    /// M3: a server that can't checksum gets no continued download, whatever it kept.
    #[test]
    fn without_a_server_checksum_a_download_starts_over() {
        let Some((mut h, server, kept)) = cut_harness("cont-nohash", 2_500_000) else {
            return;
        };
        let ch = FakeChannels::new(server, true, true);
        ch.no_exec.store(true, Ordering::Relaxed);
        h.reconnect(Transport::Channels(ch.clone()), &kept);
        h.get_big();
        let (continued, verified) = h.continued();
        assert_eq!(continued, Some(Continued::StartedOver));
        assert!(matches!(verified, Verified::Size { .. }), "{verified:?}");
        // The host name once; then the checksum twice (as usual, then alone) for each of the two tries. It isn't asked
        // again after the rest arrived: the rest wasn't waited for.
        assert_eq!(ch.execs.load(Ordering::Relaxed), 5);
        assert_eq!(
            std::fs::read(h.local().join("big.bin")).expect("read"),
            big(0)
        );
        assert!(h.leftovers().is_empty());
    }

    /// SFTP-110: a connection for files only runs no command, so what an earlier one left can't be compared: from the
    /// start, and what is said about it is that its size was checked.
    #[test]
    fn a_files_only_connection_starts_a_cut_download_over() {
        let Some((mut h, server, kept)) = cut_harness("cont-files", 2_500_000) else {
            return;
        };
        let ch = FakeChannels::new(server, true, true);
        h.reconnect_with(
            Transport::Channels(ch.clone()),
            &kept,
            Options::files_only(),
        );
        h.get_big();
        let (continued, verified) = h.continued();
        assert_eq!(continued, Some(Continued::StartedOver));
        assert!(
            matches!(&verified, Verified::Size { checksum_unavailable: Some(why) } if why.contains("files-only")),
            "{verified:?}"
        );
        assert_eq!(ch.execs.load(Ordering::Relaxed), 0);
        assert_eq!(
            std::fs::read(h.local().join("big.bin")).expect("read"),
            big(0)
        );
        assert!(h.leftovers().is_empty());
    }

    /// Something else under the part's name is neither read nor removed.
    #[cfg(unix)]
    #[test]
    fn a_replaced_part_is_left_alone() {
        let Some((mut h, server, kept)) = cut_harness("cont-swap", 2_500_000) else {
            return;
        };
        let part = h.local().join(&h.leftovers()[0]);
        std::fs::remove_file(&part).expect("remove");
        std::fs::write(&part, b"someone else's").expect("write");
        h.reconnect(Transport::Local(server), &kept);
        h.get_big();
        assert_eq!(h.continued().0, None);
        assert_eq!(std::fs::read(&part).expect("read"), b"someone else's");
        assert_eq!(
            std::fs::read(h.local().join("big.bin")).expect("read"),
            big(0)
        );
    }

    #[test]
    fn parts_go_with_their_owner_and_a_cancelled_download_leaves_none() {
        let Some((mut h, server, kept)) = cut_harness("cont-drop", 2_500_000) else {
            return;
        };
        h.reconnect(Transport::Local(server.clone()), &kept);
        h.files.control.pause_at.store(1 << 20, Ordering::Relaxed);
        let id = h.get_big();
        paused_midway(&h);
        h.files.cancel(id);
        assert!(matches!(h.next(), Event::TransferCancelled { .. }));
        assert_eq!((kept.len(), h.leftovers().len()), (0, 0));
        h.files.set_paused(false);
        h.cut_after(2_500_000);
        assert_eq!(h.leftovers().len(), 1);
        kept.clear();
        assert!(h.leftovers().is_empty());
        // The app ends (its lists are closed) while a download runs: what it had is not kept after that.
        let ending = Arc::new(Kept::default());
        h.reconnect(Transport::Local(server.clone()), &ending);
        h.files.control.pause_at.store(2_500_000, Ordering::Relaxed);
        h.get_big();
        paused_midway(&h);
        ending.close();
        h.files.kill_transport();
        loop {
            match h.next() {
                Event::TransferFailed { .. } => break,
                Event::Unavailable { .. } => {}
                e => panic!("{e:?}"),
            }
        }
        assert_eq!((ending.len(), h.leftovers().len()), (0, 0));
        // The tab closes while a download runs: the engine is dropped, then the owner of the parts.
        h.reconnect(Transport::Local(server.clone()), &kept);
        h.files.control.pause_at.store(2_500_000, Ordering::Relaxed);
        h.get_big();
        paused_midway(&h);
        drop(kept);
        let none = Arc::new(Kept::default());
        h.reconnect(Transport::Local(server), &none);
        for _ in 0..100 {
            if h.leftovers().is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("{:?}", h.leftovers());
    }

    /// What somebody does to a file while it is copied.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Does {
        /// Adds to its end.
        Grows,
        /// Adds to its end and writes over its start.
        GrowsAnew,
        Shortens,
        /// Same size, other bytes, another time.
        Rewrites,
        Deletes,
    }

    fn does(what: Does, path: &Path, nth: u64) {
        use std::io::{Seek, Write};
        if what == Does::Deletes {
            return std::fs::remove_file(path).expect("remove");
        }
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open");
        let size = f.metadata().expect("meta").len();
        if matches!(what, Does::GrowsAnew | Does::Rewrites) {
            f.write_all(&[7 + nth as u8; 4096]).expect("write");
        }
        if matches!(what, Does::Grows | Does::GrowsAnew) {
            f.seek(std::io::SeekFrom::End(0)).expect("seek");
            f.write_all(b"twenty-one bytes more").expect("write");
        }
        if what == Does::Shortens {
            f.set_len(size - (1 << 20)).expect("cut");
        }
        let time = std::time::SystemTime::now() + Duration::from_secs(10 * (nth + 1));
        f.set_modified(time).expect("time");
    }

    /// BUG-246: a source that changes while it is read. A copy that mixes old and new is never kept: read once more,
    /// then failed. One that only grew is good up to where it ended when the copy began, and says so.
    #[test]
    fn a_source_that_changes_while_it_is_read_never_ends_as_a_mix() {
        use Does::*;
        const BIG: usize = 6 << 20;
        // How often it changes; what is copied: `Ok(true)` its old content, marked as changed, `Ok(false)` what is there
        // in the end.
        type Case = (Does, u64, bool, Result<bool, &'static str>);
        let cases: [Case; 12] = [
            (Grows, 1, true, Ok(true)),
            (Grows, 9, true, Ok(true)),
            // Without checksums nothing proves that it only grew: once more.
            (Grows, 1, false, Ok(false)),
            (GrowsAnew, 1, true, Ok(false)),
            (GrowsAnew, 9, true, Err("kept changing")),
            (Shortens, 1, true, Ok(false)),
            (Shortens, 1, false, Ok(false)),
            (Shortens, 9, false, Err("kept changing")),
            (Rewrites, 1, true, Ok(false)),
            (Rewrites, 1, false, Ok(false)),
            (Rewrites, 9, true, Err("kept changing")),
            (Deletes, 1, true, Err("deleted")),
        ];
        for upload in [false, true] {
            for (i, (what, times, checksums, want)) in cases.into_iter().enumerate() {
                let Some(h) = Harness::start(&format!("changes-{upload}-{i}")) else {
                    return;
                };
                let (from, to) = if upload {
                    (h.local(), h.dir.join("remote"))
                } else {
                    (h.dir.join("remote"), h.local())
                };
                let (from, to) = (from.join("a.log"), to.join("a.log"));
                let old: Vec<u8> = (0..BIG).map(|i| (i / 997) as u8).collect();
                std::fs::write(&from, &old).expect("write");
                h.files.set_checksum(checksums);
                let (path, tries, last) = (from.clone(), AtomicU64::new(0), AtomicU64::new(0));
                let hook = move |_: &str, at: u64| {
                    // Once in each try, at its first piece.
                    let before = last.swap(at, Ordering::Relaxed);
                    if before == 0 || at < before {
                        let n = tries.fetch_add(1, Ordering::Relaxed);
                        if n < times {
                            does(what, &path, n);
                        }
                    }
                };
                assert!(h.files.control.after_piece.set(Box::new(hook)).is_ok());
                if upload {
                    h.files.upload(from.clone(), h.remote());
                } else {
                    let remote = from.display().to_string();
                    h.files.download(remote, h.local());
                }
                let case = format!("upload {upload}, {what:?} {times}x, checksums {checksums}");
                match (h.next(), want) {
                    (Event::TransferDone { changed, bytes, .. }, Ok(first)) => {
                        assert_eq!(changed, first, "{case}");
                        let copy = std::fs::read(&to).expect("copy");
                        assert_eq!(copy.len() as u64, bytes, "{case}");
                        let now = std::fs::read(&from).expect("source");
                        assert!(copy == if first { &old } else { &now }[..], "{case}");
                    }
                    (Event::TransferFailed { message, .. }, Err(why)) => {
                        assert!(message.contains(why), "{case}: {message}");
                        assert!(!to.exists(), "{case}");
                    }
                    (e, _) => panic!("{case}: {e:?}"),
                }
                let there = to.parent().expect("folder");
                assert_eq!(names(there).len(), usize::from(want.is_ok()), "{case}");
            }
        }
    }

    /// The same without a command for checksums (FTP, SFTP only): what grows all the time is copied and says so.
    #[test]
    fn a_log_that_never_stops_growing_is_copied_without_checksums_too() {
        for upload in [false, true] {
            let Some(h) = Harness::start(&format!("grows-{upload}")) else {
                return;
            };
            let (from, to) = if upload {
                (h.local(), h.dir.join("remote"))
            } else {
                (h.dir.join("remote"), h.local())
            };
            let path = from.join("a.log");
            std::fs::write(&path, vec![1u8; 3 << 20]).expect("write");
            h.files.set_checksum(false);
            let p = path.clone();
            let hook = move |_: &str, at: u64| does(Does::Grows, &p, at >> 18);
            assert!(h.files.control.after_piece.set(Box::new(hook)).is_ok());
            if upload {
                h.files.upload(path.clone(), h.remote());
            } else {
                h.files.download(path.display().to_string(), h.local());
            }
            let Event::TransferDone { changed: true, .. } = h.next() else {
                panic!("copied, and says so")
            };
            let (copy, now) = (std::fs::read(to.join("a.log")), std::fs::read(&path));
            let (copy, now) = (copy.expect("copy"), now.expect("source"));
            assert!(copy.len() < now.len() && now.starts_with(&copy));
        }
    }

    /// BUG-246: a big file whose own copy was done before the rest of its folder, and that changed meanwhile. The copy is
    /// good, but it isn't what is there now.
    #[test]
    fn a_folder_names_the_big_files_that_changed_after_their_copy() {
        for (upload, what) in [
            (false, Some(Does::Grows)),
            (true, Some(Does::Grows)),
            (false, Some(Does::Shortens)),
            // Gone, or nothing happened: nothing to say of a complete copy.
            (false, Some(Does::Deletes)),
            (false, None),
        ] {
            let Some(h) = Harness::start(&format!("after-{upload}-{what:?}")) else {
                return;
            };
            let (from, to) = if upload {
                (h.local(), h.dir.join("remote"))
            } else {
                (h.dir.join("remote"), h.local())
            };
            let (from, to) = (from.join("d"), to.join("d"));
            std::fs::create_dir(&from).expect("mkdir");
            let old = vec![1u8; (1 << 20) + 5];
            std::fs::write(from.join("a.bin"), &old).expect("write");
            std::fs::write(from.join("small"), b"s").expect("write");
            std::fs::write(from.join("z.bin"), vec![2u8; 16 << 20]).expect("write");
            h.files.set_checksum(false);
            let (src, copy) = (from.join("a.bin"), to.join("a.bin"));
            let once = Arc::new(AtomicBool::new(false));
            let did = once.clone();
            let hook = move |name: &str, _| {
                if name == "z.bin"
                    && let Some(what) = what
                    && copy.exists()
                    && !did.swap(true, Ordering::Relaxed)
                {
                    does(what, &src, 0);
                }
            };
            assert!(h.files.control.after_piece.set(Box::new(hook)).is_ok());
            if upload {
                h.files.upload(from.clone(), h.remote());
            } else {
                h.files.download(from.display().to_string(), h.local());
            }
            let Event::FolderDone { summary: s, .. } = h.next() else {
                panic!("the folder")
            };
            assert_eq!(once.load(Ordering::Relaxed), what.is_some());
            assert_eq!((s.files, s.failed), (3, 0), "{s:?}");
            assert!(s.complete(), "every file arrived");
            assert!(std::fs::read(to.join("a.bin")).expect("copy") == old);
            let changed = matches!(what, Some(Does::Grows | Does::Shortens));
            assert_eq!(s.changed, u64::from(changed), "{upload} {what:?}");
            if changed {
                let f = &s.changed_files[0];
                assert_eq!(f.name, "a.bin");
                let (local, remote) = if upload {
                    (from.join("a.bin"), to.clone())
                } else {
                    (to.clone(), from.join("a.bin"))
                };
                assert_eq!(f.local, local);
                assert_eq!(f.remote, remote.display().to_string());
                let now = std::fs::metadata(from.join("a.bin")).expect("meta").len();
                assert_eq!(f.size, now);
            }
        }
    }
}
