//! Uploads. Up to one part in size: a single PUT. Larger: a multipart upload, one part in memory at a time.
//!
//! Every body is hashed before it is sent and its SHA-256 is part of the signature, so the server compares what it
//! received with what was signed and refuses anything else. S3 makes an object only out of a complete, accepted
//! upload; until then the old object is untouched.
//!
//! A multipart upload that ends in an error or a cancel is aborted here (its parts cost storage and are invisible in
//! listings). If the future is dropped instead, or the abort fails, the upload stays in [`Client::open_uploads`].

use crate::client::{Call, Client, Repeat, Want, WriteOp};
use crate::conn::lock;
use crate::encode::{base64, xml_escape};
use crate::endpoint::BucketName;
use crate::error::{Condition, Error, Guarantee};
use crate::key::{ETag, Prefix};
use crate::object::{Object, ObjectInfo};
use crate::{MAX_PARTS, time};
use bytes::{BufMut, Bytes, BytesMut};
use hyper::Method;
use sha2::{Digest, Sha256};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::sync::CancellationToken;

const MIB: u64 = 1 << 20;
/// Tidying up after a cancel doesn't hold the user longer than this.
const ABORT_WITHIN: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, Default)]
pub struct PutOptions {
    pub condition: Condition,
    /// Of a new object. One that is replaced keeps its own, with its other settings and metadata.
    pub content_type: Option<String>,
}

/// A finished upload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    pub etag: ETag,
    pub size: u64,
    pub guarantee: Guarantee,
    /// What the replaced version had and the new one hasn't, in words ("tags"). Not known for
    /// [`Condition::Overwrite`], which doesn't look.
    pub lost: Vec<&'static str>,
}

/// One multipart upload of ours: enough to look for it and abort it, also after a restart of the app. The ID isn't
/// a secret (it is useless without the access key).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadRef {
    pub object: Object,
    upload_id: String,
}

impl UploadRef {
    pub fn new(object: Object, upload_id: impl Into<String>) -> Result<UploadRef, Error> {
        let upload_id = upload_id.into();
        let ok = (1..=2048).contains(&upload_id.len())
            && upload_id.bytes().all(|b| b.is_ascii_graphic());
        if ok {
            Ok(UploadRef { object, upload_id })
        } else {
            Err(Error::Protocol("the upload ID isn't valid"))
        }
    }

    pub fn upload_id(&self) -> &str {
        &self.upload_id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbortState {
    /// The server removed the parts.
    Aborted,
    /// The server doesn't know the upload (any more): aborted earlier, or completed.
    Gone,
}

/// Why a write failed, and what it may have left behind.
#[derive(Debug)]
pub struct WriteError {
    pub error: Error,
    /// The object may have been written all the same: the answer was lost, or the cancel came too late. Look before
    /// telling the user that nothing changed.
    pub maybe_written: bool,
    /// Parts of an unfinished upload that are still stored ([`Client::abort_upload`]).
    pub leftover: Option<Box<UploadRef>>,
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for WriteError {}

impl From<Error> for WriteError {
    fn from(error: Error) -> WriteError {
        WriteError {
            // "Not confirmed": the server said yes, but not to what was sent.
            maybe_written: error.outcome_unknown() || matches!(error, Error::NotConfirmed(_)),
            error,
            leftover: None,
        }
    }
}

/// What [`Client::probe_conditional_writes`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConditionalWrites {
    Enforced,
    /// The server takes the condition and ignores it.
    Ignored,
    /// The server answers that it doesn't know the condition.
    Refused,
}

/// `f`, or [`Error::Cancelled`] as soon as `cancel` says so (`f` is dropped, which closes its connection).
pub(crate) async fn or_cancel<T>(
    cancel: &CancellationToken,
    f: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(Error::Cancelled),
        r = f => r,
    }
}

fn source(e: std::io::Error) -> Error {
    Error::Source(e.to_string())
}

/// Reads exactly `n` bytes into one buffer of that size, hashing on the way. `done` of `len` were read before.
async fn read_part<R: AsyncRead + Unpin>(
    src: &mut R,
    n: u64,
    done: u64,
    len: u64,
) -> Result<(Bytes, [u8; 32]), Error> {
    let n = usize::try_from(n).map_err(|_| Error::TooLarge("one part doesn't fit in memory"))?;
    let mut buf = BytesMut::with_capacity(n);
    let mut hash = Sha256::new();
    while buf.len() < n {
        let at = buf.len();
        let got = src
            .read_buf(&mut (&mut buf).limit(n - at))
            .await
            .map_err(source)?;
        if got == 0 {
            return Err(Error::SourceTooShort {
                expected: len,
                got: done + at as u64,
            });
        }
        hash.update(&buf[at..]);
    }
    Ok((buf.freeze(), hash.finalize().into()))
}

/// The file must end where it was said to end: one that grew meanwhile was changed while it was read.
async fn expect_end<R: AsyncRead + Unpin>(src: &mut R, len: u64) -> Result<(), Error> {
    match src.read(&mut [0u8; 1]).await.map_err(source)? {
        0 => Ok(()),
        _ => Err(Error::SourceTooLong { expected: len }),
    }
}

/// The part size for `len` bytes: `part`, or larger so that 10,000 parts are enough, in whole MiB up to `max`.
fn plan(len: u64, part: u64, max: u64) -> Result<u64, Error> {
    if len <= part.saturating_mul(MAX_PARTS) {
        return Ok(part);
    }
    let size = len.div_ceil(MAX_PARTS).div_ceil(MIB) * MIB;
    if size <= max {
        Ok(size)
    } else {
        Err(Error::TooLarge("10,000 parts of the largest part size"))
    }
}

impl<'a> Call<'a> {
    /// The header the server enforces the condition with, if it is to.
    pub(crate) fn condition(self, c: &Condition) -> Call<'a> {
        match c {
            Condition::MustNotExist => self.header("if-none-match", "*"),
            Condition::Replace(e) => self.header("if-match", e.quoted()),
            Condition::CheckedBefore | Condition::ReplaceChecked(_) | Condition::Overwrite => self,
        }
    }

