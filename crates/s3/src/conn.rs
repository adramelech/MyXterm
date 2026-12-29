//! Connections: TCP, TLS through `myxterm-tlstrust`, HTTP/1.1 through hyper.
//!
//! hyper splits a connection into a sender and a future that does the I/O, usually spawned as a task. Here the
//! operation that uses a connection polls that future itself, so there is **no task**: dropping an operation closes
//! its socket at once, and an idle client runs nothing. A finished connection is kept for the next request for a
//! short while; one that the server closed meanwhile is noticed when it is taken out again.

use crate::endpoint::{Security, Target};
use crate::error::Error;
use bytes::Bytes;
use hyper::HeaderMap;
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use myxterm_tlstrust::{CertFailure, CertPin, TlsTrust, Trust, describe_handshake_io_error};
use std::collections::HashMap;
use std::convert::Infallible;
use std::future::{Future, poll_fn};
use std::net::SocketAddr;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout, timeout_at};
use tokio_rustls::TlsConnector;

/// Response header limits: S3's are under 8 KiB (2 KiB of user metadata at most).
const MAX_HEADER_BYTES: usize = 32 * 1024;
const MAX_HEADERS: usize = 128;
/// hyper's read and write buffer per connection.
const MAX_BUFFER: usize = 128 * 1024;
/// A body goes to hyper in pieces of this size, so progress can be seen.
const PIECE: usize = 64 * 1024;
const MAX_IDLE_CONNECTIONS: usize = 4;
/// A kept connection older than this isn't tried again (servers close idle ones after 5 to 60 seconds).
const MAX_IDLE_AGE: Duration = Duration::from_secs(15);
/// One entry per bucket with virtual-host addressing.
const MAX_TLS_HOSTS: usize = 32;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing here leaves a half-changed value behind when it panics.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A request body: always whole in memory (one part at most), so it can be hashed first and sent again.
pub(crate) struct Payload {
    data: Bytes,
    sent: Arc<AtomicU64>,
}

impl Payload {
    /// `sent` counts the bytes handed to the connection.
    pub(crate) fn new(data: Bytes, sent: Arc<AtomicU64>) -> Payload {
        sent.store(0, Ordering::Relaxed);
        Payload { data, sent }
    }
}

impl Body for Payload {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        if self.data.is_empty() {
            return Poll::Ready(None);
        }
        let n = self.data.len().min(PIECE);
        let piece = self.data.split_to(n);
        self.sent.fetch_add(n as u64, Ordering::Relaxed);
        Poll::Ready(Some(Ok(Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        self.data.is_empty()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.data.len() as u64)
    }
}

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

type Driver = Pin<Box<dyn Future<Output = hyper::Result<()>> + Send>>;

/// How long one exchange may wait.
#[derive(Clone, Copy)]
pub(crate) struct Waits {
    /// No byte moved in either direction.
    pub stall: Duration,
    /// From the last byte of the request to the first of the answer.
    pub answer: Duration,
}

pub(crate) struct Conn {
    host: String,
    port: u16,
    send: http1::SendRequest<Payload>,
    /// `None` once the connection has ended.
    io: Option<Driver>,
}

impl Conn {
    fn poll_io(&mut self, cx: &mut Context<'_>) {
        if let Some(io) = &mut self.io
            && io.as_mut().poll(cx).is_ready()
        {
            // Dropped, not only finished: that resolves whatever still waits for it.
            self.io = None;
        }
    }

    /// Lets the connection do what it can without waiting, then says whether it can take a request.
    async fn is_usable(&mut self) -> bool {
        for _ in 0..2 {
            poll_fn(|cx| {
                self.poll_io(cx);
                Poll::Ready(())
            })
            .await;
        }
        self.io.is_some() && self.send.is_ready()
    }

