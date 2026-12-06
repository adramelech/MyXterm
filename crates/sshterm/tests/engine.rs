//! Built-in-engine SSH tabs against the in-process russh server of crates/ssh: a real `Session` grid on the engine
//! stream, the UiBroker's cards answered by a fake pane thread, and the stored-credential release rules
//! (DES-005 §9.11 release-gate tests). Canary secrets are checked against everything a pane, a log or an error
//! could show.

#[path = "../../ssh/tests/support/mod.rs"]
mod support;

use myxterm_ssh::{AgentSource, Answer, KnownHosts, PromptKind, PromptKindTag, Secret};
use myxterm_sshterm::{
    Ask, Card, CredentialPlan, Failure, HardStop, Hop, JumpCredential, ProxyCredential,
    RememberOffer, RememberSlot, Reply, Request, SignIn, Target, UiBroker, Vault,
};
use myxterm_terminal::{Palette, Session, Size};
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
    failures: Arc<Mutex<Vec<Failure>>>,
    connected: Arc<Mutex<usize>>,
    /// Every `Request::Remembered`.
    remembered: Arc<Mutex<Vec<Remembered>>>,
}

impl PaneLog {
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
                Request::Note(n) => l.notes.lock().unwrap().push(n.text),
                Request::Failed(f) => l.failures.lock().unwrap().push(f),
                Request::Connected(_) => *l.connected.lock().unwrap() += 1,
                Request::Remembered {
                    hop,
                    session,
                    credential,
                    label,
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
        id: id.into(),
        label: "lab-root".into(),
        username: username.map(String::from),
        require_presence: false,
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
            stop: HardStop::Changed { expected, got, .. },
        } => {
            assert!(hop.is_target());
            assert_eq!(expected, &other.fingerprint());
            assert_eq!(got, &server.host_key.fingerprint());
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
        host: "127.0.0.1".into(),
        port: server.port(),
        user: user.into(),
        session: session.into(),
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
    let server = password_server(RIGHT);
    let dir = tempfile::tempdir().unwrap();
    let t = target(&server, "alice", known_hosts(dir.path(), &server));
    let store = empty_vault(dir.path());
    let (broker, rx) = UiBroker::with_sign_in(&t, SignIn::default(), Some(store.clone()));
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
    assert!(
        cards[0].contains("no-remember:Save this connection as a session"),
        "{cards:?}"
    );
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
            port: server.port(),
            user: "jumper".into(),
            plan: CredentialPlan {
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
        remember: vec![slot(&server, "jumper", "jump-session")],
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
            .any(|n| n.contains("won't answer such questions again")),
        "{:?}",
        log.notes()
    );

    let (broker, rx) = UiBroker::new(&t, Some(plan(&id, None)), Some(store.clone()));
    let log2 = pane(rx, kbd_answer(&[RIGHT]));
    connect(&t, broker).expect("second connect");
    assert_eq!(server.count("kbd:round0:bad"), 1, "never sent again");
    let cards = log2.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(
        cards[0].contains("isn't used for keyboard-interactive questions again"),
        "{cards:?}"
    );
    assert!(!log.everything().contains(CANARY) && !log2.everything().contains(CANARY));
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