    /// The settings of the version that is replaced, and for a new object its type.
    fn settings(mut self, before: &Look, opts: &PutOptions) -> Call<'a> {
        if let Look::There(old) = before {
            self.headers.extend(old.settings());
        }
        if self.headers.iter().any(|(n, _)| n == "content-type") {
            return self;
        }
        let guess = opts.content_type.as_deref();
        self.header("content-type", guess.unwrap_or("application/octet-stream"))
    }
}

/// What was under the name right before a write.
pub(crate) enum Look {
    /// Nobody asked ([`Condition::Overwrite`]).
    Skipped,
    Free,
    There(Box<ObjectInfo>),
}

impl Look {
    fn lost(&self) -> Vec<&'static str> {
        match self {
            Look::There(old) => old.not_in_settings(),
            _ => Vec::new(),
        }
    }
}

pub(crate) struct Part {
    pub number: u32,
    pub etag: ETag,
    pub sha256: Option<String>,
}

/// How a CompleteMultipartUpload ended badly.
pub(crate) struct Incomplete {
    pub error: Error,
    /// The answer was lost: the server may still be putting the object together, so the upload isn't aborted.
    pub answer_lost: bool,
}

impl Client {
    /// Looks at the target before a write, whatever the server enforces: most accidents are caught here also on
    /// servers that ignore conditions.
    pub(crate) async fn check_condition(
        &self,
        to: &Object,
        c: &Condition,
        op: WriteOp,
    ) -> Result<Look, Error> {
        if self.refuses_condition(op, c) {
            return Err(Error::ConditionalWritesUnsupported);
        }
        match c {
            Condition::Overwrite => Ok(Look::Skipped),
            Condition::MustNotExist | Condition::CheckedBefore => match self.is_free(to).await? {
                true => Ok(Look::Free),
                false => Err(Error::AlreadyExists),
            },
            Condition::Replace(want) | Condition::ReplaceChecked(want) => match self.head(to).await
            {
                Ok(i) if i.etag.as_ref() == Some(want) => Ok(Look::There(Box::new(i))),
                Ok(_) | Err(Error::NotFound) => Err(Error::ObjectChanged),
                Err(e) => Err(e),
            },
        }
    }

    /// Without the right to list the whole bucket, a free name is "access denied" on AWS. The listing of the name
    /// itself may still be allowed. If it isn't, nobody knows, and "couldn't check" is never "free", whatever the
    /// server is said to enforce.
    async fn is_free(&self, to: &Object) -> Result<bool, Error> {
        match self.head(to).await {
            Ok(_) => Ok(false),
            Err(Error::NotFound) => Ok(true),
            Err(e @ Error::AccessDenied(_)) => match self.is_listed(to).await {
                Ok(listed) => Ok(!listed),
                Err(_) => Err(e),
            },
            Err(e) => Err(e),
        }
    }

