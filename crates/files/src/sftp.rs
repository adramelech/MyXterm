//! The SFTP back end of [`RemoteFs`]: `russh-sftp` over the terminal's connection (OpenSSH master or the built-in
//! engine's channels).
//!
//! It keeps every SFTP guarantee the engine had before the boundary existed (R1 B5): temporary files are opened
//! `CREATE | EXCLUDE`; the size of an upload is read and its times/mode set **on the open handle** (FSTAT/FSETSTAT);
//! the no-clobber commit is `hardlink@openssh.com`; replace is `posix-rename@openssh.com`; SHA-256 runs through the
//! same connection as a constant helper command with the path on stdin (ADR-0006).

use crate::limit::Limiter;
use crate::remote::{
    Caps, DirEntry, DirList, ErrorKind, FsError, HashCap, Kind, Meta, NoHash, NoclobberCommit,
    NotShown, RemoteFs, Seal,
};
use crate::{
    CommandOutput, Helper, SFTP_REQUEST_TIMEOUT, SFTP_TRANSFER_REQUEST_TIMEOUT, STALL_TIMEOUT,
    Transport, parse_sha256, run_helper,
};
use russh_sftp::client::SftpSession;
use russh_sftp::client::fs::{File, Metadata};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncSeek, AsyncWriteExt, ReadBuf};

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
    /// Whether the server offers `posix-rename@openssh.com`, once asked.
    at_once: std::cell::Cell<Option<bool>>,
    /// Commands may run beside it.
    commands: bool,
}

/// Copying the attributes of one file takes no longer.
const KEEP_WAIT: Duration = Duration::from_secs(20);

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
            at_once: std::cell::Cell::new(None),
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

/// A file being read. The SFTP client asks for up to 16 MiB ahead, which is what makes far servers fast. Under a low
/// speed limit all of that would arrive at full speed before the limit is felt, so then one packet at a time is asked for.
pub(crate) struct SftpReader {
    file: File,
    at: u64,
    limiter: Option<Arc<Limiter>>,
}

