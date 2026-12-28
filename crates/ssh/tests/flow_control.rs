//! F-COR-1 release-gate tests (ADR-0004 point 5, FLOW_CONTROL_R1 "Gate tests"): consumer-driven SSH flow control
//! against the in-process russh server. A fast honest server and a slow (or paused) consumer: the channel survives,
//! memory stays within one window, the server is paused by the protocol, and the data arrives byte-exact afterwards.
//! A peer that sends beyond its window is closed with its own reason; the memory cap is a separate backstop.
//!
//! Volume: `MXT_FLOW_TEST_BYTES` (default 16 MiB = 8 windows; CI sets 128 MiB) and the pause `MXT_FLOW_TEST_PAUSE_MS`
//! (default 1500; CI 5000).

mod support;

use myxterm_ssh::{
    AgentSource, CHANNEL_WINDOW, ChannelCloseReason, ChannelEvent, ChannelReader, ConnectConfig,
    Connection, HopConfig, KnownHosts, LocalForward, Pty, connect,
};
use russh::MethodKind;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const W: u64 = CHANNEL_WINDOW as u64;
/// Bookkeeping on top of one window of payload in the engine queue (64 B per event; events are at least 4 KiB or
/// coalesced up to 64 KiB).
const SLACK: usize = 64 * 1024;

