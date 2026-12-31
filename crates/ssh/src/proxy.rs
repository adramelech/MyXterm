//! Proxies in front of the first hop (SSH-010): SOCKS5 (RFC 1928, username/password RFC 1929), HTTP CONNECT
//! (RFC 9110 §9.3.6, Basic auth RFC 7617) and a ProxyCommand given as an argv list (no shell).
//!
//! Every byte from a proxy is hostile: replies are read with exact lengths, HTTP response headers are capped at
//! [`MAX_HTTP_HEAD`], wrong versions and non-zero reserved bytes are refused, and the whole handshake runs under the
//! connection timeout. Domain names go to SOCKS5 as `ATYP=DOMAIN` (the proxy resolves them; no local DNS) unless the
//! target is an IP literal. Credentials are never logged or put in an error message; their wire buffers are wiped.

use crate::timeline::{Place, Reason, Recorder, StepKind};
use data_encoding::BASE64;
#[cfg(not(unix))]
use myxterm_spawn_lock::RunElsewhere as _;
use myxterm_spawn_lock::SpawnAlone as _;
use std::fmt;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use zeroize::Zeroizing;

/// HTTP CONNECT response headers larger than this are refused.
pub const MAX_HTTP_HEAD: usize = 16 * 1024;
/// RFC 1929 field limit (user name and password are each one length byte).
const MAX_RFC1929: usize = 255;
/// Upper bound for a ProxyCommand argv (elements and bytes per element).
pub const MAX_PROXY_ARGS: usize = 64;
pub const MAX_PROXY_ARG_LEN: usize = 4096;

/// Which protocol the proxy speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyKind {
    Socks5,
    Http,
}

impl ProxyKind {
    pub fn name(self) -> &'static str {
        match self {
            ProxyKind::Socks5 => "socks5",
            ProxyKind::Http => "http",
        }
    }

    pub fn parse(s: &str) -> Option<ProxyKind> {
        match s {
            "socks5" => Some(ProxyKind::Socks5),
            "http" => Some(ProxyKind::Http),
            _ => None,
        }
    }
}

/// The proxy password, being fetched (from the vault, possibly after a consent card in the pane).
pub type PasswordFuture =
    Pin<Box<dyn std::future::Future<Output = Result<Zeroizing<String>, String>> + Send>>;

/// Fetches the proxy password when the connection needs it. Called at most once per connection attempt, before the
/// connect timeout starts (a consent card or an OS keychain prompt may wait for the user).
pub type PasswordSource = Arc<dyn Fn() -> PasswordFuture + Send + Sync>;

/// Proxy sign-in: SOCKS5 username/password or HTTP Basic.
#[derive(Clone)]
pub struct ProxyAuth {
    pub username: String,
    pub password: PasswordSource,
    /// Called when the proxy refuses the password (RFC 1929 failure, HTTP 407 after Basic), so a stored secret is
    /// marked rejected and never re-sent automatically.
    pub on_rejected: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ProxyAuth {
    pub fn new(
        username: impl Into<String>,
        password: impl Fn() -> PasswordFuture + Send + Sync + 'static,
    ) -> ProxyAuth {
        ProxyAuth {
            username: username.into(),
            password: Arc::new(password),
            on_rejected: None,
        }
    }

    /// A password already in memory (tests, a password typed for this connection).
    pub fn fixed(username: impl Into<String>, password: Zeroizing<String>) -> ProxyAuth {
        ProxyAuth::new(username, move || {
            let p = password.clone();
            Box::pin(async move { Ok(p) })
        })
    }

    pub fn with_on_rejected(mut self, f: impl Fn() + Send + Sync + 'static) -> ProxyAuth {
        self.on_rejected = Some(Arc::new(f));
        self
    }
}

impl fmt::Debug for ProxyAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The user name is not secret but stays out of logs too; the password is never printed.
        f.debug_struct("ProxyAuth").finish_non_exhaustive()
    }
}

impl PartialEq for ProxyAuth {
    fn eq(&self, other: &Self) -> bool {
        self.username == other.username && Arc::ptr_eq(&self.password, &other.password)
    }
}
impl Eq for ProxyAuth {}

/// A SOCKS5 or HTTP proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyServer {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    pub auth: Option<ProxyAuth>,
}

/// How the first hop is reached when not by a direct TCP connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Proxy {
    Server(ProxyServer),
    /// A program whose stdin/stdout carry the SSH stream, run directly (never through a shell). `%h`, `%p`, `%r` and
    /// `%%` in its arguments become the first hop's host, port, user and a literal `%`.
    Command(Vec<String>),
}

impl Proxy {
    pub(crate) fn validate(&self) -> Result<(), String> {
        match self {
            Proxy::Server(s) => {
                if !valid_proxy_host(&s.host) {
                    return Err(format!("invalid proxy host {:?}", s.host));
                }
                if s.port == 0 {
                    return Err("proxy port 0".into());
                }
                if let Some(a) = &s.auth {
                    let u = &a.username;
                    if u.is_empty() || u.len() > MAX_RFC1929 || u.chars().any(char::is_control) {
                        return Err("invalid proxy user name".into());
                    }
                    if s.kind == ProxyKind::Http && u.contains(':') {
                        return Err("an HTTP proxy user name can't contain ':' (RFC 7617)".into());
                    }
                }
                Ok(())
            }
            Proxy::Command(argv) => validate_command(argv),
        }
    }
}

/// Host names a proxy may have: letters, digits and `. - _ :` (IPv6), not starting with `-`. The same set is safe
/// unquoted in every shell, which the system-OpenSSH `ProxyCommand` relies on.
pub fn valid_proxy_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && !h.starts_with('-')
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'))
}