    /// The name still has what the look before the write found.
    async fn unchanged(&self, to: &Object, before: &Look) -> bool {
        match before {
            Look::Skipped => false,
            Look::Free => matches!(self.is_free(to).await, Ok(true)),
            Look::There(old) => {
                let now = self.head(to).await;
                now.is_ok_and(|now| now.etag.is_some() && now.etag == old.etag)
            }
        }
    }

    /// Our own SHA-256 in the header that makes the server store it, if that is on.
    fn stored_checksum(&self, sha256: &[u8; 32]) -> Option<String> {
        self.config().stored_checksums.then(|| base64(sha256))
    }

    /// One PUT with the whole body. The caller checked the condition.
    async fn put_whole(
        &self,
        to: &Object,
        body: (Bytes, [u8; 32]),
        opts: &PutOptions,
        before: &Look,
        sent: Arc<AtomicU64>,
    ) -> Result<Stored, Error> {
        let (body, sha256) = body;
        let size = body.len() as u64;
        let sum = self.stored_checksum(&sha256);
        let mut call = to
            .call(Method::PUT)
            .settings(before, opts)
            .condition(&opts.condition)
            .body(body, sha256)
            .repeat(Repeat::Never)
            .answer_within(self.config().commit_timeout);
        if let Some(s) = &sum {
            call = call.header("x-amz-checksum-sha256", s.as_str());
        }
        call.sent = sent;
        let a = self
            .run(&call, Want::Head)
            .await
            .map_err(|e| self.condition_error(e, WriteOp::Put, &opts.condition, to))?;
        if let (Some(theirs), Some(ours)) = (a.header("x-amz-checksum-sha256"), &sum)
            && theirs != ours
        {
            return Err(Error::NotConfirmed("another checksum"));
        }
        let etag = a
            .header("etag")
            .and_then(ETag::parse)
            .ok_or(Error::NotConfirmed("no version in the answer"))?;
        Ok(Stored {
            etag,
            size,
            guarantee: self.written(WriteOp::Put, &opts.condition, to),
            lost: before.lost(),
        })
    }

    /// A zero-byte object (folder markers, the probe).
    pub(crate) async fn put_empty(
        &self,
        to: &Object,
        opts: &PutOptions,
    ) -> Result<Stored, WriteError> {
        let before = self
            .check_condition(to, &opts.condition, WriteOp::Put)
            .await?;
        let empty = (Bytes::new(), crate::sign::empty_hash());
        Ok(self
            .put_whole(to, empty, opts, &before, Arc::default())
            .await?)
    }

    /// Uploads exactly `len` bytes from `src`. If the source ends early, or has more, nothing is written.
    ///
    /// `cancel` ends it within moments and removes parts already sent; dropping the future closes the connection
    /// but leaves such parts to [`Client::open_uploads`].
    pub async fn upload<R: AsyncRead + Unpin>(
        &self,
        to: &Object,
        src: &mut R,
        len: u64,
        opts: &PutOptions,
        cancel: &CancellationToken,
    ) -> Result<Stored, WriteError> {
        let part = plan(len, self.config().part_size, self.config().max_part_size)?;
        if len > part {
            return self.upload_parts(to, src, (len, part), opts, cancel).await;
        }
        let (body, before) = or_cancel(cancel, async {
            let body = read_part(src, len, 0, len).await?;
            expect_end(src, len).await?;
            // After reading, which can take long: right before it counts.
            let before = self
                .check_condition(to, &opts.condition, WriteOp::Put)
                .await?;
            Ok((body, before))
        })
        .await?;
        let sent = Arc::new(AtomicU64::new(0));
        let put = self.put_whole(to, body, opts, &before, Arc::clone(&sent));
        or_cancel(cancel, put).await.map_err(|error| {
            // Cancelled after the last byte left: the server may have all of it.
            let late = matches!(error, Error::Cancelled) && sent.load(Ordering::Relaxed) >= len;
            let e = WriteError::from(error);
            WriteError {
                maybe_written: e.maybe_written || late,
                ..e
            }
        })
    }

