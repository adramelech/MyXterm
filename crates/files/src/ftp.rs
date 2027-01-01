//! The FTP/FTPS back end of [`RemoteFs`] (PROTO-006, FTP_COMMANDER_R1 §3 Q1), over `myxterm-ftp`.
//!
//! Its [`Caps`] are honest about what FTP can't do, and the integrity layer degrades by them:
//! - **No exclusive create**: the temporary name is 128 random bits and is probed free (a "not found" answer, never
//!   "couldn't check") right before the upload starts.
//! - **No handles**: the size of an upload is what the server reports for the temporary *name* after the transfer
//!   (`SIZE`/`MLST`), and the upload is reported "checked by name" ([`crate::Verified::ByName`]).
//! - **Commit onto a free name** = probe, then `RNFR`/`RNTO` ([`crate::Commit::Rename`]: "checked just before; not
//!   guaranteed", many servers overwrite silently). **Replace** = `RNTO` over the old file where the server allows it
//!   ([`crate::Commit::RenameOver`]), else aside-and-restore.
//! - A server without `RNFR`/`RNTO` (probed at login without renaming anything) can only take an in-place write,
//!   which is never automatic (R1 B6): uploads stop with [`crate::Event::NeedsDirectWrite`] and nothing is written.
//! - SHA-256 only through `HASH` (SHA-256) or `XSHA256` from FEAT, never MD5/CRC; otherwise "size verified".
//! - Times only with `MFMT`; permissions are not set (no `SITE CHMOD` in the client yet). No resume in v1.
//! - Names are bytes on the wire; a name that isn't valid UTF-8 is left out of listings and counted
//!   ([`NotShown`]; M6: it can't be shown or addressed losslessly yet). A name is "not there" only when a listing that
//!   left nothing out lacks it, or the server's `SIZE` says so. CR, LF and NUL in any path are refused by the client before anything is sent (B1).
//!
//! One login, one command at a time (`concurrent_ops: false`): browsing waits while a transfer holds the connection.
//! A connection left in an unknown state (an interrupted transfer, a dropped socket) is replaced by a fresh login on
//! the next operation; nothing is retried on the broken one. That happens only with [`Relogin::allowed`] (never on
//! PROD), and one login that fails, for whatever reason, ends the connection: a refused password is never sent twice.

use crate::FtpStop;
use crate::ftp_signin::{self, FtpVault};
use crate::remote::{
    Caps, DirEntry, DirList, ErrorKind, FsError, HashCap, Kind, Meta, NoHash, NoclobberCommit,
    NotShown, RemoteFs, Seal, Sealed,
};
use myxterm_ftp::{Config, Credentials, EntryKind, Error, Modified, Session};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio::sync::{Mutex, oneshot};
use tokio::task::JoinHandle;

/// In-memory pipe between the integrity layer and the transfer task: one chunk, never the whole file.
const PIPE: usize = 256 * 1024;

struct Conn {
    session: Option<Session>,
    config: Config,
    relogin: Relogin,
}

/// What may happen when the connection broke.
pub(crate) struct Relogin {
    /// What to sign in with again; `None`: never by itself.
    pub credentials: Option<Credentials>,
    /// The stored credential they came from: marked rejected if the server refuses it now, so that no other
    /// connection sends it once more.
    pub stored: Option<(String, Arc<dyn FtpVault>)>,
    /// The connection is a PROD one (it may become one while it is open): never sign in again by itself.
    pub prod: Arc<AtomicBool>,
    /// Told once, when the connection is over for good.
    pub lost: Option<oneshot::Sender<FtpStop>>,
}

impl Relogin {
    fn allowed(&self) -> Option<&Credentials> {
        self.credentials
            .as_ref()
            .filter(|_| !self.prod.load(Ordering::Relaxed))
    }

    /// The connection is over: whoever watches it is told, and nothing signs in any more.
    fn end(&mut self, stop: FtpStop) {
        self.credentials = None;
        if let Some(tx) = self.lost.take() {
            let _ = tx.send(stop);
        }
    }
}

