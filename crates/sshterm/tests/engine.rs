//! Built-in-engine SSH tabs against the in-process russh server of crates/ssh: a real `Session` grid on the engine
//! stream, the UiBroker's cards answered by a fake pane thread, and the stored-credential release rules
//! (DES-005 §9.11 release-gate tests). Canary secrets are checked against everything a pane, a log or an error
//! could show.

#[path = "../../ssh/tests/support/mod.rs"]
mod support;

use myxterm_ssh::timeline::{Attempt, Outcome, Reason, Recorder, StepKind};
use myxterm_ssh::{AgentSource, Answer, KnownHosts, PromptKind, PromptKindTag, Secret};
use myxterm_sshterm::{
    Ask, Card, CredentialPlan, Failure, HardStop, Hop, JumpCredential, ProxyCredential,
    RememberOffer, RememberSlot, Reply, Request, SignIn, Target, UiBroker, Vault,
};
use myxterm_terminal::end::EndKind;
use myxterm_terminal::{Palette, Session, Size};
use myxterm_vault::otp::Pressed;
use myxterm_vault::{Credential, CredentialStore, Kind, MemoryStore, Secret as VaultSecret};
use russh::MethodKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::{ServerOpts, TestServer, ed25519, host_key_of};
use tokio::sync::mpsc;

const RIGHT: &str = "right-horse-battery";
const CANARY: &str = "CANARY-9f27c1-never-shown";

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn known_hosts(dir: &Path, server: &TestServer) -> PathBuf {
    let p = dir.join("known_hosts");
    std::fs::write(
        &p,
        format!(
            "[127.0.0.1]:{} {}\n",
            server.port(),
            server.host_key.to_openssh()
        ),
    )
    .unwrap();
    p
}

fn target(server: &TestServer, user: &str, kh: PathBuf) -> Target {
    let mut t = Target::new(Hop::new("127.0.0.1", server.port(), user), vec![kh]);
    t.agent = AgentSource::Disabled;
    t.timeout = Some(Duration::from_secs(10));
    t
}

fn password_server(pw: &str) -> TestServer {
    TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(pw.into()),
            ..Default::default()
        },
    )
}

/// (hop index, session, credential id, label) of a `Request::Remembered`.
type Remembered = (usize, String, String, String);

/// What the fake pane saw.
#[derive(Clone, Default)]
struct PaneLog {
    /// `Debug` of every request (canary check).
    debug: Arc<Mutex<Vec<String>>>,
    /// One line per card: "<kind> hop<index> attempt<n> | <note>".
    cards: Arc<Mutex<Vec<String>>>,
    notes: Arc<Mutex<Vec<String>>>,
    /// The notes' buttons.
    actions: Arc<Mutex<Vec<myxterm_sshterm::NoteAction>>>,
    failures: Arc<Mutex<Vec<Failure>>>,
    connected: Arc<Mutex<usize>>,
    /// The latest `Request::XServer`.
    x_seat: Arc<Mutex<Option<myxterm_sshterm::own_x::XServerSeat>>>,
    /// The rows of the latest `Request::Forwards`.
    forwards: Arc<Mutex<Vec<myxterm_sshterm::ForwardStatus>>>,
    /// The latest `Request::Forwards` whole, and how many said "ended".
    forwards_full: Arc<Mutex<Option<myxterm_sshterm::Forwards>>>,
    forwards_ended: Arc<Mutex<usize>>,
    /// Every `Request::Remembered`.
    remembered: Arc<Mutex<Vec<Remembered>>>,
    /// Every `Request::Timeline`.
    timelines: Arc<Mutex<Vec<Recorder>>>,
}

impl PaneLog {
    /// The latest attempt's record.
    fn attempt(&self) -> Attempt {
        let t = self.timelines.lock().unwrap();
        t.last().and_then(Recorder::snapshot).expect("a timeline")
    }
    fn cards(&self) -> Vec<String> {
        self.cards.lock().unwrap().clone()
    }
    fn notes(&self) -> Vec<String> {
        self.notes.lock().unwrap().clone()
    }
    fn failures(&self) -> Vec<Failure> {
        self.failures.lock().unwrap().clone()
    }
    fn remembered(&self) -> Vec<Remembered> {
        self.remembered.lock().unwrap().clone()
    }
    fn everything(&self) -> String {
        let mut s = self.debug.lock().unwrap().join("\n");
        s.push_str(&self.cards().join("\n"));
        s.push_str(&self.notes().join("\n"));
        s
    }
}

fn card_line(card: &Card) -> String {
    let kind = match &card.ask {
        Ask::Ssh(p) => {
            let k = match p.kind.tag() {
                PromptKindTag::Password => "password",
                PromptKindTag::KeyPassphrase => "passphrase",
                PromptKindTag::KeyboardInteractive => "kbd",
                PromptKindTag::HostKey => "hostkey",
            };
            format!("{k} hop{} attempt{}", p.hop.index, p.attempt)
        }
        Ask::ConfirmRelease { hop, .. } => format!("confirm hop{}", hop.index),
        Ask::SystemPassword { hop } => format!("system-password {}@{}", hop.user, hop.host),
        Ask::ConfirmProxyRelease { proxy, user, .. } => format!("confirm-proxy {user}@{proxy}"),
        Ask::Sudo { hop, .. } => format!("sudo {}@{}", hop.user, hop.host),
        Ask::StartXServer { hop, full } => {
            format!("x-server {}@{} full:{full}", hop.user, hop.host)
        }
    };
    let remember = match &card.remember {
        RememberOffer::None => String::new(),
        RememberOffer::Offered { label, .. } => format!(" | remember:{label}"),
        RememberOffer::Unavailable(why) => format!(" | no-remember:{why}"),
        RememberOffer::Update { label, ticked, .. } => format!(" | update:{label}:{ticked}"),
    };
    format!("{kind} | {}{remember}", card.note.as_deref().unwrap_or(""))
}

/// A pane on its own thread: records every request and answers cards with `answer`.
fn pane(
    mut rx: mpsc::Receiver<Request>,
    mut answer: impl FnMut(&Card) -> Reply + Send + 'static,
) -> PaneLog {
    let log = PaneLog::default();
    let l = log.clone();
    std::thread::spawn(move || {
        while let Some(r) = rx.blocking_recv() {
            l.debug.lock().unwrap().push(format!("{r:?}"));
            match r {
                Request::Card(card) => {
                    l.cards.lock().unwrap().push(card_line(&card));
                    let reply = answer(&card);
                    card.answer(reply);
                }
                Request::Timeline(t) => l.timelines.lock().unwrap().push(t),
                Request::Note(n) => {
                    l.actions.lock().unwrap().extend(n.action);
                    l.notes.lock().unwrap().push(n.text)
                }
                Request::XServer(seat) => *l.x_seat.lock().unwrap() = Some(seat),
                Request::Failed(f) => l.failures.lock().unwrap().push(f),
                Request::Connected(_) => *l.connected.lock().unwrap() += 1,
                Request::Forwards(f) => {
                    *l.forwards.lock().unwrap() = f.rows.clone();
                    if f.ended {
                        *l.forwards_ended.lock().unwrap() += 1;
                    }
                    *l.forwards_full.lock().unwrap() = Some(f);
                }
                Request::Remembered {
                    hop,
                    session,
                    credential,
                    label,
                    ..
                } => l
                    .remembered
                    .lock()
                    .unwrap()
                    .push((hop.index, session, credential, label)),
                _ => {}
            }
        }
    });
    log
}

fn type_password(pw: &'static str) -> impl FnMut(&Card) -> Reply + Send + 'static {
    move |card| match &card.ask {
        Ask::Ssh(p) if p.kind == PromptKind::Password => {
            Reply::Answer(Answer::Secret(Secret::new(pw)))
        }
        _ => Reply::Answer(Answer::Cancel),
    }
}

fn session_text(s: &Session) -> String {
    s.snapshot(&Palette::default())
        .lines
        .iter()
        .map(|l| l.text.trim_end().to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

const SIZE: Size = Size {
    cols: 100,
    rows: 30,
    cell_width: 8,
    cell_height: 16,
};

/// Connects with the engine directly (no Session) on the shared runtime.
fn connect(t: &Target, broker: Arc<UiBroker>) -> myxterm_ssh::Result<myxterm_ssh::Connection> {
    myxterm_sshterm::runtime()
        .unwrap()
        .block_on(myxterm_ssh::connect(t.connect_config(), broker))
}

// ---------------------------------------------------------------------------------------------------------------------
// Vault fixtures.

type Store = Mutex<CredentialStore<MemoryStore>>;

fn vault(dir: &Path, hosts: &[&str], secret: &str, username: Option<&str>) -> (Arc<Store>, String) {
    let mut store =
        CredentialStore::load(dir.join("credentials.toml"), MemoryStore::new()).unwrap();
    let mut c = Credential::new("lab-root", Kind::Password);
    c.username = username.map(String::from);
    c.hosts = hosts.iter().map(|h| h.to_string()).collect();
    let id = store
        .add(c, &VaultSecret::from(secret.to_string()))
        .unwrap();
    (Arc::new(Mutex::new(store)), id)
}

/// A proxy credential: proxy sign-in is not encrypted, so it must be marked "may be sent unencrypted".
fn proxy_vault(
    dir: &Path,
    hosts: &[&str],
    secret: &str,
    username: Option<&str>,
) -> (Arc<Store>, String) {
    let mut store =
        CredentialStore::load(dir.join("credentials.toml"), MemoryStore::new()).unwrap();
    let mut c = Credential::new("lab-root", Kind::Password);
    c.username = username.map(String::from);
    c.hosts = hosts.iter().map(|h| h.to_string()).collect();
    c.allow_unencrypted = true;
    let id = store
        .add(c, &VaultSecret::from(secret.to_string()))
        .unwrap();
    (Arc::new(Mutex::new(store)), id)
}

fn plan(id: &str, username: Option<&str>) -> CredentialPlan {
    CredentialPlan {
        still: Default::default(),
        id: id.into(),
        label: "lab-root".into(),
        username: username.map(String::from),
        require_presence: false,
        unproven: false,
        external: None,
    }
}

/// Counts reads so a test can prove the vault was never asked.
struct Counting {
    inner: Arc<Store>,
    reads: AtomicUsize,
}

impl Vault for Counting {
    fn release_to(
        &self,
        id: &str,
        to: &myxterm_vault::Destination<'_>,
    ) -> Result<myxterm_vault::Release, myxterm_vault::Error> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.inner.release_to(id, to)
    }
    fn mark_rejected(&self, id: &str) {
        self.inner.mark_rejected(id)
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Session on the engine stream.

#[test]
fn shell_echo_resize_and_password_card_through_a_session_grid() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (broker, rx) = UiBroker::new(&t, None, None);
    let log = pane(rx, type_password(CANARY));
    let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
    let mut session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();

    wait_for("shell", || server.count("shell") == 1);
    wait_for("connected banner", || {
        session_text(&session).contains("signed in with password")
    });
    assert_eq!(
        server.count("pty:xterm-256color:100x30"),
        1,
        "{:?}",
        server.events()
    );
    session.write(b"echo-through-engine\r".to_vec());
    wait_for("echo", || {
        session_text(&session).contains("echo-through-engine")
    });

    session.resize(Size {
        cols: 120,
        rows: 40,
        ..SIZE
    });
    wait_for("resize at the server", || {
        server.count("resize:120x40") == 1
    });

    assert_eq!(log.cards(), vec!["password hop0 attempt1 | ".to_string()]);
    assert_eq!(*log.connected.lock().unwrap(), 1);
    assert_eq!(server.count("auth:password:alice:ok"), 1);
    let text = session_text(&session);
    assert!(text.contains("Connecting to alice@127.0.0.1"), "{text}");
    // The canary was typed into a card: never in the grid, the pane's requests, or the server log.
    assert!(!text.contains(CANARY));
    assert!(!log.everything().contains(CANARY));
    assert!(!server.events().join("\n").contains(CANARY));

    drop(session);
    wait_for("server sees the disconnect", || {
        server.count("session:end") == 1
    });
}

/// Issue #327 (Fable M8): a signed-in login shell through the whole engine, for the end-kind tests.
fn signed_in_shell(server: &TestServer, dir: &Path) -> (Session, PaneLog) {
    let t = target(server, "alice", known_hosts(dir, server));
    let (broker, rx) = UiBroker::new(&t, None, None);
    let log = pane(rx, type_password(CANARY));
    let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    wait_for("shell", || server.count("shell") == 1);
    wait_for("signed in", || {
        session_text(&session).contains("signed in with password")
    });
    (session, log)
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

fn ended(session: &Session) -> EndKind {
    wait_for("the end", || session.end_kind().is_some());
    session.end_kind().unwrap()
}

/// The server closes the shell channel with no exit status while the connection stays up: the server said no.
/// Never "lost", so never reconnected by itself.
#[test]
fn a_shell_the_server_closes_is_closed_by_the_peer() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let (session, _keep) = signed_in_shell(&server, dir.path());
    let (h, id) = server
        .shells
        .lock()
        .unwrap()
        .last()
        .cloned()
        .expect("shell");
    block_on(h.close(id)).unwrap();
    assert_eq!(ended(&session), EndKind::ClosedByPeer);
    assert_eq!(
        session.exit_reason().as_deref(),
        Some("closed by the remote end")
    );
}

/// Fable code review 2: an embedded server on `exit` (or its idle timeout) closes the shell channel with no exit
/// status and then closes the socket with no disconnect message. The server ended it: closed by the peer, never
/// "lost", so never signed back in by itself.
#[test]
fn a_shell_closed_then_a_dropped_socket_is_closed_by_the_peer() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let (session, _keep) = signed_in_shell(&server, dir.path());
    let (h, id) = server
        .shells
        .lock()
        .unwrap()
        .last()
        .cloned()
        .expect("shell");
    block_on(async {
        h.eof(id).await.unwrap();
        h.close(id).await.unwrap();
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    drop(server);
    assert_eq!(ended(&session), EndKind::ClosedByPeer);
}

/// The server sends a disconnect message (maintenance, "too many sessions"): closed by the peer, not lost.
#[test]
fn a_server_disconnect_message_is_closed_by_the_peer() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let (session, _keep) = signed_in_shell(&server, dir.path());
    let h = server
        .handles
        .lock()
        .unwrap()
        .last()
        .cloned()
        .expect("handle");
    block_on(h.disconnect(
        russh::Disconnect::ByApplication,
        "maintenance".into(),
        "en".into(),
    ))
    .unwrap();
    assert_eq!(ended(&session), EndKind::ClosedByPeer);
    let reason = session.exit_reason().unwrap();
    assert!(
        reason.contains("server disconnected: maintenance"),
        "{reason}"
    );
}

/// The server process goes away with no disconnect message (the socket just closes): the only kind that may start
/// an automatic reconnect.
#[test]
fn a_connection_that_just_drops_is_lost() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let (session, _keep) = signed_in_shell(&server, dir.path());
    drop(server);
    assert_eq!(ended(&session), EndKind::Lost);
    let reason = session.exit_reason().unwrap();
    assert!(reason.starts_with("connection lost: "), "{reason}");
}

/// A remote command that exits with a status: exited, never reconnected by itself.
#[test]
fn a_command_that_exits_is_exited() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.command = Some("sudo -i".into());
    let (broker, rx) = UiBroker::new(&t, None, None);
    let _log = pane(rx, type_password(CANARY));
    let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    assert_eq!(ended(&session), EndKind::Exited);
}

/// Issue #292: a session's remote command (`sudo -i`) runs on the PTY instead of the login shell, through the whole
/// built-in engine, as `ssh -t` does with system OpenSSH.
/// Issue #335: the tab's forwards start after the shell, over its own connection. One that can't start (the port is
/// taken) is a note and a Failed state; the terminal keeps working and the other forward carries traffic.
#[test]
fn a_tabs_forwards_start_after_the_shell_and_a_failed_one_never_ends_it() {
    use myxterm_sshterm::{ForwardRule, ForwardState, RuleKind};
    use std::io::{Read, Write};
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let echo = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let echo_port = echo.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in echo.incoming().flatten() {
            std::thread::spawn(move || {
                let mut s = s;
                let mut buf = [0u8; 256];
                while let Ok(n) = s.read(&mut buf) {
                    if n == 0 || s.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            });
        }
    });
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let free = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let rule = |port: u16| ForwardRule {
        kind: RuleKind::Local,
        bind: "127.0.0.1".into(),
        port,
        to_host: "127.0.0.1".into(),
        to_port: echo_port,
        label: format!("L {port}"),
    };
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.forwards = vec![rule(taken.local_addr().unwrap().port()), rule(free)];
    let (broker, rx) = UiBroker::new(&t, None, None);
    let log = pane(rx, type_password(CANARY));
    let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    wait_for("both settled", || {
        let f = log.forwards.lock().unwrap();
        f.len() == 2 && f.iter().all(|s| s.state != ForwardState::Starting)
    });
    let f = log.forwards.lock().unwrap().clone();
    assert!(matches!(f[0].state, ForwardState::Failed(_)), "{f:?}");
    assert!(
        matches!(&f[1].state, ForwardState::Listening(myxterm_sshterm::Listening::Local(a)) if a.port() == free),
        "{f:?}"
    );
    assert!(
        matches!(&f[0].state, ForwardState::Failed(e) if e.contains("in use on this computer")),
        "our own words: {f:?}"
    );
    assert!(
        !f.iter().any(|s| s.lan()),
        "loopback forwards are no LAN listener"
    );
    assert!(
        log.notes
            .lock()
            .unwrap()
            .iter()
            .any(|n| n.contains("didn't start")
                && n.contains("unaffected")
                && n.contains("tab menu > Forwards")),
        "{:?}",
        log.notes.lock().unwrap()
    );
    let mut c = std::net::TcpStream::connect(("127.0.0.1", free)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    c.write_all(b"via the tab").unwrap();
    let mut buf = [0u8; 11];
    c.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"via the tab");
    session.write(b"still-here\r".to_vec());
    wait_for("echo", || session_text(&session).contains("still-here"));
    assert!(session.exit_reason().is_none());
    // Closing the tab stops the forward.
    drop(session);
    wait_for("listener gone", || {
        std::net::TcpListener::bind(("127.0.0.1", free)).is_ok()
    });
}

#[test]
fn a_remote_command_replaces_the_login_shell() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.command = Some("sudo -i".into());
    let (broker, rx) = UiBroker::new(&t, None, None);
    let _log = pane(rx, type_password(CANARY));
    let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();

    wait_for("the command ran", || {
        session_text(&session).contains("ran: sudo -i")
    });
    assert_eq!(server.count("exec:sudo -i"), 1, "{:?}", server.events());
    assert_eq!(server.count("pty:xterm-256color:100x30"), 1);
    assert_eq!(server.count("shell"), 0, "no login shell");
    // MCP-001: the key this human connection verified is what an agent grant may pin; a changed key never gets in.
    assert_eq!(
        myxterm_sshterm::seen_keys::get("127.0.0.1", server.port()).map(|k| k.fingerprint()),
        Some(server.host_key.fingerprint())
    );
    // The test server's command exits with status 7: the pane says the command ended, not "the remote shell".
    wait_for("the command's exit", || session.exit_reason().is_some());
    let reason = session.exit_reason().unwrap();
    assert!(
        reason.contains("the remote command exited with status 7"),
        "{reason}"
    );
}

