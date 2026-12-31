//! RDP through a Remote Desktop Gateway (MS-TSGU, PROTO-106; docs/design/RDP_FOLDERS_GATEWAY.md section 11).
//!
//! The gateway is reached over HTTPS and a WebSocket. What comes out of [`connect`] is a [`Line`]: a stream to the computer
//! that the rest of the engine uses as if it were the socket. The computer's own TLS and sign-in run inside it, end to end:
//! a gateway sees the same as anyone on the way of a direct connection.
//!
//! Order, and what a bad gateway gets at each step:
//! 1. TLS with the gateway's own verifier and pin ([`dial`]). Refused: a card, not one byte of HTTP.
//! 2. One request without a sign-in, to learn what the gateway takes. No NTLM: the end, before a password is even read.
//! 3. The password, for this gateway only, and one NTLM exchange bound to the certificate (`tls-server-end-point`). A
//!    second "401" is a wrong password and is never tried again. Basic is never used.
//! 4. Handshake, tunnel (with the gateway's message, if any, to be accepted), authorisation (with its limits), channel.
//!
//! Left out on purpose: RPC over HTTP and HTTP without WebSocket, Kerberos, smart cards, cookies (Entra ID, MFA), health
//! checks (NAP), UDP. A gateway that needs one of them is refused by name.
//!
//! Tried with one real gateway, Windows Server 2022 (tests/real_gateway.rs).

pub mod http;
pub mod packet;
#[cfg(test)]
mod tests;
pub mod tunnel;
pub mod ws;

use crate::{Drain, Fail, Out, drain_early, engine_fail, new_nonce, socket};
use http::{Identity, Method, ReadError, Response};
use myxterm_helper::wire::Ring;
use myxterm_rdp::proto::{
    Command, ConnectRequest, Event, FailKind, FailPhase, GatewayLimits, GatewayRequest,
    MAX_CONSENT, SecretText, Stage,
};
use myxterm_tlstrust::{CertFailure, CertPin};
use packet::kind;
use sspi::{
    AuthIdentity, BufferType, ClientRequestFlags, CredentialUse, DataRepresentation, Ntlm,
    SecurityBuffer, Sspi as _, SspiImpl as _, Username,
};
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tunnel::{Ended, Tunnel};

/// One answer of the gateway.
const STEP_TIMEOUT: Duration = Duration::from_secs(30);
/// The gateway's own connection to the computer.
const CHANNEL_TIMEOUT: Duration = Duration::from_secs(60);
/// Reading the gateway's message.
pub const CONSENT_TIMEOUT: Duration = Duration::from_secs(300);
/// What all of this may take, the password included.
pub const TOTAL_TIMEOUT: Duration = Duration::from_secs(300 + 120 + 180);

/// What the gateway is told this computer is called.
const CLIENT_NAME: &str = "myxterm";

pub type GatewayTls = tokio_rustls::client::TlsStream<socket::Wire>;

/// The way to the computer.
pub enum Line {
    Direct(socket::Wire),
    Gateway(Box<Tunnel<GatewayTls>>),
    /// The app carries the bytes.
    Relay(crate::relay::RelayIo),
}

/// What carries a [`Line`]'s bytes, for whoever wants to know how much still waits there.
#[derive(Clone)]
pub enum Under {
    Socket(Arc<TcpStream>),
    Relay(Arc<Ring>),
}

/// Bytes of a relayed session that may be on their way to the server when folder data adds to them. As little as the
/// socket's limit (`socket::limit`): a key press waits behind them.
const RELAY_WAITING: u32 = 4 << 10;

impl Under {
    /// Keeps the backlog small. The relay's is counted anyway.
    pub fn limit(&self) {
        if let Under::Socket(tcp) = self {
            socket::limit(tcp);
        }
    }

    /// Resolves when more can go without a backlog.
    pub async fn room(&self) {
        match self {
            Under::Socket(tcp) => socket::room(tcp).await,
            Under::Relay(ring) => ring.room(RELAY_WAITING).await,
        }
    }
}