impl Conn {
    /// The logged-in session, logging in again if the last one broke and that is allowed ([`Relogin`]).
    async fn get(&mut self) -> Result<&mut Session, FsError> {
        if !self.session.as_ref().is_some_and(Session::is_usable) {
            // A broken session gets no QUIT: its state is unknown.
            self.session = None;
            let Some(credentials) = self.relogin.allowed() else {
                let reason = "the FTP connection was lost";
                self.relogin.end(FtpStop::Failed {
                    reason: reason.into(),
                });
                return Err(FsError::other(reason));
            };
            match Session::connect(&self.config, credentials).await {
                Ok(s) => self.session = Some(s),
                Err(e) => {
                    let message = e.to_string();
                    let mut stop = FtpStop::from_error(e);
                    if let FtpStop::Refused { stored, .. } = &mut stop
                        && let Some((id, vault)) = self.relogin.stored.take()
                    {
                        *stored = Some(id.clone());
                        ftp_signin::blocking(move || vault.mark_rejected(&id)).await;
                    }
                    self.relogin.end(stop);
                    return Err(FsError::other(message));
                }
            }
        }
        self.session
            .as_mut()
            .ok_or_else(|| FsError::other("not connected"))
    }
}

pub(crate) struct FtpFs {
    conn: Arc<Mutex<Conn>>,
    caps: Caps,
    home: String,
    mlst: bool,
    /// Set once the server refused the checksum command as not implemented.
    hash_unavailable: std::cell::RefCell<Option<String>>,
}

/// An FTP error as the integrity layer needs it: "not implemented" replies are [`ErrorKind::Unsupported`].
fn fs_err(e: Error) -> FsError {
    let kind = match &e {
        Error::Rejected { reply, .. } if matches!(reply.code, 500 | 502 | 504) => {
            ErrorKind::Unsupported
        }
        Error::Unsupported(_) => ErrorKind::Unsupported,
        _ => ErrorKind::Other,
    };
    FsError::new(kind, e.to_string())
}

/// 550 (and 450): "no such file" on most servers, but also "permission denied": confirm before calling it free.
fn maybe_missing(e: &Error) -> bool {
    matches!(e, Error::Rejected { reply, .. } if matches!(reply.code, 450 | 550))
}

fn meta_of(e: &myxterm_ftp::Entry) -> Meta {
    Meta {
        kind: match e.kind {
            EntryKind::File => Kind::File,
            EntryKind::Dir => Kind::Dir,
            EntryKind::Link => Kind::Symlink,
            EntryKind::Other => Kind::Other,
        },
        size: e.size,
        // Only exact times: a LIST time (no year or no time, server zone) must never decide a conflict (M7).
        mtime: match e.modified {
            Some(Modified::Exact(t)) => u32::try_from(t.unix_secs).ok(),
            _ => None,
        },
        permissions: e.unix_mode,
        uid: None,
        gid: None,
        version: None,
    }
}

fn dir_meta() -> Meta {
    Meta {
        kind: Kind::Dir,
        size: None,
        mtime: None,
        permissions: None,
        uid: None,
        gid: None,
        version: None,
    }
}

/// `/a/b` → (`/a`, `b`); `None` for `/`.
fn split(path: &str) -> Option<(&str, &str)> {
    let trimmed = path.trim_end_matches('/');
    let i = trimmed.rfind('/')?;
    let name = &trimmed[i + 1..];
    (!name.is_empty()).then(|| (if i == 0 { "/" } else { &trimmed[..i] }, name))
}

impl FtpFs {
    /// Over a session that just signed in: learns the home folder and whether the server can rename at all.
    pub async fn over(mut s: Session, config: Config, relogin: Relogin) -> Result<FtpFs, String> {
        let rename = s.probe_rename().await.map_err(|e| e.to_string())?;
        let home = s
            .pwd()
            .await
            .ok()
            .and_then(|p| String::from_utf8(p).ok())
            .filter(|p| p.starts_with('/'))
            .unwrap_or_else(|| "/".into());
        let f = s.caps();
        let mlst = s.features().mlsd;
        let caps = Caps {
            exclusive_create: false,
            verify_by_handle: false,
            noclobber_commit: if rename {
                NoclobberCommit::CheckedRename
            } else {
                NoclobberCommit::None
            },
            // RNTO over an existing file differs per server (and may be refused): never claimed atomic.
            atomic_replace: false,
            hash: match f.hash {
                myxterm_ftp::HashCap::Sha256 => HashCap::Sha256,
                myxterm_ftp::HashCap::None => HashCap::None,
            },
            exact_mtime: f.exact_mtime,
            set_mtime: f.set_mtime,
            set_mode: false,
            lstat: false,
            concurrent_ops: false,
            utf8_names: f.utf8_names,
            in_place_new: false,
            staged_upload: false,
            implicit_folders: false,
            read_from: false,
        };
        Ok(FtpFs {
            conn: Arc::new(Mutex::new(Conn {
                session: Some(s),
                config,
                relogin,
            })),
            caps,
            home,
            mlst,
            hash_unavailable: std::cell::RefCell::new(None),
        })
    }