fn just_replaced(t: &Target) -> Target {
    let mut t = t.clone();
    t.replaced = vec![myxterm_ssh::ReplacedHost {
        host: t.hop.host.clone(),
        port: t.hop.port,
    }];
    t
}

/// HOST_KEY_REPLACE_R1 M3, test 10: the first connection after a replace asks for the password (the vault isn't even
/// read), also for a keyboard-interactive question; the next connection sends the stored one.
#[test]
fn the_first_connection_after_a_replace_sends_no_stored_password() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let counting = Arc::new(Counting {
        inner: store,
        reads: AtomicUsize::new(0),
    });
    let first = just_replaced(&t);
    let (broker, rx) = UiBroker::new(&first, Some(plan(&id, None)), Some(counting.clone()));
    let log = pane(rx, type_password(RIGHT));
    drop(connect(&first, broker).unwrap());
    assert_eq!(counting.reads.load(Ordering::SeqCst), 0);
    let cards = log.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(cards[0].contains("trusted just now"), "{cards:?}");

    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(counting.clone()));
    let log = pane(rx, type_password("not used"));
    drop(connect(&t, broker).unwrap());
    assert_eq!(counting.reads.load(Ordering::SeqCst), 1);
    assert!(log.cards().is_empty(), "{:?}", log.cards());
}

/// The app's way to a target: the hosts whose replaced key is still pending are taken at each connection.
fn pending(t: &Target) -> Target {
    let mut t = t.clone();
    t.replaced = myxterm_sshterm::replaced::pending_for(&t);
    t
}

/// Whether a connection to `t` would take its host key as trusted just now.
fn is_pending(t: &Target) -> bool {
    !pending(t).replaced.is_empty()
}

/// [`session_text`] with the banner's wrapped lines joined.
fn unwrapped(s: &Session) -> String {
    session_text(s).replace('\n', "")
}

/// A tab on `t` as the app opens it, once its connection is reported.
fn open_tab(
    t: &Target,
    credential: Option<(&str, Arc<Counting>)>,
) -> (Session, myxterm_sshterm::EngineLink, PaneLog) {
    let link = myxterm_sshterm::EngineLink::default();
    let (plan, vault) = match credential {
        Some((id, v)) => (Some(plan(id, None)), Some(v as Arc<dyn Vault>)),
        None => (None, None),
    };
    let (broker, rx) = UiBroker::new(t, plan, vault);
    let log = pane(rx, type_password(RIGHT));
    let spec = myxterm_sshterm::stream_spec_linked(t, broker, (100, 30), link.clone());
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    wait_for("connected", || *log.connected.lock().unwrap() == 1);
    wait_for("the link", || link.is_up());
    (session, link, log)
}

/// HOST_KEY_REPLACE_R2 MF1: an interceptor lets the first connection in with `none` (no card), drops it and asks the
/// next one for the password. Nobody typed anything for this host yet, so the key still counts as trusted just now:
/// the vault isn't read and the card says why. The same when nobody was at the pane for the first connection. A
/// typed password ends it: the connection after that reads the vault once.
#[test]
fn a_connection_let_in_without_a_card_never_frees_the_stored_password() {
    for nobody_at_pane in [false, true] {
        let open_door = TestServer::start(
            1,
            ServerOpts {
                accept_none: true,
                ..Default::default()
            },
        );
        let port = open_door.port();
        let dir = tempfile::tempdir().unwrap();
        let t = target(&open_door, "alice", known_hosts(dir.path(), &open_door));
        let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
        let counting = Arc::new(Counting {
            inner: store,
            reads: AtomicUsize::new(0),
        });
        let credential = || Some((id.as_str(), counting.clone()));
        assert!(myxterm_sshterm::replaced::note("127.0.0.1", port));

        let mut first = pending(&t);
        first.unattended = nobody_at_pane;
        let (s, _, log) = open_tab(&first, credential());
        assert!(log.cards().is_empty(), "{:?}", log.cards());
        wait_for("the banner", || {
            unwrapped(&s).contains("signed in with none")
        });
        drop(s);
        assert!(is_pending(&t), "nobody answered a card");
        wait_for("the first connection's end", || {
            open_door.count("session:end") == 1
        });
        drop(open_door);

        // The same host, key and port: now it asks for a password.
        let server = TestServer::start(
            1,
            ServerOpts {
                methods: vec![MethodKind::Password],
                password: Some(RIGHT.into()),
                port: Some(port),
                ..Default::default()
            },
        );
        let (s, _, log) = open_tab(&pending(&t), credential());
        wait_for("the banner", || {
            unwrapped(&s).contains("host key replaced just now")
        });
        assert_eq!(counting.reads.load(Ordering::SeqCst), 0);
        let cards = log.cards();
        assert_eq!(cards.len(), 1, "{cards:?}");
        assert!(cards[0].contains("trusted just now"), "{cards:?}");
        drop(s);
        assert!(!is_pending(&t), "the typed password ended it");

        let (s, _, log) = open_tab(&pending(&t), credential());
        assert_eq!(counting.reads.load(Ordering::SeqCst), 1);
        assert!(log.cards().is_empty(), "{:?}", log.cards());
        assert_eq!(server.count("auth:password:alice:ok"), 2);
        drop(s);
    }
}

/// HOST_KEY_REPLACE_R3 N1: a key file's passphrase stays on this machine, so typing it says nothing about the host. An
/// interceptor that accepts the key and then asks for the password still gets nothing: the vault isn't read.
#[test]
fn a_key_files_passphrase_never_frees_the_stored_password() {
    use russh::keys::ssh_key::{Cipher, Kdf};
    const PASS: &str = "correct horse";
    let key = ed25519(35);
    let accepts_key = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(key.public_key().clone()),
            ..Default::default()
        },
    );
    let port = accepts_key.port();
    let dir = tempfile::tempdir().unwrap();
    let locked = key
        .encrypt_with(
            Cipher::Aes256Ctr,
            Kdf::Bcrypt {
                salt: vec![7u8; 16],
                rounds: 4,
            },
            0x1234_5678,
            PASS.as_bytes(),
        )
        .unwrap();
    let mut t = target(&accepts_key, "alice", known_hosts(dir.path(), &accepts_key));
    t.hop.identity_files = vec![support::write_key(dir.path(), "id_locked", &locked)];
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let counting = Arc::new(Counting {
        inner: store,
        reads: AtomicUsize::new(0),
    });
    let sign_in = |t: &Target| {
        let (broker, rx) = UiBroker::new(t, Some(plan(&id, None)), Some(counting.clone()));
        let log = pane(rx, |card| match &card.ask {
            Ask::Ssh(p) if p.kind.tag() == PromptKindTag::KeyPassphrase => {
                Reply::Answer(Answer::Secret(Secret::new(PASS)))
            }
            Ask::Ssh(p) if p.kind == PromptKind::Password => {
                Reply::Answer(Answer::Secret(Secret::new(RIGHT)))
            }
            _ => Reply::Answer(Answer::Cancel),
        });
        let spec = myxterm_sshterm::stream_spec(t, broker, (100, 30));
        let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
        wait_for("connected", || *log.connected.lock().unwrap() == 1);
        (session, log)
    };
    assert!(myxterm_sshterm::replaced::note("127.0.0.1", port));
    let (s, log) = sign_in(&pending(&t));
    let cards = log.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(cards[0].starts_with("passphrase hop0"), "{cards:?}");
    drop(s);
    assert!(is_pending(&t), "nothing was sent to the host");
    wait_for("the first connection's end", || {
        accepts_key.count("session:end") == 1
    });
    drop(accepts_key);

    // The same host, key and port: now it asks for a password.
    let server = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(RIGHT.into()),
            port: Some(port),
            ..Default::default()
        },
    );
    let (s, log) = sign_in(&pending(&t));
    assert_eq!(counting.reads.load(Ordering::SeqCst), 0);
    let cards = log.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(cards[0].starts_with("password hop0"), "{cards:?}");
    assert_eq!(server.count("auth:password:alice:ok"), 1);
    drop(s);
    assert!(!is_pending(&t), "the typed password ended it");
}

/// HOST_KEY_REPLACE_R2 MF1: a card answered for another hop ends nothing for this one, nor does a tab that opens on
/// another tab's connection after the host was replaced again.
#[test]
fn another_hops_card_or_a_shared_tab_never_ends_the_hold() {
    let key = ed25519(33);
    let jump = password_server(RIGHT);
    let server = TestServer::start(
        2,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(key.public_key().clone()),
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let kh = known_hosts(dir.path(), &server);
    let mut text = std::fs::read_to_string(&kh).unwrap();
    text.push_str(&format!(
        "[127.0.0.1]:{} {}\n",
        jump.port(),
        jump.host_key.to_openssh()
    ));
    std::fs::write(&kh, text).unwrap();
    let mut t = target(&server, "alice", kh.clone());
    t.hop.identity_files = vec![support::write_key(dir.path(), "id", &key)];
    t.jumps = vec![Hop::new("127.0.0.1", jump.port(), "ops")];
    assert!(myxterm_sshterm::replaced::note("127.0.0.1", server.port()));
    let (s, _, log) = open_tab(&pending(&t), None);
    assert_eq!(log.cards(), vec!["password hop0 attempt1 | ".to_string()]);
    assert!(is_pending(&t), "the card was the jump host's");
    drop(s);
    myxterm_sshterm::replaced::withdraw("127.0.0.1", server.port());

    let direct = target(&jump, "ops", kh);
    assert!(myxterm_sshterm::replaced::note("127.0.0.1", jump.port()));
    let (_a, link, _) = open_tab(&pending(&direct), None);
    assert!(!is_pending(&direct), "typed for this hop");
    assert!(myxterm_sshterm::replaced::note("127.0.0.1", jump.port()));
    let (_b, _, b_log) = tab_b(&direct, &link);
    wait_for("B connected", || *b_log.connected.lock().unwrap() == 1);
    assert!(is_pending(&direct), "B signed nothing in");
    myxterm_sshterm::replaced::withdraw("127.0.0.1", jump.port());
}

/// HOST_KEY_REPLACE_R2 MF1.3, MF2, F2: signed in with a key, the first connection after a replace runs no remote
/// command, sets up no X11 and starts no remote forward, and says so; the next one does all three although the key
/// still counts as trusted just now for stored passwords. An attempt nobody was there for isn't the first.
#[test]
fn the_first_connection_after_a_replace_does_nothing_by_itself_and_the_next_one_does() {
    use myxterm_sshterm::{ForwardRule, ForwardState, RuleKind};
    let key = ed25519(34);
    let server = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            password: Some(RIGHT.into()),
            accepted_key: Some(key.public_key().clone()),
            remote_forward: true,
            ..Default::default()
        },
    );
    *myxterm_sshterm::TEST_X11.lock().unwrap() = Some(myxterm_ssh::X11Status::Available {
        kind: myxterm_ssh::x11::detect::ServerKind::Unknown,
        display: myxterm_ssh::XDisplay::parse(
            "localhost:77",
            myxterm_ssh::x11::display::Os::current(),
        )
        .unwrap(),
        on_demand: false,
        assumed: true,
    });
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.x11 = Some(myxterm_ssh::X11Mode::Trusted);
    let rule = |kind, port, label: &str| ForwardRule {
        kind,
        bind: "127.0.0.1".into(),
        port,
        to_host: "127.0.0.1".into(),
        to_port: 9,
        label: label.into(),
    };
    t.forwards = vec![
        rule(RuleKind::Remote, 0, "R"),
        rule(RuleKind::Local, 0, "L"),
    ];
    let mut with_key = t.clone();
    with_key.hop.identity_files = vec![support::write_key(dir.path(), "id", &key)];
    let states = |log: &PaneLog| -> Vec<ForwardState> {
        log.forwards
            .lock()
            .unwrap()
            .iter()
            .map(|f| f.state.clone())
            .collect()
    };
    let up = |s: &ForwardState| matches!(s, ForwardState::Listening(_));

    assert!(myxterm_sshterm::replaced::note("127.0.0.1", server.port()));
    for (nobody_at_pane, says) in [(true, "nobody was here"), (false, "Reconnect")] {
        let mut first = pending(&with_key);
        first.unattended = nobody_at_pane;
        let (s, _, log) = open_tab(&first, None);
        wait_for("the local forward", || states(&log).get(1).is_some_and(up));
        assert!(
            matches!(&states(&log)[0], ForwardState::Failed(why) if why.contains("replaced just now")),
            "{:?}",
            states(&log)
        );
        for what in [
            "X11 forwarding wasn't set up",
            "Remote forward R wasn't started",
        ] {
            let notes = log.notes();
            assert!(
                notes.iter().any(|n| n.contains(what) && n.contains(says)),
                "{what}: {notes:?}"
            );
        }
        assert_eq!(server.count("x11-req"), 0, "{:?}", server.events());
        assert_eq!(server.count("tcpip-forward"), 0);
        // The user may still start it: that is an act.
        if !nobody_at_pane {
            let row = log.forwards.lock().unwrap()[0].id;
            let f = log.forwards_full.lock().unwrap().clone().unwrap();
            assert!(f.control.start(row));
            wait_for("the forward started by hand", || up(&states(&log)[0]));
            assert_eq!(server.count("tcpip-forward"), 1);
        }
        drop(s);
    }

    // The next one, still without a card.
    assert!(is_pending(&with_key));
    let (s, _, log) = open_tab(&pending(&with_key), None);
    wait_for("both forwards", || {
        let st = states(&log);
        st.len() == 2 && st.iter().all(up)
    });
    assert_eq!(server.count("x11-req"), 1, "{:?}", server.events());
    assert!(log.cards().is_empty());
    drop(s);

    // A typed password on the first connection of another replace.
    myxterm_sshterm::replaced::withdraw("127.0.0.1", server.port());
    assert!(myxterm_sshterm::replaced::note("127.0.0.1", server.port()));
    let (s, _, log) = open_tab(&pending(&t), None);
    wait_for("both forwards", || {
        let st = states(&log);
        st.len() == 2 && st.iter().all(up)
    });
    assert_eq!(log.cards().len(), 1);
    assert_eq!(server.count("x11-req"), 2, "{:?}", server.events());
    drop(s);
    *myxterm_sshterm::TEST_X11.lock().unwrap() = None;
    myxterm_sshterm::replaced::withdraw("127.0.0.1", server.port());
}

/// HOST_KEY_REPLACE_R2 F4: a tab duplicated on a connection follows what happened there. After a typed password its
/// remote command runs; after a sign-in with a key it doesn't, until the user reconnects.
#[test]
fn a_duplicate_runs_the_remote_command_if_the_password_was_typed_in_the_first_tab() {
    let key = ed25519(35);
    let server = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            password: Some(RIGHT.into()),
            accepted_key: Some(key.public_key().clone()),
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let mut with_key = t.clone();
    with_key.hop.identity_files = vec![support::write_key(dir.path(), "id", &key)];
    for (t, nobody_at_pane, runs) in [(&with_key, false, 0), (&with_key, true, 0), (&t, false, 1)] {
        let mut first = just_replaced(t);
        first.unattended = nobody_at_pane;
        let (_a, link, _) = open_tab(&first, None);
        let mut with_command = t.clone();
        with_command.command = Some("sudo -i".into());
        let (_b, _, log) = tab_b(&with_command, &link);
        wait_for("B connected", || *log.connected.lock().unwrap() == 1);
        assert_eq!(server.count("exec:sudo -i"), runs, "{:?}", server.events());
        if runs == 0 {
            // "Reconnect to run it" only where that is true.
            let says = if nobody_at_pane {
                "nobody was here"
            } else {
                "Reconnect to run it"
            };
            wait_for("the note", || {
                log.notes()
                    .iter()
                    .any(|n| n.contains("wasn't run") && n.contains(says))
            });
        }
    }
}

/// HOST_KEY_REPLACE_R1 M3: signed in with a key (nothing typed in the pane), the session's remote command isn't run on
/// the first connection after a replace; after a typed password, or on the next connection, it is.
#[test]
fn the_first_connection_after_a_replace_runs_no_remote_command_by_itself() {
    let key = ed25519(31);
    let server = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            password: Some(RIGHT.into()),
            accepted_key: Some(key.public_key().clone()),
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.command = Some("sudo -i".into());
    let mut with_key = t.clone();
    with_key.hop.identity_files = vec![support::write_key(dir.path(), "id", &key)];
    let run = |t: &Target| {
        let (broker, rx) = UiBroker::new(t, None, None);
        let log = pane(rx, type_password(RIGHT));
        let spec = myxterm_sshterm::stream_spec(t, broker, (100, 30));
        let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
        wait_for("connected", || *log.connected.lock().unwrap() == 1);
        (session, log)
    };
    let (s, log) = run(&just_replaced(&with_key));
    assert_eq!(server.count("shell"), 1, "{:?}", server.events());
    assert_eq!(server.count("exec:sudo -i"), 0);
    assert!(log.cards().is_empty());
    wait_for("the note", || {
        log.notes().iter().any(|n| n.contains("wasn't run"))
    });
    drop(s);
    let (s, _) = run(&with_key);
    wait_for("the command", || server.count("exec:sudo -i") == 1);
    drop(s);
    let (_s, log) = run(&just_replaced(&t));
    wait_for("the command after a typed password", || {
        server.count("exec:sudo -i") == 2
    });
    assert_eq!(log.cards().len(), 1);
    assert_eq!(server.count("shell"), 1);
}

/// A server that refuses the session's remote command: the pane names the command and how to get the shell back.
#[test]
fn a_refused_remote_command_says_how_to_get_the_shell() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.command = Some("refuse".into());
    let (broker, rx) = UiBroker::new(&t, None, None);
    let _log = pane(rx, type_password(CANARY));
    let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    wait_for("refused", || session.exit_reason().is_some());
    let reason = session.exit_reason().unwrap();
    assert!(
        reason.contains("couldn't run the session's remote command")
            && reason.contains("clear Remote command"),
        "{reason}"
    );
    assert_eq!(server.count("shell"), 0, "no shell fallback");
}

