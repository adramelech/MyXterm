//! The servers against programs that people have: curl, lftp, logger and iperf3. A program that isn't there is passed
//! over, except with `MYXTERM_NEEDS_REAL_PROGRAMS=1` (CI on Linux installs them): there it is a failure.
#![cfg(unix)]
#![expect(
    clippy::disallowed_types,
    reason = "the programs on the other side, not the servers"
)]

use myxterm_net_servers::clients::Net;
use myxterm_net_servers::ftp::Ftp;
use myxterm_net_servers::login::{Gate, Password, USER};
use myxterm_net_servers::share::Share;
use myxterm_net_servers::speed::{self, Board, Now, Plan, Speed};
use myxterm_net_servers::syslog::{Filter, Store, Syslog};
use myxterm_net_servers::{At, Clients, Common, Env, Event, Run, Service, Services};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, mpsc::channel};
use std::time::{Duration, Instant};

const HOME: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
const WAIT: Duration = Duration::from_secs(20);

fn there(program: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path).any(|d| d.join(program).is_file());
    let needed = std::env::var_os("MYXTERM_NEEDS_REAL_PROGRAMS").is_some();
    assert!(found || !needed, "{program} is needed here");
    if !found {
        eprintln!("{program} isn't here: not tried");
    }
    found
}

fn up(service: impl Service + 'static) -> Option<(Run, Vec<At>)> {
    up_at(HOME, "lo0", 8, service)
}

fn up_at(
    ip: IpAddr,
    card: &str,
    prefix: u8,
    service: impl Service + 'static,
) -> Option<(Run, Vec<At>)> {
    let own = Net { addr: ip, prefix };
    let common = Common {
        ip,
        card: card.into(),
        clients: Clients::parse("", own, false).expect("clients"),
        stop_after: None,
    };
    let (tx, events) = channel();
    let services = || Ok(vec![Box::new(service) as Box<dyn Service>] as Services);
    let run = myxterm_net_servers::start(common, services, move |e| drop(tx.send(e)));
    match events.recv_timeout(WAIT) {
        Ok(Event::Listening(at)) => Some((run.expect("thread"), at)),
        _ => None,
    }
}

/// For servers with two sockets on one port, which the system can't choose. Somebody may take it in between.
fn up_on_a_port<S: Service + 'static>(make: impl Fn(u16) -> S) -> (Run, SocketAddr) {
    for _ in 0..20 {
        if let Some((run, at)) = up(make(free_port())) {
            return (run, at[0].addr);
        }
    }
    panic!("no port");
}

fn free_port() -> u16 {
    let l = TcpListener::bind((HOME, 0)).expect("port");
    l.local_addr().expect("address").port()
}

/// Never waits for ever, and leaves nothing behind.
fn run(program: &str, args: &[&str], folder: &Path) -> Output {
    let mut child = Command::new(program)
        .args(args)
        .current_dir(folder)
        // No settings of the person whose computer this is.
        .env("HOME", folder)
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(folder.join("said.out")).expect("file"))
        .stderr(std::fs::File::create(folder.join("said.err")).expect("file"))
        .spawn()
        .expect("start");
    let end = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(s) = child.try_wait().expect("wait") {
            break s;
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{program} {args:?} never ends");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let said = |n: &str| std::fs::read(folder.join(n)).unwrap_or_default();
    Output {
        status,
        stdout: said("said.out"),
        stderr: said("said.err"),
    }
}

fn fine(what: &str, o: &Output) -> String {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert!(o.status.success(), "{what}: {}\n{out}\n{err}", o.status);
    out
}

