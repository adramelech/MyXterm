//! The S3 back end of [`RemoteFs`] (PROTO-007, ADR-0017 stage 2), over `myxterm-s3`.
//!
//! Paths are `/bucket/key`; `/` lists the buckets. What S3 is not, compared with a file system:
//! - **Folders** are the common start of keys, or a zero-byte marker object `folder/`. One without a marker is gone
//!   with its last file ([`Caps::implicit_folders`]). Any name can be opened as a folder: an empty one and none at all
//!   are the same thing. An object and a folder can share a name: the object is shown if it has content, else the
//!   folder, and the other one is counted as not shown.
//! - **Uploads** go to the final key's own upload and appear complete at their commit ([`Caps::staged_upload`]); the
//!   commit carries the condition "the name is free" or "still this version".
//! - **Versions**: [`Meta::version`] is the object's entity tag. Times are when the object was written.
//! - **Rename** is a copy on the server and a delete, for one object. Folders and buckets are refused.
//!
//! - **Unfinished uploads**: parts whose upload never became an object are paid for and in no listing. One whose last
//!   step wasn't answered is left alone while the server may still be at it, then looked at and removed.
//!
//! There is no sign-in to lose: every request is signed, on connections of its own. That is why two files can move at
//! once, and why the connection is over only when the server stops taking the key or shows another certificate.

use crate::remote::{
    Caps, DirEntry, DirList, ErrorKind, FsError, HashCap, Kind, Meta, NoHash, NoclobberCommit,
    NotShown, Onto, RemoteFs, Seal, Sealed, StageEnd, StageError, Staged,
};
use crate::s3_signin::S3Stop;
use crate::{Event, UnfinishedUpload, UploadState, content_type};
use myxterm_s3::{
    AbortState, BucketName, ByteRange, CancellationToken, Client, Condition, CopyOptions, ETag,
    Error, GetOptions, Guarantee, Key, Object, Prefix, PutOptions, Region, RenameState, Stored,
    UploadRef, WriteError,
};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, ready};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf};
use tokio::sync::Notify;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Between the integrity layer and the client's task. What an upload keeps in memory besides is one part.
const PIPE: usize = 256 * 1024;
/// The client gives itself 20 s to remove the parts of an upload that was given up.
const GIVE_UP: Duration = Duration::from_secs(25);
/// Trying once more to remove parts when the connection is closed.
const TIDY: Duration = Duration::from_secs(10);
/// How often a download goes on after a break without getting a single byte in between.
const RESUMES: u32 = 3;

const BUCKETS_FIXED: &str =
    "buckets aren't created, renamed or deleted from here; use the server's own console";

/// Tells whoever watches the connection, once, that it is over ([`S3Stop`]).
struct Ends(RefCell<Option<oneshot::Sender<S3Stop>>>);

impl Ends {
    /// An S3 error as the integrity layer needs it.
    fn fs_err(&self, e: Error) -> FsError {
        if let Some(stop) = S3Stop::ends_a_session(&e)
            && let Some(tx) = self.0.borrow_mut().take()
        {
            let _ = tx.send(stop);
        }
        let kind = match &e {
            Error::NotFound | Error::NoSuchBucket => ErrorKind::NotFound,
            Error::Timeout(_) => ErrorKind::TimedOut,
            Error::Unsupported(_) => ErrorKind::Unsupported,
            _ => ErrorKind::Other,
        };
        FsError::new(kind, e.to_string())
    }
}

pub(crate) struct S3Fs<'n> {
    client: Client,
    /// The session's bucket, shown when the key may not list buckets.
    bucket: Option<BucketName>,
    home: String,
    ends: Rc<Ends>,
    /// Stops a copy on the server when nobody waits for it any more.
    closing: CancellationToken,
    /// Stops the rename that runs, or is about to.
    renaming: RefCell<CancellationToken>,
    /// What is left of uploads, and when to look again: by then the server is through with putting one together, so
    /// removing its parts can't take away a file that is still becoming one.
    left: RefCell<Vec<(UploadRef, Instant)>>,
    /// Something was added to `left`.
    more_left: Notify,
    /// Where buckets are, as the app was told.
    regions: RefCell<HashMap<BucketName, Region>>,
    notify: &'n (dyn Fn(Event) + Send + Sync),
}

