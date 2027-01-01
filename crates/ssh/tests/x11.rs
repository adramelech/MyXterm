//! X11 forwarding (SSH-018) against the in-process russh server and a fake local X server on a Unix socket
//! (X11_R1 Q7): the request, the cookie swap, default-deny for every server-opened channel, grant lifetime, churn.
#![cfg(unix)]

mod support;

use myxterm_ssh::x11::setup::{NAME, client_packet};
use myxterm_ssh::x11::{Os, X11Forwarding, X11Mode, X11Outcome, XDisplay};
use myxterm_ssh::{
    AgentSource, ChannelEvent, ConnectConfig, Connection, HopConfig, KnownHosts, Pty, connect,
};
use russh::MethodKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const PW: &str = "pw-x11";
const REAL: [u8; 16] = [0x5a; 16];

fn server(refuse: bool) -> TestServer {
    TestServer::start(
        7,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(PW.into()),
            x11_refuse: refuse,
            ..Default::default()
        },
    )
}

async fn connected(s: &TestServer, dir: &Path) -> Connection {
    let kh = dir.join("known_hosts");
    KnownHosts::add(&kh, "127.0.0.1", s.port(), &s.host_key, false).unwrap();
    let mut c = ConnectConfig::new(HopConfig::new("127.0.0.1", s.port(), "tester"), vec![kh]);
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(5);
    let broker = ScriptBroker::new(vec![password(PW)]);
    connect(c, broker).await.expect("connect")
}

/// A fake X server: records each connection's 48-byte setup packet, answers "X-OK", then echoes until EOF.
struct FakeX {
    display: XDisplay,
    setups: Arc<Mutex<Vec<Vec<u8>>>>,
    closed: Arc<std::sync::atomic::AtomicUsize>,
    _task: tokio::task::JoinHandle<()>,
}

fn fake_x(dir: &Path) -> FakeX {
    // The `/path:n` DISPLAY form: the socket is `<dir>/x:0` (like XQuartz's launchd socket).
    let sock: PathBuf = dir.join("x:0");
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let display = XDisplay::parse(sock.to_str().unwrap(), Os::current()).unwrap();
    let setups: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
    let closed: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
    let (s2, c2) = (setups.clone(), closed.clone());
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut c, _)) = listener.accept().await else {
                break;
            };
            let (s3, c3) = (s2.clone(), c2.clone());
            tokio::spawn(async move {
                let mut buf = vec![0u8; 48];
                let n = c.read_exact(&mut buf).await.map(|_| 48).unwrap_or(0);
                buf.truncate(n);
                s3.lock().unwrap().push(buf);
                let _ = c.write_all(b"X-OK").await;
                let mut rest = [0u8; 1024];
                loop {
                    match c.read(&mut rest).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if c.write_all(&rest[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
                c3.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            });
        }
    });
    FakeX {
        display,
        setups,
        closed,
        _task: task,
    }
}

fn xauthority(dir: &Path) -> PathBuf {
    // One FamilyWild entry, any display: the cookie the local X server expects.
    let mut v = Vec::new();
    v.extend_from_slice(&65535u16.to_be_bytes());
    for f in [&b""[..], b"", NAME, &REAL] {
        v.extend_from_slice(&(f.len() as u16).to_be_bytes());
        v.extend_from_slice(f);
    }
    let p = dir.join("Xauthority");
    std::fs::write(&p, v).unwrap();
    p
}

fn trusted(x: &FakeX, dir: &Path) -> X11Forwarding {
    let mut f = X11Forwarding::new(X11Mode::Trusted, x.display.clone());
    f.xauthority = Some(xauthority(dir));
    f
}

fn fake_cookie(s: &TestServer) -> [u8; 16] {
    let ev = s
        .events()
        .into_iter()
        .find(|e| e.starts_with("x11-req:"))
        .expect("x11-req sent");
    let parts: Vec<&str> = ev.split(':').collect();
    assert_eq!(parts[1], "false", "never single-connection");
    assert_eq!(parts[2], "MIT-MAGIC-COOKIE-1");
    assert_eq!(parts[4], "0", "screen");
    let hex = parts[3];
    assert_eq!(hex.len(), 32);
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap();
    }
    out
}

fn handle(s: &TestServer) -> russh::server::Handle {
    s.handles
        .lock()
        .unwrap()
        .last()
        .cloned()
        .expect("a session was opened")
}

async fn open_x11(s: &TestServer) -> Result<russh::Channel<russh::server::Msg>, russh::Error> {
    tokio::time::timeout(
        Duration::from_secs(5),
        handle(s).channel_open_x11("127.0.0.1", 40000),
    )
    .await
    .expect("open answered")
}

