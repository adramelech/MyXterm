//! The start over SSH, against the in-process server of crates/ssh: it runs our command line in a real shell, where a
//! script plays mosh-server and names the port and key of a fake one.

#![cfg(unix)]

mod host;
#[path = "../../ssh/tests/support/mod.rs"]
mod support;

use host::{Host, wait_for};
use myxterm_moshterm::{Live, Options, State, Why, stream_spec};
use myxterm_ssh::AgentSource;
use myxterm_sshterm::{Hop, Request, Target, UiBroker};
use myxterm_terminal::{Palette, Session, Size};
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};
use support::{ServerOpts, TestServer};

const SIZE: Size = Size {
    cols: 80,
    rows: 24,
    cell_width: 8,
    cell_height: 16,
};

struct Setup {
    ssh: TestServer,
    dir: tempfile::TempDir,
    /// `Debug` of everything the pane was told.
    told: Arc<Mutex<Vec<String>>>,
}

fn setup() -> Setup {
    let opts = ServerOpts {
        accept_none: true,
        exec_shell: true,
        ..Default::default()
    };
    Setup {
        ssh: TestServer::start(1, opts),
        dir: tempfile::tempdir().unwrap(),
        told: Arc::default(),
    }
}

impl Setup {
    fn target(&self) -> Target {
        let known = self.dir.path().join("known_hosts");
        let line = format!(
            "[127.0.0.1]:{} {}\n",
            self.ssh.port(),
            self.ssh.host_key.to_openssh()
        );
        std::fs::write(&known, line).unwrap();
        let mut t = Target::new(Hop::new("127.0.0.1", self.ssh.port(), "alice"), vec![known]);
        t.agent = AgentSource::Disabled;
        t
    }

    /// A program that plays mosh-server; the path has what a shell would trip over.
    fn server(&self, script: &str) -> Options {
        let path = self.dir.path().join("mosh server $(x)");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Options {
            server: path.to_str().unwrap().into(),
            ports: "1024-65535".parse_ports(),
        }
    }

    fn open(&self, target: &Target, options: Options) -> (Session, Arc<Live>) {
        let (broker, mut rx) = UiBroker::new(target, None, None);
        let told = self.told.clone();
        std::thread::spawn(move || {
            while let Some(r) = rx.blocking_recv() {
                told.lock().unwrap().push(format!("{r:?}"));
                if let Request::Card(c) = r {
                    panic!("nothing to ask here: {c:?}");
                }
            }
        });
        let live = Live::new(|| {});
        let spec = stream_spec(target, options, broker, (80, 24), live.clone());
        (Session::spawn_stream(spec, SIZE, |_| {}).unwrap(), live)
    }

    fn fails(&self, target: &Target, options: Options) -> (Why, String) {
        let (session, live) = self.open(target, options);
        wait_for("the end", || session.exit_reason().is_some());
        assert_eq!(live.state(), State::Ended);
        let reason = session.exit_reason().unwrap();
        assert!(
            text(&session).starts_with("Couldn't connect:"),
            "{}",
            text(&session)
        );
        (live.why().expect("a reason"), reason)
    }
}

trait ParsePorts {
    fn parse_ports(&self) -> myxterm_moshterm::UdpPorts;
}

impl ParsePorts for str {
    fn parse_ports(&self) -> myxterm_moshterm::UdpPorts {
        myxterm_moshterm::UdpPorts::parse(self).unwrap()
    }
}

fn text(s: &Session) -> String {
    let s = s.snapshot(&Palette::default());
    let lines: Vec<&str> = s.lines.iter().map(|l| l.text.trim_end()).collect();
    lines.join("\n")
}

/// Made for tests; no host has it.
const KEY: &str = "AAECAwQFBgcICQoLDA0ODw";

#[test]
fn starts_and_leaves_ssh() {
    let s = setup();
    let host = Host::start();
    let key = &host.key;
    let script = format!(
        "echo hello; echo; echo 'MOSH CONNECT {} {key}'; echo '[mosh-server detached, pid = 77]' >&2",
        host.port
    );
    let (session, live) = s.open(&s.target(), s.server(&script));
    let sized = || !host.server.lock().unwrap().typed.is_empty();
    wait_for("the first size", sized);
    host.output("over udp");
    wait_for("the screen", || text(&session).starts_with("over udp"));
    let server = live.server().unwrap();
    assert_eq!((server.address.port(), server.pid), (host.port, Some(77)));
    assert!(server.address.ip().is_loopback());
    session.write(&b"id\r"[..]);
    wait_for("the keys", || host.keys() == b"id\r");
    let told = s.told.lock().unwrap().join("\n");
    assert!(told.contains("Connected"), "{told}");
    assert!(!told.contains(key) && !format!("{:?}", live.state()).contains(key));
}

