//! Port forwarding over the connection: local (`-L`) and dynamic (`-D`, SOCKS5) listeners on this machine whose
//! connections are carried over `direct-tcpip` channels, and remote (`-R`) listeners on the server whose
//! `forwarded-tcpip` channels are admitted only for the ports this connection asked for (issue #335).
//!
//! **Flow control (F-COR-1, ADR-0004 point 5):** each forwarded connection is pumped like every channel, with a
//! consumer-driven window: a local client that stops reading pauses only *its* remote sender (the window closes after
//! one window of data), never the transport, and nothing is cut. A far end that ignores the window has its forwarded
//! connection closed ([`crate::ChannelCloseReason::WindowViolation`]).

use crate::channel::ChannelStream;
use crate::client::SshHandle;
use crate::error::{Error, Result};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::runtime::Handle as Runtime;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};

/// What to forward.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalForward {
    /// Where to listen. Default `127.0.0.1:0` (an ephemeral loopback port). Loopback is shared by every local user on a
    /// multi-user machine.
    pub bind: SocketAddr,
    /// Destination as seen from the SSH server.
    pub remote_host: String,
    pub remote_port: u16,
    /// Listening on a non-loopback address exposes the tunnel to the network; it needs this explicit opt-in.
    pub allow_non_loopback: bool,
    /// Concurrent forwarded connections; further ones are refused (closed) until one ends.
    pub max_connections: usize,
}

impl LocalForward {
    pub fn new(remote_host: impl Into<String>, remote_port: u16) -> LocalForward {
        LocalForward {
            bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            remote_host: remote_host.into(),
            remote_port,
            allow_non_loopback: false,
            max_connections: 64,
        }
    }
}

/// A dynamic (SOCKS5) forward: a listener on this machine; each client names its destination, which the SSH server
/// connects to (`ssh -D`). CONNECT only, no authentication (SOCKS4 and UDP are refused).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicForward {
    /// Where to listen. Default `127.0.0.1:0`.
    pub bind: SocketAddr,
    /// Listening on a non-loopback address exposes the proxy to the network; it needs this explicit opt-in.
    pub allow_non_loopback: bool,
    /// Concurrent proxied connections; further ones are refused (closed) until one ends.
    pub max_connections: usize,
}

impl Default for DynamicForward {
    fn default() -> DynamicForward {
        DynamicForward {
            bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            allow_non_loopback: false,
            max_connections: 64,
        }
    }
}

/// A running forward. Dropping it stops the listener and every connection it carries (from any thread).
pub struct ForwardHandle {
    local_addr: SocketAddr,
    /// `None` once [`ForwardHandle::stop_and_wait`] took it.
    task: Option<JoinHandle<()>>,
}