/// What a path names.
enum At {
    Root,
    Bucket(BucketName),
    /// Never empty, no `/` at the end.
    In(BucketName, String),
}

fn invalid(e: Error) -> FsError {
    FsError::other(e.to_string())
}

fn at(path: &str) -> Result<At, FsError> {
    let path = path.trim_matches('/');
    if path.is_empty() {
        return Ok(At::Root);
    }
    let (bucket, key) = path.split_once('/').unwrap_or((path, ""));
    let bucket = BucketName::new(bucket).map_err(invalid)?;
    Ok(if key.is_empty() {
        At::Bucket(bucket)
    } else {
        At::In(bucket, key.to_string())
    })
}

fn object(path: &str) -> Result<Object, FsError> {
    match at(path)? {
        At::In(bucket, key) => Ok(Object::new(bucket, Key::new(key).map_err(invalid)?)),
        _ => Err(FsError::other("files can only be inside a bucket")),
    }
}

fn dir_meta(mtime: Option<i64>) -> Meta {
    Meta {
        kind: Kind::Dir,
        size: None,
        mtime: mtime.and_then(|t| u32::try_from(t).ok()),
        permissions: None,
        uid: None,
        gid: None,
        version: None,
    }
}

fn file_meta(size: Option<u64>, modified: Option<i64>, etag: Option<&ETag>) -> Meta {
    Meta {
        kind: Kind::File,
        size,
        version: etag.map(|e| e.as_str().to_string()),
        ..dir_meta(modified)
    }
}

fn not_there() -> FsError {
    FsError::new(ErrorKind::NotFound, "no such file or folder")
}