    async fn upload_parts<R: AsyncRead + Unpin>(
        &self,
        to: &Object,
        src: &mut R,
        (len, part): (u64, u64),
        opts: &PutOptions,
        cancel: &CancellationToken,
    ) -> Result<Stored, WriteError> {
        let op = WriteOp::Complete;
        let start = async {
            let before = self.check_condition(to, &opts.condition, op).await?;
            let create = to.call(Method::POST).settings(&before, opts);
            self.start_parts(create, to, self.config().stored_checksums)
                .await
        };
        let up = or_cancel(cancel, start).await.map_err(not_an_object)?;
        let send = async {
            let mut parts = Vec::new();
            let mut done = 0;
            while done < len {
                let n = part.min(len - done);
                let body = read_part(src, n, done, len).await?;
                let number = parts.len() as u32 + 1;
                parts.push(self.upload_part(&up, number, body).await?);
                done += n;
            }
            expect_end(src, len).await?;
            // The upload may have taken hours: look again right before it counts.
            let before = self.check_condition(to, &opts.condition, op).await?;
            Ok((parts, before))
        };
        let (parts, before) = match or_cancel(cancel, send).await {
            Ok(p) => p,
            Err(error) => return Err(self.give_up(&up, error, None).await),
        };
        self.commit_parts(&up, &parts, len, (&opts.condition, &before), cancel)
            .await
    }

    /// CreateMultipartUpload from a prepared call; the upload is on the books from here on.
    /// `checksums`: every part will come with its SHA-256.
    pub(crate) async fn start_parts(
        &self,
        create: Call<'_>,
        to: &Object,
        checksums: bool,
    ) -> Result<UploadRef, Error> {
        let mut call = create.query("uploads", "").repeat(Repeat::Never);
        if checksums {
            call = call.header("x-amz-checksum-algorithm", "SHA256");
        }
        let a = self
            .run(&call, Want::Xml("InitiateMultipartUploadResult"))
            .await?;
        let up = UploadRef::new(to.clone(), a.xml.text_of("UploadId"))?;
        lock(&self.inner.open_uploads).push(up.clone());
        Ok(up)
    }

    async fn upload_part(
        &self,
        up: &UploadRef,
        number: u32,
        (body, sha256): (Bytes, [u8; 32]),
    ) -> Result<Part, Error> {
        let sum = self.stored_checksum(&sha256);
        // Repeatable: the same bytes under the same number of our own upload.
        let mut call = up
            .object
            .call(Method::PUT)
            .query("partNumber", number.to_string())
            .query("uploadId", up.upload_id.as_str())
            .body(body, sha256);
        if let Some(s) = &sum {
            call = call.header("x-amz-checksum-sha256", s.as_str());
        }
        let a = self.run(&call, Want::Head).await?;
        let etag = a
            .header("etag")
            .and_then(ETag::parse)
            .ok_or(Error::Protocol("it doesn't name the part it stored"))?;
        Ok(Part {
            number,
            etag,
            sha256: sum,
        })
    }

    /// Completes, or explains and tidies up. Then asks the server what is under the name now.
    pub(crate) async fn commit_parts(
        &self,
        up: &UploadRef,
        parts: &[Part],
        size: u64,
        (cond, before): (&Condition, &Look),
        cancel: &CancellationToken,
    ) -> Result<Stored, WriteError> {
        let sent = Arc::new(AtomicU64::new(0));
        let complete = async {
            let sent = Arc::clone(&sent);
            Ok(self.complete(up, parts, size, cond, sent).await)
        };
        let etag = match or_cancel(cancel, complete).await {
            Ok(Ok(etag)) => etag,
            Ok(Err(i)) if i.answer_lost => {
                return Err(WriteError {
                    error: i.error,
                    maybe_written: true,
                    leftover: Some(Box::new(up.clone())),
                });
            }
            Ok(Err(i)) => {
                let unsure = i.error.outcome_unknown().then_some(before);
                return Err(self.give_up(up, i.error, unsure).await);
            }
            // Nothing of the request had left: a cancel like any before.
            Err(error) if sent.load(Ordering::Relaxed) == 0 => {
                return Err(self.give_up(up, error, None).await);
            }
            // The request to complete was on its way.
            Err(error) => {
                return Err(WriteError {
                    error,
                    maybe_written: true,
                    leftover: Some(Box::new(up.clone())),
                });
            }
        };
        self.forget(up);
        let stored = Stored {
            etag,
            size,
            guarantee: self.written(WriteOp::Complete, cond, &up.object),
            lost: before.lost(),
        };
        match self.head(&up.object).await {
            // Another version already: someone wrote after us. Ours was complete.
            Ok(i) if i.etag.as_ref() != Some(&stored.etag) || i.size == size => Ok(stored),
            Ok(_) => Err(Error::NotConfirmed("another size").into_written()),
            // The server said "done"; not being allowed to look, or a hiccup now, doesn't undo that.
            Err(_) => Ok(stored),
        }
    }

