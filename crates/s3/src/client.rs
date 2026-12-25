//! One request: built, signed, sent, repeated where that is safe, its refusal read. Every operation goes through
//! [`Client::run`], the only caller of [`Connector`] and of the signer.

use crate::conn::{Connector, Payload, Response, Waits, lock};
use crate::encode::{base64, hex, uri_encode};
use crate::endpoint::{Addressing, BucketName, Endpoint, Region, Security};
use crate::error::{Condition, Error, Guarantee, ServerText};
use crate::object::Object;
use crate::upload::UploadRef;
use crate::{Config, Credentials, MAX_PART_SIZE, MIN_PART_SIZE, sign, time, xml};
use bytes::Bytes;
use hyper::header::{AUTHORIZATION, HeaderName, HeaderValue};
use hyper::{HeaderMap, Method};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A listing page: 1,000 keys of up to 1,024 bytes, three characters each when encoded, plus their attributes.
pub(crate) const MAX_XML_BYTES: usize = 8 * 1024 * 1024;
/// An error document, or the body of an answer that has nothing to say.
const MAX_ERROR_BYTES: usize = 64 * 1024;
const MAX_MESSAGE_CHARS: usize = 300;
const MAX_BACKOFF: Duration = Duration::from_secs(5);
const MAX_KNOWN_REGIONS: usize = 256;

/// May the same request be sent again?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Repeat {
    /// Reads, and writes that replace exactly what they wrote (a part of our own multipart upload).
    Always,
    /// Only if the server certainly didn't act on it (it couldn't be reached, or it said "slow down"). Deletes: when
    /// the answer is lost, someone may have written a new object under the name before the second try.
    IfRefused,
    Never,
}

pub(crate) struct Call<'a> {
    pub method: Method,
    pub bucket: Option<&'a BucketName>,
    pub key: Option<&'a str>,
    pub query: Vec<(&'static str, String)>,
    /// Lower-case names. All of them are signed.
    pub headers: Vec<(HeaderName, String)>,
    pub body: Bytes,
    pub sha256: [u8; 32],
    pub repeat: Repeat,
    /// How long the server may think.
    pub answer: Option<Duration>,
    pub sent: Arc<AtomicU64>,
}

impl<'a> Call<'a> {
    pub fn new(method: Method, bucket: Option<&'a BucketName>, key: Option<&'a str>) -> Call<'a> {
        Call {
            method,
            bucket,
            key,
            query: Vec::new(),
            headers: Vec::new(),
            body: Bytes::new(),
            sha256: sign::empty_hash(),
            repeat: Repeat::Always,
            answer: None,
            sent: Arc::default(),
        }
    }

    pub fn query(mut self, name: &'static str, value: impl Into<String>) -> Call<'a> {
        self.query.push((name, value.into()));
        self
    }

    pub fn header(mut self, name: &'static str, value: impl Into<String>) -> Call<'a> {
        self.headers
            .push((HeaderName::from_static(name), value.into()));
        self
    }

    pub fn body(mut self, body: Bytes, sha256: [u8; 32]) -> Call<'a> {
        self.body = body;
        self.sha256 = sha256;
        self
    }

    pub fn repeat(mut self, repeat: Repeat) -> Call<'a> {
        self.repeat = repeat;
        self
    }

    pub fn answer_within(mut self, d: Duration) -> Call<'a> {
        self.answer = Some(d);
        self
    }
}

/// What the caller needs of a successful answer.
#[derive(Clone, Copy)]
pub(crate) enum Want<'a> {
    /// The body as a stream.
    Stream,
    /// Headers only; a body is read and dropped.
    Head,
    /// An XML document with this root element.
    Xml(&'a str),
}

pub(crate) struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub xml: xml::Element,
    pub stream: Option<Response>,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }
}

pub(crate) fn header<'h>(h: &'h HeaderMap, name: &str) -> Option<&'h str> {
    h.get(name).and_then(|v| v.to_str().ok())
}

/// The three writes that take a condition. A server can know the header for one and ignore it for another.
#[derive(Clone, Copy, Debug)]
pub(crate) enum WriteOp {
    Put = 0,
    Complete = 1,
    Copy = 2,
}

const UNPROVEN: u8 = 0;
/// Seen at work, or documented (AWS).
const ENFORCED: u8 = 1;
const UNSUPPORTED: u8 = 2;