async fn echo_works(shell: &mut myxterm_ssh::Shell) {
    shell.write(b"still-here").await.unwrap();
    let mut got = Vec::new();
    while !got.windows(10).any(|w| w == b"still-here") {
        match tokio::time::timeout(Duration::from_secs(5), shell.recv())
            .await
            .expect("echo")
        {
            Some(ChannelEvent::Data(d)) => got.extend_from_slice(&d),
            Some(_) => {}
            None => panic!("shell closed"),
        }
    }
}

/// Issue #292: with a remote command, the X11 request still goes between the PTY and the command, and no shell is asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_remote_command_gets_x11_between_the_pty_and_the_command() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let x = fake_x(dir.path());
    let conn = connected(&s, dir.path()).await;
    let (_shell, outcome) = conn
        .open_command_x11(
            Pty::new("xterm", 80, 24),
            &trusted(&x, dir.path()),
            "sudo -i",
        )
        .await
        .unwrap();
    assert!(matches!(outcome, X11Outcome::Active { .. }), "{outcome:?}");
    let ev = s.events();
    let pos = |p: &str| ev.iter().position(|e| e.starts_with(p)).unwrap();
    assert!(
        pos("pty:") < pos("x11-req:") && pos("x11-req:") < pos("exec:sudo -i"),
        "{ev:?}"
    );
    assert_eq!(s.count("shell"), 0, "{ev:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trusted_forward_swaps_in_the_real_cookie() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let x = fake_x(dir.path());
    let conn = connected(&s, dir.path()).await;
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &trusted(&x, dir.path()))
        .await
        .unwrap();
    assert!(
        matches!(
            outcome,
            X11Outcome::Active {
                mode: X11Mode::Trusted,
                cookie: true,
                lifetime: None,
                remote_display: false,
                ..
            }
        ),
        "{outcome:?}"
    );
    let fake = fake_cookie(&s);
    assert_ne!(fake, REAL);
    // The request came between the PTY and the shell.
    let ev = s.events();
    let pos = |p: &str| ev.iter().position(|e| e.starts_with(p)).unwrap();
    assert!(
        pos("pty:") < pos("x11-req:") && pos("x11-req:") < pos("shell"),
        "{ev:?}"
    );

    for order in *b"lB" {
        let ch = open_x11(&s).await.expect("x11 channel accepted");
        let mut st = ch.into_stream();
        st.write_all(&client_packet(order, NAME, &fake))
            .await
            .unwrap();
        let mut ok = [0u8; 4];
        tokio::time::timeout(Duration::from_secs(5), st.read_exact(&mut ok))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&ok, b"X-OK");
        st.write_all(b"ping").await.unwrap();
        let mut back = [0u8; 4];
        tokio::time::timeout(Duration::from_secs(5), st.read_exact(&mut back))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&back, b"ping");
        let last = x.setups.lock().unwrap().last().cloned().unwrap();
        assert_eq!(
            last,
            client_packet(order, NAME, &REAL),
            "the X server sees the real cookie only"
        );
    }
    echo_works(&mut shell).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wrong_cookie_never_reaches_the_x_server() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let x = fake_x(dir.path());
    let conn = connected(&s, dir.path()).await;
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &trusted(&x, dir.path()))
        .await
        .unwrap();
    assert!(outcome.is_active());
    let fake = fake_cookie(&s);
    let mut wrong = fake;
    wrong[0] ^= 0xff;
    let bad: Vec<Vec<u8>> = vec![
        client_packet(b'l', NAME, &wrong),
        client_packet(b'l', NAME, &REAL),
        client_packet(b'l', b"XDM-AUTHORIZATION-1", &fake),
        client_packet(b'l', b"", b""),
        b"GET / HTTP/1.1\r\n\r\n.........................".to_vec(),
    ];
    for pkt in bad {
        let ch = open_x11(&s).await.expect("accepted, then checked");
        let mut st = ch.into_stream();
        let _ = st.write_all(&pkt).await;
        let mut buf = [0u8; 8];
        let r = tokio::time::timeout(Duration::from_secs(5), st.read(&mut buf))
            .await
            .expect("closed promptly");
        assert!(matches!(r, Ok(0) | Err(_)), "{r:?}");
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        x.setups.lock().unwrap().is_empty(),
        "the X server saw no connection"
    );
    echo_works(&mut shell).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unrequested_channels_are_refused() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let x = fake_x(dir.path());
    let conn = connected(&s, dir.path()).await;
    let mut shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    let h = handle(&s);
    let t = Duration::from_secs(5);
    assert!(
        tokio::time::timeout(t, h.channel_open_x11("127.0.0.1", 1))
            .await
            .unwrap()
            .is_err(),
        "x11"
    );
    assert!(
        tokio::time::timeout(t, h.channel_open_session())
            .await
            .unwrap()
            .is_err(),
        "session"
    );
    assert!(
        tokio::time::timeout(t, h.channel_open_agent())
            .await
            .unwrap()
            .is_err(),
        "agent"
    );
    assert!(
        tokio::time::timeout(
            t,
            h.channel_open_direct_tcpip("127.0.0.1", 22, "127.0.0.1", 1)
        )
        .await
        .unwrap()
        .is_err(),
        "direct-tcpip"
    );
    assert!(
        tokio::time::timeout(
            t,
            h.channel_open_forwarded_tcpip("127.0.0.1", 22, "127.0.0.1", 1)
        )
        .await
        .unwrap()
        .is_err(),
        "forwarded-tcpip"
    );
    assert!(
        tokio::time::timeout(t, h.channel_open_direct_streamlocal("/tmp/s"))
            .await
            .unwrap()
            .is_err(),
        "direct-streamlocal"
    );
    assert!(
        tokio::time::timeout(t, h.channel_open_forwarded_streamlocal("/tmp/s"))
            .await
            .unwrap()
            .is_err(),
        "forwarded-streamlocal"
    );
    assert!(x.setups.lock().unwrap().is_empty());
    // Refusals cost the session nothing.
    echo_works(&mut shell).await;
    drop(conn);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grant_ends_with_its_shell_and_cuts_live_x_connections() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let x = fake_x(dir.path());
    let conn = connected(&s, dir.path()).await;
    let (shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &trusted(&x, dir.path()))
        .await
        .unwrap();
    assert!(outcome.is_active());
    let fake = fake_cookie(&s);
    // A second shell on the same connection can't take over the forwarding.
    let (_shell2, second) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &trusted(&x, dir.path()))
        .await
        .unwrap();
    assert!(
        matches!(&second, X11Outcome::Unavailable(w) if w.contains("already on")),
        "{second:?}"
    );
    let ch = open_x11(&s).await.unwrap();
    let mut st = ch.into_stream();
    st.write_all(&client_packet(b'l', NAME, &fake))
        .await
        .unwrap();
    let mut ok = [0u8; 4];
    st.read_exact(&mut ok).await.unwrap();
    // The shell ends (tab closed): live X connections are cut, new ones refused; the Connection stays (Files).
    drop(shell);
    let mut buf = [0u8; 4];
    let r = tokio::time::timeout(Duration::from_secs(5), st.read(&mut buf))
        .await
        .expect("cut");
    assert!(matches!(r, Ok(0) | Err(_)), "{r:?}");
    assert!(open_x11(&s).await.is_err());
    assert!(!conn.is_closed());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_request_or_missing_xauth_keeps_the_shell() {
    let s = server(true);
    let dir = tempfile::tempdir().unwrap();
    let x = fake_x(dir.path());
    let conn = connected(&s, dir.path()).await;
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &trusted(&x, dir.path()))
        .await
        .unwrap();
    assert!(
        matches!(&outcome, X11Outcome::Unavailable(w) if w.contains("refused")),
        "{outcome:?}"
    );
    assert!(
        open_x11(&s).await.is_err(),
        "no grant after a refused request"
    );
    echo_works(&mut shell).await;
    drop(shell);

    // Untrusted without xauth: nothing is requested, never a silent upgrade to trusted.
    let s = server(false);
    let conn = connected(&s, dir.path()).await;
    let mut f = X11Forwarding::new(X11Mode::Untrusted, x.display.clone());
    f.xauth_program = Some(dir.path().join("no-such-xauth"));
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &f)
        .await
        .unwrap();
    assert!(
        matches!(&outcome, X11Outcome::Unavailable(w) if w.contains("Trusted")),
        "{outcome:?}"
    );
    assert_eq!(s.count("x11-req:"), 0);
    assert!(open_x11(&s).await.is_err());
    echo_works(&mut shell).await;
}