    async fn complete(
        &self,
        up: &UploadRef,
        parts: &[Part],
        size: u64,
        cond: &Condition,
        sent: Arc<AtomicU64>,
    ) -> Result<ETag, Incomplete> {
        let mut body = String::from(
            "<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">",
        );
        for p in parts {
            let sum = p
                .sha256
                .as_ref()
                .map(|s| format!("<ChecksumSHA256>{}</ChecksumSHA256>", xml_escape(s)))
                .unwrap_or_default();
            body.push_str(&format!(
                "<Part>{sum}<ETag>{}</ETag><PartNumber>{}</PartNumber></Part>",
                xml_escape(&p.etag.quoted()),
                p.number
            ));
        }
        body.push_str("</CompleteMultipartUpload>");
        let hash = Sha256::digest(body.as_bytes()).into();
        let mut call = up
            .object
            .call(Method::POST)
            .query("uploadId", up.upload_id.as_str())
            .header("content-type", "application/xml")
            .condition(cond)
            .body(Bytes::from(body), hash)
            .repeat(Repeat::Never)
            .answer_within(self.config().commit_timeout);
        call.sent = sent;
        if self.endpoint().is_aws() {
            call = call.header("x-amz-mp-object-size", size.to_string());
        }
        let r = self
            .run(&call, Want::Xml("CompleteMultipartUploadResult"))
            .await;
        match r {
            Ok(a) => ETag::parse(a.xml.text_of("ETag")).ok_or(Incomplete {
                error: Error::OutcomeUnknown(Box::new(Error::Protocol(
                    "it doesn't name the object it stored",
                ))),
                answer_lost: true,
            }),
            Err(e) => {
                // "I failed" is an answer; silence isn't.
                let answer_lost = match &e {
                    Error::OutcomeUnknown(cause) => !matches!(**cause, Error::ServerFailure(_)),
                    _ => false,
                };
                Err(Incomplete {
                    error: self.condition_error(e, WriteOp::Complete, cond, &up.object),
                    answer_lost,
                })
            }
        }
    }

    /// Aborts after an error. `unsure`: the server failed while completing, and this was under the name before. Then
    /// "not written" takes both: the upload is gone and the name has what it had. A server that says "aborted" of an
    /// upload it had completed must not make a replaced object look untouched.
    pub(crate) async fn give_up(
        &self,
        up: &UploadRef,
        error: Error,
        unsure: Option<&Look>,
    ) -> WriteError {
        let tidy = async {
            let gone = self.abort_upload(up).await.is_ok();
            let maybe = match unsure {
                Some(before) => !gone || !self.unchanged(&up.object, before).await,
                None => false,
            };
            (gone, maybe)
        };
        let r = tokio::time::timeout(ABORT_WITHIN, tidy).await;
        let (gone, maybe_written) = r.unwrap_or((false, unsure.is_some()));
        let leftover = (!gone).then(|| Box::new(up.clone()));
        let error = match error {
            Error::OutcomeUnknown(cause) if !maybe_written => *cause,
            e => e,
        };
        WriteError {
            error,
            maybe_written,
            leftover,
        }
    }

    fn forget(&self, up: &UploadRef) {
        lock(&self.inner.open_uploads).retain(|u| u != up);
    }

    /// Multipart uploads this client started and that weren't completed or aborted: running ones, and leftovers of
    /// dropped futures and failed aborts. Uploads of other programs are never listed or touched.
    pub fn open_uploads(&self) -> Vec<UploadRef> {
        lock(&self.inner.open_uploads).clone()
    }

