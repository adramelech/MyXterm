//! Runner logic against a fake `ssh` (a small /bin/sh script): no network, no real OpenSSH. Covers argv
//! passing without a shell, readiness, process-group cleanup on stop and on drop, retry/backoff and give-up.
#![cfg(unix)]

use myxterm_tunnels::{
    Event, Kind, Reconnect, RunOptions, SshVia, StartError, State, Tunnel, Tunnels, Via,
};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

struct Fake {
    dir: PathBuf,
}

impl Fake {
    /// A fake ssh that records its argv (one per line) and runs `body`; `@D@` in `body` is its directory.
    fn new(name: &str, body: &str) -> Fake {
        let dir =
            std::env::temp_dir().join(format!("myxterm-fake-ssh-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let d = dir.display().to_string();
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{d}/args'\n{}\n",
            body.replace("@D@", &d)
        );
        let path = dir.join("ssh");
        std::fs::write(&path, script).expect("write");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        Fake { dir }
    }

    /// Holds like a connected `ssh -N`, with a ProxyJump-like child in the same process group.
    fn holding(name: &str) -> Fake {
        Fake::new(
            name,
            "sleep 300 &\necho $! > '@D@/child'\necho $$ > '@D@/pid.tmp'\nmv '@D@/pid.tmp' '@D@/pid'\necho 'debug: fake ssh up' >&2\nexec sleep 300",
        )
    }

    fn opts(&self) -> RunOptions {
        RunOptions {
            ssh_program: self.dir.join("ssh"),
            control_dir: None,
            start_timeout: Duration::from_secs(10),
            remote_ready_without_socket: Duration::from_millis(300),
            reconnect: Reconnect {
                initial_delay: Duration::from_millis(30),
                max_attempts: 3,
                ..Reconnect::default()
            },
            ..RunOptions::default()
        }
    }

    fn read_pid(&self, file: &str) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(s) = std::fs::read_to_string(self.dir.join(file))
                && let Ok(p) = s.trim().parse()
            {
                return p;
            }
            assert!(Instant::now() < deadline, "fake ssh never wrote {file}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn args(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("args"))
            .expect("args")
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn alive(pid: i32) -> bool {
    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None).is_ok()
}

fn assert_gone(pid: i32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(pid) {
        assert!(
            Instant::now() < deadline,
            "process {pid} is still running (orphan)"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port()
}

fn tunnel(id: &str, kind: Kind, port: u16) -> Tunnel {
    let mut t = Tunnel::new(id, kind, port, Via::Session("unused".into()));
    t.id = id.into();
    if kind != Kind::Dynamic {
        t.target_host = Some("127.0.0.1".into());
        t.target_port = Some(22);
    }
    t
}

fn via() -> SshVia {
    SshVia {
        destination: "tester@lab.invalid:2222".into(),
        jump: None,
        identity_file: Some("/tmp/key with space".into()),
        certificate_file: None,
        team: false,
    }
}

fn manager(opts: RunOptions) -> (Tunnels, Receiver<Event>) {
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let m = Tunnels::new(opts, move |e| {
        let _ = tx.lock().expect("tx").send(e);
    });
    (m, rx)
}

/// Next state event matching `pred`, failing after 10 s.
fn wait_state(rx: &Receiver<Event>, pred: impl Fn(&State) -> bool) -> State {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(Event::State { state, .. }) if pred(&state) => return state,
            Ok(_) => {}
            Err(e) => panic!("no matching state: {e}"),
        }
    }
}

#[test]
fn argv_reaches_ssh_unsplit_with_double_dash_before_the_destination() {
    let fake = Fake::holding("argv");
    let (mut m, _rx) = manager(fake.opts());
    m.start(&tunnel("argv", Kind::Local, free_port()), &via())
        .expect("start");
    fake.read_pid("pid");
    let args = fake.args();
    let n = args.len();
    assert_eq!(&args[n - 2..], ["--", "tester@lab.invalid"]);
    assert!(
        args.windows(2).any(|w| w == ["-i", "/tmp/key with space"]),
        "{args:?}"
    );
    assert!(args.windows(2).any(|w| w == ["-p", "2222"]));
    assert!(args.contains(&"BatchMode=yes".to_string()));
    m.stop("argv");
}

#[test]
fn stop_kills_ssh_and_its_process_group() {
    let fake = Fake::holding("stop");
    let (mut m, rx) = manager(fake.opts());
    m.start(&tunnel("stop", Kind::Local, free_port()), &via())
        .expect("start");
    let (pid, child) = (fake.read_pid("pid"), fake.read_pid("child"));
    assert!(alive(pid) && alive(child));
    assert_eq!(m.pid("stop").map(|p| p as i32), Some(pid));
    assert!(m.stop("stop"));
    wait_state(&rx, |s| *s == State::Stopped);
    assert_gone(pid);
    assert_gone(child);
    assert_eq!(m.state("stop"), State::Stopped);
}

#[test]
fn dropping_the_manager_leaves_no_orphan() {
    let fake = Fake::holding("drop");
    let (mut m, _rx) = manager(fake.opts());
    m.start(&tunnel("drop", Kind::Dynamic, free_port()), &via())
        .expect("start");
    let (pid, child) = (fake.read_pid("pid"), fake.read_pid("child"));
    drop(m);
    // Drop waits for the supervisor, so ssh is already reaped; the group's other member gets SIGTERM.
    assert!(!alive(pid), "ssh survived drop");
    assert_gone(child);
}

#[test]
fn local_tunnel_is_up_once_its_port_accepts_connections() {
    let fake = Fake::holding("ready");
    let port = free_port();
    let (mut m, rx) = manager(fake.opts());
    m.start(&tunnel("ready", Kind::Local, port), &via())
        .expect("start");
    assert!(matches!(m.state("ready"), State::Starting { .. }));
    fake.read_pid("pid");
    // Stand in for ssh binding the forwarded port.
    let _listener = std::net::TcpListener::bind(("127.0.0.1", port)).expect("bind");
    wait_state(&rx, |s| *s == State::Up);
    assert_eq!(m.state("ready"), State::Up);
    assert!(matches!(
        m.start(&tunnel("ready", Kind::Local, port), &via()),
        Err(StartError::AlreadyRunning)
    ));
    m.stop("ready");
    wait_state(&rx, |s| *s == State::Stopped);
}

#[test]
fn remote_tunnel_without_a_control_socket_is_up_after_the_grace_period() {
    let fake = Fake::holding("remote");
    let (mut m, rx) = manager(fake.opts());
    m.start(&tunnel("remote", Kind::Remote, 9000), &via())
        .expect("start");
    wait_state(&rx, |s| *s == State::Up);
    m.stop("remote");
    wait_state(&rx, |s| *s == State::Stopped);
}

#[test]
fn busy_local_port_fails_fast_without_spawning_ssh() {
    let fake = Fake::holding("busy");
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = l.local_addr().expect("addr").port();
    let (mut m, _rx) = manager(fake.opts());
    let e = m
        .start(&tunnel("busy", Kind::Local, port), &via())
        .expect_err("busy");
    assert_eq!(
        e.to_string(),
        format!("port {port} on 127.0.0.1 is already in use")
    );
    assert!(!m.is_running("busy"));
    assert!(!fake.dir.join("args").exists(), "ssh must not run");
}

#[test]
fn network_failures_retry_with_backoff_then_give_up() {
    let fake = Fake::new(
        "retry",
        "echo 'ssh: connect to host lab.invalid port 2222: Connection refused' >&2\nexit 255",
    );
    let (mut m, rx) = manager(fake.opts());
    m.start(&tunnel("retry", Kind::Local, free_port()), &via())
        .expect("start");
    let mut seen = Vec::new();
    loop {
        let s = wait_state(&rx, |_| true);
        let done = matches!(s, State::Failed { retry_in: None, .. });
        seen.push(s);
        if done {
            break;
        }
    }
    let failed: Vec<(u32, Option<Duration>)> = seen
        .iter()
        .filter_map(|s| match s {
            State::Failed {
                attempt, retry_in, ..
            } => Some((*attempt, *retry_in)),
            _ => None,
        })
        .collect();
    assert_eq!(
        failed,
        [
            (1, Some(Duration::from_millis(30))),
            (2, Some(Duration::from_millis(60))),
            (3, None)
        ]
    );
    assert!(seen.contains(&State::Starting { attempt: 3 }));
    let State::Failed { reason, .. } = seen.last().expect("last") else {
        unreachable!()
    };
    assert_eq!(reason, "the server refused the connection");
    // Gave up: stays failed (not active) until stopped or retried.
    assert!(!m.state("retry").is_active());
    assert!(m.is_running("retry"));
    m.retry_now("retry");
    wait_state(&rx, |s| *s == State::Starting { attempt: 1 });
    m.stop("retry");
    wait_state(&rx, |s| *s == State::Stopped);
}

#[test]
fn authentication_failure_is_not_retried() {
    let fake = Fake::new(
        "auth",
        "echo 'tester@lab.invalid: Permission denied (publickey).' >&2\nexit 255",
    );
    let (mut m, rx) = manager(fake.opts());
    m.start(&tunnel("auth", Kind::Dynamic, free_port()), &via())
        .expect("start");
    let s = wait_state(&rx, |s| matches!(s, State::Failed { .. }));
    let State::Failed {
        reason, retry_in, ..
    } = s
    else {
        unreachable!()
    };
    assert_eq!(retry_in, None);
    assert!(reason.contains("key or agent"), "{reason}");
    // A failed tunnel can be started again (fresh supervisor).
    m.start(&tunnel("auth", Kind::Dynamic, free_port()), &via())
        .expect("restart");
    m.stop("auth");
}

#[test]
fn a_start_that_never_becomes_ready_times_out_and_cleans_up() {
    let fake = Fake::holding("timeout");
    let mut opts = fake.opts();
    // Long enough for a freshly written script to start under parallel test load (macOS scans new executables).
    opts.start_timeout = Duration::from_secs(3);
    opts.reconnect.max_attempts = 1;
    let (mut m, rx) = manager(opts);
    m.start(&tunnel("timeout", Kind::Local, free_port()), &via())
        .expect("start");
    let (pid, child) = (fake.read_pid("pid"), fake.read_pid("child"));
    let s = wait_state(&rx, |s| matches!(s, State::Failed { .. }));
    assert!(
        matches!(&s, State::Failed { reason, retry_in: None, .. } if reason.starts_with("no connection within")),
        "{s:?}"
    );
    assert_gone(pid);
    assert_gone(child);
    m.stop("timeout");
}

#[test]
fn missing_ssh_program_is_a_clear_permanent_failure() {
    let mut opts = Fake::holding("missing").opts();
    opts.ssh_program = Path::new("/nonexistent/ssh").to_path_buf();
    let (mut m, rx) = manager(opts);
    m.start(&tunnel("missing", Kind::Local, free_port()), &via())
        .expect("start");
    let s = wait_state(&rx, |s| matches!(s, State::Failed { .. }));
    assert!(
        matches!(&s, State::Failed { reason, retry_in: None, .. } if reason.starts_with("can't run /nonexistent/ssh")),
        "{s:?}"
    );
}

/// A fake ssh that says `config` to `-G`, repeats the tunnel's own forward to `-F none -G`, and holds otherwise.
fn answering(name: &str, config: &str) -> (Fake, u16) {
    let port = free_port();
    let fake = Fake::new(
        name,
        "case \"$1 $2 $3\" in\n\"-G -F none\") cat '@D@/own'; exit 0;;\n\"-G \"*) cat '@D@/config'; exit 0;;\nesac\n\
         echo $$ > '@D@/pid.tmp'\nmv '@D@/pid.tmp' '@D@/pid'\nexec sleep 300",
    );
    let own = format!("dynamicforward [127.0.0.1]:{port}\n");
    std::fs::write(fake.dir.join("own"), &own).expect("own");
    std::fs::write(fake.dir.join("config"), format!("{own}{config}")).expect("config");
    (fake, port)
}

/// REG-296, review R2 N1: a tunnel through a team's session stops when the person's ssh config would reach the team's
/// host with more than the tunnel; the same config through a session of their own is their business.
#[test]
fn a_teams_carrier_is_refused_with_what_the_config_adds() {
    let team = SshVia {
        team: true,
        ..via()
    };
    let (fake, port) = answering("team-adds", "remoteforward 2222 [localhost]:22\n");
    let (mut m, rx) = manager(fake.opts());
    m.start(&tunnel("team-adds", Kind::Dynamic, port), &team)
        .expect("start");
    let s = wait_state(&rx, |s| matches!(s, State::Failed { .. }));
    let State::Failed {
        reason, retry_in, ..
    } = s
    else {
        unreachable!()
    };
    assert_eq!(retry_in, None, "nothing tries again by itself");
    assert!(
        reason.contains("RemoteForward 2222 [localhost]:22") && reason.contains("built-in engine"),
        "{reason}"
    );
    assert!(!fake.dir.join("pid").exists(), "ssh never connected");
    m.stop("team-adds");

    let (fake, port) = answering("own-adds", "remoteforward 2222 [localhost]:22\n");
    let (mut m, _rx) = manager(fake.opts());
    m.start(&tunnel("own-adds", Kind::Dynamic, port), &via())
        .expect("start");
    fake.read_pid("pid");
    m.stop("own-adds");

    let (fake, port) = answering("team-clean", "forwardagent no\ntunnel false\n");
    let (mut m, _rx) = manager(fake.opts());
    m.start(&tunnel("team-clean", Kind::Dynamic, port), &team)
        .expect("start");
    fake.read_pid("pid");
    m.stop("team-clean");
}

/// An ssh that can't be asked: a carrier always has a forward of its own, so nobody knows what comes along.
#[test]
fn a_teams_carrier_is_refused_when_ssh_does_not_say() {
    let fake = Fake::new(
        "team-mute",
        "case \"$1\" in -G) exit 1;; esac\necho $$ > '@D@/pid'\nexec sleep 300",
    );
    let (mut m, rx) = manager(fake.opts());
    let team = SshVia {
        team: true,
        ..via()
    };
    m.start(&tunnel("team-mute", Kind::Local, free_port()), &team)
        .expect("start");
    let s = wait_state(&rx, |s| matches!(s, State::Failed { .. }));
    assert!(
        matches!(&s, State::Failed { reason, retry_in: None, .. } if reason.contains("didn't say")),
        "{s:?}"
    );
    assert!(!fake.dir.join("pid").exists());
}

#[test]
fn stale_control_sockets_are_reaped() {
    let dir = std::env::temp_dir().join(format!("myxterm-tun-reap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let sock = myxterm_tunnels::control_path(&dir, "t-stale");
    drop(std::os::unix::net::UnixListener::bind(&sock).expect("bind"));
    std::fs::write(dir.join("notes.txt"), "not a socket").expect("write");
    assert!(sock.exists());
    let opts = RunOptions {
        control_dir: Some(dir.clone()),
        ..RunOptions::default()
    };
    assert_eq!(myxterm_tunnels::reap_orphans(&opts), 1);
    assert!(!sock.exists());
    assert!(dir.join("notes.txt").exists(), "other files are left alone");
    let _ = std::fs::remove_dir_all(&dir);
}