#[test]
fn changed_host_key_is_a_hard_stop_with_nothing_sent() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let other = host_key_of(&ed25519(77));
    std::fs::write(
        &kh,
        format!("[127.0.0.1]:{} {}\n", server.port(), other.to_openssh()),
    )
    .unwrap();
    let t = target(&server, "alice", kh);
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log = pane(rx, type_password(RIGHT));
    let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();

    wait_for("disconnected", || session.exit_reason().is_some());
    let reason = session.exit_reason().unwrap();
    assert!(reason.contains("HOST KEY CHANGED"), "{reason}");
    assert!(
        reason.contains("target alice@127.0.0.1"),
        "names the hop: {reason}"
    );
    wait_for("failure request", || !log.failures().is_empty());
    match &log.failures()[0] {
        Failure::HostKey {
            hop,
            stop:
                HardStop::Changed {
                    expected,
                    algorithm,
                    got,
                    presented,
                    files,
                    ..
                },
        } => {
            assert!(hop.is_target());
            assert_eq!(expected, &other.fingerprint());
            assert_eq!(algorithm, "ssh-ed25519");
            assert_eq!(got, &server.host_key.fingerprint());
            // What a replace needs: the very key of this handshake and the files it was checked against.
            assert_eq!(presented.as_deref(), Some(&server.host_key));
            assert_eq!(files, &t.known_hosts);
        }
        f => panic!("expected a host-key hard stop, got {f:?}"),
    }
    assert!(
        log.cards().is_empty(),
        "no card, no replace path: {:?}",
        log.cards()
    );
    assert!(
        !server.events().iter().any(|e| e.starts_with("auth:")),
        "nothing was sent: {:?}",
        server.events()
    );
    assert!(session_text(&session).contains("Couldn't connect"));
    assert!(
        myxterm_sshterm::seen_keys::get("127.0.0.1", server.port())
            .is_none_or(|k| k.fingerprint() != other.fingerprint()),
        "a refused key is never remembered"
    );
}

#[test]
fn closing_the_pane_while_a_card_waits_cancels_the_connect() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", dir.path().join("empty_known_hosts"));
    let (broker, mut rx) = UiBroker::new(&t, None, None);
    let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    // The first-use host-key card arrives; the pane goes away without answering.
    let card = loop {
        match rx.blocking_recv().expect("request") {
            Request::Card(c) => break c,
            _ => continue,
        }
    };
    assert!(matches!(&card.ask, Ask::Ssh(p) if matches!(p.kind, PromptKind::HostKey { .. })));
    drop(card);
    drop(rx);
    wait_for("cancelled", || session.exit_reason().is_some());
    assert!(!server.events().iter().any(|e| e.starts_with("auth:")));
}

#[test]
fn trust_and_save_appends_the_key_and_the_stored_password_waits_for_the_next_connection() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("ssh").join("known_hosts"); // the directory doesn't exist yet
    let t = target(&server, "alice", kh.clone());
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, Some("alice"));
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, Some("alice"))), Some(store.clone()));
    let log = pane(rx, |card| match &card.ask {
        Ask::Ssh(p) if matches!(p.kind, PromptKind::HostKey { .. }) => Reply::TrustAndSave,
        Ask::Ssh(p) if p.kind == PromptKind::Password => {
            Reply::Answer(Answer::Secret(Secret::new(RIGHT)))
        }
        _ => Reply::Answer(Answer::Cancel),
    });
    let conn = connect(&t, broker).expect("connect");
    drop(conn);
    let cards = log.cards();
    assert_eq!(cards.len(), 2, "{cards:?}");
    assert!(cards[0].starts_with("hostkey hop0"));
    assert!(
        cards[1].starts_with("password hop0 attempt1") && cards[1].contains("trusted just now"),
        "first use: no automatic release (VAULT_SESSION_EDITOR_R1 §3.4): {cards:?}"
    );
    wait_for("saved note", || {
        log.notes()
            .iter()
            .any(|n| n.starts_with("Saved the host key"))
    });
    let saved = KnownHosts::load(&[kh]).unwrap();
    assert_eq!(
        saved.check("127.0.0.1", server.port(), &server.host_key),
        myxterm_ssh::HostKeyCheck::Known
    );

    // Next connection: the key is known now, so the stored password goes out by itself, once.
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, Some("alice"))), Some(store.clone()));
    let log2 = pane(rx, |_| Reply::Answer(Answer::Cancel));
    connect(&t, broker).expect("second connect");
    assert!(log2.cards().is_empty(), "{:?}", log2.cards());
    assert_eq!(server.count("auth:password:alice:ok"), 2);
}

// ---------------------------------------------------------------------------------------------------------------------
// Stored-credential release (release-gate tests).

/// SSH-006: the server's host key with a certificate of authority 50 for `names`, valid for an hour around now unless
/// `expired`; and the `@cert-authority` line that names it.
fn certified_server(pw: &str, names: &[&str], expired: bool) -> (TestServer, String) {
    use russh::keys::ssh_key::certificate::{Builder, CertType};
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let until = if expired { now - 60 } else { now + 3600 };
    let key = ed25519(1).public_key().key_data().clone();
    let mut b = Builder::new(vec![3; 16], key, now - 3600, until).unwrap();
    b.cert_type(CertType::Host).unwrap();
    b.key_id("db1").unwrap();
    for n in names {
        b.valid_principal(*n).unwrap();
    }
    let server = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(pw.into()),
            host_certificates: vec![b.sign(&ed25519(50)).unwrap()],
            ..Default::default()
        },
    );
    let line = format!(
        "@cert-authority 127.0.0.1 {}\n",
        host_key_of(&ed25519(50)).to_openssh()
    );
    (server, line)
}

#[test]
fn a_certified_host_gets_the_stored_password_without_a_card() {
    let (server, line) = certified_server(CANARY, &["127.0.0.1"], false);
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    std::fs::write(&kh, &line).unwrap();
    let t = target(&server, "alice", kh);
    let (store, id) = vault(dir.path(), &["127.0.0.1"], CANARY, Some("alice"));
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, Some("alice"))), Some(store));
    let log = pane(rx, |_| Reply::Answer(Answer::Cancel));
    let conn = connect(&t, broker).expect("connect");
    assert!(log.cards().is_empty(), "{:?}", log.cards());
    assert!(log.notes().is_empty(), "{:?}", log.notes());
    drop(conn);
    // The tab says where the trust came from (SSH_CERTIFICATES_R1 S3).
    let (broker, rx) = UiBroker::new(&t, None, None);
    let _log = pane(rx, type_password(CANARY));
    let spec = myxterm_sshterm::stream_spec(&t, broker, (300, 30));
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    wait_for("the connected line", || {
        unwrapped(&session).contains("certified host")
    });
    let text = unwrapped(&session);
    assert!(
        text.contains("host certificate \"db1\" from the authority SHA256:"),
        "{text}"
    );
    assert!(text.contains("known_hosts line 1"), "{text}");
}

/// SSH_CERTIFICATES_R1 M2, S2: a certificate that a recorded key contradicts, or that names the host only through a
/// pattern, connects; the stored password stays home and the pane says why.
#[test]
fn a_certificate_that_proves_less_never_releases_the_stored_password() {
    for (names, recorded, why) in [
        (
            &["127.0.0.1"][..],
            true,
            "known_hosts line 2 records another key",
        ),
        (
            &["127.0.0.*"][..],
            false,
            "names this host only through a pattern",
        ),
    ] {
        let (server, mut line) = certified_server(RIGHT, names, false);
        if recorded {
            line += &format!(
                "[127.0.0.1]:{} {}\n",
                server.port(),
                host_key_of(&ed25519(9)).to_openssh()
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let kh = dir.path().join("known_hosts");
        std::fs::write(&kh, &line).unwrap();
        let t = target(&server, "alice", kh);
        let (store, id) = vault(dir.path(), &["127.0.0.1"], CANARY, Some("alice"));
        let (broker, rx) = UiBroker::new(&t, Some(plan(&id, Some("alice"))), Some(store.clone()));
        let log = pane(rx, type_password(RIGHT));
        let conn = connect(&t, broker.clone()).expect("connect");
        broker.connected(&conn);
        let cards = log.cards();
        assert_eq!(cards.len(), 1, "{cards:?}");
        assert!(
            cards[0].starts_with("password") && cards[0].contains(why),
            "{cards:?}"
        );
        wait_for("the note", || {
            log.notes()
                .iter()
                .any(|n| n.contains(why) && n.contains("known_hosts line 1"))
        });
        assert!(!log.everything().contains(CANARY));
        assert_eq!(server.count("auth:password:alice:bad"), 0, "never sent");
        assert!(
            myxterm_sshterm::seen_keys::get("127.0.0.1", server.port()).is_none(),
            "no pin for an AI agent"
        );
    }
}

/// M6: "Trust and save" can't be answered into known_hosts for the key of a failed certificate, whatever the pane says;
/// without a certificate it can.
#[test]
fn the_key_of_a_failed_certificate_is_never_saved() {
    for (expired, saved) in [(true, false), (false, true)] {
        let (server, line) = match expired {
            true => certified_server(RIGHT, &["127.0.0.1"], true),
            false => (
                password_server(RIGHT),
                certified_server(RIGHT, &["x"], false).1,
            ),
        };
        let dir = tempfile::tempdir().unwrap();
        let kh = dir.path().join("known_hosts");
        std::fs::write(&kh, &line).unwrap();
        let t = target(&server, "alice", kh.clone());
        let (broker, rx) = UiBroker::new(&t, None, None);
        let log = pane(rx, |card| match &card.ask {
            Ask::Ssh(p) if matches!(p.kind, PromptKind::HostKey { .. }) => Reply::TrustAndSave,
            _ => Reply::Answer(Answer::Secret(Secret::new(RIGHT))),
        });
        connect(&t, broker).expect("connect");
        assert_eq!(log.cards().len(), 2);
        if saved {
            wait_for("saved", || std::fs::read_to_string(&kh).unwrap() != line);
        } else {
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(std::fs::read_to_string(&kh).unwrap(), line);
        }
    }
}

/// S12: nobody there and the host's certificate has expired: needs you, nothing shown, nothing sent.
#[test]
fn unattended_an_expired_host_certificate_needs_the_user() {
    let (server, line) = certified_server(CANARY, &["127.0.0.1"], true);
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    std::fs::write(&kh, &line).unwrap();
    let t = target(&server, "alice", kh);
    let (store, id) = vault(dir.path(), &["127.0.0.1"], CANARY, Some("alice"));
    let (broker, rx) = UiBroker::unattended(
        &t,
        SignIn {
            target: Some(plan(&id, Some("alice"))),
            ..Default::default()
        },
        Some(store),
    );
    let log = pane(rx, type_password(CANARY));
    connect(&t, broker).unwrap_err();
    assert!(log.cards().is_empty());
    assert_eq!(server.count("auth:"), 0);
}

#[test]
fn stored_password_is_released_once_without_a_card() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], CANARY, Some("alice"));
    let counting = Arc::new(Counting {
        inner: store,
        reads: AtomicUsize::new(0),
    });
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, Some("alice"))), Some(counting.clone()));
    let log = pane(rx, |_| Reply::Answer(Answer::Cancel));
    let conn = connect(&t, broker.clone()).expect("connect");
    assert!(log.cards().is_empty(), "{:?}", log.cards());
    assert_eq!(counting.reads.load(Ordering::SeqCst), 1);
    assert_eq!(server.count("auth:password:alice:ok"), 1);
    assert_eq!(server.count("auth:password"), 1);
    drop(conn);
    // Nothing the pane, Debug output or the server log shows contains the secret.
    assert!(!log.everything().contains(CANARY));
    assert!(!format!("{broker:?}").contains(CANARY));
    assert!(!server.events().join("\n").contains(CANARY));
}

/// Issue #327 (Fable M4/M5): an unattended attempt (automatic reconnect) never shows a card, never reads the vault
/// and never sends a password, even with a stored credential planned. The pane is told the sign-in needs a person.
#[test]
fn unattended_shows_nothing_and_releases_nothing() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.unattended = true;
    let (store, id) = vault(dir.path(), &["127.0.0.1"], CANARY, Some("alice"));
    let counting = Arc::new(Counting {
        inner: store,
        reads: AtomicUsize::new(0),
    });
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, Some("alice"))), Some(counting.clone()));
    let log = pane(rx, type_password(CANARY));
    let err = connect(&t, broker).unwrap_err();
    assert_eq!(err.kind(), myxterm_ssh::ErrorKind::Auth, "{err}");
    assert!(log.cards().is_empty(), "{:?}", log.cards());
    assert_eq!(
        counting.reads.load(Ordering::SeqCst),
        0,
        "the vault is never read"
    );
    assert_eq!(server.count("auth:password"), 0, "{:?}", server.events());
    assert!(!log.everything().contains(CANARY));
}

/// Issue #327 (Fable M4): an unattended attempt to a host whose key is not known stops before anything is sent and
/// says so with `NeedsUser(HostKey)`; no card is shown.
#[test]
fn unattended_unknown_host_key_needs_the_user() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", dir.path().join("empty_known_hosts"));
    t.unattended = true;
    let (broker, rx) = UiBroker::new(&t, None, None);
    let log = pane(rx, type_password(CANARY));
    let err = connect(&t, broker).unwrap_err();
    assert_eq!(err.kind(), myxterm_ssh::ErrorKind::Cancelled, "{err}");
    // The pane reads its queue on its own thread: progress lines may arrive first, so wait for the one that matters.
    wait_for("the pane is told", || {
        log.debug
            .lock()
            .unwrap()
            .iter()
            .any(|d| d == "NeedsUser(HostKey)")
    });
    assert!(log.cards().is_empty(), "{:?}", log.cards());
    assert!(
        !server.events().iter().any(|e| e.starts_with("auth:")),
        "{:?}",
        server.events()
    );
}

#[test]
fn rejected_release_is_marked_never_resent_and_falls_back_to_the_card() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], CANARY, None);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log = pane(rx, type_password(RIGHT));
    connect(&t, broker).expect("manual password after the rejected one");

    assert_eq!(
        server.count("auth:password:alice:bad"),
        1,
        "stored password sent once"
    );
    assert_eq!(server.count("auth:password:alice:ok"), 1);
    assert!(store.lock().unwrap().is_rejected(&id), "marked rejected");
    let cards = log.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(cards[0].starts_with("password hop0 attempt2"));
    // The card names the refusal plainly and offers to update that same credential (ticked: not PROD).
    assert!(
        cards[0].contains("The saved password for alice was refused. Type the new password.")
            && cards[0].ends_with("| update:lab-root:true"),
        "{cards:?}"
    );
    assert!(
        log.notes()
            .iter()
            .any(|n| n == "Stored password for \"lab-root\" was rejected; enter it manually or update it in Credentials."),
        "{:?}",
        log.notes()
    );

    // Another connection: the rejected credential is not sent again.
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log2 = pane(rx, type_password(RIGHT));
    connect(&t, broker).expect("second connect");
    assert_eq!(server.count("auth:password:alice:bad"), 1, "never re-sent");
    let cards = log2.cards();
    assert_eq!(cards.len(), 1);
    assert!(
        cards[0].starts_with("password hop0 attempt1")
            && cards[0].contains("was refused")
            && cards[0].ends_with("| update:lab-root:true"),
        "{cards:?}"
    );
    // Answered without the box: the old secret stays, still marked; nothing new was created.
    {
        let s = store.lock().unwrap();
        assert!(s.is_rejected(&id));
        assert_eq!(s.list().len(), 1);
    }
    for l in [&log, &log2] {
        assert!(!l.everything().contains(CANARY));
    }
    assert!(!server.events().join("\n").contains(CANARY));
}

/// The password was changed on the server: the stored one is refused once, the user types the new one with "Update the
/// saved password" ticked, and after the sign-in the same credential holds it. The next connect sends it by itself.
#[test]
fn a_refused_saved_password_is_updated_in_place_and_used_next_time() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], CANARY, None);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log = pane(rx, |card: &Card| match &card.ask {
        Ask::Ssh(p) if p.kind == PromptKind::Password => {
            assert!(
                matches!(card.remember, RememberOffer::Update { ticked: true, .. }),
                "{:?}",
                card.remember
            );
            Reply::AnswerAndRemember(Answer::Secret(Secret::new(RIGHT)))
        }
        _ => Reply::Answer(Answer::Cancel),
    });
    let conn = connect(&t, broker).expect("typed new password");
    wait_for("update note", || {
        log.notes()
            .iter()
            .any(|n| n.contains("Saved password updated"))
    });
    assert!(
        log.remembered().is_empty(),
        "no new credential is offered or made"
    );
    {
        let s = store.lock().unwrap();
        assert_eq!(s.list().len(), 1, "no duplicate credential");
        assert!(!s.is_rejected(&id), "rejected mark cleared");
    }
    drop(conn);

    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log2 = pane(rx, |_| Reply::Answer(Answer::Cancel));
    connect(&t, broker).expect("the updated password signs in by itself");
    assert!(log2.cards().is_empty(), "{:?}", log2.cards());
    assert_eq!(server.count("auth:password:alice:ok"), 2);
    assert_eq!(server.count("auth:password:alice:bad"), 1);
    for l in [&log, &log2] {
        assert!(!l.everything().contains(CANARY) && !l.everything().contains(RIGHT));
    }
}

/// GHSA-46cm-f6wh-mw2h: the plan was made before the record could be read, so only the vault knows whose login it is.
#[test]
fn a_login_for_another_user_is_refused_by_its_record() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], CANARY, Some("bob"));
    // Refused earlier: still not an offer to put alice's password under bob's name.
    store.lock().unwrap().mark_rejected(&id);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log = pane(rx, |card: &Card| {
        assert!(
            !matches!(card.remember, RememberOffer::Update { .. }),
            "{:?}",
            card.remember
        );
        type_password(RIGHT)(card)
    });
    connect(&t, broker).expect("typed");
    assert!(
        log.cards()[0].contains("is for user bob"),
        "{:?}",
        log.cards()
    );
    assert_eq!(server.count("auth:password"), 1, "only the typed one");
    assert!(!log.everything().contains(CANARY));
}

/// GHSA-46cm-f6wh-mw2h: the session was edited after the sign-in began. "Change password" keeps the login's id, so it may
/// hold the new server's password by now.
#[test]
fn a_session_edited_during_its_sign_in_sends_and_saves_nothing() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], CANARY, None);
    let moved = CredentialPlan {
        still: myxterm_sshterm::broker::Still::new(|| false),
        ..plan(&id, None)
    };
    let (broker, rx) = UiBroker::new(&t, Some(moved), Some(store.clone()));
    let log = pane(rx, type_password(RIGHT));
    connect(&t, broker).expect("typed");
    assert!(
        log.cards()[0].contains("the saved session was changed"),
        "{:?}",
        log.cards()
    );
    assert_eq!(server.count("auth:password"), 1, "only the typed one");

    // Edited while the server was checking the saved password: its refusal is not about the login as it is now, and the
    // typed password doesn't replace that.
    let asked = AtomicUsize::new(0);
    let edited = CredentialPlan {
        still: myxterm_sshterm::broker::Still::new(move || {
            asked.fetch_add(1, Ordering::SeqCst) == 0
        }),
        ..plan(&id, None)
    };
    let (broker, rx) = UiBroker::new(&t, Some(edited), Some(store.clone()));
    let log = pane(rx, |card: &Card| match &card.ask {
        Ask::Ssh(p) if p.kind == PromptKind::Password => {
            Reply::AnswerAndRemember(Answer::Secret(Secret::new(RIGHT)))
        }
        _ => Reply::Answer(Answer::Cancel),
    });
    connect(&t, broker).expect("typed after the refusal");
    assert_eq!(server.count("auth:password:alice:bad"), 1);
    wait_for("the note", || {
        log.notes().iter().any(|n| n.contains("wasn't replaced"))
    });
    let store = store.lock().unwrap();
    assert!(!store.is_rejected(&id));
    let kept = store.release_for_host(&id, "127.0.0.1").unwrap();
    assert_eq!(kept.secret.expose(), CANARY.as_bytes());
}