/// How a test X server treats a program.
#[derive(Clone, Copy, PartialEq)]
enum As {
    Limited,
    Full,
    /// With full rights as well: this server has no SECURITY extension.
    CannotLimit,
}

/// Answers QueryExtension and ListHosts, the only two things that are asked here, as X.Org does.
async fn answer_as(c: &mut tokio::net::UnixStream, how: As) -> std::io::Result<u8> {
    let mut ask = [0u8; 4];
    c.read_exact(&mut ask).await?;
    let mut reply = [0u8; 32];
    reply[0] = 1;
    match ask[0] {
        98 => {
            c.read_exact(&mut [0u8; 12]).await?;
            reply[8] = (how == As::Full).into();
        }
        110 if how == As::Limited => (reply[0], reply[1]) = (0, 10),
        110 => {}
        other => panic!("nobody asks for {other}"),
    }
    c.write_all(&reply).await?;
    Ok(ask[0])
}

/// The X server of a desktop, which lets every program of the user in: with a cookie it knows limited, with one it doesn't
/// know with full rights.
fn desktop_x(dir: &Path, how: Arc<Mutex<As>>) -> XDisplay {
    let sock = dir.join("d:0");
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = listener.accept().await {
            let how = how.clone();
            tokio::spawn(async move {
                let mut hello = [0u8; 48];
                c.read_exact(&mut hello).await?;
                assert_eq!(&hello[32..], &REAL);
                c.write_all(&[1, 0, 11, 0, 0, 0, 0, 0]).await?;
                loop {
                    let now = *how.lock().unwrap();
                    answer_as(&mut c, now).await?;
                }
                #[allow(unreachable_code)]
                std::io::Result::Ok(())
            });
        }
    });
    XDisplay::parse(sock.to_str().unwrap(), Os::current()).unwrap()
}