/// Lexical: S3 has no links and nothing relative.
fn normalize(home: &str, path: &str) -> String {
    let joined = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("{home}/{path}")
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

impl<'n> S3Fs<'n> {
    pub fn new(
        client: Client,
        bucket: Option<BucketName>,
        folder: &Prefix,
        over: oneshot::Sender<S3Stop>,
        notify: &'n (dyn Fn(Event) + Send + Sync),
    ) -> S3Fs<'n> {
        let closing = CancellationToken::new();
        S3Fs {
            home: match &bucket {
                Some(b) => normalize("", &format!("/{b}/{}", folder.as_str())),
                None => "/".into(),
            },
            client,
            bucket,
            ends: Rc::new(Ends(RefCell::new(Some(over)))),
            renaming: RefCell::new(closing.child_token()),
            closing,
            left: RefCell::default(),
            more_left: Notify::new(),
            regions: RefCell::default(),
            notify,
        }
    }

    pub fn home(&self) -> &str {
        &self.home
    }

    /// Cancelled when the user closed the connection.
    pub fn closing(&self) -> CancellationToken {
        self.closing.clone()
    }

    /// The region of the session's own bucket, or the endpoint's.
    pub fn region(&self) -> String {
        let region = self.client.region(self.bucket.as_ref());
        if let Some(b) = &self.bucket {
            (self.regions.borrow_mut()).insert(b.clone(), region.clone());
        }
        region.as_str().to_string()
    }

    /// After a request about the bucket worked.
    fn tell_region(&self, bucket: &BucketName) {
        let now = self.client.region(Some(bucket));
        let mut known = self.regions.borrow_mut();
        let before = known.insert(bucket.clone(), now.clone());
        if before.unwrap_or_else(|| self.client.region(None)) != now {
            (self.notify)(Event::S3Region {
                bucket: bucket.to_string(),
                region: now.as_str().to_string(),
            });
        }
    }

    fn tell_unfinished(&self, up: &UploadRef, state: UploadState) {
        let upload = UnfinishedUpload {
            path: format!("/{}", up.object),
            upload_id: up.upload_id().to_string(),
        };
        (self.notify)(Event::UnfinishedUpload { upload, state });
    }

    fn leave(&self, up: UploadRef) {
        if self.left.borrow().iter().any(|(u, _)| *u == up) {
            return;
        }
        self.tell_unfinished(&up, UploadState::Kept);
        let when = Instant::now() + self.client.commit_timeout();
        self.left.borrow_mut().push((up, when));
        self.more_left.notify_one();
    }

    /// Looks at what uploads left behind when it is time. Never ends; no timer runs while nothing is left.
    pub async fn watch_unfinished(&self) {
        loop {
            let due = self.left.borrow().iter().map(|(_, at)| *at).min();
            tokio::select! {
                () = self.more_left.notified() => continue,
                () = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {}
            }
            let now = Instant::now();
            let ready: Vec<_> = (self.left.borrow().iter())
                .filter(|(_, at)| *at <= now)
                .map(|(up, _)| up.clone())
                .collect();
            for up in ready {
                self.settle(&up).await;
            }
        }
    }

    /// Removes what is left of an upload unless the server says that it is gone, and tells the result of one the app
    /// knows about. If it fails, the end of the connection tries once more.
    async fn settle(&self, up: &UploadRef) {
        let state = match self.client.upload_is_open(up).await {
            Ok(false) => UploadState::Gone,
            // Not every key may look at parts; removing is still ours to try.
            Ok(true) | Err(Error::AccessDenied(_) | Error::Unsupported(_)) => {
                self.drop_parts(up).await
            }
            Err(e) => UploadState::Failed(self.err(e).message),
        };
        let known = self.left.borrow().iter().any(|(u, _)| u == up);
        self.left.borrow_mut().retain(|(u, _)| u != up);
        if known || matches!(state, UploadState::Failed(_)) {
            self.tell_unfinished(up, state);
        }
    }

    async fn drop_parts(&self, up: &UploadRef) -> UploadState {
        match self.client.abort_upload(up).await {
            Ok(AbortState::Aborted) => UploadState::Removed,
            Ok(AbortState::Gone) => UploadState::Gone,
            Err(e) => UploadState::Failed(self.err(e).message),
        }
    }

    fn err(&self, e: Error) -> FsError {
        self.ends.fs_err(e)
    }

    async fn folder_exists(&self, bucket: &BucketName, folder: &Prefix) -> Result<bool, FsError> {
        let c = self.client.folder_content(bucket, folder).await;
        let c = c.map_err(|e| self.err(e))?;
        Ok(c.marker || c.more)
    }

    async fn entry(&self, path: &str) -> Result<Meta, FsError> {
        let (bucket, key) = match at(path)? {
            At::Root => return Ok(dir_meta(None)),
            At::Bucket(b) => {
                let there = self.client.check_bucket(&b).await;
                return there.map(|()| dir_meta(None)).map_err(|e| self.err(e));
            }
            At::In(b, k) => (b, k),
        };
        let folder = Prefix::new(&key).map_err(invalid)?;
        let object = Object::new(bucket.clone(), Key::new(key).map_err(invalid)?);
        match self.client.head(&object).await {
            // Some servers show a folder as an empty object, and so do some programs.
            Ok(i) if i.size == 0 && self.folder_exists(&bucket, &folder).await? => {
                Ok(dir_meta(None))
            }
            Ok(i) => Ok(file_meta(Some(i.size), i.modified, i.etag.as_ref())),
            Err(Error::NotFound) => match self.folder_exists(&bucket, &folder).await? {
                true => Ok(dir_meta(None)),
                false => Err(not_there()),
            },
            Err(e) => Err(self.err(e)),
        }
    }

    async fn buckets(&self) -> Result<DirList, FsError> {
        let mut out = DirList::default();
        let mut add = |name: &BucketName, created| {
            out.entries.push(DirEntry {
                name: name.to_string(),
                meta: dir_meta(created),
            });
        };
        match self.client.list_buckets().await {
            Ok(all) => {
                for b in &all.buckets {
                    add(&b.name, b.created);
                }
                // One that belongs to somebody else isn't in the list.
                if let Some(own) = &self.bucket
                    && !all.buckets.iter().any(|b| b.name == *own)
                {
                    add(own, None);
                }
                out.not_shown = NotShown {
                    entries: all.skipped.count,
                    more: all.truncated,
                    dots: false,
                };
            }
            Err(e @ (Error::AccessDenied(_) | Error::Unsupported(_))) => match &self.bucket {
                Some(own) => add(own, None),
                None => {
                    return Err(FsError::other(format!(
                        "this access key may not list the buckets, or it is wrong ({e}); enter the bucket's name in the session, or check the key"
                    )));
                }
            },
            Err(e) => return Err(self.err(e)),
        }
        Ok(out)
    }

    async fn folder(&self, bucket: &BucketName, key: &str) -> Result<DirList, FsError> {
        let folder = Prefix::new(key).map_err(invalid)?;
        let l = self.client.list_folder(bucket, &folder).await;
        let l = l.map_err(|e| self.err(e))?;
        self.tell_region(bucket);
        let empty = l.folders.is_empty() && l.files.is_empty() && !l.marker;
        if empty && !folder.is_root() && l.skipped.count == 0 && !l.truncated {
            let object = Object::new(bucket.clone(), Key::new(key).map_err(invalid)?);
            if self.client.head(&object).await.is_ok() {
                return Err(FsError::other("it is a file, not a folder"));
            }
        }
        // The rule of `entry`: of two with one name, the object if it has content, else the folder.
        let mut folders: HashSet<String> = l.folders.into_iter().collect();
        let mut hidden = 0;
        let mut entries = Vec::with_capacity(folders.len() + l.files.len());
        let mut seen = HashSet::with_capacity(l.files.len());
        for f in l.files {
            // No honest server lists a key twice, and nothing here could tell the two apart.
            if !seen.insert(f.name.clone()) {
                hidden += 1;
                continue;
            }
            if folders.contains(&f.name) {
                hidden += 1;
                if f.size == Some(0) {
                    continue;
                }
                folders.remove(&f.name);
            }
            entries.push(DirEntry {
                meta: file_meta(f.size, f.modified, f.etag.as_ref()),
                name: f.name,
            });
        }
        entries.extend(folders.into_iter().map(|name| DirEntry {
            name,
            meta: dir_meta(None),
        }));
        Ok(DirList {
            entries,
            not_shown: NotShown {
                entries: l.skipped.count + hidden,
                more: l.truncated,
                dots: false,
            },
        })
    }

    async fn rename_object(&self, from: &Object, to: &Object, to_path: &str) -> Result<(), String> {
        let info = self.client.head(from).await;
        let info = info.map_err(|e| self.err(e).message)?;
        let mut opts = CopyOptions {
            condition: Condition::MustNotExist,
            source: info.etag,
        };
        let stop = self.renaming.borrow().clone();
        loop {
            let r = self.client.rename(from, to, &opts, &stop).await;
            let Err(e) = r else { return Ok(()) };
            let left = match e.leftover {
                Some(u) => {
                    let said = format!("; {}", leftover(&u));
                    self.leave(*u);
                    said
                }
                None => String::new(),
            };
            let state = e.state;
            let why = match e.error {
                Error::ConditionalWritesUnsupported
                    if opts.condition == Condition::MustNotExist =>
                {
                    opts.condition = Condition::CheckedBefore;
                    continue;
                }
                Error::AlreadyExists => format!("{to_path} already exists"),
                e => self.err(e).message,
            };
            return Err(match state {
                RenameState::NotCopied => format!("{why}; nothing was renamed{left}"),
                RenameState::MaybeCopied => format!(
                    "{why}; the old name is untouched, and {to_path} may or may not have been written{left}"
                ),
                RenameState::BothExist => format!(
                    "it was copied to {to_path}, but the old name couldn't be deleted ({why}); both are there now"
                ),
                RenameState::SourceUnknown => format!(
                    "it was copied to {to_path}; whether the old name is gone is unknown ({why})"
                ),
            });
        }
    }
}