impl Line {
    pub fn under(&self) -> Under {
        match self {
            Line::Direct(w) => Under::Socket(w.0.clone()),
            Line::Gateway(t) => Under::Socket(t.get_ref().get_ref().0.0.clone()),
            Line::Relay(r) => Under::Relay(r.ring.clone()),
        }
    }

    /// This computer's address on the line, which RDP tells the other one.
    pub fn client_addr(&self) -> io::Result<std::net::SocketAddr> {
        match self.under() {
            Under::Socket(tcp) => tcp.local_addr(),
            Under::Relay(_) => Ok(([127, 0, 0, 1], 0).into()),
        }
    }

    /// Why the gateway ended the line, when it did: the kind for the card, and the text.
    pub fn gateway_end(&self) -> Option<(FailKind, String)> {
        let Line::Gateway(t) = self else {
            return None;
        };
        match t.ended()? {
            Ended::Normal => None,
            Ended::Lost(m) => Some((
                FailKind::Network,
                format!("the connection to the gateway broke: {m}"),
            )),
            Ended::Closed(code) => Some((FailKind::GatewayEnded, closed_text(*code))),
            Ended::Broken(m) => Some((
                FailKind::Protocol,
                format!("the gateway sent something invalid: {m}"),
            )),
        }
    }
}

impl AsyncRead for Line {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Line::Direct(w) => Pin::new(w).poll_read(cx, buf),
            Line::Gateway(t) => Pin::new(t).poll_read(cx, buf),
            Line::Relay(r) => Pin::new(r).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Line {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Line::Direct(w) => Pin::new(w).poll_write(cx, data),
            Line::Gateway(t) => Pin::new(t).poll_write(cx, data),
            Line::Relay(r) => Pin::new(r).poll_write(cx, data),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Line::Direct(w) => Pin::new(w).poll_flush(cx),
            Line::Gateway(t) => Pin::new(t).poll_flush(cx),
            Line::Relay(r) => Pin::new(r).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Line::Direct(w) => Pin::new(w).poll_shutdown(cx),
            Line::Gateway(t) => Pin::new(t).poll_shutdown(cx),
            Line::Relay(r) => Pin::new(r).poll_shutdown(cx),
        }
    }
}

fn fail(kind: FailKind, text: impl Into<String>) -> Fail {
    (kind, FailPhase::Gateway, text.into())
}

/// The name of a gateway or computer as it may go into an HTTP header or a packet.
pub fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 255
        && !host.starts_with('-')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._:%".contains(&b))
}

/// The certificate the gateway showed is refused: the card for it (already typed), and the end.
enum Dialed {
    Tls(Box<GatewayTls>, Vec<u8>),
    Refused(Event),
}

/// TLS over `tcp`. The verifier runs inside the handshake: on a refusal not one byte more is written.
async fn dial(tcp: TcpStream, host: &str, pin: Option<[u8; 32]>) -> Result<Dialed, Fail> {
    let trust = crate::tls_trust(host, pin.map(CertPin)).map_err(|e| fail(FailKind::Tls, e.0))?;
    let tls = tokio_rustls::TlsConnector::from(trust.config.clone())
        .connect(trust.name.clone(), crate::wire(tcp));
    match within(STEP_TIMEOUT, tls).await? {
        Ok(tls) => {
            let cert = trust
                .accepted_certificate()
                .ok_or_else(|| fail(FailKind::Tls, "no gateway certificate"))?;
            Ok(Dialed::Tls(Box::new(tls), cert))
        }
        Err(e) => {
            trust.handshake_failed();
            match trust.take_failure() {
                Some(CertFailure::Untrusted(info)) => {
                    Ok(Dialed::Refused(Event::GatewayCertUntrusted(Box::new(info))))
                }
                Some(CertFailure::Changed { pinned, presented }) => {
                    Ok(Dialed::Refused(Event::GatewayCertChanged {
                        pinned,
                        presented: Box::new(presented),
                    }))
                }
                None => Err(fail(
                    FailKind::Tls,
                    myxterm_tlstrust::describe_handshake_io_error(&e),
                )),
            }
        }
    }
}