/// Forgets the cookie as soon as it has said on the second connection that it limits, and takes its time on the first one.
fn forgetful_x(dir: &Path) -> XDisplay {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    let sock = dir.join("d:0");
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let forgot: Arc<AtomicBool> = Arc::default();
    tokio::spawn(async move {
        let mut nr = 0;
        while let Ok((mut c, _)) = listener.accept().await {
            nr += 1;
            let forgot = forgot.clone();
            tokio::spawn(async move {
                c.read_exact(&mut [0u8; 48]).await?;
                if nr == 1 {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                // Settled with the answer, as in a real server.
                let how = if forgot.load(SeqCst) {
                    As::Full
                } else {
                    As::Limited
                };
                c.write_all(&[1, 0, 11, 0, 0, 0, 0, 0]).await?;
                loop {
                    let asked = answer_as(&mut c, how).await?;
                    forgot.fetch_or(nr == 2 && asked == 110, SeqCst);
                }
                #[allow(unreachable_code)]
                std::io::Result::Ok(())
            });
        }
    });
    XDisplay::parse(sock.to_str().unwrap(), Os::current()).unwrap()
}

/// An X server that lets this many connections in and turns every further one away, as one does that has no room for more.
/// Counts them.
fn full_x(dir: &Path, room: usize) -> (XDisplay, Arc<std::sync::atomic::AtomicUsize>) {
    let sock = dir.join("d:0");
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let came: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
    let count = came.clone();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = listener.accept().await {
            let nr = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::spawn(async move {
                c.read_exact(&mut [0u8; 48]).await?;
                if nr >= room {
                    return c.write_all(TURNED_AWAY).await;
                }
                c.write_all(&[1, 0, 11, 0, 0, 0, 0, 0]).await?;
                loop {
                    answer_as(&mut c, As::Full).await?;
                }
            });
        }
    });
    let display = XDisplay::parse(sock.to_str().unwrap(), Os::current()).unwrap();
    (display, came)
}

/// "Failed", 11.0, and the reason in 8 bytes.
const TURNED_AWAY: &[u8] = b"\0\x08\x0b\0\0\0\x02\0No room.";

/// Untrusted forwarding to this X server, and what the tab is told.
fn untrusted(dir: &Path, display: XDisplay) -> (X11Forwarding, Arc<Mutex<Vec<String>>>) {
    use std::os::unix::fs::PermissionsExt as _;
    let mut f = X11Forwarding::new(X11Mode::Untrusted, display);
    // `xauth -q -f FILE generate …`
    let (xauth, made) = (dir.join("xauth"), xauthority(dir));
    let script = format!("#!/bin/sh\ncp '{}' \"$3\"\n", made.display());
    std::fs::write(&xauth, script).unwrap();
    std::fs::set_permissions(&xauth, std::fs::Permissions::from_mode(0o700)).unwrap();
    f.xauth_program = Some(xauth);
    let notes: Arc<Mutex<Vec<String>>> = Arc::default();
    let to = notes.clone();
    f.notify = Some(Arc::new(move |n| to.lock().unwrap().push(n)));
    (f, notes)
}

/// The question whether it limits comes after its answer to the program. The other way round "it limits" would say nothing
/// about a program that the server lets in later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_x_server_is_asked_after_it_has_let_the_program_in() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let conn = connected(&s, dir.path()).await;
    let (f, notes) = untrusted(dir.path(), forgetful_x(dir.path()));
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &f)
        .await
        .unwrap();
    assert!(outcome.is_active(), "{outcome:?}");
    let mut st = open_x11(&s).await.unwrap().into_stream();
    st.write_all(&client_packet(b'l', NAME, &fake_cookie(&s)))
        .await
        .unwrap();
    st.write_all(b"\x62\0\x04\0\x08\0\0\0SECURITY")
        .await
        .unwrap();
    let mut answer = [0u8; 40];
    st.read_exact(&mut answer).await.unwrap();
    assert_eq!((answer[0], answer[8]), (1, 1), "let in, and answered");
    assert_eq!(answer[16], 0, "with full rights");
    assert!(notes.lock().unwrap().is_empty());
    echo_works(&mut shell).await;
}

