//! A stream through an SSH server made by the built-in engine instead of `ssh -W`, against the in-process
//! russh server of crates/ssh: the key list the SSH tabs write is the one that counts, keys only, bytes both ways, both
//! ends' ends, a refused target, a lost connection and an awaited stop. Started by a person, its cards are asked and waited
//! for, and nothing is sent before they are answered.

#[path = "../../ssh/tests/support/mod.rs"]
mod support;

use myxterm_ssh::AgentSource;
use myxterm_ssh::{Answer, Secret};
use myxterm_sshterm::inside::{ByHand, NotOpened, open_by_hand};
use myxterm_sshterm::tunnel::{Attempt, MakeAttempt};
use myxterm_sshterm::{Card, Hop, Reply, Request, SignIn, Target, UiBroker, inside};
use myxterm_tunnels::stdio::{SshFailure, StdioChild, ssh_failure};
use russh::MethodKind;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::{ServerOpts, TestServer, ed25519, write_key};

const LONG: Duration = Duration::from_secs(20);

/// Sends every byte back and says goodbye after the client's end.
fn echo() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut s) = c else { break };
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = s.read(&mut buf) {
                    if n == 0 {
                        let _ = s.write_all(b"bye");
                        break;
                    }
                    if s.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

fn server() -> (TestServer, Target, tempfile::TempDir) {
    let key = ed25519(31);
    let server = TestServer::start(
        7,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(key.public_key().clone()),
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let mut t = Target::new(
        Hop::new("127.0.0.1", server.port(), "alice"),
        vec![dir.path().join("known_hosts")],
    );
    t.agent = AgentSource::Disabled;
    t.timeout = Some(Duration::from_secs(10));
    t.hop.identity_files = vec![write_key(dir.path(), "id", &key)];
    (server, t, dir)
}

fn save_key(dir: &Path, port: u16, line: &str) -> PathBuf {
    let p = dir.join("known_hosts");
    std::fs::write(&p, format!("[127.0.0.1]:{port} {line}\n")).unwrap();
    p
}

/// Unattended, as the app makes it.
fn make(t: &Target) -> MakeAttempt {
    let t = t.clone();
    Arc::new(move || {
        let (broker, requests) = UiBroker::unattended(&t, SignIn::default(), None);
        Ok(Attempt {
            target: t.clone(),
            broker,
            requests: Some(requests),
        })
    })
}

/// What went wrong before a byte came.
fn failure(mut child: StdioChild) -> SshFailure {
    let mut none = Vec::new();
    child.stdout.read_to_end(&mut none).unwrap();
    assert!(none.is_empty(), "{none:?}");
    let mut said = String::new();
    child.stderr.read_to_string(&mut said).unwrap();
    let status = child.guard.wait_exit(LONG).expect("ended").code();
    assert_eq!(status, Some(255), "{said}");
    let lines: Vec<String> = said.lines().map(str::to_string).collect();
    ssh_failure(&lines, status)
}

#[test]
fn a_server_counts_once_its_key_is_in_the_apps_own_list() {
    let (server, t, dir) = server();
    let to = echo();
    let open = |t: &Target| inside::open(make(t), "127.0.0.1", to).unwrap();
    assert_eq!(failure(open(&t)), SshFailure::HostKeyUnknown);
    assert_eq!(server.count("auth:publickey"), 0, "nothing was sent");

    // "Trust and save" in an SSH tab writes this line into the same file.
    save_key(dir.path(), server.port(), &server.host_key.to_openssh());
    let mut c = open(&t);
    let sent: Vec<u8> = (0..300_000u32).map(|i| i as u8).collect();
    let mut stdin = c.stdin;
    let out = sent.clone();
    let writer = std::thread::spawn(move || stdin.write_all(&out).unwrap());
    let mut got = vec![0; sent.len()];
    c.stdout.read_exact(&mut got).unwrap();
    assert!(got == sent, "the bytes came back changed");
    // Our end is passed on; the server's last words still come, then its end is ours.
    writer.join().unwrap();
    let mut rest = String::new();
    c.stdout.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "bye");
    let end = c.guard.wait_exit(LONG).expect("ended");
    assert_eq!(end.code(), Some(0));

    // Another key than the saved one: never connected to.
    let other = support::host_key_of(&ed25519(98)).to_openssh();
    save_key(dir.path(), server.port(), &other);
    assert_eq!(failure(open(&t)), SshFailure::HostKeyChanged);
}

#[test]
fn it_signs_in_with_keys_only_and_says_when_the_target_is_out_of_reach() {
    let (server, mut t, dir) = server();
    save_key(dir.path(), server.port(), &server.host_key.to_openssh());
    let shut = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let c = inside::open(make(&t), "127.0.0.1", shut).unwrap();
    assert_eq!(failure(c), SshFailure::ForwardClosed);
    t.hop.identity_files = vec![write_key(dir.path(), "other", &ed25519(32))];
    let c = inside::open(make(&t), "127.0.0.1", echo()).unwrap();
    assert_eq!(failure(c), SshFailure::AuthFailed);
}

#[test]
fn stopping_it_ends_the_connection() {
    let (server, t, dir) = server();
    save_key(dir.path(), server.port(), &server.host_key.to_openssh());
    let mut c = inside::open(make(&t), "127.0.0.1", echo()).unwrap();
    c.stdin.write_all(b"x").unwrap();
    c.stdout.read_exact(&mut [0; 1]).unwrap();
    assert!(c.guard.wait_exit(Duration::from_millis(50)).is_none());
    let begun = Instant::now();
    c.guard.terminate(LONG);
    assert!(begun.elapsed() < Duration::from_secs(10));
    assert!(c.guard.wait_exit(Duration::ZERO).is_some());
    let mut rest = Vec::new();
    c.stdout.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty());
}