/// GHSA-46cm-f6wh-mw2h: two jump hosts on two networks with one address. Only the first has a login.
#[test]
fn a_second_jump_host_with_the_same_address_gets_no_login_of_the_first() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    for _ in 0..2 {
        t.jumps.push(Hop::new("127.0.0.1", server.port(), "jumper"));
    }
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, Some("jumper"));
    let sign_in = SignIn {
        jumps: vec![JumpCredential {
            hop: 0,
            host: "127.0.0.1".into(),
            port: server.port(),
            user: "jumper".into(),
            plan: plan(&id, Some("jumper")),
            prod: false,
        }],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(store));
    let log = pane(rx, type_password(RIGHT));
    connect(&t, broker).expect("two jump hosts");
    let cards = log.cards();
    assert_eq!(cards.len(), 2, "{cards:?}");
    assert!(cards[0].starts_with("password hop1"), "{cards:?}");
    assert!(cards[1].starts_with("password hop2"), "{cards:?}");
}

#[test]
fn jump_hop_never_gets_the_stored_password() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    // The jump host is the same server (it forwards direct-tcpip to itself), and the credential's scope covers it.
    t.jumps.push(Hop::new("127.0.0.1", server.port(), "jumper"));
    let (store, id) = vault(dir.path(), &["*"], RIGHT, None);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log = pane(rx, type_password(RIGHT));
    connect(&t, broker).expect("connect through the jump host");
    let cards = log.cards();
    assert_eq!(
        cards.len(),
        1,
        "only the jump hop's prompt is a card: {cards:?}"
    );
    assert!(cards[0].starts_with("password hop0 attempt1"));
    assert!(cards[0].contains("never sent to a jump host"));
    assert_eq!(server.count("auth:password:jumper:ok"), 1);
    assert_eq!(
        server.count("auth:password:alice:ok"),
        1,
        "the target got the release"
    );
    assert_eq!(server.count("auth:password"), 2);
}

fn kbd_server(rounds: &[(&str, &str)], per_round: usize) -> TestServer {
    TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::KeyboardInteractive],
            kbd_rounds: rounds
                .iter()
                .map(|(q, a)| (q.to_string(), a.to_string()))
                .collect(),
            kbd_prompts_per_round: per_round,
            ..Default::default()
        },
    )
}

fn kbd_answer(answers: &'static [&'static str]) -> impl FnMut(&Card) -> Reply + Send + 'static {
    let mut i = 0;
    move |card| match &card.ask {
        Ask::Ssh(p) if matches!(p.kind, PromptKind::KeyboardInteractive { .. }) => {
            let n = match &p.kind {
                PromptKind::KeyboardInteractive { prompts, .. } => prompts.len(),
                _ => 0,
            };
            let a = answers.get(i).copied().unwrap_or("");
            i += 1;
            Reply::Answer(Answer::Responses((0..n).map(|_| Secret::new(a)).collect()))
        }
        _ => Reply::Answer(Answer::Cancel),
    }
}

#[test]
fn keyboard_interactive_single_secret_question_gets_the_hosts_own_password_once() {
    let server = kbd_server(&[("Password: ", RIGHT)], 1);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let counting = Arc::new(Counting {
        inner: store,
        reads: AtomicUsize::new(0),
    });
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(counting.clone()));
    let log = pane(rx, |_| Reply::Answer(Answer::Cancel));
    connect(&t, broker).expect("kbd with the stored password");
    assert_eq!(counting.reads.load(Ordering::SeqCst), 1);
    assert!(log.cards().is_empty(), "{:?}", log.cards());
    assert_eq!(server.count("kbd:round0:ok"), 1);
}

#[test]
fn keyboard_interactive_multi_question_rounds_never_get_the_stored_password() {
    // Two questions in one round (password + code): the vault is never read, the card asks both.
    let server = kbd_server(&[("Password: ", RIGHT)], 2);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let counting = Arc::new(Counting {
        inner: store,
        reads: AtomicUsize::new(0),
    });
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(counting.clone()));
    let log = pane(rx, kbd_answer(&[RIGHT]));
    connect(&t, broker).expect("kbd");
    assert_eq!(
        counting.reads.load(Ordering::SeqCst),
        0,
        "the vault was never read"
    );
    assert_eq!(log.cards().len(), 1);
    assert!(log.cards()[0].starts_with("kbd hop0"));
}

#[test]
fn keyboard_interactive_second_round_is_never_answered_with_the_stored_password() {
    // Round 0 "Password:" gets the stored password; round 1 (a one-time code) is a card, never the stored secret.
    let server = kbd_server(&[("Password: ", RIGHT), ("Code: ", "424242")], 1);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log = pane(rx, kbd_answer(&["424242"]));
    connect(&t, broker).expect("password + code");
    let cards = log.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(cards[0].starts_with("kbd hop0 attempt1"));
    assert!(
        !cards[0].contains("remember:"),
        "a code is never offered for remembering: {cards:?}"
    );
    assert_eq!(server.count("kbd:round0:ok"), 1);
    assert_eq!(server.count("kbd:round1:ok"), 1);
    assert!(!store.lock().unwrap().is_rejected(&id));
}

// ---------------------------------------------------------------------------------------------------------------------
// "Remember this password" (VAULT_R1 §5): stored only after the hop signed in, scoped to exactly that host.

fn empty_vault(dir: &Path) -> Arc<Store> {
    Arc::new(Mutex::new(
        CredentialStore::load(dir.join("credentials.toml"), MemoryStore::new()).unwrap(),
    ))
}

fn slot(server: &TestServer, user: &str, session: &str) -> RememberSlot {
    RememberSlot {
        hop: 0,
        host: "127.0.0.1".into(),
        port: server.port(),
        user: user.into(),
        session: session.into(),
        made_for: "there".into(),
        target: true,
    }
}

fn remember_password(pw: &'static str) -> impl FnMut(&Card) -> Reply + Send + 'static {
    move |card| match &card.ask {
        Ask::Ssh(p) if p.kind == PromptKind::Password => {
            assert!(
                matches!(card.remember, RememberOffer::Offered { .. }),
                "offered: {:?}",
                card.remember
            );
            Reply::AnswerAndRemember(Answer::Secret(Secret::new(pw)))
        }
        _ => Reply::Answer(Answer::Cancel),
    }
}

fn wait_remembered(log: &PaneLog) -> Remembered {
    wait_for("remembered", || !log.remembered().is_empty());
    log.remembered()[0].clone()
}

#[test]
fn remembered_password_is_stored_after_success_scoped_to_the_host_and_used_next_time() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let store = empty_vault(dir.path());
    let sign_in = SignIn {
        remember: vec![slot(&server, "alice", "sess-1")],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(store.clone()));
    let log = pane(rx, remember_password(CANARY));
    let conn = connect(&t, broker).expect("typed password");
    let (hop, session, id, label) = wait_remembered(&log);
    assert_eq!((hop, session.as_str()), (0, "sess-1"));
    assert_eq!(label, format!("alice@127.0.0.1:{}", server.port()));
    assert!(
        log.notes()
            .iter()
            .any(|n| n.contains("Password saved as credential")),
        "{:?}",
        log.notes()
    );
    {
        let s = store.lock().unwrap();
        let c = s.details(&id).unwrap();
        assert_eq!(c.hosts, vec!["127.0.0.1".to_string()], "exactly that host");
        assert_eq!(c.username.as_deref(), Some("alice"));
        assert!(!c.allow_unencrypted);
        assert!(!s.allows_host(&id, "127.0.0.2").unwrap());
        // The index file never holds the secret.
        let text = std::fs::read_to_string(dir.path().join("credentials.toml")).unwrap();
        assert!(!text.contains(CANARY));
    }
    drop(conn);
    assert!(!log.everything().contains(CANARY));

    // Next connect: the session now carries the credential; it is sent by itself, no card.
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, Some("alice"))), Some(store.clone()));
    let log2 = pane(rx, |_| Reply::Answer(Answer::Cancel));
    connect(&t, broker).expect("stored password");
    assert!(log2.cards().is_empty(), "{:?}", log2.cards());
    assert_eq!(server.count("auth:password:alice:ok"), 2);
}

#[test]
fn a_rejected_typed_password_is_never_remembered() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let store = empty_vault(dir.path());
    let sign_in = SignIn {
        remember: vec![slot(&server, "alice", "sess-1")],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(store.clone()));
    // Attempt 1: a wrong password with "Remember" ticked; attempt 2: the right one without.
    let log = pane(rx, |card| match &card.ask {
        Ask::Ssh(p) if p.kind == PromptKind::Password && p.attempt == 1 => {
            Reply::AnswerAndRemember(Answer::Secret(Secret::new(CANARY)))
        }
        Ask::Ssh(p) if p.kind == PromptKind::Password => {
            Reply::Answer(Answer::Secret(Secret::new(RIGHT)))
        }
        _ => Reply::Answer(Answer::Cancel),
    });
    connect(&t, broker).expect("second attempt");
    std::thread::sleep(Duration::from_millis(200));
    assert!(log.remembered().is_empty());
    assert!(store.lock().unwrap().list().is_empty(), "nothing stored");
    assert_eq!(server.count("auth:password:alice:bad"), 1);
    assert_eq!(server.count("auth:password:alice:ok"), 1);
}

#[test]
fn a_failed_sign_in_remembers_nothing() {
    // The server rejects the password and the next card is cancelled: the connection fails.
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let store = empty_vault(dir.path());
    let sign_in = SignIn {
        remember: vec![slot(&server, "alice", "sess-1")],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(store.clone()));
    let log = pane(rx, |card| match &card.ask {
        Ask::Ssh(p) if p.kind == PromptKind::Password && p.attempt == 1 => {
            Reply::AnswerAndRemember(Answer::Secret(Secret::new(CANARY)))
        }
        _ => Reply::Answer(Answer::Cancel),
    });
    assert!(connect(&t, broker).is_err());
    std::thread::sleep(Duration::from_millis(200));
    assert!(log.remembered().is_empty());
    assert!(store.lock().unwrap().list().is_empty());
}

#[test]
fn without_a_saved_session_the_card_says_why_it_cant_remember() {
    says_why_not(false, "no-remember:Save this connection as a session");
}

/// BUG-272: it told the user to save a session that was saved.
#[test]
fn a_session_that_asks_on_every_connect_isnt_told_to_be_saved() {
    says_why_not(
        true,
        "no-remember:This session asks for its credentials on every connect",
    );
}

fn says_why_not(asks: bool, why: &str) {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let store = empty_vault(dir.path());
    let sign_in = SignIn {
        asks,
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(store.clone()));
    let log = pane(rx, |card| match &card.ask {
        // Even a pane that sends "remember" stores nothing when it wasn't offered.
        Ask::Ssh(p) if p.kind == PromptKind::Password => {
            Reply::AnswerAndRemember(Answer::Secret(Secret::new(RIGHT)))
        }
        _ => Reply::Answer(Answer::Cancel),
    });
    connect(&t, broker).expect("typed");
    std::thread::sleep(Duration::from_millis(200));
    let cards = log.cards();
    assert!(cards[0].contains(why), "{cards:?}");
    assert!(log.remembered().is_empty());
    assert!(store.lock().unwrap().list().is_empty());
}

#[test]
fn keyboard_interactive_one_secret_question_is_remembered() {
    let server = kbd_server(&[("Password: ", CANARY)], 1);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let store = empty_vault(dir.path());
    let sign_in = SignIn {
        remember: vec![slot(&server, "alice", "sess-k")],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(store.clone()));
    let log = pane(rx, |card| match &card.ask {
        Ask::Ssh(p) if matches!(p.kind, PromptKind::KeyboardInteractive { .. }) => {
            assert!(matches!(card.remember, RememberOffer::Offered { .. }));
            Reply::AnswerAndRemember(Answer::Responses(vec![Secret::new(CANARY)]))
        }
        _ => Reply::Answer(Answer::Cancel),
    });
    connect(&t, broker).expect("kbd");
    let (_, session, id, _) = wait_remembered(&log);
    assert_eq!(session, "sess-k");
    let s = store.lock().unwrap();
    assert_eq!(
        s.release_for_host(&id, "127.0.0.1")
            .unwrap()
            .secret
            .expose(),
        CANARY.as_bytes()
    );
}

#[test]
fn a_second_keyboard_interactive_answer_is_never_remembered() {
    // Password then a one-time code: the password card offers "Remember", the code card doesn't, and because a
    // second question followed, nothing is stored at all (VAULT_R1 §5: only when there was exactly one question).
    let server = kbd_server(&[("Password: ", RIGHT), ("Code: ", "424242")], 1);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let store = empty_vault(dir.path());
    let sign_in = SignIn {
        remember: vec![slot(&server, "alice", "sess-k")],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(store.clone()));
    let mut round = 0;
    let log = pane(rx, move |card| match &card.ask {
        Ask::Ssh(p) if matches!(p.kind, PromptKind::KeyboardInteractive { .. }) => {
            round += 1;
            let a = if round == 1 { RIGHT } else { "424242" };
            Reply::AnswerAndRemember(Answer::Responses(vec![Secret::new(a)]))
        }
        _ => Reply::Answer(Answer::Cancel),
    });
    connect(&t, broker).expect("password + code");
    std::thread::sleep(Duration::from_millis(200));
    let cards = log.cards();
    assert_eq!(cards.len(), 2, "{cards:?}");
    assert!(cards[0].contains("remember:"));
    assert!(!cards[1].contains("remember:"), "{cards:?}");
    assert!(log.remembered().is_empty());
    assert!(store.lock().unwrap().list().is_empty());
}

#[test]
fn a_multi_question_round_offers_no_remember() {
    let server = kbd_server(&[("Password: ", RIGHT)], 2);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let store = empty_vault(dir.path());
    let sign_in = SignIn {
        remember: vec![slot(&server, "alice", "sess-k")],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(store.clone()));
    let log = pane(rx, kbd_answer(&[RIGHT]));
    connect(&t, broker).expect("kbd");
    assert!(!log.cards()[0].contains("remember"), "{:?}", log.cards());
}

// ---------------------------------------------------------------------------------------------------------------------
// Jump hosts: each hop its own credential.

#[test]
fn each_hop_signs_in_with_its_own_credential_through_a_jump_host() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.jumps.push(Hop::new("127.0.0.1", server.port(), "jumper"));
    let mut store =
        CredentialStore::load(dir.path().join("credentials.toml"), MemoryStore::new()).unwrap();
    let mut add = |user: &str| {
        let mut c = Credential::new(user, Kind::Password);
        c.username = Some(user.into());
        c.hosts = vec!["127.0.0.1".into()];
        store.add(c, &VaultSecret::from(RIGHT.to_string())).unwrap()
    };
    let (jump_id, target_id) = (add("jumper"), add("alice"));
    let store = Arc::new(Mutex::new(store));
    let counting = Arc::new(Counting {
        inner: store,
        reads: AtomicUsize::new(0),
    });
    let sign_in = SignIn {
        target: Some(plan(&target_id, Some("alice"))),
        jumps: vec![JumpCredential {
            host: "127.0.0.1".into(),
            hop: 0,
            port: server.port(),
            user: "jumper".into(),
            plan: CredentialPlan {
                still: Default::default(),
                label: "jumper".into(),
                ..plan(&jump_id, Some("jumper"))
            },
            prod: false,
        }],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(counting.clone()));
    let log = pane(rx, |_| Reply::Answer(Answer::Cancel));
    connect(&t, broker).expect("both hops from the vault");
    assert!(log.cards().is_empty(), "{:?}", log.cards());
    assert_eq!(
        counting.reads.load(Ordering::SeqCst),
        2,
        "one release per hop"
    );
    assert_eq!(server.count("auth:password:jumper:ok"), 1);
    assert_eq!(server.count("auth:password:alice:ok"), 1);
    assert_eq!(server.count("auth:password"), 2);
}

#[test]
fn a_jump_hosts_password_is_remembered_for_its_own_session() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.jumps.push(Hop::new("127.0.0.1", server.port(), "jumper"));
    let store = empty_vault(dir.path());
    let sign_in = SignIn {
        remember: vec![
            // The target's own slot with this very address (another network): never the jump hop's.
            RememberSlot {
                hop: 1,
                ..slot(&server, "jumper", "target-session")
            },
            RememberSlot {
                target: false,
                ..slot(&server, "jumper", "jump-session")
            },
        ],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(store.clone()));
    let log = pane(rx, |card| match &card.ask {
        Ask::Ssh(p) if p.kind == PromptKind::Password && !p.hop.is_target() => {
            Reply::AnswerAndRemember(Answer::Secret(Secret::new(RIGHT)))
        }
        Ask::Ssh(p) if p.kind == PromptKind::Password => {
            // The target has no saved session here: no checkbox, and a "remember" reply is ignored.
            assert!(
                matches!(card.remember, RememberOffer::Unavailable(_)),
                "{:?}",
                card.remember
            );
            Reply::AnswerAndRemember(Answer::Secret(Secret::new(RIGHT)))
        }
        _ => Reply::Answer(Answer::Cancel),
    });
    connect(&t, broker).expect("typed on both hops");
    let (hop, session, id, _) = wait_remembered(&log);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(log.remembered().len(), 1, "only the jump hop");
    assert_eq!((hop, session.as_str()), (0, "jump-session"));
    let c = store.lock().unwrap().details(&id).unwrap();
    assert_eq!(c.username.as_deref(), Some("jumper"));
    assert_eq!(c.hosts, vec!["127.0.0.1".to_string()]);
}

#[test]
fn prod_sessions_never_get_an_any_host_credential() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    // No host list = any host.
    let (store, id) = vault(dir.path(), &[], RIGHT, None);
    let sign_in = |prod| SignIn {
        target: Some(plan(&id, None)),
        prod,
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in(true), Some(store.clone()));
    let log = pane(rx, type_password(RIGHT));
    connect(&t, broker).expect("typed");
    let cards = log.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(
        cards[0].contains("isn't sent to a PROD session"),
        "{cards:?}"
    );
    assert_eq!(server.count("auth:password:alice:ok"), 1);
    // The same credential on a non-PROD session is released.
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in(false), Some(store.clone()));
    let log = pane(rx, |_| Reply::Answer(Answer::Cancel));
    connect(&t, broker).expect("released");
    assert!(log.cards().is_empty());
}