/// The X server was started again and no longer knows the limited cookie. It would let the remote program in with full
/// rights, so the program is cut off before anything it asks gets there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn untrusted_programs_never_get_full_rights_from_a_restarted_x_server() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let how = Arc::new(Mutex::new(As::Limited));
    let conn = connected(&s, dir.path()).await;
    let (f, notes) = untrusted(dir.path(), desktop_x(dir.path(), how.clone()));
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &f)
        .await
        .unwrap();
    assert!(outcome.is_active(), "{outcome:?}");
    let hello = client_packet(b'l', NAME, &fake_cookie(&s));
    let ask = b"\x62\0\x04\0\x08\0\0\0SECURITY";

    let mut st = open_x11(&s).await.unwrap().into_stream();
    st.write_all(&hello).await.unwrap();
    st.write_all(ask).await.unwrap();
    let mut answer = [0u8; 40];
    st.read_exact(&mut answer).await.unwrap();
    assert_eq!(
        (answer[0], answer[8], answer[16]),
        (1, 1, 0),
        "limited, and served"
    );
    assert!(notes.lock().unwrap().is_empty());

    *how.lock().unwrap() = As::Full;
    for _ in 0..2 {
        let mut st = open_x11(&s).await.unwrap().into_stream();
        st.write_all(&hello).await.unwrap();
        let _ = st.write_all(ask).await;
        let mut got = Vec::new();
        let end = tokio::time::timeout(Duration::from_secs(10), st.read_to_end(&mut got));
        let _ = end.await.expect("cut off");
        assert!(got.is_empty(), "not even the setup got through: {got:?}");
    }
    let notes = notes.lock().unwrap().clone();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("no longer limits remote programs"),
        "{notes:?}"
    );
    echo_works(&mut shell).await;
}

/// The program is in, the question about its rights isn't. That says nothing about the program, so it isn't let through
/// (review 1.0.2 M1).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_is_cut_off_when_the_x_server_turns_the_question_away() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let conn = connected(&s, dir.path()).await;
    let (x, came) = full_x(dir.path(), 1);
    let (f, notes) = untrusted(dir.path(), x);
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &f)
        .await
        .unwrap();
    assert!(outcome.is_active(), "{outcome:?}");
    let mut st = open_x11(&s).await.unwrap().into_stream();
    st.write_all(&client_packet(b'l', NAME, &fake_cookie(&s)))
        .await
        .unwrap();
    let mut got = Vec::new();
    let end = tokio::time::timeout(Duration::from_secs(10), st.read_to_end(&mut got));
    let _ = end.await.expect("cut off");
    assert!(got.is_empty(), "not even the setup got through: {got:?}");
    assert_eq!(came.load(std::sync::atomic::Ordering::SeqCst), 2);
    let notes = notes.lock().unwrap().clone();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("too many X programs"), "{notes:?}");
    echo_works(&mut shell).await;
}

/// A cookie that the server doesn't take, or no longer: the program hears that from the server itself, and nobody is asked
/// anything more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_program_hears_the_x_servers_own_refusal() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let conn = connected(&s, dir.path()).await;
    let (x, came) = full_x(dir.path(), 0);
    let (f, notes) = untrusted(dir.path(), x);
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &f)
        .await
        .unwrap();
    assert!(outcome.is_active(), "{outcome:?}");
    let mut st = open_x11(&s).await.unwrap().into_stream();
    st.write_all(&client_packet(b'l', NAME, &fake_cookie(&s)))
        .await
        .unwrap();
    let mut got = Vec::new();
    let end = tokio::time::timeout(Duration::from_secs(10), st.read_to_end(&mut got));
    end.await.expect("the server hung up").unwrap();
    assert_eq!(got, TURNED_AWAY);
    assert_eq!(came.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(notes.lock().unwrap().is_empty());
    echo_works(&mut shell).await;
}