async fn within<T>(time: Duration, f: impl Future<Output = T>) -> Result<T, Fail> {
    tokio::time::timeout(time, f)
        .await
        .map_err(|_| fail(FailKind::Network, "the gateway didn't answer in time"))
}

/// One HTTP connection to the gateway.
struct Conn {
    tls: Box<GatewayTls>,
    /// Read beyond the last answer.
    rest: Vec<u8>,
    /// The last answer allows another request.
    reuse: bool,
}

impl Conn {
    async fn ask(&mut self, request: &[u8]) -> Result<Response, ReadError> {
        self.tls.write_all(request).await?;
        self.tls.flush().await?;
        let (r, reuse) = http::read(&mut self.tls, &mut self.rest).await?;
        self.reuse = reuse;
        Ok(r)
    }
}

fn read_fail(e: ReadError) -> Fail {
    match e {
        ReadError::Io(e) if e.kind() == io::ErrorKind::UnexpectedEof => fail(
            FailKind::Network,
            "the gateway closed the connection instead of answering",
        ),
        ReadError::Io(e) => fail(FailKind::Network, e.to_string()),
        ReadError::Bad(b) => fail(FailKind::Protocol, b.0),
    }
}

/// An answer that is neither the WebSocket nor a step of the sign-in.
fn status_fail(status: u16) -> Fail {
    let (kind, text) = match status {
        101 => (
            FailKind::Protocol,
            "the gateway's WebSocket answer doesn't belong to this request",
        ),
        // A gateway that knows only the older transports answers as to any request.
        200..=299 => (
            FailKind::GatewayUnsupported,
            "the gateway answers without WebSocket; the older transports are not supported",
        ),
        300..=399 => (
            FailKind::GatewayUnsupported,
            "the gateway sends the browser elsewhere to sign in (Entra ID, MFA or a web portal); this isn't followed",
        ),
        403 => (FailKind::GatewayDenied, "the gateway refuses this user"),
        404 | 405 | 501 => (
            FailKind::GatewayUnsupported,
            "there is no Remote Desktop Gateway with WebSocket at this address",
        ),
        407 => (
            FailKind::GatewayUnsupported,
            "a proxy in front of the gateway asks for a sign-in",
        ),
        500..=599 => (FailKind::GatewayEnded, "the gateway reports an error"),
        _ => (FailKind::Protocol, "an answer no gateway gives"),
    };
    fail(kind, format!("{text} (HTTP {status})"))
}