/// ProxyCommand argv rules: 1–64 elements, no control characters, element 0 an absolute path or a bare program
/// name (never an option), and only the `%h %p %r %%` tokens.
pub fn validate_command(argv: &[String]) -> Result<(), String> {
    let Some(program) = argv.first() else {
        return Err("the proxy command is empty".into());
    };
    if argv.len() > MAX_PROXY_ARGS {
        return Err(format!(
            "the proxy command has more than {MAX_PROXY_ARGS} arguments"
        ));
    }
    for a in argv {
        if a.len() > MAX_PROXY_ARG_LEN {
            return Err("a proxy command argument is too long".into());
        }
        if a.chars().any(char::is_control) {
            return Err("the proxy command can't contain control characters".into());
        }
        check_tokens(a)?;
    }
    let bare = !program.is_empty()
        && program
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'));
    if program.starts_with('-') || !(bare || is_absolute_path(program)) {
        return Err(format!(
            "the proxy program must be an absolute path or a plain program name, not {program:?}"
        ));
    }
    Ok(())
}

/// `/x` on Unix; `C:\x`, `C:/x` or `\\server\x` on Windows. Checked the same everywhere so a saved session means
/// the same thing on every OS.
fn is_absolute_path(p: &str) -> bool {
    let b = p.as_bytes();
    p.starts_with('/')
        || p.starts_with(r"\\")
        || (b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && matches!(b[2], b'\\' | b'/'))
}

fn check_tokens(a: &str) -> Result<(), String> {
    let mut it = a.chars();
    while let Some(c) = it.next() {
        if c == '%' {
            match it.next() {
                Some('h' | 'p' | 'r' | '%') => {}
                Some(o) => {
                    return Err(format!(
                        "unknown token %{o} in the proxy command (use %h, %p, %r or %%)"
                    ));
                }
                None => return Err("a lone % ends a proxy command argument (use %%)".into()),
            }
        }
    }
    Ok(())
}

/// Replaces `%h %p %r %%` in each argument. The values are the hop's validated host, port and user.
pub fn expand_command(
    argv: &[String],
    host: &str,
    port: u16,
    user: &str,
) -> Result<Vec<String>, String> {
    validate_command(argv)?;
    Ok(argv
        .iter()
        .map(|a| {
            let mut out = String::with_capacity(a.len());
            let mut it = a.chars();
            while let Some(c) = it.next() {
                if c != '%' {
                    out.push(c);
                    continue;
                }
                match it.next() {
                    Some('h') => out.push_str(host),
                    Some('p') => out.push_str(&port.to_string()),
                    Some('r') => out.push_str(user),
                    _ => out.push('%'),
                }
            }
            out
        })
        .collect())
}

// ---------------------------------------------------------------------------------------------------------------------
// Handshake errors.

/// Why a proxy handshake failed. Never carries a credential; proxy text is sanitised and bounded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyError {
    Io(String),
    /// The proxy broke the protocol (wrong version, reserved bytes, oversized or malformed reply).
    Protocol(String),
    /// The proxy wants a sign-in we can't give (no credentials configured, or a method we don't support).
    AuthRequired(String),
    /// The proxy refused the credentials.
    AuthRejected,
    /// The proxy refused to connect to the target.
    Refused(String),
    /// Configuration problem (target name too long, password unavailable).
    Config(String),
}

impl fmt::Display for ProxyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProxyError::Io(m) => write!(f, "{m}"),
            ProxyError::Protocol(m) => write!(f, "protocol error: {m}"),
            ProxyError::AuthRequired(m) => write!(f, "{m}"),
            ProxyError::AuthRejected => f.write_str("the proxy rejected the user name or password"),
            ProxyError::Refused(m) => write!(f, "the proxy refused the connection: {m}"),
            ProxyError::Config(m) => write!(f, "{m}"),
        }
    }
}

impl From<std::io::Error> for ProxyError {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            ProxyError::Protocol("the proxy closed the connection during the handshake".into())
        } else {
            ProxyError::Io(e.to_string())
        }
    }
}

/// Printable, single-line, at most 128 characters: safe to show proxy-chosen text.
fn sanitize(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'))
        .take(128)
        .collect::<String>()
        .trim()
        .to_string()
}

// ---------------------------------------------------------------------------------------------------------------------
// SOCKS5 (sans-IO pieces).

pub mod socks5 {
    use super::*;

    pub const VERSION: u8 = 5;
    pub const NO_AUTH: u8 = 0x00;
    pub const USER_PASS: u8 = 0x02;
    pub const NO_ACCEPTABLE: u8 = 0xFF;

    /// The greeting: methods offered.
    pub fn greeting(with_auth: bool) -> Vec<u8> {
        if with_auth {
            vec![VERSION, 2, NO_AUTH, USER_PASS]
        } else {
            vec![VERSION, 1, NO_AUTH]
        }
    }

    /// The method the proxy chose, checked against what was offered.
    pub fn parse_method(reply: [u8; 2], offered_auth: bool) -> Result<u8, ProxyError> {
        if reply[0] != VERSION {
            return Err(ProxyError::Protocol(format!(
                "not a SOCKS5 proxy (version {})",
                reply[0]
            )));
        }
        match reply[1] {
            NO_AUTH => Ok(NO_AUTH),
            USER_PASS if offered_auth => Ok(USER_PASS),
            NO_ACCEPTABLE | USER_PASS => Err(ProxyError::AuthRequired(if offered_auth {
                "the SOCKS5 proxy accepts none of the offered sign-in methods".into()
            } else {
                "the SOCKS5 proxy requires a user name and password".into()
            })),
            m => Err(ProxyError::Protocol(format!(
                "the proxy chose method {m:#04x}, which was not offered"
            ))),
        }
    }