/// Xvnc and an X.Org server built with its own defaults have no SECURITY extension. They hide nothing from anybody, so a
/// missing extension alone is no sign that they limit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_x_server_that_cannot_limit_gets_no_untrusted_programs() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let conn = connected(&s, dir.path()).await;
    let how = Arc::new(Mutex::new(As::CannotLimit));
    let (mut f, notes) = untrusted(dir.path(), desktop_x(dir.path(), how));

    // Without the extension from the start there is no limited cookie either, and the reason is said plainly.
    let limited = f.xauth_program.clone();
    let xauth = dir.path().join("xauth-without");
    let words = r#"xauth: (argv):1:  couldn't query Security extension on display ":98""#;
    std::fs::write(
        &xauth,
        format!("#!/bin/sh\ncat >&2 <<'E'\n{words}\nE\nexit 1\n"),
    )
    .unwrap();
    std::fs::set_permissions(&xauth, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    f.xauth_program = Some(xauth);
    let (shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &f)
        .await
        .unwrap();
    assert!(
        matches!(&outcome, X11Outcome::Unavailable(w) if w.contains("no SECURITY extension") && w.contains("choose Trusted")),
        "{outcome:?}"
    );
    assert_eq!(s.count("x11-req:"), 0);
    drop(shell);

    // The server was replaced by one without it while the session was open.
    f.xauth_program = limited;
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &f)
        .await
        .unwrap();
    assert!(outcome.is_active(), "{outcome:?}");
    for _ in 0..2 {
        let mut st = open_x11(&s).await.unwrap().into_stream();
        st.write_all(&client_packet(b'l', NAME, &fake_cookie(&s)))
            .await
            .unwrap();
        let mut got = Vec::new();
        let end = tokio::time::timeout(Duration::from_secs(10), st.read_to_end(&mut got));
        let _ = end.await.expect("cut off");
        assert!(got.is_empty(), "not even the setup got through: {got:?}");
    }
    let notes = notes.lock().unwrap().clone();
    assert_eq!(notes.len(), 1, "{notes:?}");
    for part in ["no SECURITY extension", "choose Trusted"] {
        assert!(notes[0].contains(part), "{notes:?}");
    }
    echo_works(&mut shell).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finished_x_connections_free_their_slots() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let x = fake_x(dir.path());
    let conn = connected(&s, dir.path()).await;
    let mut f = trusted(&x, dir.path());
    f.max_channels = 3;
    let (_shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &f)
        .await
        .unwrap();
    assert!(outcome.is_active());
    let fake = fake_cookie(&s);
    let rounds = 200;
    for i in 0..rounds {
        let mut tries = 0;
        let ch = loop {
            match open_x11(&s).await {
                Ok(c) => break c,
                Err(_) if tries < 100 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(e) => panic!("round {i}: refused for good: {e}"),
            }
        };
        let mut st = ch.into_stream();
        st.write_all(&client_packet(b'l', NAME, &fake))
            .await
            .unwrap();
        let mut ok = [0u8; 4];
        st.read_exact(&mut ok).await.unwrap();
        st.shutdown().await.unwrap();
        drop(st);
    }
    // Slots really come back: a full set of concurrent connections still fits at the end.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while x.closed.load(std::sync::atomic::Ordering::SeqCst) < rounds
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(x.closed.load(std::sync::atomic::Ordering::SeqCst), rounds);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut keep = Vec::new();
    for _ in 0..3 {
        keep.push(open_x11(&s).await.expect("slot free"));
    }
    assert!(open_x11(&s).await.is_err(), "the cap still holds");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grant_ends_when_the_server_closes_the_shell() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let x = fake_x(dir.path());
    let conn = connected(&s, dir.path()).await;
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &trusted(&x, dir.path()))
        .await
        .unwrap();
    assert!(outcome.is_active());
    assert!(open_x11(&s).await.is_ok());
    // The server ends the shell while our reader is still held: the channel-end hook revokes the grant.
    let (h, id) = s.shells.lock().unwrap().last().cloned().expect("shell");
    h.close(id).await.unwrap();
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_secs(5), shell.recv()).await {}
    let mut refused = false;
    for _ in 0..50 {
        if open_x11(&s).await.is_err() {
            refused = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(refused, "x11 refused once the shell channel ended");
    drop(shell);
}

/// X11_R1 M4: a hostile server floods X11 channels. Unauthenticated ones close after the 48-byte check (or at the
/// 64 KiB pre-authentication limit) without ever reaching the X server; the ones past the per-shell cap are refused.
/// The terminal on the same connection keeps working throughout. (A stalled X server: see the next test.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flooded_x11_channels_stay_bounded() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let x = fake_x(dir.path());
    let conn = connected(&s, dir.path()).await;
    let mut f = trusted(&x, dir.path());
    f.max_channels = 8;
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &f)
        .await
        .unwrap();
    assert!(outcome.is_active());
    let fake = fake_cookie(&s);
    let mut wrong = fake;
    wrong[3] ^= 0x55;

    // 8 unauthenticated channels at once, each pushing 1 MiB behind a wrong cookie.
    let mut floods = Vec::new();
    for _ in 0..8 {
        let ch = open_x11(&s).await.expect("within the cap");
        floods.push(tokio::spawn(async move {
            let mut st = ch.into_stream();
            let mut pkt = client_packet(b'l', NAME, &wrong);
            pkt.resize(1024 * 1024, 0x41);
            let _ = tokio::time::timeout(Duration::from_secs(10), st.write_all(&pkt)).await;
            let mut buf = [0u8; 64];
            // Closed by the client: end of stream (or an error), never an answer.
            let r = tokio::time::timeout(Duration::from_secs(10), st.read(&mut buf)).await;
            matches!(r, Ok(Ok(0)) | Ok(Err(_)))
        }));
    }
    for f in floods {
        assert!(
            f.await.unwrap(),
            "an unauthenticated flooded channel was closed"
        );
    }
    assert!(
        x.setups.lock().unwrap().is_empty(),
        "nothing reached the X server"
    );
    echo_works(&mut shell).await;

    // Over the cap while channels are held open: refused.
    let mut held = Vec::new();
    for _ in 0..8 {
        let mut tries = 0;
        loop {
            match open_x11(&s).await {
                Ok(c) => {
                    held.push(c);
                    break;
                }
                Err(_) if tries < 100 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(e) => panic!("slot not freed: {e}"),
            }
        }
    }
    assert!(
        open_x11(&s).await.is_err(),
        "the 9th concurrent X channel is refused"
    );
    drop(held);
}