#[test]
fn scope_mismatch_releases_nothing() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["other.example"], CANARY, None);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store));
    let log = pane(rx, type_password(CANARY));
    connect(&t, broker).expect("manual");
    let cards = log.cards();
    assert_eq!(cards.len(), 1);
    assert!(
        cards[0].contains("isn't allowed for 127.0.0.1"),
        "{cards:?}"
    );
    assert_eq!(server.count("auth:password"), 1, "only the typed password");
    assert!(!log.everything().contains(CANARY));
}

#[test]
fn credential_for_another_user_is_not_released() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, Some("bob"));
    let counting = Arc::new(Counting {
        inner: store,
        reads: AtomicUsize::new(0),
    });
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, Some("bob"))), Some(counting.clone()));
    let log = pane(rx, type_password(RIGHT));
    connect(&t, broker).expect("manual");
    assert_eq!(counting.reads.load(Ordering::SeqCst), 0);
    assert!(
        log.cards()[0].contains("is for user bob"),
        "{:?}",
        log.cards()
    );
}

#[test]
fn external_source_is_not_fetched_at_sign_in() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let counting = Arc::new(Counting {
        inner: store,
        reads: AtomicUsize::new(0),
    });
    let mut p = plan(&id, None);
    p.external = Some(myxterm_vault::ProviderKind::KeePassXc);
    let (broker, rx) = UiBroker::new(&t, Some(p), Some(counting.clone()));
    let log = pane(rx, type_password(RIGHT));
    connect(&t, broker).expect("manual");
    assert_eq!(counting.reads.load(Ordering::SeqCst), 0);
    let cards = log.cards();
    assert!(
        cards[0].contains("comes from KeePassXC; using it at sign-in is not enabled yet"),
        "{cards:?}"
    );
}

#[test]
fn presence_confirmation_gates_the_release() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    for (confirm, expect_cards) in [(true, 1usize), (false, 2)] {
        let mut p = plan(&id, None);
        p.require_presence = true;
        let (broker, rx) = UiBroker::new(&t, Some(p), Some(store.clone()));
        let log = pane(rx, move |card| match &card.ask {
            Ask::ConfirmRelease { .. } => Reply::Confirm(confirm),
            Ask::Ssh(p) if p.kind == PromptKind::Password => {
                Reply::Answer(Answer::Secret(Secret::new(RIGHT)))
            }
            _ => Reply::Answer(Answer::Cancel),
        });
        connect(&t, broker).expect("connect");
        let cards = log.cards();
        assert_eq!(cards.len(), expect_cards, "{cards:?}");
        assert!(cards[0].starts_with("confirm hop0"));
    }
    assert_eq!(server.count("auth:password:alice:ok"), 2);
}

/// VAULT-103: an imported password is sent only after a Yes, until a server accepted it; a refused one stays that way.
#[test]
fn an_imported_password_asks_until_a_server_accepted_it() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, _) = vault(dir.path(), &["elsewhere.lab"], CANARY, None);
    let import = |secret: &str| {
        let mut c = myxterm_vault::Credential::new("from MobaXterm", myxterm_vault::Kind::Password);
        c.hosts = vec!["127.0.0.1".into()];
        let list = [(c, myxterm_vault::Secret::from_slice(secret.as_bytes()))];
        let (ids, failed) = store.lock().unwrap().add_import("i-1", &list).unwrap();
        assert!(failed.is_none());
        ids[0].clone()
    };
    let waits = |id: &str| store.lock().unwrap().get(id).unwrap().imported.is_some();
    // Signs in with `id`; `asks`: the plan says that the card has to come.
    let sign_in = |id: &str, asks: bool| {
        let mut p = plan(id, None);
        p.require_presence = asks;
        let (broker, rx) = UiBroker::new(&t, Some(p), Some(store.clone()));
        let log = pane(rx, |card| match &card.ask {
            Ask::ConfirmRelease { .. } => Reply::Confirm(true),
            Ask::Ssh(p) if p.kind == PromptKind::Password => {
                Reply::Answer(Answer::Secret(Secret::new(RIGHT)))
            }
            _ => Reply::Answer(Answer::Cancel),
        });
        connect(&t, broker).expect("connect");
        log.cards()
    };

    let wrong = import("not-this-one");
    // A plan that forgot to ask gets nothing out of the vault: the user types.
    let cards = sign_in(&wrong, false);
    assert!(
        cards.len() == 1 && cards[0].contains("imported"),
        "{cards:?}"
    );
    assert_eq!(server.count("auth:password:alice:bad"), 0);
    // Asked, sent, refused: it still isn't one that a server accepted.
    assert_eq!(sign_in(&wrong, true).len(), 2);
    assert_eq!(server.count("auth:password:alice:bad"), 1);
    assert!(waits(&wrong) && store.lock().unwrap().is_rejected(&wrong));

    let right = import(RIGHT);
    assert_eq!(sign_in(&right, true).len(), 1);
    wait_for("the vault to know", || !waits(&right));
    assert!(sign_in(&right, false).is_empty(), "like any other now");
}

// ---------------------------------------------------------------------------------------------------------------------
// REMEMBER_R1 follow-ups: keyboard-interactive lockout loop, second factors, exact scope for jump hops.

#[test]
fn a_failed_keyboard_interactive_release_is_never_repeated_and_not_marked_rejected() {
    // The stored password is wrong for this server's single question: it is sent once, the user types the right one,
    // and the next connection asks instead of sending it again (no lockout loop). It stays usable for `password`.
    let server = kbd_server(&[("Password: ", RIGHT)], 1);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], CANARY, None);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log = pane(rx, kbd_answer(&[RIGHT]));
    connect(&t, broker).expect("typed after the stored one failed");
    assert_eq!(server.count("kbd:round0:bad"), 1, "stored answer sent once");
    assert!(!store.lock().unwrap().is_rejected(&id));
    assert!(
        log.notes()
            .iter()
            .any(|n| n.contains("won't be sent automatically again in this app run")),
        "{:?}",
        log.notes()
    );

    // The next connection asks instead, and (refused at once) offers to update that credential, unticked.
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log2 = pane(rx, kbd_answer(&[RIGHT]));
    connect(&t, broker).expect("second connect");
    assert_eq!(server.count("kbd:round0:bad"), 1, "never sent again");
    let cards = log2.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(
        cards[0].starts_with("kbd hop0 attempt1")
            && cards[0].contains("was refused")
            && cards[0].ends_with("| update:lab-root:false"),
        "{cards:?}"
    );
    assert!(!log.everything().contains(CANARY) && !log2.everything().contains(CANARY));
}

// #359 / Fable M4: keyboard-interactive is tried before password when the server offers both. The stored-password
// rules must hold on that path: one automatic send, the "changed on the server" update, a mistyped one-time code,
// questions in other languages, a keyboard-interactive attempt without a question, and jump hops.

/// The 4-item menu of the #359 report.
const MENU: &str = "Select how you want to receive the verification code: 1. SMS and email 2. SMS 3. Email 4. Authenticator app: ";

/// Offers `password` and `keyboard-interactive`. `password: None` refuses every plain password.
fn both_server(
    rounds: &[(&str, &str)],
    echo_rounds: &[usize],
    password: Option<&str>,
) -> TestServer {
    TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password, MethodKind::KeyboardInteractive],
            password: password.map(String::from),
            kbd_rounds: rounds
                .iter()
                .map(|(q, a)| (q.to_string(), a.to_string()))
                .collect(),
            kbd_echo_rounds: echo_rounds.to_vec(),
            kbd_prompts_per_round: 1,
            ..Default::default()
        },
    )
}

fn menu_server() -> TestServer {
    both_server(
        &[
            ("Password: ", RIGHT),
            (MENU, "4"),
            ("Verification code: ", "424242"),
        ],
        &[1],
        None,
    )
}

/// The reported scenario: password, then the menu, then the code. The stored password answers only the first
/// question; the menu (visible) and the code are cards; the plain password method is never used.
#[test]
fn password_menu_and_code_the_stored_password_answers_only_the_first_question() {
    let server = menu_server();
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let counting = Arc::new(Counting {
        inner: store,
        reads: AtomicUsize::new(0),
    });
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(counting.clone()));
    let echoes = Arc::new(Mutex::new(Vec::new()));
    let e2 = echoes.clone();
    let mut answers = kbd_answer(&["4", "424242"]);
    let log = pane(rx, move |card: &Card| {
        if let Ask::Ssh(p) = &card.ask
            && let PromptKind::KeyboardInteractive { prompts, .. } = &p.kind
        {
            e2.lock().unwrap().push(prompts[0].echo);
        }
        answers(card)
    });
    let conn = connect(&t, broker).expect("password, menu and code");
    assert_eq!(conn.hops()[0].authenticated_with, "keyboard-interactive");
    assert_eq!(counting.reads.load(Ordering::SeqCst), 1);
    let cards = log.cards();
    assert_eq!(cards.len(), 2, "{cards:?}");
    assert!(
        cards.iter().all(|c| c.starts_with("kbd hop0 attempt1")),
        "{cards:?}"
    );
    assert!(
        !cards
            .iter()
            .any(|c| c.contains("remember:") || c.contains("update:"))
    );
    assert_eq!(
        *echoes.lock().unwrap(),
        vec![true, false],
        "menu visible, code hidden"
    );
    for r in ["kbd:round0:ok", "kbd:round1:ok", "kbd:round2:ok"] {
        assert_eq!(server.count(r), 1, "{r}: {:?}", server.events());
    }
    assert_eq!(
        server.count("auth:password"),
        0,
        "plain password never sent"
    );
}

/// M4.1: the password was changed on the server. Exactly one automatic send (to the keyboard-interactive password
/// question; the password method gets nothing), then a card that says so and offers the update (unticked); after the
/// update the next connection signs in by itself.
#[test]
fn a_stale_stored_password_with_both_offered_is_sent_once_then_updated_and_used_next_time() {
    let server = both_server(&[("Password: ", RIGHT)], &[], Some(RIGHT));
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], CANARY, None);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log = pane(rx, |card: &Card| match &card.ask {
        Ask::Ssh(p) if matches!(p.kind, PromptKind::KeyboardInteractive { .. }) => {
            assert!(
                matches!(card.remember, RememberOffer::Update { ticked: false, .. }),
                "{:?}",
                card.remember
            );
            // The user ticks "Update the saved password".
            Reply::AnswerAndRemember(Answer::Responses(vec![Secret::new(RIGHT)]))
        }
        _ => Reply::Answer(Answer::Cancel),
    });
    let conn = connect(&t, broker).expect("typed the new password");
    assert_eq!(server.count("kbd:round0:bad"), 1, "one automatic send");
    assert_eq!(server.count("kbd:round0:ok"), 1);
    assert_eq!(server.count("auth:password"), 0, "{:?}", server.events());
    let cards = log.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(
        cards[0].starts_with("kbd hop0 attempt2")
            && cards[0]
                .contains("The saved password for alice was refused. Type the new password.")
            && cards[0].ends_with("| update:lab-root:false"),
        "{cards:?}"
    );
    assert!(
        log.notes().iter().any(|n| n.contains(
            "The server refused the stored password of \"lab-root\" at its first question."
        )),
        "{:?}",
        log.notes()
    );
    wait_for("update note", || {
        log.notes()
            .iter()
            .any(|n| n.contains("Saved password updated"))
    });
    assert_eq!(store.lock().unwrap().list().len(), 1, "no new credential");
    drop(conn);

    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log2 = pane(rx, |_| Reply::Answer(Answer::Cancel));
    connect(&t, broker).expect("the updated password signs in by itself");
    assert!(log2.cards().is_empty(), "{:?}", log2.cards());
    assert_eq!(server.count("kbd:round0:ok"), 2);
    assert_eq!(server.count("kbd:round0:bad"), 1);
    for l in [&log, &log2] {
        assert!(!l.everything().contains(CANARY) && !l.everything().contains(RIGHT));
    }
}

/// M4.2: the stored password was right, the one-time code was mistyped. The note doesn't blame the password or send
/// the user to Credentials; nothing is offered for update; the stored password isn't marked rejected. Typing the
/// same password on the retry and signing in lifts the decline, so the next connection uses it again.
#[test]
fn a_mistyped_one_time_code_never_blames_the_stored_password() {
    let server = menu_server();
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    // Attempt 1: menu, wrong code. Attempt 2: the password typed, menu, right code.
    let log = pane(rx, kbd_answer(&["4", "000000", RIGHT, "4", "424242"]));
    connect(&t, broker).expect("second attempt");
    assert_eq!(server.count("kbd:round2:bad"), 1);
    assert_eq!(server.count("auth:password"), 0);
    let cards = log.cards();
    assert_eq!(cards.len(), 5, "{cards:?}");
    assert!(cards[2].starts_with("kbd hop0 attempt2"), "{cards:?}");
    assert!(
        cards[2].contains("The server didn't accept that. Attempt 2 of 3."),
        "{cards:?}"
    );
    assert!(
        !cards
            .iter()
            .any(|c| c.contains("update:") || c.contains("refused")),
        "{cards:?}"
    );
    // The pane's thread collects notes from its channel: the last one can still be on its way when `connect`
    // returns (seen on Linux CI), so wait for it before reading them all.
    wait_for("the same-password note", || {
        log.notes()
            .iter()
            .any(|n| n.contains("You signed in with the same password"))
    });
    let notes = log.notes();
    assert!(
        notes
            .iter()
            .any(|n| n.contains("doesn't say which answer was wrong")
                && n.contains("you answered 2 more questions")),
        "{notes:?}"
    );
    assert!(
        !notes.iter().any(|n| n.contains("Credentials")),
        "never sends the user to update a right password: {notes:?}"
    );
    assert!(!store.lock().unwrap().is_rejected(&id));

    // The decline was lifted: the next connection answers the password question by itself again.
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log2 = pane(rx, kbd_answer(&["4", "424242"]));
    connect(&t, broker).expect("stored password again");
    assert_eq!(log2.cards().len(), 2, "{:?}", log2.cards());
    assert_eq!(server.count("kbd:round0:ok"), 3);
}

/// M4.2, the other branch: the code was mistyped and the user cancels. The decline stays (no lockout loop), and the
/// next connection says why in words that don't blame the password.
#[test]
fn after_a_mistyped_code_and_cancel_the_next_connection_asks_without_blaming_the_password() {
    let server = menu_server();
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    // Menu, wrong code, then the attempt-2 card is cancelled.
    let mut answers = kbd_answer(&["4", "000000"]);
    let log = pane(rx, move |card: &Card| match &card.ask {
        Ask::Ssh(p) if p.attempt >= 2 => Reply::Answer(Answer::Cancel),
        _ => answers(card),
    });
    assert!(connect(&t, broker).is_err());
    assert_eq!(
        server.count("kbd:round0:ok"),
        1,
        "stored password sent once"
    );
    assert!(
        !log.notes().iter().any(|n| n.contains("Credentials")),
        "{:?}",
        log.notes()
    );

    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log2 = pane(rx, kbd_answer(&[RIGHT, "4", "424242"]));
    connect(&t, broker).expect("typed");
    assert_eq!(server.count("kbd:round0:ok"), 2, "typed, not released");
    let cards = log2.cards();
    assert!(
        cards[0].starts_with("kbd hop0 attempt1")
            && cards[0].contains("didn't say which answer was wrong")
            && !cards[0].contains("update:"),
        "{cards:?}"
    );
    assert!(!store.lock().unwrap().is_rejected(&id));
}

/// M4.3, known limitation: second-factor words are matched in English only. A single hidden one-time question in
/// another language gets the stored password once (one failed attempt on the account's counter per app run). The
/// update the next card offers is unticked, so a typed code doesn't replace the saved password by default.
#[test]
fn a_one_time_question_in_another_language_gets_the_stored_password_once() {
    let server = both_server(&[("Einmalkennwort: ", "424242")], &[], Some(RIGHT));
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log = pane(rx, kbd_answer(&["424242"]));
    connect(&t, broker).expect("code typed");
    assert_eq!(
        server.count("kbd:round0:bad"),
        1,
        "the known limitation: sent once"
    );
    assert_eq!(server.count("auth:password"), 0);
    let cards = log.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(cards[0].ends_with("| update:lab-root:false"), "{cards:?}");
    let s = store.lock().unwrap();
    assert!(!s.is_rejected(&id), "still usable for the password method");
    assert_eq!(
        s.release_for_host(&id, "127.0.0.1")
            .unwrap()
            .secret
            .expose(),
        RIGHT.as_bytes(),
        "the saved password is unchanged"
    );
}

/// M4.4: a keyboard-interactive attempt that ends before any question falls through to the password method, and
/// the stored password is still released there (nothing was used up).
#[test]
fn keyboard_interactive_without_a_question_still_releases_the_stored_password_to_password() {
    let server = both_server(&[], &[], Some(RIGHT));
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log = pane(rx, |_| Reply::Answer(Answer::Cancel));
    let conn = connect(&t, broker).expect("stored password via the password method");
    assert_eq!(conn.hops()[0].authenticated_with, "password");
    assert!(log.cards().is_empty(), "{:?}", log.cards());
    assert_eq!(server.count("kbd:no-question"), 1);
    assert_eq!(server.count("auth:password:alice:ok"), 1);
}

/// M4.5: through a jump host that offers both, the jump hop's keyboard-interactive password question is a card;
/// the target's credential answers only the target.
#[test]
fn a_jump_hops_keyboard_interactive_question_never_gets_the_targets_credential() {
    let server = both_server(&[("Password: ", RIGHT)], &[], Some(RIGHT));
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.jumps.push(Hop::new("127.0.0.1", server.port(), "jumper"));
    let (store, id) = vault(dir.path(), &["*"], RIGHT, None);
    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log = pane(rx, kbd_answer(&[RIGHT]));
    connect(&t, broker).expect("through the jump host");
    let cards = log.cards();
    assert_eq!(cards.len(), 1, "only the jump hop asks: {cards:?}");
    assert!(cards[0].starts_with("kbd hop0 attempt1"), "{cards:?}");
    assert_eq!(server.count("kbd:round0:ok"), 2);
    assert_eq!(server.count("kbd:round0:bad"), 0);
    assert_eq!(server.count("auth:password"), 0);
}

#[test]
fn a_question_that_names_a_code_is_never_answered_or_remembered() {
    let server = kbd_server(&[("Verification code: ", "424242")], 1);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let counting = Arc::new(Counting {
        inner: store,
        reads: AtomicUsize::new(0),
    });
    let sign_in = SignIn {
        target: Some(plan(&id, None)),
        remember: vec![slot(&server, "alice", "sess-k")],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(counting.clone()));
    let log = pane(rx, kbd_answer(&["424242"]));
    connect(&t, broker).expect("code typed");
    assert_eq!(
        counting.reads.load(Ordering::SeqCst),
        0,
        "the vault was never read"
    );
    let cards = log.cards();
    assert_eq!(cards.len(), 1);
    assert!(!cards[0].contains("remember:"), "{cards:?}");
}

