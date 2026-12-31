use super::*;
use crate::login::{Password, USER};
use crate::tests::ordinary;
use crate::{Clients, Common, Env, Event, Run, Services, Transfer, clients::Net};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, channel};

struct Up {
    run: Run,
    events: Receiver<Event>,
    at: SocketAddr,
    gate: Arc<Gate>,
    dir: tempfile::TempDir,
}

fn up(uploads: bool, anonymous: bool) -> Up {
    up_with(uploads, anonymous, false)
}

fn up_with(uploads: bool, anonymous: bool, active_here: bool) -> Up {
    let dir = ordinary();
    std::fs::write(dir.path().join("fw 1.bin"), piece(200_000)).expect("file");
    std::fs::write(dir.path().join(".secret"), b"secret").expect("file");
    std::fs::create_dir(dir.path().join("ios")).expect("folder");
    let share = Share::open(dir.path(), &Env::default(), uploads, false).expect("open");
    let gate = Arc::new(Gate::first_only(Password::made().expect("password")));
    let ftp = Ftp {
        port: 0,
        share: Arc::new(share),
        gate: Arc::clone(&gate),
        anonymous,
        active_here,
    };
    let ip = IpAddr::from([127, 0, 0, 1]);
    let own = Net {
        addr: ip,
        prefix: 8,
    };
    let common = Common {
        ip,
        card: "lo0".into(),
        clients: Clients::parse("", own, false).expect("clients"),
        stop_after: None,
    };
    let (tx, events) = channel();
    let run = crate::start(
        common,
        || Ok(vec![Box::new(ftp) as Box<dyn Service>] as Services),
        move |e| {
            let _ = tx.send(e);
        },
    )
    .expect("thread");
    let at = match events.recv_timeout(Duration::from_secs(20)) {
        Ok(Event::Listening(at)) => at[0].addr,
        other => panic!("{other:?}"),
    };
    Up {
        run,
        events,
        at,
        gate,
        dir,
    }
}

fn piece(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

struct Client(BufReader<TcpStream>);

impl Client {
    fn connect(up: &Up) -> Client {
        let s = TcpStream::connect(up.at).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(20)))
            .expect("limit");
        let mut c = Client(BufReader::new(s));
        assert!(c.hear().starts_with("220 "));
        c
    }

    fn sign_in(up: &Up) -> Client {
        let mut c = Client::connect(up);
        c.ask(&format!("USER {USER}"), 331);
        c.ask(&format!("PASS {}", up.gate.password().show()), 230);
        c
    }

    /// The last line of an answer; all of it with a line of its own for each.
    fn hear(&mut self) -> String {
        let mut all = String::new();
        loop {
            let mut line = String::new();
            if self.0.read_line(&mut line).unwrap_or(0) == 0 {
                return all;
            }
            all += &line;
            let b = line.as_bytes();
            if b.len() > 3 && b[..3].iter().all(u8::is_ascii_digit) && b[3] == b' ' {
                return all;
            }
        }
    }

    fn send(&mut self, line: &str) {
        let all = format!("{line}\r\n");
        self.0.get_mut().write_all(all.as_bytes()).expect("send");
    }

    fn ask(&mut self, line: &str, code: u16) -> String {
        self.send(line);
        let a = self.hear();
        assert!(a.starts_with(&code.to_string()), "{line}: {a}");
        a
    }

    fn passive(&mut self) -> TcpStream {
        let a = self.ask("EPSV", 229);
        let p: u16 = a.split('|').nth(3).expect("port").parse().expect("port");
        assert!(DATA_PORTS.contains(&p));
        TcpStream::connect(("127.0.0.1", p)).expect("data")
    }

    fn get(&mut self, line: &str) -> Vec<u8> {
        let mut d = self.passive();
        self.ask(line, 150);
        let mut all = Vec::new();
        d.read_to_end(&mut all).expect("data");
        assert!(self.hear().starts_with("226"));
        all
    }

    fn put(&mut self, line: &str, data: &[u8]) -> String {
        let mut d = self.passive();
        self.ask(line, 150);
        d.write_all(data).expect("data");
        drop(d);
        self.hear()
    }

    /// The server hung up.
    fn over(&mut self) -> bool {
        matches!(self.0.read(&mut [0; 1]), Ok(0) | Err(_))
    }
}

