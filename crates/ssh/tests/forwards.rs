//! Issue #335: dynamic (SOCKS5) and remote forwards over the connection, against the in-process server.

mod support;

use myxterm_ssh::{
    AgentSource, ConnectConfig, DynamicForward, Error, HopConfig, KnownHosts, RemoteForward,
    connect,
};
use russh::MethodKind;
use std::time::Duration;
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn server(seed: u8, remote_forward: bool) -> TestServer {
    TestServer::start(
        seed,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw".into()),
            remote_forward,
            ..Default::default()
        },
    )
}

async fn signed_in(server: &TestServer) -> (myxterm_ssh::Connection, tempfile::TempDir) {
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    KnownHosts::add(&kh, "127.0.0.1", server.port(), &server.host_key, false).unwrap();
    let mut c = ConnectConfig::new(HopConfig::new("127.0.0.1", server.port(), "t"), vec![kh]);
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(5);
    let conn = connect(c, ScriptBroker::new(vec![password("pw")]))
        .await
        .unwrap();
    (conn, d)
}

async fn echo_server() -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 || s.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

async fn echoes(s: &mut tokio::net::TcpStream, msg: &[u8]) -> bool {
    if s.write_all(msg).await.is_err() {
        return false;
    }
    let mut buf = vec![0u8; msg.len()];
    matches!(
        tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut buf)).await,
        Ok(Ok(_))
    ) && buf == msg
}

/// SOCKS5 CONNECT to `to` through `proxy`; returns the stream and the reply code.
async fn socks(
    proxy: std::net::SocketAddr,
    to: std::net::SocketAddr,
) -> (tokio::net::TcpStream, u8) {
    let mut s = tokio::net::TcpStream::connect(proxy).await.unwrap();
    s.write_all(&[5, 1, 0]).await.unwrap();
    let mut m = [0u8; 2];
    s.read_exact(&mut m).await.unwrap();
    assert_eq!(m, [5, 0]);
    let std::net::IpAddr::V4(ip) = to.ip() else {
        panic!("v4")
    };
    let mut req = vec![5, 1, 0, 1];
    req.extend(ip.octets());
    req.extend(to.port().to_be_bytes());
    s.write_all(&req).await.unwrap();
    let mut rep = [0u8; 10];
    s.read_exact(&mut rep).await.unwrap();
    (s, rep[1])
}

/// `-D`: a SOCKS5 client reaches what the server can reach; a refused destination gets SOCKS "connection refused";
/// a network bind needs the explicit opt-in.
#[tokio::test]
async fn dynamic_forward_proxies_socks5_connects_through_the_server() {
    let server = server(40, false);
    let (conn, _d) = signed_in(&server).await;
    let echo = echo_server().await;

    let lan = DynamicForward {
        bind: "0.0.0.0:0".parse().unwrap(),
        ..DynamicForward::default()
    };
    assert!(matches!(
        conn.forward_dynamic(lan).await,
        Err(Error::Forward(_))
    ));

    let fwd = conn
        .forward_dynamic(DynamicForward::default())
        .await
        .unwrap();
    assert!(fwd.local_addr().ip().is_loopback());
    let (mut s, code) = socks(fwd.local_addr(), echo).await;
    assert_eq!(code, 0);
    assert!(echoes(&mut s, b"through socks").await);
    assert_eq!(
        server.count(&format!("direct-tcpip:127.0.0.1:{}", echo.port())),
        1
    );

    // Nothing listens there: the server can't connect, the client is told so.
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let (_s, code) = socks(fwd.local_addr(), closed).await;
    assert_eq!(code, 5);
}

/// `-R`: the server listens and its connections come back to a destination on this machine; only that port's
/// channels are admitted, and after the handle is dropped they are refused.
#[tokio::test]
async fn remote_forward_carries_server_connections_back_and_stops_on_drop() {
    let server = server(41, true);
    let (conn, _d) = signed_in(&server).await;
    let echo = echo_server().await;
    let fwd = conn
        .forward_remote(RemoteForward::new(0, "127.0.0.1", echo.port()))
        .await
        .unwrap();
    let port = fwd.port();
    assert!(port > 0);
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    assert!(echoes(&mut s, b"back home").await);
    drop(s);

    drop(fwd);
    tokio::time::sleep(Duration::from_millis(100)).await;
    // The test server keeps listening (it ignores cancel); the client refuses the channel, so nothing echoes.
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    assert!(!echoes(&mut s, b"after drop").await);
}

/// REG-034: the server receives a loopback bind request unless a network bind is explicitly selected.
#[tokio::test]
async fn remote_forward_requests_loopback_with_an_ephemeral_port_by_default() {
    let server = server(47, true);
    let (conn, _d) = signed_in(&server).await;
    let _forward = conn
        .forward_remote(RemoteForward::new(0, "127.0.0.1", 80))
        .await
        .unwrap();
    let requests: Vec<_> = server
        .events()
        .into_iter()
        .filter(|e| e.starts_with("tcpip-forward:"))
        .collect();
    assert_eq!(requests, ["tcpip-forward:localhost:0"]);
}

/// A server that won't listen (AllowTcpForwarding no, port in use) is a typed error naming the bind, never a hang.
#[tokio::test]
async fn a_refused_remote_forward_is_an_error() {
    let server = server(42, false);
    let (conn, _d) = signed_in(&server).await;
    match conn
        .forward_remote(RemoteForward::new(18080, "127.0.0.1", 80))
        .await
    {
        Err(Error::Forward(m)) => assert!(m.contains("refused") && m.contains("18080"), "{m}"),
        Err(e) => panic!("{e}"),
        Ok(_) => panic!("expected a refusal"),
    }
    assert!(matches!(
        conn.forward_remote(RemoteForward::new(1, "-oProxyCommand=x", 80))
            .await,
        Err(Error::Forward(_))
    ));
}

/// M6 caps: a forward carries at most `max_connections` at once; one more is closed at once, and a place frees when a
/// connection ends.
#[tokio::test]
async fn a_forward_carries_at_most_its_connection_cap() {
    let server = server(43, false);
    let (conn, _d) = signed_in(&server).await;
    let echo = echo_server().await;
    let fwd = conn
        .forward_dynamic(DynamicForward {
            max_connections: 1,
            ..DynamicForward::default()
        })
        .await
        .unwrap();
    let (mut first, code) = socks(fwd.local_addr(), echo).await;
    assert_eq!(code, 0);
    assert!(echoes(&mut first, b"one").await);
    // The second is dropped before the SOCKS greeting is answered.
    let mut second = tokio::net::TcpStream::connect(fwd.local_addr())
        .await
        .unwrap();
    let _ = second.write_all(&[5, 1, 0]).await;
    let mut b = [0u8; 2];
    let r = tokio::time::timeout(Duration::from_secs(5), second.read(&mut b)).await;
    assert!(matches!(r, Ok(Ok(0)) | Ok(Err(_))), "{r:?}");
    drop(first);
    // The place frees once the first one is gone.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let mut s = tokio::net::TcpStream::connect(fwd.local_addr())
            .await
            .unwrap();
        if s.write_all(&[5, 1, 0]).await.is_ok() {
            let mut m = [0u8; 2];
            if let Ok(Ok(2)) = tokio::time::timeout(Duration::from_secs(1), s.read(&mut m)).await {
                assert_eq!(m, [5, 0]);
                break;
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the place never freed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