/// Connects to the computer through the gateway. `tcp` goes to the gateway. `Ok(None)`: ended with a certificate card, a
/// refused message or a cancelled sign-in; the app knows.
pub async fn connect(
    req: &ConnectRequest,
    g: &GatewayRequest,
    tcp: TcpStream,
    rx: &mut mpsc::Receiver<Command>,
    out: &mut Out,
) -> Result<Option<(Line, GatewayLimits)>, Fail> {
    let _ = out.event(&Event::Stage(Stage::Gateway));
    let _ = out.flush();
    let (tls, cert) = match dial(tcp, &g.host, g.pin).await? {
        Dialed::Tls(tls, cert) => {
            out.cipher(&tls);
            (tls, cert)
        }
        Dialed::Refused(card) => {
            let _ = out.event(&card);
            let _ = out.flush();
            return Ok(None);
        }
    };
    let mut conn = Conn {
        tls,
        rest: Vec::new(),
        reuse: true,
    };
    if !sign_in(req, g, &mut conn, &cert, rx, out).await? {
        return Ok(None);
    }
    let mut tunnel = Tunnel::new(*conn.tls, &conn.rest)
        .map(Box::new)
        .ok_or_else(|| fail(FailKind::Protocol, "the gateway sent too much at once"))?;

    let error = within(STEP_TIMEOUT, async {
        tunnel.send(&packet::handshake_request()).await?;
        parsed(
            &mut tunnel,
            kind::HANDSHAKE_RESPONSE,
            packet::handshake_response,
        )
        .await
    })
    .await?
    .map_err(ended_fail)?;
    if error != 0 {
        return Err(refused(error));
    }
    let answer = within(STEP_TIMEOUT, async {
        tunnel.send(&packet::tunnel_create()).await?;
        parsed(&mut tunnel, kind::TUNNEL_RESPONSE, packet::tunnel_response).await
    })
    .await?
    .map_err(|e| unanswered(e, myxterm_rdp::GATEWAY_LEFT_USER))?;
    if answer.status != 0 {
        return Err(refused(answer.status));
    }
    let has_idle_limit = answer.has_idle_limit();
    if let Some(text) = answer.consent.filter(|t| !t.trim().is_empty())
        && !consent(text, rx, out).await?
    {
        return Ok(None);
    }
    let auth = packet::tunnel_auth(CLIENT_NAME).ok_or_else(|| engine_fail("client name"))?;
    let answer = within(STEP_TIMEOUT, async {
        tunnel.send(&auth).await?;
        parsed(
            &mut tunnel,
            kind::TUNNEL_AUTH_RESPONSE,
            packet::tunnel_auth_response,
        )
        .await
    })
    .await?
    .map_err(|e| unanswered(e, myxterm_rdp::GATEWAY_LEFT_USER))?;
    if answer.error != 0 {
        return Err(refused(answer.error));
    }
    let (no_clipboard, no_folders) = packet::redirection_limits(answer.redirection);
    let limits = GatewayLimits {
        no_clipboard,
        no_folders,
        idle_minutes: if has_idle_limit { answer.idle } else { 0 },
    };
    let _ = out.event(&Event::GatewayLimits(limits));
    let _ = out.flush();
    open_channel(&mut tunnel, &req.server_name, g.target_port).await?;
    Ok(Some((Line::Gateway(tunnel), limits)))
}

async fn parsed<T>(
    tunnel: &mut Tunnel<GatewayTls>,
    kind: u16,
    parse: impl Fn(&[u8]) -> Result<T, packet::Bad>,
) -> Result<T, Ended> {
    parse(tunnel.receive(kind).await?).map_err(|b| Ended::Broken(b.0))
}

async fn open_channel(tunnel: &mut Tunnel<GatewayTls>, host: &str, port: u16) -> Result<(), Fail> {
    let create = packet::channel_create(host, port)
        .ok_or_else(|| engine_fail("the computer's name is too long"))?;
    let error = within(CHANNEL_TIMEOUT, async {
        tunnel.send(&create).await?;
        parsed(tunnel, kind::CHANNEL_RESPONSE, packet::channel_response).await
    })
    .await?
    .map_err(|e| unanswered(e, myxterm_rdp::GATEWAY_LEFT_COMPUTER))?;
    if error != 0 {
        return Err(refused(error));
    }
    tunnel.open();
    Ok(())
}

/// Another channel to the same computer in the same tunnel, for a server's handover.
pub async fn reopen(tunnel: &mut Tunnel<GatewayTls>, host: &str, port: u16) -> Result<(), Fail> {
    within(STEP_TIMEOUT, tunnel.close_channel())
        .await?
        .map_err(ended_fail)?;
    open_channel(tunnel, host, port).await
}