#[test]
fn files_go_out_and_come_in() {
    let up = up_with(true, false, true);
    let mut c = Client::sign_in(&up);
    c.ask("SYST", 215);
    assert!(c.ask("FEAT", 211).contains("EPSV"));
    assert!(c.ask("PWD", 257).contains("\"/\""));
    let list = String::from_utf8(c.get("LIST -la")).expect("text");
    assert!(list.contains("fw 1.bin") && list.contains("drwxr-xr-x"));
    assert!(!list.contains("secret"));
    assert_eq!(c.get("NLST"), b"ios\r\nfw 1.bin\r\n");
    let facts = String::from_utf8(c.get("MLSD")).expect("text");
    assert!(facts.contains("type=file;size=200000;modify=20"));
    assert_eq!(c.ask("SIZE fw 1.bin", 213), "213 200000\r\n");
    // Nobody said "binary", and the file is whole all the same.
    assert_eq!(c.get("RETR fw 1.bin"), piece(200_000));
    c.ask("REST 199990", 350);
    assert_eq!(c.get("RETR fw 1.bin"), piece(200_000)[199_990..]);
    assert_eq!(c.get("RETR fw 1.bin").len(), 200_000, "only once");
    c.ask("REST 199990", 350);
    c.ask("PWD", 257);
    assert_eq!(c.get("RETR fw 1.bin").len(), 200_000, "for a transfer");
    c.ask("CWD ios", 250);
    assert!(c.put("STOR sw.cfg", &piece(70_000)).starts_with("226"));
    let there = std::fs::read(up.dir.path().join("ios/sw.cfg")).expect("read");
    assert_eq!(there, piece(70_000));
    c.ask("CDUP", 250);
    c.ask("MKD new", 257);
    assert!(up.dir.path().join("new").is_dir());
    // PASV and active mode.
    let a = c.ask("PASV", 227);
    let list = a.split(['(', ')']).nth(1).expect("address");
    let mut d = TcpStream::connect(port(list).expect("address")).expect("data");
    c.ask("NLST new", 150);
    assert_eq!(d.read_to_end(&mut Vec::new()).expect("data"), 0);
    assert!(c.hear().starts_with("226"));
    let l = TcpListener::bind("127.0.0.1:0").expect("port");
    let p = l.local_addr().expect("address").port();
    let [high, low] = p.to_be_bytes();
    for how in [
        format!("PORT 127,0,0,1,{high},{low}"),
        format!("EPRT |1|127.0.0.1|{p}|"),
    ] {
        c.ask(&how, 200);
        c.send("RETR fw 1.bin");
        let mut all = Vec::new();
        let (mut d, _) = l.accept().expect("data");
        d.read_to_end(&mut all).expect("data");
        assert_eq!(all.len(), 200_000);
        assert!(c.hear().starts_with("150") && c.hear().starts_with("226"));
    }
    c.ask("QUIT", 221);
    assert!(c.over());
}

#[test]
fn text_mode_changes_line_ends_only_when_asked() {
    let up = up(true, false);
    std::fs::write(up.dir.path().join("a.txt"), b"one\ntwo\r\nthree\r").expect("file");
    let mut c = Client::sign_in(&up);
    c.ask("TYPE A", 200);
    assert_eq!(c.get("RETR a.txt"), b"one\r\ntwo\r\nthree\r");
    c.ask("SIZE a.txt", 550);
    assert!(
        c.put("STOR b.txt", b"one\r\ntwo\nx\ry\r\r\nz\r")
            .starts_with("226")
    );
    let b = std::fs::read(up.dir.path().join("b.txt")).expect("read");
    assert_eq!(b, b"one\ntwo\nx\ry\r\nz\r");
    c.ask("TYPE I", 200);
    assert_eq!(c.get("RETR a.txt"), b"one\ntwo\r\nthree\r");
    // The line end is cut by the pieces it comes in.
    let (mut cr, mut out) = (false, Vec::new());
    for b in b"a\r\nb\rc" {
        out.extend(from_text(&[*b], &mut cr));
    }
    assert_eq!(out, b"a\nb\rc");
}

