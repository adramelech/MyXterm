//! The SFTP back end of [`RemoteFs`]: `russh-sftp` over the terminal's connection (OpenSSH master or the built-in
//! engine's channels).
//!
//! It keeps every SFTP guarantee the engine had before the boundary existed (R1 B5): temporary files are opened
//! `CREATE | EXCLUDE`; the size of an upload is read and its times/mode set **on the open handle** (FSTAT/FSETSTAT);
//! the no-clobber commit is `hardlink@openssh.com`; replace is `posix-rename@openssh.com`; SHA-256 runs through the
//! same connection as a constant helper command with the path on stdin (ADR-0006).

use crate::remote::{
    Caps, DirEntry, DirList, ErrorKind, FsError, HashCap, Kind, Meta, NoHash, NoclobberCommit,
    NotShown, RemoteFs, Seal, Sealed,
};
use crate::{
    CommandOutput, Helper, SFTP_REQUEST_TIMEOUT, SFTP_TRANSFER_REQUEST_TIMEOUT, STALL_TIMEOUT,
    Transport, parse_sha256, run_helper,
};
use russh_sftp::client::SftpSession;
use russh_sftp::client::fs::{File, Metadata};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// How long an aborted upload waits for its writes in flight before the handle is dropped (closed without waiting).
const ABORT_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Copies moving data now: the long request timeout stays until the last one is done (TRANSFER_QUEUE_R1 M4).
#[derive(Default)]
struct Moving(std::cell::Cell<usize>);

impl Moving {
    /// One more, or one less. Whether any is left.
    fn step(&self, on: bool) -> bool {
        let n = self.0.get();
        self.0.set(if on { n + 1 } else { n.saturating_sub(1) });
        self.0.get() > 0
    }
}

pub(crate) struct SftpFs<'a> {
    pub sftp: &'a SftpSession,
    pub transport: &'a Transport,
    /// Set once the server showed it can't run the checksum command (pure SFTP, restricted shell …), so later
    /// transfers don't try again; the reason is shown with "size verified".
    pub exec_unavailable: std::cell::RefCell<Option<String>>,
    moving: Moving,
    heard: Arc<Heard>,
    /// Checksum commands in a row that got no channel, not even alone.
    refusals: std::cell::Cell<u32>,
    /// Checksum commands running at once, each on a channel of its own (M5).
    helpers: tokio::sync::Semaphore,
    root: Option<crate::root::AsRoot>,
    /// How a new file is closed to everybody else; learned from the first one.
    closes: std::cell::Cell<Closes>,
    /// Whether the server changes modes in a folder: in one mounted from another system it may not, and what is private at
    /// the end is created that way there. One folder says nothing about another (review 1.0.2 S2).
    takes_modes: std::cell::RefCell<std::collections::HashMap<String, bool>>,
    /// Commands may run beside it.
    commands: bool,
}

/// Servers allow few channels per connection (`MaxSessions`), and terminals need them too.
const HELPERS: u32 = 2;

impl<'a> SftpFs<'a> {
    pub fn new(sftp: &'a SftpSession, transport: &'a Transport, heard: Arc<Heard>) -> SftpFs<'a> {
        SftpFs {
            sftp,
            transport,
            exec_unavailable: std::cell::RefCell::new(None),
            moving: Moving::default(),
            heard,
            refusals: std::cell::Cell::new(0),
            helpers: tokio::sync::Semaphore::new(HELPERS as usize),
            root: None,
            closes: std::cell::Cell::new(Closes::Unknown),
            takes_modes: Default::default(),
            commands: true,
        }
    }

    /// The session belongs to root. The checksum command would run as the account that signed in: files are read back
    /// instead.
    pub fn with_root(mut self, root: crate::root::AsRoot) -> SftpFs<'a> {
        self.root = Some(root);
        *self.exec_unavailable.borrow_mut() = Some("checksum commands don't run as root".into());
        self
    }

    /// The connection carries files only (SFTP-110): no command is run beside the SFTP channel.
    pub fn without_commands(mut self) -> SftpFs<'a> {
        self.commands = false;
        *self.exec_unavailable.borrow_mut() =
            Some("no commands are run on a files-only connection".into());
        self
    }
}

