//! The HTTP/1.1 part of a gateway's connection: the upgrade request, and a bounded reader for the answer.
//!
//! Nothing here follows a redirection, keeps a cookie or decodes a body: a body is only skipped, to use the connection again
//! for the next step of the NTLM sign-in.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use tokio::io::{AsyncRead, AsyncReadExt as _};

const MAX_HEAD: usize = 16 << 10;
const MAX_HEADERS: usize = 64;
/// Bytes of an error page that are skipped to keep the connection; with more it is dialled again.
const MAX_BODY: usize = 64 << 10;

/// Longest name of a sign-in method that is shown.
const MAX_SCHEME: usize = 32;

/// The path of the HTTP transport (MS-TSGU 2.2.3.1.1).
const PATH: &str = "/remoteDesktopGateway/";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// MS-TSGU's own method for the outgoing channel, which WebSocket shares.
    RdgOut,
    /// What RFC 6455 says; some servers in front of a gateway take only this.
    Get,
}

/// How a gateway says it takes sign-ins, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    Ntlm,
    /// NTLM tokens are taken under this name too, unless the gateway is Kerberos-only.
    Negotiate,
}

impl Scheme {
    fn name(self) -> &'static str {
        match self {
            Scheme::Ntlm => "NTLM",
            Scheme::Negotiate => "Negotiate",
        }
    }
}

/// What stays the same in all requests of one connection attempt.
pub struct Identity {
    /// The Host header.
    pub host: String,
    /// The WebSocket key, base64.
    key: String,
    connection_id: String,
}

impl Identity {
    /// `random`: 32 fresh random bytes.
    pub fn new(host: &str, port: u16, random: [u8; 32]) -> Identity {
        let host = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        let mut id = [0; 16];
        id.copy_from_slice(&random[16..]);
        // RFC 4122 version 4.
        id[6] = id[6] & 0x0F | 0x40;
        id[8] = id[8] & 0x3F | 0x80;
        let hex: String = id.iter().map(|b| format!("{b:02X}")).collect();
        Identity {
            host: if port == 443 {
                host
            } else {
                format!("{host}:{port}")
            },
            key: BASE64.encode(&random[..16]),
            connection_id: format!(
                "{{{}-{}-{}-{}-{}}}",
                &hex[..8],
                &hex[8..12],
                &hex[12..16],
                &hex[16..20],
                &hex[20..]
            ),
        }
    }

    /// The upgrade request, with a sign-in token once there is one.
    pub fn request(&self, method: Method, auth: Option<(Scheme, &[u8])>) -> Vec<u8> {
        let method = match method {
            Method::RdgOut => "RDG_OUT_DATA",
            Method::Get => "GET",
        };
        let mut r = format!(
            "{method} {PATH} HTTP/1.1\r\n\
             Host: {}\r\n\
             Accept: */*\r\n\
             Cache-Control: no-cache\r\n\
             Pragma: no-cache\r\n\
             User-Agent: MS-RDGateway/1.0\r\n\
             RDG-Connection-Id: {}\r\n\
             Connection: Upgrade\r\n\
             Upgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: {}\r\n",
            self.host, self.connection_id, self.key
        );
        if let Some((scheme, token)) = auth {
            r.push_str(&format!(
                "Authorization: {} {}\r\n",
                scheme.name(),
                BASE64.encode(token)
            ));
        }
        r.push_str("\r\n");
        r.into_bytes()
    }

    /// RFC 6455 4.1: a "101" is a WebSocket for this request only with the right upgrade headers and the answer to its key.
    pub fn accepted(&self, r: &Response) -> bool {
        let mut data = self.key.clone().into_bytes();
        data.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
        let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA1_FOR_LEGACY_USE_ONLY, &data);
        r.status == 101
            && r.has_token("upgrade", "websocket")
            && r.has_token("connection", "upgrade")
            && r.values("sec-websocket-accept")
                .eq([BASE64.encode(digest)])
            // Neither was asked for.
            && r.values("sec-websocket-extensions").next().is_none()
            && r.values("sec-websocket-protocol").next().is_none()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    headers: Vec<(String, String)>,
}