fn bytes() -> u64 {
    std::env::var("MXT_FLOW_TEST_BYTES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(16 * 1024 * 1024)
}

fn pause() -> Duration {
    Duration::from_millis(
        std::env::var("MXT_FLOW_TEST_PAUSE_MS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1500),
    )
}

fn opts(seed: u8) -> (ServerOpts, russh::keys::PrivateKey) {
    let key = ed25519(seed + 100);
    (
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(key.public_key().clone()),
            pattern: true,
            ..Default::default()
        },
        key,
    )
}

fn config(server: &TestServer, dir: &Path, key: &russh::keys::PrivateKey) -> ConnectConfig {
    let kh = dir.join("known_hosts");
    KnownHosts::add(&kh, "127.0.0.1", server.port(), &server.host_key, false).unwrap();
    let id = write_key(dir, "id", key);
    let mut c = ConnectConfig::new(
        HopConfig::new("127.0.0.1", server.port(), "tester").with_identity_file(id),
        vec![kh],
    );
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(5);
    c
}

async fn setup_with(
    seed: u8,
    tweak: impl FnOnce(&mut ServerOpts),
    cfg: impl FnOnce(&mut ConnectConfig),
) -> (TestServer, Connection, tempfile::TempDir) {
    let (mut o, key) = opts(seed);
    tweak(&mut o);
    let server = TestServer::start(seed, o);
    let d = tempfile::tempdir().unwrap();
    let mut c = config(&server, d.path(), &key);
    cfg(&mut c);
    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
    (server, conn, d)
}

async fn setup(seed: u8) -> (TestServer, Connection, tempfile::TempDir) {
    setup_with(seed, |_| {}, |_| {}).await
}

async fn eventually(what: &str, limit: Duration, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < limit, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn echo(shell: &mut myxterm_ssh::Shell, msg: &[u8]) -> Duration {
    let t = Instant::now();
    shell.write(msg).await.unwrap();
    let mut got = Vec::new();
    while got.len() < msg.len() {
        match tokio::time::timeout(Duration::from_secs(5), shell.recv())
            .await
            .expect("shell echo stalled")
        {
            Some(ChannelEvent::Data(d)) => got.extend_from_slice(&d),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(got, msg);
    t.elapsed()
}

/// Reads pattern data to the end of the channel, checking every byte; returns the count.
async fn read_pattern(r: &mut ChannelReader) -> u64 {
    let mut at = 0u64;
    loop {
        match tokio::time::timeout(Duration::from_secs(30), r.recv())
            .await
            .expect("pattern read stalled")
        {
            Some(ChannelEvent::Data(d)) => {
                check_pattern(at, &d);
                at += d.len() as u64;
            }
            Some(_) => {}
            None => return at,
        }
    }
}

fn no_clamp() {
    assert_eq!(
        russh::window_credit_clamped_bytes(),
        0,
        "a window credit was cut by the clamp: engine accounting is off"
    );
}

/// Gate (a) + wire-level proof + content integrity + idle: a paused consumer keeps the channel, the server is held at
/// exactly one window (its writer reserves our grant before sending), the shell beside it keeps echoing, and after
/// resuming every byte arrives in order. Once drained, no credit traffic happens while idle.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paused_consumer_keeps_the_channel_and_resumes_byte_exact() {
    let (server, conn, _d) = setup(40).await;
    let mut shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    echo(&mut shell, b"warm-up\n").await;
    let total = bytes();
    let mut flood = conn
        .exec_command(&format!("pattern {total} 32768"))
        .await
        .unwrap();

    let t = Instant::now();
    let mut worst = Duration::ZERO;
    while t.elapsed() < pause() {
        worst = worst.max(echo(&mut shell, b"ping\n").await);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        worst < Duration::from_millis(500),
        "shell echo {worst:?} while a channel is paused"
    );
    eventually(
        "the server to use up the window",
        Duration::from_secs(5),
        || server.sent.load(Ordering::SeqCst) >= W,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        server.sent.load(Ordering::SeqCst),
        W,
        "the server sent more than one window to a consumer that took nothing"
    );
    assert!(
        flood.reader.close_reason().is_none(),
        "the channel was closed"
    );
    let buffered = flood.reader.buffered();
    assert!(buffered <= W as usize + SLACK, "buffered {buffered}");

    let t = Instant::now();
    let got = read_pattern(&mut flood.reader).await;
    let secs = t.elapsed().as_secs_f64();
    eprintln!(
        "resumed: {} MiB in {secs:.2} s ({:.0} MiB/s)",
        got / (1 << 20),
        got as f64 / (1 << 20) as f64 / secs
    );
    assert_eq!(got, total);
    assert_eq!(
        flood.reader.close_reason(),
        Some(ChannelCloseReason::Closed)
    );
    echo(&mut shell, b"after\n").await;

    // Idle: no credit traffic once everything is consumed.
    let before = server.adjusts.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        server.adjusts.load(Ordering::SeqCst),
        before,
        "WINDOW_ADJUST while idle"
    );
    no_clamp();
}

/// Control messages between the data (here a WINDOW_ADJUST every few packets, because the client uploads on the channel
/// whose output nobody reads) are no data and have no window of their own: hundreds of them must not hold up the
/// session either. russh's own queue has a slot for each and makes the session wait when they run out
/// (docs/design/RUSSH_0_67.md), which is why the engine always drains it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn control_messages_to_a_paused_consumer_do_not_stall_the_session() {
    let (server, conn, _d) = setup_with(52, |o| o.window = Some(8 * 1024), |_| {}).await;
    let mut beside = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    let paused = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    let (mut rd, wr) = paused.split();
    let total = W / 2; // the echo fits the window: only the messages between can stall anything
    let upload = tokio::spawn(async move {
        let mut at = 0u64;
        while at < total {
            let block: Vec<u8> = (at..at + 512).map(pattern_byte).collect();
            wr.write(&block).await.unwrap();
            at += 512;
        }
        wr
    });
    let t = Instant::now();
    let mut worst = Duration::ZERO;
    while !upload.is_finished() {
        assert!(t.elapsed() < Duration::from_secs(60), "the upload stalled");
        worst = worst.max(echo(&mut beside, b"ping\n").await);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let wr = upload.await.unwrap();
    assert!(worst < Duration::from_millis(500), "shell echo {worst:?}");
    let mut at = 0u64;
    while at < total {
        match tokio::time::timeout(Duration::from_secs(10), rd.recv()).await {
            Ok(Some(ChannelEvent::Data(d))) => {
                check_pattern(at, &d);
                at += d.len() as u64;
            }
            other => panic!("{other:?} at {at}"),
        }
    }
    echo(&mut beside, b"after\n").await;
    drop((wr, server));
    no_clamp();
}

/// Tiny packets (1 byte and 32 bytes, several windows' worth queued by the server) into a paused consumer: coalescing
/// keeps the queue within one window plus bookkeeping, nothing is closed, the data arrives byte-exact.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tiny_packet_flood_to_a_paused_consumer_stays_bounded() {
    let (server, conn, _d) = setup(41).await;
    for (packet, total) in [(1u64, W + 256 * 1024), (32, 3 * W)] {
        let start = server.sent.load(Ordering::SeqCst);
        let mut flood = conn
            .exec_command(&format!("pattern {total} {packet}"))
            .await
            .unwrap();
        eventually("one window", Duration::from_secs(60), || {
            server.sent.load(Ordering::SeqCst) - start >= W
        })
        .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(
            server.sent.load(Ordering::SeqCst) - start,
            W,
            "{packet}-byte packets"
        );
        let buffered = flood.reader.buffered();
        assert!(
            buffered <= W as usize + SLACK,
            "{packet}-byte packets: buffered {buffered}"
        );
        assert!(flood.reader.close_reason().is_none());
        assert_eq!(read_pattern(&mut flood.reader).await, total);
        assert_eq!(
            flood.reader.close_reason(),
            Some(ChannelCloseReason::Closed)
        );
    }
    no_clamp();
}

/// FLOW_CONTROL_R1 M1: a reader dropped with a full queue while its writer stays alive credits what was queued, and
/// everything after it, so the remote command finishes. A credit that arrives after the channel closed is harmless.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropped_reader_keeps_the_server_moving_and_late_credit_is_harmless() {
    let (server, conn, _d) = setup(42).await;
    let exec = conn
        .exec_command(&format!("pattern {} 32768", 3 * W))
        .await
        .unwrap();
    eventually("one window", Duration::from_secs(5), || {
        server.sent.load(Ordering::SeqCst) >= W
    })
    .await;
    let myxterm_ssh::Exec { reader, writer } = exec;
    drop(reader);
    eventually("the rest of the stream", Duration::from_secs(10), || {
        server.sent.load(Ordering::SeqCst) >= 3 * W
    })
    .await;
    drop(writer);

    // Closed before its reader goes: the credit for the unread data goes to a channel russh no longer has.
    let before = server.sent.load(Ordering::SeqCst);
    let small = conn.exec_command("pattern 65536 32768").await.unwrap();
    eventually("the small stream", Duration::from_secs(5), || {
        server.sent.load(Ordering::SeqCst) >= before + 65536
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(small);
    let mut shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    echo(&mut shell, b"still connected\n").await;
    no_clamp();
}

/// Gate (d), violation path: the engine is told to assume a smaller window than russh grants, so an honest server
/// "exceeds" it. That channel closes with `WindowViolation`, gets no more window (the server stays at one window even
/// after the queue is read), and the shell on the same connection keeps working.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn window_violation_closes_only_that_channel_and_stops_credit() {
    let assumed = 256 * 1024;
    let (server, conn, _d) =
        setup_with(43, |_| {}, |c| c.test_assumed_window = Some(assumed)).await;
    let mut shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    let mut flood = conn
        .exec_command(&format!("pattern {} 32768", 3 * W))
        .await
        .unwrap();
    eventually("one window", Duration::from_secs(5), || {
        server.sent.load(Ordering::SeqCst) >= W
    })
    .await;
    let got = read_pattern(&mut flood.reader).await;
    assert!(
        got <= u64::from(assumed),
        "{got} bytes delivered past the violation"
    );
    assert_eq!(
        flood.reader.close_reason(),
        Some(ChannelCloseReason::WindowViolation { window: assumed })
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        server.sent.load(Ordering::SeqCst),
        W,
        "credit after a violation"
    );
    echo(&mut shell, b"shell unaffected\n").await;
}

/// The memory cap is a separate backstop with its own reason (here forced below one window, violation check off).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn memory_cap_is_a_separate_backstop() {
    let cap = 1024 * 1024;
    let (_server, conn, _d) = setup_with(
        44,
        |_| {},
        |c| {
            c.test_assumed_window = Some(u32::MAX);
            c.channel_byte_cap = cap;
        },
    )
    .await;
    let mut shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    let mut flood = conn
        .exec_command(&format!("pattern {} 32768", 2 * W))
        .await
        .unwrap();
    // Paused (nothing read) until the queue passes the cap and the channel is cut.
    eventually("the cut", Duration::from_secs(5), || {
        flood.reader.close_reason().is_some()
    })
    .await;
    let got = read_pattern(&mut flood.reader).await;
    assert!(got <= cap as u64, "{got}");
    assert_eq!(
        flood.reader.close_reason(),
        Some(ChannelCloseReason::Overflow { cap })
    );
    echo(&mut shell, b"shell unaffected\n").await;
}