impl SftpFs<'_> {
    /// One request that moves no file data. Behind another copy's data it may wait long, so the client's own limit is
    /// long then ([`SFTP_TRANSFER_REQUEST_TIMEOUT`]); a server that has said nothing at all for a while is given up
    /// sooner (QUEUE2_FTPLAB_R1 B2).
    async fn asked<T, E: std::fmt::Display>(
        &self,
        request: impl Future<Output = Result<T, E>>,
    ) -> Result<T, FsError> {
        tokio::select! {
            r = request => r.map_err(err),
            () = self.heard.silent_for(STALL_TIMEOUT) => Err(err(crate::TIMED_OUT)),
        }
    }
}

/// The mode of a temporary file while it is written.
const PRIVATE: u32 = 0o600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Closes {
    Unknown,
    /// The server takes the mode when it creates the file.
    AtOnce,
    /// It has to be set on the open file, before anything is written.
    Afterwards,
}

/// Folders remembered in [`SftpFs::takes_modes`]. Forgotten ones are only asked about again.
const FOLDERS: usize = 1000;

fn only_mode(mode: u32) -> Metadata {
    let mut attrs = Metadata::empty();
    attrs.permissions = Some(mode);
    attrs
}

impl SftpFs<'_> {
    async fn create_new(&self, path: &str, mode: Option<u32>) -> Result<File, FsError> {
        use russh_sftp::protocol::OpenFlags;
        // No TRUNCATE: on a server that ignored EXCLUDE a planted file must not be emptied.
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        let attrs = mode.map_or_else(Metadata::empty, only_mode);
        let open = (self.sftp).open_with_flags_and_attributes(path, flags, attrs);
        self.asked(open).await
    }

    /// Makes sure that nobody else can read the empty file `handle`. `false`: the server refuses.
    async fn close_to_others(&self, handle: &File) -> Result<bool, FsError> {
        let at_once = if self.closes.get() == Closes::Unknown {
            let m = self.asked(handle.metadata()).await?;
            m.permissions.is_some_and(|p| p & 0o077 == 0)
        } else {
            false
        };
        match self.set(handle, only_mode(PRIVATE)).await {
            Ok(true) if self.closes.get() == Closes::Unknown => self.closes.set(match at_once {
                true => Closes::AtOnce,
                false => Closes::Afterwards,
            }),
            Ok(true) => {}
            refused_or_late => return refused_or_late,
        }
        Ok(true)
    }

    /// `false`: the server refuses.
    async fn set(&self, handle: &File, attrs: Metadata) -> Result<bool, FsError> {
        match self.asked(handle.set_metadata(attrs)).await {
            Ok(()) => Ok(true),
            Err(e) if e.kind == ErrorKind::TimedOut => Err(e),
            Err(_) => Ok(false),
        }
    }

    /// Both in one request. Where that doesn't give the file its mode, each in one of its own: a file that stays private
    /// takes the place of one that others read (review 1.0.2 S3).
    async fn set_times_and_mode(
        &self,
        handle: &File,
        mtime: Option<u32>,
        mode: Option<u32>,
    ) -> Result<Sealed, FsError> {
        let mut times = Metadata::empty();
        (times.mtime, times.atime) = (mtime, mtime);
        let Some(mode) = mode else {
            return Ok(Sealed {
                times: mtime.is_some() && self.set(handle, times).await?,
                kept_private: false,
            });
        };
        let mut both = only_mode(mode);
        (both.mtime, both.atime) = (mtime, mtime);
        // Asked in one go: no wait for a second answer.
        let (set, now) = tokio::join!(self.set(handle, both), self.asked(handle.metadata()));
        let set = set?;
        let now = now.ok().and_then(|m| m.permissions);
        let other = now.is_some_and(|p| p & 0o7777 != mode & 0o7777);
        if set && !other {
            return Ok(Sealed {
                times: mtime.is_some(),
                kept_private: false,
            });
        }
        let times = mtime.is_some() && (set || self.set(handle, times).await?);
        let refused = !self.set(handle, only_mode(mode)).await?;
        // Others should get rights and have none.
        let none = now.is_none_or(|p| p & 0o077 == 0);
        Ok(Sealed {
            times,
            kept_private: refused && none && mode & 0o077 != 0,
        })
    }
}

/// When the server last said anything on the SFTP channel.
pub(crate) struct Heard(Mutex<tokio::time::Instant>);