/// Where the knowledge about a condition is kept: per write, and "must not exist" apart from "still this version",
/// because servers learned the two headers at different times.
fn slot(op: WriteOp, cond: &Condition) -> Option<usize> {
    let kind = match cond {
        Condition::MustNotExist | Condition::CheckedBefore => 0,
        Condition::Replace(_) | Condition::ReplaceChecked(_) => 1,
        Condition::Overwrite => return None,
    };
    Some(op as usize * 2 + kind)
}

/// A client for one endpoint and one access key. Cheap to clone; every operation takes `&self` and can run beside
/// others, each on its own connection. Dropping an operation's future cancels it and closes its connection.
///
/// Create and use it inside one tokio runtime: kept connections belong to the runtime that opened them.
#[derive(Clone)]
pub struct Client {
    pub(crate) inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub config: Config,
    credentials: Credentials,
    connector: Connector,
    /// Buckets found to be in another region than the endpoint's.
    regions: Mutex<HashMap<BucketName, Region>>,
    /// By [`slot`].
    conditions: [AtomicU8; 6],
    /// By [`slot`]: the target of a conditional write that was answered "not implemented". That can be about
    /// anything in the request; it was the condition if the same write works without one.
    suspects: Mutex<[Option<Object>; 6]>,
    /// The server refuses a delete with a condition, and did the same one without.
    pub plain_delete: AtomicBool,
    /// Multipart uploads this client started and neither completed nor aborted.
    pub open_uploads: Mutex<Vec<UploadRef>>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("endpoint", &self.inner.config.endpoint)
            .finish_non_exhaustive()
    }
}

/// An attempt that failed, and whether the request may have reached the server.
struct Failure {
    error: Error,
    sent: bool,
}

impl Client {
    /// Checks the configuration. Nothing is sent before the first operation.
    pub fn new(config: Config, credentials: Credentials) -> Result<Client, Error> {
        let e = &config.endpoint;
        if config.pinned_cert.is_some() {
            if !e.is_encrypted() {
                return Err(Error::Config("an unencrypted endpoint has no certificate"));
            }
            // With the bucket in the host name each bucket is another host, and a pin never covers another host.
            if e.addressing() == Addressing::VirtualHost {
                return Err(Error::Config(
                    "a trusted certificate is for one server name: use path-style addressing",
                ));
            }
        }
        let range = MIN_PART_SIZE..=MAX_PART_SIZE;
        let sizes_ok = config.part_size > 0
            && config.part_size <= config.max_part_size
            && config.copy_part_size > 0
            && config.copy_part_size <= MAX_PART_SIZE;
        if !sizes_ok
            || (e.is_aws()
                && !(range.contains(&config.part_size)
                    && range.contains(&config.max_part_size)
                    && range.contains(&config.copy_part_size)))
        {
            return Err(Error::Config("the part size is out of range"));
        }
        let state = if e.is_aws() { ENFORCED } else { UNPROVEN };
        let connector = Connector::new(
            if e.is_encrypted() {
                Security::Tls
            } else {
                Security::Unencrypted
            },
            config.trust.clone(),
            config.pinned_cert,
            config.connect_timeout,
            config.tcp_keepalive,
            config.connect_to,
        );
        Ok(Client {
            inner: Arc::new(Inner {
                config,
                credentials,
                connector,
                regions: Mutex::default(),
                conditions: [state; 6].map(AtomicU8::new),
                suspects: Mutex::default(),
                plain_delete: AtomicBool::new(false),
                open_uploads: Mutex::default(),
            }),
        })
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.inner.config.endpoint
    }

    /// Whether the server is expected to keep and tell SHA-256 checksums ([`Config::stored_checksums`]).
    pub fn stores_checksums(&self) -> bool {
        self.inner.config.stored_checksums
    }

    /// How long the server may take to put an object together ([`Config::commit_timeout`]).
    pub fn commit_timeout(&self) -> Duration {
        self.inner.config.commit_timeout
    }

    /// Closes connections kept for a next request (there are at most four, unused for at most 15 seconds before they
    /// stop being used).
    pub fn close_idle_connections(&self) {
        self.inner.connector.close_idle();
    }

    pub(crate) fn connector(&self) -> &Connector {
        &self.inner.connector
    }

    pub(crate) fn config(&self) -> &Config {
        &self.inner.config
    }

    /// The region requests are signed for: the endpoint's, or the one the server named for this bucket when it
    /// refused that. Known for certain only after a request about the bucket succeeded.
    pub fn region(&self, bucket: Option<&BucketName>) -> Region {
        bucket
            .and_then(|b| lock(&self.inner.regions).get(b).cloned())
            .unwrap_or_else(|| self.endpoint().region().clone())
    }