/// Code review R1, C-M1: a client from this computer may be a far host behind a tunnel that nobody noticed. The ports of
/// this computer's own programs are not for it.
#[test]
fn active_mode_never_leads_to_this_computer() {
    let up = up(true, false);
    let l = TcpListener::bind("127.0.0.1:0").expect("port");
    l.set_nonblocking(true).expect("mode");
    let p = l.local_addr().expect("address").port();
    let [high, low] = p.to_be_bytes();
    let mut c = Client::sign_in(&up);
    for how in [
        format!("PORT 127,0,0,1,{high},{low}"),
        format!("EPRT |1|127.0.0.1|{p}|"),
    ] {
        c.ask(&how, 504);
        c.ask("RETR fw 1.bin", 425);
        c.ask("STOR request", 425);
    }
    let e = l.accept().map(|_| ()).expect_err("nobody knocked");
    assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock);
    assert_eq!(c.get("RETR fw 1.bin").len(), 200_000, "passive mode");
}

/// Review R1, M8: a page in a browser posts lines to a port, and none of them does anything.
#[test]
fn before_the_sign_in_nothing_else_is_heard() {
    let up = up(true, true);
    for (line, answers) in [
        ("GET / HTTP/1.1", false),
        ("POST /x HTTP/1.1", false),
        ("OPTIONS * HTTP/1.1", false),
        ("STOR x", true),
        ("PORT 127,0,0,1,0,22", true),
        ("LIST", true),
        ("-----------------------------1234", false),
        ("", true),
        ("Host: 127.0.0.1:2121", true),
    ] {
        let mut c = Client::connect(&up);
        // What a request would bring along behind it.
        c.send(&format!("{line}\r\nUSER anonymous\r\nPASS x\r\nMKD owned"));
        let a = c.hear();
        assert_eq!(a.starts_with("530"), answers, "{line}: {a}");
        assert!(c.over(), "{line}");
    }
    assert!(!up.dir.path().join("owned").exists());
    let mut c = Client::connect(&up);
    c.ask("AUTH TLS", 502);
    c.ask("SYST", 215);
    c.ask("USER anonymous", 331);
    c.ask("PASS me@", 230);
    let mut long = Client::connect(&up);
    long.send(&"x".repeat(2000));
    assert!(long.over(), "a line without an end");
}

#[test]
fn a_password_and_only_that_one() {
    let up = up(false, false);
    let mut c = Client::connect(&up);
    c.ask("USER anonymous", 331);
    c.ask("PASS me@", 530);
    c.ask(&format!("USER {USER}"), 331);
    c.ask("PASS Winter2026!", 530);
    c.ask("PASS", 421);
    assert!(c.over());
    let mut c = Client::sign_in(&up);
    c.ask("USER x", 503);
    up.run.stop();
    let mut said = String::new();
    while let Ok(e) = up.events.recv_timeout(Duration::from_secs(5)) {
        said += &format!("{e:?}");
    }
    assert!(said.contains("Guest") && !said.contains("Winter2026"));
    assert!(!said.contains(up.gate.password().show()));
}

#[test]
fn what_is_refused() {
    let up = up(true, false);
    let mut c = Client::sign_in(&up);
    for (line, code) in [
        ("RETR .secret", 553),
        ("RETR ../../etc/passwd", 550),
        ("RETR flash:/x", 553),
        ("CWD ..\\..", 553),
        ("RETR gone", 550),
        ("RETR ios", 550),
        ("CWD fw 1.bin", 550),
        ("DELE fw 1.bin", 502),
        ("RMD ios", 502),
        ("RNFR fw 1.bin", 502),
        ("RNTO x", 502),
        ("APPE fw 1.bin", 502),
        ("STOU", 502),
        ("SITE EXEC id", 502),
        ("SITE CHMOD 777 x", 502),
        ("MODE Z", 504),
        ("WHAT", 500),
        // Not a door to anywhere else: the bounce attack of RFC 2577.
        ("PORT 192,0,2,1,200,1", 504),
        ("PORT 127,0,0,1,0,22", 504),
        ("PORT 1,2,3", 501),
        ("EPRT |2|::1|50000|", 504),
        ("EPRT |1|127.0.0.1|80|", 504),
        ("EPRT |1|127.0.0.1", 501),
        ("RETR fw 1.bin", 425),
        ("STOR fw 1.bin", 550),
    ] {
        c.ask(line, code);
    }
    c.ask("REST 5", 350);
    c.ask("STOR new", 554);
    c.0.get_mut()
        .write_all(b"RETR \xff\xfa\xe4\r\n")
        .expect("send");
    c.hear();
    c.ask("CWD /", 250);
    c.ask("CWD ../../..", 250);
    assert!(c.ask("PWD", 257).contains("\"/\""));
    drop(up.run);
    let closed = super::tests::up(false, false);
    let mut c = Client::sign_in(&closed);
    c.ask("STOR x", 550);
    c.ask("MKD x", 550);
    assert_eq!(
        std::fs::read_dir(closed.dir.path()).expect("list").count(),
        3
    );
}