fn leftover(up: &UploadRef) -> String {
    format!(
        "parts of an unfinished upload of {} are still stored on the server and use space there",
        up.object
    )
}

/// The end of a pipe an upload reads from. The end of the data counts only after the commit was given: a pipe that
/// is merely dropped must never look like a complete file.
struct Gate {
    pipe: DuplexStream,
    commit: Arc<AtomicBool>,
}

impl AsyncRead for Gate {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.pipe).poll_read(cx, buf))?;
        let ended = buf.filled().len() == before && buf.remaining() > 0;
        if ended && !self.commit.load(Ordering::Acquire) {
            return Poll::Ready(Err(std::io::Error::other("the upload was given up")));
        }
        Poll::Ready(Ok(()))
    }
}

/// An upload under way. Dropping it gives it up; the client then removes its parts by itself.
pub(crate) struct S3Writer {
    /// `None` once no more bytes come.
    pipe: Option<DuplexStream>,
    commit: Arc<AtomicBool>,
    cancel: CancellationToken,
    task: Option<JoinHandle<Result<Stored, WriteError>>>,
    object: Object,
}

impl Drop for S3Writer {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl AsyncWrite for S3Writer {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match &mut self.pipe {
            Some(p) => Pin::new(p).poll_write(cx, buf),
            None => Poll::Ready(Err(std::io::ErrorKind::BrokenPipe.into())),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    /// Doesn't end the upload: only [`RemoteFs::end_stage`] does.
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// A download under way.
pub(crate) struct S3Reader {
    pipe: DuplexStream,
    task: Option<JoinHandle<Result<(), Error>>>,
    ends: Rc<Ends>,
}

impl Drop for S3Reader {
    fn drop(&mut self) {
        if let Some(t) = &self.task {
            t.abort();
        }
    }
}

impl AsyncRead for S3Reader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.pipe).poll_read(cx, buf))?;
        if buf.filled().len() > before || buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        // The end of the pipe is the end of the file only if the client says that everything arrived.
        let Some(task) = &mut self.task else {
            return Poll::Ready(Ok(()));
        };
        let r = ready!(Pin::new(task).poll(cx));
        self.task = None;
        Poll::Ready(match r {
            Ok(Ok(())) => Ok(()),
            Ok(Err(Error::ObjectChanged)) => Err(std::io::Error::other(
                "the file changed on the server during the download; try again",
            )),
            Ok(Err(e)) => {
                let e = self.ends.fs_err(e);
                Err(std::io::Error::other(match e.kind {
                    ErrorKind::TimedOut => crate::TIMED_OUT.to_string(),
                    _ => e.message,
                }))
            }
            Err(e) => Err(std::io::Error::other(format!("the download stopped: {e}"))),
        })
    }
}