fn piece(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

struct Shared {
    _run: Run,
    at: SocketAddr,
    dir: tempfile::TempDir,
    own: tempfile::TempDir,
    password: String,
}

fn ftp() -> Shared {
    ftp_at(HOME, "lo0", 8)
}

fn ftp_at(ip: IpAddr, card: &str, prefix: u8) -> Shared {
    let dir = tempfile::Builder::new().prefix("shared").tempdir();
    let dir = dir.expect("folder");
    std::fs::write(dir.path().join("fw 1.bin"), piece(3_000_000)).expect("file");
    std::fs::create_dir(dir.path().join("ios")).expect("folder");
    let share = Share::open(dir.path(), &Env::default(), true, false).expect("open");
    let gate = Arc::new(Gate::first_only(Password::made().expect("password")));
    let password = gate.password().show().to_string();
    let service = Ftp {
        port: 0,
        share: Arc::new(share),
        gate,
        anonymous: false,
    };
    let (run, at) = up_at(ip, card, prefix, service).expect("it listens");
    let own = tempfile::tempdir().expect("folder");
    std::fs::write(own.path().join("sw.cfg"), piece(700_000)).expect("file");
    Shared {
        _run: run,
        at: at[0].addr,
        dir,
        own,
        password,
    }
}

impl Shared {
    fn got(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.own.path().join(name)).expect(name)
    }

    fn came(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.dir.path().join(name)).expect(name)
    }
}

#[test]
fn curl_reads_and_writes_by_ftp() {
    if !there("curl") {
        return;
    }
    let s = ftp();
    let who = format!("{USER}:{}", s.password);
    let url = |p: &str| format!("ftp://{}/{p}", s.at);
    let curl = |args: &[&str]| {
        let mut all = vec!["-q", "-sS", "--noproxy", "*", "-u", &who];
        all.extend(args);
        run("curl", &all, s.own.path())
    };
    assert!(fine("list", &curl(&[&url("")])).contains("fw 1.bin"));
    // EPSV and PASV.
    for (i, how) in [&[][..], &["--disable-epsv"]].into_iter().enumerate() {
        let (from, to) = (url("fw%201.bin"), format!("got{i}"));
        let mut args = how.to_vec();
        args.extend(["-o", &to, &from]);
        fine("get", &curl(&args));
        assert_eq!(s.got(&to), piece(3_000_000), "{how:?}");
    }
    // A server that connects back to its own computer would open other programs' ports to a far host.
    let o = curl(&["--ftp-port", "127.0.0.1", "-o", "no", &url("fw%201.bin")]);
    assert_eq!(o.status.code(), Some(30), "PORT is refused");
    // Goes on where it was broken off.
    std::fs::write(s.own.path().join("half"), piece(1_234_567)).expect("half");
    fine(
        "go on",
        &curl(&["-C", "-", "-o", "half", &url("fw%201.bin")]),
    );
    assert_eq!(s.got("half"), piece(3_000_000));
    fine("put", &curl(&["-T", "sw.cfg", &url("ios/sw.cfg")]));
    assert_eq!(s.came("ios/sw.cfg"), piece(700_000));
    let o = curl(&["-T", "sw.cfg", &url("ios/sw.cfg")]);
    assert!(!o.status.success(), "it is there already");
    let o = run(
        "curl",
        &[
            "-q",
            "-sS",
            "--noproxy",
            "*",
            "-u",
            "myxterm:wrong",
            &url(""),
        ],
        s.own.path(),
    );
    assert_eq!(o.status.code(), Some(67), "not signed in");
}

#[test]
fn lftp_reads_and_writes() {
    if !there("lftp") {
        return;
    }
    let s = ftp();
    let site = format!("ftp://{USER}:{}@{}", s.password, s.at);
    // The server takes only two at once that didn't sign in yet; lftp comes again, as it does without any setting.
    let ask = |commands: &str| {
        let all = format!(
            "set net:max-retries 5; set net:reconnect-interval-base 1; set net:timeout 10; set cmd:fail-exit yes; set ftp:ssl-allow no; open {site}; {commands}; bye"
        );
        run("lftp", &["--norc", "-c", &all], s.own.path())
    };
    let said = fine(
        "both ways",
        &ask("cls -l; get \"fw 1.bin\" -o a; mkdir new; put sw.cfg -o new/c.cfg"),
    );
    assert!(said.contains("fw 1.bin"), "{said}");
    assert_eq!(s.got("a"), piece(3_000_000));
    assert_eq!(s.came("new/c.cfg"), piece(700_000));
    // The whole folder, over several connections at once.
    fine("mirror", &ask("mirror -P 3 / all"));
    assert_eq!(s.got("all/new/c.cfg"), piece(700_000));
    // Refused on purpose, also for what the client itself sent.
    for never in ["rm \"fw 1.bin\"", "mv new/c.cfg new/d.cfg", "rmdir ios"] {
        let o = ask(never);
        let said = String::from_utf8_lossy(&o.stderr);
        assert!(
            !o.status.success() && said.contains("502"),
            "{never}: {said}"
        );
    }
    assert_eq!(s.came("fw 1.bin").len(), 3_000_000);
    assert_eq!(s.came("new/c.cfg").len(), 700_000);
    assert!(s.dir.path().join("ios").is_dir() && !s.dir.path().join("new/d.cfg").exists());
}

