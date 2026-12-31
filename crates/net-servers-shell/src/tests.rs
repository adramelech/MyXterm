//! The shell as a Telnet client meets it. `/bin/sh` on Unix, `cmd.exe` on Windows.

use super::*;
use myxterm_net_servers::clients::Net;
use myxterm_net_servers::login::{Gate, Password, USER};
use myxterm_net_servers::shell::IDLE;
use myxterm_net_servers::{
    Clients, Common, End, Event, Kind, Left, Refusal, Run, Service, Services, State, start,
};
use std::io::{Read as _, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::mpsc::{Receiver, channel};
use std::time::Instant;

const WAIT: Duration = Duration::from_secs(20);

fn program() -> Program {
    #[cfg(unix)]
    return Program {
        path: "/bin/sh".into(),
        args: Vec::new(),
        home: std::env::temp_dir(),
    };
    #[cfg(windows)]
    return Program {
        path: PathBuf::from(std::env::var_os("SystemRoot").expect("Windows"))
            .join("System32\\cmd.exe"),
        args: vec!["/Q".into()],
        home: std::env::temp_dir(),
    };
}

struct Up {
    run: Run,
    events: Receiver<Event>,
    at: SocketAddr,
    gate: Arc<Gate>,
}

fn up_with(idle: Duration, home: Option<PathBuf>) -> Up {
    let gate = Gate::first_only(Password::made().expect("password")).careful();
    let gate = Arc::new(gate);
    let mut p = program();
    p.home = home.unwrap_or(p.home);
    let telnet = Telnet {
        port: 0,
        gate: Arc::clone(&gate),
        // The machine that runs the tests may be root's.
        shells: LocalShell::checked(p, false).expect("a full path"),
        idle,
    };
    let ip = Ipv4Addr::LOCALHOST.into();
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
    let services = || Ok(vec![Box::new(telnet) as Box<dyn Service>] as Services);
    let run = start(common, services, move |e| drop(tx.send(e))).expect("thread");
    let at = match events.recv_timeout(WAIT) {
        Ok(Event::Listening(all)) => all[0].addr,
        e => panic!("{e:?}"),
    };
    Up {
        run,
        events,
        at,
        gate,
    }
}

fn up() -> Up {
    up_with(IDLE, None)
}

struct Client {
    s: TcpStream,
    seen: Vec<u8>,
}

impl Client {
    fn new(up: &Up) -> Client {
        let s = TcpStream::connect(up.at).expect("connect");
        s.set_read_timeout(Some(WAIT)).expect("timeout");
        Client {
            s,
            seen: Vec::new(),
        }
    }

    fn send(&mut self, b: impl AsRef<[u8]>) {
        self.s.write_all(b.as_ref()).expect("send");
    }

    /// Everything up to `what`, which is taken away.
    fn until(&mut self, what: &str) -> String {
        loop {
            if let Some(i) = self
                .seen
                .windows(what.len())
                .position(|w| w == what.as_bytes())
            {
                let got: Vec<u8> = self.seen.drain(..i + what.len()).collect();
                return String::from_utf8_lossy(&got).into();
            }
            let mut b = [0; 4096];
            match self.s.read(&mut b) {
                Ok(n) if n > 0 => self.seen.extend_from_slice(&b[..n]),
                e => panic!("{e:?} after {:?}", String::from_utf8_lossy(&self.seen)),
            }
        }
    }

    /// What still comes, until the server closes.
    fn rest(mut self) -> String {
        let mut b = [0; 4096];
        loop {
            match self.s.read(&mut b) {
                Ok(0) => break,
                Ok(n) => self.seen.extend_from_slice(&b[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
                Err(e) => panic!("{e}: it is still open"),
            }
        }
        String::from_utf8_lossy(&self.seen).into()
    }

    fn sign_in(up: &Up) -> Client {
        let mut c = Client::new(up);
        c.until("login: ");
        c.send(format!("{USER}\r\n"));
        c.until("Password: ");
        c.send(format!("{}\r\0", up.gate.password().show()));
        c
    }
}

fn wait_for(events: &Receiver<Event>, mut f: impl FnMut(Event) -> bool) {
    let end = Instant::now() + WAIT;
    while let Ok(e) = events.recv_timeout(end.saturating_duration_since(Instant::now())) {
        if f(e) {
            return;
        }
    }
    panic!("it never came");
}

fn left(up: &Up, why: Left) {
    wait_for(
        &up.events,
        |e| matches!(e, Event::Guest(g) if g.left == Some(why)),
    );
}

#[test]
fn never_with_administrator_rights_and_only_by_a_full_path() {
    let r = LocalShell::checked(program(), true).map(drop);
    assert_eq!(r, Err(StartError::Elevated));
    let mut p = program();
    p.path = "sh".into();
    assert!(matches!(
        LocalShell::checked(p, false),
        Err(StartError::Other(_))
    ));
}

#[test]
fn nothing_of_ours_gets_into_the_shell() {
    let all = [
        ("PATH", "/bin"),
        ("MYXTERM_TOKEN", "x"),
        ("MyXterm_agent", "x"),
        ("BW_SESSION", "x"),
        ("TERM", "dumb"),
        ("COLORTERM", "truecolor"),
    ];
    let all = all.map(|(a, b)| (OsString::from(a), OsString::from(b)));
    let got = clean(all.into_iter(), "vt100");
    let want = [("PATH", "/bin"), ("TERM", "vt100")];
    assert_eq!(
        got,
        want.map(|(a, b)| (OsString::from(a), OsString::from(b)))
    );
}

#[test]
fn wrong_ones_get_no_shell() {
    let up = up();
    for (name, password) in [(USER, "wrong"), ("root", "right"), (USER, "")] {
        let mut c = Client::new(&up);
        {
            c.until("login: ");
            c.send(format!("{name}\r\n"));
            assert_eq!(c.until("Password: "), format!("{name}\r\nPassword: "));
            let p = match password {
                "right" => up.gate.password().show().to_string(),
                p => p.into(),
            };
            let asked = Instant::now();
            c.send(format!("{p}\r\n"));
            assert_eq!(c.until("login: "), "\r\nLogin incorrect\r\nlogin: ");
            assert!(
                asked.elapsed() >= Duration::from_millis(900),
                "it costs time"
            );
        }
        assert!(up.run.present().is_empty());
    }
}

#[test]
fn three_wrong_ones_are_the_end_and_five_block() {
    let up = up();
    let mut c = Client::new(&up);
    for _ in 0..3 {
        c.until("login: ");
        c.send(format!("{USER}\r\nwrong\r\n"));
        c.until("incorrect");
    }
    assert!(!c.rest().contains("login:"));
    let mut c = Client::new(&up);
    for _ in 0..2 {
        c.until("login: ");
        c.send(format!("{USER}\r\nwrong\r\n"));
        c.until("incorrect");
    }
    drop(c);
    let mut c = Client::sign_in(&up);
    c.until("incorrect");
}

/// As long as the shell over SSH can't be reached from elsewhere either (code review R2, M2).
#[test]
fn it_listens_on_this_computer_only() {
    let telnet = Telnet {
        port: 0,
        gate: Arc::new(Gate::first_only(Password::made().expect("password"))),
        shells: LocalShell::checked(program(), false).expect("a full path"),
        idle: IDLE,
    };
    let own = Net {
        addr: Ipv4Addr::LOCALHOST.into(),
        prefix: 8,
    };
    let common = Common {
        ip: "192.0.2.1".parse().expect("address"),
        card: "eth0".into(),
        clients: Clients::parse("", own, false).expect("clients"),
        stop_after: None,
    };
    let (tx, events) = channel();
    let services = || Ok(vec![Box::new(telnet) as Box<dyn Service>] as Services);
    let _run = start(common, services, move |e| drop(tx.send(e))).expect("thread");
    let e = events.recv_timeout(WAIT).expect("an answer");
    let why = myxterm_net_servers::StartError::OnlyHere(Kind::Telnet);
    assert_eq!(e, Event::Ended(End::Failed(why)));
}

/// A web page can make a browser post to a port of this computer.
#[test]
fn a_browser_and_tls_get_no_second_question() {
    let up = up();
    for raw in [
        &b"POST / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"[..],
        b"\x16\x03\x01\x02\0\x01",
        b"Host: 127.0.0.1\r\n",
    ] {
        let mut c = Client::new(&up);
        c.until("login: ");
        c.send(raw);
        assert!(!c.rest().contains("Password"));
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use rustix::process::{Pid, test_kill_process};

    /// The number that a command in the guest's shell said. An old bash takes `!>` for a question about its history, so the
    /// commands have a space after `$!`.
    fn number(c: &mut Client, command: &str) -> Pid {
        c.send(format!("{command}\n"));
        c.until("<<");
        let n = c.until(">>");
        let n = n.trim_end_matches('>').trim().parse().expect("a number");
        Pid::from_raw(n).expect("a process")
    }

    fn gone(p: Pid) {
        let began = Instant::now();
        while test_kill_process(p).is_ok() {
            assert!(began.elapsed() < WAIT, "{p:?} is still there");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_shell_with_size_and_type() {
        let home = tempfile::tempdir().expect("folder");
        let up = up_with(IDLE, Some(home.path().into()));
        let mut c = Client::new(&up);
        c.until("login: ");
        // 100 by 30, and "XTERM-256COLOR".
        c.send(b"\xff\xfb\x1f\xff\xfb\x18\xff\xfa\x1f\0\x64\0\x1e\xff\xf0");
        c.send(b"\xff\xfa\x18\0XTERM-256COLOR\xff\xf0");
        c.send(format!("{USER}\r\n{}\r\n", up.gate.password().show()));
        // The echo of a command must not look like its answer.
        c.send("stty size; echo \"<$TERM>\" \"[$(pwd -P)]\" \"{$MYXTERM_X}\"\r\n");
        c.until("30 100");
        c.until("<xterm-256color>");
        let here = home.path().canonicalize().expect("folder");
        c.until(&format!("[{}] {{}}", here.display()));
        c.send(b"\xff\xfa\x1f\0\x50\0\x18\xff\xf0stty size\r\n");
        c.until("24 80");
        assert_eq!(up.run.present().len(), 1);
        c.send("exit 3\r\n");
        c.rest();
        left(&up, Left::Gone);
    }

    #[test]
    fn everything_ends_with_the_connection() {
        let up = up();
        // Its shell with job control puts the job into a group of its own; another one ignores the hang-up.
        for how in 0..3 {
            let mut c = Client::sign_in(&up);
            let shell = number(&mut c, "set -m; echo \"<\"\"<$$>>\"");
            let job = number(&mut c, "sleep 1000 & j=$! ; echo \"<\"\"<$j>>\"");
            let deaf = number(
                &mut c,
                "(trap '' HUP TERM; while :; do sleep 1; done) & j=$! ; echo \"<\"\"<$j>>\"",
            );
            match how {
                0 => drop(c),
                1 => up.run.disconnect(None),
                // By itself.
                _ => c.send("exit\nexit\n"),
            }
            for p in [shell, job, deaf] {
                gone(p);
            }
        }
        let mut c = Client::sign_in(&up);
        let deaf = number(
            &mut c,
            "(trap '' HUP; while :; do sleep 1; done) & j=$! ; echo \"<\"\"<$j>>\"",
        );
        drop(up.run);
        gone(deaf);
    }

    /// MyXterm quits while a guest is there (code review R2, M1). This test starts itself once more as the program that ends.
    #[test]
    fn everything_ends_with_the_program() {
        use myxterm_spawn_lock::RunElsewhere as _;
        const ENDS: &str = "MYXTERM_TEST_THIS_ONE_ENDS";
        if std::env::var_os(ENDS).is_some() {
            let up = up();
            let mut c = Client::sign_in(&up);
            for line in [
                "set -m; echo \"<\"\"<$$>>\"",
                "sleep 1000 & j=$! ; echo \"<\"\"<$j>>\"",
                "(trap '' HUP TERM; while :; do sleep 1; done) & j=$! ; echo \"<\"\"<$j>>\"",
            ] {
                println!("[[{}]]", number(&mut c, line).as_raw_nonzero());
            }
            up.run.stop();
            let began = Instant::now();
            assert!(end_all(GRACE), "somebody is left");
            println!("[[{}]]", began.elapsed().as_millis());
            let again = crate::sessions::Session::start(|| unreachable!("a new shell"));
            println!("{}", again.err().map_or("[[0]]", |_| "[[1]]"));
            // Without the end of a test: nothing that another thread would still do.
            std::process::exit(0);
        }
        let me = std::env::current_exe().expect("this program");
        let name = "tests::unix::everything_ends_with_the_program";
        let out = std::process::Command::new(me)
            .args(["--exact", name, "--nocapture"])
            .env(ENDS, "1")
            .output_elsewhere()
            .expect("started");
        let text = String::from_utf8_lossy(&out.stdout);
        let said: Vec<i32> = (text.split("[[").skip(1))
            .map(|s| s.split_once("]]").expect("a number").0)
            .map(|n| n.parse().expect("a number"))
            .collect();
        let [shell, job, deaf, waited, refused] = said[..] else {
            panic!("{text} {}", String::from_utf8_lossy(&out.stderr));
        };
        for p in [shell, job, deaf] {
            gone(Pid::from_raw(p).expect("a process"));
        }
        assert!(waited < 3_000, "the quit waits for {waited} ms");
        assert_eq!(refused, 1, "no new shell at the end");
    }

    /// Linked C code may open files that every new program inherits (code review R2, S5).
    #[test]
    fn a_shell_inherits_only_its_terminal() {
        use std::os::fd::AsRawFd as _;
        let file = tempfile::tempfile().expect("file");
        let open = rustix::io::fcntl_dupfd_cloexec(&file, 60).expect("copy");
        rustix::io::fcntl_setfd(&open, rustix::io::FdFlags::empty())
            .expect("inherited from now on");
        assert!(
            (60..200).contains(&open.as_raw_fd()),
            "outside what is looked at"
        );
        let up = up();
        let mut c = Client::sign_in(&up);
        // A child looks: what the shell opened for itself doesn't reach it.
        c.send("echo \"<\"\"<$(/bin/sh -c 'for n in $(seq 3 200); do [ -e /dev/fd/$n ] && echo $n; done; echo end' | tr '\\n' ' ')>>\"\n");
        c.until("<<");
        assert_eq!(c.until(">>").trim_end_matches('>').trim(), "end");
    }

    #[test]
    fn one_for_each_address_and_none_before_the_sign_in() {
        let up = up();
        let mut a = Client::sign_in(&up);
        number(&mut a, "echo \"<\"\"<$$>>\"");
        let b = Client::sign_in(&up);
        assert!(b.rest().contains("No more shells"));
        // Its place is free as soon as it is gone.
        drop(a);
        left(&up, Left::Gone);
        std::thread::sleep(Duration::from_millis(200));
        let mut c = Client::sign_in(&up);
        number(&mut c, "echo \"<\"\"<$$>>\"");
    }

    #[test]
    fn a_guest_that_does_nothing_and_one_that_takes_nothing() {
        let up = up_with(Duration::from_secs(2), None);
        let mut c = Client::sign_in(&up);
        let shell = number(&mut c, "echo \"<\"\"<$$>>\"");
        // Output alone doesn't keep it open.
        c.send("while :; do echo x; sleep 0.2; done\n");
        assert!(c.rest().contains("No key for"));
        gone(shell);

        let up = up_with(IDLE, None);
        let mut c = Client::sign_in(&up);
        let shell = number(&mut c, "echo \"<\"\"<$$>>\"");
        c.send("yes\n");
        // Ctrl-C comes through while the output stands still, so this isn't the way it ends.
        gone_soon(&up, shell);
    }

    /// The patience with a guest that reads nothing is a minute: here a person ends it.
    fn gone_soon(up: &Up, shell: Pid) {
        std::thread::sleep(Duration::from_secs(1));
        up.run.disconnect(None);
        left(up, Left::Cut);
        gone(shell);
    }
}

#[cfg(windows)]
#[test]
fn a_shell_and_everything_ends_with_it() {
    let up = up();
    let mut c = Client::sign_in(&up);
    c.send("echo [%TERM%] {%MYXTERM_X%}\r\n");
    c.until("[xterm]");
    // A program that the shell starts holds a file open; the file can be removed only after its end.
    let dir = tempfile::tempdir().expect("folder");
    let file = dir.path().join("held");
    let line = format!(
        "start /b powershell -NoProfile -Command \"$f=[IO.File]::Open('{}','Create','Write','None'); 'he'+'ld'; Start-Sleep 1000\"\r\n",
        file.display()
    );
    c.send(line);
    c.until("held\r\n");
    assert!(std::fs::remove_file(&file).is_err(), "it is held");
    up.run.disconnect(None);
    left(&up, Left::Cut);
    let began = Instant::now();
    while std::fs::remove_file(&file).is_err() {
        assert!(began.elapsed() < WAIT, "its program is still there");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn stop_ends_the_sign_in_too() {
    let up = up();
    let mut c = Client::new(&up);
    c.until("login: ");
    up.run.stop();
    wait_for(&up.events, |e| match e {
        Event::Transfer(t) => {
            assert!(t.kind == Kind::Telnet && t.state != State::Failed(Refusal::NoShell));
            false
        }
        e => e == Event::Ended(End::Stopped),
    });
    c.rest();
}
