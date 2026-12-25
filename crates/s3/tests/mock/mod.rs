//! An in-process S3 server for the protocol tests (127.0.0.1 only, no external host). It checks every signature with
//! its own SigV4 code over the raw request, keeps buckets, objects and multipart uploads, logs every request, and
//! misbehaves on demand ([`Fault`]).

#![allow(dead_code)]

use hmac::{Hmac, KeyInit, Mac};
use myxterm_s3::{Addressing, Config, Credentials, Endpoint, Region, Security};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use zeroize::Zeroizing;

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

pub const ID: &str = "TESTKEYID0000000";
pub const SECRET: &str = "test-secret-not-real-000000000000";
pub const TOKEN: &str = "test+session/token==";

/// What the server does with `If-None-Match: *` and `If-Match` on writes.
#[derive(Clone, Copy, PartialEq)]
pub enum Conditions {
    Enforce,
    Ignore,
    /// Knows `If-None-Match: *` and ignores `If-Match`.
    IgnoreIfMatch,
    /// 501 NotImplemented.
    Refuse,
}

#[derive(Clone)]
pub struct Opts {
    pub tls: Option<Arc<ServerConfig>>,
    pub region: &'static str,
    pub token: bool,
    /// Buckets are `<bucket>.s3.…` instead of a path.
    pub virtual_host: bool,
    pub conditions: Conditions,
    /// Entries per listing page.
    pub page: usize,
    /// Apply `encoding-type=url`.
    pub encode_keys: bool,
    /// Cancelled as soon as this connection (counted from 1) is accepted, before its TLS handshake.
    pub cancel_at: Option<(usize, tokio_util::sync::CancellationToken)>,
}

