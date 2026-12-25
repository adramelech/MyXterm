//! Single objects: attributes, download, delete, "new folder".

use crate::client::{Answer, Call, Client, Repeat, Want, content_md5, header};
use crate::conn::Response;
use crate::encode::{base64, xml_escape};
use crate::endpoint::BucketName;
use crate::error::{Condition, Error, ServerText};
use crate::key::{ETag, Key, Prefix};
use crate::time;
use crate::upload::{PutOptions, Stored, WriteError};
use bytes::Bytes;
use hyper::header::HeaderName;
use hyper::{HeaderMap, Method};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::Ordering;
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// S3's limit for one DeleteObjects request.
const DELETE_BATCH: usize = 1000;

/// A bucket and a key in it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Object {
    pub bucket: BucketName,
    pub key: Key,
}

impl Object {
    pub fn new(bucket: BucketName, key: Key) -> Object {
        Object { bucket, key }
    }

    pub(crate) fn call(&self, method: Method) -> Call<'_> {
        Call::new(method, Some(&self.bucket), Some(self.key.as_str()))
    }
}

impl fmt::Display for Object {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.bucket, self.key)
    }
}

/// What a server encrypts an object with, besides a key the client brings itself.
pub(crate) const ENCRYPTION: [&str; 3] = [
    "x-amz-server-side-encryption",
    "x-amz-server-side-encryption-aws-kms-key-id",
    "x-amz-server-side-encryption-bucket-key-enabled",
];

/// An object's settings besides its own metadata: a new version and a copy by parts have to be told them again.
const SETTINGS: [&str; 8] = [
    "content-type",
    "cache-control",
    "content-disposition",
    "content-encoding",
    "content-language",
    "expires",
    "x-amz-storage-class",
    "x-amz-website-redirect-location",
];

#[derive(Clone, Debug)]
pub struct ObjectInfo {
    /// Of the whole object.
    pub size: u64,
    pub etag: Option<ETag>,
    /// When it was written, seconds since the epoch.
    pub modified: Option<i64>,
    pub content_type: Option<String>,
    /// `None` is the standard class.
    pub storage_class: Option<String>,
    pub(crate) headers: HeaderMap,
}

impl ObjectInfo {
    fn new(size: u64, headers: HeaderMap) -> ObjectInfo {
        let text = |n: &str| header(&headers, n).map(str::to_string);
        ObjectInfo {
            size,
            etag: header(&headers, "etag").and_then(ETag::parse),
            modified: header(&headers, "last-modified").and_then(time::parse_http_date),
            content_type: text("content-type"),
            storage_class: text("x-amz-storage-class"),
            headers,
        }
    }

    /// Everything of the old object that a request for the new one can say.
    pub(crate) fn settings(&self) -> Vec<(HeaderName, String)> {
        let ours = |n: &str| {
            SETTINGS.contains(&n) || ENCRYPTION.contains(&n) || n.starts_with("x-amz-meta-")
        };
        let names = self.headers.keys().filter(|n| ours(n.as_str()));
        names
            .filter_map(|n| Some((n.clone(), self.joined(n)?)))
            .collect()
    }

    /// Several lines of one name are one value. `None`: it isn't plain text.
    fn joined(&self, name: &HeaderName) -> Option<String> {
        let all: Result<Vec<_>, _> = self
            .headers
            .get_all(name)
            .iter()
            .map(|v| v.to_str())
            .collect();
        Some(all.ok()?.join(", "))
    }