    /// Sends `call` until it succeeds, is refused, or may not be repeated.
    pub(crate) async fn run(&self, call: &Call<'_>, want: Want<'_>) -> Result<Answer, Error> {
        let mut tries = 0;
        let mut moved = false;
        // A kept connection may have been closed by the server just now, so only repeatable requests use one.
        let mut reuse = call.repeat == Repeat::Always;
        loop {
            let region = self.region(call.bucket);
            // Closed before any answer: only then the connection's age explains it, and the free repeat is used once.
            let mut stale = false;
            let Failure { error, sent } = match self.attempt(call, &region, reuse).await {
                Ok(resp) => match self.finish(call, resp, &region, want).await {
                    Ok(a) => return Ok(a),
                    Err(error) => Failure { error, sent: true },
                },
                Err((f, reused)) => {
                    stale = reused && matches!(f.error, Error::Io(_));
                    f
                }
            };
            // The request was refused as addressed to the wrong region: nothing was done, so once is always safe. The
            // host is ours: composed from the checked region for AWS, unchanged for everything else.
            if let (Error::WrongRegion { hint: Some(h) }, Some(b), false) =
                (&error, call.bucket, moved)
                && *h != region
            {
                let mut known = lock(&self.inner.regions);
                if known.len() >= MAX_KNOWN_REGIONS {
                    known.clear();
                }
                known.insert(b.clone(), h.clone());
                moved = true;
                continue;
            }
            if stale {
                reuse = false;
                continue;
            }
            let again = error.is_transient()
                && match call.repeat {
                    Repeat::Always => true,
                    Repeat::IfRefused => !sent || matches!(error, Error::SlowDown(_)),
                    Repeat::Never => false,
                };
            if again && tries < self.config().retries {
                tokio::time::sleep(backoff(self.config().backoff, tries)).await;
                tries += 1;
                reuse = false;
                continue;
            }
            return Err(if call.repeat != Repeat::Always && sent {
                settle(error)
            } else {
                error
            });
        }
    }

    /// The error says whether the connection was a kept one.
    async fn attempt(
        &self,
        call: &Call<'_>,
        region: &Region,
        reuse: bool,
    ) -> Result<Response, (Failure, bool)> {
        let target = self.endpoint().target(call.bucket, region);
        let before = |error| (Failure { error, sent: false }, false);
        let kept = if reuse {
            self.inner.connector.reuse(&target).await
        } else {
            None
        };
        let reused = kept.is_some();
        let conn = match kept {
            Some(c) => c,
            None => self.inner.connector.open(&target).await.map_err(before)?,
        };
        // Built and dated after the connection is up, so a slow handshake doesn't age the signature.
        let req = self
            .request(call, region, &target.base_path, &target.host_header)
            .map_err(before)?;
        let c = self.config();
        let waits = Waits {
            stall: c.stall_timeout,
            answer: call.answer.unwrap_or(c.answer_timeout),
        };
        match conn.exchange(req, &call.sent, waits).await {
            Ok(r) => Ok(r),
            Err(error) => Err((Failure { error, sent: true }, reused)),
        }
    }