impl Response {
    fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers
            .iter()
            .filter(move |(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn has_token(&self, name: &str, token: &str) -> bool {
        self.values(name)
            .flat_map(|v| v.split(','))
            .any(|t| t.trim().eq_ignore_ascii_case(token))
    }

    /// The sign-in methods the gateway offers, by name (for the text of a refusal).
    pub fn schemes(&self) -> Vec<String> {
        self.values("www-authenticate")
            .flat_map(|v| v.split(','))
            .filter_map(|p| p.split_whitespace().next())
            // Not a parameter such as `realm="x"` after a comma.
            .filter(|s| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            // Only ASCII is left. It goes into a card's text.
            .map(|s| s[..s.len().min(MAX_SCHEME)].to_string())
            .take(8)
            .collect()
    }

    pub fn scheme(&self) -> Option<Scheme> {
        let offered = self.schemes();
        [Scheme::Ntlm, Scheme::Negotiate]
            .into_iter()
            .find(|s| offered.iter().any(|o| o.eq_ignore_ascii_case(s.name())))
    }

    /// The gateway's token in the running sign-in.
    pub fn token(&self, scheme: Scheme) -> Option<Vec<u8>> {
        self.values("www-authenticate")
            .flat_map(|v| v.split(','))
            .find_map(|v| {
                let mut words = v.split_whitespace();
                let (name, token) = (words.next()?, words.next()?);
                name.eq_ignore_ascii_case(scheme.name())
                    .then(|| BASE64.decode(token).ok())?
            })
            .filter(|t| !t.is_empty())
    }

    /// How the body ends.
    fn body(&self) -> Result<Body, Bad> {
        let chunked = self.has_token("transfer-encoding", "chunked");
        let mut lengths = self.values("content-length").map(str::trim);
        match (chunked, lengths.next(), lengths.next()) {
            (true, None, _) => Ok(Body::Chunked),
            (false, Some(n), None) if n.bytes().all(|b| b.is_ascii_digit()) => {
                n.parse().map(Body::Length).map_err(|_| BAD_LENGTH)
            }
            (false, None, _) if self.values("transfer-encoding").next().is_none() => {
                Ok(Body::UntilClose)
            }
            // Two lengths, or a length and chunks: whatever follows can't be told apart.
            _ => Err(BAD_LENGTH),
        }
    }

    fn keeps_open(&self) -> bool {
        !self.has_token("connection", "close")
    }
}

const BAD_LENGTH: Bad = Bad("an answer's length makes no sense");

#[derive(Debug, PartialEq, Eq)]
enum Body {
    Length(usize),
    Chunked,
    UntilClose,
}

/// An answer that isn't HTTP as expected; why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bad(pub &'static str);

/// The status line and the headers, without the empty line.
pub fn parse(head: &[u8]) -> Result<Response, Bad> {
    let text = std::str::from_utf8(head)
        .ok()
        .filter(|t| {
            t.chars()
                .all(|c| !c.is_control() || matches!(c, '\r' | '\n' | '\t'))
        })
        .ok_or(Bad("an answer has characters no header has"))?;
    let mut lines = text.split("\r\n");
    let status = lines
        .next()
        .and_then(|l| l.strip_prefix("HTTP/1."))
        .and_then(|l| l.strip_prefix(['0', '1']))
        .and_then(|l| l.strip_prefix(' '))
        .and_then(|l| l.split(' ').next())
        .filter(|s| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse().ok())
        .filter(|s| *s >= 100)
        .ok_or(Bad("the answer isn't HTTP/1.1"))?;
    let mut headers = Vec::new();
    for line in lines {
        if headers.len() == MAX_HEADERS {
            return Err(Bad("an answer has too many headers"));
        }
        let (name, value) = line
            .split_once(':')
            .ok_or(Bad("an answer has a line that is no header"))?;
        // Also refuses the obsolete folded lines, and "Name : value".
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
        {
            return Err(Bad("an answer has a line that is no header"));
        }
        if value.contains(['\r', '\n']) {
            return Err(Bad("an answer has a broken line end"));
        }
        headers.push((name.to_ascii_lowercase(), value.trim().to_string()));
    }
    Ok(Response { status, headers })
}

#[derive(Debug)]
pub enum ReadError {
    /// The connection ended or broke.
    Io(std::io::Error),
    Bad(Bad),
}

impl From<std::io::Error> for ReadError {
    fn from(e: std::io::Error) -> Self {
        ReadError::Io(e)
    }
}

impl From<Bad> for ReadError {
    fn from(b: Bad) -> Self {
        ReadError::Bad(b)
    }
}

/// Reads one answer. `rest` holds what was read beyond the last one, and gets what is read beyond this one.
/// The flag says whether the connection can carry another request; the body is skipped then.
pub async fn read(
    io: &mut (impl AsyncRead + Unpin),
    rest: &mut Vec<u8>,
) -> Result<(Response, bool), ReadError> {
    let end = loop {
        if let Some(at) = rest.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        if rest.len() >= MAX_HEAD {
            return Err(Bad("an answer's headers are too long").into());
        }
        more(io, rest).await?;
    };
    if end > MAX_HEAD {
        return Err(Bad("an answer's headers are too long").into());
    }
    let r = parse(&rest[..end])?;
    rest.drain(..end + 4);
    if r.status < 200 {
        // 101: what follows is the WebSocket. Any other of these was not asked for.
        return Ok((r, true));
    }
    let reuse = r.keeps_open() && skip_body(io, rest, r.body()?).await?;
    Ok((r, reuse))
}

async fn more(io: &mut (impl AsyncRead + Unpin), to: &mut Vec<u8>) -> std::io::Result<()> {
    let mut buf = [0; 4096];
    let n = io.read(&mut buf).await?;
    if n == 0 {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    to.extend_from_slice(&buf[..n]);
    Ok(())
}

/// `false`: longer than worth skipping, or it ends with the connection.
async fn skip_body(
    io: &mut (impl AsyncRead + Unpin),
    rest: &mut Vec<u8>,
    body: Body,
) -> Result<bool, ReadError> {
    match body {
        Body::UntilClose => Ok(false),
        Body::Length(n) if n > MAX_BODY => Ok(false),
        Body::Length(n) => {
            while rest.len() < n {
                more(io, rest).await?;
            }
            rest.drain(..n);
            Ok(true)
        }
        Body::Chunked => {
            let mut left = MAX_BODY;
            loop {
                let size = chunk_line(io, rest).await?;
                let size = size.split(';').next().unwrap_or_default().trim();
                if size.is_empty() || size.len() > 8 || !size.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err(BAD_LENGTH.into());
                }
                let size = usize::from_str_radix(size, 16).map_err(|_| BAD_LENGTH)?;
                if size == 0 {
                    // Trailers, up to the empty line.
                    for _ in 0..MAX_HEADERS {
                        if chunk_line(io, rest).await?.is_empty() {
                            return Ok(true);
                        }
                    }
                    return Err(BAD_LENGTH.into());
                }
                match left.checked_sub(size) {
                    Some(n) => left = n,
                    None => return Ok(false),
                }
                while rest.len() < size + 2 {
                    more(io, rest).await?;
                }
                if &rest[size..size + 2] != b"\r\n" {
                    return Err(BAD_LENGTH.into());
                }
                rest.drain(..size + 2);
            }
        }
    }
}

async fn chunk_line(
    io: &mut (impl AsyncRead + Unpin),
    rest: &mut Vec<u8>,
) -> Result<String, ReadError> {
    loop {
        if let Some(at) = rest.windows(2).position(|w| w == b"\r\n") {
            let line = String::from_utf8_lossy(&rest[..at]).into_owned();
            rest.drain(..at + 2);
            return Ok(line);
        }
        if rest.len() > 1024 {
            return Err(BAD_LENGTH.into());
        }
        more(io, rest).await?;
    }
}