    /// What [`ObjectInfo::settings`] leaves out.
    pub(crate) fn not_in_settings(&self) -> Vec<&'static str> {
        let meta = |n: &HeaderName| n.as_str().starts_with("x-amz-meta-");
        // S3 leaves out metadata it can't put into a header, and says how many.
        let unreadable = self.headers.contains_key("x-amz-missing-meta")
            || self
                .headers
                .keys()
                .any(|n| meta(n) && self.joined(n).is_none());
        let tags = self
            .headers
            .get("x-amz-tagging-count")
            .is_some_and(|n| n.as_bytes() != b"0");
        let mut out = Vec::new();
        if tags {
            out.push("tags");
        }
        if unreadable {
            out.push("metadata that isn't plain text");
        }
        if self.has_customer_key() {
            out.push("encryption settings");
        }
        out
    }

    /// Encrypted in a way only its owner can ask for again (SSE-C).
    pub(crate) fn has_customer_key(&self) -> bool {
        self.headers
            .keys()
            .any(|n| n.as_str().starts_with(ENCRYPTION[0]) && !ENCRYPTION.contains(&n.as_str()))
    }

    /// Whether `copy` is encrypted as this one. One that says nothing about it asks for nothing.
    pub(crate) fn same_encryption(&self, copy: &ObjectInfo) -> bool {
        ENCRYPTION.iter().all(|n| {
            let ours = header(&self.headers, n).filter(|v| *v != "false");
            ours.is_none() || ours == header(&copy.headers, n)
        })
    }
}

/// Bytes `start` to `end` (inclusive), or to the end of the object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct GetOptions {
    pub range: Option<ByteRange>,
    /// Only this version of the object: for a download that goes on where an earlier one stopped, and for one that
    /// must match what the user saw.
    pub if_match: Option<ETag>,
}

/// How a finished download was checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Integrity {
    /// The SHA-256 stored with the object matches.
    Sha256,
    /// The announced number of bytes arrived; the object has no whole-object SHA-256, or a range was read.
    Length,
}

/// A running download. Dropping it closes its connection.
pub struct Download {
    client: Client,
    resp: Option<Response>,
    info: ObjectInfo,
    len: u64,
    got: u64,
    hash: Option<(Sha256, String)>,
    integrity: Integrity,
}

impl fmt::Debug for Download {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Download({} of {} bytes)", self.got, self.len)
    }
}

/// `bytes 5-9/100`: start, end, size of the object.
fn parse_content_range(s: &str) -> Option<(u64, u64, u64)> {
    let (range, total) = s.strip_prefix("bytes ")?.split_once('/')?;
    let (a, b) = range.split_once('-')?;
    let (a, b, t) = (a.parse().ok()?, b.parse().ok()?, total.parse().ok()?);
    (a <= b && b < t).then_some((a, b, t))
}

fn content_length(a: &Answer) -> Result<u64, Error> {
    a.header("content-length")
        .and_then(|v| v.parse().ok())
        .ok_or(Error::Protocol("it doesn't say how long the object is"))
}

/// The stored SHA-256 over the whole content, in base64. One with a suffix ("…-3") is over part checksums.
fn whole_sha256(a: &Answer) -> Option<String> {
    a.header("x-amz-checksum-sha256")
        .filter(|s| {
            a.header("x-amz-checksum-type") != Some("COMPOSITE")
                && s.len() == 44
                && !s.contains('-')
        })
        .map(str::to_string)
}

fn unbase64_sha256(s: &str) -> Option<[u8; 32]> {
    let mut out = Vec::with_capacity(33);
    for four in s.trim_end_matches('=').as_bytes().chunks(4) {
        let mut n = 0u32;
        for i in 0..4 {
            let v = match four.get(i) {
                None => 0,
                Some(c @ b'A'..=b'Z') => c - b'A',
                Some(c @ b'a'..=b'z') => c - b'a' + 26,
                Some(c @ b'0'..=b'9') => c - b'0' + 52,
                Some(b'+') => 62,
                Some(b'/') => 63,
                Some(_) => return None,
            };
            n = n << 6 | u32::from(v);
        }
        out.extend_from_slice(&n.to_be_bytes()[1..four.len()]);
    }
    out.try_into().ok()
}

impl Download {
    /// The object the bytes belong to. For a range, `size` is still that of the whole object.
    pub fn info(&self) -> &ObjectInfo {
        &self.info
    }