impl ForwardHandle {
    /// The address actually bound (useful with port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// True once the forward has stopped by itself (transport ended or the Connection was dropped).
    pub fn is_finished(&self) -> bool {
        self.task.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Stops the forward now (same as dropping it).
    pub fn stop(self) {}

    /// Stops the forward and waits until its listener task has ended, so its socket is closed and the address can
    /// be bound again at once (issue #335, Fable M3). Every connection it carries is cut.
    pub async fn stop_and_wait(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for ForwardHandle {
    fn drop(&mut self) {
        // Aborting the listener task drops its JoinSet, which aborts every per-connection task. `abort` needs no runtime
        // context.
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

pub(crate) struct Ctx {
    pub handle: Arc<SshHandle>,
    pub spec: LocalForward,
    /// Dynamic forward: every client names its destination with SOCKS5 (`spec.remote_*` unused).
    pub socks: bool,
    pub stop: watch::Receiver<bool>,
    pub closed: watch::Receiver<Option<(String, crate::TransportEnd)>>,
    pub open_timeout: Duration,
    pub limits: crate::channel::Limits,
    pub rt: Runtime,
}

pub(crate) async fn start(ctx: Ctx) -> Result<ForwardHandle> {
    let spec = &ctx.spec;
    if !spec.bind.ip().is_loopback() && !spec.allow_non_loopback {
        return Err(Error::Forward(format!(
            "refusing to listen on non-loopback {}; set allow_non_loopback to expose the tunnel",
            spec.bind
        )));
    }
    if !ctx.socks
        && (spec.remote_host.is_empty() || spec.remote_host.chars().any(|c| c.is_control()))
    {
        return Err(Error::Forward("invalid remote host".into()));
    }
    // Beside this thread: a program that has the port may be slow to say so.
    let bind = spec.bind;
    let listener = tokio::task::spawn_blocking(move || myxterm_sign_in_back::for_forward(bind))
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e)))
        .and_then(TcpListener::from_std)
        .map_err(|e| Error::ForwardBind {
            addr: bind,
            kind: e.kind(),
            detail: e.to_string(),
        })?;
    let local_addr = listener
        .local_addr()
        .map_err(|e| Error::Forward(e.to_string()))?;
    let rt = ctx.rt.clone();
    let task = rt.spawn(run(listener, ctx));
    Ok(ForwardHandle {
        local_addr,
        task: Some(task),
    })
}

async fn run(listener: TcpListener, ctx: Ctx) {
    let Ctx {
        handle,
        spec,
        socks,
        mut stop,
        mut closed,
        open_timeout,
        limits,
        rt,
    } = ctx;
    let mut conns = JoinSet::new();
    let max = spec.max_connections.max(1);
    loop {
        if *stop.borrow() || closed.borrow().is_some() {
            break;
        }
        tokio::select! {
            changed = stop.changed() => {
                if changed.is_err() {
                    break; // the Connection is gone
                }
            }
            // The transport ended by itself: stop listening now, not at the next accept (M8).
            _ = closed.changed() => {}
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
            accepted = listener.accept() => match accepted {
                Ok((sock, peer)) => {
                    if conns.len() >= max {
                        drop(sock);
                        continue;
                    }
                    let _ = sock.set_nodelay(true);
                    let h = handle.clone();
                    let host = spec.remote_host.clone();
                    let port = u32::from(spec.remote_port);
                    let rt = rt.clone();
                    conns.spawn(async move {
                        let mut sock = sock;
                        let (host, port) = if socks {
                            // A client that never finishes the handshake must not pin a slot either.
                            match tokio::time::timeout(SOCKS_HANDSHAKE, socks5_request(&mut sock)).await {
                                Ok(Ok((h, p))) => (h, u32::from(p)),
                                _ => return,
                            }
                        } else {
                            (host, port)
                        };
                        // A silent server must not pin a slot forever (F13).
                        let opened = tokio::time::timeout(
                            open_timeout,
                            h.channel_open_direct_tcpip(host, port, peer.ip().to_string(), u32::from(peer.port())),
                        )
                        .await;
                        let Ok(Ok(ch)) = opened else {
                            if socks {
                                let _ = socks5_reply(&mut sock, 5).await; // connection refused
                            }
                            return; // dropping `sock` tells the local client it failed
                        };
                        if socks && socks5_reply(&mut sock, 0).await.is_err() {
                            return;
                        }
                        let mut remote = ChannelStream::new(ch, limits, &rt);
                        let _ = tokio::io::copy_bidirectional(&mut sock, &mut remote).await;
                    });
                }
                // EMFILE and friends: back off briefly instead of spinning.
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            },
        }
    }
    conns.shutdown().await;
}

/// How long a SOCKS client gets to name its destination.
const SOCKS_HANDSHAKE: Duration = Duration::from_secs(10);

fn socks_err(what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_string())
}

/// A SOCKS5 reply with `code` (0 = succeeded, 1 = general failure, 5 = refused, 7 = command not supported, 8 =
/// address type not supported) and an empty IPv4 bound address.
async fn socks5_reply<S: AsyncWrite + Unpin>(s: &mut S, code: u8) -> std::io::Result<()> {
    s.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await
}

/// Reads a SOCKS5 greeting and CONNECT request (RFC 1928, no authentication) and returns the destination. Anything
/// else (SOCKS4, BIND, UDP, an empty or non-UTF-8 name, port 0) is answered with an error and refused.
pub(crate) async fn socks5_request<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut S,
) -> std::io::Result<(String, u16)> {
    let mut head = [0u8; 2];
    s.read_exact(&mut head).await?;
    if head[0] != 5 {
        return Err(socks_err("not SOCKS5"));
    }
    let mut methods = vec![0u8; usize::from(head[1])];
    s.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        s.write_all(&[5, 0xff]).await?;
        return Err(socks_err("no acceptable authentication method"));
    }
    s.write_all(&[5, 0]).await?;
    let mut req = [0u8; 4];
    s.read_exact(&mut req).await?;
    if req[0] != 5 {
        return Err(socks_err("not SOCKS5"));
    }
    if req[1] != 1 {
        socks5_reply(s, 7).await?;
        return Err(socks_err("only CONNECT is supported"));
    }
    let host = match req[3] {
        1 => {
            let mut a = [0u8; 4];
            s.read_exact(&mut a).await?;
            std::net::Ipv4Addr::from(a).to_string()
        }
        3 => {
            let mut n = [0u8; 1];
            s.read_exact(&mut n).await?;
            let mut name = vec![0u8; usize::from(n[0])];
            s.read_exact(&mut name).await?;
            match String::from_utf8(name) {
                Ok(h) if !h.is_empty() && !h.chars().any(|c| c.is_control() || c == ' ') => h,
                _ => {
                    socks5_reply(s, 1).await?;
                    return Err(socks_err("bad host name"));
                }
            }
        }
        4 => {
            let mut a = [0u8; 16];
            s.read_exact(&mut a).await?;
            std::net::Ipv6Addr::from(a).to_string()
        }
        _ => {
            socks5_reply(s, 8).await?;
            return Err(socks_err("address type not supported"));
        }
    };
    let mut port = [0u8; 2];
    s.read_exact(&mut port).await?;
    let port = u16::from_be_bytes(port);
    if port == 0 {
        socks5_reply(s, 1).await?;
        return Err(socks_err("port 0"));
    }
    Ok((host, port))
}

