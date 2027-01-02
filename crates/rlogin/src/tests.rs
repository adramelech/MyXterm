//! Against servers made here: what they see, and what the terminal gets.

use super::*;
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread::JoinHandle;

const WAIT: Duration = Duration::from_secs(10);

/// A server that runs `f` on its one connection.
fn server<T: Send + 'static>(
    f: impl FnOnce(TcpStream) -> T + Send + 'static,
) -> (Config, JoinHandle<T>) {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = l.local_addr().expect("address").port();
    let h = std::thread::spawn(move || {
        let (s, _) = l.accept().expect("accept");
        s.set_read_timeout(Some(WAIT)).expect("limit");
        s.set_nodelay(true).expect("at once");
        f(s)
    });
    let cfg = Config {
        host: "127.0.0.1".into(),
        port,
        user: "root".into(),
        local_user: "ann".into(),
        connect_timeout: WAIT,
    };
    (cfg, h)
}

fn take(s: &mut TcpStream, n: usize) -> Vec<u8> {
    let mut b = vec![0; n];
    s.read_exact(&mut b).expect("from the client");
    b
}

const HELLO: &[u8] = b"\0ann\0root\0vt100/38400\0";

fn urgent(s: &TcpStream, b: u8) {
    let s = socket2::SockRef::from(s);
    assert_eq!(s.send_out_of_band(&[b]).expect("urgent"), 1);
}

/// Everything until `end` or the end of the stream.
fn until(r: &mut Reader, end: &[u8]) -> Vec<u8> {
    let (mut all, mut buf) = (Vec::new(), [0u8; 64]);
    while !all.ends_with(end) {
        match r.read(&mut buf).expect("read") {
            0 => break,
            n => all.extend_from_slice(&buf[..n]),
        }
    }
    all
}

/// Fails instead of hanging.
fn soon<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(f()));
    rx.recv_timeout(WAIT).expect("within the time")
}

#[test]
fn the_size_goes_out_when_the_server_asks_and_after_a_change() {
    let (tell, told) = mpsc::channel();
    let (cfg, h) = server(move |mut s| {
        assert_eq!(take(&mut s, HELLO.len()), HELLO);
        s.write_all(b"\0login: ").expect("answer");
        // Nothing before the question.
        told.recv_timeout(WAIT).expect("resized");
        s.set_read_timeout(Some(Duration::from_millis(300)))
            .expect("limit");
        assert!(s.read(&mut [0; 1]).is_err(), "unasked");
        s.set_read_timeout(Some(WAIT)).expect("limit");
        // The question alone, with no data behind it.
        urgent(&s, protocol::ASK_SIZE);
        assert_eq!(take(&mut s, 12), protocol::window_size(100, 40));
        told.recv_timeout(WAIT).expect("resized again");
        assert_eq!(take(&mut s, 12), protocol::window_size(132, 50));
        s.write_all(b"ok$").expect("more");
        // A second question, right behind data.
        urgent(&s, protocol::ASK_SIZE);
        s.write_all(b"en").expect("more");
        assert_eq!(take(&mut s, 12), protocol::window_size(132, 50));
        s.write_all(b"d").expect("more");
    });
    let c = login(&cfg, "vt100", Size::Asked, (80, 24)).expect("in");
    let (mut r, control) = (c.reader, c.control);
    let reads = std::thread::spawn(move || until(&mut r, b"end"));
    control.resize(100, 40).expect("kept");
    tell.send(()).expect("server");
    std::thread::sleep(Duration::from_millis(900));
    control.resize(132, 50).expect("sent");
    control.resize(132, 50).expect("the same: not sent");
    tell.send(()).expect("server");
    h.join().expect("server");
    assert_eq!(
        reads.join().expect("reader"),
        b"login: ok$end",
        "no urgent byte in the text"
    );
}

/// As rlogind does it: the question right behind the first byte, or overtaking it.
#[test]
fn a_question_before_the_first_byte_is_answered() {
    let (cfg, h) = server(|mut s| {
        take(&mut s, HELLO.len());
        urgent(&s, protocol::ASK_SIZE);
        std::thread::sleep(Duration::from_millis(200));
        s.write_all(b"\0login: ").expect("answer");
        take(&mut s, 12)
    });
    let mut c = login(&cfg, "vt100", Size::Asked, (81, 25)).expect("in");
    let (c, got) = soon(move || {
        let got = until(&mut c.reader, b": ");
        (c, got)
    });
    assert_eq!(got, b"login: ");
    assert_eq!(h.join().expect("server"), protocol::window_size(81, 25));
    drop(c);
}