    /// Sends one request and waits for the head of the answer.
    pub(crate) async fn exchange(
        mut self,
        req: hyper::Request<Payload>,
        sent: &AtomicU64,
        waits: Waits,
    ) -> Result<Response, Error> {
        let len = req.body().data.len() as u64;
        let mut answer = pin!(self.send.send_request(req));
        let mut before = 0;
        let resp = loop {
            let step = poll_fn(|cx| {
                self.poll_io(cx);
                answer.as_mut().poll(cx)
            });
            let wait = if sent.load(Ordering::Relaxed) < len {
                waits.stall
            } else {
                waits.answer
            };
            match timeout(wait, step).await {
                Ok(r) => break r.map_err(|e| http_error(&e))?,
                Err(_) => {
                    let now = sent.load(Ordering::Relaxed);
                    if now == before {
                        return Err(Error::Timeout("waiting for the server"));
                    }
                    before = now;
                }
            }
        };
        let (head, body) = resp.into_parts();
        Ok(Response {
            status: head.status.as_u16(),
            headers: head.headers,
            body,
            conn: self,
            stall: waits.stall,
        })
    }
}

/// An answer whose body is still on the connection. Dropping it closes the connection.
pub(crate) struct Response {
    pub status: u16,
    pub headers: HeaderMap,
    body: Incoming,
    conn: Conn,
    stall: Duration,
}

impl Response {
    /// The next bytes of the body, `None` at its proper end. A body cut off before its announced length is an error.
    pub(crate) async fn chunk(&mut self) -> Result<Option<Bytes>, Error> {
        loop {
            let next = poll_fn(|cx| {
                self.conn.poll_io(cx);
                Pin::new(&mut self.body).poll_frame(cx)
            });
            let frame = timeout(self.stall, next)
                .await
                .map_err(|_| Error::Timeout("waiting for data"))?;
            match frame {
                None => return Ok(None),
                Some(Err(e)) => return Err(http_error(&e)),
                Some(Ok(f)) => {
                    if let Ok(data) = f.into_data()
                        && !data.is_empty()
                    {
                        return Ok(Some(data));
                    }
                }
            }
        }
    }

    /// The whole body, at most `cap` bytes and `within` this time (a server that drips bytes can't hold us).
    pub(crate) async fn read_all(
        &mut self,
        cap: usize,
        within: Duration,
    ) -> Result<Vec<u8>, Error> {
        let end = Instant::now() + within;
        let mut out = Vec::new();
        while let Some(piece) = timeout_at(end, self.chunk())
            .await
            .map_err(|_| Error::Timeout("reading the server's answer"))??
        {
            if out.len() + piece.len() > cap {
                return Err(Error::ResponseTooLarge("the body"));
            }
            out.extend_from_slice(&piece);
        }
        Ok(out)
    }
}

fn http_error(e: &hyper::Error) -> Error {
    if e.is_parse() {
        // hyper's client doesn't tell the two apart.
        return Error::Protocol("it isn't HTTP/1.1, or its header is too large");
    }
    let io = std::error::Error::source(e).and_then(|s| s.downcast_ref::<std::io::Error>());
    match io {
        Some(io) => Error::Io(io.to_string()),
        None => Error::Io("the server closed the connection".into()),
    }
}

/// Opens connections to the endpoint and keeps a few finished ones.
pub(crate) struct Connector {
    pub security: Security,
    pub trust: Trust,
    /// Only ever for the endpoint's own host and port ([`crate::Client::new`] refuses anything else).
    pub pin: Option<CertPin>,
    pub connect_timeout: Duration,
    pub tcp_keepalive: Duration,
    /// Connect here instead of resolving the host (an SSH tunnel's local end, tests). The certificate and the `Host`
    /// header stay those of the endpoint.
    pub connect_to: Option<SocketAddr>,
    tls: Mutex<HashMap<String, Arc<tokio::sync::Mutex<TlsTrust>>>>,
    idle: Mutex<Vec<(Instant, Conn)>>,
}

impl Connector {
    pub(crate) fn new(
        security: Security,
        trust: Trust,
        pin: Option<CertPin>,
        connect_timeout: Duration,
        tcp_keepalive: Duration,
        connect_to: Option<SocketAddr>,
    ) -> Connector {
        Connector {
            security,
            trust,
            pin,
            connect_timeout,
            tcp_keepalive,
            connect_to,
            tls: Mutex::default(),
            idle: Mutex::default(),
        }
    }

    /// A kept connection to `t`, if one still works.
    pub(crate) async fn reuse(&self, t: &Target) -> Option<Conn> {
        loop {
            let mut conn = {
                let mut idle = lock(&self.idle);
                idle.retain(|(since, _)| since.elapsed() < MAX_IDLE_AGE);
                let at = idle
                    .iter()
                    .rposition(|(_, c)| c.port == t.port && c.host == t.host)?;
                idle.remove(at).1
            };
            if conn.is_usable().await {
                return Some(conn);
            }
        }
    }

    /// Takes back the connection of an answer that was read to its end.
    pub(crate) async fn give_back(&self, resp: Response) {
        let mut conn = resp.conn;
        if conn.is_usable().await {
            let mut idle = lock(&self.idle);
            if idle.len() >= MAX_IDLE_CONNECTIONS {
                idle.remove(0);
            }
            idle.push((Instant::now(), conn));
        }
    }

    pub(crate) fn close_idle(&self) {
        lock(&self.idle).clear();
    }

