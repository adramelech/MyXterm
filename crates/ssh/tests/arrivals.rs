//! A remote forward asks before it connects to a port of this computer: a far host would else be "this computer" to the
//! built-in servers (their security review, M9). A test program of its own: there is one question for the whole program.

mod support;

use myxterm_ssh::{
    AgentSource, Arrival, ConnectConfig, HopConfig, KnownHosts, May, RemoteForward,
    ask_before_arrivals, connect,
};
use russh::MethodKind;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::Duration;
use support::*;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

static ASKED: Mutex<Vec<(String, u16, SocketAddr)>> = Mutex::new(Vec::new());
static YES: Mutex<bool> = Mutex::new(false);
/// Nobody of ours is there at the first question, and somebody is at the second.
static BEGINS: Mutex<Option<u32>> = Mutex::new(None);
/// Said before the connection was made; empty again when it is over.
static TOLD: Mutex<Vec<(SocketAddr, SocketAddr)>> = Mutex::new(Vec::new());

struct Kept;
impl Drop for Kept {
    fn drop(&mut self) {
        TOLD.lock().unwrap().clear();
    }
}

fn may(a: Arrival<'_>) -> May {
    let mut asked = ASKED.lock().unwrap();
    asked.push((a.host.to_string(), a.port, a.to));
    let by = a.by.unwrap();
    if let Some(n) = BEGINS.lock().unwrap().as_mut() {
        // "localhost" may be ::1 first, where nobody listens.
        *n += u32::from(a.to.is_ipv4());
        return if *n <= 1 { May::Yes } else { May::No };
    }
    match *YES.lock().unwrap() {
        true => May::Announced(Box::new(move |through| {
            TOLD.lock().unwrap().push((by, through));
            Box::new(Kept)
        })),
        false => May::No,
    }
}

#[tokio::test]
async fn a_remote_forward_asks_before_it_connects() {
    ask_before_arrivals(may);
    let server = TestServer::start(
        43,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw".into()),
            remote_forward: true,
            ..Default::default()
        },
    );
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    KnownHosts::add(&kh, "127.0.0.1", server.port(), &server.host_key, false).unwrap();
    let mut c = ConnectConfig::new(HopConfig::new("127.0.0.1", server.port(), "t"), vec![kh]);
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(5);
    let conn = connect(c, ScriptBroker::new(vec![password("pw")]))
        .await
        .unwrap();
    let here = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = here.local_addr().unwrap();
    // By name: every address it stands for is asked about, and only such a one is connected to.
    let fwd = conn
        .forward_remote(RemoteForward::new(0, "localhost", at.port()))
        .await
        .unwrap();
    let come = || tokio::net::TcpStream::connect(("127.0.0.1", fwd.port()));
    let mut s = come().await.unwrap();
    let mut b = [0; 1];
    let end = tokio::time::timeout(Duration::from_secs(5), s.read(&mut b)).await;
    assert!(matches!(end, Ok(Ok(0) | Err(_))), "cut off: {end:?}");
    {
        let asked = ASKED.lock().unwrap();
        assert_eq!(asked.len(), 1, "a no is for the whole connection");
        assert_eq!(
            (asked[0].0.as_str(), asked[0].1),
            ("127.0.0.1", server.port())
        );
        assert_eq!(asked[0].2.port(), at.port());
    }
    *YES.lock().unwrap() = true;
    let mut s = come().await.unwrap();
    s.write_all(b"x").await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(5), here.accept()).await;
    let (mut got, peer) = got.unwrap().unwrap();
    // The server on this side can look up who it is as soon as it sees the connection.
    let far = s.local_addr().unwrap();
    assert_eq!(*TOLD.lock().unwrap(), [(far, peer)]);
    got.read_exact(&mut b).await.unwrap();
    assert_eq!(&b, b"x");
    drop((s, got));
    // A server that begins to listen between the question and the connection (code review R1, C-M3).
    *BEGINS.lock().unwrap() = Some(0);
    let mut s = come().await.unwrap();
    s.write_all(b"x").await.unwrap();
    let got = tokio::time::timeout(Duration::from_secs(5), here.accept()).await;
    let (mut got, _) = got.unwrap().unwrap();
    let end = tokio::time::timeout(Duration::from_secs(5), got.read(&mut b)).await;
    assert!(matches!(end, Ok(Ok(0) | Err(_))), "no byte came: {end:?}");
    assert_eq!(*BEGINS.lock().unwrap(), Some(2));
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if TOLD.lock().unwrap().is_empty() {
            return;
        }
    }
    panic!("the word about it stays after its end");
}
