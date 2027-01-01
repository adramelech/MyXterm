//! SSH-018 end to end with real components: the built-in engine against a real OpenSSH sshd (X11Forwarding yes,
//! xauth on the server) and a real Xvfb with access control, both set up by `scripts/ci/x11-e2e-setup.sh`.
//!
//! Opt-in: ignored by default and skipped unless `MYXTERM_X11_E2E=1` (CI sets it, together with
//! `MYXTERM_X11_E2E_PORT`, `_USER`, `_KEY`, `DISPLAY` and `XAUTHORITY`). Run:
//! `cargo nextest run -p myxterm-ssh --run-ignored only -E 'test(/x11_e2e/)'`.
#![cfg(unix)]

mod support;

use myxterm_ssh::x11::detect::{self, X11Status};
use myxterm_ssh::x11::{Os, XDisplay};
use myxterm_ssh::{
    AgentSource, AuthMethods, ChannelEvent, ConnectConfig, Connection, HopConfig, Pty, Shell,
    X11Forwarding, X11Mode, X11Outcome, connect,
};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("{k} must be set for the X11 end-to-end test"))
}

fn enabled() -> bool {
    if std::env::var("MYXTERM_X11_E2E").as_deref() == Ok("1") {
        return true;
    }
    eprintln!("SKIP: set MYXTERM_X11_E2E=1 with the fixture from scripts/ci/x11-e2e-setup.sh");
    false
}

/// What the remote X client printed: `R=<XTEST lines>/<screen size>/<DISPLAY host>`.
fn result_line(out: &str) -> Option<(u32, String, String)> {
    out.split("R=").skip(1).find_map(|rest| {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return None; // the echoed command line (`R=$(…`)
        }
        let rest = &rest[digits.len()..];
        let mut parts = rest.strip_prefix('/')?.splitn(2, '/');
        let dims = parts.next()?.to_string();
        let host: String = parts
            .next()?
            .chars()
            .take_while(|c| !c.is_whitespace())
            .collect();
        Some((digits.parse().ok()?, dims, host))
    })
}

/// The remote X client: counts XTEST in the extension list it can see, reads the screen size, and names its DISPLAY.
/// Untrusted clients don't see XTEST (the SECURITY extension hides it); the 1234x567 screen is the runner's Xvfb.
const REMOTE: &str = "echo \"R=$(xdpyinfo -queryExtensions 2>/dev/null | grep -c XTEST)/$(xdpyinfo 2>/dev/null | awk '/dimensions/{print $2}')/${DISPLAY%%:*}\"; exit\n";

/// Signed in to the fixture's sshd.
async fn connection() -> Connection {
    let dir = tempfile::tempdir().unwrap();
    let port: u16 = env("MYXTERM_X11_E2E_PORT").parse().unwrap();
    let mut hop = HopConfig::new("127.0.0.1", port, env("MYXTERM_X11_E2E_USER"))
        .with_identity_file(env("MYXTERM_X11_E2E_KEY"));
    hop.methods = AuthMethods {
        agent: false,
        key_files: true,
        password: false,
        keyboard_interactive: false,
    };
    let mut c = ConnectConfig::new(hop, vec![dir.path().join("known_hosts")]);
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(15);
    connect(c, ScriptBroker::new(vec![accept_host()]))
        .await
        .expect("connect to the fixture sshd")
}

async fn run(mode: X11Mode) -> (X11Outcome, String) {
    let conn = connection().await;
    let status = detect::detect(true);
    let X11Status::Available { display, .. } = &status else {
        panic!("no local X server detected: {status:?}");
    };
    assert_eq!(display.raw, ":99", "the runner's Xvfb");
    let fwd = X11Forwarding::new(mode, display.clone());
    let (mut shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 200, 50), &fwd)
        .await
        .expect("shell");
    shell.write(REMOTE.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        match tokio::time::timeout_at(deadline, shell.recv()).await {
            Ok(Some(ChannelEvent::Data(d) | ChannelEvent::Stderr(d))) => out.extend_from_slice(&d),
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(_) => panic!(
                "the remote shell didn't finish; output so far:\n{}",
                String::from_utf8_lossy(&out)
            ),
        }
    }
    conn.disconnect().await;
    (outcome, String::from_utf8_lossy(&out).into_owned())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the CI fixture (scripts/ci/x11-e2e-setup.sh)"]