/// Sends the object into `out`. After a break it goes on where it stopped, but only with the very same version.
async fn fetch(
    client: Client,
    object: Object,
    mut version: Option<ETag>,
    mut out: DuplexStream,
) -> Result<(), Error> {
    let mut at = 0;
    let mut tries = 0;
    loop {
        let opts = GetOptions {
            range: (at > 0).then_some(ByteRange {
                start: at,
                end: None,
            }),
            if_match: version.clone(),
        };
        let e = match client.get(&object, &opts).await {
            Err(e) => e,
            Ok(mut d) => {
                version = version.or_else(|| d.info().etag.clone());
                let size = d.info().size;
                let e = loop {
                    match d.chunk().await {
                        Ok(Some(b)) => {
                            if out.write_all(&b).await.is_err() {
                                return Ok(()); // nobody reads any more
                            }
                            at += b.len() as u64;
                            tries = 0;
                        }
                        Ok(None) => return Ok(()),
                        Err(e) => break e,
                    }
                };
                // Everything arrived; only the end of the answer didn't.
                if broke(&e) && at == size {
                    return Ok(());
                }
                e
            }
        };
        if !broke(&e) || version.is_none() || tries == RESUMES {
            return Err(e);
        }
        tries += 1;
        tokio::time::sleep(Duration::from_millis(200) * tries).await;
    }
}

fn broke(e: &Error) -> bool {
    matches!(
        e,
        Error::Truncated { .. } | Error::Io(_) | Error::Timeout(_) | Error::Connect(_)
    )
}

fn no_temporary_files<T>() -> Result<T, FsError> {
    Err(FsError::new(
        ErrorKind::Unsupported,
        "uploads to S3 don't use temporary files",
    ))
}