    pub fn home(&self) -> &str {
        &self.home
    }

    /// Lexical canonical form: FTP has no realpath, so links in the path are not resolved (R1 Q6.3).
    fn normalize(&self, path: &str) -> String {
        let joined = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("{}/{path}", self.home)
        };
        let mut parts: Vec<&str> = Vec::new();
        for c in joined.split('/') {
            match c {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                c => parts.push(c),
            }
        }
        format!("/{}", parts.join("/"))
    }

    /// The entry `path` names, from `MLST` or, without it (or when `MLST` says 550, which can also mean "no
    /// permission"), from its parent's listing. [`ErrorKind::NotFound`] only when the parent's whole listing lacks it.
    async fn entry(&self, path: &str) -> Result<Meta, FsError> {
        let Some((parent, name)) = split(path) else {
            return Ok(dir_meta());
        };
        let mut c = self.conn.lock().await;
        let s = c.get().await?;
        if self.mlst {
            match s.mlst(path.as_bytes()).await {
                Ok(e) => return Ok(meta_of(&e)),
                Err(e) if maybe_missing(&e) => {}
                Err(e) => return Err(fs_err(e)),
            }
        }
        let listing = match s.list(parent.as_bytes()).await {
            Ok(l) => l,
            Err(e) if maybe_missing(&e) => {
                return Err(FsError::new(
                    ErrorKind::NotFound,
                    format!("{parent}: no such folder"),
                ));
            }
            Err(e) => return Err(fs_err(e)),
        };
        let Some(e) = listing
            .entries
            .iter()
            .find(|e| e.name.raw() == name.as_bytes())
        else {
            let unread = listing.unrecognised + listing.rejected_names;
            // LIST leaves names out: vsftpd those that start with a dot (our temporary files among them).
            let hides = !self.mlst;
            let dotted = hides && name.starts_with('.');
            // Our own temporary names are random: one that isn't listed is free, whatever the server hides.
            let ours = crate::is_temp_name(name) && unread == 0 && !listing.truncated;
            let sized = if (unread > 0 || hides) && !listing.truncated {
                match s.size(path.as_bytes()).await {
                    Ok(size) => Some(size),
                    Err(e) if maybe_missing(&e) => {
                        // `SIZE` refuses folders as well.
                        if dotted && !ours {
                            match s.cwd(path.as_bytes()).await {
                                Ok(()) => return Ok(dir_meta()),
                                Err(e) if maybe_missing(&e) => {}
                                // Anything else says nothing about the name.
                                Err(e) => return Err(fs_err(e)),
                            }
                        }
                        // A server that doesn't offer `SIZE` may answer 550 to say so: that isn't "no such file".
                        if s.features().size {
                            return Err(FsError::new(
                                ErrorKind::NotFound,
                                format!("{path}: no such file or folder"),
                            ));
                        }
                        None
                    }
                    Err(e) => match fs_err(e) {
                        e if e.kind == ErrorKind::Unsupported => None,
                        e => return Err(e),
                    },
                }
            } else {
                None
            };
            // The name may be on a line that couldn't be read, or beyond the limit: SIZE decides, or nothing does.
            // Never "free": an upload would replace the file without a question.
            if let Some(size) = sized {
                let mtime = if s.features().mdtm {
                    (s.mdtm(path.as_bytes()).await.ok())
                        .and_then(|t| u32::try_from(t.unix_secs).ok())
                } else {
                    None
                };
                return Ok(Meta {
                    kind: Kind::File,
                    size: Some(size),
                    mtime,
                    ..dir_meta()
                });
            } else if listing.truncated {
                return Err(FsError::other(format!(
                    "{path}: couldn't tell whether it exists: {parent} has more entries than MyXterm reads"
                )));
            } else if unread > 0 {
                return Err(FsError::other(format!(
                    "{path}: couldn't tell whether it exists: {unread} lines of the server's listing of {parent} can't be read"
                )));
            } else if dotted && ours {
                return Err(FsError::new(
                    ErrorKind::NotFound,
                    format!(
                        "{path}: the server doesn't list it (some leave out names that start with a dot)"
                    ),
                ));
            } else if dotted {
                return Err(FsError::other(format!(
                    "{path}: couldn't tell whether it exists: the server may leave names that start with a dot out of its listings"
                )));
            }
            return Err(FsError::new(
                ErrorKind::NotFound,
                format!("{path}: no such file or folder"),
            ));
        };
        let mut m = meta_of(e);
        // M7: a LIST time is not exact; ask for the exact one where the server can tell.
        if m.kind == Kind::File && m.mtime.is_none() && s.features().mdtm {
            m.mtime = s
                .mdtm(path.as_bytes())
                .await
                .ok()
                .and_then(|t| u32::try_from(t.unix_secs).ok());
        }
        if m.kind == Kind::File && m.size.is_none() && s.features().size {
            m.size = s.size(path.as_bytes()).await.ok();
        }
        Ok(m)
    }

    /// Starts `STOR path` on its own task, fed through a pipe the integrity layer writes into.
    async fn store(&self, path: &str) -> Result<FtpWriter, FsError> {
        let mut conn = self.conn.clone().lock_owned().await;
        conn.get().await?;
        let (mut rx, tx) = tokio::io::duplex(PIPE);
        let p = path.as_bytes().to_vec();
        let task = tokio::spawn(async move {
            let s = conn.get().await.map_err(|e| e.message)?;
            s.stor(&p, &mut rx)
                .await
                .map(|t| t.bytes)
                .map_err(|e| e.to_string())
        });
        Ok(FtpWriter {
            tx: Some(tx),
            task: Some(task),
            path: path.to_string(),
        })
    }
}

