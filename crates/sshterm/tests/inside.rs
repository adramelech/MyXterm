//! REG-306 (MAS-001): a stream through an SSH server made by the built-in engine instead of `ssh -W`, against the in-process
//! russh server of crates/ssh: the key list the SSH tabs write is the one that counts, keys only, bytes both ways, both
//! ends' ends, a refused target, a lost connection and an awaited stop.
#![cfg(unix)]

#[path = "../../ssh/tests/support/mod.rs"]
mod support;

use myxterm_ssh::AgentSource;
use myxterm_sshterm::tunnel::{Attempt, MakeAttempt};
use myxterm_sshterm::{Hop, SignIn, Target, UiBroker, inside};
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