/// A person at the pane: `answer` is asked for each card.
fn by_hand(t: &Target, to: u16, answer: impl Fn(&Card) -> Reply + Send + 'static) -> ByHand {
    let (broker, mut requests) = UiBroker::with_sign_in(t, SignIn::default(), None);
    std::thread::spawn(move || {
        while let Some(r) = requests.blocking_recv() {
            if let Request::Card(c) = r {
                let reply = answer(&c);
                c.answer(reply);
            }
        }
    });
    let attempt = Attempt {
        target: t.clone(),
        broker,
        requests: None,
    };
    open_by_hand(attempt, "127.0.0.1", to).unwrap()
}

fn password_server() -> (TestServer, Target, tempfile::TempDir) {
    let server = TestServer::start(
        9,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("open sesame".into()),
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let mut t = Target::new(
        Hop::new("127.0.0.1", server.port(), "alice"),
        vec![dir.path().join("known_hosts")],
    );
    t.agent = AgentSource::Disabled;
    t.timeout = Some(Duration::from_secs(10));
    save_key(dir.path(), server.port(), &server.host_key.to_openssh());
    (server, t, dir)
}

#[test]
fn a_person_signs_in_with_a_password_and_only_then_is_it_open() {
    let (_server, t, _dir) = password_server();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let wait = std::sync::Mutex::new(wait);
    let mut h = by_hand(&t, echo(), move |_| {
        wait.lock().unwrap().recv().unwrap();
        Reply::Answer(Answer::Secret(Secret::new("open sesame")))
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(h.opened.try_recv().is_err(), "it waits for the answer");
    assert!(h.child.guard.wait_exit(Duration::ZERO).is_none());
    go.send(()).unwrap();
    assert_eq!(h.opened.blocking_recv(), Ok(Ok(())));
    h.child.stdin.write_all(b"hello").unwrap();
    let mut got = [0; 5];
    h.child.stdout.read_exact(&mut got).unwrap();
    assert_eq!(&got, b"hello");
    h.child.guard.terminate(LONG);
}

#[test]
fn cancel_and_a_closed_port_behind_the_server_say_so() {
    let (server, t, _dir) = password_server();
    let h = by_hand(&t, echo(), |_| Reply::Answer(Answer::Cancel));
    assert_eq!(h.opened.blocking_recv(), Ok(Err(NotOpened::Cancelled)));
    assert_eq!(server.count("auth:password"), 0, "nothing was sent");
    assert!(h.child.guard.wait_exit(LONG).is_some());

    let shut = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let h = by_hand(&t, shut, |_| {
        Reply::Answer(Answer::Secret(Secret::new("open sesame")))
    });
    let Ok(Err(NotOpened::Failed { why, .. })) = h.opened.blocking_recv() else {
        panic!("it can't be open");
    };
    assert_eq!(why, SshFailure::ForwardClosed);

    // The owner goes while a card waits: the attempt ends with it.
    let (_go, wait) = std::sync::mpsc::channel::<()>();
    let wait = std::sync::Mutex::new(wait);
    let h = by_hand(&t, echo(), move |_| {
        let _ = wait.lock().unwrap().recv_timeout(LONG);
        Reply::Answer(Answer::Cancel)
    });
    let begun = Instant::now();
    h.child.guard.terminate(LONG);
    assert!(begun.elapsed() < Duration::from_secs(10));
    assert_eq!(h.opened.blocking_recv(), Ok(Err(NotOpened::Cancelled)));
}