/// A download in progress: the bytes come through a pipe from the `RETR` task, which holds the connection. Dropped
/// half-way (cancelled, or the local side failed), the task closes the data connection, gets back in step with the
/// server and gives the login back; it isn't replaced by a new one (on PROD it couldn't be).
pub(crate) struct FtpReader {
    rx: DuplexStream,
    task: Option<JoinHandle<Result<(), String>>>,
    /// Dropped with the reader: tells the transfer task to stop.
    _stop: oneshot::Sender<()>,
}

impl AsyncRead for FtpReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.rx).poll_read(cx, buf)
    }
}

/// An upload in progress: written into a pipe the `STOR` task sends on.
pub(crate) struct FtpWriter {
    tx: Option<DuplexStream>,
    task: Option<JoinHandle<Result<u64, String>>>,
    path: String,
}

impl FtpWriter {
    /// Closes the pipe (end of file for the server) and waits for the server's answer to the transfer.
    async fn end(&mut self) -> Result<(), String> {
        if let Some(mut tx) = self.tx.take() {
            let _ = tx.shutdown().await;
        }
        match self.task.take() {
            Some(t) => match t.await {
                Ok(r) => r.map(drop),
                Err(e) => Err(format!("the upload stopped: {e}")),
            },
            None => Ok(()),
        }
    }
}

impl AsyncWrite for FtpWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = &mut *self;
        let Some(tx) = this.tx.as_mut() else {
            return Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into()));
        };
        match Pin::new(tx).poll_write(cx, buf) {
            // The transfer task ended early (the server refused the STOR): say why instead of "broken pipe".
            Poll::Ready(Err(e)) if e.kind() == std::io::ErrorKind::BrokenPipe => {
                if let Some(t) = this.task.as_mut()
                    && let Poll::Ready(r) = Pin::new(t).poll(cx)
                {
                    this.task = None;
                    let why = match r {
                        Ok(Err(m)) => m,
                        Ok(Ok(_)) => "the server ended the upload early".to_string(),
                        Err(j) => format!("the upload stopped: {j}"),
                    };
                    return Poll::Ready(Err(std::io::Error::other(why)));
                }
                Poll::Ready(Err(e))
            }
            other => other,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.tx.as_mut() {
            Some(tx) => Pin::new(tx).poll_flush(cx),
            None => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.tx.as_mut() {
            Some(tx) => Pin::new(tx).poll_shutdown(cx),
            None => Poll::Ready(Ok(())),
        }
    }
}

