//! SSH-113: what a browser brings to the port of this computer reaches a command on the server, over the connection that
//! the tab has: for the built-in engine against the test server of crates/ssh, for the system's `ssh` against a real
//! `sshd`. Without that connection nothing signs in.

#[path = "../../ssh/tests/support/mod.rs"]
mod support;

use myxterm_sign_in_back::{Back, End, Family, Host, Limits, Open, Refused, Words, listen, start};
use myxterm_ssh::{AgentSource, ConnectConfig, HopConfig, KnownHosts, connect};
use myxterm_sshterm::EngineLink;
use myxterm_sshterm::back::OnTab;
use russh::MethodKind;
use std::sync::Arc;
use std::time::Duration;
use support::{ScriptBroker, ServerOpts, TestServer, password};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;

const ASK: &[u8] = b"GET /cb?code=CANARY-4711 HTTP/1.1\r\n\r\n";

/// The command on the server: answers one request and stops listening. Gives what it was asked.
async fn command() -> (u16, tokio::task::JoinHandle<Vec<u8>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.expect("listen");
    let port = l.local_addr().expect("address").port();
    let asked = tokio::spawn(async move {
        let (mut s, _) = l.accept().await.expect("accept");
        let mut buf = vec![0; 4096];
        let n = s.read(&mut buf).await.expect("read");
        s.write_all(b"HTTP/1.0 200 OK\r\n\r\nsigned in")
            .await
            .expect("answer");
        buf.truncate(n);
        buf
    });
    (port, asked)
}

fn free() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    l.local_addr().expect("address").port()
}

/// As the app does it, but on another port: here both sides are this computer.
fn bring(open: Arc<dyn Open>) -> Back {
    let family = Family::Redirect {
        page: "oidc.example".into(),
    };
    let limits = Limits {
        after_use: Duration::from_millis(200),
        ..Limits::default()
    };
    let words = Words {
        nobody: "nobody".into(),
        forbidden: "forbidden".into(),
    };
    let l = listen(Host::V4, free()).expect("free");
    start(&Handle::current(), l, &family, open, words, limits).expect("start")
}

async fn browser(b: &Back) -> String {
    let mut s = (TcpStream::connect(("127.0.0.1", b.port)).await).expect("somebody listens");
    s.write_all(ASK).await.expect("ask");
    let mut out = String::new();
    let all = tokio::time::timeout(Duration::from_secs(20), s.read_to_string(&mut out)).await;
    all.expect("an answer in time").expect("text");
    out
}

async fn end(b: &Back) -> Option<End> {
    let mut now = b.now();
    let n = tokio::time::timeout(Duration::from_secs(10), now.wait_for(|n| n.ended.is_some()));
    n.await.expect("in time").expect("said").ended
}

#[tokio::test(flavor = "multi_thread")]
async fn the_built_in_engine_carries_it_on_the_tabs_connection() {
    let server = TestServer::start(
        77,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw".into()),
            ..Default::default()
        },
    );
    let d = tempfile::tempdir().expect("dir");
    let kh = d.path().join("known_hosts");
    KnownHosts::add(&kh, "127.0.0.1", server.port(), &server.host_key, false).expect("known");
    let mut c = ConnectConfig::new(HopConfig::new("127.0.0.1", server.port(), "t"), vec![kh]);
    c.agent = AgentSource::Disabled;
    let conn = Arc::new(
        connect(c, ScriptBroker::new(vec![password("pw")]))
            .await
            .expect("signed in"),
    );
    let link = EngineLink::for_connection(&conn, Handle::current());
    let to = |port| {
        Arc::new(OnTab {
            link: link.clone(),
            host: "127.0.0.1".into(),
            port,
        })
    };

    let (port, asked) = command().await;
    let b = bring(to(port));
    assert!(browser(&b).await.ends_with("signed in"));
    assert_eq!(asked.await.expect("asked"), ASK);
    assert_eq!(end(&b).await, Some(End::Used));

    let b = bring(to(free()));
    assert!(browser(&b).await.ends_with("nobody"));
    assert_eq!(b.now().borrow().refused, Some(Refused::Nobody));

    // The connection goes: no stream from then on.
    let conn = Arc::into_inner(conn).expect("nothing else holds the connection");
    conn.disconnect().await;
    assert!(to(port).open().await.is_err());
}