impl Default for Opts {
    fn default() -> Opts {
        Opts {
            tls: None,
            region: "us-east-1",
            token: false,
            virtual_host: false,
            conditions: Conditions::Enforce,
            page: 1000,
            encode_keys: true,
            cancel_at: None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum What {
    /// This answer instead of doing anything.
    Reply(u16, Vec<(&'static str, String)>, Vec<u8>),
    /// Do it, then this answer.
    DoThenReply(u16, Vec<u8>),
    /// Close the connection without doing anything.
    Close,
    /// Do it, then close without an answer.
    DoThenClose,
    /// Only the first bytes of the body, then close.
    Cut(usize),
    /// The body up to here, then silence with the connection open.
    StallAfter(usize),
    /// Never answer.
    Silence,
    /// The body byte by byte, for ever.
    Drip,
    /// Replace (or with `None` leave out) an answer header.
    Header(&'static str, Option<String>),
    /// Replace text in the answer's body.
    Replace(&'static str, &'static str),
    /// Somebody else writes this object just before the request is done.
    Race(&'static str, &'static [u8]),
}

pub struct Fault {
    on: &'static str,
    /// Let this many go through first.
    skip: usize,
    /// How many times.
    times: usize,
    what: What,
}

impl Fault {
    pub fn is_used(&self) -> bool {
        self.times == 0
    }
}

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Obj {
    pub data: Vec<u8>,
    pub etag: String,
    pub sha256: Option<String>,
    pub headers: BTreeMap<String, String>,
}

#[derive(Default)]
pub struct Upload {
    pub key: String,
    pub parts: BTreeMap<u32, Obj>,
    pub headers: BTreeMap<String, String>,
    pub sums: bool,
}

/// One request as received.
#[derive(Clone, Debug)]
pub struct Req {
    pub op: &'static str,
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    pub bucket: String,
    pub key: String,
    /// Which connection it came on.
    pub conn: usize,
}

impl Req {
    pub fn param(&self, name: &str) -> Option<String> {
        self.query.split('&').find_map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (k == name).then(|| decode(v))
        })
    }
    fn h(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }
}

#[derive(Default)]
pub struct State {
    pub buckets: BTreeMap<String, BTreeMap<String, Obj>>,
    pub uploads: BTreeMap<String, Upload>,
    pub log: Vec<Req>,
    pub faults: Vec<Fault>,
    /// Requests whose signature was wrong, with the reason.
    pub bad: Vec<String>,
    pub conns: usize,
    /// Connections open now.
    pub open: usize,
    next_upload: usize,
}

pub struct Mock {
    pub addr: SocketAddr,
    pub opts: Opts,
    state: Arc<Mutex<State>>,
}

impl Mock {
    pub async fn start(opts: Opts) -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(State::default()));
        state
            .lock()
            .unwrap()
            .buckets
            .insert("bucket".into(), BTreeMap::new());
        let (st, o) = (Arc::clone(&state), opts.clone());
        tokio::spawn(async move {
            while let Ok((sock, _)) = listener.accept().await {
                let (st, o) = (Arc::clone(&st), o.clone());
                let conn = {
                    let mut s = st.lock().unwrap();
                    s.conns += 1;
                    s.open += 1;
                    s.conns
                };
                if let Some((_, token)) = o.cancel_at.as_ref().filter(|(n, _)| *n == conn) {
                    token.cancel();
                }
                tokio::spawn(async move {
                    let io: Option<Box<dyn Io>> = match &o.tls {
                        None => Some(Box::new(sock)),
                        Some(c) => match TlsAcceptor::from(Arc::clone(c)).accept(sock).await {
                            Ok(t) => Some(Box::new(t)),
                            Err(_) => None,
                        },
                    };
                    if let Some(io) = io {
                        serve(io, &o, &st, conn).await;
                    }
                    st.lock().unwrap().open -= 1;
                });
            }
        });
        Mock { addr, opts, state }
    }

    pub fn st(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// Short timeouts and no real waiting between tries.
    pub fn config(&self) -> Config {
        let (host, addressing) = match (self.opts.virtual_host, &self.opts.tls) {
            (true, _) => ("s3.test", Addressing::VirtualHost),
            (false, Some(_)) => ("localhost", Addressing::Path),
            (false, None) => ("127.0.0.1", Addressing::Path),
        };
        let security = match self.opts.tls {
            Some(_) => Security::Tls,
            None => Security::Unencrypted,
        };
        let region = Region::new("us-east-1").unwrap();
        let e = Endpoint::custom(host, Some(self.addr.port()), region, addressing, security);
        let mut c = Config::new(e.unwrap());
        c.connect_to = Some(self.addr);
        c.connect_timeout = Duration::from_secs(5);
        c.stall_timeout = Duration::from_secs(5);
        c.answer_timeout = Duration::from_secs(5);
        c.commit_timeout = Duration::from_secs(5);
        c.backoff = Duration::from_millis(2);
        c
    }

    pub fn put(&self, key: &str, data: &[u8]) -> Obj {
        self.put_with(key, data, &[])
    }

    pub fn put_with(&self, key: &str, data: &[u8], headers: &[(&str, &str)]) -> Obj {
        let o = Obj {
            data: data.to_vec(),
            etag: md5_hex(data),
            sha256: None,
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        self.st()
            .buckets
            .get_mut("bucket")
            .unwrap()
            .insert(key.into(), o.clone());
        o
    }

    pub fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.obj(key).map(|o| o.data)
    }

    pub fn obj(&self, key: &str) -> Option<Obj> {
        self.st().buckets["bucket"].get(key).cloned()
    }

    pub fn fail(&self, on: &'static str, what: What) {
        self.fail_n(on, 0, 1, what);
    }

    pub fn fail_n(&self, on: &'static str, skip: usize, times: usize, what: What) {
        self.st().faults.push(Fault {
            on,
            skip,
            times,
            what,
        });
    }

    /// The operations so far, in order.
    pub fn ops(&self) -> Vec<&'static str> {
        self.st().log.iter().map(|r| r.op).collect()
    }

    pub fn count(&self, op: &str) -> usize {
        self.st().log.iter().filter(|r| r.op == op).count()
    }

    pub fn last(&self, op: &str) -> Req {
        let st = self.st();
        st.log.iter().rfind(|r| r.op == op).unwrap().clone()
    }
}

pub fn credentials(token: bool) -> Credentials {
    let z = |s: &str| Zeroizing::new(s.to_string());
    Credentials::new(z(ID), z(SECRET), token.then(|| z(TOKEN))).unwrap()
}

pub fn error_xml(code: &str, message: &str) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Error><Code>{code}</Code><Message>{message}</Message></Error>"
    )
    .into_bytes()
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// md-5 uses an older `digest` than sha2.
fn md5(b: &[u8]) -> Vec<u8> {
    <md5::Md5 as md5::Digest>::digest(b).to_vec()
}

pub fn md5_hex(b: &[u8]) -> String {
    hex(&md5(b))
}

fn b64(b: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

/// As real servers encode keys in listings: a space is `+`.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'/' | b'*' => {
                (b as char).to_string()
            }
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).unwrap();
    m.update(data.as_bytes());
    m.finalize().into_bytes().to_vec()
}