    /// RFC 1929 request. Wiped on drop.
    pub fn user_pass(user: &str, pass: &str) -> Result<Zeroizing<Vec<u8>>, ProxyError> {
        if user.is_empty() || user.len() > MAX_RFC1929 {
            return Err(ProxyError::Config(
                "the proxy user name must be 1–255 bytes".into(),
            ));
        }
        if pass.len() > MAX_RFC1929 {
            return Err(ProxyError::Config(
                "the proxy password must be at most 255 bytes".into(),
            ));
        }
        let mut v = Zeroizing::new(Vec::with_capacity(3 + user.len() + pass.len()));
        v.push(1);
        v.push(user.len() as u8);
        v.extend_from_slice(user.as_bytes());
        v.push(pass.len() as u8);
        v.extend_from_slice(pass.as_bytes());
        Ok(v)
    }

    pub fn parse_auth_reply(reply: [u8; 2]) -> Result<(), ProxyError> {
        if reply[0] != 1 {
            return Err(ProxyError::Protocol(format!(
                "bad sign-in reply version {}",
                reply[0]
            )));
        }
        if reply[1] != 0 {
            return Err(ProxyError::AuthRejected);
        }
        Ok(())
    }

    /// CONNECT request: IP literals as ATYP 1/4, everything else as ATYP 3 (the proxy resolves it).
    pub fn connect_request(host: &str, port: u16) -> Result<Vec<u8>, ProxyError> {
        let mut v = vec![VERSION, 1, 0];
        let bare = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        match bare.parse::<IpAddr>() {
            Ok(IpAddr::V4(a)) => {
                v.push(1);
                v.extend_from_slice(&a.octets());
            }
            Ok(IpAddr::V6(a)) => {
                v.push(4);
                v.extend_from_slice(&a.octets());
            }
            Err(_) => {
                if host.is_empty() || host.len() > 255 {
                    return Err(ProxyError::Config(
                        "the target host name is too long for SOCKS5 (max 255 bytes)".into(),
                    ));
                }
                v.push(3);
                v.push(host.len() as u8);
                v.extend_from_slice(host.as_bytes());
            }
        }
        v.extend_from_slice(&port.to_be_bytes());
        Ok(v)
    }

