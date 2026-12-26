//! The real OpenSSH client against a closed loopback port: proves ssh accepts every option we generate
//! (a typo would be "Bad configuration option", a permanent failure) and that a refused connection is retried.
//! No network: nothing listens on the port. Skipped when the system has no ssh client.
#![cfg(unix)]

use myxterm_tunnels::{Event, Kind, Reconnect, RunOptions, SshVia, State, Tunnel, Tunnels, Via};
use std::sync::Mutex;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

#[test]
fn real_ssh_accepts_our_arguments_and_a_refused_connection_is_transient() {
    let opts = RunOptions::default();
    if !opts.ssh_program.is_file() {
        eprintln!("skipped: no {}", opts.ssh_program.display());
        return;
    }
    // A port nobody listens on (bound and released).
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port();
    let local = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port();
    let mut t = Tunnel::new(
        "loopback",
        Kind::Local,
        local,
        Via::Session("unused".into()),
    );
    t.id = format!("t-loopback-{}", std::process::id());
    t.target_host = Some("127.0.0.1".into());
    t.target_port = Some(22);
    let via = SshVia {
        destination: format!("myxterm-test@127.0.0.1:{closed}"),
        jump: None,
        identity_file: None,
        certificate_file: None,
        team: false,
    };
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let mut m = Tunnels::new(
        RunOptions {
            reconnect: Reconnect {
                max_attempts: 1,
                ..Reconnect::default()
            },
            ..opts
        },
        move |e| {
            let _ = tx.lock().expect("tx").send(e);
        },
    );
    m.start(&t, &via).expect("start");
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut log = Vec::new();
    let reason = loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Event::State {
                state: State::Failed { reason, .. },
                ..
            }) => break reason,
            Ok(Event::Log { line, .. }) => log.push(line),
            Ok(_) => {}
            Err(e) => panic!("no failure reported: {e}; log: {log:?}"),
        }
    };
    assert_eq!(reason, "the server refused the connection", "log: {log:?}");
    assert!(
        log[0].starts_with("ssh -N -o ExitOnForwardFailure=yes"),
        "{log:?}"
    );
    m.stop(&t.id);
    drop(m);
}