    /// Whether the server still stores parts of this upload (it may have been completed or cleaned up).
    pub async fn upload_is_open(&self, up: &UploadRef) -> Result<bool, Error> {
        let call = up
            .object
            .call(Method::GET)
            .query("uploadId", up.upload_id.as_str())
            .query("max-parts", "1");
        match self.run(&call, Want::Xml("ListPartsResult")).await {
            Ok(_) => Ok(true),
            Err(Error::NoSuchUpload | Error::NotFound) => {
                self.forget(up);
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    /// Removes the parts of one of our unfinished uploads. A part that was still arriving can survive an abort, so
    /// this looks and aborts a second time, as AWS advises.
    pub async fn abort_upload(&self, up: &UploadRef) -> Result<AbortState, Error> {
        let mut state = AbortState::Gone;
        for _ in 0..2 {
            let call = up
                .object
                .call(Method::DELETE)
                .query("uploadId", up.upload_id.as_str());
            match self.run(&call, Want::Head).await {
                Ok(_) => state = AbortState::Aborted,
                Err(Error::NoSuchUpload | Error::NotFound) => {
                    self.forget(up);
                    return Ok(state);
                }
                Err(e) => return Err(e),
            }
            match self.upload_is_open(up).await {
                Ok(false) => return Ok(state),
                Ok(true) => {}
                // Aborted, but the key may not list parts: good enough.
                Err(Error::AccessDenied(_) | Error::Unsupported(_)) => {
                    self.forget(up);
                    return Ok(state);
                }
                Err(e) => return Err(e),
            }
        }
        Err(Error::NotConfirmed("the upload's parts are still there"))
    }

    /// Finds out whether the server enforces "must not exist", by writing a zero-byte object with a random name into
    /// `folder` twice and deleting it. Only when the user asks for a connection test: it writes to their bucket. The
    /// result is remembered by this client (copies stay unproven: servers differ there).
    pub async fn probe_conditional_writes(
        &self,
        bucket: &BucketName,
        folder: &Prefix,
    ) -> Result<ConditionalWrites, WriteError> {
        use std::hash::{BuildHasher, Hasher, RandomState};
        let rand = || RandomState::new().build_hasher().finish();
        let name = format!(
            ".myxterm-probe-{:x}-{:016x}{:016x}",
            time::now(),
            rand(),
            rand()
        );
        let probe = Object::new(bucket.clone(), folder.file(&name)?);
        let put = || async {
            let empty = (Bytes::new(), crate::sign::empty_hash());
            let opts = PutOptions::default();
            self.put_whole(&probe, empty, &opts, &Look::Free, Arc::default())
                .await
        };
        match put().await {
            Ok(_) => {}
            Err(Error::ConditionalWritesUnsupported) => return Ok(ConditionalWrites::Refused),
            Err(e) => return Err(e.into()),
        }
        let second = put().await;
        // Whatever the second write did, the probe goes; its name is ours alone.
        self.delete(&probe, None).await?;
        match second {
            Ok(_) => {
                self.ignores_conditions();
                Ok(ConditionalWrites::Ignored)
            }
            Err(Error::AlreadyExists) => Ok(ConditionalWrites::Enforced),
            Err(Error::ConditionalWritesUnsupported) => Ok(ConditionalWrites::Refused),
            Err(e) => Err(e.into()),
        }
    }
}

impl Error {
    /// For a failure noticed after the write.
    pub(crate) fn into_written(self) -> WriteError {
        WriteError {
            error: self,
            maybe_written: true,
            leftover: None,
        }
    }
}

/// Starting a multipart upload never makes an object, whatever became of the request.
pub(crate) fn not_an_object(e: Error) -> WriteError {
    WriteError {
        error: match e {
            Error::OutcomeUnknown(cause) => *cause,
            e => e,
        },
        maybe_written: false,
        leftover: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn part_sizes() {
        let (p, max) = (8 * MIB, 64 * MIB);
        assert_eq!(plan(0, p, max).unwrap(), p);
        assert_eq!(plan(p * MAX_PARTS, p, max).unwrap(), p);
        assert_eq!(plan(p * MAX_PARTS + 1, p, max).unwrap(), 9 * MIB);
        assert_eq!(plan(max * MAX_PARTS, p, max).unwrap(), max);
        assert!(plan(max * MAX_PARTS + 1, p, max).is_err());
        assert!(plan(u64::MAX, p, max).is_err());
    }

    proptest! {
        #[test]
        fn a_plan_always_fits(len in 0u64..(1 << 45), part in 1u64..(64 * MIB)) {
            if let Ok(size) = plan(len, part, 64 * MIB) {
                prop_assert!(size >= part);
                prop_assert!(len.div_ceil(size) <= MAX_PARTS);
                prop_assert!(size == part || size <= 64 * MIB);
            }
        }
    }

    #[test]
    fn upload_ids_are_checked() {
        let o = Object::new(
            BucketName::new("bucket").unwrap(),
            crate::Key::new("k").unwrap(),
        );
        assert!(UploadRef::new(o.clone(), "").is_err());
        assert!(UploadRef::new(o.clone(), "a\r\nb").is_err());
        assert!(UploadRef::new(o, "VXBsb2FkIElE+/=._-").is_ok());
    }
}