impl AsyncRead for SftpReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let me = self.get_mut();
        let before = buf.filled().len();
        std::task::ready!(Pin::new(&mut me.file).poll_read(cx, buf))?;
        let n = buf.filled().len() - before;
        me.at += n as u64;
        // Room left means that the packet was taken whole. A seek forgets what would be asked for next; it asks the
        // server nothing.
        if n > 0 && buf.remaining() > 0 && me.limiter.as_ref().is_some_and(|l| l.one_ahead()) {
            let mut file = Pin::new(&mut me.file);
            file.as_mut().start_seek(std::io::SeekFrom::Start(me.at))?;
            if let Poll::Ready(r) = file.poll_complete(cx) {
                r?;
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl RemoteFs for SftpFs<'_> {
    type Reader = SftpReader;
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

    async fn open_read(&self, path: &str) -> Result<SftpReader, FsError> {
        let file = self.asked(self.sftp.open(path)).await?;
        Ok(SftpReader {
            file,
            at: 0,
            limiter: None,
        })
    }

    async fn open_read_from(&self, path: &str, offset: u64) -> Result<SftpReader, FsError> {
        use tokio::io::AsyncSeekExt;
        let mut reader = self.open_read(path).await?;
        // Only sets where the next read starts; nothing is asked of the server.
        let at = reader.file.seek(std::io::SeekFrom::Start(offset)).await;
        at.map_err(|e| FsError::other(e.to_string()))?;
        reader.at = offset;
        Ok(reader)
    }

    fn pace(&self, reader: &mut SftpReader, limiter: Option<Arc<Limiter>>) {
        reader.limiter = limiter;
    }

    async fn finish_read(&self, _reader: &mut SftpReader) -> Result<(), FsError> {
        // SFTP reports errors on each read; end of file is the end.
        Ok(())
    }

    async fn create_temp(&self, path: &str) -> Result<File, FsError> {
        use russh_sftp::protocol::OpenFlags;
        // No TRUNCATE: on a server that ignored EXCLUDE a planted file must not be emptied.
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        self.asked(self.sftp.open_with_flags(path, flags)).await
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

    async fn open_existing(&self, path: &str) -> Result<(File, Meta), FsError> {
        let flags = russh_sftp::protocol::OpenFlags::WRITE;
        let file = self.asked(self.sftp.open_with_flags(path, flags)).await?;
        let now = meta(&self.asked(file.metadata()).await?);
        Ok((file, now))
    }

    async fn cut(&self, handle: &mut File, len: u64) -> Result<(), FsError> {
        let mut attrs = Metadata::empty();
        attrs.size = Some(len);
        self.asked(handle.set_metadata(attrs)).await
    }

    async fn keep(&self, from: &str, to: &str) -> Option<Vec<crate::root::Lost>> {
        if !self.commands
            || self.root.is_some()
            || [from, to].iter().any(|p| p.contains(['\n', '\0']))
        {
            return None;
        }
        // Never closed.
        let _turn = self.helpers.acquire().await;
        let both = format!("{from}\n{to}\n");
        let run = run_helper(self.transport, Helper::Keep, both.as_bytes(), 200);
        let said = tokio::time::timeout(KEEP_WAIT, run)
            .await
            .ok()?
            .ok()?
            .stdout;
        crate::root::parse_kept(String::from_utf8(said).ok()?.trim_end())
    }

    async fn finish(&self, handle: &mut File) -> Result<u64, FsError> {
        // B1: size by the open handle, not by a path someone else could swap.
        Ok(self.asked(handle.metadata()).await?.size.unwrap_or(0))
    }

    async fn seal(&self, handle: &mut File, _path: &str, seal: Seal) -> Result<bool, FsError> {
        // Owner (if allowed), then mode and times, on the handle (M3). Owner changes need privileges; that one may
        // fail. The owner first: the server clears set-uid and set-gid bits when it changes (SUDO_FILES_R1 M1).
        if let Some((uid, gid)) = seal.owner {
            let mut o = Metadata::empty();
            o.uid = Some(uid);
            o.gid = Some(gid);
            let _ = self.asked(handle.set_metadata(o)).await;
        }
        let mut attrs = Metadata::empty();
        attrs.mtime = seal.mtime;
        attrs.atime = seal.mtime;
        attrs.permissions = seal.mode;
        let set = (seal.mtime.is_some() || seal.mode.is_some())
            && self.asked(handle.set_metadata(attrs)).await.is_ok();
        let times_set = set && seal.mtime.is_some();
        // fsync@openssh.com where offered (russh-sftp skips it when not); a real fsync error fails the transfer.
        let synced = self.asked(handle.sync_all()).await;
        synced
            .map_err(|e| FsError::new(e.kind, format!("the server couldn't sync the file: {e}")))?;
        self.asked(handle.shutdown()).await?;
        Ok(times_set)
    }

    async fn abort(&self, handle: &mut File) {
        // Closing waits for the writes still in flight; on a slow or dead link that can take minutes, and the
        // queue must move on. The handle is closed without waiting when it is dropped.
        let _ = tokio::time::timeout(ABORT_WAIT, handle.shutdown()).await;
    }

    async fn commit_free(&self, from: &str, to: &str) -> Result<bool, FsError> {
        self.asked(self.sftp.hardlink(from, to)).await
    }

    async fn replaces_at_once(&self) -> bool {
        if self.at_once.get().is_none() {
            // The session doesn't say what the server offers; it only refuses to ask. No file has these names.
            let name = |c: char| format!(".myxterm-{}.{c}", crate::random_hex::<16>());
            let asked = self.asked(self.sftp.posix_rename(name('a'), name('b')));
            self.at_once.set(Some(!matches!(asked.await, Ok(false))));
        }
        self.at_once.get() != Some(false)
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
        let mut file = self.asked(self.sftp.open(path)).await?;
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
