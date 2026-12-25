//! Copy on the server, and rename. S3 has no rename: it is a copy, a check, and a delete, in that order, and the
//! source goes only when the copy is confirmed.

use crate::client::{Call, Client, Repeat, Want, WriteOp};
use crate::error::{Condition, Error, Guarantee};
use crate::key::ETag;
use crate::object::{ENCRYPTION, Object, ObjectInfo};
use crate::upload::{Part, UploadRef, WriteError, not_an_object, or_cancel};
use crate::{MAX_PART_SIZE, MAX_PARTS, encode};
use hyper::Method;
use tokio_util::sync::CancellationToken;

/// Attributes neither kind of copy keeps.
const NEVER_COPIED: [&str; 1] = ["x-amz-website-redirect-location"];

/// Any of these: the object is under a retention rule, and a copy isn't.
const LOCKS: [&str; 2] = ["x-amz-object-lock-mode", "x-amz-object-lock-legal-hold"];

#[derive(Clone, Debug, Default)]
pub struct CopyOptions {
    /// For the target.
    pub condition: Condition,
    /// Only this version of the source (what the user saw).
    pub source: Option<ETag>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copied {
    pub etag: ETag,
    pub size: u64,
    pub guarantee: Guarantee,
    /// Source and copy have the same entity tag, which on most servers means the same content. `false` isn't a
    /// failure (multipart copies and encrypted objects differ); then sizes were compared, and the server's word taken.
    pub same_etag: bool,
}

/// Where a failed rename left things.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenameState {
    /// The source is there, the target wasn't written.
    NotCopied,
    /// The source is there; the target may have been written.
    MaybeCopied,
    /// Both are there: the copy is complete, the source wasn't deleted.
    BothExist,
    /// The copy is complete; whether the source is gone is unknown.
    SourceUnknown,
}

#[derive(Debug)]
pub struct RenameError {
    pub error: Error,
    pub state: RenameState,
    /// Parts of an unfinished copy that are still stored.
    pub leftover: Option<Box<UploadRef>>,
}

impl std::fmt::Display for RenameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for RenameError {}

impl Client {
    /// Copies on the server, up to `copy_single_max` in one request, larger objects in parts. Then asks for the copy's
    /// size and version; anything unexpected is [`Error::NotConfirmed`].
    ///
    /// A copy keeps the metadata, the storage class and the encryption settings. Refused with
    /// [`Error::CopyWouldLose`] where something would be lost without a word: tags in a copy by parts, a website
    /// redirect, encryption with a key only the client has. Access lists (disabled on AWS by
    /// default) and object locks are not part of an object's copy in S3.
    pub async fn copy(
        &self,
        from: &Object,
        to: &Object,
        opts: &CopyOptions,
        cancel: &CancellationToken,
    ) -> Result<Copied, WriteError> {
        let (_, copied) = self.copy_known(from, to, opts, cancel).await?;
        Ok(copied)
    }

    async fn copy_known(
        &self,
        from: &Object,
        to: &Object,
        opts: &CopyOptions,
        cancel: &CancellationToken,
    ) -> Result<(ETag, Copied), WriteError> {
        if from == to {
            return Err(Error::SameObject.into());
        }
        let info = or_cancel(cancel, self.head(from)).await?;
        let source = info.etag.clone().ok_or(Error::Protocol(
            "it doesn't say which version the object is",
        ))?;
        if opts.source.as_ref().is_some_and(|w| *w != source) {
            return Err(Error::ObjectChanged.into());
        }
        if NEVER_COPIED.iter().any(|h| info.headers.contains_key(*h)) {
            return Err(Error::CopyWouldLose("website redirect").into());
        }
        if info.has_customer_key() {
            return Err(Error::CopyWouldLose("encryption settings").into());
        }
        let single = info.size <= self.config().copy_single_max;
        let (etag, guarantee) = if single {
            self.copy_whole(from, to, (&info, &source), &opts.condition, cancel)
                .await?
        } else {
            self.copy_parts(from, to, (&info, &source), &opts.condition, cancel)
                .await?
        };
        // The proof for a rename: what is under the new name now is this copy, complete.
        let now = self.head(to).await.map_err(Error::into_written)?;
        if now.etag.as_ref() != Some(&etag) {
            return Err(Error::NotConfirmed("another version").into_written());
        }
        if now.size != info.size {
            return Err(Error::NotConfirmed("another size").into_written());
        }
        if !info.same_encryption(&now) {
            return Err(Error::NotConfirmed("other encryption settings").into_written());
        }
        let copied = Copied {
            same_etag: etag == source,
            etag,
            size: info.size,
            guarantee,
        };
        Ok((source, copied))
    }