#[test]
fn says_why_it_did_not_start() {
    let s = setup();
    let t = s.target();
    let missing = Options {
        server: "mxmosh-is-not-here".into(),
        ..Options::default()
    };
    assert_eq!(s.fails(&t, missing).0, Why::NotInstalled);
    let bad = Options {
        server: "mosh'; reboot".into(),
        ..Options::default()
    };
    assert_eq!(s.fails(&t, bad).0, Why::BadProgram);
    let locale = "echo 'mosh-server needs a UTF-8 native locale to run.' >&2; exit 1";
    assert!(matches!(s.fails(&t, s.server(locale)).0, Why::NoUtf8(_)));
    let twice = format!("echo 'MOSH CONNECT 2000 {KEY}'; echo 'MOSH CONNECT 2001 {KEY}'");
    assert_eq!(s.fails(&t, s.server(&twice)).0, Why::Strange);
    let cut = format!("echo 'x MOSH CONNECT 2000 {KEY}'; echo no; exit 3");
    let (why, reason) = s.fails(&t, s.server(&cut));
    assert_eq!(why, Why::Failed("no".into()));
    assert!(!reason.contains(KEY), "{reason}");
}

/// Nothing is even signed in to: UDP can't go that way.
#[test]
fn no_jump_hosts() {
    let s = setup();
    let mut t = s.target();
    t.jumps.push(Hop::new("127.0.0.1", 1, "bob"));
    assert_eq!(s.fails(&t, Options::default()).0, Why::NotDirect);
    assert!(s.told.lock().unwrap().is_empty());
}