/// Rekeys during a paused and then a resumed flood, server-initiated (every 1 MiB) and client-initiated (asked for
/// while paused and while reading): credits wait out each key exchange, nothing closes or wedges, the stream is
/// byte-exact. (That a rekey really ran is not observable without a hook in russh; its byte limit forces them.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rekey_during_paused_and_resumed_flood() {
    let (server, conn, _d) = setup_with(45, |o| o.rekey_bytes = Some(1024 * 1024), |_| {}).await;
    let conn = std::sync::Arc::new(conn);
    let total = bytes();
    let mut flood = conn
        .exec_command(&format!("pattern {total} 32768"))
        .await
        .unwrap();
    eventually("one window", Duration::from_secs(5), || {
        server.sent.load(Ordering::SeqCst) >= W
    })
    .await;
    conn.test_rekey().await.unwrap();
    tokio::time::sleep(pause() / 2).await;
    let c2 = conn.clone();
    let rekeys = tokio::spawn(async move {
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(30)).await;
            c2.test_rekey().await.unwrap();
        }
    });
    assert_eq!(read_pattern(&mut flood.reader).await, total);
    assert_eq!(
        flood.reader.close_reason(),
        Some(ChannelCloseReason::Closed)
    );
    rekeys.await.unwrap();
    let mut shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    echo(&mut shell, b"after rekeys\n").await;
    no_clamp();
}