/// SigV4 as a server does it, over the bytes on the wire.
fn check_signature(r: &Req, o: &Opts) -> Result<(), String> {
    let auth = r
        .h("authorization")
        .strip_prefix("AWS4-HMAC-SHA256 ")
        .ok_or("no authorization")?;
    let field = |name: &str| {
        auth.split(", ")
            .find_map(|f| f.strip_prefix(name))
            .map(str::to_string)
            .ok_or(format!("no {name}"))
    };
    let (cred, signed, sig) = (
        field("Credential=")?,
        field("SignedHeaders=")?,
        field("Signature=")?,
    );
    let date = r.h("x-amz-date");
    let scope = format!("{}/{}/s3/aws4_request", &date[..8], o.region);
    if cred != format!("{ID}/{scope}") {
        return Err(format!("the scope is {cred}"));
    }
    let names: Vec<&str> = signed.split(';').collect();
    if !names.is_sorted() {
        return Err("the signed headers aren't sorted".into());
    }
    for h in r.headers.keys() {
        let free = ["authorization", "user-agent", "content-length"];
        if !names.contains(&h.as_str()) && !free.contains(&h.as_str()) {
            return Err(format!("{h} isn't signed"));
        }
    }
    let hash = hex(&Sha256::digest(&r.body));
    if r.h("x-amz-content-sha256") != hash {
        return Err("the body isn't the signed one".into());
    }
    let mut q: Vec<String> = r
        .query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            if p.contains('=') {
                p.to_string()
            } else {
                format!("{p}=")
            }
        })
        .collect();
    q.sort();
    let headers: String = names
        .iter()
        .map(|n| {
            // Runs of spaces count as one.
            let v: Vec<_> = r.h(n).split_whitespace().collect();
            format!("{n}:{}\n", v.join(" "))
        })
        .collect();
    let canonical = format!(
        "{}\n{}\n{}\n{headers}\n{signed}\n{hash}",
        r.method,
        r.path,
        q.join("&")
    );
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{date}\n{scope}\n{}",
        hex(&Sha256::digest(canonical.as_bytes()))
    );
    let mut k = hmac(format!("AWS4{SECRET}").as_bytes(), &date[..8]);
    for part in [o.region, "s3", "aws4_request"] {
        k = hmac(&k, part);
    }
    if hex(&hmac(&k, &to_sign)) != sig {
        return Err(format!("wrong signature for:\n{canonical}"));
    }
    if o.token != (r.h("x-amz-security-token") == TOKEN) {
        return Err("the session token is missing or unexpected".into());
    }
    Ok(())
}

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn resp(status: u16, headers: &[(&str, &str)], body: impl Into<Vec<u8>>) -> Resp {
    Resp {
        status,
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        body: body.into(),
    }
}

fn err(status: u16, code: &str) -> Resp {
    resp(
        status,
        &[("content-type", "application/xml")],
        error_xml(code, "mock"),
    )
}

async fn read_request(
    io: &mut Box<dyn Io>,
    buf: &mut Vec<u8>,
    o: &Opts,
    conn: usize,
) -> Option<Req> {
    let mut tmp = vec![0u8; 64 * 1024];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        let n = io.read(&mut tmp).await.ok().filter(|n| *n > 0)?;
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8(buf[..head_end].to_vec()).unwrap();
    buf.drain(..head_end + 4);
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, uri) = (first.next()?.to_string(), first.next()?.to_string());
    let mut headers = BTreeMap::new();
    for l in lines {
        let (k, v) = l.split_once(':')?;
        let old = headers.insert(k.to_ascii_lowercase(), v.trim().to_string());
        assert!(old.is_none(), "{k} was sent twice");
    }
    let len: usize = headers
        .get("content-length")
        .map_or(0, |v| v.parse().unwrap());
    assert!(!headers.contains_key("transfer-encoding"));
    while buf.len() < len {
        let n = io.read(&mut tmp).await.ok().filter(|n| *n > 0)?;
        buf.extend_from_slice(&tmp[..n]);
    }
    let body: Vec<u8> = buf.drain(..len).collect();
    let (path, query) = uri.split_once('?').unwrap_or((&uri, ""));
    let host = headers.get("host").cloned().unwrap_or_default();
    let (bucket, key) = if o.virtual_host {
        let b = host.split_once(".s3.").map_or("", |(b, _)| b);
        (b.to_string(), path[1..].to_string())
    } else {
        let (b, k) = path[1..].split_once('/').unwrap_or((&path[1..], ""));
        (b.to_string(), k.to_string())
    };
    let mut r = Req {
        op: "",
        method,
        path: path.into(),
        query: query.into(),
        headers,
        body,
        bucket,
        key: decode(&key),
        conn,
    };
    r.op = op(&r);
    Some(r)
}

