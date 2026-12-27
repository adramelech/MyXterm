//! One HTTPS connection to one server: requests without a body, JSON answers of a limited size.

use crate::{At, Token, Trouble, shown};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::client::conn::http1;
use hyper::header::{
    ACCEPT, AUTHORIZATION, CONNECTION, HOST, HeaderValue, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY,
    SEC_WEBSOCKET_PROTOCOL, SEC_WEBSOCKET_VERSION, UPGRADE, USER_AGENT,
};
use hyper::http::request::Builder;
use hyper::upgrade::Upgraded;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use myxterm_tlstrust::{CertFailure, TlsTrust, describe_handshake_io_error};
use sha1::{Digest as _, Sha1};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::timeout;
use zeroize::Zeroizing;

const CONNECT: Duration = Duration::from_secs(8);
const ANSWER: Duration = Duration::from_secs(15);
/// The one question whose answer names everything the server has.
pub(crate) const LIST: &str = "/api2/json/cluster/resources";
/// Most bytes of its answer, and of every other one.
const MAX_LIST: usize = 16 * 1024 * 1024;
const MAX_ANSWER: usize = 512 * 1024;
const MAX_WORDS: usize = 300;
/// RFC 6455, 1.3.
const SEAL: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

struct NoBody;

impl Body for NoBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        Poll::Ready(None)
    }

    fn is_end_stream(&self) -> bool {
        true
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(0)
    }
}

/// What a server makes of a client's key.
pub(crate) fn seal(key: &str) -> String {
    BASE64.encode(Sha1::digest(format!("{key}{SEAL}")))
}

pub(crate) struct Link<'a> {
    at: &'a At,
    token: &'a Token,
    send: Option<http1::SendRequest<NoBody>>,
}

pub(crate) struct Answer {
    pub status: StatusCode,
    pub body: Vec<u8>,
}

/// Runs `work` to its end on this thread.
pub(crate) fn block<T>(work: impl Future<Output = Result<T, Trouble>>) -> Result<T, Trouble> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Trouble::NoServer(e.to_string()))?
        .block_on(work)
}