/// The same bytes as data are text.
#[test]
fn only_urgent_bytes_are_questions() {
    let (cfg, h) = server(|mut s| {
        take(&mut s, HELLO.len());
        s.write_all(b"\0\x80\x02\x10\x20text").expect("answer");
        s.set_read_timeout(Some(Duration::from_millis(500)))
            .expect("limit");
        s.read(&mut [0; 1]).is_err()
    });
    let mut c = login(&cfg, "vt100", Size::Asked, (80, 24)).expect("in");
    let (r, got) = soon(move || {
        let got = until(&mut c.reader, b"text");
        (c, got)
    });
    assert_eq!(got, b"\x80\x02\x10\x20text");
    assert!(h.join().expect("server"), "no size was sent");
    drop(r);
}

/// Every other urgent byte is dropped, also many of them, and the reader doesn't spin after one.
#[test]
fn urgent_bytes_cost_nothing() {
    let (cfg, h) = server(|mut s| {
        take(&mut s, HELLO.len());
        s.write_all(b"\0a").expect("answer");
        // Windows itself ends a connection with too many of them waiting: a few there, slowly.
        let (many, pause) = if cfg!(windows) { (40, 5) } else { (2000, 0) };
        for i in 0..many {
            urgent(&s, [0x02, 0x10, 0x20, 0x41][i % 4]);
            std::thread::sleep(Duration::from_millis(pause));
        }
        s.write_all(b"b!").expect("data");
        std::thread::sleep(Duration::from_millis(700));
        s.write_all(b"end").expect("data");
        s
    });
    let c = login(&cfg, "vt100", Size::Never, (80, 24)).expect("in");
    let mut r = c.reader;
    let got = soon(move || until(&mut r, b"end"));
    // TCP has one urgent mark: bytes that a newer mark overtakes are data for the receiver, on every system.
    let text: Vec<u8> = got
        .into_iter()
        .filter(|b| ![0x02, 0x10, 0x20, 0x41].contains(b))
        .collect();
    assert_eq!(text, b"ab!end");
    drop(h.join());
}

/// Review RLOGIN_WINSHELLS_CODE_R1 M1: a server that sends only urgent bytes held the tab's thread and socket for ever.
#[test]
fn urgent_bytes_alone_are_no_answer() {
    let (stop, stopped) = mpsc::channel::<()>();
    let (cfg, h) = server(move |mut s| {
        take(&mut s, HELLO.len());
        // Each one before the wait for the last is over. Only the client's end ends it, or the test's.
        while stopped.recv_timeout(Duration::from_millis(50))
            == Err(mpsc::RecvTimeoutError::Timeout)
        {
            let _ = socket2::SockRef::from(&s).send_out_of_band(&[0x02]);
        }
    });
    let hello = protocol::login_greeting(&cfg.local_user, &cfg.user, "vt100").expect("greeting");
    let sock = TcpStream::connect((cfg.host.as_str(), cfg.port)).expect("connect");
    let line = socket(sock).expect("socket");
    let size = Some((Size::Asked, (80, 24)));
    let made =
        soon(move || start(line, &hello, false, size, Duration::from_millis(600)).map(|_| ()));
    drop(stop);
    assert!(matches!(made, Err(Error::NoAnswer)), "{made:?}");
    drop(h.join());
}

#[test]
fn ports_that_others_listen_on_are_left_alone() {
    for from in [0, 1, 123, 999] {
        let all: Vec<u16> = low_ports(from).collect();
        assert_eq!(all.len(), 124 - LISTENERS.len());
        assert!(all.iter().all(|p| (900..1024).contains(p)));
        for p in [902, 953, 990, 993, 995] {
            assert!(!all.contains(&p), "{p}");
        }
    }
    assert_eq!(low_ports(123).next(), Some(1023));
}

#[test]
fn the_usual_time_for_the_size() {
    assert_eq!(Size::usual(false), Size::AtStart);
    let here = if cfg!(windows) {
        Size::AtStart
    } else {
        Size::Asked
    };
    assert_eq!(Size::usual(true), here);
}