    /// The number of bytes this download has.
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The next bytes, or `None` once **all** of them arrived and their checksum matched. Anything short of that is
    /// an error, so a caller that commits only after `None` never commits a cut file.
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, Error> {
        let Some(resp) = &mut self.resp else {
            return Ok(None);
        };
        let next = resp.chunk().await;
        let short = Error::Truncated {
            expected: self.len,
            got: self.got,
        };
        match next {
            Ok(Some(b)) => {
                self.got += b.len() as u64;
                if self.got > self.len {
                    self.resp = None;
                    return Err(Error::Protocol("it is longer than announced"));
                }
                if let Some((h, _)) = &mut self.hash {
                    h.update(&b);
                }
                Ok(Some(b))
            }
            Ok(None) if self.got == self.len => {
                if let Some((h, want)) = self.hash.take()
                    && base64(&h.finalize()) != want
                {
                    self.resp = None;
                    return Err(Error::DownloadChecksumMismatch);
                }
                if let Some(r) = self.resp.take() {
                    self.client.give_back(r).await;
                }
                Ok(None)
            }
            Ok(None) | Err(Error::Io(_)) => {
                self.resp = None;
                Err(short)
            }
            Err(e) => {
                self.resp = None;
                Err(e)
            }
        }
    }

    /// Writes everything to `out` and flushes it.
    pub async fn read_to<W: AsyncWrite + Unpin>(mut self, out: &mut W) -> Result<Integrity, Error> {
        let sink = |e: std::io::Error| Error::Sink(e.to_string());
        while let Some(b) = self.chunk().await? {
            out.write_all(&b).await.map_err(sink)?;
        }
        out.flush().await.map_err(sink)?;
        Ok(self.integrity)
    }

    /// Valid after [`Download::chunk`] returned `None`.
    pub fn integrity(&self) -> Integrity {
        self.integrity
    }
}

/// What happened to one key of a batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeleteOutcome {
    /// Gone, or never there (S3 doesn't tell).
    Deleted,
    Refused(ServerText),
    /// The request was sent, but the answer was lost or doesn't mention the key.
    Unknown,
    /// Not sent, or the whole request was refused.
    NotTried,
}

#[derive(Debug)]
pub struct BatchDelete {
    /// One per key, in the order given.
    pub results: Vec<(Key, DeleteOutcome)>,
    /// Why the batch stopped early.
    pub error: Option<Error>,
}

impl Client {
    pub(crate) async fn give_back(&self, r: Response) {
        self.connector().give_back(r).await;
    }

    /// The object's attributes. [`Error::NotFound`] can also mean the bucket (HEAD has no words), and without the
    /// right to list, AWS answers "access denied" for an object that doesn't exist.
    pub async fn head(&self, object: &Object) -> Result<ObjectInfo, Error> {
        let a = self.run(&object.call(Method::HEAD), Want::Head).await?;
        let size = content_length(&a)?;
        Ok(ObjectInfo::new(size, a.headers))
    }

    /// The SHA-256 the server keeps for the object's content, if it has one. One over part checksums is none: it says
    /// nothing about the bytes of a file.
    pub async fn stored_sha256(&self, object: &Object) -> Result<Option<[u8; 32]>, Error> {
        let call = object
            .call(Method::HEAD)
            .header("x-amz-checksum-mode", "ENABLED");
        let a = self.run(&call, Want::Head).await?;
        Ok(whole_sha256(&a).and_then(|s| unbase64_sha256(&s)))
    }