    fn reply_text(code: u8) -> &'static str {
        match code {
            1 => "general SOCKS server failure",
            2 => "connection not allowed by ruleset",
            3 => "network unreachable",
            4 => "host unreachable",
            5 => "connection refused",
            6 => "TTL expired",
            7 => "command not supported",
            8 => "address type not supported",
            _ => "unknown SOCKS5 error",
        }
    }

    /// The first 4 bytes of the CONNECT reply. Returns how many bytes of bound address + port follow; for ATYP 3 the
    /// caller reads the length byte first ([`None`]).
    pub fn parse_reply_head(head: [u8; 4]) -> Result<Option<usize>, ProxyError> {
        if head[0] != VERSION {
            return Err(ProxyError::Protocol(format!(
                "bad reply version {}",
                head[0]
            )));
        }
        if head[1] != 0 {
            return Err(ProxyError::Refused(format!(
                "{} (code {})",
                reply_text(head[1]),
                head[1]
            )));
        }
        if head[2] != 0 {
            return Err(ProxyError::Protocol(
                "non-zero reserved byte in reply".into(),
            ));
        }
        match head[3] {
            1 => Ok(Some(4 + 2)),
            4 => Ok(Some(16 + 2)),
            3 => Ok(None),
            t => Err(ProxyError::Protocol(format!(
                "unknown address type {t} in reply"
            ))),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// HTTP CONNECT (sans-IO pieces).

pub mod http {
    use super::*;

    /// `CONNECT host:port HTTP/1.1` with `Host` and, with credentials, `Proxy-Authorization: Basic`. Wiped on drop.
    pub fn request(
        host: &str,
        port: u16,
        creds: Option<(&str, &str)>,
    ) -> Result<Zeroizing<Vec<u8>>, ProxyError> {
        let authority = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        if authority.chars().any(|c| c.is_control() || c == ' ') {
            return Err(ProxyError::Config("invalid target host".into()));
        }
        // Exact capacity up front: a growing Vec would leave unwiped copies of the Basic header behind (R1 S3).
        let auth_len = creds.map_or(0, |(u, p)| 29 + (u.len() + 1 + p.len()).div_ceil(3) * 4);
        let mut v = Zeroizing::new(Vec::with_capacity(
            "CONNECT  HTTP/1.1\r\nHost: \r\n\r\n".len() + 2 * authority.len() + auth_len,
        ));
        v.extend_from_slice(
            format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n").as_bytes(),
        );
        if let Some((user, pass)) = creds {
            if user.contains(':') || user.chars().any(char::is_control) {
                return Err(ProxyError::Config("invalid proxy user name".into()));
            }
            if pass.chars().any(char::is_control) {
                return Err(ProxyError::Config(
                    "the proxy password can't contain control characters".into(),
                ));
            }
            let mut plain = Zeroizing::new(Vec::with_capacity(user.len() + 1 + pass.len()));
            plain.extend_from_slice(user.as_bytes());
            plain.push(b':');
            plain.extend_from_slice(pass.as_bytes());
            let enc = Zeroizing::new(BASE64.encode(&plain));
            v.extend_from_slice(b"Proxy-Authorization: Basic ");
            v.extend_from_slice(enc.as_bytes());
            v.extend_from_slice(b"\r\n");
        }
        v.extend_from_slice(b"\r\n");
        Ok(v)
    }

    /// Where the header block ends (index after the blank line), if it does.
    pub fn head_end(buf: &[u8]) -> Option<usize> {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            return Some(i + 4);
        }
        buf.windows(2).position(|w| w == b"\n\n").map(|i| i + 2)
    }

    /// Checks the status line: any 2xx means the tunnel is open (RFC 9110 §9.3.6).
    pub fn parse_response(head: &[u8], sent_auth: bool) -> Result<(), ProxyError> {
        let line_end = head.iter().position(|b| *b == b'\n').unwrap_or(head.len());
        let line = head[..line_end]
            .strip_suffix(b"\r")
            .unwrap_or(&head[..line_end]);
        let rest = line
            .strip_prefix(b"HTTP/1.1 ")
            .or_else(|| line.strip_prefix(b"HTTP/1.0 "))
            .ok_or_else(|| {
                ProxyError::Protocol(format!("not an HTTP response: {:?}", sanitize(line)))
            })?;
        if rest.len() < 3
            || !rest[..3].iter().all(u8::is_ascii_digit)
            || rest.get(3).is_some_and(|b| *b != b' ')
        {
            return Err(ProxyError::Protocol(format!(
                "bad HTTP status line: {:?}",
                sanitize(line)
            )));
        }
        let code = u16::from(rest[0] - b'0') * 100
            + u16::from(rest[1] - b'0') * 10
            + u16::from(rest[2] - b'0');
        let reason = sanitize(rest.get(4..).unwrap_or_default());
        match code {
            200..=299 => Ok(()),
            407 if sent_auth => Err(ProxyError::AuthRejected),
            407 => Err(ProxyError::AuthRequired(
                "the HTTP proxy requires a user name and password (407)".into(),
            )),
            _ => Err(ProxyError::Refused(
                format!("HTTP {code} {reason}").trim().to_string(),
            )),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Drivers.

/// Runs the proxy handshake on `s` so that afterwards it carries a byte stream to `host:port`. Reads exactly what the
/// protocol defines; nothing beyond the reply is consumed (the SSH server's first bytes stay in the stream).
pub async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
    kind: ProxyKind,
    host: &str,
    port: u16,
    creds: Option<(&str, &str)>,
) -> Result<(), ProxyError> {
    match kind {
        ProxyKind::Socks5 => {
            s.write_all(&socks5::greeting(creds.is_some())).await?;
            let mut r = [0u8; 2];
            s.read_exact(&mut r).await?;
            if socks5::parse_method(r, creds.is_some())? == socks5::USER_PASS {
                let (u, p) = creds.unwrap_or_default();
                s.write_all(&socks5::user_pass(u, p)?).await?;
                s.read_exact(&mut r).await?;
                socks5::parse_auth_reply(r)?;
            }
            s.write_all(&socks5::connect_request(host, port)?).await?;
            let mut head = [0u8; 4];
            s.read_exact(&mut head).await?;
            let rest = match socks5::parse_reply_head(head)? {
                Some(n) => n,
                None => {
                    let mut len = [0u8; 1];
                    s.read_exact(&mut len).await?;
                    usize::from(len[0]) + 2
                }
            };
            let mut skip = [0u8; 257];
            s.read_exact(&mut skip[..rest]).await?;
            s.flush().await?;
            Ok(())
        }
        ProxyKind::Http => {
            s.write_all(&http::request(host, port, creds)?).await?;
            s.flush().await?;
            // One byte at a time, so no byte after the header block is consumed; bounded by MAX_HTTP_HEAD.
            let mut head = Vec::with_capacity(512);
            let mut b = [0u8; 1];
            loop {
                if head.len() >= MAX_HTTP_HEAD {
                    return Err(ProxyError::Protocol(format!(
                        "response headers exceed {} KiB",
                        MAX_HTTP_HEAD / 1024
                    )));
                }
                s.read_exact(&mut b).await?;
                head.push(b[0]);
                if (b[0] == b'\n') && http::head_end(&head).is_some() {
                    break;
                }
            }
            http::parse_response(&head, creds.is_some())
        }
    }
}

/// The password first (it may wait for the user, so it is outside the timeout: R1 S2), then TCP to the proxy and the
/// handshake within `timeout`. A refused password is reported through [`ProxyAuth::on_rejected`].
pub(crate) async fn connect_via(
    p: &ProxyServer,
    host: &str,
    port: u16,
    timeout: Duration,
    rec: &Recorder,
) -> Result<tokio::net::TcpStream, ProxyError> {
    let asked = Instant::now();
    let password = match &p.auth {
        None => None,
        Some(a) => Some((a.password)().await.map_err(|e| {
            rec.enter(Place::Proxy, StepKind::Proxy);
            rec.fail(Reason::Local);
            ProxyError::Config(format!("the proxy password is unavailable: {e}"))
        })?),
    };
    let waited = asked.elapsed();
    let work = async {
        let mut tcp = crate::client::open_tcp(&p.host, p.port, rec, Place::Proxy)
            .await
            .map_err(|e| {
                rec.fail(Reason::of_io(&e));
                ProxyError::Io(format!("can't reach the proxy {}:{}: {e}", p.host, p.port))
            })?;
        let _ = tcp.set_nodelay(true);
        rec.enter(Place::Proxy, StepKind::Proxy);
        if password.is_some() {
            // Asked before the first step: the proxy needed it here.
            rec.add_waited(waited);
        }
        let creds = p
            .auth
            .as_ref()
            .zip(password.as_ref())
            .map(|(a, pw)| (a.username.as_str(), pw.as_str()));
        handshake(&mut tcp, p.kind, host, port, creds).await?;
        Ok(tcp)
    };
    let r = tokio::time::timeout(timeout, work).await.map_err(|_| {
        rec.fail(Reason::TimedOut);
        ProxyError::Io(format!("proxy handshake timed out after {timeout:?}"))
    })?;
    if let Err(e) = &r {
        rec.fail(match e {
            ProxyError::Io(_) => Reason::Network,
            ProxyError::Protocol(_) => Reason::Protocol,
            ProxyError::AuthRequired(_) | ProxyError::AuthRejected => Reason::ProxySignIn,
            ProxyError::Refused(_) => Reason::ProxyRefused,
            ProxyError::Config(_) => Reason::Local,
        });
    }
    if matches!(r, Err(ProxyError::AuthRejected))
        && let Some(f) = p.auth.as_ref().and_then(|a| a.on_rejected.as_ref())
    {
        f();
    }
    r
}

// ---------------------------------------------------------------------------------------------------------------------
// ProxyCommand child as a stream.

/// A ProxyCommand child: its stdout is read, its stdin written. Dropping it kills the child (REG-057) and reaps it
/// on the runtime.
pub(crate) struct ChildStream {
    child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    stdout: tokio::process::ChildStdout,
}

impl ChildStream {
    /// Starts `argv` directly (no shell): structured args, stdin/stdout piped, stderr discarded.
    pub(crate) fn spawn(argv: &[String]) -> std::io::Result<ChildStream> {
        let (program, args) = argv
            .split_first()
            .ok_or_else(|| std::io::Error::other("empty proxy command"))?;
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            // The launch-time Bitwarden session key never reaches a child (same list as
            // myxterm_vault::external::CHILD_ENV_BLANK; this crate has no vault dependency).
            .env_remove("BW_SESSION")
            .kill_on_drop(true);
        let mut child = cmd.spawn_alone()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("no stdout"))?;
        Ok(ChildStream {
            child,
            stdin,
            stdout,
        })
    }
}

impl Drop for ChildStream {
    fn drop(&mut self) {
        // kill_on_drop also does this; being explicit keeps the guarantee if the Child is ever moved out.
        let _ = self.child.start_kill();
    }
}

impl AsyncRead for ChildStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdout).poll_read(cx, buf)
    }
}