// ---------------------------------------------------------------------------------------------------------------------
// Remote forwards (`-R`).

/// A remote forward: the server listens on `bind:port` and every connection to it is carried back over this
/// connection and connected, from this machine, to `to_host:to_port`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteForward {
    /// The listen address on the server, as sent in `tcpip-forward` (`localhost`, `127.0.0.1`, `0.0.0.0`, ...). Whether
    /// a non-loopback address is honoured is the server's `GatewayPorts` decision.
    pub bind: String,
    /// 0 = the server picks.
    pub port: u16,
    /// Destination as seen from this machine.
    pub to_host: String,
    pub to_port: u16,
    /// Concurrent forwarded connections; further ones are refused.
    pub max_connections: usize,
}

impl RemoteForward {
    pub fn new(port: u16, to_host: impl Into<String>, to_port: u16) -> RemoteForward {
        RemoteForward {
            bind: "localhost".into(),
            port,
            to_host: to_host.into(),
            to_port,
            max_connections: 64,
        }
    }
}

/// Who comes through a remote forward: for a destination that must know its guests (they all reach it from this
/// machine's own address). Called on the connection's runtime, so both must return at once.
pub trait Visitors: Send + Sync {
    /// The server has a new connection, which came to it from `from`: the address as the server reports it, `None` if
    /// it is not one. `false` refuses it, and nothing is connected on this machine.
    fn admit(&self, from: Option<SocketAddr>) -> bool;
    /// The connection reaches its destination from `through`, an address of this machine. Told before the first byte.
    fn joined(&self, from: Option<SocketAddr>, through: SocketAddr);
}

/// The originator of a `forwarded-tcpip` channel (RFC 4254 7.2) as an address. The server says it: a name, a scope or
/// anything else is `None`, and an IPv4 address in IPv6 form is the IPv4 address.
pub(crate) fn originator(address: &str, port: u32) -> Option<SocketAddr> {
    let ip: std::net::IpAddr = address.parse().ok()?;
    Some(SocketAddr::new(
        ip.to_canonical(),
        u16::try_from(port).ok()?,
    ))
}

/// Who comes through a remote forward, and where it leads.
#[derive(Debug, Clone, Copy)]
pub struct Arrival<'a> {
    /// The SSH server that listens for it.
    pub host: &'a str,
    pub port: u16,
    /// Where that server says it came from, if it is an address.
    pub by: Option<SocketAddr>,
    /// The address on this side.
    pub to: SocketAddr,
}

/// What may become of an [`Arrival`].
pub enum May {
    No,
    Yes,
    /// Yes, to a server on this machine that wants to know who comes: it is told the connection's address on this side
    /// before the connection is made. What it gives back is kept as long as the connection.
    Announced(Announce),
}