    /// Signs exactly what is sent: one string each for path, query and header values serves both.
    fn request(
        &self,
        call: &Call<'_>,
        region: &Region,
        base_path: &str,
        host: &str,
    ) -> Result<hyper::Request<Payload>, Error> {
        let creds = &self.inner.credentials;
        let mut path = base_path.to_string();
        if let Some(k) = call.key {
            if !path.ends_with('/') {
                path.push('/');
            }
            path.push_str(&uri_encode(k, true));
        }
        let mut pairs: Vec<(String, String)> = call
            .query
            .iter()
            .map(|(k, v)| (uri_encode(k, false), uri_encode(v, false)))
            .collect();
        pairs.sort();
        let query = pairs
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");

        let date = time::amz_date(time::now());
        let bad = |_| Error::Config("a header value isn't valid");
        let mut map = HeaderMap::with_capacity(call.headers.len() + 8);
        let mut signed: Vec<(String, String)> = Vec::with_capacity(call.headers.len() + 5);
        let own = [
            ("host", host.to_string()),
            ("x-amz-content-sha256", hex(&call.sha256)),
            ("x-amz-date", date.clone()),
        ]
        .map(|(n, v)| (HeaderName::from_static(n), v));
        for (n, v) in own.iter().chain(&call.headers) {
            map.insert(n, HeaderValue::from_str(v).map_err(bad)?);
            // SigV4: surrounding spaces trimmed, runs of spaces made one.
            let canon = v.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>();
            signed.push((n.as_str().to_string(), canon.join(" ")));
        }
        if let Some(t) = creds.token() {
            let mut v = HeaderValue::from_str(t).map_err(bad)?;
            v.set_sensitive(true);
            map.insert(HeaderName::from_static("x-amz-security-token"), v);
            signed.push(("x-amz-security-token".into(), t.to_string()));
        }
        signed.sort();
        let auth = sign::authorization(
            &sign::ToSign {
                method: call.method.as_str(),
                path: &path,
                query: &query,
                headers: &signed,
                payload_sha256: &call.sha256,
                date: &date,
                region: region.as_str(),
            },
            creds.id(),
            creds.secret(),
        );
        for (_, v) in &mut signed {
            zeroize::Zeroize::zeroize(v);
        }
        let mut auth = HeaderValue::from_str(&auth).map_err(bad)?;
        auth.set_sensitive(true);
        map.insert(AUTHORIZATION, auth);
        // Not signed: proxies may change them.
        map.insert("user-agent", HeaderValue::from_static("MyXterm"));
        if call.method == Method::PUT || call.method == Method::POST {
            map.insert("content-length", HeaderValue::from(call.body.len()));
        }

        let uri = if query.is_empty() {
            path
        } else {
            format!("{path}?{query}")
        };
        let mut req = hyper::Request::builder()
            .method(call.method.clone())
            .uri(uri)
            .body(Payload::new(call.body.clone(), Arc::clone(&call.sent)))
            .map_err(|_| Error::Config("the request's address isn't valid"))?;
        *req.headers_mut() = map;
        Ok(req)
    }

    /// Reads what the caller wants of an answer, or why it was refused.
    async fn finish(
        &self,
        call: &Call<'_>,
        mut resp: Response,
        region: &Region,
        want: Want<'_>,
    ) -> Result<Answer, Error> {
        let status = resp.status;
        if !(200..300).contains(&status) {
            return Err(self.refusal(call, resp, region).await);
        }
        let mut answer = Answer {
            status,
            headers: std::mem::take(&mut resp.headers),
            xml: xml::Element::default(),
            stream: None,
        };
        let within = call.answer.unwrap_or(self.config().answer_timeout);
        match want {
            Want::Stream => answer.stream = Some(resp),
            Want::Head => {
                resp.read_all(MAX_ERROR_BYTES, within).await?;
                self.inner.connector.give_back(resp).await;
            }
            Want::Xml(root) => {
                let body = resp.read_all(MAX_XML_BYTES, within).await?;
                self.inner.connector.give_back(resp).await;
                let doc = xml::parse(&body).map_err(Error::Xml)?;
                // CompleteMultipartUpload, CopyObject and UploadPartCopy start with "200 OK" and may end in an error.
                if doc.name == "Error" {
                    return Err(self.classify(status, &answer.headers, &doc, region));
                }
                if doc.name != root {
                    return Err(Error::Protocol("it isn't the document that was asked for"));
                }
                answer.xml = doc;
            }
        }
        Ok(answer)
    }

    async fn refusal(&self, call: &Call<'_>, mut resp: Response, region: &Region) -> Error {
        let mut doc = xml::Element::default();
        // The status decides if the body can't be read; HEAD has none.
        if call.method != Method::HEAD
            && let Ok(body) = resp
                .read_all(MAX_ERROR_BYTES, self.config().answer_timeout)
                .await
        {
            if let Ok(d) = xml::parse(&body)
                && d.name == "Error"
            {
                doc = d;
            }
            let headers = std::mem::take(&mut resp.headers);
            let status = resp.status;
            self.inner.connector.give_back(resp).await;
            return self.classify(status, &headers, &doc, region);
        }
        self.classify(resp.status, &resp.headers, &doc, region)
    }