impl<'a> Link<'a> {
    pub fn new(at: &'a At, token: &'a Token) -> Link<'a> {
        Link {
            at,
            token,
            send: None,
        }
    }

    /// Asks. A kept connection that the server closed meanwhile is opened once more: asking twice changes nothing.
    pub async fn get(&mut self, path: &str) -> Result<Answer, Trouble> {
        let kept = self.send.is_some();
        match self.ask(Method::GET, path).await {
            Err(Trouble::Unsure) if kept => self.ask(Method::GET, path).await,
            other => other,
        }
        .map_err(|t| match t {
            Trouble::Unsure => Trouble::NoServer("the connection was closed".into()),
            t => t,
        })
    }

    /// Has something done. Never sent twice: [`Trouble::Unsure`] when the answer is lost.
    pub async fn post(&mut self, path: &str) -> Result<Answer, Trouble> {
        // A connection of its own: one that the server is just closing would lose the answer.
        self.send = None;
        self.ask(Method::POST, path).await
    }

    async fn ask(&mut self, method: Method, path: &str) -> Result<Answer, Trouble> {
        let mut send = match self.send.take() {
            Some(s) => s,
            None => timeout(CONNECT, self.open())
                .await
                .map_err(|_| Trouble::NoServer("it doesn't answer".into()))??,
        };
        let request = self.request(method, path)?;
        let request = request.body(NoBody).map_err(|_| Trouble::NotUnderstood)?;
        let most = match path {
            LIST => MAX_LIST,
            _ => MAX_ANSWER,
        };
        let answer = async {
            let r = send.send_request(request).await.map_err(|e| {
                if e.is_parse() {
                    Trouble::NotUnderstood
                } else {
                    Trouble::Unsure
                }
            })?;
            let status = r.status();
            Ok(Answer {
                status,
                body: read(r.into_body(), most).await?,
            })
        };
        let answer = timeout(ANSWER, answer)
            .await
            .map_err(|_| Trouble::Unsure)??;
        if send.ready().await.is_ok() {
            self.send = Some(send);
        }
        Ok(answer)
    }

    /// Turns a connection of its own into a WebSocket (RFC 6455).
    pub async fn websocket(&mut self, path: &str) -> Result<TokioIo<Upgraded>, Trouble> {
        let mut key = [0; 16];
        getrandom::fill(&mut key).map_err(|e| Trouble::NoServer(e.to_string()))?;
        let key = BASE64.encode(key);
        let want = seal(&key);
        let request = (self.request(Method::GET, path)?)
            .header(CONNECTION, "Upgrade")
            .header(UPGRADE, "websocket")
            .header(SEC_WEBSOCKET_VERSION, "13")
            .header(SEC_WEBSOCKET_KEY, key)
            .header(SEC_WEBSOCKET_PROTOCOL, "binary")
            .body(NoBody)
            .map_err(|_| Trouble::NotUnderstood)?;
        let turned = async {
            let mut send = self.open().await?;
            let closed = |_| Trouble::NoServer("the connection was closed".into());
            let mut r = send.send_request(request).await.map_err(closed)?;
            if r.status() != StatusCode::SWITCHING_PROTOCOLS {
                let status = r.status();
                let body = read(r.into_body(), MAX_ANSWER).await?;
                let said = crate::proxmox::data::<serde_json::Value>(&Answer { status, body });
                return Err(said.err().unwrap_or(Trouble::NotUnderstood));
            }
            let seal = r.headers().get(SEC_WEBSOCKET_ACCEPT);
            if seal.is_none_or(|s| s.as_bytes() != want.as_bytes()) {
                return Err(Trouble::NotUnderstood);
            }
            let on = hyper::upgrade::on(&mut r).await.map_err(closed)?;
            Ok(TokioIo::new(on))
        };
        timeout(ANSWER, turned)
            .await
            .map_err(|_| Trouble::NoServer("it doesn't answer".into()))?
    }

    fn request(&self, method: Method, path: &str) -> Result<Builder, Trouble> {
        // The host was checked: letters, digits, '.', '-', or an address.
        let host = match self.at.host.contains(':') {
            true => format!("[{}]:{}", self.at.host, self.at.port),
            false => format!("{}:{}", self.at.host, self.at.port),
        };
        let words = Zeroizing::new(format!(
            "PVEAPIToken={}={}",
            self.token.id, *self.token.secret
        ));
        let mut pass = HeaderValue::from_str(&words).map_err(|_| Trouble::Token)?;
        pass.set_sensitive(true);
        Ok(Request::builder()
            .method(method)
            .uri(path)
            .header(HOST, host)
            .header(USER_AGENT, "MyXterm")
            .header(ACCEPT, "application/json")
            .header(AUTHORIZATION, pass))
    }

    async fn open(&self) -> Result<http1::SendRequest<NoBody>, Trouble> {
        let no = |e: std::io::Error| Trouble::NoServer(shown(&e.to_string(), MAX_WORDS));
        let tcp = match self.at.connect_to {
            Some(a) => TcpStream::connect(a).await,
            None => {
                let found = tokio::net::lookup_host((self.at.host.as_str(), self.at.port));
                connect(found.await.map_err(no)?.take(8).collect()).await
            }
        }
        .map_err(no)?;
        tcp.set_nodelay(true).map_err(no)?;
        let tls = TlsTrust::new(&self.at.host, &self.at.trust, self.at.pin)
            .map_err(|e| Trouble::NoServer(shown(&e.0, MAX_WORDS)))?;
        // The verifier runs inside the handshake: a refused certificate ends here, before the token is sent.
        let stream = tokio_rustls::TlsConnector::from(tls.config.clone())
            .connect(tls.name.clone(), tcp)
            .await
            .map_err(|e| {
                tls.handshake_failed();
                match tls.take_failure() {
                    Some(CertFailure::Untrusted(info)) => Trouble::Untrusted(Box::new(info)),
                    Some(CertFailure::Changed { pinned, presented }) => Trouble::Changed {
                        trusted: pinned,
                        now: Box::new(presented),
                    },
                    None => Trouble::NoServer(shown(&describe_handshake_io_error(&e), MAX_WORDS)),
                }
            })?;
        let (send, driver) = http1::Builder::new()
            .max_headers(100)
            .handshake(TokioIo::new(stream))
            .await
            .map_err(|_| Trouble::NotUnderstood)?;
        // It ends with the runtime of this call, or when `send` is dropped.
        tokio::spawn(driver.with_upgrades());
        Ok(send)
    }
}

/// The addresses one after another, a new one every quarter second: a silent one doesn't hold up the others.
async fn connect(addrs: Vec<SocketAddr>) -> std::io::Result<TcpStream> {
    let mut tries = tokio::task::JoinSet::new();
    for (i, a) in addrs.into_iter().enumerate() {
        tries.spawn(async move {
            tokio::time::sleep(Duration::from_millis(250) * i as u32).await;
            TcpStream::connect(a).await
        });
    }
    let mut last = std::io::Error::other("it has no address");
    while let Some(done) = tries.join_next().await {
        match done {
            Ok(Ok(s)) => return Ok(s),
            Ok(Err(e)) => last = e,
            Err(_) => {}
        }
    }
    Err(last)
}

async fn read(mut body: Incoming, most: usize) -> Result<Vec<u8>, Trouble> {
    let mut all = Vec::new();
    loop {
        let next = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await;
        match next {
            None => return Ok(all),
            Some(Err(_)) => return Err(Trouble::Unsure),
            Some(Ok(f)) => {
                if let Ok(data) = f.into_data() {
                    if all.len() + data.len() > most {
                        return Err(Trouble::NotUnderstood);
                    }
                    all.extend_from_slice(&data);
                }
            }
        }
    }
}