#[test]
fn a_jump_hop_never_gets_a_wildcard_credential() {
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.jumps.push(Hop::new("127.0.0.1", server.port(), "jumper"));
    let (store, id) = vault(dir.path(), &["127.0.0.*"], RIGHT, Some("jumper"));
    let sign_in = SignIn {
        jumps: vec![JumpCredential {
            host: "127.0.0.1".into(),
            hop: 0,
            port: server.port(),
            user: "jumper".into(),
            plan: plan(&id, Some("jumper")),
            prod: false,
        }],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(store.clone()));
    let log = pane(rx, type_password(RIGHT));
    connect(&t, broker).expect("typed on both hops");
    let cards = log.cards();
    assert_eq!(cards.len(), 2, "{cards:?}");
    assert!(
        cards[0].starts_with("password hop0") && cards[0].contains("only through a wildcard"),
        "{cards:?}"
    );
    assert_eq!(server.count("auth:password:jumper:ok"), 1);
}

#[test]
fn a_prod_jump_host_never_gets_an_any_host_credential() {
    // The target isn't PROD, the jump host's own session is: the PROD rule applies to that hop.
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.jumps.push(Hop::new("127.0.0.1", server.port(), "jumper"));
    let (store, id) = vault(dir.path(), &["*"], RIGHT, Some("jumper"));
    let sign_in = SignIn {
        jumps: vec![JumpCredential {
            host: "127.0.0.1".into(),
            hop: 0,
            port: server.port(),
            user: "jumper".into(),
            plan: plan(&id, Some("jumper")),
            prod: true,
        }],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(store.clone()));
    let log = pane(rx, type_password(RIGHT));
    connect(&t, broker).expect("typed on both hops");
    let cards = log.cards();
    assert!(
        cards[0].starts_with("password hop0") && cards[0].contains("PROD session"),
        "{cards:?}"
    );
}

// Proxy sign-in with a stored credential (SSH-010, SSH_PROXIES_R1 B6).

fn proxy_server() -> myxterm_ssh::ProxyServer {
    myxterm_ssh::ProxyServer {
        kind: myxterm_ssh::ProxyKind::Socks5,
        host: "proxy.lab".into(),
        port: 1080,
        auth: None,
    }
}

fn fetch(auth: &myxterm_ssh::ProxyAuth) -> Result<String, String> {
    myxterm_sshterm::runtime()
        .unwrap()
        .block_on((auth.password)())
        .map(|p| p.to_string())
}

#[test]
fn proxy_credentials_need_a_scope_and_the_right_user() {
    let dir = tempfile::tempdir().unwrap();
    let (store, id) = proxy_vault(dir.path(), &["proxy.lab"], RIGHT, Some("ana"));
    let t = Target::new(Hop::new("db.lab", 22, "root"), vec![dir.path().join("kh")]);
    let (b, _rx) = UiBroker::new(&t, None, Some(store.clone()));
    let cred = |scoped| ProxyCredential {
        plan: plan(&id, Some("ana")),
        scoped,
        password: true,
    };
    // A key passphrase is never a proxy password, even when scoped (SSH_PROXIES_R2 N1).
    let mut passphrase = cred(true);
    passphrase.password = false;
    let e = b
        .proxy_auth(passphrase, Some("ana"), &proxy_server())
        .unwrap_err();
    assert!(e.contains("key passphrase"), "{e}");
    // Unscoped ("any host"): never sent to a proxy a session file names.
    let e = b
        .proxy_auth(cred(false), None, &proxy_server())
        .unwrap_err();
    assert!(e.contains("any host"), "{e}");
    // The session's proxy user must be the credential's login.
    let e = b
        .proxy_auth(cred(true), Some("mallory"), &proxy_server())
        .unwrap_err();
    assert!(e.contains("is for user ana"), "{e}");
    // A password-manager source is not used yet.
    let mut ext = cred(true);
    ext.plan.external = Some(myxterm_vault::ProviderKind::OnePassword);
    assert!(b.proxy_auth(ext, None, &proxy_server()).is_err());
    // The right user and scope: released once, under the proxy host's scope.
    let mut edited = cred(true);
    edited.plan.still = myxterm_sshterm::broker::Still::new(|| false);
    let auth = b.proxy_auth(edited, None, &proxy_server()).unwrap();
    let e = fetch(&auth).unwrap_err();
    assert!(e.contains("the saved session was changed"), "{e}");
    let auth = b.proxy_auth(cred(true), None, &proxy_server()).unwrap();
    assert_eq!(auth.username, "ana");
    assert_eq!(fetch(&auth).unwrap(), RIGHT);
    assert!(
        fetch(&auth).unwrap_err().contains("already used"),
        "once per connection"
    );
    // A scope that doesn't include this proxy host: refused by the vault.
    let mut other = proxy_server();
    other.host = "evil.example".into();
    let auth = b.proxy_auth(cred(true), None, &other).unwrap();
    let e = fetch(&auth).unwrap_err();
    assert!(
        e.contains("isn't allowed for the proxy host evil.example"),
        "{e}"
    );
    assert!(!e.contains(RIGHT));
}

/// REMEMBER_PW_R2 B4: proxy sign-in is not encrypted, so it follows the unencrypted rules (VAULT_R1 §5): the
/// credential's "may be sent unencrypted" flag, an exact host entry, and never for a PROD session.
#[test]
fn proxy_credentials_follow_the_unencrypted_rules() {
    let t = |dir: &Path| Target::new(Hop::new("db.lab", 22, "root"), vec![dir.join("kh")]);
    let cred = |id: &str| ProxyCredential {
        plan: plan(id, Some("ana")),
        scoped: true,
        password: true,
    };
    // Not flagged: refused.
    let dir = tempfile::tempdir().unwrap();
    let (store, id) = vault(dir.path(), &["proxy.lab"], RIGHT, Some("ana"));
    let (b, _rx) = UiBroker::new(&t(dir.path()), None, Some(store));
    let auth = b.proxy_auth(cred(&id), None, &proxy_server()).unwrap();
    let e = fetch(&auth).unwrap_err();
    assert!(e.contains("May be sent unencrypted"), "{e}");
    assert!(!e.contains(RIGHT));
    // Flagged but only a wildcard entry: refused.
    let dir = tempfile::tempdir().unwrap();
    let (store, id) = proxy_vault(dir.path(), &["*.lab", "other.lab"], RIGHT, Some("ana"));
    let (b, _rx) = UiBroker::new(&t(dir.path()), None, Some(store));
    let auth = b.proxy_auth(cred(&id), None, &proxy_server()).unwrap();
    let e = fetch(&auth).unwrap_err();
    assert!(e.contains("list the proxy host exactly"), "{e}");
    // Flagged and exact, but a PROD session: refused.
    let dir = tempfile::tempdir().unwrap();
    let (store, id) = proxy_vault(dir.path(), &["proxy.lab"], RIGHT, Some("ana"));
    let sign_in = SignIn {
        prod: true,
        ..SignIn::default()
    };
    let (b, _rx) = UiBroker::with_sign_in(&t(dir.path()), sign_in, Some(store));
    let auth = b.proxy_auth(cred(&id), None, &proxy_server()).unwrap();
    assert!(fetch(&auth).unwrap_err().contains("PROD"));
}

#[test]
fn proxy_credential_presence_card_and_rejection_mark() {
    let dir = tempfile::tempdir().unwrap();
    let (store, id) = proxy_vault(dir.path(), &["proxy.lab"], RIGHT, Some("ana"));
    let t = Target::new(Hop::new("db.lab", 22, "root"), vec![dir.path().join("kh")]);
    for confirm in [false, true] {
        let (b, rx) = UiBroker::new(&t, None, Some(store.clone()));
        let log = pane(rx, move |card| match card.ask {
            Ask::ConfirmProxyRelease { .. } => Reply::Confirm(confirm),
            _ => Reply::Answer(Answer::Cancel),
        });
        let mut p = plan(&id, Some("ana"));
        p.require_presence = true;
        let auth = b
            .proxy_auth(
                ProxyCredential {
                    plan: p,
                    scoped: true,
                    password: true,
                },
                Some("ana"),
                &proxy_server(),
            )
            .unwrap();
        let r = fetch(&auth);
        assert_eq!(r.is_ok(), confirm, "{r:?}");
        assert_eq!(
            log.cards(),
            vec!["confirm-proxy ana@socks5 proxy.lab:1080 | ".to_string()]
        );
        if confirm {
            // The proxy refused it: marked rejected, never released again.
            (auth.on_rejected.as_ref().unwrap())();
            wait_for("rejected note", || {
                log.notes().iter().any(|n| n.contains("rejected"))
            });
            let again = b
                .proxy_auth(
                    ProxyCredential {
                        plan: plan(&id, Some("ana")),
                        scoped: true,
                        password: true,
                    },
                    None,
                    &proxy_server(),
                )
                .unwrap();
            assert!(fetch(&again).unwrap_err().contains("rejected"));
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// SESS-106: Duplicate tab on the same connection.

/// Tab A on its own connection, with its link (the seat a duplicate shares).
fn tab_a(server: &TestServer, t: &Target) -> (Session, myxterm_sshterm::EngineLink, PaneLog) {
    let link = myxterm_sshterm::EngineLink::default();
    let (broker, rx) = UiBroker::new(t, None, None);
    let log = pane(rx, type_password(CANARY));
    let spec = myxterm_sshterm::stream_spec_linked(t, broker, (100, 30), link.clone());
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    wait_for("A's shell", || server.count("shell") == 1);
    wait_for("A's link up", || link.is_up());
    (session, link, log)
}

/// Tab B duplicated on A's link: the shared spec with the normal new connection as its fallback, one broker for both
/// (as `ssh_tab::open_duplicate` builds it).
fn tab_b(
    t: &Target,
    a: &myxterm_sshterm::EngineLink,
) -> (Session, myxterm_sshterm::EngineLink, PaneLog) {
    let link = myxterm_sshterm::EngineLink::default();
    let (broker, rx) = UiBroker::new(t, None, None);
    let log = pane(rx, type_password(CANARY));
    let fallback = myxterm_sshterm::stream_spec_linked(t, broker.clone(), (100, 30), link.clone());
    let shared = a.shared().expect("A's connection is up");
    let spec =
        myxterm_sshterm::stream_spec_shared(shared, t, broker, (100, 30), link.clone(), fallback);
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    (session, link, log)
}

#[test]
fn a_duplicate_opens_a_second_shell_with_no_sign_in_and_outlives_the_first_tab() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (a, a_link, _a_log) = tab_a(&server, &t);
    let (b, b_link, b_log) = tab_b(&t, &a_link);
    wait_for("B's shell", || server.count("shell") == 2);
    wait_for("B's banner", || {
        session_text(&b).contains("New shell on the existing connection: no new sign-in")
    });
    // Acceptance 1: no card, one sign-in and one TCP connection for both tabs.
    assert!(b_log.cards().is_empty(), "{:?}", b_log.cards());
    assert_eq!(server.count("auth:password:alice:ok"), 1);
    assert_eq!(
        *b_log.connected.lock().unwrap(),
        1,
        "the strip gets the connection's data"
    );
    assert!(b_link.is_up());
    b.write(b"from-b\r".to_vec());
    wait_for("B echoes", || session_text(&b).contains("from-b"));
    // Closing A ends A's link only: B keeps its shell, the transport stays.
    drop(a);
    wait_for("A's link ended", || !a_link.is_up());
    // A's Files panel watches its link: it ends with A, though the transport lives on for B (MUST 5).
    let ended = myxterm_sshterm::runtime().unwrap().block_on(async {
        tokio::time::timeout(
            Duration::from_secs(5),
            myxterm_files::Channels::closed(&a_link),
        )
        .await
    });
    assert!(ended.is_ok(), "A's Files sees its tab end");
    assert!(
        a_link.shared().is_none(),
        "an ended tab lends no connection"
    );
    b.write(b"after-a\r".to_vec());
    wait_for("B still echoes", || session_text(&b).contains("after-a"));
    assert_eq!(server.count("session:end"), 0, "{:?}", server.events());
    assert!(b_link.is_up());
    // Closing the last tab disconnects.
    drop(b);
    wait_for("disconnect", || server.count("session:end") == 1);
}

#[test]
fn a_server_that_refuses_another_channel_gets_a_normal_new_connection() {
    let server = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(CANARY.into()),
            max_sessions: Some(1),
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (_a, a_link, _a_log) = tab_a(&server, &t);
    let (b, _b_link, b_log) = tab_b(&t, &a_link);
    wait_for("B's shell on a new connection", || {
        server.count("shell") == 2
    });
    assert_eq!(server.count("channel:session:refused"), 1);
    assert_eq!(
        server.count("auth:password:alice:ok"),
        2,
        "the fallback signs in as a first open does"
    );
    assert_eq!(b_log.cards().len(), 1, "{:?}", b_log.cards());
    assert!(
        b_log
            .notes()
            .iter()
            .any(|n| n.contains("didn't open another channel") && n.contains("new sign-in")),
        "{:?}",
        b_log.notes()
    );
    b.write(b"fallback-ok\r".to_vec());
    wait_for("B echoes", || session_text(&b).contains("fallback-ok"));
}

#[test]
fn a_connection_for_other_hosts_is_never_shared() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let kh = known_hosts(dir.path(), &server);
    let t = target(&server, "alice", kh.clone());
    let (_a, a_link, _a_log) = tab_a(&server, &t);
    // Same address, another login name: not this connection.
    let other = target(&server, "bob", kh);
    let (b, _b_link, b_log) = tab_b(&other, &a_link);
    wait_for("B's shell", || server.count("shell") == 2);
    assert_eq!(
        server.count("auth:password:bob:ok"),
        1,
        "{:?}",
        server.events()
    );
    assert_eq!(server.count("channel:session"), 2);
    assert!(
        b_log.notes().iter().any(|n| n.contains("doesn't match")),
        "{:?}",
        b_log.notes()
    );
    drop(b);
}

#[test]
fn the_owner_tabs_forwards_stop_with_it_even_while_a_duplicate_keeps_the_connection() {
    use myxterm_sshterm::{ForwardRule, ForwardState, RuleKind};
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let free = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.forwards = vec![ForwardRule {
        kind: RuleKind::Local,
        bind: "127.0.0.1".into(),
        port: free,
        to_host: "127.0.0.1".into(),
        to_port: 9,
        label: format!("L {free}"),
    }];
    let (a, a_link, a_log) = tab_a(&server, &t);
    wait_for("A's forward listening", || {
        a_log
            .forwards
            .lock()
            .unwrap()
            .iter()
            .any(|f| matches!(f.state, ForwardState::Listening(_)))
    });
    // While A owns the forwards, the workspace gives a duplicate none of them.
    let mut not_owner = t.clone();
    not_owner.forwards.clear();
    let (b, b_link, b_log) = tab_b(&not_owner, &a_link);
    wait_for("B's shell", || server.count("shell") == 2);
    assert!(b_log.forwards.lock().unwrap().is_empty());
    drop(a);
    wait_for("A's listener gone", || {
        std::net::TcpListener::bind(("127.0.0.1", free)).is_ok()
    });
    assert!(b_link.is_up(), "B keeps the connection");
    b.write(b"b-alive\r".to_vec());
    wait_for("B echoes", || session_text(&b).contains("b-alive"));
}

#[test]
fn disconnecting_a_tab_closes_only_its_own_channel_and_gives_back_its_slot() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (a, a_link, _a_log) = tab_a(&server, &t);
    let (b, b_link, _b_log) = tab_b(&t, &a_link);
    wait_for("B's shell", || server.count("shell") == 2);
    wait_for("B up", || b_link.is_up());
    assert_eq!(b_link.shared().unwrap().shells(), 2);
    // Disconnect on A (the pane stays open for its scrollback): A's remote shell ends now, B's doesn't.
    a.shut_down();
    wait_for("A's channel closed at the server", || {
        server.count("channel:close") == 1
    });
    wait_for("A's slot given back", || {
        b_link.shared().is_some_and(|s| s.shells() == 1)
    });
    b.write(b"b-after-disconnect\r".to_vec());
    wait_for("B echoes", || {
        session_text(&b).contains("b-after-disconnect")
    });
    assert_eq!(server.count("session:end"), 0);
    drop(a);
    assert_eq!(b_link.shared().unwrap().shells(), 1, "released once");
}

#[test]
fn at_most_four_tabs_share_a_connection() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (_a, a_link, _a_log) = tab_a(&server, &t);
    let mut dups = Vec::new();
    for n in 2..=myxterm_sshterm::MAX_SHARED_SHELLS {
        dups.push(tab_b(&t, &a_link));
        wait_for("shared shell", || server.count("shell") == n);
    }
    assert_eq!(server.count("auth:password:alice:ok"), 1);
    let (_e, _e_link, e_log) = tab_b(&t, &a_link);
    wait_for("the fifth on its own connection", || {
        server.count("auth:password:alice:ok") == 2
    });
    assert!(
        e_log.notes().iter().any(|n| n.contains("already share")),
        "{:?}",
        e_log.notes()
    );
}

#[test]
fn a_duplicate_that_owns_the_forwards_runs_them_and_stops_them_when_it_closes() {
    use myxterm_sshterm::{ForwardRule, ForwardState, RuleKind};
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let free = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (_a, a_link, _a_log) = tab_a(&server, &t);
    // The workspace gives a duplicate the forwards only when it owns them (the owner tab is gone).
    let mut owned = t.clone();
    owned.forwards = vec![ForwardRule {
        kind: RuleKind::Local,
        bind: "127.0.0.1".into(),
        port: free,
        to_host: "127.0.0.1".into(),
        to_port: 9,
        label: format!("L {free}"),
    }];
    let (b, _b_link, b_log) = tab_b(&owned, &a_link);
    wait_for("B's forward listening", || {
        b_log
            .forwards
            .lock()
            .unwrap()
            .iter()
            .any(|f| matches!(f.state, ForwardState::Listening(_)))
    });
    assert_eq!(server.count("auth:password:alice:ok"), 1);
    drop(b);
    wait_for("B's listener gone", || {
        std::net::TcpListener::bind(("127.0.0.1", free)).is_ok()
    });
    assert!(a_link.is_up(), "A keeps the connection");
}

#[test]
fn a_duplicate_runs_the_sessions_remote_command_on_the_same_connection() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    // A is a login shell (the test server's command exits at once); B runs the session's command on A's connection.
    let (_a, a_link, _a_log) = tab_a(&server, &t);
    let mut with_command = t.clone();
    with_command.command = Some("sudo -i".into());
    let (b, _b_link, b_log) = tab_b(&with_command, &a_link);
    wait_for("B's command", || server.count("exec:sudo -i") == 1);
    wait_for("B shows it", || session_text(&b).contains("ran: sudo -i"));
    assert_eq!(server.count("shell"), 1, "only A's login shell");
    assert_eq!(server.count("auth:password:alice:ok"), 1);
    assert!(b_log.cards().is_empty());
    wait_for("B's command ends", || b.exit_reason().is_some());
    assert!(
        a_link.is_up(),
        "a duplicate's command ending leaves A alone"
    );
}