pub type Announce = Box<dyn FnOnce(SocketAddr) -> Box<dyn Send> + Send>;

static ASK: std::sync::OnceLock<fn(Arrival<'_>) -> May> = std::sync::OnceLock::new();

/// Every connection of every remote forward asks `may` first: a far host would else be "this computer" to servers of
/// this program. The first call counts.
pub fn ask_before_arrivals(may: fn(Arrival<'_>) -> May) {
    let _ = ASK.set(may);
}

/// Connects to the first address of `to` that answers. Exactly the address that was asked about is connected to.
async fn arrive(
    (host, port): (&str, u16),
    by: Option<SocketAddr>,
    to: (String, u16),
) -> std::io::Result<(TcpStream, Option<Box<dyn Send>>)> {
    let mut last = std::io::ErrorKind::NotFound.into();
    let no = || Err(std::io::ErrorKind::PermissionDenied.into());
    for to in tokio::net::lookup_host(to).await? {
        let ask = || {
            ASK.get()
                .map_or(May::Yes, |may| may(Arrival { host, port, by, to }))
        };
        let made = match ask() {
            May::No => return no(),
            May::Yes => match TcpStream::connect(to).await {
                // A server of ours may have begun to listen since the question. Not a byte went over yet.
                Ok(_) if !matches!(ask(), May::Yes) => return no(),
                r => r.map(|s| (s, None)),
            },
            May::Announced(tell) => announced(to, tell).await,
        };
        match made {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Connects to a server on this machine from an address that it was told before.
async fn announced(
    to: SocketAddr,
    tell: Announce,
) -> std::io::Result<(TcpStream, Option<Box<dyn Send>>)> {
    use std::net::{IpAddr, Ipv6Addr};
    let (s, here): (_, IpAddr) = match to.ip().to_canonical() {
        IpAddr::V4(a) if a.is_unspecified() => (TcpSocket::new_v4()?, Ipv4Addr::LOCALHOST.into()),
        IpAddr::V6(a) if a.is_unspecified() => (TcpSocket::new_v6()?, Ipv6Addr::LOCALHOST.into()),
        // The server's own address, so this machine has it.
        a if a.is_ipv4() => (TcpSocket::new_v4()?, a),
        a => (TcpSocket::new_v6()?, a),
    };
    s.bind((here, 0).into())?;
    let kept = tell(s.local_addr()?);
    let s = s.connect((here, to.port()).into()).await?;
    Ok((s, Some(kept)))
}

/// What the inbound gate admits for one remote forward.
pub(crate) struct RemoteGrant {
    pub port: u32,
    to_host: String,
    to_port: u16,
    /// The SSH server it comes from.
    server: (String, u16),
    max: usize,
    limits: crate::channel::Limits,
    open_timeout: Duration,
    rt: Runtime,
    visitors: Option<Arc<dyn Visitors>>,
    tasks: std::sync::Mutex<JoinSet<()>>,
}

impl RemoteGrant {
    pub(crate) fn admits(&self, from: Option<SocketAddr>) -> bool {
        self.visitors.as_ref().is_none_or(|v| v.admit(from))
    }

    /// Live connections (finished ones reaped).
    pub(crate) fn live(&self) -> usize {
        match self.tasks.lock() {
            Ok(mut t) => {
                while t.try_join_next().is_some() {}
                t.len()
            }
            Err(_) => usize::MAX,
        }
    }

    pub(crate) fn full(&self) -> bool {
        self.live() >= self.max
    }

    /// Serves one accepted `forwarded-tcpip` channel: connects to the local destination and pumps both ways.
    pub(crate) fn spawn(
        self: &Arc<Self>,
        ch: russh::Channel<russh::client::Msg>,
        from: Option<SocketAddr>,
    ) {
        let mut chan = ChannelStream::new(ch, self.limits, &self.rt);
        let to = (self.to_host.clone(), self.to_port);
        let (server, timeout) = (self.server.clone(), self.open_timeout);
        let visitors = self.visitors.clone();
        let Ok(mut t) = self.tasks.lock() else {
            return;
        };
        t.spawn_on(
            async move {
                let come = arrive((&server.0, server.1), from, to);
                let Ok(Ok((mut sock, _kept))) = tokio::time::timeout(timeout, come).await else {
                    return; // dropping the channel closes it
                };
                let _ = sock.set_nodelay(true);
                if let Some(v) = visitors {
                    let Ok(through) = sock.local_addr() else {
                        return;
                    };
                    v.joined(from, through);
                }
                let _ = tokio::io::copy_bidirectional(&mut sock, &mut chan).await;
            },
            &self.rt,
        );
    }

    pub(crate) fn revoke(&self) {
        if let Ok(mut t) = self.tasks.lock() {
            t.abort_all();
        }
    }
}

/// A running remote forward. Dropping it stops admitting its channels, cuts its connections and asks the server to
/// stop listening.
pub struct RemoteForwardHandle {
    port: u16,
    bind: String,
    grant: Arc<RemoteGrant>,
    gate: std::sync::Weak<crate::x11::InboundGate>,
    handle: Arc<SshHandle>,
    rt: Runtime,
    /// [`RemoteForwardHandle::stop_and_wait`] already asked the server.
    cancelled: bool,
}

/// How long a remote forward's stop waits for the server's answer.
pub const REMOTE_CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

impl RemoteForwardHandle {
    /// The port the server listens on (the one it picked when 0 was asked).
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Stops admitting its channels, cuts its connections, asks the server to stop listening and waits for the
    /// answer (at most [`REMOTE_CANCEL_TIMEOUT`]). Whether the server confirmed (issue #335, Fable M3).
    pub async fn stop_and_wait(mut self) -> bool {
        self.local_stop();
        self.cancelled = true;
        let (bind, port) = (self.bind.clone(), u32::from(self.port));
        matches!(
            tokio::time::timeout(
                REMOTE_CANCEL_TIMEOUT,
                self.handle.cancel_tcpip_forward(bind, port)
            )
            .await,
            Ok(Ok(_))
        )
    }

    fn local_stop(&self) {
        if let Some(gate) = self.gate.upgrade() {
            gate.remove_remote(&self.grant);
        }
        self.grant.revoke();
    }
}

impl Drop for RemoteForwardHandle {
    fn drop(&mut self) {
        self.local_stop();
        if self.cancelled {
            return;
        }
        let h = self.handle.clone();
        let (bind, port) = (self.bind.clone(), u32::from(self.port));
        // Best effort: the transport may be gone already.
        self.rt.spawn(async move {
            let _ = tokio::time::timeout(REMOTE_CANCEL_TIMEOUT, h.cancel_tcpip_forward(bind, port))
                .await;
        });
    }
}

pub(crate) struct RemoteCtx {
    pub handle: Arc<SshHandle>,
    pub gate: Arc<crate::x11::InboundGate>,
    pub spec: RemoteForward,
    pub visitors: Option<Arc<dyn Visitors>>,
    /// The target server.
    pub server: (String, u16),
    pub open_timeout: Duration,
    pub limits: crate::channel::Limits,
    pub rt: Runtime,
}

pub(crate) async fn start_remote(ctx: RemoteCtx) -> Result<RemoteForwardHandle> {
    let RemoteCtx {
        handle,
        gate,
        spec,
        visitors,
        server,
        open_timeout,
        limits,
        rt,
    } = ctx;
    let ok = |s: &str| {
        !s.is_empty() && !s.starts_with('-') && !s.chars().any(|c| c.is_control() || c == ' ')
    };
    if !ok(&spec.bind) || !ok(&spec.to_host) || spec.to_port == 0 {
        return Err(Error::Forward("invalid remote forward".into()));
    }
    let asked = u32::from(spec.port);
    let got = tokio::time::timeout(open_timeout, handle.tcpip_forward(spec.bind.clone(), asked))
        .await
        .map_err(|_| Error::Forward(format!("the server didn't answer the request to listen on port {}", spec.port)))?
        .map_err(|e| match e {
            russh::Error::RequestDenied => Error::Forward(format!(
                "the server refused to listen on {}:{} (in use, a privileged port, or forwarding is off there)",
                spec.bind, spec.port
            )),
            e => Error::Forward(e.to_string()),
        })?;
    // russh returns 0 when a fixed port was asked.
    let port = if asked == 0 { got } else { asked };
    let port16 =
        u16::try_from(port).map_err(|_| Error::Forward("bad port from the server".into()))?;
    let grant = Arc::new(RemoteGrant {
        port,
        to_host: spec.to_host.clone(),
        to_port: spec.to_port,
        server,
        max: spec.max_connections.max(1),
        limits,
        open_timeout,
        rt: rt.clone(),
        visitors,
        tasks: std::sync::Mutex::new(JoinSet::new()),
    });
    gate.add_remote(grant.clone());
    Ok(RemoteForwardHandle {
        port: port16,
        bind: spec.bind,
        grant,
        gate: Arc::downgrade(&gate),
        handle,
        rt,
        cancelled: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_originator_is_an_address_or_nothing() {
        let at = |a: &str, p| originator(a, p).map(|s| s.to_string());
        assert_eq!(at("127.0.0.1", 5), Some("127.0.0.1:5".into()));
        assert_eq!(at("::ffff:127.0.0.1", 5), Some("127.0.0.1:5".into()));
        assert_eq!(at("::1", 65535), Some("[::1]:65535".into()));
        for (a, p) in [
            ("localhost", 5),
            ("", 5),
            ("UNKNOWN", 5),
            ("127.0.0.1 ", 5),
            ("fe80::1%en0", 5),
            ("127.0.0.1", 65536),
        ] {
            assert_eq!(at(a, p), None, "{a} {p}");
        }
    }

    async fn ask(bytes: &[u8]) -> (std::io::Result<(String, u16)>, Vec<u8>) {
        let (mut client, mut server) = tokio::io::duplex(1024);
        client.write_all(bytes).await.unwrap();
        let r = socks5_request(&mut server).await;
        drop(server);
        let mut out = Vec::new();
        let _ = client.read_to_end(&mut out).await;
        (r, out)
    }

    /// The SOCKS5 subset `-D` needs: CONNECT by IPv4, name or IPv6, no authentication; everything else refused.
    #[tokio::test]
    async fn socks5_connect_requests_parse_and_others_are_refused() {
        let (r, out) = ask(&[
            5, 1, 0, 5, 1, 0, 3, 9, b'd', b'b', b'.', b'i', b'n', b't', b'e', b'r', b'n', 0x15,
            0x38,
        ])
        .await;
        assert_eq!(r.unwrap(), ("db.intern".to_string(), 5432));
        assert_eq!(out, [5, 0]);
        let (r, _) = ask(&[5, 1, 0, 5, 1, 0, 1, 10, 0, 0, 7, 0, 80]).await;
        assert_eq!(r.unwrap(), ("10.0.0.7".to_string(), 80));
        let mut v6 = vec![5, 1, 0, 5, 1, 0, 4];
        v6.extend(std::net::Ipv6Addr::LOCALHOST.octets());
        v6.extend([0, 22]);
        assert_eq!(ask(&v6).await.0.unwrap(), ("::1".to_string(), 22));
        // SOCKS4, username/password only, BIND, UDP, an unknown address type, port 0, a control character.
        let (r, out) = ask(&[4, 1, 0, 80, 1, 2, 3, 4, 0]).await;
        assert!(r.is_err() && out.is_empty());
        let (r, out) = ask(&[5, 1, 2]).await;
        assert!(r.is_err());
        assert_eq!(out, [5, 0xff]);
        let (r, out) = ask(&[5, 1, 0, 5, 2, 0, 1, 1, 2, 3, 4, 0, 80]).await;
        assert!(r.is_err());
        assert_eq!(out[2..4], [5, 7]);
        assert!(
            ask(&[5, 1, 0, 5, 3, 0, 1, 1, 2, 3, 4, 0, 80])
                .await
                .0
                .is_err()
        );
        let (r, out) = ask(&[5, 1, 0, 5, 1, 0, 9, 1, 2]).await;
        assert!(r.is_err());
        assert_eq!(out[2..4], [5, 8]);
        assert!(
            ask(&[5, 1, 0, 5, 1, 0, 1, 1, 2, 3, 4, 0, 0])
                .await
                .0
                .is_err()
        );
        assert!(
            ask(&[5, 1, 0, 5, 1, 0, 3, 2, b'a', b'\n', 0, 80])
                .await
                .0
                .is_err()
        );
    }
}