/// Until the WebSocket is open. `false`: the user cancelled.
async fn sign_in(
    req: &ConnectRequest,
    g: &GatewayRequest,
    conn: &mut Conn,
    cert: &[u8],
    rx: &mut mpsc::Receiver<Command>,
    out: &mut Out,
) -> Result<bool, Fail> {
    let mut random = [0; 32];
    aws_lc_rs::rand::fill(&mut random)
        .map_err(|_| engine_fail("the system's secure random number generator failed"))?;
    let identity = Identity::new(&g.host, g.port, random);

    let mut method = Method::RdgOut;
    let first = loop {
        let r = within(STEP_TIMEOUT, conn.ask(&identity.request(method, None)))
            .await?
            .map_err(read_fail)?;
        if matches!(r.status, 405 | 501) && method == Method::RdgOut {
            method = Method::Get;
            if !conn.reuse {
                redial(req, g, conn, cert).await?;
            }
            continue;
        }
        break r;
    };
    if first.status == 101 {
        return Err(fail(
            FailKind::GatewayUnsupported,
            "the gateway takes the sign-in in another way than HTTP (a cookie or a smart card)",
        ));
    }
    if first.status != 401 {
        return Err(status_fail(first.status));
    }
    let scheme = first.scheme().ok_or_else(|| {
        let offered = first.schemes().join(", ");
        fail(
            FailKind::GatewayUnsupported,
            if offered.is_empty() {
                "the gateway names no way to sign in".to_string()
            } else {
                format!("the gateway takes only these sign-ins: {offered}")
            },
        )
    })?;

    // The certificate is verified and NTLM is offered: only now the app reads a password.
    if let Drain::Gone = drain_early(rx) {
        return Ok(false);
    }
    let nonce = new_nonce()?;
    let _ = out.event(&Event::NeedGatewayPassword { nonce });
    let _ = out.flush();
    let Some(password) = wait_for_password(rx, nonce).await? else {
        return Ok(false);
    };
    if password.0.is_empty() {
        return Err(engine_fail("no password arrived; nothing was sent"));
    }

    let mut ntlm = SignIn::new(cert);
    let hello = identity.request(method, Some((scheme, &ntlm.negotiate()?)));
    let mut again = false;
    let second = loop {
        if !conn.reuse {
            redial(req, g, conn, cert).await?;
            again = true;
        }
        match within(STEP_TIMEOUT, conn.ask(&hello)).await? {
            Ok(r) => break r,
            // While the user typed, the gateway closed the connection it had answered on. Once more, on a new one with
            // exactly the same certificate; nothing of the password was sent yet.
            Err(ReadError::Io(_)) if !again => conn.reuse = false,
            // Twice, on a fresh connection and at the first token: how Windows Server 2022 says that NTLM is denied there.
            Err(ReadError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                return Err(fail(
                    FailKind::GatewayUnsupported,
                    "the gateway closes the connection as soon as NTLM is offered; NTLM is probably switched off there",
                ));
            }
            Err(e) => return Err(read_fail(e)),
        }
    };
    if second.status != 401 {
        return Err(status_fail(second.status));
    }
    let challenge = second.token(scheme).ok_or_else(|| {
        fail(
            FailKind::GatewayUnsupported,
            "the gateway takes no NTLM sign-in (only Kerberos, perhaps)",
        )
    })?;
    if !conn.reuse {
        return Err(fail(
            FailKind::GatewayUnsupported,
            "the gateway closes the connection in the middle of the NTLM sign-in",
        ));
    }
    let answer = ntlm.authenticate(g, password, &challenge)?;
    let last = within(
        STEP_TIMEOUT,
        conn.ask(&identity.request(method, Some((scheme, &answer)))),
    )
    .await?
    .map_err(|e| match e {
        // Windows Server 2022 does this for a right password with another channel binding, instead of a 401.
        ReadError::Io(_) => fail(
            FailKind::Protocol,
            "the gateway closed the connection on the sign-in instead of answering. If it happens every time: a Windows \
             gateway does this when something in front of it (a proxy that opens TLS) shows another certificate than \
             the gateway's own",
        ),
        e => read_fail(e),
    })?;
    match last.status {
        101 if identity.accepted(&last) => Ok(true),
        401 => Err(fail(
            FailKind::Authentication,
            "the gateway refused the sign-in (HTTP 401)",
        )),
        s => Err(status_fail(s)),
    }
}