#[test]
fn closing_a_duplicate_at_once_never_signs_in_again() {
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (_a, a_link, _a_log) = tab_a(&server, &t);
    // Below the cap (a fifth would rightly get its own connection while these still hold their slots).
    for _ in 1..myxterm_sshterm::MAX_SHARED_SHELLS {
        let (b, _b_link, _b_log) = tab_b(&t, &a_link);
        drop(b);
    }
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        server.count("auth:password:alice:ok"),
        1,
        "{:?}",
        server.events()
    );
    wait_for("every duplicate's slot given back", || {
        a_link.shared().is_some_and(|s| s.shells() == 1)
    });
}

/// Issue #335 (Fable M3, M4, M7, test 1): Stop closes the listener before the row says stopped, so Start on the same
/// fixed port never meets our own half-closed socket; Start keeps the rule; after the tab closes, the status says
/// "ended" once and the control does nothing.
#[test]
fn a_forward_stops_and_starts_again_on_the_same_port() {
    use myxterm_sshterm::{ForwardRule, ForwardState, Listening, RuleKind};
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let free = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.forwards = vec![ForwardRule {
        kind: RuleKind::Local,
        bind: "127.0.0.1".into(),
        port: free,
        to_host: "127.0.0.1".into(),
        to_port: 9,
        label: format!("L {free}"),
    }];
    let (broker, rx) = UiBroker::new(&t, None, None);
    let log = pane(rx, type_password(CANARY));
    let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    let state = |log: &PaneLog| {
        log.forwards
            .lock()
            .unwrap()
            .first()
            .map(|f| f.state.clone())
    };
    wait_for("listening", || {
        matches!(state(&log), Some(ForwardState::Listening(_)))
    });
    let control = log.forwards_full.lock().unwrap().clone().unwrap().control;
    let id = log.forwards.lock().unwrap()[0].id;
    for round in 0..50 {
        assert!(control.stop(id), "round {round}");
        wait_for("stopped", || {
            matches!(
                state(&log),
                Some(ForwardState::Stopped { unconfirmed: false })
            )
        });
        // Stopped means closed: the port is free now.
        drop(std::net::TcpListener::bind(("127.0.0.1", free)).expect("port free once stopped"));
        assert!(control.start(id));
        wait_for("listening again", || {
            matches!(
                state(&log),
                Some(ForwardState::Listening(Listening::Local(a))) if a.port() == free
            ) || matches!(state(&log), Some(ForwardState::Failed(_)))
        });
        assert!(
            matches!(state(&log), Some(ForwardState::Listening(_))),
            "round {round}: {:?}",
            state(&log)
        );
    }
    assert!(!control.start(id) || matches!(state(&log), Some(ForwardState::Listening(_))));
    drop(session);
    wait_for("ended", || *log.forwards_ended.lock().unwrap() > 0);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        *log.forwards_ended.lock().unwrap(),
        1,
        "the final status once"
    );
    assert!(!control.stop(id), "a control of an ended tab does nothing");
    wait_for("listener gone", || {
        std::net::TcpListener::bind(("127.0.0.1", free)).is_ok()
    });
}

/// Issue #335 (Fable M5, M6, M10, test 3): a tab with no saved forwards can open one SOCKS proxy, on 127.0.0.1 and a
/// port the system picked; a second press opens nothing; a SOCKS client through it reaches a host behind the server;
/// stopping it removes it, and a reconnect would not bring it back (it isn't a rule).
#[test]
fn a_tab_opens_one_loopback_socks_proxy() {
    use myxterm_sshterm::{ForwardState, Listening};
    use std::io::{Read, Write};
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let echo = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let echo_port = echo.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in echo.incoming().flatten() {
            std::thread::spawn(move || {
                let mut s = s;
                let mut buf = [0u8; 256];
                while let Ok(n) = s.read(&mut buf) {
                    if n == 0 || s.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            });
        }
    });
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    assert!(t.forwards.is_empty());
    let (broker, rx) = UiBroker::new(&t, None, None);
    let log = pane(rx, type_password(CANARY));
    let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    wait_for("manager up", || log.forwards_full.lock().unwrap().is_some());
    let control = log.forwards_full.lock().unwrap().clone().unwrap().control;
    assert!(control.open_proxy());
    wait_for("proxy listening", || {
        log.forwards
            .lock()
            .unwrap()
            .iter()
            .any(|f| f.proxy && matches!(f.state, ForwardState::Listening(_)))
    });
    control.open_proxy();
    std::thread::sleep(Duration::from_millis(200));
    let rows = log.forwards.lock().unwrap().clone();
    assert_eq!(rows.len(), 1, "one proxy per tab: {rows:?}");
    let ForwardState::Listening(Listening::Socks(at)) = rows[0].state.clone() else {
        panic!("{rows:?}");
    };
    assert_eq!(at.ip(), std::net::IpAddr::from([127, 0, 0, 1]));
    assert_ne!(at.port(), 0);
    assert!(!rows[0].lan());
    // SOCKS5: no auth, CONNECT 127.0.0.1:echo_port (as the server sees it).
    let mut c = std::net::TcpStream::connect(at).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    c.write_all(&[5, 1, 0]).unwrap();
    let mut hello = [0u8; 2];
    c.read_exact(&mut hello).unwrap();
    assert_eq!(hello, [5, 0]);
    let mut req = vec![5, 1, 0, 1, 127, 0, 0, 1];
    req.extend_from_slice(&echo_port.to_be_bytes());
    c.write_all(&req).unwrap();
    let mut reply = [0u8; 10];
    c.read_exact(&mut reply).unwrap();
    assert_eq!(reply[1], 0, "CONNECT granted: {reply:?}");
    c.write_all(b"through the proxy").unwrap();
    let mut buf = [0u8; 17];
    c.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"through the proxy");
    drop(c);
    // Stopping the proxy removes it, and the tab may open one again.
    assert!(control.stop(rows[0].id));
    wait_for("proxy gone", || log.forwards.lock().unwrap().is_empty());
    assert!(
        std::net::TcpListener::bind(at).is_ok(),
        "its port is closed"
    );
    drop(session);
}

/// Issue #335 (Fable B4): a proxy that fails to open leaves no dead row: the note says so, the row is gone, and the
/// tab may open one again at once.
#[test]
fn a_proxy_that_fails_to_open_leaves_no_row_and_can_be_opened_again() {
    use myxterm_sshterm::ForwardState;
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (broker, rx) = UiBroker::new(&t, None, None);
    let log = pane(rx, type_password(CANARY));
    let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
    let session = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    wait_for("manager up", || log.forwards_full.lock().unwrap().is_some());
    let control = log.forwards_full.lock().unwrap().clone().unwrap().control;
    control.fail_next_proxy_open();
    assert!(control.open_proxy());
    wait_for("the failure note", || {
        log.notes
            .lock()
            .unwrap()
            .iter()
            .any(|n| n.contains("SOCKS proxy didn't open") && n.contains("unaffected"))
    });
    wait_for("no proxy row", || log.forwards.lock().unwrap().is_empty());
    let f = log.forwards_full.lock().unwrap().clone().unwrap();
    assert!(!f.ended, "the manager still runs");
    assert!(f.proxy().is_none());
    // A second press is accepted and opens it.
    assert!(control.open_proxy());
    wait_for("proxy listening", || {
        log.forwards
            .lock()
            .unwrap()
            .iter()
            .any(|f| f.proxy && matches!(f.state, ForwardState::Listening(_)))
    });
    assert!(
        session.exit_reason().is_none(),
        "the terminal is unaffected"
    );
    drop(session);
}

// ---------------------------------------------------------------------------------------------------------------------
// Stored one-time codes (OTP-001, OTP_STORE_R1).

/// A vault whose code store notes what it was asked for; the binding itself is tested in `myxterm_vault::otp`.
struct Codes {
    inner: Arc<Store>,
    passwords: AtomicUsize,
    asked: Mutex<Vec<String>>,
    answers: Mutex<Vec<Result<&'static str, myxterm_vault::otp::NoCode>>>,
}

impl Vault for Codes {
    fn release_to(
        &self,
        id: &str,
        to: &myxterm_vault::Destination<'_>,
    ) -> Result<myxterm_vault::Release, myxterm_vault::Error> {
        self.passwords.fetch_add(1, Ordering::SeqCst);
        self.inner.release_to(id, to)
    }
    fn mark_rejected(&self, id: &str) {
        self.inner.mark_rejected(id)
    }
    fn release_code(
        &self,
        id: &str,
        to: &myxterm_vault::otp::OtpDestination<'_>,
        _now: u64,
        _pressed: Pressed,
    ) -> Result<VaultSecret, myxterm_vault::otp::NoCode> {
        self.asked.lock().unwrap().push(format!(
            "{id} {}@{}:{} known={} {}",
            to.user,
            to.host,
            to.port,
            to.key_known,
            to.key.starts_with("SHA256:")
        ));
        let mut a = self.answers.lock().unwrap();
        if a.is_empty() {
            panic!("asked for a code too often");
        }
        a.remove(0).map(|c| VaultSecret::from(c.to_string()))
    }
}

fn codes(
    store: Arc<Store>,
    answers: Vec<Result<&'static str, myxterm_vault::otp::NoCode>>,
) -> Arc<Codes> {
    Arc::new(Codes {
        inner: store,
        passwords: AtomicUsize::new(0),
        asked: Mutex::default(),
        answers: Mutex::new(answers),
    })
}

fn code_row(server: &TestServer) -> myxterm_vault::otp::OtpRow {
    myxterm_vault::otp::OtpRow {
        id: "otp-1".into(),
        user: "alice".into(),
        host: "127.0.0.1".into(),
        port: server.port(),
        period: 30,
    }
}

fn fill(card: &Card) -> Reply {
    match &card.code {
        Some(c) if !c.target.is_empty() => Reply::FillCode(Pressed::by_a_person()),
        _ => Reply::Answer(Answer::Cancel),
    }
}

#[test]
fn the_password_goes_by_itself_and_the_code_only_when_pressed() {
    let server = kbd_server(
        &[("Password: ", RIGHT), ("Verification code: ", "424242")],
        1,
    );
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let v = codes(store, vec![Ok("424242")]);
    let sign_in = SignIn {
        target: Some(plan(&id, None)),
        codes: vec![code_row(&server)],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(v.clone()));
    let offers = Arc::new(Mutex::new(Vec::new()));
    let seen = offers.clone();
    let log = pane(rx, move |card| {
        seen.lock().unwrap().push(card.code.clone());
        fill(card)
    });
    connect(&t, broker).expect("password, then the code");
    assert_eq!(log.cards().len(), 1, "{:?}", log.cards());
    let offers = offers.lock().unwrap();
    let offer = offers[0].as_ref().expect("offered");
    assert_eq!(
        offer.target, "alice@127.0.0.1",
        "the button names where it goes"
    );
    assert_eq!(offer.saved, None);
    assert_eq!(
        *v.asked.lock().unwrap(),
        [format!(
            "otp-1 alice@127.0.0.1:{} known=true true",
            server.port()
        )]
    );
    assert_eq!(v.passwords.load(Ordering::SeqCst), 1);
}

/// M3: a first question that doesn't say what it wants gets neither secret by itself; the person picks.
#[test]
fn an_unclear_first_question_offers_the_code_and_the_password() {
    let server = kbd_server(&[("Answer: ", "424242")], 1);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let v = codes(store, vec![Ok("424242")]);
    let sign_in = SignIn {
        target: Some(plan(&id, None)),
        codes: vec![code_row(&server)],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(v.clone()));
    pane(rx, fill);
    connect(&t, broker).expect("the code");
    assert_eq!(
        v.passwords.load(Ordering::SeqCst),
        0,
        "no password was read"
    );

    let server = kbd_server(&[("Answer: ", RIGHT)], 1);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
    let v = codes(store, vec![]);
    let sign_in = SignIn {
        target: Some(plan(&id, None)),
        codes: vec![code_row(&server)],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(v.clone()));
    pane(rx, |card| {
        match card.code.as_ref().and_then(|c| c.saved.as_ref()) {
            Some(label) => {
                assert_eq!(label, "lab-root");
                Reply::SendSaved
            }
            None => Reply::Answer(Answer::Cancel),
        }
    });
    connect(&t, broker).expect("the saved password, by a press");
    assert_eq!(v.passwords.load(Ordering::SeqCst), 1);
    assert!(v.asked.lock().unwrap().is_empty());
}

/// M4: two codes per connection, the second only after the server refused the first.
#[test]
fn a_third_code_is_never_offered() {
    let server = kbd_server(&[("Verification code: ", "424242")], 1);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let v = codes(empty_vault(dir.path()), vec![Ok("000001"), Ok("000002")]);
    let sign_in = SignIn {
        codes: vec![code_row(&server)],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(v.clone()));
    let offers = Arc::new(Mutex::new(Vec::new()));
    let seen = offers.clone();
    pane(rx, move |card| {
        seen.lock().unwrap().push(card.code.is_some());
        fill(card)
    });
    assert!(connect(&t, broker).is_err());
    assert_eq!(*offers.lock().unwrap(), [true, true, false]);
    assert_eq!(v.asked.lock().unwrap().len(), 2);
}

/// A round with two questions, the `password` method and an unattended reconnect never offer a code (M3, M7).
#[test]
fn no_code_where_it_does_not_belong() {
    let offered = |server: &TestServer, unattended: bool| {
        let dir = tempfile::tempdir().unwrap();
        let mut t = target(server, "alice", known_hosts(dir.path(), server));
        t.unattended = unattended;
        let v = codes(empty_vault(dir.path()), vec![]);
        let sign_in = SignIn {
            codes: vec![code_row(server)],
            ..SignIn::default()
        };
        let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(v.clone()));
        let any = Arc::new(Mutex::new(false));
        let seen = any.clone();
        pane(rx, move |card| {
            *seen.lock().unwrap() |= card.code.is_some();
            Reply::Answer(Answer::Cancel)
        });
        assert!(connect(&t, broker).is_err());
        assert!(v.asked.lock().unwrap().is_empty());
        *any.lock().unwrap()
    };
    assert!(!offered(&kbd_server(&[("Password: ", RIGHT)], 2), false));
    assert!(!offered(&password_server(RIGHT), false));
    assert!(!offered(
        &kbd_server(&[("Verification code: ", "1")], 1),
        true
    ));
    assert!(offered(
        &kbd_server(&[("Verification code: ", "1")], 1),
        false
    ));
}

/// A host key accepted during this very connection gets no code, and the card says why.
#[test]
fn a_host_trusted_just_now_gets_no_code() {
    let server = kbd_server(&[("Verification code: ", "424242")], 1);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", dir.path().join("known_hosts"));
    let v = codes(empty_vault(dir.path()), vec![]);
    let sign_in = SignIn {
        codes: vec![code_row(&server)],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(v.clone()));
    let notes = Arc::new(Mutex::new(Vec::new()));
    let seen = notes.clone();
    pane(rx, move |card| match &card.ask {
        Ask::Ssh(p) if matches!(p.kind, PromptKind::HostKey { .. }) => Reply::TrustAndSave,
        _ => {
            assert!(card.code.is_none());
            seen.lock()
                .unwrap()
                .push(card.note.clone().unwrap_or_default());
            Reply::Answer(Answer::Responses(vec![Secret::new("424242")]))
        }
    });
    connect(&t, broker).expect("typed by hand");
    assert!(notes.lock().unwrap()[0].contains("accepted just now"));
    assert!(v.asked.lock().unwrap().is_empty());
}

/// The binding doesn't match: the card comes back with the reason, without the button, and typing still works.
#[test]
fn a_refused_release_leaves_the_card_to_type_in() {
    let server = kbd_server(&[("Verification code: ", "424242")], 1);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let v = codes(
        empty_vault(dir.path()),
        vec![Err(myxterm_vault::otp::NoCode::OtherKey)],
    );
    let sign_in = SignIn {
        codes: vec![code_row(&server)],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(v));
    let log = pane(rx, |card| {
        if card.code.is_some() {
            return Reply::FillCode(Pressed::by_a_person());
        }
        assert!(
            card.note
                .as_ref()
                .is_some_and(|n| n.contains("host key changed"))
        );
        Reply::Answer(Answer::Responses(vec![Secret::new("424242")]))
    });
    connect(&t, broker).expect("typed after the refusal");
    assert_eq!(log.cards().len(), 2);
}

/// OTP_STORE_R2 N1: a code question in another language names a password too; the saved one doesn't answer it.
#[test]
fn a_code_question_in_another_language_gets_no_password_by_itself() {
    for q in [
        "Einmalpasswort: ",
        "Mot de passe \u{e0} usage unique : ",
        "Contrase\u{f1}a de un solo uso: ",
        "Senha de uso \u{fa}nico: ",
        "\u{41e}\u{434}\u{43d}\u{43e}\u{440}\u{430}\u{437}\u{43e}\u{432}\u{44b}\u{439} \u{43f}\u{430}\u{440}\u{43e}\u{43b}\u{44c}: ",
        "\u{41e}\u{434}\u{43d}\u{43e}\u{440}\u{430}\u{437}\u{43e}\u{432}\u{438}\u{439} \u{43f}\u{430}\u{440}\u{43e}\u{43b}\u{44c}: ",
        "\u{52a8}\u{6001}\u{5bc6}\u{7801}: ",
    ] {
        let server = kbd_server(&[(q, "424242")], 1);
        let dir = tempfile::tempdir().unwrap();
        let t = target(&server, "alice", known_hosts(dir.path(), &server));
        let (store, id) = vault(dir.path(), &["127.0.0.1"], RIGHT, None);
        let v = codes(store, vec![Ok("424242")]);
        let sign_in = SignIn {
            target: Some(plan(&id, None)),
            codes: vec![code_row(&server)],
            remember: vec![slot(&server, "alice", "s")],
            ..SignIn::default()
        };
        let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(v.clone()));
        pane(rx, move |card| {
            let offer = card.code.as_ref().expect("both are offered");
            assert_eq!(offer.saved.as_deref(), Some("lab-root"), "{q}");
            assert_eq!(card.remember, RememberOffer::None, "{q}");
            fill(card)
        });
        connect(&t, broker).expect("the code");
        assert_eq!(v.passwords.load(Ordering::SeqCst), 0, "{q}");
    }
}

