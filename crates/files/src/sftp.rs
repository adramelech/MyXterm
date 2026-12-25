//! The SFTP back end of [`RemoteFs`]: `russh-sftp` over the terminal's connection (OpenSSH master or the built-in
//! engine's channels).
//!
//! It keeps every SFTP guarantee the engine had before the boundary existed (R1 B5): temporary files are opened
//! `CREATE | EXCLUDE`; the size of an upload is read and its times/mode set **on the open handle** (FSTAT/FSETSTAT);
//! the no-clobber commit is `hardlink@openssh.com`; replace is `posix-rename@openssh.com`; SHA-256 runs through the
//! same connection as a constant helper command with the path on stdin (ADR-0006).

use crate::remote::{
    Caps, DirEntry, DirList, ErrorKind, FsError, HashCap, Kind, Meta, NoHash, NoclobberCommit,
    NotShown, RemoteFs, Seal,
};
use crate::{
    CommandOutput, Helper, SFTP_REQUEST_TIMEOUT, SFTP_TRANSFER_REQUEST_TIMEOUT, Transport,
    parse_sha256, run_helper,
};
use russh_sftp::client::SftpSession;
use russh_sftp::client::fs::{File, Metadata};
use std::future::Future;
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
    /// Checksum commands running at once, each on a channel of its own (M5).
    helpers: tokio::sync::Semaphore,
}

/// Servers allow few channels per connection (`MaxSessions`), and terminals need them too.
const HELPERS: u32 = 2;

impl<'a> SftpFs<'a> {
    pub fn new(sftp: &'a SftpSession, transport: &'a Transport) -> SftpFs<'a> {
        SftpFs {
            sftp,
            transport,
            exec_unavailable: std::cell::RefCell::new(None),
            moving: Moving::default(),
            helpers: tokio::sync::Semaphore::new(HELPERS as usize),
        }
    }
}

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
        }
    }

    async fn canonicalize(&self, path: &str) -> Result<String, FsError> {
        self.sftp
            .canonicalize(path)
            .await
            .map(|s| s.to_string())
            .map_err(err)
    }

    async fn list(&self, path: &str) -> Result<DirList, FsError> {
        let entries = self
            .sftp
            .read_dir(path)
            .await
            .map_err(err)?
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
        self.sftp
            .metadata(path)
            .await
            .map(|m| meta(&m))
            .map_err(err)
    }

    async fn lstat(&self, path: &str) -> Result<Meta, FsError> {
        self.sftp
            .symlink_metadata(path)
            .await
            .map(|m| meta(&m))
            .map_err(err)
    }

    async fn exists(&self, path: &str) -> Result<bool, FsError> {
        self.sftp.try_exists(path).await.map_err(err)
    }

    async fn open_read(&self, path: &str) -> Result<File, FsError> {
        self.sftp.open(path).await.map_err(err)
    }

    async fn finish_read(&self, _reader: &mut File) -> Result<(), FsError> {
        // SFTP reports errors on each read; end of file is the end.
        Ok(())
    }

    async fn create_temp(&self, path: &str) -> Result<File, FsError> {
        use russh_sftp::protocol::OpenFlags;
        // No TRUNCATE: on a server that ignored EXCLUDE a planted file must not be emptied.
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        self.sftp.open_with_flags(path, flags).await.map_err(err)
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
        Ok(handle.metadata().await.map_err(err)?.size.unwrap_or(0))
    }

    async fn seal(&self, handle: &mut File, _path: &str, seal: Seal) -> Result<bool, FsError> {
        // Times, mode and (if allowed) owner on the handle (M3). Owner changes need privileges; that one may fail.
        let mut attrs = Metadata::empty();
        attrs.mtime = seal.mtime;
        attrs.atime = seal.mtime;
        attrs.permissions = seal.mode;
        let times_set = seal.mtime.is_some() && handle.set_metadata(attrs).await.is_ok();
        if let Some((uid, gid)) = seal.owner {
            let mut o = Metadata::empty();
            o.uid = Some(uid);
            o.gid = Some(gid);
            let _ = handle.set_metadata(o).await;
        }
        // fsync@openssh.com where offered (russh-sftp skips it when not); a real fsync error fails the transfer.
        handle
            .sync_all()
            .await
            .map_err(|e| FsError::other(format!("the server couldn't sync the file: {e}")))?;
        handle.shutdown().await.map_err(err)?;
        Ok(times_set)
    }

    async fn abort(&self, handle: &mut File) {
        // Closing waits for the writes still in flight; on a slow or dead link that can take minutes, and the
        // queue must move on. The handle is closed without waiting when it is dropped.
        let _ = tokio::time::timeout(ABORT_WAIT, handle.shutdown()).await;
    }

    async fn commit_free(&self, from: &str, to: &str) -> Result<bool, FsError> {
        self.sftp.hardlink(from, to).await.map_err(err)
    }

    async fn commit_replace(&self, from: &str, to: &str) -> Result<bool, FsError> {
        self.sftp.posix_rename(from, to).await.map_err(err)
    }

    async fn rename(&self, from: &str, to: &str) -> Result<(), FsError> {
        self.sftp.rename(from, to).await.map_err(err)
    }

    async fn remove(&self, path: &str) -> Result<(), FsError> {
        self.sftp.remove_file(path).await.map_err(err)
    }

    async fn rmdir(&self, path: &str) -> Result<(), FsError> {
        self.sftp.remove_dir(path).await.map_err(err)
    }

    async fn mkdir(&self, path: &str) -> Result<(), FsError> {
        self.sftp.create_dir(path).await.map_err(err)
    }

    async fn set_mode(&self, path: &str, mode: u32) -> Result<(), FsError> {
        let mut attrs = Metadata::empty();
        attrs.permissions = Some(mode);
        self.sftp.set_metadata(path, attrs).await.map_err(err)
    }

    fn hash<'s>(
        &'s self,
        path: &'s str,
        limit: Duration,
    ) -> Result<impl Future<Output = Result<String, NoHash>> + 's, NoHash> {
        if let Some(reason) = self.exec_unavailable.borrow().clone() {
            return Err(NoHash::Unavailable(reason));
        }
        if path.contains('\n') || path.contains('\0') {
            return Err(NoHash::ThisFile("the name contains a line break".into()));
        }
        Ok(async move {
            let stdin = format!("{path}\n");
            let run = async |turns| {
                // Never closed.
                let _turn = self.helpers.acquire_many(turns).await;
                let helper = run_helper(self.transport, Helper::Hash, stdin.as_bytes(), 16 * 1024);
                (tokio::time::timeout(limit, helper).await)
                    .map_err(|_| NoHash::ThisFile("the checksum command timed out".into()))
            };
            let mut ran = run(1).await?;
            // The server may allow only one more channel, which the other file's checksum has: once more, alone (M5).
            if refused(&ran) {
                // The server may still be putting away the last one.
                tokio::time::sleep(Duration::from_millis(300)).await;
                ran = run(HELPERS).await?;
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
            if let Some(h) = parse_sha256(&out) {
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

    async fn close(&self) {
        let _ = self.sftp.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