/// A new connection to the same address, only with the certificate that was accepted before.
async fn redial(
    req: &ConnectRequest,
    g: &GatewayRequest,
    conn: &mut Conn,
    cert: &[u8],
) -> Result<(), Fail> {
    let net = |e: io::Error| fail(FailKind::Network, e.to_string());
    let tcp = within(
        crate::CONNECT_TIMEOUT,
        TcpStream::connect((req.address_host.as_str(), req.address_port)),
    )
    .await?
    .map_err(net)?;
    let _ = tcp.set_nodelay(true);
    let same = myxterm_tlstrust::sha256_fingerprint(cert);
    match dial(tcp, &g.host, Some(same)).await? {
        Dialed::Tls(tls, _) => {
            *conn = Conn {
                tls,
                rest: Vec::new(),
                reuse: true,
            };
            Ok(())
        }
        Dialed::Refused(_) => Err(fail(
            FailKind::Tls,
            "the gateway presented another certificate on the second connection; nothing was sent",
        )),
    }
}

/// As `wait_for_password` for the computer: only the answer to this question.
async fn wait_for_password(
    rx: &mut mpsc::Receiver<Command>,
    nonce: u64,
) -> Result<Option<SecretText>, Fail> {
    let wait = async {
        loop {
            match rx.recv().await {
                Some(Command::GatewayPassword { nonce: n, secret }) if n == nonce => {
                    return Ok(Some(secret));
                }
                Some(Command::GatewayPassword { .. } | Command::Password { .. }) => {
                    return Err(engine_fail(
                        "a password arrived for another request; nothing was sent",
                    ));
                }
                Some(Command::Disconnect) | None => return Ok(None),
                Some(_) => {}
            }
        }
    };
    tokio::time::timeout(crate::PASSWORD_TIMEOUT, wait)
        .await
        .map_err(|_| engine_fail("no password arrived from the app"))?
}

/// Shows the gateway's message. `true`: accepted.
async fn consent(
    text: String,
    rx: &mut mpsc::Receiver<Command>,
    out: &mut Out,
) -> Result<bool, Fail> {
    let text = text.trim().to_string();
    if text.len() > MAX_CONSENT {
        return Err(fail(
            FailKind::Protocol,
            "the gateway's message is too long",
        ));
    }
    let nonce = new_nonce()?;
    let _ = out.event(&Event::GatewayConsent { nonce, text });
    let _ = out.flush();
    let wait = async {
        loop {
            match rx.recv().await {
                Some(Command::GatewayConsent { nonce: n, accept }) if n == nonce => return accept,
                Some(Command::Disconnect) | None => return false,
                Some(_) => {}
            }
        }
    };
    tokio::time::timeout(CONSENT_TIMEOUT, wait)
        .await
        .map_err(|_| {
            fail(
                FailKind::Network,
                "nobody accepted the gateway's message in time",
            )
        })
}

/// One NTLM sign-in over HTTP.
struct SignIn {
    ntlm: Ntlm,
}

impl SignIn {
    fn new(cert: &[u8]) -> SignIn {
        let mut ntlm = Ntlm::new();
        // Bound to this TLS connection's certificate: a token can't be passed on to another server.
        ntlm.set_channel_bindings(&channel_binding(cert));
        SignIn { ntlm }
    }

    /// The first token. It has no name in it, neither the user's nor this computer's.
    fn negotiate(&mut self) -> Result<Vec<u8>, Fail> {
        // The first step uses no credentials, and the password isn't given to it.
        let nobody = AuthIdentity {
            username: Username::parse("").map_err(|e| engine_fail(e.to_string()))?,
            password: String::new().into(),
        };
        self.step(&nobody, None)
    }

    /// The answer to the gateway's challenge. The password ends here.
    fn authenticate(
        &mut self,
        g: &GatewayRequest,
        password: SecretText,
        challenge: &[u8],
    ) -> Result<Vec<u8>, Fail> {
        let server = computer_name(challenge);
        let (name, domain) = local_account(&g.username, &g.domain, server.as_deref())
            .unwrap_or((&g.username, &g.domain));
        let username = Username::new(name, Some(domain))
            .map_err(|e| fail(FailKind::Authentication, format!("the user name: {e}")))?;
        let user = AuthIdentity {
            username,
            password: password.0.to_string().into(),
        };
        self.step(&user, Some(challenge))
    }