impl AsyncWrite for ChildStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.stdin).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdin).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.stdin).poll_shutdown(cx)
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// stdio relay: the system-OpenSSH engine's ProxyCommand (`myxterm --proxy-connect ...`).

/// `<socks5|http> <proxy-host> <proxy-port> <target-host> <target-port>`: connects through the proxy and relays
/// stdin/stdout until either side closes. No credentials (the built-in engine handles proxy passwords). Every value
/// is validated; nothing is passed to a shell. Returns the process exit code.
pub fn stdio_main(args: &[String]) -> i32 {
    match stdio_run(args, Duration::from_secs(30)) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("myxterm proxy: {e}");
            1
        }
    }
}

fn parse_port(s: &str, what: &str) -> Result<u16, String> {
    match s.parse::<u16>() {
        Ok(p) if p != 0 && s.chars().all(|c| c.is_ascii_digit()) => Ok(p),
        _ => Err(format!("invalid {what} port {s:?}")),
    }
}

fn stdio_run(args: &[String], timeout: Duration) -> Result<(), String> {
    let [kind, phost, pport, thost, tport] = args else {
        return Err(
            "usage: --proxy-connect <socks5|http> <proxy-host> <proxy-port> <host> <port>".into(),
        );
    };
    let kind = ProxyKind::parse(kind).ok_or_else(|| format!("unknown proxy type {kind:?}"))?;
    if !valid_proxy_host(phost) {
        return Err(format!("invalid proxy host {phost:?}"));
    }
    if !valid_exec_host(thost) {
        return Err(format!("invalid target host {thost:?}"));
    }
    let pport = parse_port(pport, "proxy")?;
    let tport = parse_port(tport, "target")?;
    let server = ProxyServer {
        kind,
        host: phost.clone(),
        port: pport,
        auth: None,
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let tcp = rt
        .block_on(connect_via(
            &server,
            thost,
            tport,
            timeout,
            &Recorder::off(),
        ))
        .map_err(|e| e.to_string())?;
    let sock = {
        let _g = rt.enter();
        let s = tcp.into_std().map_err(|e| e.to_string())?;
        s.set_nonblocking(false).map_err(|e| e.to_string())?;
        s
    };
    drop(rt);
    relay_stdio(sock).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------------------------------------------------
// `--proxy-exec`: the system-OpenSSH engine's user ProxyCommand without the user's shell (R1 B5).
//
// OpenSSH runs a ProxyCommand with `$SHELL -c "exec ..."`, and no single quoting scheme is right for every shell (csh
// and tcsh run history substitution inside single quotes; PowerShell, nushell and others quote differently). So user
// text never reaches the shell: the ProxyCommand is `<myxterm> --proxy-exec <hex argv> %h %p`, whose words are only
// `[0-9a-f]`, the quoted executable and two OpenSSH tokens, and the helper decodes the argv, fills in `%h %p` as
// literal values and starts the program directly (exec on Unix), like the built-in engine does.

/// 39 hex digits naming a proxy route (SHA-1 of the ProxyCommand string and destination), for a control socket name:
/// a proxied and a direct session never share an OpenSSH master. Not a security boundary on its own.
pub fn route_tag(route: &str) -> String {
    use sha1::Digest;
    let d = sha1::Sha1::digest(route.as_bytes());
    let mut hex = data_encoding::HEXLOWER.encode(&d);
    hex.truncate(39);
    hex
}

/// Upper bound for the hex-encoded argv (OpenSSH and the OS limit command lines; 32 KiB of arguments is plenty).
pub const MAX_EXEC_HEX: usize = 64 * 1024;

/// Hex of the NUL-separated argv (elements can't contain NUL: [`validate_command`] refuses control characters).
pub fn encode_argv(argv: &[String]) -> Result<String, String> {
    validate_command(argv)?;
    let hex = data_encoding::HEXLOWER.encode(argv.join("\0").as_bytes());
    if hex.len() > MAX_EXEC_HEX {
        return Err("the proxy command is too long".into());
    }
    Ok(hex)
}

/// The inverse of [`encode_argv`], validated again (the helper trusts nothing on its command line).
pub fn decode_argv(hex: &str) -> Result<Vec<String>, String> {
    if hex.len() > MAX_EXEC_HEX {
        return Err("the proxy command is too long".into());
    }
    let bytes = data_encoding::HEXLOWER
        .decode(hex.as_bytes())
        .map_err(|_| "the proxy command is not valid hex".to_string())?;
    let text =
        String::from_utf8(bytes).map_err(|_| "the proxy command is not valid text".to_string())?;
    let argv: Vec<String> = text.split('\0').map(str::to_string).collect();
    validate_command(&argv)?;
    Ok(argv)
}

/// Replaces `%r` with `user` (MyXterm knows the session's user; OpenSSH's `%r` would reach the shell unquoted) and
/// keeps `%h %p %%` for the helper.
pub fn fill_user(argv: &[String], user: &str) -> Result<Vec<String>, String> {
    validate_command(argv)?;
    if user.is_empty() || user.chars().any(|c| c.is_control() || c == '%') {
        return Err("invalid user name for %r".into());
    }
    Ok(argv
        .iter()
        .map(|a| {
            let mut out = String::with_capacity(a.len());
            let mut it = a.chars();
            while let Some(c) = it.next() {
                if c != '%' {
                    out.push(c);
                    continue;
                }
                match it.next() {
                    Some('r') => out.push_str(user),
                    Some(o) => {
                        out.push('%');
                        out.push(o);
                    }
                    None => out.push('%'),
                }
            }
            out
        })
        .collect())
}

/// Target names the helper accepts for `%h`: what MyXterm's own host check allows (letters, digits, `. - _ : %`).
fn valid_exec_host(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && !h.starts_with('-')
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '%'))
}