impl Drop for FtpWriter {
    fn drop(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}

impl RemoteFs for FtpFs {
    type Reader = FtpReader;
    type Handle = FtpWriter;

    fn caps(&self) -> Caps {
        self.caps
    }

    async fn canonicalize(&self, path: &str) -> Result<String, FsError> {
        Ok(self.normalize(path))
    }

    async fn list(&self, path: &str) -> Result<DirList, FsError> {
        let mut c = self.conn.lock().await;
        let listing = c.get().await?.list(path.as_bytes()).await.map_err(fs_err)?;
        let entries: Vec<DirEntry> = listing
            .entries
            .iter()
            .filter_map(|e| {
                // M6: a name that isn't valid UTF-8 can't be shown or addressed losslessly as a `String` yet.
                let name = std::str::from_utf8(e.name.raw()).ok()?.to_string();
                Some(DirEntry {
                    name,
                    meta: meta_of(e),
                })
            })
            .collect();
        let dropped = listing.entries.len() - entries.len();
        Ok(DirList {
            not_shown: NotShown {
                entries: (dropped + listing.unrecognised + listing.rejected_names) as u64,
                more: listing.truncated,
                // `LIST` (vsftpd's, for one) leaves them out without a word; one shown means this server doesn't.
                dots: !self.mlst
                    && !listing
                        .entries
                        .iter()
                        .any(|e| e.name.raw().starts_with(b".")),
            },
            entries,
        })
    }

    async fn stat(&self, path: &str) -> Result<Meta, FsError> {
        // FTP can't tell a link from its target: what the server reports for the name.
        self.entry(path).await
    }

    async fn lstat(&self, path: &str) -> Result<Meta, FsError> {
        self.entry(path).await
    }

    async fn exists(&self, path: &str) -> Result<bool, FsError> {
        match self.entry(path).await {
            Ok(_) => Ok(true),
            Err(e) if e.kind == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn open_read(&self, path: &str) -> Result<FtpReader, FsError> {
        let mut conn = self.conn.clone().lock_owned().await;
        conn.get().await?;
        let (rx, mut tx) = tokio::io::duplex(PIPE);
        let p = path.as_bytes().to_vec();
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let s = conn.get().await.map_err(|e| e.message)?;
            s.retr_until(&p, &mut tx, async {
                let _ = stopped.await;
            })
            .await
            .map(drop)
            .map_err(|e| e.to_string())
        });
        Ok(FtpReader {
            rx,
            task: Some(task),
            _stop: stop,
        })
    }

    async fn finish_read(&self, reader: &mut FtpReader) -> Result<(), FsError> {
        match reader.task.take() {
            Some(t) => match t.await {
                Ok(r) => r.map_err(FsError::other),
                Err(e) => Err(FsError::other(format!("the download stopped: {e}"))),
            },
            None => Ok(()),
        }
    }

    async fn create_temp(&self, path: &str, _mode: Option<u32>) -> Result<FtpWriter, FsError> {
        self.store(path).await
    }

    async fn create_direct(
        &self,
        path: &str,
        _size: u64,
        _mode: Option<u32>,
    ) -> Result<FtpWriter, FsError> {
        self.store(path).await
    }

    async fn finish(&self, handle: &mut FtpWriter) -> Result<u64, FsError> {
        handle.end().await.map_err(FsError::other)?;
        // No handle: what the server reports for the name.
        self.entry(&handle.path)
            .await?
            .size
            .ok_or_else(|| FsError::other(format!("{}: the server reports no size", handle.path)))
    }

    async fn seal(
        &self,
        handle: &mut FtpWriter,
        path: &str,
        seal: Seal,
    ) -> Result<Sealed, FsError> {
        handle.end().await.map_err(FsError::other)?;
        // Mode and owner: no SITE CHMOD/CHOWN in the client (time not preserved is reported by the caller).
        let Some(mtime) = seal.mtime.filter(|_| self.caps.set_mtime) else {
            return Ok(Sealed::default());
        };
        let mut c = self.conn.lock().await;
        let s = c.get().await?;
        Ok(Sealed {
            times: s.mfmt(path.as_bytes(), i64::from(mtime)).await.is_ok(),
            kept_private: false,
        })
    }