    /// An S3 error, from its code first and the HTTP status second. A `Location` header is never looked at.
    fn classify(&self, status: u16, h: &HeaderMap, doc: &xml::Element, region: &Region) -> Error {
        let code = doc.text_of("Code");
        let text = self.server_text(status, code, doc.text_of("Message"), h);
        let hint = [
            doc.text_of("Region"),
            header(h, "x-amz-bucket-region").unwrap_or(""),
        ]
        .into_iter()
        .find(|r| !r.is_empty())
        .and_then(|r| self.endpoint().region_hint(r));
        // A HEAD to the wrong region is a bare 301 or 400 with the region in a header.
        let elsewhere = hint.as_ref().is_some_and(|r| r != region);
        match code {
            "RequestTimeTooSkewed" => {
                return Error::ClockSkew {
                    server_ahead: header(h, "date")
                        .and_then(time::parse_http_date)
                        .map(|t| t - time::now()),
                };
            }
            "AuthorizationHeaderMalformed"
            | "PermanentRedirect"
            | "IllegalLocationConstraintException"
                if elsewhere =>
            {
                return Error::WrongRegion { hint };
            }
            "PermanentRedirect" => return Error::WrongRegion { hint: None },
            "InvalidAccessKeyId"
            | "SignatureDoesNotMatch"
            | "ExpiredToken"
            | "InvalidToken"
            | "TokenRefreshRequired"
            | "AuthorizationHeaderMalformed"
            | "InvalidSecurity" => {
                return Error::SignInRejected(text);
            }
            "AccessDenied" | "AllAccessDisabled" | "AccountProblem" => {
                return Error::AccessDenied(text);
            }
            "NoSuchBucket" => return Error::NoSuchBucket,
            "NoSuchKey" => return Error::NotFound,
            "NoSuchUpload" => return Error::NoSuchUpload,
            "PreconditionFailed" => return Error::PreconditionFailed,
            "ConditionalRequestConflict" | "OperationAborted" => return Error::Conflict(text),
            "SlowDown"
            | "ServiceUnavailable"
            | "RequestLimitExceeded"
            | "TooManyRequests"
            | "Throttling"
            | "ThrottlingException"
            | "SlowDownRead"
            | "SlowDownWrite" => {
                return Error::SlowDown(text);
            }
            "BadDigest"
            | "InvalidDigest"
            | "XAmzContentSHA256Mismatch"
            | "XAmzContentChecksumMismatch" => return Error::ChecksumMismatch(text),
            "NotImplemented" => return Error::Unsupported(text),
            "InternalError" => return Error::ServerFailure(text),
            _ => {}
        }
        // A HEAD has no body to say it in: far more than the 15 minutes allowed can only be the clock.
        let ahead = header(h, "date")
            .and_then(time::parse_http_date)
            .map(|t| t - time::now());
        if status == 403 && code.is_empty() && ahead.is_some_and(|s| s.unsigned_abs() > 15 * 60) {
            return Error::ClockSkew {
                server_ahead: ahead,
            };
        }
        match status {
            300..=400 if elsewhere => Error::WrongRegion { hint },
            300..400 => Error::Redirected,
            401 | 403 if code.is_empty() => Error::AccessDenied(text),
            404 if code.is_empty() => Error::NotFound,
            412 => Error::PreconditionFailed,
            409 if code.is_empty() => Error::Conflict(text),
            429 => Error::SlowDown(text),
            501 => Error::Unsupported(text),
            500..600 => Error::ServerFailure(text),
            _ => Error::Server(text),
        }
    }