fn op(r: &Req) -> &'static str {
    let has = |p| r.param(p).is_some();
    match (r.method.as_str(), r.key.is_empty()) {
        ("GET", true) if r.bucket.is_empty() => "ListBuckets",
        ("GET", true) if r.param("list-type").as_deref() == Some("2") => "ListObjectsV2",
        ("HEAD", true) => "HeadBucket",
        ("POST", true) if has("delete") => "DeleteObjects",
        ("HEAD", false) => "HeadObject",
        ("GET", false) if has("uploadId") => "ListParts",
        ("GET", false) => "GetObject",
        ("PUT", false) if has("partNumber") && r.headers.contains_key("x-amz-copy-source") => {
            "UploadPartCopy"
        }
        ("PUT", false) if has("partNumber") => "UploadPart",
        ("PUT", false) if r.headers.contains_key("x-amz-copy-source") => "CopyObject",
        ("PUT", false) => "PutObject",
        ("POST", false) if has("uploads") => "CreateMultipartUpload",
        ("POST", false) if has("uploadId") => "CompleteMultipartUpload",
        ("DELETE", false) if has("uploadId") => "AbortMultipartUpload",
        ("DELETE", false) => "DeleteObject",
        _ => "?",
    }
}

async fn serve(mut io: Box<dyn Io>, o: &Opts, st: &Mutex<State>, conn: usize) {
    let mut buf = Vec::new();
    while let Some(r) = read_request(&mut io, &mut buf, o, conn).await {
        let (fault, mut answer) = {
            let mut s = st.lock().unwrap();
            s.log.push(r.clone());
            let mut fault = None;
            let hit = s.faults.iter_mut().find(|f| f.on == r.op && f.times > 0);
            if let Some(f) = hit {
                if f.skip > 0 {
                    f.skip -= 1;
                } else {
                    f.times -= 1;
                    fault = Some(f.what.clone());
                }
            }
            if let Some(What::Race(k, data)) = &fault {
                let etag = md5_hex(data);
                let other = Obj {
                    data: data.to_vec(),
                    etag,
                    ..Obj::default()
                };
                let b = s.buckets.get_mut("bucket").unwrap();
                b.insert(k.to_string(), other);
            }
            let skip = matches!(fault, Some(What::Reply(..) | What::Close | What::Silence));
            let scope = format!("/{}/s3/aws4_request", o.region);
            let a = match check_signature(&r, o) {
                Err(_) if !r.h("authorization").contains(&scope) => {
                    let mut e = err(400, "AuthorizationHeaderMalformed");
                    let hint = format!("<Region>{}</Region></Error>", o.region);
                    e.body = String::from_utf8(e.body)
                        .unwrap()
                        .replace("</Error>", &hint)
                        .into();
                    e.headers
                        .push(("x-amz-bucket-region".into(), o.region.into()));
                    e
                }
                Err(why) => {
                    eprintln!("mock: {why}");
                    s.bad.push(why);
                    err(403, "SignatureDoesNotMatch")
                }
                Ok(()) if skip => err(500, "unused"),
                Ok(()) => handle(&r, o, &mut s),
            };
            (fault, a)
        };
        let mut cut = usize::MAX;
        let mut then = "go on";
        match fault {
            None | Some(What::Race(..)) => {}
            Some(What::Reply(status, headers, body)) => {
                let h: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
                answer = resp(status, &h, body);
            }
            Some(What::DoThenReply(status, body)) => answer = resp(status, &[], body),
            Some(What::Close | What::DoThenClose) => return,
            Some(What::Cut(n)) => (cut, then) = (n, "close"),
            Some(What::StallAfter(n)) => (cut, then) = (n, "hang"),
            Some(What::Silence) => return hang(&mut io).await,
            Some(What::Drip) => then = "drip",
            Some(What::Header(name, value)) => {
                answer.headers.retain(|(k, _)| k != name);
                if let Some(v) = value {
                    answer.headers.push((name.into(), v));
                }
            }
            Some(What::Replace(from, to)) => {
                let s = String::from_utf8(answer.body).unwrap();
                assert!(s.contains(from), "{s}");
                answer.body = s.replace(from, to).into_bytes();
            }
        }
        let mut head = format!("HTTP/1.1 {} Mock\r\n", answer.status);
        for (k, v) in &answer.headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        let own_length = answer.headers.iter().any(|(k, _)| k == "content-length");
        if !own_length && answer.status != 204 {
            head.push_str(&format!("content-length: {}\r\n", answer.body.len()));
        }
        head.push_str("\r\n");
        let _ = io.write_all(head.as_bytes()).await;
        if r.method != "HEAD" {
            if then == "drip" {
                for b in &answer.body {
                    if io.write_all(&[*b]).await.is_err() || io.flush().await.is_err() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
            let n = answer.body.len().min(cut);
            let _ = io.write_all(&answer.body[..n]).await;
        }
        let _ = io.flush().await;
        match then {
            "close" => return,
            "hang" => return hang(&mut io).await,
            _ => {}
        }
    }
}

/// Until the client goes away.
async fn hang(io: &mut Box<dyn Io>) {
    let mut b = [0u8; 1024];
    while matches!(io.read(&mut b).await, Ok(n) if n > 0) {}
}

const KEPT: [&str; 7] = [
    "content-type",
    "cache-control",
    "content-disposition",
    "content-encoding",
    "content-language",
    "expires",
    "x-amz-storage-class",
];

const SSE: &str = "x-amz-server-side-encryption";

fn kept_headers(r: &Req) -> BTreeMap<String, String> {
    r.headers
        .iter()
        .filter(|(k, _)| {
            KEPT.contains(&k.as_str()) || k.starts_with("x-amz-meta-") || k.starts_with(SSE)
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// The write conditions, or the refusal.
fn condition(r: &Req, o: &Opts, now: Option<&Obj>) -> Option<Resp> {
    let (none, only) = (r.h("if-none-match"), r.h("if-match"));
    if none.is_empty() && only.is_empty() {
        return None;
    }
    match o.conditions {
        Conditions::Ignore => None,
        Conditions::IgnoreIfMatch if none.is_empty() => None,
        Conditions::Refuse => Some(err(501, "NotImplemented")),
        Conditions::Enforce | Conditions::IgnoreIfMatch => match now {
            Some(_) if none == "*" => Some(err(412, "PreconditionFailed")),
            Some(x) if !only.is_empty() && only != format!("\"{}\"", x.etag) => {
                Some(err(412, "PreconditionFailed"))
            }
            None if !only.is_empty() => Some(err(404, "NoSuchKey")),
            _ => None,
        },
    }
}

/// The source of a copy, after its condition.
fn copy_source(r: &Req, s: &State) -> Result<Obj, Resp> {
    let src = decode(r.h("x-amz-copy-source"));
    let (b, k) = src.trim_start_matches('/').split_once('/').unwrap();
    let from = s
        .buckets
        .get(b)
        .and_then(|b| b.get(k))
        .ok_or_else(|| err(404, "NoSuchKey"))?;
    let want = r.h("x-amz-copy-source-if-match");
    if !want.is_empty() && want != format!("\"{}\"", from.etag) {
        return Err(err(412, "PreconditionFailed"));
    }
    Ok(from.clone())
}

fn received(r: &Req) -> Result<Obj, Resp> {
    let sum = b64(&Sha256::digest(&r.body));
    let theirs = r.h("x-amz-checksum-sha256");
    if !theirs.is_empty() && theirs != sum {
        return Err(err(400, "BadDigest"));
    }
    Ok(Obj {
        data: r.body.clone(),
        etag: md5_hex(&r.body),
        sha256: (!theirs.is_empty()).then_some(sum),
        headers: kept_headers(r),
    })
}

fn handle(r: &Req, o: &Opts, s: &mut State) -> Resp {
    match try_handle(r, o, s) {
        Ok(a) | Err(a) => a,
    }
}

fn try_handle(r: &Req, o: &Opts, s: &mut State) -> Result<Resp, Resp> {
    let xml = |body: String| resp(200, &[("content-type", "application/xml")], body);
    if r.op == "ListBuckets" {
        let list: String = s
            .buckets
            .keys()
            .map(|b| {
                format!("<Bucket><Name>{b}</Name><CreationDate>2026-01-02T03:04:05.000Z</CreationDate></Bucket>")
            })
            .collect();
        return Ok(xml(format!(
            "<ListAllMyBucketsResult><Owner><ID>x</ID></Owner><Buckets>{list}</Buckets></ListAllMyBucketsResult>"
        )));
    }
    if !s.buckets.contains_key(&r.bucket) {
        return Err(err(404, "NoSuchBucket"));
    }
    let now = s.buckets[&r.bucket].get(&r.key).cloned();
    let quoted = |e: &str| format!("\"{e}\"");
    match r.op {
        "HeadBucket" => Ok(resp(200, &[], "")),
        "ListObjectsV2" => Ok(xml(list(r, o, &s.buckets[&r.bucket]))),
        "HeadObject" | "GetObject" => {
            let x = now.ok_or_else(|| err(404, "NoSuchKey"))?;
            let want = r.h("if-match");
            if !want.is_empty() && want != quoted(&x.etag) {
                return Err(err(412, "PreconditionFailed"));
            }
            let mut a = resp(200, &[], x.data.clone());
            let mut h = |k: &str, v: String| a.headers.push((k.into(), v));
            h("etag", quoted(&x.etag));
            h("last-modified", "Fri, 02 Jan 2026 03:04:05 GMT".into());
            for (k, v) in &x.headers {
                h(k, v.clone());
            }
            if let (Some(sum), "ENABLED") = (&x.sha256, r.h("x-amz-checksum-mode")) {
                h("x-amz-checksum-sha256", sum.clone());
            }
            if let Some(range) = r.h("range").strip_prefix("bytes=") {
                let (from, to) = range.split_once('-').unwrap();
                let (from, last) = (from.parse::<usize>().unwrap(), x.data.len() - 1);
                let to = to.parse::<usize>().map_or(last, |t| t.min(last));
                if from > last {
                    return Err(err(416, "InvalidRange"));
                }
                h(
                    "content-range",
                    format!("bytes {from}-{to}/{}", x.data.len()),
                );
                a.status = 206;
                a.body = x.data[from..=to].to_vec();
            }
            Ok(a)
        }
        "PutObject" => {
            if let Some(e) = condition(r, o, now.as_ref()) {
                return Err(e);
            }
            let x = received(r)?;
            let mut a = resp(200, &[("etag", &quoted(&x.etag))], "");
            if let Some(sum) = &x.sha256 {
                a.headers
                    .push(("x-amz-checksum-sha256".into(), sum.clone()));
            }
            s.buckets
                .get_mut(&r.bucket)
                .unwrap()
                .insert(r.key.clone(), x);
            Ok(a)
        }
        "DeleteObject" => {
            if !r.h("if-match").is_empty()
                && let Some(e) = condition(r, o, now.as_ref())
            {
                return Err(e);
            }
            s.buckets.get_mut(&r.bucket).unwrap().remove(&r.key);
            Ok(resp(204, &[], ""))
        }
        "DeleteObjects" => {
            use base64::Engine as _;
            let theirs = base64::engine::general_purpose::STANDARD
                .decode(r.h("content-md5"))
                .unwrap_or_default();
            if theirs != md5(&r.body) {
                return Err(err(400, "InvalidDigest"));
            }
            let body = String::from_utf8(r.body.clone()).unwrap();
            let mut out = String::new();
            for part in body.split("<Key>").skip(1) {
                let k = part.split("</Key>").next().unwrap();
                let key = k
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&quot;", "\"")
                    .replace("&apos;", "'")
                    .replace("&#39;", "'")
                    .replace("&amp;", "&");
                if key.contains("locked") {
                    out.push_str(&format!(
                        "<Error><Key>{k}</Key><Code>AccessDenied</Code><Message>no</Message></Error>"
                    ));
                } else {
                    s.buckets.get_mut(&r.bucket).unwrap().remove(&key);
                    out.push_str(&format!("<Deleted><Key>{k}</Key></Deleted>"));
                }
            }
            Ok(xml(format!("<DeleteResult>{out}</DeleteResult>")))
        }
        "CopyObject" => {
            let mut x = copy_source(r, s)?;
            if let Some(e) = condition(r, o, now.as_ref()) {
                return Err(e);
            }
            // S3 drops storage class and encryption unless asked for, and the ETag of a multipart object changes.
            let own = |k: &str| k == "x-amz-storage-class" || k.starts_with(SSE);
            x.headers.retain(|k, _| !own(k));
            let asked = r.headers.iter().filter(|(k, _)| own(k));
            x.headers.extend(asked.map(|(k, v)| (k.clone(), v.clone())));
            x.etag = md5_hex(&x.data);
            let etag = quoted(&x.etag);
            s.buckets
                .get_mut(&r.bucket)
                .unwrap()
                .insert(r.key.clone(), x);
            Ok(xml(format!(
                "<CopyObjectResult><ETag>{}</ETag></CopyObjectResult>",
                esc(&etag)
            )))
        }
        "CreateMultipartUpload" => {
            s.next_upload += 1;
            let id = format!("upload+{}/=", s.next_upload);
            s.uploads.insert(
                id.clone(),
                Upload {
                    key: r.key.clone(),
                    headers: kept_headers(r),
                    sums: r.h("x-amz-checksum-algorithm") == "SHA256",
                    ..Upload::default()
                },
            );
            Ok(xml(format!(
                "<InitiateMultipartUploadResult><UploadId>{id}</UploadId></InitiateMultipartUploadResult>"
            )))
        }
        _ => {
            let id = r.param("uploadId").unwrap_or_default();
            let known = s.uploads.get(&id).is_some_and(|u| u.key == r.key);
            if !known {
                return Err(err(404, "NoSuchUpload"));
            }
            match r.op {
                "UploadPart" | "UploadPartCopy" => {
                    let part = if r.op == "UploadPart" {
                        received(r)?
                    } else {
                        let mut x = copy_source(r, s)?;
                        let range = r.h("x-amz-copy-source-range");
                        let (a, b) = range
                            .strip_prefix("bytes=")
                            .unwrap()
                            .split_once('-')
                            .unwrap();
                        let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
                        x.data = x.data[a..=b].to_vec();
                        x.etag = md5_hex(&x.data);
                        x
                    };
                    let etag = quoted(&part.etag);
                    let n = r.param("partNumber").unwrap().parse().unwrap();
                    s.uploads.get_mut(&id).unwrap().parts.insert(n, part);
                    if r.op == "UploadPart" {
                        Ok(resp(200, &[("etag", &etag)], ""))
                    } else {
                        Ok(xml(format!(
                            "<CopyPartResult><ETag>{}</ETag></CopyPartResult>",
                            esc(&etag)
                        )))
                    }
                }
                "ListParts" => Ok(xml("<ListPartsResult></ListPartsResult>".into())),
                "AbortMultipartUpload" => {
                    s.uploads.remove(&id);
                    Ok(resp(204, &[], ""))
                }
                "CompleteMultipartUpload" => {
                    if let Some(e) = condition(r, o, now.as_ref()) {
                        return Err(e);
                    }
                    let u = &s.uploads[&id];
                    let body = String::from_utf8(r.body.clone()).unwrap();
                    let field = |p: &str, t: &str| {
                        p.split_once(&format!("<{t}>"))
                            .and_then(|(_, x)| x.split_once(&format!("</{t}>")))
                            .map(|(v, _)| v.replace("&quot;", "\""))
                    };
                    let (mut data, mut md5s, mut n) = (Vec::new(), Vec::new(), 0u32);
                    for p in body.split("<Part>").skip(1) {
                        n += 1;
                        let part = u.parts.get(&n).ok_or_else(|| err(400, "InvalidPart"))?;
                        let ok = field(p, "PartNumber") == Some(n.to_string())
                            && field(p, "ETag") == Some(quoted(&part.etag))
                            && (!u.sums || field(p, "ChecksumSHA256") == part.sha256);
                        if !ok {
                            return Err(err(400, "InvalidPart"));
                        }
                        data.extend_from_slice(&part.data);
                        md5s.extend_from_slice(&md5(&part.data));
                    }
                    if n == 0 {
                        return Err(err(400, "MalformedXML"));
                    }
                    let u = s.uploads.remove(&id).unwrap();
                    let x = Obj {
                        data,
                        etag: format!("{}-{n}", md5_hex(&md5s)),
                        sha256: None,
                        headers: u.headers,
                    };
                    let etag = quoted(&x.etag);
                    s.buckets
                        .get_mut(&r.bucket)
                        .unwrap()
                        .insert(r.key.clone(), x);
                    Ok(xml(format!(
                        "\n  \n<CompleteMultipartUploadResult><ETag>{}</ETag></CompleteMultipartUploadResult>",
                        esc(&etag)
                    )))
                }
                _ => Err(err(405, "MethodNotAllowed")),
            }
        }
    }
}

fn list(r: &Req, o: &Opts, objects: &BTreeMap<String, Obj>) -> String {
    let prefix = r.param("prefix").unwrap_or_default();
    let max: usize = r.param("max-keys").unwrap().parse().unwrap();
    let after = r.param("continuation-token").unwrap_or_default();
    let grouped = r.param("delimiter").as_deref() == Some("/");
    let enc = |k: &str| {
        if o.encode_keys { encode(k) } else { esc(k) }
    };
    let mut entries = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for (k, x) in objects.iter().filter(|(k, _)| k.starts_with(&prefix)) {
        match k[prefix.len()..].split_once('/') {
            Some((folder, _)) if grouped => {
                let p = format!("{prefix}{folder}/");
                if seen.insert(p.clone()) {
                    let e = format!(
                        "<CommonPrefixes><Prefix>{}</Prefix></CommonPrefixes>",
                        enc(&p)
                    );
                    entries.insert(p, e);
                }
            }
            _ => {
                let class = x
                    .headers
                    .get("x-amz-storage-class")
                    .map_or("STANDARD", String::as_str);
                let e = format!(
                    "<Contents><Key>{}</Key><LastModified>2026-01-02T03:04:05.000Z</LastModified><ETag>&quot;{}&quot;</ETag><Size>{}</Size><StorageClass>{class}</StorageClass></Contents>",
                    enc(k),
                    x.etag,
                    x.data.len()
                );
                entries.insert(k.clone(), e);
            }
        }
    }
    let rest: Vec<_> = entries.into_iter().filter(|(k, _)| *k > after).collect();
    let n = rest.len().min(o.page).min(max);
    let more = rest.len() > n;
    let mut out = String::from(
        "<?xml version=\"1.0\"?><ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">",
    );
    if o.encode_keys {
        out.push_str("<EncodingType>url</EncodingType>");
    }
    out.push_str(&format!("<IsTruncated>{more}</IsTruncated>"));
    if more {
        out.push_str(&format!(
            "<NextContinuationToken>{}</NextContinuationToken>",
            esc(&rest[n - 1].0)
        ));
    }
    out.extend(rest.into_iter().take(n).map(|(_, e)| e));
    out.push_str("</ListBucketResult>");
    out
}

// -- Certificates.

pub fn self_signed(names: &[&str]) -> (CertificateDer<'static>, PrivateKeyDer<'static>) {
    let names: Vec<_> = names.iter().map(|s| s.to_string()).collect();
    let ck = rcgen::generate_simple_self_signed(names).unwrap();
    (
        ck.cert.der().clone(),
        PrivateKeyDer::Pkcs8(ck.signing_key.serialize_der().into()),
    )
}

/// A CA and a certificate for `names` signed by it.
pub fn ca_signed(
    names: &[&str],
) -> (
    CertificateDer<'static>,
    CertificateDer<'static>,
    PrivateKeyDer<'static>,
) {
    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
    let mut p = CertificateParams::new(Vec::<String>::new()).unwrap();
    p.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    p.distinguished_name
        .push(DnType::CommonName, "Mock test CA");
    let ca = CertifiedIssuer::self_signed(p, KeyPair::generate().unwrap()).unwrap();
    let key = KeyPair::generate().unwrap();
    let names: Vec<_> = names.iter().map(|s| s.to_string()).collect();
    let cert = CertificateParams::new(names)
        .unwrap()
        .signed_by(&key, &ca)
        .unwrap();
    (
        ca.der().clone(),
        cert.der().clone(),
        PrivateKeyDer::Pkcs8(key.serialize_der().into()),
    )
}

pub fn server_config(
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
) -> Arc<ServerConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Arc::new(
        ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .unwrap(),
    )
}