/// Active mode, where the server connects to the client: only to another computer. CI makes one, a network namespace with a
/// cable to it: `MYXTERM_FAR` holds its name, the card here and the address here, which is one of a /24.
#[test]
fn active_mode_reaches_another_computer() {
    let Ok(far) = std::env::var("MYXTERM_FAR") else {
        assert!(
            std::env::var_os("MYXTERM_NEEDS_REAL_PROGRAMS").is_none() || !cfg!(target_os = "linux"),
            "MYXTERM_FAR is needed here"
        );
        eprintln!("there is no other computer: not tried");
        return;
    };
    let [space, card, ip] = far.split(' ').collect::<Vec<_>>()[..] else {
        panic!("{far}");
    };
    let s = ftp_at(ip.parse().expect("address"), card, 24);
    let there = |args: &[&str]| {
        let mut all = vec!["-n", "ip", "netns", "exec", space];
        all.extend(args);
        run("sudo", &all, s.own.path())
    };
    let who = format!("{USER}:{}", s.password);
    let from = format!("ftp://{}/fw%201.bin", s.at);
    for (to, how) in [("eprt", "--eprt"), ("port", "--disable-eprt")] {
        let args = [
            "curl",
            "-q",
            "-sS",
            "-u",
            &who,
            "--ftp-port",
            "-",
            how,
            "-o",
            to,
            &from,
        ];
        fine(how, &there(&args));
        assert_eq!(s.got(to), piece(3_000_000), "{how}");
    }
    let commands = format!(
        "set net:max-retries 1; set net:timeout 10; set cmd:fail-exit yes; set ftp:ssl-allow no; \
         set ftp:passive-mode no; open ftp://{USER}:{}@{}; get \"fw 1.bin\" -o d; put sw.cfg; bye",
        s.password, s.at
    );
    fine("lftp", &there(&["lftp", "--norc", "-c", &commands]));
    assert_eq!(s.got("d"), piece(3_000_000));
    assert_eq!(s.came("sw.cfg"), piece(700_000));
}

