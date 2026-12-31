//! Issue #335: dynamic (SOCKS5) and remote forwards over the connection, against the in-process server.

mod support;

use myxterm_ssh::{
    AgentSource, ConnectConfig, DynamicForward, Error, HopConfig, KnownHosts, RemoteForward,
    Visitors, connect,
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
    assert_eq!(server.count("tcpip-forward:localhost:0"), 1);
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

/// A destination that must know its guests: it learns where the server says each one comes from and by which address of
/// this machine it arrives; one that it refuses never gets here.
#[tokio::test]
async fn a_remote_forward_tells_who_comes() {
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Near {
        asked: Mutex<Vec<Option<SocketAddr>>>,
        joined: Mutex<Vec<(Option<SocketAddr>, SocketAddr)>>,
    }
    impl Visitors for Near {
        fn admit(&self, from: Option<SocketAddr>) -> bool {
            self.asked.lock().unwrap().push(from);
            from.is_some_and(|a| a.ip().is_loopback())
        }
        fn joined(&self, from: Option<SocketAddr>, through: SocketAddr) {
            self.joined.lock().unwrap().push((from, through));
        }
    }

    let server = TestServer::start(
        44,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw".into()),
            remote_forward: true,
            claims: vec!["203.0.113.7".into(), "somewhere".into(), "::1".into()],
            ..Default::default()
        },
    );
    let (conn, _d) = signed_in(&server).await;
    let here = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let near = Arc::new(Near::default());
    let to = here.local_addr().unwrap().port();
    let fwd = conn
        .forward_remote_for(RemoteForward::new(0, "127.0.0.1", to), near.clone())
        .await
        .unwrap();
    for _ in 0..2 {
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", fwd.port()))
            .await
            .unwrap();
        assert!(!echoes(&mut s, b"from far away").await);
    }
    assert!(near.joined.lock().unwrap().is_empty());
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", fwd.port()))
        .await
        .unwrap();
    let from = s.local_addr().unwrap().port();
    s.write_all(b"hello").await.unwrap();
    let (mut guest, peer) = tokio::time::timeout(Duration::from_secs(5), here.accept())
        .await
        .unwrap()
        .unwrap();
    let mut buf = [0u8; 5];
    guest.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"hello");
    let origin = |ip: &str, p| Some(SocketAddr::new(ip.parse().unwrap(), p));
    // Told before the first byte, so it is there by now.
    assert_eq!(*near.joined.lock().unwrap(), [(origin("::1", from), peer)]);
    let asked = near.asked.lock().unwrap();
    assert_eq!(asked.len(), 3);
    assert_eq!(
        asked[0].unwrap().ip().to_string(),
        "203.0.113.7",
        "as the server said"
    );
    assert_eq!(asked[1], None);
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

/// Issue #335 (Fable M3, test 4): stopping a remote forward and waiting refuses its channels at once and asks the
/// server to stop listening; it returns whether the server answered.
#[tokio::test]
async fn a_remote_forward_stopped_and_awaited_refuses_its_channels() {
    let server = server(43, true);
    let (conn, _d) = signed_in(&server).await;
    let echo = echo_server().await;
    let fwd = conn
        .forward_remote(RemoteForward::new(0, "127.0.0.1", echo.port()))
        .await
        .unwrap();
    let port = fwd.port();
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    assert!(echoes(&mut s, b"before stop").await);
    drop(s);
    let started = std::time::Instant::now();
    let _confirmed = fwd.stop_and_wait().await;
    assert!(
        started.elapsed() <= myxterm_ssh::REMOTE_CANCEL_TIMEOUT + Duration::from_secs(1),
        "bounded by the cancel timeout"
    );
    // The test server keeps its listener; the client refuses the channel the moment stop returns.
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    assert!(!echoes(&mut s, b"after stop").await);
}