impl RemoteFs for S3Fs<'_> {
    type Reader = S3Reader;
    type Handle = S3Writer;

    fn caps(&self) -> Caps {
        Caps {
            exclusive_create: false,
            verify_by_handle: false,
            noclobber_commit: NoclobberCommit::CheckedRename,
            atomic_replace: true,
            hash: if self.client.stores_checksums() {
                HashCap::Sha256
            } else {
                HashCap::None
            },
            exact_mtime: true,
            set_mtime: false,
            set_mode: false,
            lstat: true,
            // Every request has a connection of its own (tests/s3.rs: two uploads at once).
            concurrent_ops: true,
            utf8_names: true,
            in_place_new: false,
            staged_upload: true,
            implicit_folders: true,
            read_from: false,
        }
    }

    async fn canonicalize(&self, path: &str) -> Result<String, FsError> {
        Ok(normalize(&self.home, path))
    }

    async fn list(&self, path: &str) -> Result<DirList, FsError> {
        match at(path)? {
            At::Root => self.buckets().await,
            At::Bucket(b) => self.folder(&b, "").await,
            At::In(b, key) => self.folder(&b, &key).await,
        }
    }

    async fn stat(&self, path: &str) -> Result<Meta, FsError> {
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

    async fn open_read(&self, path: &str) -> Result<S3Reader, FsError> {
        self.open_exact(path, None).await
    }

    async fn open_exact(&self, path: &str, version: Option<&str>) -> Result<S3Reader, FsError> {
        let object = object(path)?;
        let version = version.map(known).transpose()?;
        let (out, pipe) = tokio::io::duplex(PIPE);
        let task = tokio::spawn(fetch(self.client.clone(), object, version, out));
        Ok(S3Reader {
            pipe,
            task: Some(task),
            ends: self.ends.clone(),
        })
    }

    /// The reader's end of file already is the client's word that all of it arrived.
    async fn finish_read(&self, _reader: &mut S3Reader) -> Result<(), FsError> {
        Ok(())
    }

    async fn create_temp(&self, _path: &str, _mode: Option<u32>) -> Result<S3Writer, FsError> {
        no_temporary_files()
    }

    async fn create_direct(
        &self,
        _path: &str,
        _size: u64,
        _mode: Option<u32>,
    ) -> Result<S3Writer, FsError> {
        no_temporary_files()
    }

    async fn finish(&self, _handle: &mut S3Writer) -> Result<u64, FsError> {
        no_temporary_files()
    }

    async fn seal(
        &self,
        _handle: &mut S3Writer,
        _path: &str,
        _seal: Seal,
    ) -> Result<Sealed, FsError> {
        no_temporary_files()
    }

    async fn abort(&self, handle: &mut S3Writer) {
        handle.cancel.cancel();
    }

    async fn stage(&self, path: &str, size: u64, onto: Onto<'_>) -> Result<S3Writer, FsError> {
        let object = object(path)?;
        let condition = match (onto.version.map(known).transpose()?, onto.checked_only) {
            (None, false) => Condition::MustNotExist,
            (None, true) => Condition::CheckedBefore,
            (Some(v), false) => Condition::Replace(v),
            (Some(v), true) => Condition::ReplaceChecked(v),
        };
        let (pipe, read) = tokio::io::duplex(PIPE);
        let commit = Arc::new(AtomicBool::new(false));
        let cancel = CancellationToken::new();
        let mut gate = Gate {
            pipe: read,
            commit: commit.clone(),
        };
        let (client, to, stop) = (self.client.clone(), object.clone(), cancel.clone());
        let task = tokio::spawn(async move {
            let opts = PutOptions {
                condition,
                content_type: content_type::guess(to.key.as_str()).map(Into::into),
            };
            client.upload(&to, &mut gate, size, &opts, &stop).await
        });
        Ok(S3Writer {
            pipe: Some(pipe),
            commit,
            cancel,
            task: Some(task),
            object,
        })
    }

    async fn end_stage(&self, w: &mut S3Writer, commit: bool) -> Result<Staged, StageError> {
        if commit {
            w.commit.store(true, Ordering::Release);
        } else {
            w.cancel.cancel();
        }
        w.pipe = None;
        let failed = |end, message: String, leftover| StageError {
            end,
            message,
            leftover,
        };
        let Some(task) = &mut w.task else {
            return Err(failed(
                StageEnd::Failed,
                "the upload had already ended".into(),
                None,
            ));
        };
        let limit = if commit { Duration::MAX } else { GIVE_UP };
        let ended = tokio::time::timeout(limit, &mut *task).await;
        if ended.is_err() {
            task.abort();
        }
        w.task = None;
        // Whether a commit could have been on its way.
        let sent = w.commit.load(Ordering::Acquire);
        let look = || format!("look at /{} before you upload it again", w.object);
        let stored = match ended {
            Ok(Ok(r)) => r,
            stuck => {
                let why = match stuck {
                    Ok(Err(e)) => format!("the upload stopped: {e}"),
                    _ => "the server didn't answer while the upload was given up".to_string(),
                };
                let mut open = self.client.open_uploads();
                open.retain(|u| u.object == w.object);
                let left = open.first().map(leftover);
                open.into_iter().for_each(|up| self.leave(up));
                return Err(if sent {
                    failed(StageEnd::Unknown, format!("{why}; {}", look()), left)
                } else {
                    failed(StageEnd::Cancelled, why, left)
                });
            }
        };
        stored
            .map(|s| Staged {
                version: s.etag.as_str().to_string(),
                enforced: s.guarantee == Guarantee::Enforced,
                lost: s.lost,
            })
            .map_err(|e| {
                let left = e.leftover.as_deref().map(leftover);
                if let Some(up) = e.leftover {
                    self.leave(*up);
                }
                if e.maybe_written {
                    let why = match e.error {
                        Error::Cancelled => "cancelled when the last step was already on its way; \
                             the file may or may not have been written"
                            .to_string(),
                        e => self.err(e).message,
                    };
                    return failed(StageEnd::Unknown, format!("{why}; {}", look()), left);
                }
                let end = match &e.error {
                    Error::Cancelled => StageEnd::Cancelled,
                    Error::AlreadyExists
                    | Error::ObjectChanged
                    | Error::PreconditionFailed
                    | Error::Conflict(_) => StageEnd::Changed,
                    Error::ConditionalWritesUnsupported => StageEnd::NotEnforced,
                    Error::Timeout(_) => StageEnd::TimedOut,
                    _ => StageEnd::Failed,
                };
                let why = match e.error {
                    Error::SourceTooLong { .. } | Error::SourceTooShort { .. } => {
                        "the local file changed during the upload".to_string()
                    }
                    e => self.err(e).message,
                };
                failed(end, format!("{why}; nothing was written"), left)
            })
    }

    async fn commit_free(&self, _from: &str, _to: &str) -> Result<bool, FsError> {
        Ok(false)
    }

    async fn commit_replace(&self, _from: &str, _to: &str) -> Result<bool, FsError> {
        Ok(false)
    }

    async fn rename(&self, from: &str, to: &str) -> Result<(), FsError> {
        if self.entry(from).await?.is_dir() {
            return Err(FsError::new(
                ErrorKind::Unsupported,
                "S3 can't rename a folder: every object in it would have to be copied and deleted one by one, and an \
                 interruption would leave half of it under each name. Make a new folder and move the files",
            ));
        }
        let renamed = self.rename_object(&object(from)?, &object(to)?, to).await;
        renamed.map_err(FsError::other)
    }

    async fn remove(&self, path: &str) -> Result<(), FsError> {
        let deleted = self.client.delete(&object(path)?, None).await;
        deleted.map_err(|e| self.err(e))
    }

    async fn remove_exact(&self, path: &str, version: Option<&str>) -> Result<(), FsError> {
        let version = version.map(known).transpose()?;
        let deleted = self.client.delete(&object(path)?, version.as_ref()).await;
        deleted.map_err(|e| self.err(e))
    }

    fn fixed(&self, path: &str) -> Option<&'static str> {
        match at(path) {
            Ok(At::Root | At::Bucket(_)) => Some(BUCKETS_FIXED),
            _ => None,
        }
    }

    /// Removes the marker, and only that: what else is under the folder keeps it alive.
    async fn rmdir(&self, path: &str) -> Result<(), FsError> {
        let At::In(bucket, key) = at(path)? else {
            return Err(FsError::other(BUCKETS_FIXED));
        };
        let folder = Prefix::new(&key).map_err(invalid)?;
        let c = self.client.folder_content(&bucket, &folder).await;
        let c = c.map_err(|e| self.err(e))?;
        if c.more {
            return Err(FsError::other("it isn't empty"));
        }
        let Some(marker) = folder.marker().filter(|_| c.marker) else {
            return Err(not_there());
        };
        let marker = Object::new(bucket, marker);
        let info = self.client.head(&marker).await.map_err(|e| self.err(e))?;
        if info.size > 0 {
            return Err(FsError::other(format!(
                "the object {marker} that stands for it holds {} bytes of data",
                info.size
            )));
        }
        let deleted = self.client.delete(&marker, info.etag.as_ref()).await;
        deleted.map_err(|e| self.err(e))
    }

    async fn mkdir(&self, path: &str) -> Result<(), FsError> {
        let At::In(bucket, key) = at(path)? else {
            return Err(FsError::other(BUCKETS_FIXED));
        };
        let folder = Prefix::new(&key).map_err(invalid)?;
        let object = Object::new(bucket.clone(), Key::new(key).map_err(invalid)?);
        match self.client.head(&object).await {
            Ok(_) => return Err(FsError::other("a file has this name")),
            // Not every key may look; the marker's own condition still holds.
            Err(Error::NotFound | Error::AccessDenied(_)) => {}
            Err(e) => return Err(self.err(e)),
        }
        let made = self.client.new_folder(&bucket, &folder).await;
        made.map(|_| ()).map_err(|e| self.err(e.error))
    }

    async fn set_mode(&self, _path: &str, _mode: u32) -> Result<(), FsError> {
        Err(FsError::new(
            ErrorKind::Unsupported,
            "objects in S3 have no permission bits",
        ))
    }

    fn hash<'s>(
        &'s self,
        path: &'s str,
        limit: Duration,
    ) -> Result<impl Future<Output = Result<String, NoHash>> + 's, NoHash> {
        let object = object(path).map_err(|e| NoHash::ThisFile(e.message))?;
        Ok(crate::remote::within(limit, async move {
            match self.client.stored_sha256(&object).await {
                Ok(Some(sum)) => Ok(crate::hex(&sum)),
                Ok(None) => Err(NoHash::ThisFile(
                    "the server keeps no SHA-256 of the whole object".into(),
                )),
                Err(e) => Err(NoHash::ThisFile(self.err(e).message)),
            }
        }))
    }

    fn stop_operation(&self, stop: bool) {
        if stop {
            self.renaming.borrow().cancel();
        } else {
            self.renaming.replace(self.closing.child_token());
        }
    }

    async fn remove_unfinished(&self, upload: &UnfinishedUpload) -> UploadState {
        let up = object(&upload.path)
            .and_then(|o| UploadRef::new(o, &upload.upload_id).map_err(invalid));
        match up {
            Ok(up) => {
                let state = self.drop_parts(&up).await;
                if !matches!(state, UploadState::Failed(_)) {
                    self.left.borrow_mut().retain(|(u, _)| *u != up);
                }
                state
            }
            Err(e) => UploadState::Failed(e.message),
        }
    }

    /// Also takes away what may still be put together: the user was told "unknown", and it can only be our own new
    /// file that then doesn't appear. Nobody could remove its parts later, because the app forgets them here.
    async fn close(&self) {
        self.closing.cancel();
        let tidy = async {
            for up in self.client.open_uploads() {
                self.settle(&up).await;
            }
        };
        if tokio::time::timeout(TIDY, tidy).await.is_err() {
            for up in self.client.open_uploads() {
                let why = "the server didn't answer in time before the connection was closed";
                self.tell_unfinished(&up, UploadState::Failed(why.into()));
            }
        }
        self.client.close_idle_connections();
    }
}

