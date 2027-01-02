use super::*;
use crate::link::Host;
use std::sync::Mutex;
use tokio::sync::Notify;

const CANARY: &str = "code=CANARY-4711";

/// The server: a command that listens on a port of its loopback, or nobody.
struct Server {
    at: Option<std::net::SocketAddr>,
    refuse: Refused,
    opened: AtomicUsize,
    end: Arc<Notify>,
}

impl Server {
    fn new(at: Option<std::net::SocketAddr>) -> Arc<Server> {
        Arc::new(Server {
            at,
            refuse: Refused::Nobody,
            opened: AtomicUsize::new(0),
            end: Arc::default(),
        })
    }
}

impl Open for Server {
    fn open(&self) -> Coming<Result<Box<dyn Stream>, Refused>> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        let (at, refuse) = (self.at, self.refuse);
        Box::pin(async move {
            let s = TcpStream::connect(at.ok_or(refuse)?).await;
            s.map(|s| Box::new(s) as Box<dyn Stream>)
                .map_err(|_| refuse)
        })
    }

    fn ended(&self) -> Coming<()> {
        let end = self.end.clone();
        Box::pin(async move { end.notified().await })
    }
}

/// A command that answers `serves` requests and then stops listening. What it was asked is in the list.
async fn command(serves: usize) -> (std::net::SocketAddr, Arc<Mutex<Vec<String>>>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listen");
    let at = l.local_addr().expect("address");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let list = asked.clone();
    tokio::spawn(async move {
        for _ in 0..serves {
            let (mut s, _) = l.accept().await.expect("accept");
            let mut buf = vec![0u8; 4096];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let text = String::from_utf8_lossy(&buf[..n]).into_owned();
            list.lock().expect("list").push(text);
            let _ = s.write_all(b"HTTP/1.0 200 OK\r\n\r\nsigned in").await;
        }
    });
    (at, asked)
}

fn quick() -> Limits {
    Limits {
        most: Duration::from_secs(5),
        after_use: Duration::from_millis(150),
        silent: Duration::from_millis(400),
        open: Duration::from_secs(2),
        connections: 2,
    }
}

fn redirect() -> Family {
    Family::Redirect {
        page: "oidc.example".into(),
    }
}

fn words() -> Words {
    Words {
        nobody: "Nobody answers on web-1.".into(),
        forbidden: "web-1 allows no forwards.".into(),
    }
}

fn begin(family: &Family, server: Arc<dyn Open>, limits: Limits) -> Back {
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").expect("a port");
        l.local_addr().expect("address").port()
    };
    let l = crate::listen(Host::V4, port).expect("free");
    start(&Handle::current(), l, family, server, words(), limits).expect("start")
}

async fn browser(port: u16) -> std::io::Result<String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).await?;
    s.write_all(format!("GET /cb?{CANARY} HTTP/1.1\r\n\r\n").as_bytes())
        .await?;
    let mut out = String::new();
    s.read_to_string(&mut out).await?;
    Ok(out)
}

async fn end(b: &Back) -> End {
    let mut now = b.now();
    let n = tokio::time::timeout(Duration::from_secs(8), now.wait_for(|n| n.ended.is_some()))
        .await
        .expect("it ends")
        .map(|n| n.ended);
    n.expect("said").expect("ended")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_answer_comes_to_the_command_and_the_port_closes() {
    let (at, asked) = command(1).await;
    let server = Server::new(Some(at));
    let b = begin(&redirect(), server, quick());
    let port = b.port;
    assert!(browser(port).await.expect("page").ends_with("signed in"));
    assert!(asked.lock().expect("list")[0].contains(CANARY));
    assert_eq!(end(&b).await, End::Used);
    assert!(browser(port).await.is_err(), "nobody listens any more");
    assert!(crate::listen(Host::V4, port).is_ok(), "the port is free");
    assert!(!format!("{:?}", b.now().borrow()).contains("CANARY"));
}

/// Review M2: a command that serves one connection must not lose it to a browser that only connects.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_says_nothing_never_reaches_the_server() {
    let (at, asked) = command(1).await;
    let server = Server::new(Some(at));
    let b = begin(&redirect(), server.clone(), quick());
    drop(TcpStream::connect(("127.0.0.1", b.port)).await.expect("up"));
    let held = TcpStream::connect(("127.0.0.1", b.port)).await.expect("up");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(server.opened.load(Ordering::SeqCst), 0);
    assert!(browser(b.port).await.expect("page").ends_with("signed in"));
    assert_eq!(asked.lock().expect("list").len(), 1);
    drop(held);
}