    fn step(&mut self, user: &AuthIdentity, input: Option<&[u8]>) -> Result<Vec<u8>, Fail> {
        let broken = |e: sspi::Error| fail(FailKind::Protocol, format!("NTLM: {e}"));
        let mut credentials = self
            .ntlm
            .acquire_credentials_handle()
            .with_credential_use(CredentialUse::Outbound)
            .with_auth_data(user)
            .execute(&mut self.ntlm)
            .map_err(broken)?
            .credentials_handle;
        let mut input = [SecurityBuffer::new(
            input.unwrap_or_default().to_vec(),
            BufferType::Token,
        )];
        let mut output = [SecurityBuffer::new(Vec::new(), BufferType::Token)];
        let mut builder = self
            .ntlm
            .initialize_security_context()
            .with_credentials_handle(&mut credentials)
            .with_context_requirements(ClientRequestFlags::ALLOCATE_MEMORY)
            .with_target_data_representation(DataRepresentation::Native)
            .with_input(&mut input)
            .with_output(&mut output);
        self.ntlm
            .initialize_security_context_impl(&mut builder)
            .map_err(broken)?
            .resolve_to_result()
            .map_err(broken)?;
        let [token] = output;
        Ok(token.buffer)
    }
}

/// `user@SERVER` with the gateway's own computer name is an account of that computer. Windows knows it as `SERVER\user`
/// only and refuses the other form, which is for domains. The password goes to the same gateway either way.
fn local_account<'a>(
    user: &'a str,
    domain: &str,
    server: Option<&'a str>,
) -> Option<(&'a str, &'a str)> {
    let (name, at) = user.rsplit_once('@')?;
    let server = server.filter(|s| s.eq_ignore_ascii_case(at))?;
    (domain.is_empty() && !name.is_empty()).then_some((name, server))
}

/// The gateway's NetBIOS name in its NTLM challenge (MS-NLMP 2.2.1.2, `MsvAvNbComputerName`).
fn computer_name(challenge: &[u8]) -> Option<String> {
    const COMPUTER: u16 = 1;
    /// A NetBIOS name has 15 characters.
    const LONGEST: usize = 15 * 2;
    let u16_at = |b: &[u8], at: usize| {
        let b = b.get(at..at.checked_add(2)?)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    };
    if !challenge.starts_with(b"NTLMSSP\0\x02\0\0\0") {
        return None;
    }
    let len = usize::from(u16_at(challenge, 40)?);
    let from = usize::from(u16_at(challenge, 44)?) | usize::from(u16_at(challenge, 46)?) << 16;
    let mut pairs = challenge.get(from..from.checked_add(len)?)?;
    loop {
        let (id, len) = (u16_at(pairs, 0)?, usize::from(u16_at(pairs, 2)?));
        let value = pairs.get(4..4 + len)?;
        match id {
            0 => return None,
            COMPUTER if len <= LONGEST => {
                let units: Vec<u16> = value
                    .as_chunks()
                    .0
                    .iter()
                    .map(|c| u16::from_le_bytes(*c))
                    .collect();
                return String::from_utf16(&units).ok().filter(|n| !n.is_empty());
            }
            COMPUTER => return None,
            _ => pairs = &pairs[4 + len..],
        }
    }
}