    /// Starts a download. The answer's version and range are checked against what was asked, for servers that ignore
    /// the conditions.
    pub async fn get(&self, object: &Object, opts: &GetOptions) -> Result<Download, Error> {
        let mut call = object.call(Method::GET);
        if let Some(r) = opts.range {
            if r.end.is_some_and(|e| e < r.start) {
                return Err(Error::Config("the range ends before it starts"));
            }
            let end = r.end.map(|e| e.to_string()).unwrap_or_default();
            call = call.header("range", format!("bytes={}-{end}", r.start));
        }
        if let Some(e) = &opts.if_match {
            call = call.header("if-match", e.quoted());
        }
        if self.config().stored_checksums {
            call = call.header("x-amz-checksum-mode", "ENABLED");
        }
        let mut a = self.run(&call, Want::Stream).await.map_err(|e| match e {
            Error::PreconditionFailed => Error::ObjectChanged,
            e => e,
        })?;
        let len = content_length(&a)?;
        let size = match opts.range {
            None if a.status == 200 => len,
            Some(r) if a.status == 206 => {
                let (start, end, total) =
                    a.header("content-range")
                        .and_then(parse_content_range)
                        .ok_or(Error::Protocol("it doesn't say which bytes it sends"))?;
                let want_end = r.end.map_or(total - 1, |e| e.min(total - 1));
                if start != r.start || end != want_end || end - start + 1 != len {
                    return Err(Error::Protocol("it sends other bytes than were asked for"));
                }
                total
            }
            Some(_) => return Err(Error::Protocol("it ignores the range that was asked for")),
            None => return Err(Error::Protocol("it sends a part of the object only")),
        };
        let hash = whole_sha256(&a)
            .filter(|_| opts.range.is_none())
            .map(|s| (Sha256::new(), s));
        let stream = a.stream.take();
        let info = ObjectInfo::new(size, a.headers);
        if let Some(want) = &opts.if_match
            && info.etag.as_ref() != Some(want)
        {
            return Err(Error::ObjectChanged);
        }
        Ok(Download {
            client: self.clone(),
            resp: stream,
            info,
            len,
            got: 0,
            integrity: if hash.is_some() {
                Integrity::Sha256
            } else {
                Integrity::Length
            },
            hash,
        })
    }

    /// Deletes one object. S3 also says yes when there was none. With `only`, nothing but that version is deleted: it
    /// is looked up right before, and the server is asked to enforce it, unless it says that it can't.
    pub async fn delete(&self, object: &Object, only: Option<&ETag>) -> Result<(), Error> {
        let Some(version) = only else {
            return match self.delete_if(object, None).await {
                // A server that does report it: the object is gone, as asked.
                Err(Error::NotFound) => Ok(()),
                r => r,
            };
        };
        let plain = &self.inner.plain_delete;
        if !plain.load(Ordering::Relaxed) {
            self.still(object, version).await?;
            match self.delete_if(object, Some(version)).await {
                Err(Error::Unsupported(_)) => {}
                Err(Error::Server(t)) if t.status == 400 => {}
                r => return r,
            }
        }
        self.still(object, version).await?;
        self.delete_if(object, None).await?;
        plain.store(true, Ordering::Relaxed);
        Ok(())
    }

    async fn still(&self, object: &Object, version: &ETag) -> Result<(), Error> {
        match self.head(object).await {
            Ok(i) if i.etag.as_ref() == Some(version) => Ok(()),
            Ok(_) | Err(Error::NotFound) => Err(Error::ObjectChanged),
            Err(e) => Err(e),
        }
    }

    async fn delete_if(&self, object: &Object, version: Option<&ETag>) -> Result<(), Error> {
        let mut call = object.call(Method::DELETE).repeat(Repeat::IfRefused);
        if let Some(v) = version {
            call = call.header("if-match", v.quoted());
        }
        match self.run(&call, Want::Head).await {
            Ok(_) => Ok(()),
            Err(Error::PreconditionFailed | Error::NotFound) if version.is_some() => {
                Err(Error::ObjectChanged)
            }
            Err(e) => Err(e),
        }
    }

    /// Deletes many objects of one bucket, 1,000 per request, and says for each key what happened. Stops at the first
    /// request that fails as a whole. Exactly the given keys: nothing here deletes "everything under" a prefix.
    pub async fn delete_many(&self, bucket: &BucketName, keys: &[Key]) -> BatchDelete {
        let mut out = BatchDelete {
            results: Vec::with_capacity(keys.len()),
            error: None,
        };
        for batch in keys.chunks(DELETE_BATCH) {
            let answer = match &out.error {
                Some(_) => None,
                None => match self.delete_batch(bucket, batch).await {
                    Ok(a) => Some(a),
                    Err(e) => {
                        let o = if e.outcome_unknown() {
                            DeleteOutcome::Unknown
                        } else {
                            DeleteOutcome::NotTried
                        };
                        out.error = Some(e);
                        out.results
                            .extend(batch.iter().map(|k| (k.clone(), o.clone())));
                        continue;
                    }
                },
            };
            out.results.extend(batch.iter().map(|k| {
                let o = match &answer {
                    None => DeleteOutcome::NotTried,
                    Some(a) => a.get(k.as_str()).cloned().unwrap_or(DeleteOutcome::Unknown),
                };
                (k.clone(), o)
            }));
        }
        out
    }