impl Default for Heard {
    fn default() -> Heard {
        Heard(Mutex::new(tokio::time::Instant::now()))
    }
}

impl Heard {
    pub fn now(&self) {
        if let Ok(mut at) = self.0.lock() {
            *at = tokio::time::Instant::now();
        }
    }

    /// Ends once nothing was heard for `limit`, counted from now.
    async fn silent_for(&self, limit: Duration) {
        let start = tokio::time::Instant::now();
        loop {
            let last = self.0.lock().map_or(start, |at| *at).max(start);
            if last.elapsed() >= limit {
                return;
            }
            tokio::time::sleep_until(last + limit).await;
        }
    }
}

/// So many refused checksum commands in a row, and the server is taken not to allow any (B3).
const REFUSALS: u32 = 3;

/// The command got no channel: an error, or OpenSSH's own exit code with nothing said.
fn refused(ran: &Result<CommandOutput, String>) -> bool {
    ran.as_ref()
        .map_or(true, |o| o.exit_status == Some(255) && o.stdout.is_empty())
}

fn err(e: impl std::fmt::Display) -> FsError {
    let e = e.to_string();
    let kind = if e == crate::TIMED_OUT {
        ErrorKind::TimedOut
    } else {
        ErrorKind::Other
    };
    FsError::new(kind, crate::io_message(&e))
}

fn meta(m: &Metadata) -> Meta {
    let kind = if m.is_dir() {
        Kind::Dir
    } else if m.is_symlink() {
        Kind::Symlink
    } else if m.is_regular() {
        Kind::File
    } else {
        Kind::Other
    };
    Meta {
        kind,
        size: m.size,
        mtime: m.mtime,
        permissions: m.permissions,
        uid: m.uid,
        gid: m.gid,
        version: None,
    }
}

impl SftpFs<'_> {
    /// SHA-256 of all of `path`, or of its `first` bytes.
    #[allow(clippy::type_complexity)]
    fn hash_of<'s>(
        &'s self,
        path: &'s str,
        first: Option<u64>,
        limit: Duration,
    ) -> Result<impl Future<Output = Result<String, NoHash>> + 's, NoHash> {
        if let Some(reason) = self.exec_unavailable.borrow().clone() {
            return Err(NoHash::Unavailable(reason));
        }
        if path.contains('\n') || path.contains('\0') {
            return Err(NoHash::ThisFile("the name contains a line break".into()));
        }
        Ok(async move {
            let (helper, stdin) = match first {
                Some(n) => (Helper::HashFirst, format!("{n}\n{path}\n")),
                None => (Helper::Hash, format!("{path}\n")),
            };
            let run = async |turns| {
                // Never closed.
                let _turn = self.helpers.acquire_many(turns).await;
                let helper = run_helper(self.transport, helper, stdin.as_bytes(), 16 * 1024);
                (tokio::time::timeout(limit, helper).await)
                    .map_err(|_| NoHash::ThisFile("the checksum command timed out".into()))
            };
            let mut ran = run(1).await?;
            // The server may allow only one more channel, which the other file's checksum has: once more, alone (M5).
            if refused(&ran) {
                // The server may still be putting away the last one.
                tokio::time::sleep(Duration::from_millis(300)).await;
                ran = run(HELPERS).await?;
                let n = if refused(&ran) {
                    self.refusals.get() + 1
                } else {
                    0
                };
                self.refusals.set(n);
                if n >= REFUSALS {
                    let reason = "the server refuses the checksum command".to_string();
                    *self.exec_unavailable.borrow_mut() = Some(reason.clone());
                    return Err(NoHash::Unavailable(reason));
                }
            } else {
                self.refusals.set(0);
            }
            let CommandOutput {
                stdout: out,
                exit_status,
            } = match ran {
                Ok(o) => o,
                // For this file only: there may be room for the next one.
                Err(e) => {
                    return Err(NoHash::ThisFile(format!(
                        "couldn't run the checksum command: {e}"
                    )));
                }
            };
            // Of nothing: `head` couldn't read it.
            let nothing = |h: &String| first.is_some() && *h == crate::sha256_of_nothing();
            if let Some(h) = parse_sha256(&out).filter(|h| !nothing(h)) {
                return Ok(h);
            }
            // Only "command not found" (or a shell that isn't one: an SFTP-only account answers with SFTP noise and
            // no exit code 0) turns checksums off for the session; a per-file failure doesn't (design review R1 minor 8).
            let missing = exit_status == Some(127) || out.contains(&0);
            if missing {
                let reason = "the server can't run sha256sum or shasum (SFTP only?)".to_string();
                *self.exec_unavailable.borrow_mut() = Some(reason.clone());
                Err(NoHash::Unavailable(reason))
            } else {
                Err(NoHash::ThisFile(
                    "the server couldn't checksum this file".into(),
                ))
            }
        })
    }
}