/// A version this back end handed out earlier.
fn known(version: &str) -> Result<ETag, FsError> {
    ETag::parse(version).ok_or_else(|| FsError::other("the object's version isn't readable"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert!(matches!(at("/"), Ok(At::Root)));
        assert!(matches!(at("/bucket"), Ok(At::Bucket(b)) if b.as_str() == "bucket"));
        assert!(
            matches!(at("/bucket/a/b"), Ok(At::In(b, k)) if b.as_str() == "bucket" && k == "a/b")
        );
        assert!(at("/Not A Bucket/x").is_err());
        assert!(object("/bucket").is_err() && object("/").is_err());
        assert!(object("/bucket/a\\b").is_err());
        assert_eq!(normalize("/b/home", "."), "/b/home");
        assert_eq!(normalize("/b/home", "../x//y/./"), "/b/x/y");
        assert_eq!(normalize("/", "/../.."), "/");
    }

    #[tokio::test]
    async fn a_dropped_pipe_is_no_end_of_file() {
        use tokio::io::AsyncReadExt;
        for committed in [false, true] {
            let (mut tx, rx) = tokio::io::duplex(16);
            let commit = Arc::new(AtomicBool::new(false));
            let mut gate = Gate {
                pipe: rx,
                commit: commit.clone(),
            };
            tx.write_all(b"abc").await.unwrap();
            commit.store(committed, Ordering::Release);
            drop(tx);
            let mut out = Vec::new();
            assert_eq!(gate.read_to_end(&mut out).await.is_ok(), committed);
            assert_eq!(out, b"abc");
        }
    }
}