/// `<hex argv> <host> <port>`: decode, fill in `%h %p %%`, start the program with no shell. On Unix the helper
/// becomes the program (exec), so OpenSSH's own kill reaches it. Returns the exit code (only on failure on Unix).
pub fn exec_main(args: &[String]) -> i32 {
    match exec_run(args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("myxterm proxy: {e}");
            1
        }
    }
}

/// The argv the helper would start for `args` (tests; the same checks as [`exec_main`]).
pub fn exec_argv(args: &[String]) -> Result<Vec<String>, String> {
    let [hex, host, port] = args else {
        return Err("usage: --proxy-exec <hex argv> <host> <port>".into());
    };
    let argv = decode_argv(hex)?;
    if !valid_exec_host(host) {
        return Err(format!("invalid target host {host:?}"));
    }
    let port = parse_port(port, "target")?;
    argv.iter()
        .map(|a| {
            let mut out = String::with_capacity(a.len());
            let mut it = a.chars();
            while let Some(c) = it.next() {
                if c != '%' {
                    out.push(c);
                    continue;
                }
                match it.next() {
                    Some('h') => out.push_str(host),
                    Some('p') => out.push_str(&port.to_string()),
                    Some('%') => out.push('%'),
                    _ => return Err("unexpected token in the proxy command".to_string()),
                }
            }
            Ok(out)
        })
        .collect()
}

fn exec_run(args: &[String]) -> Result<i32, String> {
    let argv = exec_argv(args)?;
    let mut cmd = std::process::Command::new(&argv[0]);
    cmd.args(&argv[1..]).env_remove("BW_SESSION");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        myxterm_spawn_lock::may_become(&cmd).map_err(|e| e.to_string())?;
        let e = cmd.exec();
        Err(format!("can't start {:?}: {e}", argv[0]))
    }
    #[cfg(not(unix))]
    {
        let status = cmd
            .status_elsewhere()
            .map_err(|e| format!("can't start {:?}: {e}", argv[0]))?;
        Ok(status.code().unwrap_or(1))
    }
}