    fn copy_source<'a>(call: Call<'a>, from: &Object, version: &ETag) -> Call<'a> {
        let path = format!(
            "/{}/{}",
            from.bucket,
            encode::uri_encode(from.key.as_str(), true)
        );
        call.header("x-amz-copy-source", path)
            .header("x-amz-copy-source-if-match", version.quoted())
    }

    async fn copy_whole(
        &self,
        from: &Object,
        to: &Object,
        (info, version): (&ObjectInfo, &ETag),
        cond: &Condition,
        cancel: &CancellationToken,
    ) -> Result<(ETag, Guarantee), WriteError> {
        or_cancel(cancel, self.check_condition(to, cond, WriteOp::Copy)).await?;
        let mut call = Self::copy_source(to.call(Method::PUT), from, version)
            .condition(cond)
            .repeat(Repeat::Never)
            .answer_within(self.config().commit_timeout);
        // The server keeps the metadata by itself. Without these two the copy gets the bucket's defaults.
        let again = |n: &str| n == "x-amz-storage-class" || ENCRYPTION.contains(&n);
        let mut own = info.settings();
        own.retain(|(n, _)| again(n.as_str()));
        call.headers.extend(own);
        match or_cancel(cancel, self.run(&call, Want::Xml("CopyObjectResult"))).await {
            Ok(a) => {
                let etag = ETag::parse(a.xml.text_of("ETag")).ok_or_else(|| {
                    Error::NotConfirmed("no version in the answer").into_written()
                })?;
                Ok((etag, self.written(WriteOp::Copy, cond, to)))
            }
            // The server may go on copying after we hung up.
            Err(Error::Cancelled) => Err(Error::Cancelled.into_written()),
            // Two conditions went out: ask which one failed.
            Err(Error::PreconditionFailed) => Err(match self.head(from).await {
                Ok(i) if i.etag.as_ref() == Some(version) => {
                    self.condition_error(Error::PreconditionFailed, WriteOp::Copy, cond, to)
                }
                _ => Error::ObjectChanged,
            }
            .into()),
            Err(Error::Unsupported(t)) => Err(self
                .condition_error(Error::Unsupported(t), WriteOp::Copy, cond, to)
                .into()),
            Err(e) => Err(e.into()),
        }
    }

    async fn copy_parts(
        &self,
        from: &Object,
        to: &Object,
        (info, version): (&ObjectInfo, &ETag),
        cond: &Condition,
        cancel: &CancellationToken,
    ) -> Result<(ETag, Guarantee), WriteError> {
        match info.not_in_settings()[..] {
            [] => {}
            ["tags", ..] => {
                return Err(Error::CopyWouldLose(
                    "tags (it is too large for a copy in one request)",
                )
                .into());
            }
            [what, ..] => return Err(Error::CopyWouldLose(what).into()),
        }
        let part = self
            .config()
            .copy_part_size
            .max(info.size.div_ceil(MAX_PARTS));
        if part > MAX_PART_SIZE {
            return Err(Error::TooLarge("10,000 parts of 5 GiB").into());
        }
        let mut create = to.call(Method::POST);
        create.headers.extend(info.settings());
        let start = async {
            self.check_condition(to, cond, WriteOp::Complete).await?;
            self.start_parts(create, to, false).await
        };
        let up = or_cancel(cancel, start).await.map_err(not_an_object)?;
        let send = async {
            let mut parts = Vec::new();
            let mut at = 0;
            while at < info.size {
                let end = (at + part).min(info.size) - 1;
                let number = parts.len() as u32 + 1;
                let call = Self::copy_source(to.call(Method::PUT), from, version)
                    .query("partNumber", number.to_string())
                    .query("uploadId", up.upload_id())
                    .header("x-amz-copy-source-range", format!("bytes={at}-{end}"))
                    .answer_within(self.config().commit_timeout);
                let a =
                    self.run(&call, Want::Xml("CopyPartResult"))
                        .await
                        .map_err(|e| match e {
                            Error::PreconditionFailed | Error::NotFound => Error::ObjectChanged,
                            e => e,
                        })?;
                let etag = ETag::parse(a.xml.text_of("ETag"))
                    .ok_or(Error::Protocol("it doesn't name the part it stored"))?;
                parts.push(Part {
                    number,
                    etag,
                    sha256: None,
                });
                at = end + 1;
            }
            let before = self.check_condition(to, cond, WriteOp::Complete).await?;
            Ok((parts, before))
        };
        match or_cancel(cancel, send).await {
            Ok((parts, before)) => {
                let s = self
                    .commit_parts(&up, &parts, info.size, (cond, &before), cancel)
                    .await?;
                Ok((s.etag, s.guarantee))
            }
            Err(error) => Err(self.give_up(&up, error, None).await),
        }
    }

    /// Renames (moves) an object, also into another bucket of the endpoint. The source is deleted only if the copy
    /// was confirmed **and** the source is still the version that was copied. [`RenameError::state`] says what is
    /// where after a failure. Objects under a retention lock are refused: the lock would stay with the old name.
    ///
    /// On a bucket with versioning the old name keeps its old versions, as after any delete.
    pub async fn rename(
        &self,
        from: &Object,
        to: &Object,
        opts: &CopyOptions,
        cancel: &CancellationToken,
    ) -> Result<Copied, RenameError> {
        let not_copied = |error| RenameError {
            error,
            state: RenameState::NotCopied,
            leftover: None,
        };
        let info = or_cancel(cancel, self.head(from))
            .await
            .map_err(not_copied)?;
        if LOCKS.iter().any(|h| info.headers.contains_key(*h)) {
            return Err(not_copied(Error::CopyWouldLose("retention lock")));
        }
        let (source, copied) =
            self.copy_known(from, to, opts, cancel)
                .await
                .map_err(|e| RenameError {
                    state: if e.maybe_written {
                        RenameState::MaybeCopied
                    } else {
                        RenameState::NotCopied
                    },
                    error: e.error,
                    leftover: e.leftover,
                })?;
        let both = |error| RenameError {
            error,
            state: RenameState::BothExist,
            leftover: None,
        };
        if cancel.is_cancelled() {
            return Err(both(Error::Cancelled));
        }
        // Not cancellable from here: it is one short request, and half a rename helps nobody.
        match self.delete(from, Some(&source)).await {
            Ok(()) => Ok(copied),
            Err(error) if error.outcome_unknown() => Err(RenameError {
                error,
                state: RenameState::SourceUnknown,
                leftover: None,
            }),
            Err(error) => Err(both(error)),
        }
    }
}