/// F-COR-1: an authenticated X connection whose local X server stops reading stalls the remote X client through the
/// SSH window (at most one window plus socket buffers in flight), instead of being closed; the shell keeps working;
/// when the X server reads again, all of it arrives in order. Also: the X11 channel moves more than three windows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authenticated_channel_to_a_stalled_x_server_stalls_the_client() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    // An X server that answers the connection setup, like a real one, then stops reading until told to.
    let sock = dir.path().join("stall:0");
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let (acc_tx, acc_rx) = tokio::sync::oneshot::channel();
    let _stall = tokio::spawn(async move {
        if let Ok((mut c, _)) = listener.accept().await {
            let mut setup = [0u8; 48];
            c.read_exact(&mut setup).await.unwrap();
            c.write_all(b"X-OK").await.unwrap();
            let _ = acc_tx.send(c);
        }
    });
    let display = XDisplay::parse(sock.to_str().unwrap(), Os::current()).unwrap();
    let conn = connected(&s, dir.path()).await;
    let mut f = X11Forwarding::new(X11Mode::Trusted, display);
    f.xauthority = Some(xauthority(dir.path()));
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &f)
        .await
        .unwrap();
    assert!(outcome.is_active());
    let fake = fake_cookie(&s);
    let ch = open_x11(&s).await.unwrap();
    let (mut rd, mut wr) = tokio::io::split(ch.into_stream());
    const TOTAL: usize = 16 * 1024 * 1024; // 8 windows
    let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sent2 = sent.clone();
    // A real X client sends the setup and waits for the server's answer before anything else.
    wr.write_all(&client_packet(b'l', NAME, &fake))
        .await
        .unwrap();
    let mut ok = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(10), rd.read_exact(&mut ok))
        .await
        .expect("the X server's setup answer")
        .unwrap();
    assert_eq!(&ok, b"X-OK");
    let writer = tokio::spawn(async move {
        let mut at = 0usize;
        while at < TOTAL {
            let n = (TOTAL - at).min(32 * 1024);
            let block: Vec<u8> = (at..at + n).map(|i| pattern_byte(i as u64)).collect();
            wr.write_all(&block).await.unwrap();
            at += n;
            sent2.store(at, std::sync::atomic::Ordering::SeqCst);
        }
        wr
    });
    let mut x = tokio::time::timeout(Duration::from_secs(10), acc_rx)
        .await
        .expect("the X connection was authenticated and reached the X server")
        .unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let stalled = sent.load(std::sync::atomic::Ordering::SeqCst);
    // One window plus what the local socket and the copy loop hold.
    assert!(
        stalled <= myxterm_ssh::CHANNEL_WINDOW as usize + 1024 * 1024,
        "the X client was not held back by the window ({stalled} bytes in)"
    );
    // Not closed: nothing to read and no end of stream from the client side.
    let mut buf = [0u8; 64];
    assert!(
        tokio::time::timeout(Duration::from_millis(300), rd.read(&mut buf))
            .await
            .is_err(),
        "the client closed the stalled X channel"
    );
    echo_works(&mut shell).await;

    // The X server reads again: every byte in order.
    let mut got = 0usize;
    let mut chunk = vec![0u8; 64 * 1024];
    while got < TOTAL {
        let n = tokio::time::timeout(Duration::from_secs(30), x.read(&mut chunk))
            .await
            .expect("X data stalled after the server resumed reading")
            .unwrap();
        assert!(n > 0, "X stream ended at {got}");
        check_pattern(got as u64, &chunk[..n]);
        got += n;
    }
    drop(writer.await.unwrap());
    echo_works(&mut shell).await;
}