    async fn abort(&self, handle: &mut FtpWriter) {
        // End of file for the server (a short temporary file the caller removes) keeps the connection usable.
        let _ = handle.end().await;
    }

    async fn commit_free(&self, _from: &str, _to: &str) -> Result<bool, FsError> {
        // No link primitive: the caller probes and renames (CheckedRename).
        Ok(false)
    }

    async fn commit_replace(&self, from: &str, to: &str) -> Result<bool, FsError> {
        let mut c = self.conn.lock().await;
        match c.get().await?.rename(from.as_bytes(), to.as_bytes()).await {
            Ok(()) => Ok(true),
            Err(e) => {
                let e = fs_err(e);
                match e.kind {
                    ErrorKind::Unsupported => Err(e),
                    // Refused (many servers won't rename over a file): the caller puts the old one aside instead.
                    _ if c.session.as_ref().is_some_and(Session::is_usable) => Ok(false),
                    _ => Err(e),
                }
            }
        }
    }

    async fn rename(&self, from: &str, to: &str) -> Result<(), FsError> {
        let mut c = self.conn.lock().await;
        c.get()
            .await?
            .rename(from.as_bytes(), to.as_bytes())
            .await
            .map_err(fs_err)
    }

    async fn remove(&self, path: &str) -> Result<(), FsError> {
        let mut c = self.conn.lock().await;
        c.get().await?.dele(path.as_bytes()).await.map_err(fs_err)
    }

    async fn rmdir(&self, path: &str) -> Result<(), FsError> {
        let mut c = self.conn.lock().await;
        let r = c.get().await?.rmd(path.as_bytes()).await;
        r.map_err(|e| match maybe_missing(&e) && !self.mlst {
            true => FsError::other(format!(
                "{e}; it may hold files whose names start with a dot, which this server doesn't list"
            )),
            false => fs_err(e),
        })
    }

    async fn mkdir(&self, path: &str) -> Result<(), FsError> {
        let mut c = self.conn.lock().await;
        c.get().await?.mkd(path.as_bytes()).await.map_err(fs_err)
    }

    async fn set_mode(&self, _path: &str, _mode: u32) -> Result<(), FsError> {
        Err(FsError::new(
            ErrorKind::Unsupported,
            "changing permissions over FTP is not supported yet",
        ))
    }

    fn hash<'s>(
        &'s self,
        path: &'s str,
        limit: Duration,
    ) -> Result<impl Future<Output = Result<String, NoHash>> + 's, NoHash> {
        if self.caps.hash == HashCap::None {
            return Err(NoHash::Unavailable(
                "the server has no SHA-256 command (HASH or XSHA256)".into(),
            ));
        }
        if let Some(reason) = self.hash_unavailable.borrow().clone() {
            return Err(NoHash::Unavailable(reason));
        }
        Ok(crate::remote::within(limit, async move {
            let mut c = self.conn.lock().await;
            let s = c.get().await.map_err(|e| NoHash::ThisFile(e.message))?;
            match s.sha256(path.as_bytes()).await {
                Ok(h) => Ok(h),
                Err(e) => {
                    let e = fs_err(e);
                    if e.kind == ErrorKind::Unsupported {
                        let reason = format!("the server's checksum command failed ({e})");
                        *self.hash_unavailable.borrow_mut() = Some(reason.clone());
                        Err(NoHash::Unavailable(reason))
                    } else {
                        Err(NoHash::ThisFile(e.message))
                    }
                }
            }
        }))
    }

    async fn close(&self) {
        let mut c = self.conn.lock().await;
        if let Some(s) = c.session.take()
            && s.is_usable()
        {
            s.quit().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_split_into_parent_and_name() {
        assert_eq!(split("/a/b"), Some(("/a", "b")));
        assert_eq!(split("/a"), Some(("/", "a")));
        assert_eq!(split("/a/b/"), Some(("/a", "b")));
        assert_eq!(split("/"), None);
    }
}