#[test]
fn a_size_at_the_start_or_never() {
    for (how, size) in [(Size::AtStart, true), (Size::Never, false)] {
        let (cfg, h) = server(move |mut s| {
            take(&mut s, HELLO.len());
            s.write_all(b"\0").expect("answer");
            if size {
                assert_eq!(take(&mut s, 12), protocol::window_size(90, 30));
                assert_eq!(take(&mut s, 12), protocol::window_size(91, 30));
            }
            urgent(&s, protocol::ASK_SIZE);
            s.write_all(b".").expect("data");
            take(&mut s, 2)
        });
        let c = login(&cfg, "vt100", how, (90, 30)).expect("in");
        c.control.resize(91, 30).expect("resize");
        let (mut r, mut w) = (c.reader, c.writer);
        soon(move || until(&mut r, b"."));
        w.write_all(b"ls").expect("typed");
        assert_eq!(h.join().expect("server"), b"ls", "{how:?}");
    }
}

#[test]
fn typed_bytes_that_look_like_a_size_are_told() {
    let (cfg, h) = server(|mut s| {
        take(&mut s, HELLO.len());
        s.write_all(b"\0").expect("answer");
        take(&mut s, 6)
    });
    let mut c = login(&cfg, "vt100", Size::Asked, (80, 24)).expect("in");
    c.writer.write_all(b"\xFF\xFFs").expect("typed");
    assert_eq!(c.control.left_out(), 0);
    c.writer.write_all(b"s ls").expect("typed");
    assert_eq!((c.control.left_out(), c.control.left_out()), (1, 0));
    assert_eq!(h.join().expect("server"), b"\xFF\xFFs ls");
}

#[test]
fn a_command_ends_its_input_and_shows_its_output() {
    let (cfg, h) = server(|mut s| {
        // To the end: the sending side is closed, or `cat` would wait for ever.
        let mut got = Vec::new();
        s.read_to_end(&mut got).expect("the end of input");
        s.write_all(b"\0one\ntwo\n").expect("answer");
        got
    });
    let mut c = shell(&cfg, b"cat").expect("in");
    c.writer.write_all(b"typed").expect("taken");
    c.control.resize(100, 40).expect("nothing");
    let mut r = c.reader;
    assert_eq!(soon(move || until(&mut r, b"never")), b"one\r\ntwo\r\n");
    assert_eq!(h.join().expect("server"), b"\0ann\0root\0cat\0");
}

#[test]
fn a_refusal_is_said_in_the_servers_words() {
    let (cfg, _h) = server(|mut s| {
        // All of it: a server that closes with bytes unread resets the connection, and its words are lost.
        take(&mut s, b"\0ann\0root\0id\0".len());
        s.write_all(b"\x01Permission\x1b[31m denied.\n")
            .expect("no");
    });
    match shell(&cfg, b"id").err().expect("refused") {
        Error::Refused { said, .. } => assert_eq!(said, "Permission [31m denied."),
        e => panic!("{e:?}"),
    }
    let (cfg, _h) = server(|mut s| {
        take(&mut s, HELLO.len());
        s.write_all(b"rlogind: too many").expect("no");
    });
    match login(&cfg, "vt100", Size::Asked, (80, 24))
        .err()
        .expect("no")
    {
        Error::Refused { said, .. } => assert_eq!(said, "rlogind: too many"),
        e => panic!("{e:?}"),
    }
    // A server that talks without end is cut.
    let (cfg, _h) = server(|mut s| {
        take(&mut s, b"\0ann\0root\0id\0".len());
        while s.write_all(&[b'x'; 512]).is_ok() {}
    });
    let e = soon(move || shell(&cfg, b"id").err().expect("no"));
    assert!(matches!(e, Error::Refused { said, .. } if said.len() <= protocol::MAX_REFUSAL));
}

#[test]
fn closed_at_once_says_which_port_was_used() {
    let (cfg, h) = server(|s| {
        let from = s.peer_addr().expect("peer").port();
        take(&mut { s }, HELLO.len());
        from
    });
    let e = login(&cfg, "vt100", Size::Asked, (80, 24)).err();
    let from = h.join().expect("server");
    match e.expect("closed") {
        Error::ClosedAtOnce { low_port } => assert_eq!(low_port, from < 1024, "{from}"),
        e => panic!("{e:?}"),
    }
    // Windows and macOS let every program have such a port.
    if cfg!(any(windows, target_os = "macos")) {
        assert!((900..1024).contains(&from), "{from}");
    }
}

#[test]
fn closing_wakes_a_waiting_reader_at_once() {
    let (cfg, h) = server(|mut s| {
        take(&mut s, HELLO.len());
        s.write_all(b"\0").expect("answer");
        let _ = s.read(&mut [0; 1]);
    });
    let c = login(&cfg, "vt100", Size::Asked, (80, 24)).expect("in");
    let mut r = c.reader;
    let reads = std::thread::spawn(move || r.read(&mut [0; 8]).map(|n| (n, Instant::now())));
    std::thread::sleep(Duration::from_millis(200));
    let t = Instant::now();
    c.control.close();
    let (n, at) = soon(move || reads.join().expect("reader")).expect("a plain end");
    assert_eq!(n, 0);
    assert!(at.duration_since(t) < Duration::from_secs(1));
    h.join().expect("server");
}