/// A local TCP server that writes `total` pattern bytes to each connection, then closes it.
async fn pattern_tcp(total: u64) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut at = 0u64;
                while at < total {
                    let n = (total - at).min(64 * 1024);
                    let block: Vec<u8> = (at..at + n).map(pattern_byte).collect();
                    if s.write_all(&block).await.is_err() {
                        return;
                    }
                    at += n;
                }
            });
        }
    });
    addr
}

async fn read_stream_pattern(r: &mut (impl AsyncReadExt + Unpin)) -> u64 {
    let mut buf = vec![0u8; 64 * 1024];
    let mut at = 0u64;
    loop {
        let n = tokio::time::timeout(Duration::from_secs(30), r.read(&mut buf))
            .await
            .expect("stream read stalled")
            .unwrap();
        if n == 0 {
            return at;
        }
        check_pattern(at, &buf[..n]);
        at += n as u64;
    }
}

/// Gate: a forward whose local peer stops reading stalls its remote sender (no close), the shell keeps echoing, and
/// the data arrives byte-exact when the peer reads again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn forward_with_a_stalled_local_peer_stalls_instead_of_closing() {
    let (_server, conn, _d) = setup(46).await;
    let total = bytes();
    let target = pattern_tcp(total).await;
    let fwd = conn
        .forward_local(LocalForward::new("127.0.0.1", target.port()))
        .await
        .unwrap();
    let mut shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    let mut local = tokio::net::TcpStream::connect(fwd.local_addr())
        .await
        .unwrap();
    let t = Instant::now();
    while t.elapsed() < pause() {
        echo(&mut shell, b"ping\n").await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(read_stream_pattern(&mut local).await, total);
    echo(&mut shell, b"after\n").await;
    no_clamp();
}