    async fn delete_batch(
        &self,
        bucket: &BucketName,
        keys: &[Key],
    ) -> Result<HashMap<String, DeleteOutcome>, Error> {
        let mut body = String::from("<Delete xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">");
        for k in keys {
            body.push_str("<Object><Key>");
            body.push_str(&xml_escape(k.as_str()));
            body.push_str("</Key></Object>");
        }
        body.push_str("</Delete>");
        let hash = Sha256::digest(body.as_bytes()).into();
        let call = Call::new(Method::POST, Some(bucket), None)
            .query("delete", "")
            .header("content-md5", content_md5(body.as_bytes()))
            .header("content-type", "application/xml")
            .body(Bytes::from(body), hash)
            .repeat(Repeat::IfRefused);
        let a = self.run(&call, Want::Xml("DeleteResult")).await?;
        let mut out = HashMap::new();
        for d in a.xml.all("Deleted") {
            out.insert(d.text_of("Key").to_string(), DeleteOutcome::Deleted);
        }
        // After the successes: if a server lists a key twice, the refusal counts.
        for e in a.xml.all("Error") {
            let t = self.server_text(200, e.text_of("Code"), e.text_of("Message"), &a.headers);
            out.insert(e.text_of("Key").to_string(), DeleteOutcome::Refused(t));
        }
        Ok(out)
    }

    /// "New folder": a zero-byte object whose key ends in `/`, as the AWS console makes them.
    /// [`Error::AlreadyExists`] also when objects are under the name without such a marker.
    pub async fn new_folder(
        &self,
        bucket: &BucketName,
        folder: &Prefix,
    ) -> Result<Stored, WriteError> {
        let key = folder
            .marker()
            .ok_or(Error::Config("a folder needs a name"))?;
        let c = self.folder_content(bucket, folder).await?;
        if c.marker || c.more {
            return Err(Error::AlreadyExists.into());
        }
        let to = Object::new(bucket.clone(), key);
        let mut opts = PutOptions {
            condition: Condition::MustNotExist,
            content_type: Some("application/x-directory".into()),
        };
        match self.put_empty(&to, &opts).await {
            // Two empty markers are one: a look before is enough.
            Err(e) if matches!(e.error, Error::ConditionalWritesUnsupported) => {
                opts.condition = Condition::CheckedBefore;
                self.put_empty(&to, &opts).await
            }
            r => r,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_are_decoded() {
        for sum in [[0u8; 32], [0xff; 32], Sha256::digest(b"x").into()] {
            assert_eq!(unbase64_sha256(&base64(&sum)), Some(sum));
        }
        assert_eq!(unbase64_sha256("AAAA"), None);
        assert_eq!(unbase64_sha256(&"*".repeat(44)), None);
    }

    #[test]
    fn settings_are_whole_or_named_as_lost() {
        let mut h = HeaderMap::new();
        for v in ["a", "b"] {
            h.append("x-amz-meta-x", v.parse().unwrap());
        }
        let joined = [(HeaderName::from_static("x-amz-meta-x"), "a, b".to_string())];
        assert_eq!(ObjectInfo::new(1, h.clone()).settings(), joined);
        assert!(ObjectInfo::new(1, h.clone()).not_in_settings().is_empty());
        h.append(
            "x-amz-meta-y",
            hyper::header::HeaderValue::from_bytes(b"\xff").unwrap(),
        );
        h.append("x-amz-tagging-count", "1".parse().unwrap());
        let i = ObjectInfo::new(1, h);
        assert_eq!(i.settings(), joined);
        assert_eq!(i.not_in_settings().len(), 2);
    }

    #[test]
    fn content_ranges() {
        assert_eq!(parse_content_range("bytes 5-9/100"), Some((5, 9, 100)));
        for bad in [
            "",
            "bytes */100",
            "bytes 9-5/100",
            "bytes 0-100/100",
            "bytes 0-9/*",
            "0-9/100",
        ] {
            assert_eq!(parse_content_range(bad), None, "{bad}");
        }
    }
}