/// Copies stdin → socket on a thread and socket → stdout here, unbuffered (stdout's line buffering would hold
/// binary data). Ends when the socket closes or stdout breaks (ssh exited); stdin EOF half-closes the socket.
pub fn relay_stdio(sock: std::net::TcpStream) -> std::io::Result<()> {
    use std::io::{Read, Write};
    let mut up = sock.try_clone()?;
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if up.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            }
        }
        let _ = up.shutdown(std::net::Shutdown::Write);
    });
    let mut down = sock;
    let mut stdout = std::io::stdout().lock();
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        let n = match down.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        stdout.write_all(&buf[..n])?;
        stdout.flush()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[test]
    fn socks5_method_reply_is_checked() {
        assert_eq!(socks5::parse_method([5, 0], false), Ok(0));
        assert_eq!(socks5::parse_method([5, 2], true), Ok(2));
        assert!(matches!(
            socks5::parse_method([4, 0], false),
            Err(ProxyError::Protocol(_))
        ));
        assert!(matches!(
            socks5::parse_method([5, 0xFF], true),
            Err(ProxyError::AuthRequired(_))
        ));
        // A method we never offered (user/pass without credentials, GSSAPI) is refused.
        assert!(matches!(
            socks5::parse_method([5, 2], false),
            Err(ProxyError::AuthRequired(_))
        ));
        assert!(matches!(
            socks5::parse_method([5, 1], true),
            Err(ProxyError::Protocol(_))
        ));
    }

    #[test]
    fn socks5_auth_and_reply_heads_are_checked() {
        assert!(socks5::parse_auth_reply([1, 0]).is_ok());
        assert_eq!(
            socks5::parse_auth_reply([1, 1]),
            Err(ProxyError::AuthRejected)
        );
        assert!(matches!(
            socks5::parse_auth_reply([5, 0]),
            Err(ProxyError::Protocol(_))
        ));
        assert_eq!(socks5::parse_reply_head([5, 0, 0, 1]), Ok(Some(6)));
        assert_eq!(socks5::parse_reply_head([5, 0, 0, 4]), Ok(Some(18)));
        assert_eq!(socks5::parse_reply_head([5, 0, 0, 3]), Ok(None));
        assert!(matches!(
            socks5::parse_reply_head([4, 0, 0, 1]),
            Err(ProxyError::Protocol(_))
        ));
        assert!(
            matches!(
                socks5::parse_reply_head([5, 0, 1, 1]),
                Err(ProxyError::Protocol(_))
            ),
            "reserved byte"
        );
        assert!(matches!(
            socks5::parse_reply_head([5, 0, 0, 9]),
            Err(ProxyError::Protocol(_))
        ));
        match socks5::parse_reply_head([5, 5, 0, 1]) {
            Err(ProxyError::Refused(m)) => assert!(m.contains("connection refused"), "{m}"),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn socks5_targets_names_as_domain_and_ips_as_literals() {
        let r = socks5::connect_request("bastion.example", 22).unwrap();
        assert_eq!(&r[..5], &[5, 1, 0, 3, 15]);
        assert_eq!(&r[5..20], b"bastion.example");
        assert_eq!(&r[20..], &[0, 22]);
        assert_eq!(
            socks5::connect_request("10.0.0.1", 2222).unwrap(),
            vec![5, 1, 0, 1, 10, 0, 0, 1, 0x08, 0xAE]
        );
        let v6 = socks5::connect_request("2001:db8::1", 22).unwrap();
        assert_eq!(v6[3], 4);
        assert_eq!(v6.len(), 4 + 16 + 2);
        assert!(socks5::connect_request(&"a".repeat(256), 22).is_err());
        assert!(socks5::user_pass("", "x").is_err());
        assert!(socks5::user_pass("u", &"x".repeat(256)).is_err());
        assert_eq!(
            &*socks5::user_pass("u", "pw").unwrap(),
            &[1, 1, b'u', 2, b'p', b'w']
        );
    }

    #[test]
    fn http_request_and_status_lines() {
        let r = http::request("db.example", 22, None).unwrap();
        assert_eq!(
            &*r,
            b"CONNECT db.example:22 HTTP/1.1\r\nHost: db.example:22\r\n\r\n".as_slice()
        );
        let r = http::request("2001:db8::1", 22, Some(("ana", "s3cret"))).unwrap();
        assert_eq!(
            r.capacity(),
            r.len(),
            "exact capacity: no unwiped reallocation (R1 S3)"
        );
        let text = String::from_utf8(r.to_vec()).unwrap();
        assert!(
            text.starts_with("CONNECT [2001:db8::1]:22 HTTP/1.1\r\n"),
            "{text}"
        );
        assert!(
            text.contains("Proxy-Authorization: Basic YW5hOnMzY3JldA==\r\n"),
            "{text}"
        );
        assert!(http::request("h", 22, Some(("a:b", "x"))).is_err());
        assert!(http::request("h", 22, Some(("a", "x\r\nEvil: 1"))).is_err());

        assert!(
            http::parse_response(b"HTTP/1.1 200 Connection established\r\n\r\n", false).is_ok()
        );
        assert!(http::parse_response(b"HTTP/1.0 204\r\n\r\n", false).is_ok());
        assert_eq!(
            http::parse_response(b"HTTP/1.1 407 Proxy Auth\r\n\r\n", true),
            Err(ProxyError::AuthRejected)
        );
        assert!(matches!(
            http::parse_response(b"HTTP/1.1 407 x\r\n\r\n", false),
            Err(ProxyError::AuthRequired(_))
        ));
        match http::parse_response(b"HTTP/1.1 403 Forbidden\x1b[31m\r\n\r\n", false) {
            Err(ProxyError::Refused(m)) => {
                assert!(m.starts_with("HTTP 403 Forbidden"), "{m}");
                assert!(!m.contains('\x1b'), "escape sequences are stripped");
            }
            o => panic!("{o:?}"),
        }
        for bad in [
            &b"SSH-2.0-x\r\n\r\n"[..],
            b"HTTP/1.1 2x0 ok\r\n\r\n",
            b"HTTP/1.1 2000\r\n\r\n",
            b"HTTP/2 200\r\n\r\n",
            b"",
        ] {
            assert!(
                matches!(
                    http::parse_response(bad, false),
                    Err(ProxyError::Protocol(_))
                ),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn proxy_command_rules_and_tokens() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(validate_command(&v(&["aws", "ssm", "start-session", "--target", "%h"])).is_ok());
        assert!(validate_command(&v(&["/usr/bin/nc", "%h", "%p"])).is_ok());
        assert!(validate_command(&v(&[r"C:\Program Files\x.exe", "%h"])).is_ok());
        for bad in [
            v(&[]),
            v(&["-oProxyCommand=x"]),
            v(&["rel/path", "x"]),
            v(&["sh -c", "x"]),
            v(&["nc", "a\nb"]),
            v(&["nc", "%x"]),
            v(&["nc", "50%"]),
        ] {
            assert!(validate_command(&bad).is_err(), "{bad:?}");
        }
        let out = expand_command(
            &v(&["p", "%h:%p", "%r", "100%%", "$(id) `x`; y"]),
            "db",
            2222,
            "ops",
        )
        .unwrap();
        assert_eq!(out, v(&["p", "db:2222", "ops", "100%", "$(id) `x`; y"]));
    }

    #[test]
    fn proxy_host_rules() {
        assert!(valid_proxy_host("proxy.corp.example"));
        assert!(valid_proxy_host("2001:db8::1"));
        for bad in ["", "-x", "a b", "a;b", "$(id)", "a%h", "a'b", "a\nb"] {
            assert!(!valid_proxy_host(bad), "{bad:?}");
        }
    }

    /// Replays `reply` as the proxy and returns what the client sent plus the handshake result.
    async fn run(
        kind: ProxyKind,
        reply: Vec<u8>,
        creds: Option<(&str, &str)>,
    ) -> (Vec<u8>, Result<(), ProxyError>) {
        let (mut client, mut server) = duplex(64 * 1024);
        let feeder = tokio::spawn(async move {
            server.write_all(&reply).await.unwrap();
            let mut got = Vec::new();
            let _ = tokio::time::timeout(Duration::from_millis(200), server.read_to_end(&mut got))
                .await;
            got
        });
        let r = tokio::time::timeout(
            Duration::from_secs(2),
            handshake(&mut client, kind, "db.example", 22, creds),
        )
        .await
        .expect("handshake must not hang");
        drop(client);
        (feeder.await.unwrap(), r)
    }

    #[tokio::test]
    async fn socks5_handshake_consumes_exactly_the_reply() {
        let mut reply = vec![5, 0, 5, 0, 0, 3, 4];
        reply.extend_from_slice(b"bind");
        reply.extend_from_slice(&[0, 1]);
        reply.extend_from_slice(b"SSH-2.0-after");
        let (mut client, mut server) = duplex(1024);
        server.write_all(&reply).await.unwrap();
        handshake(&mut client, ProxyKind::Socks5, "db.example", 22, None)
            .await
            .unwrap();
        let mut rest = [0u8; 13];
        client.read_exact(&mut rest).await.unwrap();
        assert_eq!(
            &rest, b"SSH-2.0-after",
            "bytes after the reply stay in the stream"
        );
    }

    #[tokio::test]
    async fn hostile_socks5_replies_are_refused() {
        // Truncated reply: an error, never a hang.
        let (_, r) = run(ProxyKind::Socks5, vec![5, 0, 5, 0], None).await;
        assert!(matches!(r, Err(ProxyError::Protocol(_))), "{r:?}");
        let (_, r) = run(
            ProxyKind::Socks5,
            vec![5, 0, 5, 0, 7, 1, 0, 0, 0, 0, 0, 0],
            None,
        )
        .await;
        assert!(matches!(r, Err(ProxyError::Protocol(_))), "{r:?}");
        let (_, r) = run(ProxyKind::Socks5, vec![5, 2, 1, 1], Some(("u", "p"))).await;
        assert_eq!(r, Err(ProxyError::AuthRejected));
        let (sent, r) = run(
            ProxyKind::Socks5,
            vec![5, 2, 1, 0, 5, 0, 0, 1, 1, 2, 3, 4, 0, 22],
            Some(("ana", "pw")),
        )
        .await;
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(&sent[..4], &[5, 2, 0, 2]);
        assert_eq!(&sent[4..11], &[1, 3, b'a', b'n', b'a', 2, b'p']);
    }

    #[tokio::test]
    async fn hostile_http_replies_are_refused() {
        // Endless headers: refused at the cap.
        let mut big = b"HTTP/1.1 200 OK\r\n".to_vec();
        big.extend(std::iter::repeat_n(b'a', MAX_HTTP_HEAD + 10));
        let (_, r) = run(ProxyKind::Http, big, None).await;
        assert!(
            matches!(&r, Err(ProxyError::Protocol(m)) if m.contains("16 KiB")),
            "{r:?}"
        );
        let (_, r) = run(ProxyKind::Http, b"HTTP/1.1 200 OK\r\n".to_vec(), None).await;
        assert!(
            matches!(r, Err(ProxyError::Protocol(_))),
            "EOF mid-headers: {r:?}"
        );
        let (_, r) = run(
            ProxyKind::Http,
            b"HTTP/1.1 502 Bad Gateway\r\n\r\n".to_vec(),
            None,
        )
        .await;
        assert!(matches!(r, Err(ProxyError::Refused(_))), "{r:?}");

        let (mut client, mut server) = duplex(1024);
        server
            .write_all(b"HTTP/1.1 200 Connection established\r\nVia: x\r\n\r\nSSH-2.0-x")
            .await
            .unwrap();
        handshake(&mut client, ProxyKind::Http, "db.example", 22, None)
            .await
            .unwrap();
        let mut rest = [0u8; 9];
        client.read_exact(&mut rest).await.unwrap();
        assert_eq!(&rest, b"SSH-2.0-x");
    }

    #[test]
    fn auth_debug_never_shows_secrets() {
        let a = ProxyAuth::fixed("ana", Zeroizing::new("hunter2".into()));
        let s = format!("{a:?}");
        assert!(!s.contains("hunter2") && !s.contains("ana"), "{s}");
        let e = ProxyError::AuthRejected.to_string();
        assert!(!e.contains("hunter2"));
    }
}