    pub(crate) async fn open(&self, t: &Target) -> Result<Conn, Error> {
        let tcp = match self.connect_to {
            Some(addr) => connect_any(vec![addr], self.connect_timeout).await,
            None => {
                let lookup = tokio::net::lookup_host((t.host.as_str(), t.port));
                let addrs = timeout(self.connect_timeout, lookup)
                    .await
                    .map_err(|_| Error::Timeout("looking up the server's name"))?
                    .map_err(|e| Error::Connect(format!("{}: {e}", t.host)))?;
                connect_any(addrs.collect(), self.connect_timeout).await
            }
        }
        .map_err(|e| {
            let why = e.map_or_else(|| "it has no address".to_string(), |e| e.to_string());
            Error::Connect(format!("{}:{}: {why}", t.host, t.port))
        })?;
        let io = |e: std::io::Error| Error::Io(e.to_string());
        tcp.set_nodelay(true).map_err(io)?;
        // The OS notices a dead peer; this crate has no timer of its own on an idle connection.
        let ka = socket2::TcpKeepalive::new().with_time(self.tcp_keepalive);
        socket2::SockRef::from(&tcp)
            .set_tcp_keepalive(&ka)
            .map_err(io)?;

        let stream: Box<dyn Stream> = match self.security {
            Security::Unencrypted => Box::new(tcp),
            Security::Tls => Box::new(self.handshake(&t.host, t.port, tcp).await?),
        };
        let (send, driver) = http1::Builder::new()
            .max_headers(MAX_HEADERS)
            .max_header_size(MAX_HEADER_BYTES)
            .max_buf_size(MAX_BUFFER)
            .handshake::<_, Payload>(TokioIo::new(stream))
            .await
            .map_err(|e| http_error(&e))?;
        Ok(Conn {
            host: t.host.clone(),
            port: t.port,
            send,
            io: Some(Box::pin(driver)),
        })
    }

    /// The verifier runs inside the handshake: a refused certificate ends the connection before any request byte.
    async fn handshake(
        &self,
        host: &str,
        port: u16,
        tcp: TcpStream,
    ) -> Result<tokio_rustls::client::TlsStream<TcpStream>, Error> {
        let ctx = {
            let mut map = lock(&self.tls);
            match map.get(host) {
                Some(c) => Arc::clone(c),
                None => {
                    let t =
                        TlsTrust::new(host, &self.trust, self.pin).map_err(|e| Error::Tls(e.0))?;
                    let c = Arc::new(tokio::sync::Mutex::new(t));
                    if map.len() >= MAX_TLS_HOSTS {
                        map.clear();
                    }
                    map.insert(host.to_string(), Arc::clone(&c));
                    c
                }
            }
        };
        // One handshake per host at a time: the verifier keeps the reason of the last refusal.
        let trust = ctx.lock().await;
        let connector = TlsConnector::from(Arc::clone(&trust.config));
        timeout(
            self.connect_timeout,
            connector.connect(trust.name.clone(), tcp),
        )
        .await
        .map_err(|_| Error::Timeout("in the TLS handshake"))?
        .map_err(|e| {
            trust.handshake_failed();
            match trust.take_failure() {
                Some(CertFailure::Untrusted(info)) => Error::UntrustedCertificate {
                    host: host.to_string(),
                    info: Box::new(info),
                },
                Some(CertFailure::Changed { pinned, presented }) => Error::CertificateChanged {
                    host: host.to_string(),
                    port,
                    pinned,
                    presented: Box::new(presented),
                },
                None => Error::Tls(describe_handshake_io_error(&e)),
            }
        })
    }
}

/// How long a connection attempt may run before the next address is tried beside it.
const CONNECTION_ATTEMPT_DELAY: Duration = Duration::from_millis(250);

/// Staggered connect (RFC 8305) in the resolver's order: a silent address costs a quarter second. The same approach
/// as `myxterm-ftp`'s, to be shared once that crate's branch is merged (ADR-0017).
async fn connect_any(
    addrs: Vec<SocketAddr>,
    per_addr: Duration,
) -> Result<TcpStream, Option<std::io::Error>> {
    let mut left = addrs.into_iter().take(16);
    let mut more = true;
    let mut pending = tokio::task::JoinSet::new();
    let mut last = None;
    loop {
        match left.next() {
            Some(addr) => {
                pending.spawn(async move {
                    timeout(per_addr, TcpStream::connect(addr))
                        .await
                        .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()))
                });
            }
            None => more = false,
        }
        tokio::select! {
            done = pending.join_next() => match done {
                // Dropping `pending` ends the attempts still running.
                Some(Ok(Ok(stream))) => return Ok(stream),
                Some(Ok(Err(e))) => last = Some(e),
                Some(Err(e)) => last = Some(std::io::Error::other(e)),
                None => return Err(last),
            },
            () = tokio::time::sleep(CONNECTION_ATTEMPT_DELAY), if more => {}
        }
    }
}