/// Against a real mosh-server: what vim, tmux, less, htop and a shell leave on our screen is what the server paints when it
/// starts from a blank one. CI runs it with and without loss, for 1.4.0 and 1.3.2.
///
/// `MYXTERM_MOSH_SERVER`: the program (default `mosh-server`). `MYXTERM_MOSH_ON`: what goes before a command that runs
/// where it is, like `docker exec NAME`.
#[test]
#[ignore = "needs mosh-server, vim, tmux, less and htop"]
fn a_real_server() {
    let s = setup();
    let options = Options {
        server: std::env::var("MYXTERM_MOSH_SERVER").unwrap_or("mosh-server".into()),
        ..Options::default()
    };
    let on = std::env::var("MYXTERM_MOSH_ON").unwrap_or_default();
    let signal = |name: &str, program: &str| {
        let command = format!("{on} pkill -{name} -x '{program}'");
        let done = std::process::Command::new("sh")
            .args(["-c", &command])
            .status();
        assert!(done.unwrap().success(), "{command}");
    };
    let (session, live) = s.open(&s.target(), options);
    let session = std::cell::RefCell::new(session);
    let shows = |what: &str| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !text(&session.borrow()).contains(what) {
            let state = (live.state(), live.why());
            assert!(
                std::time::Instant::now() < end && state.0 != State::Ended,
                "waiting for {what}, {state:?}:\n{}",
                text(&session.borrow())
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    // Keys are refused while the host is slow to confirm: a person would type them again.
    let say = |keys: &str, then: &str| {
        for _ in 0..10 {
            session.borrow().write(keys.as_bytes().to_vec());
            std::thread::sleep(std::time::Duration::from_millis(1_500));
            if live.take_dropped() == 0 {
                return shows(then);
            }
        }
        panic!("no key was taken: {:?}", live.state());
    };
    let picture = || {
        let s = session.borrow().snapshot(&Palette::default());
        (s.lines, s.cursor, s.app_cursor, s.bracketed_paste)
    };
    // Nothing new for a second and a half.
    let settled = || {
        let (mut last, mut same) = (picture(), 0);
        while same < 15 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            let now = picture();
            same = if now == last { same + 1 } else { 0 };
            last = now;
        }
        last
    };
    // A size starts the server from a blank screen. The program is stopped meanwhile, so its picture stays. It runs below a
    // second shell (`alone`): the interactive one would see its job stop, take the terminal back, say so and draw its
    // prompt anew at each change of size.
    let alone = |command: &str| format!("sh -c '{command}; :'\r");
    let same_as_repainted = |program: &str| {
        signal("STOP", program);
        let before = settled();
        let size = |cols, rows| session.borrow_mut().resize(Size { cols, rows, ..SIZE });
        let wide = || session.borrow().snapshot(&Palette::default()).cols;
        size(90, 30);
        wait_for("the larger size", || wide() == 90);
        settled();
        size(80, 24);
        wait_for("the first size again", || wide() == 80);
        let after = settled();
        signal("CONT", program);
        assert_eq!(before, after, "{program}: the picture isn't the server's");
        println!("{program}: same picture");
    };
    say("PS1='ready> '; clear; echo st''art\r", "start");
    let colours = "for i in 1 2 3 4 5 6 7; do printf \"\\033[3${i}m\\u6f22\\u5b57 e\\u0301 $i\\033[0m \"; done; echo en''d\r";
    say(colours, "end");
    say(
        "seq 1 5000 | sed 's/^/n /' > /tmp/mx.txt; cat /tmp/mx.txt; echo al''l\r",
        "all",
    );
    say(
        &alone("vim -u NONE -c \"set nu nocp\" /tmp/mx.txt"),
        "5 n 5",
    );
    say("\x06\x06\x06", "70 n 70");
    say("yyppO\u{6f22}\u{5b57} new line\x1b", "new line");
    same_as_repainted("vim");
    say(":q!\r", "ready>");
    say(&alone("less /tmp/mx.txt"), "n 20");
    say("/n 4321\r", "n 4330");
    same_as_repainted("less");
    say("q", "ready>");
    say(
        &alone(
            "tmux -f /dev/null new -s mx \\; set status-interval 0 \\; split-window -h \\; split-window",
        ),
        "[mx]",
    );
    say("clear; seq 100 130; echo do''ne\r", "done");
    same_as_repainted("tmux: client");
    say("\x02&", "kill-window");
    say("y", "ready>");
    say(&alone("htop -d 100"), "Load average");
    same_as_repainted("htop");
    say("q", "ready>");
    session.borrow().write(&b"exit\r"[..]);
    wait_for("the end", || session.borrow().exit_reason().is_some());
    assert_eq!(
        session.borrow().exit_reason().unwrap(),
        "the remote shell ended"
    );
}

/// A paste of 30 KB into a real mosh-server arrives whole, nine times. CI runs it with 10 % loss each way too, next to the
/// original client (`original_paste.py`). For the variables see [`a_real_server`].
#[test]
#[ignore = "needs mosh-server"]
fn a_real_paste() {
    let s = setup();
    let options = Options {
        server: std::env::var("MYXTERM_MOSH_SERVER").unwrap_or("mosh-server".into()),
        ..Options::default()
    };
    let on = std::env::var("MYXTERM_MOSH_ON").unwrap_or_default();
    let sh = |command: String| {
        let done = std::process::Command::new("sh")
            .args(["-c", &format!("{on} {command}")])
            .output();
        done.unwrap().stdout
    };
    let (session, live) = s.open(&s.target(), options);
    let long = |what: &str, f: &mut dyn FnMut() -> bool| {
        let began = std::time::Instant::now();
        while !f() {
            assert!(
                began.elapsed().as_secs() < 120,
                "waiting for {what}: {:?}\n{}",
                live.state(),
                text(&session)
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        began.elapsed()
    };
    let is_live = || matches!(live.state(), State::Live { .. });
    // Refused keys are typed again, as a person would.
    let say = |keys: &str| {
        long("keys that are taken", &mut || {
            live.take_dropped();
            is_live() && {
                session.write(keys.as_bytes().to_vec());
                std::thread::sleep(std::time::Duration::from_millis(1_500));
                live.take_dropped() == 0
            }
        });
    };
    let paste: String = (1..=1200)
        .map(|i| format!("{i} a line of the paste\r"))
        .collect();
    let want = paste.replace('\r', "\n").into_bytes();
    let id = std::process::id();
    let mut whole = 0;
    for n in 1..=9 {
        let file = format!("/tmp/mx-paste-{id}-{n}");
        say(&format!(
            "stty -echo; echo rea''dy{n}; cat > {file}; stty echo; echo sav''ed{n}\r"
        ));
        long("cat", &mut || text(&session).contains(&format!("ready{n}")));
        long("a confirmed link", &mut || is_live());
        session.write(paste.clone().into_bytes());
        // The writer has it in its hands.
        std::thread::sleep(std::time::Duration::from_millis(200));
        let took = long("the paste", &mut || live.sending().is_none());
        let cut = live.take_cut();
        say("\x04");
        if cut.is_some() {
            // The first one only ends the line it stopped in.
            say("\x04");
        }
        long("its end", &mut || {
            text(&session).contains(&format!("saved{n}"))
        });
        let kept = sh(format!("cat {file}"));
        sh(format!("rm -f {file}"));
        println!(
            "ours: {} of {} bytes, {took:?}, {cut:?}",
            kept.len(),
            want.len()
        );
        assert!(want.starts_with(&kept), "the paste is in order");
        whole += usize::from(kept == want && cut.is_none());
    }
    assert_eq!(whole, 9);
}