#[test]
fn half_an_upload_leaves_nothing_and_a_transfer_can_be_ended() {
    let up = up(true, false);
    let mut c = Client::sign_in(&up);
    let mut d = c.passive();
    c.ask("STOR half", 150);
    d.write_all(&piece(1000)).expect("data");
    // As old clients send it: with "interrupt" and "synch" in front.
    c.0.get_mut()
        .write_all(b"\xff\xf4\xff\xf2ABOR\r\n")
        .expect("send");
    assert!(c.hear().starts_with("426") && c.hear().starts_with("226"));
    assert!(!up.dir.path().join("half").exists());
    // The next one works, and a command that came too early waits.
    let mut d = c.passive();
    c.ask("STOR next", 150);
    c.send("PWD");
    d.write_all(b"x").expect("data");
    drop(d);
    assert!(c.hear().starts_with("226") && c.hear().starts_with("257"));
    // The client goes away in the middle.
    let mut d = c.passive();
    c.ask("STOR lost", 150);
    d.write_all(&piece(1000)).expect("data");
    drop(c);
    let mut done = Vec::new();
    while done.len() < 3 {
        match up.events.recv_timeout(Duration::from_secs(20)) {
            Ok(Event::Transfer(Transfer { name, state, .. })) if state != State::Running => {
                done.push((name, state == State::Done));
            }
            Ok(_) => {}
            Err(e) => panic!("{e}: {done:?}"),
        }
    }
    let of = |n: &str, d| (n.to_string(), d);
    assert_eq!(
        done,
        [of("/half", false), of("/next", true), of("/lost", false)]
    );
    assert!(!up.dir.path().join("lost").exists());
}

/// Review R1, M7: a data port is open for one connection and ten seconds, and one client holds one.
#[test]
fn a_data_port_closes_by_itself() {
    let up = up(false, false);
    let mut c = Client::sign_in(&up);
    let mut port = || -> u16 {
        let a = c.ask("EPSV", 229);
        a.split('|').nth(3).expect("port").parse().expect("port")
    };
    let first = port();
    let at = |p: u16| SocketAddr::from(([127, 0, 0, 1], p));
    assert_eq!(crate::doors::at(at(first)), Some(Kind::Ftp), "it is known");
    for _ in 0..50 {
        port();
    }
    let open = DATA_PORTS.filter(|p| crate::doors::at(at(*p)) == Some(Kind::Ftp));
    // Other tests of this program may hold some, too.
    assert!(open.count() < 16);
    let last = port();
    assert!(TcpStream::connect(at(last)).is_ok());
    std::thread::sleep(Duration::from_secs(11));
    assert!(TcpStream::connect(at(last)).is_err(), "closed");
}

#[test]
fn addresses_and_lines() {
    let a = |s: &str| Some(s.parse::<SocketAddr>().expect("address"));
    assert_eq!(port("10,0,0,5,200,13"), a("10.0.0.5:51213"));
    assert_eq!(eprt("|1|10.0.0.5|51213|"), a("10.0.0.5:51213"));
    assert_eq!(eprt("|2|fd00::5|51213|"), a("[fd00::5]:51213"));
    for bad in [
        "",
        "|",
        "|1|",
        "|1|fd00::5|1|",
        "|2|10.0.0.5|1|",
        "|1|10.0.0.5|99999|",
        "\u{e4}1",
    ] {
        assert_eq!(eprt(bad), None, "{bad}");
    }
    for bad in [
        "",
        "1,2,3,4,5",
        "1,2,3,4,5,6,7",
        "1,2,3,4,5,256",
        "-1,2,3,4,5,6",
    ] {
        assert_eq!(port(bad), None, "{bad}");
    }
    assert_eq!(plain(b"\xff\xf4\xff\xf2ABOR"), b"ABOR");
    assert_eq!(plain(b"\xff\xfd\x06NOOP"), b"NOOP");
    assert_eq!(plain(b"a\xff\xffb"), b"a\xffb");
    assert_eq!(plain(b"\xff"), b"");
    assert_eq!(parts("retr  a b "), ("RETR".into(), "a b "));
    assert_eq!(stamp(951_782_399), "20000228235959");
}
