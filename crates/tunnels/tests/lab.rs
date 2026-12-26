//! Opt-in lab test against a real SSH server: `MYXTERM_LAB_SSH=user@host[:port] cargo nextest run -p myxterm-tunnels
//! --test lab`. Key or agent authentication must work non-interactively and the host key must already be known.
//! Never commit a host: the destination comes only from the environment.
//!
//! Starts a local forward through the host to its own sshd (127.0.0.1:22 as seen from the host), reads the SSH
//! banner through the local port, stops the tunnel and checks the port is closed and no ssh process remains.

use myxterm_tunnels::{Event, Kind, RunOptions, SshVia, State, Tunnel, Tunnels, Via};
use std::io::Read;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

fn wait_for(rx: &Receiver<Event>, want: &State, secs: u64) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut log = Vec::new();
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Event::State { state, .. }) if &state == want => return,
            Ok(Event::State {
                state: State::Failed { reason, .. },
                ..
            }) => panic!("tunnel failed: {reason}; ssh said: {log:?}"),
            Ok(Event::Log { line, .. }) => log.push(line),
            Ok(_) => {}
            Err(e) => panic!("no {want:?}: {e}; ssh said: {log:?}"),
        }
    }
}

#[test]
fn local_forward_through_lab_host_reads_its_ssh_banner_and_cleans_up() {
    let Ok(dest) = std::env::var("MYXTERM_LAB_SSH") else {
        eprintln!("skipped: set MYXTERM_LAB_SSH=user@host to run");
        return;
    };
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port();
    let mut t = Tunnel::new("lab", Kind::Local, port, Via::Session("unused".into()));
    t.id = format!("t-lab-{}", std::process::id());
    t.target_host = Some("127.0.0.1".into());
    t.target_port = Some(22);
    let via = SshVia {
        destination: dest,
        jump: std::env::var("MYXTERM_LAB_JUMP").ok(),
        identity_file: None,
        certificate_file: None,
        team: false,
    };
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let mut m = Tunnels::new(RunOptions::default(), move |e| {
        let _ = tx.lock().expect("tx").send(e);
    });
    m.start(&t, &via).expect("start");
    wait_for(&rx, &State::Up, 45);
    let pid = m.pid(&t.id).expect("ssh pid");

    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect to the forward");
    s.set_read_timeout(Some(Duration::from_secs(15)))
        .expect("timeout");
    let mut banner = [0u8; 8];
    s.read_exact(&mut banner).expect("banner");
    assert_eq!(&banner, b"SSH-2.0-");
    drop(s);

    assert!(m.stop(&t.id));
    wait_for(&rx, &State::Stopped, 10);
    assert!(
        std::net::TcpStream::connect_timeout(
            &([127, 0, 0, 1], port).into(),
            Duration::from_secs(1)
        )
        .is_err(),
        "port {port} still open after stop"
    );
    #[cfg(unix)]
    {
        let alive = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None).is_ok();
        assert!(!alive, "ssh {pid} still running after stop");
    }
    #[cfg(not(unix))]
    let _ = pid;
    drop(m);
}