/// RFC 5929 `tls-server-end-point`: the certificate's hash with its own signature's hash function, SHA-256 instead of MD5
/// and SHA-1 (and for signatures that have none).
fn channel_binding(cert: &[u8]) -> Vec<u8> {
    use aws_lc_rs::digest::{SHA224, SHA256, SHA384, SHA512, digest};
    let oid = x509_parser::parse_x509_certificate(cert)
        .ok()
        .and_then(|(_, c)| {
            use x509_parser::signature_algorithm::SignatureAlgorithm as Alg;
            match Alg::try_from(&c.signature_algorithm).ok()? {
                Alg::RSASSA_PSS(p) => Some(p.hash_algorithm_oid().to_id_string()),
                _ => Some(c.signature_algorithm.algorithm.to_id_string()),
            }
        });
    let function = match oid.as_deref() {
        // The hash itself (PSS), with RSA, with ECDSA.
        Some("2.16.840.1.101.3.4.2.4" | "1.2.840.113549.1.1.14" | "1.2.840.10045.4.3.1") => &SHA224,
        Some("2.16.840.1.101.3.4.2.2" | "1.2.840.113549.1.1.12" | "1.2.840.10045.4.3.3") => &SHA384,
        Some("2.16.840.1.101.3.4.2.3" | "1.2.840.113549.1.1.13" | "1.2.840.10045.4.3.4") => &SHA512,
        _ => &SHA256,
    };
    let mut token = b"tls-server-end-point:".to_vec();
    token.extend_from_slice(digest(function, cert).as_ref());
    token
}

fn ended_fail(e: Ended) -> Fail {
    match e {
        Ended::Normal => fail(FailKind::GatewayEnded, "the gateway ended the connection"),
        Ended::Lost(m) => fail(
            FailKind::Network,
            format!("the connection to the gateway broke: {m}"),
        ),
        Ended::Closed(code) => refused(code),
        Ended::Broken(m) => fail(FailKind::Protocol, m),
    }
}

/// The connection ended where the gateway owed an answer about the user or the computer. Windows Server 2022 resets it right
/// behind a refusal, and Windows drops what it had received by then (seen each time with Windows 11 as the client): the
/// reason is lost, the step isn't.
fn unanswered(e: Ended, text: &str) -> Fail {
    match e {
        Ended::Lost(m) => fail(FailKind::GatewayEnded, format!("{text} ({m})")),
        e => ended_fail(e),
    }
}

/// A closed channel that is just the end of the session: the computer ended its connection, or a graceful end.
fn ends_normally(code: u32) -> bool {
    matches!(code & 0xFFFF, 0 | 0xA0 | 0x4CA) && matches!(code >> 16, 0 | 0x8007)
}

/// An error code of MS-TSGU 2.2.6, which come plain or as an HRESULT.
fn refused(code: u32) -> Fail {
    let (kind, text) = describe(code);
    fail(kind, format!("{text} (0x{code:08x})"))
}

fn closed_text(code: u32) -> String {
    format!("{} (0x{code:08x})", describe(code).1)
}

fn describe(code: u32) -> (FailKind, &'static str) {
    use FailKind::*;
    let plain = if code >> 16 == 0x8007 {
        code & 0xFFFF
    } else {
        code
    };
    match plain {
        5 => (GatewayDenied, "the gateway refuses access"),
        0x59DB => (
            GatewayDenied,
            "the gateway's connection policy doesn't let this user in",
        ),
        0x59DA => (
            GatewayDenied,
            "the gateway's resource policy doesn't allow this computer for this user",
        ),
        0x59ED => (
            GatewayUnsupported,
            "the gateway wants a health report of this computer (NAP)",
        ),
        0x59E9 | 0x59E8 => (
            GatewayUnsupported,
            "the gateway needs an ability MyXterm hasn't got",
        ),
        0x59F7..=0x59F9 => (
            GatewayUnsupported,
            "the gateway needs its own kind of sign-in (a cookie, for example of Entra ID or MFA)",
        ),
        0x59DD => (GatewayTarget, "the gateway can't connect to the computer"),
        0x59E6 => (GatewayDenied, "the gateway has no free connection"),
        0x59F6 => (
            GatewayEnded,
            "the gateway's time limit for a session is over",
        ),
        0x59FA..=0x59FD | 0x5A00 => (
            GatewayEnded,
            "the gateway wanted a new sign-in for the running session",
        ),
        0x4D4 => (
            GatewayEnded,
            "the gateway ended the session (its administrator or a time limit)",
        ),
        0x59DF => (GatewayEnded, "the gateway had already ended the connection"),
        _ if code == 0x8009_030C => (Authentication, "the gateway refused the sign-in"),
        _ => (GatewayEnded, "the gateway reports an error"),
    }
}