impl RemoteFs for SftpFs<'_> {
    type Reader = File;
    type Handle = File;

    fn caps(&self) -> Caps {
        Caps {
            exclusive_create: true,
            verify_by_handle: true,
            // Attempted; a server without hardlink@openssh.com says so and the checked rename is used.
            noclobber_commit: NoclobberCommit::Link,
            // posix-rename@openssh.com; without it the aside-and-restore fallback (not atomic) is used.
            atomic_replace: true,
            // Through the exec helper; servers that can't run it fall back to "size verified" with the reason.
            hash: HashCap::Sha256,
            exact_mtime: true,
            set_mtime: true,
            set_mode: true,
            lstat: true,
            concurrent_ops: true,
            utf8_names: true,
            in_place_new: false,
            staged_upload: false,
            implicit_folders: false,
            read_from: true,
        }
    }

    fn as_root(&self) -> Option<&crate::root::AsRoot> {
        self.root.as_ref()
    }

    async fn canonicalize(&self, path: &str) -> Result<String, FsError> {
        self.asked(self.sftp.canonicalize(path))
            .await
            .map(|s| s.to_string())
    }

    async fn list(&self, path: &str) -> Result<DirList, FsError> {
        let entries = self
            .asked(self.sftp.read_dir(path))
            .await?
            .map(|e| DirEntry {
                name: e.file_name().to_string(),
                meta: meta(&e.metadata()),
            })
            .collect();
        Ok(DirList {
            entries,
            not_shown: NotShown::default(),
        })
    }

    async fn stat(&self, path: &str) -> Result<Meta, FsError> {
        self.asked(self.sftp.metadata(path)).await.map(|m| meta(&m))
    }

    async fn lstat(&self, path: &str) -> Result<Meta, FsError> {
        self.asked(self.sftp.symlink_metadata(path))
            .await
            .map(|m| meta(&m))
    }

    async fn exists(&self, path: &str) -> Result<bool, FsError> {
        self.asked(self.sftp.try_exists(path)).await
    }

    async fn open_read(&self, path: &str) -> Result<File, FsError> {
        self.asked(self.sftp.open(path)).await
    }

    async fn open_read_from(&self, path: &str, offset: u64) -> Result<File, FsError> {
        use tokio::io::AsyncSeekExt;
        let mut file = self.open_read(path).await?;
        // Only sets where the next read starts; nothing is asked of the server.
        let at = file.seek(std::io::SeekFrom::Start(offset)).await;
        at.map_err(|e| FsError::other(e.to_string()))?;
        Ok(file)
    }

    async fn finish_read(&self, _reader: &mut File) -> Result<(), FsError> {
        // SFTP reports errors on each read; end of file is the end.
        Ok(())
    }

    async fn create_temp(&self, path: &str, mode: Option<u32>) -> Result<File, FsError> {
        let dir = crate::parent_remote(path);
        let known = self.takes_modes.borrow().get(&dir).copied();
        if mode.is_none() || known == Some(false) {
            return self.create_new(path, mode).await;
        }
        let mut handle = self.create_new(path, Some(PRIVATE)).await?;
        if known == Some(true) && self.closes.get() == Closes::AtOnce {
            return Ok(handle);
        }
        let takes = self.close_to_others(&handle).await?;
        {
            let mut known = self.takes_modes.borrow_mut();
            if known.len() >= FOLDERS {
                known.clear();
            }
            known.insert(dir, takes);
        }
        if takes {
            return Ok(handle);
        }
        // It could never get its own mode: as private as it will be, from the start.
        self.abort(&mut handle).await;
        // By name, as SFTP has no way to remove an open file: the name is ours, random and made a moment ago. Only a
        // server that ignores the exclusive create could have another file there.
        self.remove(path).await?;
        self.create_new(path, mode).await
    }

    async fn create_direct(
        &self,
        _path: &str,
        _size: u64,
        _mode: Option<u32>,
    ) -> Result<File, FsError> {
        Err(FsError::new(
            ErrorKind::Unsupported,
            "SFTP always writes a temporary file first; in-place writes are not offered",
        ))
    }

    async fn finish(&self, handle: &mut File) -> Result<u64, FsError> {
        // B1: size by the open handle, not by a path someone else could swap.
        Ok(self.asked(handle.metadata()).await?.size.unwrap_or(0))
    }

    async fn seal(&self, handle: &mut File, path: &str, seal: Seal) -> Result<Sealed, FsError> {
        // Owner (if allowed), then mode and times, on the handle (M3). Owner changes need privileges; that one may
        // fail. The owner first: the server clears set-uid and set-gid bits when it changes (SUDO_FILES_R1 M1).
        if let Some((uid, gid)) = seal.owner {
            let mut o = Metadata::empty();
            o.uid = Some(uid);
            o.gid = Some(gid);
            let _ = self.asked(handle.set_metadata(o)).await;
        }
        let takes = self.takes_modes.borrow().get(&crate::parent_remote(path)) != Some(&false);
        let mode = seal.mode.filter(|_| takes);
        let sealed = self.set_times_and_mode(handle, seal.mtime, mode).await?;
        // fsync@openssh.com where offered (russh-sftp skips it when not); a real fsync error fails the transfer.
        let synced = self.asked(handle.sync_all()).await;
        synced
            .map_err(|e| FsError::new(e.kind, format!("the server couldn't sync the file: {e}")))?;
        self.asked(handle.shutdown()).await?;
        Ok(sealed)
    }

    async fn abort(&self, handle: &mut File) {
        // Closing waits for the writes still in flight; on a slow or dead link that can take minutes, and the
        // queue must move on. The handle is closed without waiting when it is dropped.
        let _ = tokio::time::timeout(ABORT_WAIT, handle.shutdown()).await;
    }

    async fn commit_free(&self, from: &str, to: &str) -> Result<bool, FsError> {
        self.asked(self.sftp.hardlink(from, to)).await
    }

    async fn commit_replace(&self, from: &str, to: &str) -> Result<bool, FsError> {
        self.asked(self.sftp.posix_rename(from, to)).await
    }

    async fn rename(&self, from: &str, to: &str) -> Result<(), FsError> {
        self.asked(self.sftp.rename(from, to)).await
    }

    async fn remove(&self, path: &str) -> Result<(), FsError> {
        self.asked(self.sftp.remove_file(path)).await
    }

    async fn rmdir(&self, path: &str) -> Result<(), FsError> {
        self.asked(self.sftp.remove_dir(path)).await
    }

    async fn mkdir(&self, path: &str) -> Result<(), FsError> {
        self.asked(self.sftp.create_dir(path)).await
    }

    async fn set_mode(&self, path: &str, mode: u32) -> Result<(), FsError> {
        let mut attrs = Metadata::empty();
        attrs.permissions = Some(mode);
        self.asked(self.sftp.set_metadata(path, attrs)).await
    }

    fn hash<'s>(
        &'s self,
        path: &'s str,
        limit: Duration,
    ) -> Result<impl Future<Output = Result<String, NoHash>> + 's, NoHash> {
        self.hash_of(path, None, limit)
    }

    fn hash_first<'s>(
        &'s self,
        path: &'s str,
        size: u64,
        limit: Duration,
    ) -> Result<impl Future<Output = Result<String, NoHash>> + 's, NoHash> {
        self.hash_of(path, Some(size), limit)
    }

    fn transferring(&self, on: bool) {
        self.sftp.set_timeout(
            if self.moving.step(on) {
                SFTP_TRANSFER_REQUEST_TIMEOUT
            } else {
                SFTP_REQUEST_TIMEOUT
            }
            .as_secs(),
        );
    }

    /// Only the built-in engine's channels: a stream beside the terminal without another `ssh`.
    fn commands(&self) -> Option<&Transport> {
        (self.commands && matches!(self.transport, Transport::Channels(_)))
            .then_some(self.transport)
    }

    async fn sync(&self, path: &str) -> Result<(), FsError> {
        let mut file = self.open_read(path).await?;
        let synced = self.asked(file.sync_all()).await;
        self.asked(file.shutdown()).await?;
        synced
    }

    async fn close(&self) {
        let _ = self.sftp.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_given_up_only_when_the_server_says_nothing() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let heard = Heard::default();
            let limit = Duration::from_millis(400);
            let start = tokio::time::Instant::now();
            let talking = async {
                for _ in 0..6 {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    heard.now();
                }
            };
            tokio::join!(heard.silent_for(limit), talking);
            assert!(start.elapsed() >= Duration::from_millis(1000));
            // An idle connection is no silence: counted from the request.
            tokio::time::sleep(limit).await;
            let start = tokio::time::Instant::now();
            heard.silent_for(limit).await;
            assert!(start.elapsed() >= limit);
        });
    }

    /// The machine's own `sftp-server` in a folder of its own: no SSH, no network.
    #[cfg(unix)]
    fn with_server(tag: &str, more: &str, work: impl AsyncFnOnce(&SftpFs<'_>, &std::path::Path)) {
        with_moody_server(tag, more, |_, _, _| Mood::Does, work);
    }

    /// What a server makes of a request to change the attributes of an open file.
    #[cfg(unix)]
    #[derive(Clone, Copy, PartialEq)]
    enum Mood {
        Does,
        Refuses,
        /// Says that it did.
        Pretends,
    }
    #[cfg(unix)]
    const TIMES: u32 = 8;
    #[cfg(unix)]
    const MODE: u32 = 4;

    /// Its `mood` goes by the file's path, by which attributes are to change ([`TIMES`], [`MODE`]), and by the mode.
    #[cfg(unix)]
    fn with_moody_server(
        tag: &str,
        more: &str,
        mood: fn(&str, u32, u32) -> Mood,
        work: impl AsyncFnOnce(&SftpFs<'_>, &std::path::Path),
    ) {
        let Some(server) = [
            "/usr/libexec/sftp-server",
            "/usr/lib/openssh/sftp-server",
            "/usr/libexec/openssh/sftp-server",
        ]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists()) else {
            eprintln!("no sftp-server on this machine; skipped");
            return;
        };
        let dir = std::env::temp_dir().join(format!("mx-sftp-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        rt.block_on(async {
            let mut child = tokio::process::Command::new("/bin/sh")
                .args(["-c", &format!("umask 022; exec {server} {more}")])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .expect("spawn");
            let io = tokio::io::join(
                child.stdout.take().expect("stdout"),
                child.stdin.take().expect("stdin"),
            );
            let (near, far) = tokio::io::duplex(1 << 20);
            tokio::spawn(between(far, io, mood));
            let sftp = SftpSession::new(near).await.expect("sftp");
            let transport = Transport::Local(server.into());
            let fs = SftpFs::new(&sftp, &transport, Arc::default());
            work(&fs, &dir).await;
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Passes packets on, and answers the ones itself that the server isn't to see.
    #[cfg(unix)]
    async fn between(
        client: tokio::io::DuplexStream,
        server: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
        mood: fn(&str, u32, u32) -> Mood,
    ) {
        use std::collections::HashMap;
        use tokio::io::AsyncReadExt;
        const OPEN: u8 = 3;
        const FSETSTAT: u8 = 10;
        const STATUS: u8 = 101;
        const HANDLE: u8 = 102;
        async fn packet(r: &mut (impl AsyncReadExt + Unpin)) -> std::io::Result<Vec<u8>> {
            let mut p = vec![0; r.read_u32().await? as usize];
            r.read_exact(&mut p).await?;
            Ok(p)
        }
        async fn pass(w: &mut (impl AsyncWriteExt + Unpin), p: &[u8]) -> std::io::Result<()> {
            w.write_all(&[&(p.len() as u32).to_be_bytes(), p].concat())
                .await
        }
        let number =
            |p: &[u8], at: usize| u32::from_be_bytes(p[at..at + 4].try_into().expect("four bytes"));
        // The string after the request's number.
        let text = |p: &[u8]| p[9..9 + number(p, 5) as usize].to_vec();
        let (mut from_client, to_client) = tokio::io::split(client);
        let (mut from_server, mut to_server) = tokio::io::split(server);
        let to_client = tokio::sync::Mutex::new(to_client);
        let asked = Mutex::new(HashMap::<u32, Vec<u8>>::new());
        let open = Mutex::new(HashMap::<Vec<u8>, String>::new());
        let there = async {
            loop {
                let p = packet(&mut from_client).await?;
                if p[0] == OPEN {
                    asked.lock().unwrap().insert(number(&p, 1), text(&p));
                }
                if p[0] == FSETSTAT {
                    let handle = text(&p);
                    let path = open.lock().unwrap()[&handle].clone();
                    let at = 9 + handle.len();
                    let what = number(&p, at);
                    let mode = if what & MODE != 0 {
                        number(&p, at + 4)
                    } else {
                        0
                    };
                    let mood = mood(&path, what, mode & 0o7777);
                    if mood != Mood::Does {
                        // 3: permission denied. No message, no language.
                        let code = if mood == Mood::Refuses { 3u32 } else { 0 };
                        let mut answer = vec![STATUS];
                        answer.extend_from_slice(&p[1..5]);
                        answer.extend_from_slice(&code.to_be_bytes());
                        answer.extend_from_slice(&[0; 8]);
                        pass(&mut *to_client.lock().await, &answer).await?;
                        continue;
                    }
                }
                pass(&mut to_server, &p).await?;
            }
            #[allow(unreachable_code)]
            std::io::Result::Ok(())
        };
        let back = async {
            loop {
                let p = packet(&mut from_server).await?;
                if p[0] == HANDLE
                    && let Some(path) = asked.lock().unwrap().remove(&number(&p, 1))
                {
                    let path = String::from_utf8(path).expect("a name");
                    open.lock().unwrap().insert(text(&p), path);
                }
                pass(&mut *to_client.lock().await, &p).await?;
            }
            #[allow(unreachable_code)]
            std::io::Result::Ok(())
        };
        let _ = tokio::join!(there, back);
    }

    /// Creates `path`, writes it and seals it. Its mode while it was written, and at the end.
    #[cfg(unix)]
    async fn uploaded(fs: &SftpFs<'_>, path: &std::path::Path, mode: u32) -> (u32, u32, Sealed) {
        let name = path.to_str().expect("name");
        let mut f = fs.create_temp(name, Some(mode)).await.expect("create");
        let meanwhile = mode_of(path);
        f.write_all(b"text").await.expect("write");
        let seal = Seal {
            mode: Some(mode),
            mtime: Some(1_500_000_000),
            ..Seal::default()
        };
        let sealed = fs.seal(&mut f, name, seal).await.expect("seal");
        assert_eq!(std::fs::read(path).expect("read"), b"text");
        (meanwhile, mode_of(path), sealed)
    }

    /// Review 1.0.2 S2: a mounted folder that takes no modes, and then the ordinary one beside it.
    #[cfg(unix)]
    #[test]
    fn one_folder_that_changes_no_modes_says_nothing_about_others() {
        let mood = |path: &str, _, _| match path.contains("/mounted/") {
            true => Mood::Refuses,
            false => Mood::Does,
        };
        // Whichever comes first.
        for order in [[true, false, false, true], [false, true, true, false]] {
            with_moody_server("mounted", "", mood, async |fs, dir| {
                let (mounted, home) = (dir.join("mounted"), dir.join("home"));
                for d in [&mounted, &home] {
                    std::fs::create_dir(d).expect("mkdir");
                }
                for (i, in_mounted) in order.into_iter().enumerate() {
                    let name = i.to_string();
                    if in_mounted {
                        // As the server makes it, umask 022, from the start: no later change would work.
                        let (meanwhile, end, sealed) =
                            uploaded(fs, &mounted.join(name), 0o664).await;
                        assert_eq!((meanwhile, end), (0o644, 0o644), "{order:?} {i}");
                        assert_eq!(sealed, Sealed::default(), "nothing to say about");
                    } else {
                        let (meanwhile, end, sealed) = uploaded(fs, &home.join(name), 0o664).await;
                        assert_eq!((meanwhile, end), (0o600, 0o664), "{order:?} {i}");
                        assert!(sealed.times && !sealed.kept_private);
                    }
                }
            });
        }
    }

    /// Review 1.0.2 S3.
    #[cfg(unix)]
    #[test]
    fn a_mode_that_does_not_take_is_set_again_alone_or_told() {
        let mood = |path: &str, what: u32, mode: u32| match path.rsplit('/').next() {
            Some("together") if what == TIMES | MODE => Mood::Refuses,
            Some("pretends") if what == TIMES | MODE => Mood::Pretends,
            Some("no-times") if what & TIMES != 0 => Mood::Refuses,
            Some("never" | "own") if what & MODE != 0 && mode != PRIVATE => Mood::Refuses,
            _ => Mood::Does,
        };
        with_moody_server("alone", "", mood, async |fs, dir| {
            let (_, end, sealed) = uploaded(fs, &dir.join("together"), 0o644).await;
            assert_eq!((end, sealed.times), (0o644, true));
            assert!(!sealed.kept_private);
            let (_, end, sealed) = uploaded(fs, &dir.join("pretends"), 0o755).await;
            assert_eq!((end, sealed.kept_private), (0o755, false));
            let (_, end, sealed) = uploaded(fs, &dir.join("no-times"), 0o640).await;
            assert_eq!((end, sealed.times), (0o640, false));
            assert!(!sealed.kept_private);
            let (_, end, sealed) = uploaded(fs, &dir.join("never"), 0o644).await;
            assert_eq!((end, sealed.times), (0o600, true));
            assert!(sealed.kept_private, "others should read it and can't");
            // Nobody else should.
            let (_, end, sealed) = uploaded(fs, &dir.join("own"), 0o700).await;
            assert_eq!((end, sealed.kept_private), (0o600, false));
        });
    }

    #[cfg(unix)]
    fn mode_of(path: &std::path::Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::symlink_metadata(path).expect("there");
        m.permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn a_file_is_closed_to_others_until_it_is_sealed() {
        with_server("closed", "", async |fs, dir| {
            // As learned from the first file, and as if the server had ignored the mode at creation.
            for (i, learned) in [Closes::Unknown, Closes::AtOnce, Closes::Afterwards]
                .into_iter()
                .enumerate()
            {
                fs.closes.set(learned);
                let path = dir.join(i.to_string());
                let name = path.to_str().expect("name");
                let mut f = fs.create_temp(name, Some(0o644)).await.expect("create");
                assert_eq!(mode_of(&path), 0o600, "{learned:?}");
                assert_ne!(fs.closes.get(), Closes::Unknown);
                f.write_all(b"secret").await.expect("write");
                let seal = Seal {
                    mode: Some(0o644),
                    ..Seal::default()
                };
                fs.seal(&mut f, name, seal).await.expect("seal");
                assert_eq!(mode_of(&path), 0o644, "{learned:?}");
            }
            // Without a mode of its own it is what the server makes of it, as at the end.
            let path = dir.join("plain");
            let made = fs.create_temp(path.to_str().expect("name"), None).await;
            made.expect("create");
            assert_eq!(mode_of(&path), 0o644);
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_server_that_changes_no_modes_creates_the_file_as_it_will_be() {
        with_server("never", "-P fsetstat,setstat", async |fs, dir| {
            for (name, mode) in [("a", 0o600), ("b", 0o640), ("c", 0o600)] {
                let path = dir.join(name);
                let name = path.to_str().expect("name");
                let mut f = fs.create_temp(name, Some(mode)).await.expect("create");
                assert_eq!(mode_of(&path), mode);
                let dir = dir.to_str().expect("dir");
                assert_eq!(fs.takes_modes.borrow().get(dir), Some(&false));
                f.write_all(b"text").await.expect("write");
                let seal = Seal {
                    mode: Some(mode),
                    mtime: Some(1_500_000_000),
                    ..Seal::default()
                };
                fs.seal(&mut f, name, seal).await.expect("seal");
                assert_eq!(std::fs::read(&path).expect("read"), b"text");
                assert_eq!(mode_of(&path), mode);
            }
        });
    }

    #[test]
    fn the_long_timeout_stays_until_the_last_copy_ends() {
        let m = Moving::default();
        assert!(m.step(true));
        assert!(m.step(true));
        assert!(m.step(false), "one still fills the link");
        assert!(!m.step(false));
        assert!(!m.step(false));
        assert!(m.step(true));
    }
}