/// Gate: every channel kind moves more than three windows (a path that forgot to credit stalls after one): shell,
/// exec, exec stream, SFTP download, direct-tcpip, and a jump hop. X11 is in tests/x11.rs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_channel_kind_moves_more_than_three_windows() {
    let n = 4 * W;
    let sftp = [
        "/usr/libexec/sftp-server",
        "/usr/lib/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
    ]
    .into_iter()
    .map(std::path::PathBuf::from)
    .find(|p| p.exists());
    let (server, conn, d) = setup_with(47, |o| o.sftp_server = sftp.clone(), |_| {}).await;

    // Shell: write 4 windows, read the echo back at the same time.
    let shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    let (mut rd, wr) = shell.split();
    let writer = tokio::spawn(async move {
        let mut at = 0u64;
        while at < n {
            let k = (n - at).min(32 * 1024);
            let block: Vec<u8> = (at..at + k).map(pattern_byte).collect();
            wr.write(&block).await.unwrap();
            at += k;
        }
        wr
    });
    let mut at = 0u64;
    while at < n {
        match tokio::time::timeout(Duration::from_secs(30), rd.recv())
            .await
            .expect("shell echo")
        {
            Some(ChannelEvent::Data(d)) => {
                check_pattern(at, &d);
                at += d.len() as u64;
            }
            other => panic!("{other:?}"),
        }
    }
    drop(writer.await.unwrap());

    // Exec.
    let mut exec = conn
        .exec_command(&format!("pattern {n} 32768"))
        .await
        .unwrap();
    assert_eq!(read_pattern(&mut exec.reader).await, n, "exec");

    // Exec stream.
    let mut st = conn
        .open_exec_stream(&format!("pattern {n} 32768"))
        .await
        .unwrap();
    assert_eq!(read_stream_pattern(&mut st).await, n, "exec stream");

    // SFTP download.
    if sftp.is_some() {
        let file = d.path().join("big");
        std::fs::write(&file, (0..n).map(pattern_byte).collect::<Vec<u8>>()).unwrap();
        let s = conn.open_sftp().await.unwrap();
        let mut f = s.open(file.to_str().unwrap()).await.unwrap();
        assert_eq!(read_stream_pattern(&mut f).await, n, "sftp");
    } else {
        eprintln!("SKIP sftp: no sftp-server on this machine");
    }

    // direct-tcpip.
    let target = pattern_tcp(n).await;
    let fwd = conn
        .forward_local(LocalForward::new("127.0.0.1", target.port()))
        .await
        .unwrap();
    let mut local = tokio::net::TcpStream::connect(fwd.local_addr())
        .await
        .unwrap();
    assert_eq!(read_stream_pattern(&mut local).await, n, "direct-tcpip");
    drop(conn);

    // Jump hop: the inner transport runs over a pumped direct-tcpip stream of the outer one.
    let (o, key) = opts(48);
    let target = TestServer::start(48, o);
    let jump = TestServer::start(
        49,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("jump-pw".into()),
            ..Default::default()
        },
    );
    let mut c = config(&target, d.path(), &key);
    KnownHosts::add(
        &c.known_hosts[0],
        "127.0.0.1",
        jump.port(),
        &jump.host_key,
        false,
    )
    .unwrap();
    c = c.with_jump(HopConfig::new("127.0.0.1", jump.port(), "outer"));
    let conn = connect(c, ScriptBroker::new(vec![password("jump-pw")]))
        .await
        .unwrap();
    let mut exec = conn
        .exec_command(&format!("pattern {n} 32768"))
        .await
        .unwrap();
    assert_eq!(
        read_pattern(&mut exec.reader).await,
        n,
        "through a jump hop"
    );
    drop(server);
    no_clamp();
}

/// FLOW_CONTROL_R1 S7 / R3 S1: a session channel whose request is refused (here SFTP on a server without it) is closed,
/// not left open on the server with nobody reading it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_request_closes_its_channel() {
    let (server, conn, _d) = setup(51).await;
    assert!(conn.open_sftp().await.is_err());
    eventually(
        "the server to see the close",
        Duration::from_secs(5),
        || server.count("channel:close:") == 1,
    )
    .await;
    assert_eq!(server.count("channel:session"), 1);
}