#[cfg(unix)]
mod system {
    use super::*;
    use myxterm_sshterm::back::ThroughMaster;
    use myxterm_sshterm::system::{OpenSsh, Probe as _};
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};

    struct Kill(Child);

    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn quiet(program: &str) -> Command {
        let mut c = Command::new(program);
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        c
    }

    /// An `sshd` on a free loopback port, with `more` in its configuration. `None` where the machine can't do it.
    async fn sshd(d: &Path, more: &str) -> Option<(Kill, u16)> {
        let skip = |why: &str| {
            let needed =
                cfg!(target_os = "macos") || std::env::var_os("MYXTERM_NEEDS_SSHD").is_some();
            assert!(!needed, "this machine should have everything: {why}");
            eprintln!("SKIP: {why}");
            None
        };
        if !Path::new("/usr/sbin/sshd").is_file() {
            return skip("no /usr/sbin/sshd");
        }
        for name in ["host", "id"] {
            let made = quiet("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-f"])
                .arg(d.join(name))
                .status();
            if !made.is_ok_and(|s| s.success()) {
                return skip("no ssh-keygen");
            }
        }
        std::fs::copy(d.join("id.pub"), d.join("authorized")).expect("copy");
        let (port, p) = (free(), d.display());
        let conf = format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {p}/host\nAuthorizedKeysFile {p}/authorized\nPidFile {p}/pid\n\
             StrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n{more}\n"
        );
        std::fs::write(d.join("sshd.conf"), conf).expect("write");
        let child = quiet("/usr/sbin/sshd")
            .args(["-D", "-e", "-f"])
            .arg(d.join("sshd.conf"))
            .spawn();
        let child = Kill(child.expect("sshd"));
        for _ in 0..100 {
            if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                return Some((child, port));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        skip("sshd doesn't run as an ordinary user here")
    }

    /// A tab on that server whose connection is a master, with the options that a tab has.
    async fn tab(d: &Path, cm: &Path, port: u16) -> (Kill, OpenSsh) {
        let mut options: Vec<String> = vec!["-F".into(), "none".into()];
        for o in [
            format!("ControlPath={}/%C", cm.display()),
            "ControlMaster=auto".into(),
            format!("Port={port}"),
            format!("IdentityFile={}/id", d.display()),
            format!("UserKnownHostsFile={}/known", d.display()),
            "IdentitiesOnly=yes".into(),
            "IdentityAgent=none".into(),
            "StrictHostKeyChecking=no".into(),
        ] {
            options.extend(["-o".into(), o]);
        }
        let ssh = OpenSsh {
            program: "ssh".into(),
            options,
            destination: "127.0.0.1".into(),
        };
        // Its shell lasts as long as its input is open.
        let mut c = quiet("ssh");
        c.args(&ssh.options)
            .args(["--", "127.0.0.1", "cat"])
            .stdin(Stdio::piped());
        let tab = Kill(c.spawn().expect("ssh"));
        for _ in 0..200 {
            if ssh.master().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(ssh.master().is_some(), "the tab is signed in");
        (tab, ssh)
    }

    fn sockets() -> tempfile::TempDir {
        let cm = (tempfile::Builder::new().prefix("mxcm").tempdir_in("/tmp")).expect("dir");
        std::fs::set_permissions(cm.path(), std::fs::Permissions::from_mode(0o700)).expect("mode");
        cm
    }

    fn to(ssh: &OpenSsh, port: u16) -> Arc<ThroughMaster> {
        Arc::new(ThroughMaster {
            ssh: ssh.clone(),
            host: "127.0.0.1".into(),
            port,
        })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_systems_ssh_carries_it_through_the_tabs_master() {
        let keys = tempfile::tempdir().expect("dir");
        let d = keys.path().canonicalize().expect("canonical");
        let Some((_sshd, port)) = sshd(&d, "").await else {
            return;
        };
        let cm = sockets();
        let (tab, ssh) = tab(&d, cm.path(), port).await;

        let (at, asked) = command().await;
        let b = bring(to(&ssh, at));
        assert!(browser(&b).await.ends_with("signed in"));
        assert_eq!(asked.await.expect("asked"), ASK);
        assert_eq!(end(&b).await, Some(End::Used));

        // Nobody there: `ssh` ends without a byte, and the browser still gets its page.
        let b = bring(to(&ssh, free()));
        assert!(browser(&b).await.ends_with("nobody"));

        // The tab is gone, and its key still lies there: `ssh` must not sign in with it for a browser.
        drop(tab);
        for _ in 0..100 {
            if ssh.master().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(to(&ssh, at).open().await.is_err());
    }

    /// The master goes away between the check and the stream: the same arguments must not sign in by themselves.
    #[tokio::test(flavor = "multi_thread")]
    async fn without_a_master_its_arguments_sign_in_nowhere() {
        let keys = tempfile::tempdir().expect("dir");
        let d = keys.path().canonicalize().expect("canonical");
        let Some((_sshd, port)) = sshd(&d, "").await else {
            return;
        };
        let cm = sockets();
        let (tab, ssh) = tab(&d, cm.path(), port).await;
        drop(tab);
        let (at, asked) = command().await;
        let args = myxterm_sshterm::back::arguments(&ssh, &format!("127.0.0.1:{at}"));
        let out = tokio::task::spawn_blocking(move || quiet("ssh").args(args).status());
        let out = tokio::time::timeout(Duration::from_secs(20), out).await;
        assert!(!out.expect("in time").expect("ran").expect("ssh").success());
        assert!(!asked.is_finished());
    }
}