/// `logger` of util-linux; the one of macOS sends nothing over a network.
#[test]
fn logger_is_heard() {
    if !cfg!(target_os = "linux") || !there("logger") {
        return;
    }
    let store = Arc::new(Store::default());
    let (_run, at) = up_on_a_port(|port| Syslog {
        port,
        udp: true,
        tcp: true,
        store: Arc::clone(&store),
        file: None,
    });
    let folder = tempfile::tempdir().expect("folder");
    let port = at.port().to_string();
    let mut texts = Vec::new();
    for (i, way) in ["-d", "-T"].into_iter().enumerate() {
        for (k, form) in [
            &["--rfc3164"][..],
            &["--rfc5424"],
            &["--rfc5424", "--octet-count"],
        ]
        .into_iter()
        .enumerate()
        {
            let text = format!("Interface Gi0/{i}{k} changed state to down");
            let mut args = vec![
                "-n",
                "127.0.0.1",
                "-P",
                &port,
                way,
                "-p",
                "local7.err",
                "-t",
                "sw1",
            ];
            args.extend(form);
            args.push(&text);
            fine("logger", &run("logger", &args, folder.path()));
            texts.push(text);
        }
    }
    let end = Instant::now() + WAIT;
    let all = loop {
        let all = store.news(None, &Filter::default()).messages;
        if all.len() >= texts.len() {
            break all;
        }
        assert!(
            Instant::now() < end,
            "{} of {} came",
            all.len(),
            texts.len()
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    for text in texts {
        let m = all.iter().find(|m| m.text().contains(&text));
        let m = m.unwrap_or_else(|| {
            panic!(
                "{text}: {:?}",
                all.iter().map(|m| m.line()).collect::<Vec<_>>()
            )
        });
        assert_eq!((m.severity, m.program()), (Some(3), "sw1"), "{text}");
    }
}

/// The bytes that iperf3 says it got.
fn bytes(json: &str, sum: &str) -> u64 {
    let v: serde_json::Value = serde_json::from_str(json).expect(json);
    v["end"][sum]["bytes"]
        .as_u64()
        .unwrap_or_else(|| panic!("{json}"))
}

#[test]
fn iperf3_measures_against_this_server() {
    if !there("iperf3") {
        return;
    }
    let board = Arc::new(Board::default());
    let (_run, at) = up_on_a_port(|port| Speed {
        port,
        longest: 30,
        udp_rate: 20_000_000,
        board: Arc::clone(&board),
    });
    let folder = tempfile::tempdir().expect("folder");
    let port = at.port().to_string();
    let ways: [(&[&str], &str); 6] = [
        (&[], "sum_received"),
        (&["-R"], "sum_received"),
        (&["-P", "4"], "sum_received"),
        (&["-P", "4", "-R"], "sum_received"),
        (&["-u", "-b", "8M"], "sum"),
        (&["-u", "-b", "8M", "-R"], "sum"),
    ];
    for (n, (way, sum)) in ways.into_iter().enumerate() {
        // This server rests for a second after each test.
        std::thread::sleep(Duration::from_millis(1200));
        let mut args = vec!["-c", "127.0.0.1", "-p", &port, "-t", "2", "-J"];
        args.extend(way);
        let said = fine(
            &format!("iperf3 {way:?}"),
            &run("iperf3", &args, folder.path()),
        );
        assert!(bytes(&said, sum) > 500_000, "{way:?}: {said}");
        let end = Instant::now() + Duration::from_secs(5);
        while !board.look(|t| t.len() == n + 1 && matches!(t[0].now, Now::Done { .. })) {
            let now = board.look(|t| t.front().cloned());
            assert!(Instant::now() < end, "{way:?}: {now:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    // What isn't here is refused with words, and the next test works.
    std::thread::sleep(Duration::from_millis(1200));
    let args = ["-c", "127.0.0.1", "-p", &port, "-t", "1", "--bidir"];
    assert!(!run("iperf3", &args, folder.path()).status.success());
    std::thread::sleep(Duration::from_millis(1200));
    let args = ["-c", "127.0.0.1", "-p", &port, "-t", "1"];
    fine("after it", &run("iperf3", &args, folder.path()));
}

struct Killed(std::process::Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn this_client_measures_against_iperf3() {
    if !there("iperf3") {
        return;
    }
    let port = free_port();
    let server = Command::new("iperf3")
        .args(["-s", "-B", "127.0.0.1", "-p", &port.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let _server = Killed(server.expect("start"));
    let end = Instant::now() + WAIT;
    while TcpStream::connect((HOME, port)).is_err() {
        assert!(Instant::now() < end, "iperf3 never listens");
        std::thread::sleep(Duration::from_millis(50));
    }
    // It took that for a client; it is over in a moment.
    std::thread::sleep(Duration::from_millis(500));
    for (udp, reverse, streams) in [
        (false, false, 1),
        (false, true, 1),
        (false, false, 4),
        (false, true, 4),
        (true, false, 1),
        (true, true, 1),
    ] {
        let plan = Plan {
            udp,
            reverse,
            streams,
            time: 2,
            len: if udp { speed::UDP_LEN } else { Plan::tcp().len },
            rate: if udp { 8_000_000 } else { 0 },
            ..Plan::tcp()
        };
        let board = Arc::new(Board::default());
        let (tx, rx) = channel();
        let told = move || {
            let _ = tx.send(());
        };
        let run = speed::client::start("127.0.0.1".into(), port, plan, Arc::clone(&board), told);
        let _run = run.expect("start");
        let now = loop {
            rx.recv_timeout(Duration::from_secs(30)).expect("news");
            match board.look(|t| t[0].now.clone()) {
                Now::Running => {}
                now => break now,
            }
        };
        let Now::Done { sent, received } = now else {
            panic!("{plan:?}: {now:?}");
        };
        assert!(
            received.bytes > 500_000 && sent.bytes >= received.bytes,
            "{plan:?}: {sent:?} {received:?}"
        );
        std::thread::sleep(Duration::from_millis(300));
    }
}