/// OTP_STORE_R2 N2 (M1): the code of one hop is never offered on another, although both are the same host and port.
#[test]
fn a_code_stays_on_its_own_hop_of_a_chain() {
    for owner in ["alice", "jumper"] {
        let server = kbd_server(&[("Verification code: ", "424242")], 1);
        let dir = tempfile::tempdir().unwrap();
        let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
        t.jumps.push(Hop::new("127.0.0.1", server.port(), "jumper"));
        let v = codes(empty_vault(dir.path()), vec![Ok("424242")]);
        let sign_in = SignIn {
            codes: vec![myxterm_vault::otp::OtpRow {
                user: owner.into(),
                ..code_row(&server)
            }],
            ..SignIn::default()
        };
        let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(v.clone()));
        pane(rx, move |card| {
            let Ask::Ssh(p) = &card.ask else {
                return Reply::Answer(Answer::Cancel);
            };
            assert_eq!(card.code.is_some(), p.hop.user == owner);
            match &card.code {
                Some(c) => {
                    assert_eq!(c.target, format!("{owner}@127.0.0.1"));
                    fill(card)
                }
                None => Reply::Answer(Answer::Responses(vec![Secret::new("424242")])),
            }
        });
        connect(&t, broker).expect("both hops");
        let asked = v.asked.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert!(
            asked[0].starts_with(&format!("otp-1 {owner}@")),
            "{asked:?}"
        );
    }
}

/// The real store behind the broker, at a fixed time.
struct RealCodes {
    secrets: MemoryStore,
    index: PathBuf,
}

impl Vault for RealCodes {
    fn release_to(
        &self,
        id: &str,
        _: &myxterm_vault::Destination<'_>,
    ) -> Result<myxterm_vault::Release, myxterm_vault::Error> {
        Err(myxterm_vault::Error::NotFound(id.into()))
    }
    fn mark_rejected(&self, _: &str) {}
    fn release_code(
        &self,
        id: &str,
        to: &myxterm_vault::otp::OtpDestination<'_>,
        _now: u64,
        pressed: Pressed,
    ) -> Result<VaultSecret, myxterm_vault::otp::NoCode> {
        myxterm_vault::otp::OtpStore::load(&self.index, &self.secrets)
            .map_err(myxterm_vault::otp::NoCode::Store)?
            .release_code(id, to, 57, pressed)
    }
}

/// OTP_STORE_R2 N2 (M1): the fingerprints known_hosts gives when a code is set up are the ones the engine reports, and
/// a host that shows another key gets nothing.
#[test]
fn the_real_store_sends_a_code_only_to_the_key_it_was_bound_to() {
    use myxterm_vault::otp::{OtpStore, Totp};
    // RFC 6238, appendix B: the SHA-1 key; its code at 57 seconds.
    const KEY: &str = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    for same_key in [true, false] {
        let server = kbd_server(&[("Verification code: ", "287082")], 1);
        let dir = tempfile::tempdir().unwrap();
        let known = known_hosts(dir.path(), &server);
        let file = myxterm_ssh::KnownHostsFile::load(&known).unwrap();
        let mut keys: Vec<String> = (file.lines_for_host("127.0.0.1", server.port()).iter())
            .filter_map(|l| l.key.as_ref().ok().map(|k| k.1.clone()))
            .collect();
        assert_eq!(keys.len(), 1);
        if !same_key {
            keys = vec!["SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into()];
        }
        let v = RealCodes {
            secrets: MemoryStore::new(),
            index: dir.path().join(myxterm_vault::otp::FILE_NAME),
        };
        let mut store = OtpStore::load(&v.index, &v.secrets).unwrap();
        let totp = Totp::parse(KEY).unwrap();
        store
            .bind(totp, "alice", "127.0.0.1", server.port(), &keys)
            .unwrap();
        let rows = store.list().to_vec();
        drop(store);
        let t = target(&server, "alice", known);
        let sign_in = SignIn {
            codes: rows,
            ..SignIn::default()
        };
        let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(Arc::new(v)));
        let notes = Arc::new(Mutex::new(Vec::new()));
        let seen = notes.clone();
        pane(rx, move |card| {
            seen.lock()
                .unwrap()
                .push(card.note.clone().unwrap_or_default());
            fill(card)
        });
        assert_eq!(connect(&t, broker).is_ok(), same_key);
        let notes = notes.lock().unwrap();
        assert_eq!(notes.len(), if same_key { 1 } else { 2 }, "{notes:?}");
        assert!(
            same_key || notes[1].contains("host key changed"),
            "{notes:?}"
        );
        assert!(!notes.iter().any(|n| n.contains("287082")));
    }
}

/// OTP_STORE_R2 N2 (M7): an attempt nobody started by hand has no card and reads nothing, with a code in its plan.
#[test]
fn an_unattended_broker_never_asks_for_a_code() {
    let server = kbd_server(&[("Verification code: ", "424242")], 1);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let v = codes(empty_vault(dir.path()), vec![]);
    let sign_in = SignIn {
        codes: vec![code_row(&server)],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::unattended(&t, sign_in, Some(v.clone()));
    let log = pane(rx, fill);
    assert!(connect(&t, broker).is_err());
    assert!(log.cards().is_empty(), "{:?}", log.cards());
    assert!(v.asked.lock().unwrap().is_empty());
}

/// OTP_STORE_R2 S5: one code answers one question of an attempt; a code that isn't ready can be asked for again.
#[test]
fn a_second_question_gets_no_code_and_waiting_counts_none() {
    let server = kbd_server(
        &[("Verification code: ", "424242"), ("New PIN code: ", "1")],
        1,
    );
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let wait = myxterm_vault::otp::NoCode::Wait(60);
    let v = codes(empty_vault(dir.path()), vec![Err(wait), Ok("424242")]);
    let sign_in = SignIn {
        codes: vec![code_row(&server)],
        ..SignIn::default()
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(v.clone()));
    let offers = Arc::new(Mutex::new(Vec::new()));
    let seen = offers.clone();
    pane(rx, move |card| {
        seen.lock().unwrap().push(card.code.is_some());
        match &card.code {
            Some(_) => fill(card),
            None => Reply::Answer(Answer::Responses(vec![Secret::new("1")])),
        }
    });
    connect(&t, broker).expect("the code, then typed");
    assert_eq!(*offers.lock().unwrap(), [true, true, false]);
}

// ---------------------------------------------------------------------------------------------------------------------
// SSH-002: the pane gets each attempt's record.

fn steps(a: &Attempt) -> Vec<StepKind> {
    a.hops
        .last()
        .unwrap()
        .steps
        .iter()
        .map(|s| s.kind)
        .collect()
}

/// The record comes before anything else, so a failure at once is in it; the Files panel's SFTP joins it; a tab on
/// the same connection has the connection's steps and a shell of its own.
#[test]
fn a_tab_has_its_attempts_record_and_a_duplicate_its_own() {
    use StepKind::*;
    let server = password_server(CANARY);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (_a, a_link, a_log) = tab_a(&server, &t);
    assert!(a_log.debug.lock().unwrap()[0].starts_with("Timeline("));
    let shell = [Tcp, KeyExchange, HostKey, SignIn, Channel, Pty, Shell];
    assert_eq!(steps(&a_log.attempt()), shell);
    // The fixture refuses SFTP, as a switch does.
    let rt = myxterm_sshterm::runtime().unwrap();
    let sftp = rt.block_on(myxterm_files::Channels::open_sftp(&a_link));
    assert!(sftp.is_err());
    let a = a_log.attempt();
    let last = a.hops[0].steps.last().unwrap();
    assert_eq!(last.kind, Sftp);
    assert_eq!(last.outcome, Outcome::Failed(Reason::RequestRefused));
    assert!(a.failure().is_none(), "the terminal works");

    let (_b, b_link, b_log) = tab_b(&t, &a_link);
    wait_for("B's link up", || b_link.is_up());
    let b = b_log.attempt();
    assert_eq!(steps(&b), shell);
    assert_eq!(b.shares, Some(a.at));
    assert_eq!(b.hops[0].steps[3], a.hops[0].steps[3], "one sign-in");
}

#[test]
fn a_refused_sign_in_is_in_the_panes_record_without_the_password() {
    let server = password_server("something-else");
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let (broker, rx) = UiBroker::new(&t, None, None);
    let log = pane(rx, type_password(CANARY));
    let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
    let _s = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
    wait_for("the failure", || !log.failures().is_empty());
    let a = log.attempt();
    let f = a.failure().unwrap();
    assert_eq!(
        (f.step, f.reason),
        (StepKind::SignIn, &Reason::SignInRefused)
    );
    assert!(!a.report(true).contains(CANARY) && !log.everything().contains(CANARY));
}

/// Stands in for the platform layer: records what it was asked to start and starts nothing.
#[derive(Default)]
struct NoStart {
    ready: Option<String>,
    started: Mutex<Vec<(myxterm_x_server::Mode, String)>>,
}

impl myxterm_x_server::Launcher for NoStart {
    fn ready(&self) -> Result<(), String> {
        self.ready.clone().map_or(Ok(()), Err)
    }
    fn launch(&self, l: &myxterm_x_server::Launch) -> Result<myxterm_x_server::Launched, String> {
        self.started
            .lock()
            .unwrap()
            .push((l.mode, l.mark.as_str().to_string()));
        Err("no start in this test".into())
    }
}

/// SSH-018: with MyXterm's own X server chosen, a remote window starts it once, in its mode and with the host's mark;
/// a PROD tab asks first and a no starts nothing; no other X server is looked for or used instead.
#[test]
fn a_remote_window_starts_our_own_x_server_and_prod_asks_first() {
    use myxterm_ssh::X11Mode;
    use myxterm_x_server::{Mode, NotStarted};
    let key = ed25519(35);
    struct Case {
        mode: X11Mode,
        prod: bool,
        yes: bool,
        starts: Option<(Mode, &'static str)>,
        card: Option<&'static str>,
        says: &'static str,
    }
    let cases = [
        Case {
            mode: X11Mode::Untrusted,
            prod: false,
            yes: false,
            starts: Some((Mode::Limited, "127.0.0.1 [X11] | ")),
            card: None,
            says: "no start in this test",
        },
        Case {
            mode: X11Mode::Trusted,
            prod: true,
            yes: true,
            starts: Some((Mode::Full, "PROD 127.0.0.1 [X11] | ")),
            card: Some("x-server alice@127.0.0.1 full:true"),
            says: "no start in this test",
        },
        Case {
            mode: X11Mode::Untrusted,
            prod: true,
            yes: false,
            starts: None,
            card: Some("x-server alice@127.0.0.1 full:false"),
            says: "wasn't started",
        },
    ];
    for c in cases {
        let server = TestServer::start(
            1,
            ServerOpts {
                methods: vec![MethodKind::PublicKey],
                accepted_key: Some(key.public_key().clone()),
                ..Default::default()
            },
        );
        let dir = tempfile::tempdir().unwrap();
        let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
        t.hop.identity_files = vec![support::write_key(dir.path(), "id", &key)];
        t.x11 = Some(c.mode);
        let launcher = Arc::new(NoStart::default());
        t.x11_own = Some(myxterm_sshterm::own_x::OwnX {
            prod: c.prod,
            launcher: launcher.clone(),
        });
        let (broker, rx) = UiBroker::new(&t, None, None);
        let yes = c.yes;
        let log = pane(rx, move |_| Reply::Confirm(yes));
        let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
        let _s = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
        wait_for("connected", || *log.connected.lock().unwrap() == 1);
        wait_for("the note", || {
            log.notes()
                .iter()
                .any(|n| n.contains("MyXterm's own X server"))
        });
        assert!(launcher.started.lock().unwrap().is_empty(), "lazily");

        let ev = server.events();
        let req = ev.iter().find(|e| e.starts_with("x11-req:")).unwrap();
        let hex = req.split(':').nth(3).unwrap();
        let cookie: Vec<u8> = (0..16)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        let handle = server.handles.lock().unwrap().last().cloned().unwrap();
        let program = || {
            myxterm_sshterm::runtime().unwrap().block_on(async {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let ch = handle.channel_open_x11("127.0.0.1", 40000).await.unwrap();
                let mut st = ch.into_stream();
                let hello = myxterm_ssh::x11::setup::client_packet(
                    b'l',
                    myxterm_ssh::x11::setup::NAME,
                    &cookie,
                );
                st.write_all(&hello).await.unwrap();
                let mut rest = Vec::new();
                tokio::time::timeout(Duration::from_secs(10), st.read_to_end(&mut rest))
                    .await
                    .expect("the channel is closed")
                    .unwrap();
            });
        };
        let seat = log.x_seat.lock().unwrap().clone().expect("a seat");
        if c.prod {
            // What a sign-in script starts, before anybody typed: refused with one line and no card.
            program();
            program();
            let early = |n: &String| *n == NotStarted::Early.text();
            wait_for("the line", || log.notes().iter().any(early));
            assert_eq!(log.notes().iter().filter(|n| early(n)).count(), 1);
            assert_eq!(
                *log.actions.lock().unwrap(),
                [myxterm_sshterm::NoteAction::StartXServer(NotStarted::Early)]
            );
            assert!(log.cards().is_empty() && launcher.started.lock().unwrap().is_empty());
        }
        seat.person_typed();
        // The second window finds no X server: nothing more is started, asked or said.
        program();
        program();
        assert!(!seat.is_running());
        let said = |what: &str| log.notes().iter().filter(|n| n.contains(what)).count();
        wait_for(c.says, || said(c.says) == 1);
        let started: Vec<_> = launcher.started.lock().unwrap().clone();
        let expected: Vec<_> = c.starts.iter().map(|(m, h)| (*m, h.to_string())).collect();
        assert_eq!(started, expected);
        let cards: Vec<String> = log.cards();
        assert_eq!(cards.len(), usize::from(c.card.is_some()), "{cards:?}");
        if let Some(card) = c.card {
            assert!(cards[0].starts_with(card), "{cards:?}");
        }
        // The line's button asks again after a no, and never after a failure.
        let refused = c.prod && !c.yes;
        if refused {
            seat.start();
            wait_for("the card again", || log.cards().len() == 2);
            wait_for("the line again", || said(c.says) == 2);
        }
        let last = log.actions.lock().unwrap().last().copied();
        assert_eq!(
            last,
            c.prod
                .then_some(myxterm_sshterm::NoteAction::StartXServer(if refused {
                    NotStarted::No
                } else {
                    NotStarted::Early
                }))
        );
    }

    // Not installed: said when connecting, the shell opens, the server isn't asked for X11.
    let server = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(RIGHT.into()),
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
    t.x11 = Some(X11Mode::Untrusted);
    t.x11_own = Some(myxterm_sshterm::own_x::OwnX {
        prod: false,
        launcher: Arc::new(NoStart {
            ready: Some("it isn't installed".into()),
            ..Default::default()
        }),
    });
    let (_s, _, log) = open_tab(&t, None);
    wait_for("the note", || {
        log.notes().iter().any(|n| n == "it isn't installed")
    });
    assert_eq!(server.count("x11-req"), 0, "{:?}", server.events());
}

/// Gate R2, M3: a host that drops the connection must not get another go at the X server while nobody is there. After an
/// automatic reconnect it isn't started and X11 isn't even asked for, PROD or not; the note offers a reconnect by hand,
/// and that one has the X server again.
#[test]
fn an_automatic_reconnect_never_brings_our_own_x_server_back() {
    let key = ed25519(36);
    for (prod, unattended) in [(false, true), (true, true), (false, false)] {
        let server = TestServer::start(
            1,
            ServerOpts {
                methods: vec![MethodKind::PublicKey],
                accepted_key: Some(key.public_key().clone()),
                ..Default::default()
            },
        );
        let dir = tempfile::tempdir().unwrap();
        let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
        t.hop.identity_files = vec![support::write_key(dir.path(), "id", &key)];
        t.unattended = unattended;
        t.x11 = Some(myxterm_ssh::X11Mode::Untrusted);
        let launcher = Arc::new(NoStart::default());
        t.x11_own = Some(myxterm_sshterm::own_x::OwnX {
            prod,
            launcher: launcher.clone(),
        });
        let (broker, rx) = UiBroker::new(&t, None, None);
        let log = pane(rx, move |_| Reply::Confirm(true));
        let spec = myxterm_sshterm::stream_spec(&t, broker, (100, 30));
        let _s = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
        wait_for("connected", || *log.connected.lock().unwrap() == 1);
        wait_for("the note", || {
            log.notes().iter().any(|n| n.contains("X server"))
        });
        let offers = log.actions.lock().unwrap().clone();
        let asked = server.count("x11-req");
        if unattended {
            assert_eq!((asked, launcher.started.lock().unwrap().len()), (0, 0));
            assert!(
                log.notes()
                    .iter()
                    .any(|n| n.contains("reconnected by itself"))
            );
            assert_eq!(offers, [myxterm_sshterm::NoteAction::Reconnect]);
        } else {
            assert_eq!((asked, offers.len()), (1, 0));
        }
        assert!(log.cards().is_empty(), "nobody is asked");
    }
}

/// Gate R2, SHOULD 4: a tab that is marked PROD while it is open loses the X server that was started without its question,
/// whether the mark comes before the X server is set up or later.
#[test]
fn a_tab_that_becomes_prod_loses_our_own_x_server() {
    for early in [true, false] {
        let server = TestServer::start(
            1,
            ServerOpts {
                methods: vec![MethodKind::Password],
                password: Some(RIGHT.into()),
                ..Default::default()
            },
        );
        let dir = tempfile::tempdir().unwrap();
        let mut t = target(&server, "alice", known_hosts(dir.path(), &server));
        t.x11 = Some(myxterm_ssh::X11Mode::Untrusted);
        let launcher = Arc::new(NoStart::default());
        t.x11_own = Some(myxterm_sshterm::own_x::OwnX {
            prod: false,
            launcher: launcher.clone(),
        });
        let link = myxterm_sshterm::EngineLink::default();
        if early {
            link.became_prod();
        }
        let (broker, rx) = UiBroker::new(&t, None, None);
        let log = pane(rx, type_password(RIGHT));
        let spec = myxterm_sshterm::stream_spec_linked(&t, broker, (100, 30), link.clone());
        let _s = Session::spawn_stream(spec, SIZE, |_| {}).unwrap();
        wait_for("the link", || link.is_up());
        let said = || {
            let n = log.notes();
            n.iter().filter(|n| n.contains("is PROD now")).count()
        };
        if !early {
            assert_eq!(said(), 0);
            link.became_prod();
        }
        wait_for("the line", || said() == 1);

        let ev = server.events();
        let req = ev.iter().find(|e| e.starts_with("x11-req:")).unwrap();
        let hex = req.split(':').nth(3).unwrap();
        let cookie: Vec<u8> = (0..16)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
            .collect();
        let handle = server.handles.lock().unwrap().last().cloned().unwrap();
        myxterm_sshterm::runtime().unwrap().block_on(async {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let Ok(ch) = handle.channel_open_x11("127.0.0.1", 40000).await else {
                return;
            };
            let mut st = ch.into_stream();
            let hello = myxterm_ssh::x11::setup::client_packet(
                b'l',
                myxterm_ssh::x11::setup::NAME,
                &cookie,
            );
            st.write_all(&hello).await.unwrap();
            let mut rest = Vec::new();
            tokio::time::timeout(Duration::from_secs(10), st.read_to_end(&mut rest))
                .await
                .expect("the channel is closed")
                .unwrap();
        });
        assert!(launcher.started.lock().unwrap().is_empty());
        assert_eq!(said(), 1, "once");
    }
}