async fn x11_e2e_builtin_untrusted_reaches_xvfb_restricted() {
    if !enabled() {
        return;
    }
    let (outcome, out) = run(X11Mode::Untrusted).await;
    assert!(
        matches!(
            outcome,
            X11Outcome::Active {
                mode: X11Mode::Untrusted,
                cookie: true,
                ..
            }
        ),
        "{outcome:?}"
    );
    let (xtest, dims, host) = result_line(&out).unwrap_or_else(|| panic!("no result in:\n{out}"));
    assert_eq!(
        dims, "1234x567",
        "the remote client drew on the runner's Xvfb:\n{out}"
    );
    assert_eq!(host, "localhost", "sshd's forwarded display:\n{out}");
    assert_eq!(xtest, 0, "an untrusted client must not see XTEST:\n{out}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the CI fixture (scripts/ci/x11-e2e-setup.sh)"]
async fn x11_e2e_builtin_trusted_reaches_xvfb_unrestricted() {
    if !enabled() {
        return;
    }
    let (outcome, out) = run(X11Mode::Trusted).await;
    assert!(
        matches!(
            outcome,
            X11Outcome::Active {
                mode: X11Mode::Trusted,
                cookie: true,
                ..
            }
        ),
        "{outcome:?}"
    );
    let (xtest, dims, host) = result_line(&out).unwrap_or_else(|| panic!("no result in:\n{out}"));
    assert_eq!(dims, "1234x567", "{out}");
    assert_eq!(host, "localhost", "{out}");
    assert!(xtest >= 1, "a trusted client sees XTEST:\n{out}");
}

/// A display of the test's own, `:n`, that it may end and start again. Like a desktop's XWayland it lets every program of
/// this user in, with or without a cookie; only a limited cookie makes a program a limited one.
struct OwnXvfb {
    n: u16,
    child: Child,
}

impl OwnXvfb {
    fn start(n: u16) -> OwnXvfb {
        OwnXvfb {
            n,
            child: OwnXvfb::spawn(n),
        }
    }

    fn spawn(n: u16) -> Child {
        let mut child = Command::new("Xvfb")
            .arg(format!(":{n}"))
            .args("-screen 0 1234x567x24 -nolisten tcp -noreset -maxclients 64".split(' '))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("Xvfb");
        for _ in 0..100 {
            if program(n).is_some() {
                return child;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("Xvfb :{n} didn't start");
    }

    fn restart(&mut self) {
        self.stop();
        self.child = OwnXvfb::spawn(self.n);
    }

    fn stop(&mut self) {
        // SIGTERM, so that it takes its socket and its lock file with it.
        let _ = Command::new("kill")
            .arg(self.child.id().to_string())
            .status();
        let _ = self.child.wait();
    }
}

impl Drop for OwnXvfb {
    fn drop(&mut self) {
        self.stop();
    }
}

/// An X program of this computer at display `:n`, for as long as it is kept; `None`: it wasn't let in.
fn program(n: u16) -> Option<UnixStream> {
    let mut s = UnixStream::connect(format!("/tmp/.X11-unix/X{n}")).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    s.write_all(b"l\0\x0b\0\0\0\0\0\0\0\0\0").ok()?;
    let mut answer = [0];
    s.read_exact(&mut answer).ok()?;
    (answer[0] == 1).then_some(s)
}

/// What the remote `xdpyinfo` says, its complaints included.
async fn remote_look(shell: &mut Shell) -> String {
    shell
        .write(b"echo \"$(xdpyinfo -queryExtensions 2>&1)\"; echo look'ed'\n")
        .await
        .unwrap();
    let mut out = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while !out.contains("looked") {
        match tokio::time::timeout_at(deadline, shell.recv()).await {
            Ok(Some(ChannelEvent::Data(d) | ChannelEvent::Stderr(d))) => {
                out.push_str(&String::from_utf8_lossy(&d))
            }
            Ok(Some(_)) => {}
            _ => panic!("no end of:\n{out}"),
        }
    }
    out
}

/// A limited shell at display `:n`, and the notes it makes.
async fn limited_shell(conn: &Connection, n: u16) -> (Shell, Arc<Mutex<Vec<String>>>) {
    let notes = Arc::new(Mutex::new(Vec::new()));
    let display = XDisplay::parse(&format!(":{n}"), Os::Linux).expect("a display");
    let mut fwd = X11Forwarding::new(X11Mode::Untrusted, display);
    let to = Arc::clone(&notes);
    fwd.notify = Some(Arc::new(move |s| to.lock().unwrap().push(s)));
    let (shell, outcome) = conn
        .open_shell_x11(Pty::new("xterm", 200, 50), &fwd)
        .await
        .expect("shell");
    assert!(
        matches!(
            outcome,
            X11Outcome::Active {
                mode: X11Mode::Untrusted,
                cookie: true,
                ..
            }
        ),
        "{outcome:?}"
    );
    (shell, notes)
}

/// BUG-312 with a real X server: started again, it no longer knows the limited cookie and lets the program in for who
/// its user is, with full rights.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the CI fixture (scripts/ci/x11-e2e-setup.sh)"]
async fn x11_e2e_a_restarted_x_server_gives_no_full_rights() {
    if !enabled() {
        return;
    }
    let mut x = OwnXvfb::start(97);
    let conn = connection().await;
    let (mut shell, notes) = limited_shell(&conn, 97).await;
    let before = remote_look(&mut shell).await;
    assert!(before.contains("number of extensions"), "{before}");
    assert!(!before.contains("XTEST"), "limited:\n{before}");
    assert!(notes.lock().unwrap().is_empty());

    x.restart();
    for _ in 0..2 {
        let after = remote_look(&mut shell).await;
        assert!(!after.contains("number of extensions"), "{after}");
    }
    let said = notes.lock().unwrap().clone();
    assert_eq!(said.len(), 1, "once: {said:?}");
    assert!(
        said[0].contains("no longer limits remote programs"),
        "{said:?}"
    );
    conn.disconnect().await;
}

/// A real X server with room for the program and not for the question after it, and one with no room at all.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the CI fixture (scripts/ci/x11-e2e-setup.sh)"]
async fn x11_e2e_a_full_x_server_lets_no_program_in_unasked() {
    if !enabled() {
        return;
    }
    let _x = OwnXvfb::start(96);
    let conn = connection().await;
    let (mut shell, notes) = limited_shell(&conn, 96).await;
    let mut programs: Vec<UnixStream> = std::iter::from_fn(|| program(96)).take(100).collect();
    assert!(programs.len() < 100, "it is never full");

    let full = remote_look(&mut shell).await;
    assert!(
        full.contains("Maximum number of clients"),
        "the server's own words:\n{full}"
    );
    assert!(notes.lock().unwrap().is_empty());

    programs.pop();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let one = remote_look(&mut shell).await;
    assert!(!one.contains("number of extensions"), "{one}");
    let said = notes.lock().unwrap().clone();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("too many X programs open"), "{said:?}");

    drop(programs);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let free = remote_look(&mut shell).await;
    assert!(free.contains("number of extensions"), "room again:\n{free}");
    assert!(!free.contains("XTEST"), "{free}");
    conn.disconnect().await;
}

#[test]
fn result_line_skips_the_echoed_command() {
    let out = "$ echo \"R=$(xdpyinfo …)\"; exit\r\nR=0/1234x567/localhost\r\nlogout\r\n";
    assert_eq!(
        result_line(out),
        Some((0, "1234x567".to_string(), "localhost".to_string()))
    );
    assert_eq!(result_line("R=$(x)/"), None);
}