/// X11_R2 F4: a revoke that lands after the handler accepted an x11 channel and before it is served. The channel is
/// confirmed, then closed: the server must see the close. If russh ever handled our close before the queued open
/// confirmation, it would drop the close for a channel it doesn't know yet, the channel would stay open with nobody
/// reading it, and the read below would time out. Repeated, since russh's loop picks between its queues at random.
/// Even rounds take the production path (revoked between `accept()` and `spawn`, closed by the stream's drop task);
/// odd rounds close inside the handler, so the confirmation and the close are both queued before russh's loop runs
/// again: a deterministic pin of the ordering (X11_R3 G9).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoked_after_accept_closes_the_confirmed_channel() {
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let x = fake_x(dir.path());
    for round in 0..20 {
        let conn = connected(&s, dir.path()).await;
        let mut f = trusted(&x, dir.path());
        f.revoke_after_accept = round % 2 == 0;
        f.close_in_handler = round % 2 == 1;
        let (mut shell, outcome) = conn
            .open_shell_x11(Pty::new("xterm", 80, 24), &f)
            .await
            .unwrap();
        assert!(outcome.is_active());
        let ch = open_x11(&s)
            .await
            .unwrap_or_else(|e| panic!("round {round}: the channel was accepted: {e}"));
        let mut st = ch.into_stream();
        let mut buf = [0u8; 4];
        let r = tokio::time::timeout(Duration::from_secs(5), st.read(&mut buf))
            .await
            .unwrap_or_else(|_| panic!("round {round}: the confirmed channel was never closed"));
        assert!(matches!(r, Ok(0) | Err(_)), "round {round}: {r:?}");
        // Production path: the grant is gone, the next one is refused. Both: the shell and the transport are fine.
        if f.revoke_after_accept {
            assert!(open_x11(&s).await.is_err());
        }
        echo_works(&mut shell).await;
        assert!(!conn.is_closed());
    }
    assert!(
        x.setups.lock().unwrap().is_empty(),
        "nothing reached the X server"
    );
}

/// Plays MyXterm's own X server: takes the channel, remembers the cookie it should see, echoes.
#[derive(Default)]
struct FakeOwn {
    cookies: Mutex<Vec<[u8; 16]>>,
    ends: std::sync::atomic::AtomicUsize,
}

impl myxterm_ssh::x11::OwnXServer for FakeOwn {
    fn serve(
        &self,
        mut channel: Box<dyn myxterm_ssh::x11::Duplex>,
        cookie: zeroize::Zeroizing<[u8; 16]>,
        checked: Box<dyn Fn() + Send + Sync>,
    ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
        self.cookies.lock().unwrap().push(*cookie);
        Box::pin(async move {
            checked();
            let mut b = [0u8; 256];
            while let Ok(n @ 1..) = channel.read(&mut b).await {
                if channel.write_all(&b[..n]).await.is_err() {
                    break;
                }
            }
        })
    }
    fn end(&self) {
        self.ends.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// SSH-018: our own X server gets the whole channel, first byte included, and the grant's cookie; it is told when the
/// shell ends, and nothing reaches it after that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn our_own_x_server_gets_the_channels_until_the_shell_ends() {
    use std::sync::atomic::Ordering::SeqCst;
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let conn = connected(&s, dir.path()).await;
    let own = Arc::new(FakeOwn::default());
    let fwd = X11Forwarding::to_own(X11Mode::Untrusted, own.clone());
    let (shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 80, 24), &fwd)
        .await
        .unwrap();
    let line = outcome.line();
    assert!(
        line.contains("(Limited) to MyXterm's own X server") && line.contains("20 min"),
        "{line}"
    );
    let fake = fake_cookie(&s);
    let mut st = open_x11(&s).await.expect("accepted").into_stream();
    let hello = client_packet(b'l', NAME, &fake);
    st.write_all(&hello).await.unwrap();
    let mut back = vec![0u8; hello.len()];
    tokio::time::timeout(Duration::from_secs(5), st.read_exact(&mut back))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(back, hello, "untouched: it checks the cookie itself");
    assert_eq!(*own.cookies.lock().unwrap(), [fake]);
    assert_eq!(own.ends.load(SeqCst), 0);

    drop(shell);
    for _ in 0..200 {
        if own.ends.load(SeqCst) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(own.ends.load(SeqCst) > 0, "told that the connection ended");
    assert!(open_x11(&s).await.is_err(), "nothing after the end");
    assert_eq!(own.cookies.lock().unwrap().len(), 1);
}