    pub(crate) fn server_text(
        &self,
        status: u16,
        code: &str,
        message: &str,
        h: &HeaderMap,
    ) -> ServerText {
        let word = |s: &str, max: usize, extra: &[u8]| -> String {
            let ok = s.len() <= max
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || extra.contains(&b));
            if ok {
                self.inner.credentials.scrub(s)
            } else {
                String::new()
            }
        };
        // Scrubbed before it is cut, so a cut can't leave a part of a secret that no longer matches.
        let message: String = self.inner.credentials.scrub(message);
        let message: String = myxterm_tlstrust::escape(message.trim().as_bytes())
            .chars()
            .take(MAX_MESSAGE_CHARS)
            .collect();
        ServerText {
            status,
            code: word(code, 64, b""),
            message,
            request_id: word(header(h, "x-amz-request-id").unwrap_or(""), 128, b"-_+/=."),
        }
    }

    // -- Conditional writes.

    fn condition_is(&self, op: WriteOp, cond: &Condition, state: u8) -> bool {
        slot(op, cond).is_some_and(|i| self.inner.conditions[i].load(Ordering::Relaxed) == state)
    }

    fn note(&self, op: WriteOp, cond: &Condition, state: u8) {
        if let Some(i) = slot(op, cond) {
            self.inner.conditions[i].store(state, Ordering::Relaxed);
        }
    }

    pub(crate) fn refuses_condition(&self, op: WriteOp, cond: &Condition) -> bool {
        cond.is_sent() && self.condition_is(op, cond, UNSUPPORTED)
    }

    /// The server takes "must not exist" and ignores it.
    pub(crate) fn ignores_conditions(&self) {
        for op in [WriteOp::Put, WriteOp::Complete, WriteOp::Copy] {
            self.note(op, &Condition::MustNotExist, UNSUPPORTED);
        }
    }

    /// After a write that worked: what it proves about the server, and what can be said of it.
    pub(crate) fn written(&self, op: WriteOp, cond: &Condition, to: &Object) -> Guarantee {
        let Some(i) = slot(op, cond) else {
            return Guarantee::None;
        };
        if !cond.is_sent() {
            let suspect = &mut lock(&self.inner.suspects)[i];
            if suspect.as_ref() == Some(to) {
                *suspect = None;
                self.note(op, cond, UNSUPPORTED);
            }
            return Guarantee::CheckedBefore;
        }
        if self.condition_is(op, cond, ENFORCED) {
            Guarantee::Enforced
        } else {
            Guarantee::CheckedBefore
        }
    }

    /// A refused write in terms of its condition, remembering what it says about the server.
    pub(crate) fn condition_error(
        &self,
        e: Error,
        op: WriteOp,
        cond: &Condition,
        to: &Object,
    ) -> Error {
        let Some(i) = slot(op, cond) else { return e };
        match (cond, e) {
            (Condition::MustNotExist, Error::PreconditionFailed) => {
                self.note(op, cond, ENFORCED);
                Error::AlreadyExists
            }
            (Condition::Replace(_), Error::PreconditionFailed) => {
                self.note(op, cond, ENFORCED);
                Error::ObjectChanged
            }
            (Condition::Replace(_), Error::NotFound) => Error::ObjectChanged,
            (c, Error::Unsupported(_)) if c.is_sent() => {
                lock(&self.inner.suspects)[i] = Some(to.clone());
                Error::ConditionalWritesUnsupported
            }
            // Without a condition too: it was something else.
            (_, e @ Error::Unsupported(_)) => {
                lock(&self.inner.suspects)[i].take_if(|o| o == to);
                e
            }
            (_, e) => e,
        }
    }
}

/// A write that was sent and has no clear answer isn't "failed".
fn settle(e: Error) -> Error {
    match e {
        Error::Io(_)
        | Error::Timeout(_)
        | Error::Protocol(_)
        | Error::ResponseTooLarge(_)
        | Error::Xml(_)
        | Error::Truncated { .. }
        | Error::ServerFailure(_) => Error::OutcomeUnknown(Box::new(e)),
        other => other,
    }
}

/// `base` doubled per try, up to 5 s, of which a random half to all is waited: many clients told to slow down at once
/// don't come back at once.
fn backoff(base: Duration, tries: u32) -> Duration {
    let full = base.saturating_mul(1 << tries.min(10)).min(MAX_BACKOFF);
    // RandomState is seeded by the OS: random enough for spreading load.
    let r = RandomState::new().build_hasher().finish() % 512;
    full / 2 + full.mul_f64(r as f64 / 1024.0)
}

/// `Content-MD5`: DeleteObjects requires it. Checks the transport, protects nothing.
pub(crate) fn content_md5(body: &[u8]) -> String {
    use md5::Digest as _;
    base64(&md5::Md5::digest(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_is_bounded() {
        let base = Duration::from_millis(200);
        for t in 0..40 {
            let d = backoff(base, t);
            assert!(d <= MAX_BACKOFF && d >= base / 2, "{t}: {d:?}");
        }
    }

    /// One place talks to the network, one signs, and nobody reads a redirect's target.
    #[test]
    fn requests_have_one_way_out() {
        let sources = [
            ("copy.rs", include_str!("copy.rs")),
            ("list.rs", include_str!("list.rs")),
            ("object.rs", include_str!("object.rs")),
            ("upload.rs", include_str!("upload.rs")),
            ("client.rs", include_str!("client.rs")),
            ("conn.rs", include_str!("conn.rs")),
        ];
        for (name, src) in sources {
            let src = src.split("#[cfg(test)]").next().unwrap().to_lowercase();
            assert!(
                !src.contains("\"location\"") && !src.contains("header::location"),
                "{name}"
            );
            let client = name == "client.rs";
            assert_eq!(
                src.matches("sign::authorization(").count(),
                usize::from(client),
                "{name}"
            );
            assert_eq!(
                src.matches(".exchange(").count(),
                usize::from(client),
                "{name}"
            );
        }
    }
}