#[tokio::test(flavor = "multi_thread")]
async fn nobody_there_is_said_in_the_browser_and_in_the_pane() {
    let b = begin(&redirect(), Server::new(None), quick());
    let page = browser(b.port).await.expect("page");
    assert!(page.starts_with("HTTP/1.1 502"));
    assert!(page.ends_with("Nobody answers on web-1."), "{page}");
    assert!(
        !page.contains("CANARY"),
        "nothing of the request comes back"
    );
    let mut now = b.now();
    let n = *now
        .wait_for(|n| n.refused.is_some())
        .await
        .expect("it says so");
    assert_eq!(n.refused, Some(Refused::Nobody));
    assert_eq!(n.ended, None, "the command may still be starting");

    let forbidden = Arc::new(Server {
        refuse: Refused::Forbidden,
        at: None,
        opened: AtomicUsize::new(0),
        end: Arc::default(),
    });
    let b = begin(&redirect(), forbidden, quick());
    assert!(
        browser(b.port)
            .await
            .expect("page")
            .ends_with("no forwards.")
    );
}

/// What `ssh -W` does when nobody is there: a stream that ends without a byte.
#[tokio::test(flavor = "multi_thread")]
async fn a_stream_without_an_answer_counts_as_nobody() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listen");
    let at = l.local_addr().expect("address");
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.expect("accept");
        let _ = s.read(&mut [0u8; 4096]).await;
    });
    let b = begin(&redirect(), Server::new(Some(at)), quick());
    assert!(
        browser(b.port)
            .await
            .expect("page")
            .contains("Nobody answers")
    );
}

/// A server that never says whether it connects holds the browser for a while only.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_never_answers_the_question_counts_as_nobody() {
    struct Silent;
    impl Open for Silent {
        fn open(&self) -> Coming<Result<Box<dyn Stream>, Refused>> {
            Box::pin(std::future::pending())
        }
        fn ended(&self) -> Coming<()> {
            Box::pin(std::future::pending())
        }
    }
    let limits = Limits {
        open: Duration::from_millis(200),
        ..quick()
    };
    let b = begin(&redirect(), Arc::new(Silent), limits);
    let page = tokio::time::timeout(Duration::from_secs(3), browser(b.port)).await;
    let page = page.expect("in time").expect("page");
    assert!(page.contains("Nobody answers"), "{page}");
}

/// Review M3: an address on the server itself may lead on to a page where the sign-in takes minutes.
#[tokio::test(flavor = "multi_thread")]
async fn an_address_on_the_server_stays_open_until_the_command_has_gone() {
    let (at, _) = command(2).await;
    let b = begin(&Family::Loopback, Server::new(Some(at)), quick());
    assert!(browser(b.port).await.expect("first").ends_with("signed in"));
    tokio::time::sleep(quick().after_use * 3).await;
    assert!(browser(b.port).await.expect("later").ends_with("signed in"));
    let gone = browser(b.port).await.expect("page");
    assert!(gone.contains("Nobody answers"));
    assert_eq!(end(&b).await, End::Gone);
}

/// A14: a server that holds the stream open doesn't keep the port open.
#[tokio::test(flavor = "multi_thread")]
async fn the_time_ends_it_with_a_connection_open() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listen");
    let at = l.local_addr().expect("address");
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.expect("accept");
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
        std::future::pending::<()>().await;
    });
    let limits = Limits {
        most: Duration::from_millis(600),
        ..quick()
    };
    let b = begin(&redirect(), Server::new(Some(at)), limits);
    let open = tokio::spawn(browser(b.port));
    assert_eq!(end(&b).await, End::Time);
    let cut = tokio::time::timeout(Duration::from_secs(2), open).await;
    assert!(cut.is_ok(), "the open connection was closed with it");
}

#[tokio::test(flavor = "multi_thread")]
async fn it_ends_with_the_connection_and_with_stop() {
    let server = Server::new(None);
    let b = begin(&redirect(), server.clone(), quick());
    server.end.notify_one();
    assert_eq!(end(&b).await, End::Connection);

    let b = begin(&redirect(), Server::new(None), quick());
    let port = b.port;
    b.stop().await;
    assert!(crate::listen(Host::V4, port).is_ok(), "free after stop");

    let b = begin(&redirect(), Server::new(None), quick());
    let port = b.port;
    drop(b);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(browser(port).await.is_err(), "and when it is dropped");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_few_connections_at_a_time() {
    let server = Server::new(None);
    let b = begin(&redirect(), server, quick());
    let mut held = Vec::new();
    for _ in 0..2 {
        held.push(TcpStream::connect(("127.0.0.1", b.port)).await.expect("up"));
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    let third = browser(b.port).await;
    assert!(third.map_or(true, |p| p.is_empty()), "closed at once");
}

/// A10 and review S7: the request has the code of the sign-in in it. Nothing in this crate writes anywhere but to the two
/// streams.
#[test]
fn nothing_is_logged() {
    for src in [
        include_str!("relay.rs"),
        include_str!("link.rs"),
        include_str!("life.rs"),
        include_str!("port.rs"),
    ] {
        for word in [
            "println!",
            "dbg!",
            "log::",
            "tracing::",
            "std::fs",
            "File::",
        ] {
            assert!(!src.contains(word), "{word}");
        }
    }
}