#[test]
fn a_limit_on_reading_ends_a_wait() {
    let (cfg, h) = server(|mut s| {
        take(&mut s, HELLO.len());
        s.write_all(b"\0").expect("answer");
        let _ = s.read(&mut [0; 1]);
    });
    let mut c = login(&cfg, "vt100", Size::Asked, (80, 24)).expect("in");
    c.control
        .set_read_timeout(Some(Duration::from_millis(50)))
        .expect("limit");
    let (c, e) = soon(move || {
        let e = c.reader.read(&mut [0; 8]).err();
        (c, e)
    });
    assert!(timed_out(&e.expect("ran out")));
    c.control.close();
    h.join().expect("server");
}

/// Nothing is sent, not even a connection made, for a name that must not go out.
#[test]
fn a_bad_name_never_connects() {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind");
    l.set_nonblocking(true).expect("no wait");
    let mut cfg = Config {
        host: "127.0.0.1".into(),
        port: l.local_addr().expect("address").port(),
        user: "-froot".into(),
        local_user: "ann".into(),
        connect_timeout: WAIT,
    };
    assert!(matches!(
        login(&cfg, "vt100", Size::Asked, (80, 24)),
        Err(Error::Bad(protocol::Bad::User))
    ));
    cfg.user = "root".into();
    assert!(matches!(
        shell(&cfg, b"a\nb"),
        Err(Error::Bad(protocol::Bad::Command))
    ));
    assert!(l.accept().is_err());
}

/// As [`until`], also when more comes with the end (a prompt).
fn past(r: &mut Reader, end: &[u8]) -> Vec<u8> {
    let (mut all, mut buf) = (Vec::new(), [0u8; 512]);
    while !all.windows(end.len()).any(|w| w == end) {
        match r.read(&mut buf).expect("read") {
            0 => break,
            n => all.extend_from_slice(&buf[..n]),
        }
    }
    all
}

/// Against real servers: `MYXTERM_RLOGIN=host:user`, which trust this computer and that name. Prints what it saw.
#[test]
#[ignore = "needs rlogind and rshd"]
fn real_servers() {
    let at = std::env::var("MYXTERM_RLOGIN").expect("MYXTERM_RLOGIN=host:user");
    let (host, user) = at.split_once(':').expect("host:user");
    let mut cfg = Config {
        host: host.into(),
        port: protocol::SHELL_PORT,
        user: user.into(),
        local_user: user.into(),
        connect_timeout: WAIT,
    };
    let output = |cfg: &Config, command: &str| {
        shell(cfg, command.as_bytes()).map(|mut c| {
            soon(move || String::from_utf8_lossy(&until(&mut c.reader, b"\0never")).into_owned())
        })
    };
    let said = output(&cfg, "id -un; echo err >&2; cat; echo done").expect("rsh");
    assert_eq!(said, format!("{user}\r\nerr\r\ndone\r\n"));
    let mut other = cfg.clone();
    other.local_user = "stranger".into();
    match output(&other, "id") {
        Err(e @ Error::Refused { .. }) => println!("a stranger: {e}"),
        r => panic!("a stranger: {r:?}"),
    }

    cfg.port = protocol::LOGIN_PORT;
    let mut c = login(&cfg, "vt100", Size::Asked, (101, 31)).expect("rlogin");
    let ask = b"stty size; echo $TERM; echo e''nd\n";
    std::thread::sleep(Duration::from_secs(1));
    c.writer.write_all(ask).expect("typed");
    let mut r = c.reader;
    let (r, first) = soon(move || {
        let t = past(&mut r, b"\nend\r\n");
        (r, String::from_utf8_lossy(&t).into_owned())
    });
    println!("{first}");
    assert!(first.contains("31 101") && first.contains("vt100"));
    c.control.resize(77, 22).expect("resize");
    std::thread::sleep(Duration::from_millis(500));
    c.writer.write_all(ask).expect("typed");
    let mut r = r;
    let (mut r, second) = soon(move || {
        let t = past(&mut r, b"\nend\r\n");
        (r, String::from_utf8_lossy(&t).into_owned())
    });
    assert!(second.contains("22 77"), "{second}");
    c.writer.write_all(b"exit\n").expect("typed");
    soon(move || until(&mut r, b"\0never"));
}
