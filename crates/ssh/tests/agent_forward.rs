//! SSH-017 (issue #521): the forwarded agent over a real connection, with a real `ssh-agent` on a socket of its own. The
//! server is the test server; the last test uses `sshd`, `ssh-add` and `ssh` of the machine (CI on Linux).
#![cfg(unix)]

mod support;

use myxterm_ssh::agent_forward::rules::{Answer, Mode, Now, Rules};
use myxterm_ssh::agent_forward::serve::{
    AgentForwarding, AgentOutcome, Keys, Outcome, Person, Question, Said, Use, What,
};
use myxterm_ssh::agent_forward::wire;
use myxterm_ssh::{
    AgentSource, AuthMethods, ChannelEvent, ConnectConfig, Connection, HopConfig, Notice, Pty,
    Shell, connect,
};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;

struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A private `ssh-agent` with one key, not the person's.
struct Agent {
    _run: Kill,
    dir: tempfile::TempDir,
}

impl Agent {
    fn start() -> Agent {
        // A short path: a socket's name has 104 bytes at most.
        let dir = tempfile::Builder::new()
            .prefix("mxag")
            .tempdir_in("/tmp")
            .unwrap();
        let run = Command::new("ssh-agent")
            .args(["-D", "-a"])
            .arg(dir.path().join("a"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("ssh-agent");
        let agent = Agent {
            _run: Kill(run),
            dir,
        };
        for _ in 0..200 {
            if agent.socket().exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        agent.add(&["-q"], &agent.key());
        agent
    }

    fn socket(&self) -> PathBuf {
        self.dir.path().join("a")
    }

    fn key(&self) -> PathBuf {
        let path = self.dir.path().join("work");
        if !path.exists() {
            let made = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-C", "work", "-f"])
                .arg(&path)
                .status();
            assert!(made.unwrap().success());
        }
        path
    }

    fn add(&self, args: &[&str], key: &Path) {
        let out = Command::new("ssh-add")
            .env("SSH_AUTH_SOCK", self.socket())
            .args(args)
            .arg(key)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[derive(Default)]
struct Someone {
    answer: Option<Answer>,
    asked: Mutex<Vec<Question>>,
    uses: Mutex<Vec<Use>>,
}

impl Person for Someone {
    fn now(&self) -> Now {
        Now::default()
    }
    fn ask(&self, q: Question) -> oneshot::Receiver<Answer> {
        self.asked.lock().unwrap().push(q);
        let (tx, rx) = oneshot::channel();
        if let Some(a) = self.answer {
            let _ = tx.send(a);
        }
        rx
    }
    fn used(&self, u: Use) {
        self.uses.lock().unwrap().push(u);
    }
    fn said(&self, _: Said) {}
}

fn forwarding(agent: &Agent, mode: Mode, person: &Arc<Someone>) -> AgentForwarding {
    AgentForwarding {
        source: AgentSource::Path(agent.socket()),
        keys: Keys::All,
        rules: Rules {
            mode,
            ..Rules::default()
        },
        by_person: true,
        person: person.clone(),
    }
}

fn server(agent_forwarding: bool) -> TestServer {
    TestServer::start(
        11,
        ServerOpts {
            accept_none: true,
            agent_forwarding,
            ..Default::default()
        },
    )
}

async fn connected(s: &TestServer, dir: &Path) -> (Connection, Arc<ScriptBroker>) {
    let hop = HopConfig::new("127.0.0.1", s.port(), "ops");
    let mut c = ConnectConfig::new(hop, vec![dir.join("known_hosts")]);
    c.agent = AgentSource::Disabled;
    let broker = ScriptBroker::new(vec![accept_host()]);
    (connect(c, broker.clone()).await.expect("connect"), broker)
}

async fn shell(conn: &Connection, fwd: Option<&AgentForwarding>) -> (Shell, Option<AgentOutcome>) {
    let pty = Pty::new("xterm", 80, 24);
    let (shell, x11, agent) = conn.open_pty_with(pty, None, None, fwd).await.unwrap();
    assert!(x11.is_none());
    (shell, agent)
}

type Channel = russh::Channel<russh::server::Msg>;

/// The server's side of a new channel to the agent.
async fn open(s: &TestServer) -> Result<Channel, russh::Error> {
    let handle = s.handles.lock().unwrap().last().cloned();
    let handle = handle.expect("a connection");
    tokio::time::timeout(Duration::from_secs(5), handle.channel_open_agent())
        .await
        .expect("answered")
}

/// `None`: the channel ended.
async fn list(ch: Channel) -> Option<usize> {
    let mut st = ch.into_stream();
    st.write_all(&wire::ask_keys()).await.ok()?;
    let mut len = [0; 4];
    let read = st.read_exact(&mut len);
    tokio::time::timeout(Duration::from_secs(5), read)
        .await
        .ok()?
        .ok()?;
    let mut b = vec![0; wire::message_len(len)?];
    st.read_exact(&mut b).await.ok()?;
    Some(wire::read_keys(&b)?.len())
}

/// Off means off: nothing is asked for, a channel the server opens all the same is refused, and that is said once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_switch_nothing_goes_out_and_channels_are_refused() {
    let s = server(true);
    let dir = tempfile::tempdir().unwrap();
    let (conn, broker) = connected(&s, dir.path()).await;
    let (_shell, outcome) = shell(&conn, None).await;
    assert!(outcome.is_none());
    for _ in 0..3 {
        assert!(open(&s).await.is_err());
    }
    assert!(!s.events().iter().any(|l| l == "agent-req"));
    assert_eq!(conn.refused_agent_channels(), 3);
    let said = |n: &(usize, Notice)| n.1 == Notice::AgentChannelRefused;
    assert_eq!(
        broker
            .notices
            .lock()
            .unwrap()
            .iter()
            .filter(|n| said(n))
            .count(),
        1
    );
}

/// One grant for the connection, for as long as a shell that asked for it is open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_agent_is_there_while_a_shell_that_asked_for_it_is_open() {
    let agent = Agent::start();
    let s = server(true);
    let dir = tempfile::tempdir().unwrap();
    let (conn, _) = connected(&s, dir.path()).await;
    let person = Arc::new(Someone::default());
    let fwd = forwarding(&agent, Mode::On, &person);
    let (_plain, _) = shell(&conn, None).await;
    assert!(open(&s).await.is_err(), "not yet");
    let (first, on) = shell(&conn, Some(&fwd)).await;
    assert!(matches!(on, Some(AgentOutcome::On(_))), "{on:?}");
    let (second, _) = shell(&conn, Some(&fwd)).await;
    assert_eq!(list(open(&s).await.unwrap()).await, Some(1));
    drop(first);
    assert_eq!(list(open(&s).await.unwrap()).await, Some(1));
    let mut waiting = open(&s).await.unwrap();
    drop(second);
    // The channel that was open goes with the last one.
    let end = tokio::time::timeout(Duration::from_secs(5), async {
        while waiting.wait().await.is_some() {}
    });
    end.await.expect("closed");
    assert!(open(&s).await.is_err(), "no shell with it is left");
    conn.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_refuses_costs_the_shell_nothing() {
    let agent = Agent::start();
    let s = server(false);
    let dir = tempfile::tempdir().unwrap();
    let (conn, _) = connected(&s, dir.path()).await;
    let person = Arc::new(Someone::default());
    let (_shell, outcome) = shell(&conn, Some(&forwarding(&agent, Mode::On, &person))).await;
    assert!(matches!(outcome, Some(AgentOutcome::Refused)));
    assert!(open(&s).await.is_err());
}

/// With the programs a person uses: `ssh-add` and `ssh` on the server, OpenSSH's own `sshd` and `ssh-agent`.
///
/// Only where the machine is meant for it (CI): newer versions of `sshd` put the socket into `~/.ssh/agent`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn from_a_real_server_on_to_the_next_one() {
    if std::env::var_os("MYXTERM_NEEDS_SSHD").is_none() {
        eprintln!("SKIP: set MYXTERM_NEEDS_SSHD=1");
        return;
    }
    let agent = Agent::start();
    let d = agent.dir.path().to_path_buf();
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(d.join("host"))
        .status();
    assert!(made.unwrap().success());
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|l| l.local_addr())
        .unwrap()
        .port();
    let p = d.display();
    let conf = format!(
        "Port {port}\nListenAddress 127.0.0.1\nHostKey {p}/host\nAuthorizedKeysFile {p}/work.pub\nPidFile {p}/pid\n\
         StrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nPermitUserRC no\n"
    );
    std::fs::write(d.join("sshd.conf"), conf).unwrap();
    let run = Command::new("/usr/sbin/sshd")
        .args(["-D", "-e", "-f"])
        .arg(d.join("sshd.conf"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let _sshd = Kill(run.expect("sshd"));
    for _ in 0..200 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let user = String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout).unwrap();
    let mut hop = HopConfig::new("127.0.0.1", port, user.trim()).with_identity_file(agent.key());
    hop.methods = AuthMethods {
        agent: false,
        key_files: true,
        password: false,
        keyboard_interactive: false,
    };
    let mut c = ConnectConfig::new(hop, vec![d.join("known_hosts")]);
    c.agent = AgentSource::Disabled;
    let conn = connect(c, ScriptBroker::new(vec![accept_host()]))
        .await
        .expect("connect");
    let person = Arc::new(Someone {
        answer: Some(Answer::TenMinutes),
        ..Someone::default()
    });
    let fwd = forwarding(&agent, Mode::Ask, &person);
    // List; go on to the next server (the same one again) with the agent alone; sign as git does; try to empty the agent.
    let command = format!(
        "ssh-add -l; \
         ssh -F none -o IdentityFile=none -o UserKnownHostsFile={p}/next -o StrictHostKeyChecking=no \
           -o PreferredAuthentications=publickey -p {port} 127.0.0.1 'echo next=$((40+2))'; \
         echo hello > {p}/text; ssh-keygen -Y sign -n git -f {p}/work.pub {p}/text && echo signed=$((50+5)); \
         ssh-add -D || echo kept=$((60+6))"
    );
    let (mut shell, _, on) = conn
        .open_pty_with(Pty::new("xterm", 200, 50), Some(&command), None, Some(&fwd))
        .await
        .expect("shell");
    assert!(matches!(on, Some(AgentOutcome::On(_))), "{on:?}");
    let mut out = Vec::new();
    let end = tokio::time::Instant::now() + Duration::from_secs(60);
    while let Some(ev) = tokio::time::timeout_at(end, shell.recv())
        .await
        .expect("it ends")
    {
        if let ChannelEvent::Data(b) | ChannelEvent::Stderr(b) = ev {
            out.extend_from_slice(&b);
        }
    }
    let out = String::from_utf8_lossy(&out);
    for want in ["SHA256:", "next=42", "signed=55", "kept=66"] {
        assert!(out.contains(want), "{want} in:\n{out}");
    }
    assert!(!out.contains(" work "), "the key's name stays here:\n{out}");
    let uses = person.uses.lock().unwrap().clone();
    assert!(
        uses.iter().all(|u| u.outcome == Outcome::Signed),
        "{uses:?}"
    );
    assert!(
        uses.iter().any(
            |u| matches!(&u.what, What::SignIn { user: who, .. } if who.as_str() == user.trim())
        )
    );
    assert!(
        uses.iter().any(
            |u| matches!(&u.what, What::Signature { namespace } if namespace.as_str() == "git")
        )
    );
    // OpenSSH on both ends since 8.9 names the next server's key.
    let host = std::fs::read_to_string(d.join("host.pub")).unwrap();
    let named = uses.iter().find_map(|u| match &u.what {
        What::SignIn { host_key, .. } => host_key.clone(),
        _ => None,
    });
    if let Some(key) = named {
        let own = data_encoding::BASE64.decode(host.split(' ').nth(1).unwrap().as_bytes());
        assert_eq!(key, own.unwrap());
    }
    let asked = person.asked.lock().unwrap().len();
    assert_eq!(asked, 2, "one question for each kind");
    // The key is still in the agent.
    agent.add(&["-T"], &d.join("work.pub"));
}
