//! Passwords from a password manager while signing in (VAULT-102): the engine against the in-process server, a manager
//! that is a few lines of this file, and a pane that says what a person would press. No real manager, no real keychain.
//! Not on Windows, where a login can't point to a manager yet (`external::SUPPORTED`): goes with `ON_WINDOWS` there.

#![cfg(unix)]

#[path = "../../ssh/tests/support/mod.rs"]
mod support;

use myxterm_ssh::{AgentSource, Answer, PromptKindTag, Secret};
use myxterm_sshterm::{
    Ask, CredentialPlan, Failure, Hop, JumpCredential, ManagerCard, Managers, RememberOffer,
    RememberSlot, Reply, Request, SignIn, Target, UiBroker,
};
use myxterm_terminal::{Session, Size};
use myxterm_vault::at_sign_in::{Choice, Phase, Stop};
use myxterm_vault::{
    BitwardenField, CliText, Credential, CredentialStore, Error, ExecIdentity, ExternalRef,
    FetchContext, Kind, MemoryStore, Problem, Provider, ProviderKind, Providers,
    Secret as VaultSecret, Version, external::Told,
};
use russh::MethodKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use support::{ServerOpts, TestServer};

const CANARY: &str = "CANARY-manager-71c2-never-shown";
const DB_PASSWORD: &str = "CANARY-database-0b9e-never-shown";
const ONE: ProviderKind = ProviderKind::OnePassword;

type Given = Result<VaultSecret, Error>;
type Answering = dyn Fn(usize, &FetchContext<'_>) -> Given + Send + Sync;

/// A manager: counts its runs, answers as the test says.
struct Fake {
    kind: ProviderKind,
    runs: Arc<AtomicUsize>,
    locked: Arc<AtomicBool>,
    missing: Arc<AtomicBool>,
    /// The key a person pasted.
    session: Arc<Mutex<Option<Vec<u8>>>>,
    confirmed: Mutex<Option<ExecIdentity>>,
    answer: Arc<Answering>,
}

fn program(kind: ProviderKind) -> ExecIdentity {
    ExecIdentity {
        provider: kind,
        found_at: "/fake/bin/cli".into(),
        canonical: "/fake/bin/cli".into(),
        executed: "/fake/bin/cli".into(),
        standard_dir: true,
        owner_uid: Some(0),
        owner_name: None,
        dev: 1,
        ino: 2,
        size: 3,
        mtime_secs: 4,
        mtime_nanos: 5,
        file_id: None,
        owner_sid: None,
    }
}

impl Provider for Fake {
    fn kind(&self) -> ProviderKind {
        self.kind
    }
    fn identity(&self) -> Result<ExecIdentity, Error> {
        match self.missing.load(Ordering::SeqCst) {
            true => Err(Error::NotInstalled("not here".into())),
            false => Ok(program(self.kind)),
        }
    }
    fn set_session(&self, key: Option<VaultSecret>) {
        self.locked.store(key.is_none(), Ordering::SeqCst);
        *self.session.lock().unwrap() = key.map(|k| k.expose().to_vec());
    }
    fn confirmed(&self) -> Option<ExecIdentity> {
        self.confirmed.lock().unwrap().clone()
    }
    fn set_confirmed(&self, identity: Option<ExecIdentity>) {
        *self.confirmed.lock().unwrap() = identity;
    }
    fn available(&self) -> Result<Version, Error> {
        Err(Error::Unsupported)
    }
    fn joinable(&self, _: &ExternalRef) -> bool {
        true
    }
    fn ready(&self) -> Result<(), Error> {
        match self.locked.load(Ordering::SeqCst) {
            true => Err(Error::Locked {
                provider: self.kind,
                cli_text: CliText::None,
            }),
            false => Ok(()),
        }
    }
    fn fetch(&self, _: &ExternalRef, ctx: &FetchContext<'_>) -> Given {
        let n = self.runs.fetch_add(1, Ordering::SeqCst) + 1;
        (self.answer)(n, ctx)
    }
}

type Store = Mutex<CredentialStore<MemoryStore>>;

struct Lab {
    dir: tempfile::TempDir,
    store: Arc<Store>,
    id: String,
    kind: ProviderKind,
    runs: Arc<AtomicUsize>,
    locked: Arc<AtomicBool>,
    missing: Arc<AtomicBool>,
    session: Arc<Mutex<Option<Vec<u8>>>>,
}

impl Lab {
    fn new(
        kind: ProviderKind,
        hosts: &[&str],
        answer: impl Fn(usize, &FetchContext<'_>) -> Given + Send + Sync + 'static,
    ) -> Lab {
        Lab::with(kind, hosts, true, answer)
    }

    fn with(
        kind: ProviderKind,
        hosts: &[&str],
        confirmed: bool,
        answer: impl Fn(usize, &FetchContext<'_>) -> Given + Send + Sync + 'static,
    ) -> Lab {
        let dir = tempfile::tempdir().unwrap();
        let (runs, locked) = (Arc::new(AtomicUsize::new(0)), Arc::default());
        let (missing, session) = (Arc::default(), Arc::default());
        let answer: Arc<Answering> = Arc::new(answer);
        let fake = |k: ProviderKind| {
            Box::new(Fake {
                kind: k,
                runs: runs.clone(),
                locked: Arc::clone(&locked),
                missing: Arc::clone(&missing),
                session: Arc::clone(&session),
                confirmed: Mutex::default(),
                answer: answer.clone(),
            }) as Box<dyn Provider>
        };
        let providers = Providers::new(
            fake(ProviderKind::OnePassword),
            fake(ProviderKind::Bitwarden),
            fake(ProviderKind::KeePassXc),
        );
        let mut store =
            CredentialStore::load(dir.path().join("credentials.toml"), MemoryStore::new())
                .unwrap()
                .with_providers(Arc::new(providers));
        if confirmed {
            store.confirm_provider(&program(kind)).unwrap();
        }
        let mut c = Credential::new("lab-root", Kind::Password);
        c.username = Some("alice".into());
        c.hosts = hosts.iter().map(|h| h.to_string()).collect();
        c.source = Some(match kind {
            ProviderKind::OnePassword => ExternalRef::OnePassword {
                item_ref: "op://Lab/db/password".into(),
            },
            ProviderKind::Bitwarden => ExternalRef::Bitwarden {
                item_id: "0b2c5f3e-1a2b-4c3d-9e8f-0123456789ab".into(),
                field: BitwardenField::Password,
            },
            ProviderKind::KeePassXc => {
                let db = dir.path().join("servers.kdbx");
                std::fs::write(&db, b"not a database").unwrap();
                ExternalRef::KeePassXc {
                    database_path: db,
                    entry_path: "Lab/db".into(),
                }
            }
        });
        let id = store.add_external(c).unwrap();
        Lab {
            dir,
            store: Arc::new(Mutex::new(store)),
            id,
            kind,
            runs,
            locked,
            missing,
            session,
        }
    }

    fn runs(&self) -> usize {
        self.runs.load(Ordering::SeqCst)
    }

    fn plan(&self) -> CredentialPlan {
        CredentialPlan {
            still: Default::default(),
            id: self.id.clone(),
            label: "lab-root".into(),
            username: Some("alice".into()),
            require_presence: false,
            unproven: false,
            external: Some(self.kind),
        }
    }

    fn sign_in(&self, managers: Managers) -> SignIn {
        SignIn {
            target: Some(self.plan()),
            managers,
            ..SignIn::default()
        }
    }

    fn target(&self, server: &TestServer) -> Target {
        let mut t = Target::new(
            Hop::new("127.0.0.1", server.port(), "alice"),
            vec![known(self.dir.path(), &[server])],
        );
        t.agent = AgentSource::Disabled;
        t.timeout = Some(Duration::from_secs(10));
        t
    }
}

fn known(dir: &Path, servers: &[&TestServer]) -> PathBuf {
    let p = dir.join("known_hosts");
    let lines: String = (servers.iter())
        .map(|s| format!("[127.0.0.1]:{} {}\n", s.port(), s.host_key.to_openssh()))
        .collect();
    std::fs::write(&p, lines).unwrap();
    p
}

fn gives(pw: &'static str) -> impl Fn(usize, &FetchContext<'_>) -> Given + Send + Sync {
    move |_, _| Ok(VaultSecret::from_slice(pw.as_bytes()))
}

fn server(pw: &str) -> TestServer {
    TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(pw.into()),
            ..Default::default()
        },
    )
}

#[derive(Clone, Default)]
struct Seen {
    /// Every manager card's phase.
    phases: Arc<Mutex<Vec<Phase>>>,
    last: Arc<Mutex<Option<ManagerCard>>>,
    /// The other cards, with their notes and what they offer to remember.
    others: Arc<Mutex<Vec<String>>>,
    notes: Arc<Mutex<Vec<String>>>,
    failures: Arc<Mutex<Vec<Failure>>>,
    debug: Arc<Mutex<String>>,
}

impl Seen {
    fn phases(&self) -> Vec<Phase> {
        self.phases.lock().unwrap().clone()
    }
    /// Those that want something of a person.
    fn questions(&self) -> Vec<Phase> {
        (self.phases().into_iter())
            .filter(|p| !matches!(p, Phase::Working | Phase::Slow | Phase::Holding))
            .collect()
    }
    fn others(&self) -> Vec<String> {
        self.others.lock().unwrap().clone()
    }
}

/// What the person does with a manager's card. `None`: nothing, the card stays.
type Press = Option<Reply>;

fn press(c: Choice) -> Press {
    Some(Reply::Manager(c))
}

/// A pane: `person` answers a manager's cards, `typed` the ordinary password card.
fn pane(
    mut rx: tokio::sync::mpsc::Receiver<Request>,
    typed: Option<&'static str>,
    mut person: impl FnMut(&ManagerCard) -> Press + Send + 'static,
) -> Seen {
    let seen = Seen::default();
    let s = seen.clone();
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        while let Some(r) = rx.blocking_recv() {
            s.debug.lock().unwrap().push_str(&format!("{r:?}\n"));
            match r {
                Request::Card(card) => match &card.ask {
                    Ask::Manager(m) => {
                        s.phases.lock().unwrap().push(m.at.phase());
                        *s.last.lock().unwrap() = Some((**m).clone());
                        match person(m) {
                            Some(r) => card.answer(r),
                            None => kept.push(card),
                        }
                    }
                    Ask::Ssh(p) => {
                        let tag = p.kind.tag();
                        let remember = match &card.remember {
                            RememberOffer::None => "",
                            _ => " offers",
                        };
                        (s.others.lock().unwrap()).push(format!(
                            "{tag:?}{remember} | {}",
                            card.note.as_deref().unwrap_or("")
                        ));
                        let reply = match (tag, typed) {
                            (PromptKindTag::HostKey, _) => Answer::AcceptHostKey,
                            (PromptKindTag::Password, Some(pw)) => Answer::Secret(Secret::new(pw)),
                            (PromptKindTag::KeyboardInteractive, Some(pw)) => {
                                Answer::Responses(vec![Secret::new(pw)])
                            }
                            _ => Answer::Cancel,
                        };
                        card.answer(Reply::Answer(reply));
                    }
                    other => panic!("{other:?}"),
                },
                Request::Note(n) => s.notes.lock().unwrap().push(n.text),
                Request::Failed(f) => s.failures.lock().unwrap().push(f),
                _ => {}
            }
        }
    });
    seen
}

fn connect(t: &Target, broker: Arc<UiBroker>) -> myxterm_ssh::Result<myxterm_ssh::Connection> {
    myxterm_sshterm::runtime()
        .unwrap()
        .block_on(myxterm_ssh::connect(t.connect_config(), broker))
}

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The whole way of a tab, the step before the connection included.
fn open(t: &Target, broker: Arc<UiBroker>) -> Session {
    const SIZE: Size = Size {
        cols: 100,
        rows: 30,
        cell_width: 8,
        cell_height: 16,
    };
    let spec = myxterm_sshterm::stream_spec(t, broker, (100, 30));
    Session::spawn_stream(spec, SIZE, |_| {}).unwrap()
}

#[test]
fn it_is_fetched_at_the_sign_in_and_sent_once() {
    let (srv, lab) = (server(CANARY), Lab::new(ONE, &["127.0.0.1"], gives(CANARY)));
    let t = lab.target(&srv);
    let (broker, rx) = UiBroker::with_sign_in(
        &t,
        lab.sign_in(Managers::OnConnect),
        Some(lab.store.clone()),
    );
    let seen = pane(rx, None, |_| None);
    connect(&t, broker.clone()).expect("signed in");
    assert_eq!(lab.runs(), 1);
    assert_eq!(srv.count("auth:password"), 1);
    assert!(seen.questions().is_empty() && seen.others().is_empty());
    assert!(!broker.asked_for_credentials());
    assert!(!seen.debug.lock().unwrap().contains(CANARY));
    assert!(!format!("{broker:?}").contains(CANARY));
    assert!(!srv.events().join("\n").contains(CANARY));
}

#[test]
fn no_manager_runs_where_nobody_asked_for_the_connection() {
    let srv = server(CANARY);
    let lab = Lab::new(ONE, &["127.0.0.1"], gives(CANARY));
    // Not switched on for this kind of connection.
    let t = lab.target(&srv);
    let (broker, rx) = UiBroker::with_sign_in(
        &t,
        lab.sign_in(Managers::default()),
        Some(lab.store.clone()),
    );
    let seen = pane(rx, None, |_| None);
    connect(&t, broker).unwrap_err();
    assert!(seen.phases().is_empty());
    assert!(
        seen.others()[0].contains("comes from 1Password"),
        "{:?}",
        seen.others()
    );
    // A tunnel's automatic attempt.
    let (broker, rx) = UiBroker::unattended(
        &t,
        lab.sign_in(Managers::OnConnect),
        Some(lab.store.clone()),
    );
    let seen = pane(rx, None, |_| None);
    connect(&t, broker).unwrap_err();
    assert!(seen.phases().is_empty() && seen.others().is_empty());
    // An automatic reconnect of a tab, with the step before the connection.
    let mut t = lab.target(&srv);
    t.unattended = true;
    let (broker, rx) = UiBroker::with_sign_in(
        &t,
        lab.sign_in(Managers::OnConnect),
        Some(lab.store.clone()),
    );
    let seen = pane(rx, None, |_| None);
    let _session = open(&t, broker);
    wait_for("the end", || !seen.failures.lock().unwrap().is_empty());
    assert!(seen.phases().is_empty() && seen.others().is_empty());
    assert_eq!(lab.runs(), 0);
    assert_eq!(srv.count("auth:password"), 0);
}

#[test]
fn without_a_fresh_press_a_person_is_asked_before_anything_runs() {
    for case in ["ask", "prod", "presence"] {
        let srv = server(CANARY);
        let lab = Lab::new(ONE, &["127.0.0.1"], gives(CANARY));
        let t = lab.target(&srv);
        let sign_in = || {
            let mut s = lab.sign_in(match case {
                "ask" => Managers::Ask,
                _ => Managers::OnConnect,
            });
            s.prod = case == "prod";
            s.target.as_mut().unwrap().require_presence = case == "presence";
            s
        };
        let runs = lab.runs.clone();
        let (broker, rx) = UiBroker::with_sign_in(&t, sign_in(), Some(lab.store.clone()));
        let seen = pane(rx, None, move |m| match m.at.phase() {
            Phase::Consent => {
                assert_eq!(runs.load(Ordering::SeqCst), 0);
                press(Choice::Allow)
            }
            _ => None,
        });
        connect(&t, broker).unwrap_or_else(|e| panic!("{case}: {e}"));
        assert_eq!(seen.questions(), [Phase::Consent], "{case}");
        assert_eq!(lab.runs(), 1);

        // Cancel ends the sign-in: no other card, no run, nothing sent.
        let sent = srv.count("auth:password");
        let (broker, rx) = UiBroker::with_sign_in(&t, sign_in(), Some(lab.store.clone()));
        let seen = pane(rx, Some(CANARY), |_| press(Choice::Cancel));
        connect(&t, broker).unwrap_err();
        assert!(seen.others().is_empty());

        // Typing it leaves the manager alone.
        let (broker, rx) = UiBroker::with_sign_in(&t, sign_in(), Some(lab.store.clone()));
        let seen = pane(rx, Some(CANARY), |_| press(Choice::TypePassword));
        connect(&t, broker).expect("typed");
        assert_eq!(seen.others(), ["Password | "]);
        assert_eq!(srv.count("auth:password"), sent + 1);
        assert_eq!(lab.runs(), 1);
    }
}

#[test]
fn every_failure_has_its_state_and_sends_nothing() {
    type Case = (ProviderKind, fn() -> Error, Stop);
    fn failed(k: ProviderKind, problem: Problem, text: &str) -> Error {
        Error::Provider {
            provider: k,
            problem,
            cli_text: match text {
                "" => CliText::None,
                t => CliText::Text(t.into()),
            },
        }
    }
    let cases: [Case; 9] = [
        (ONE, || Error::Timeout("x".into()), Stop::TooSlow),
        (
            ONE,
            || failed(ONE, Problem::Told(Told::Denied), "words"),
            Stop::Denied,
        ),
        (
            ONE,
            || failed(ONE, Problem::Told(Told::AppClosed), ""),
            Stop::AppClosed,
        ),
        (
            ProviderKind::Bitwarden,
            || failed(ProviderKind::Bitwarden, Problem::SignedOut, ""),
            Stop::NotSignedIn,
        ),
        (
            ProviderKind::Bitwarden,
            || Error::Locked {
                provider: ProviderKind::Bitwarden,
                cli_text: CliText::None,
            },
            Stop::Locked,
        ),
        (ONE, || failed(ONE, Problem::Empty, ""), Stop::NotAPassword),
        (
            ONE,
            || failed(ONE, Problem::BadValue, ""),
            Stop::NotAPassword,
        ),
        (ONE, || failed(ONE, Problem::Busy, ""), Stop::QueueFull),
        (
            ONE,
            || failed(ONE, Problem::Exit(Some(7)), "words of tomorrow"),
            Stop::Failed,
        ),
    ];
    let srv = server(CANARY);
    for (kind, error, stop) in cases {
        let lab = Lab::new(kind, &["127.0.0.1"], move |_, _| Err(error()));
        let t = lab.target(&srv);
        // Even a second login of the same session would not be tried: the server hears nothing.
        let before = srv.count("auth:password");
        let (broker, rx) = UiBroker::with_sign_in(
            &t,
            lab.sign_in(Managers::OnConnect),
            Some(lab.store.clone()),
        );
        let seen = pane(rx, None, |m| match m.at.phase() {
            Phase::Stopped(_) => press(Choice::Cancel),
            _ => None,
        });
        connect(&t, broker).unwrap_err();
        assert_eq!(seen.questions(), [Phase::Stopped(stop)], "{stop:?}");
        assert_eq!(lab.runs(), 1, "{stop:?}: never again by itself");
        assert_eq!(srv.count("auth:password"), before, "{stop:?}");
        assert!(seen.others().is_empty());
    }
}

#[test]
fn a_program_nobody_confirmed_never_runs() {
    let srv = server(CANARY);
    let lab = Lab::with(ONE, &["127.0.0.1"], false, gives(CANARY));
    let t = lab.target(&srv);
    let (broker, rx) = UiBroker::with_sign_in(
        &t,
        lab.sign_in(Managers::OnConnect),
        Some(lab.store.clone()),
    );
    let (events, store) = (srv.log.clone(), lab.store.clone());
    let mut presses = 0;
    let seen = pane(rx, None, move |m| {
        if m.at.phase() == Phase::Working {
            return None;
        }
        // Before the connection is made: the server doesn't wait for a visit to Credentials.
        presses += 1;
        assert!(events.lock().unwrap().is_empty());
        assert_eq!(m.program.as_deref(), Some(Path::new("/fake/bin/cli")));
        if presses == 2 {
            // Confirmed in Credentials meanwhile.
            (store.lock().unwrap().confirm_provider(&program(ONE))).unwrap();
        }
        press(Choice::TryAgain)
    });
    let _session = open(&t, broker);
    wait_for("the shell", || srv.count("shell") == 1);
    assert_eq!(seen.questions(), [Phase::Stopped(Stop::NotTrusted); 2]);
    assert_eq!(lab.runs(), 1);
}

#[test]
fn a_locked_manager_is_said_before_the_connection() {
    let srv = server(CANARY);
    let lab = Lab::new(ProviderKind::Bitwarden, &["127.0.0.1"], gives(CANARY));
    lab.locked.store(true, Ordering::SeqCst);
    let t = lab.target(&srv);
    let (broker, rx) = UiBroker::with_sign_in(
        &t,
        lab.sign_in(Managers::OnConnect),
        Some(lab.store.clone()),
    );
    let events = srv.log.clone();
    let seen = pane(rx, Some(CANARY), move |_| {
        assert!(events.lock().unwrap().is_empty());
        press(Choice::TypePassword)
    });
    let _session = open(&t, broker);
    wait_for("the shell", || srv.count("shell") == 1);
    assert_eq!(seen.phases(), [Phase::Stopped(Stop::Locked)]);
    // Said once: at the password question the person types.
    assert_eq!(seen.others(), ["Password | "]);
    assert_eq!(lab.runs(), 0);

    // Cancel there makes no connection at all.
    let before = srv.events().len();
    let (broker, rx) = UiBroker::with_sign_in(
        &t,
        lab.sign_in(Managers::OnConnect),
        Some(lab.store.clone()),
    );
    let seen = pane(rx, Some(CANARY), |_| press(Choice::Cancel));
    let _session = open(&t, broker);
    wait_for("the end", || !seen.failures.lock().unwrap().is_empty());
    assert_eq!(srv.events().len(), before);
}

/// Takes the typed database password, as `keepassxc-cli` does.
fn database(n: usize, ctx: &FetchContext<'_>) -> Given {
    let typed = ctx.unlock.and_then(|f| f(ProviderKind::KeePassXc, "x"));
    assert!(typed.is_some(), "run {n} without a password");
    match typed.unwrap().expose() == DB_PASSWORD.as_bytes() {
        true => Ok(VaultSecret::from_slice(CANARY.as_bytes())),
        false => Err(Error::Provider {
            provider: ProviderKind::KeePassXc,
            problem: Problem::Told(Told::WrongPassword),
            cli_text: CliText::None,
        }),
    }
}

#[test]
fn the_database_password_is_asked_before_the_connection_and_once_more_when_wrong() {
    let srv = server(CANARY);
    let lab = Lab::new(ProviderKind::KeePassXc, &["127.0.0.1"], database);
    let t = lab.target(&srv);
    let sign_in = lab.sign_in(Managers::Ask);
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(lab.store.clone()));
    let events = srv.log.clone();
    let seen = pane(rx, None, move |m| match m.at.phase() {
        Phase::DatabasePassword { again: false } => {
            assert!(events.lock().unwrap().is_empty());
            assert_eq!(m.database.as_deref(), Some("servers.kdbx"));
            assert!(m.program.is_some());
            Some(Reply::DatabasePassword(Secret::new("mistyped")))
        }
        Phase::DatabasePassword { again: true } => {
            Some(Reply::DatabasePassword(Secret::new(DB_PASSWORD)))
        }
        _ => None,
    });
    let _session = open(&t, broker);
    wait_for("the shell", || srv.count("shell") == 1);
    assert_eq!(
        seen.questions(),
        [
            Phase::DatabasePassword { again: false },
            Phase::DatabasePassword { again: true }
        ]
    );
    assert_eq!(lab.runs(), 2);
    let all = seen.debug.lock().unwrap().clone();
    assert!(!all.contains(DB_PASSWORD) && !all.contains(CANARY));

    // Wrong twice: it ends there.
    let (broker, rx) =
        UiBroker::with_sign_in(&t, lab.sign_in(Managers::Ask), Some(lab.store.clone()));
    let before = srv.count("auth:password");
    let seen = pane(rx, None, |m| match m.at.phase() {
        Phase::DatabasePassword { .. } => Some(Reply::DatabasePassword(Secret::new("no"))),
        Phase::Stopped(_) => press(Choice::Cancel),
        _ => None,
    });
    connect(&t, broker).unwrap_err();
    assert_eq!(
        seen.questions().last(),
        Some(&Phase::Stopped(Stop::WrongPassword))
    );
    assert_eq!(lab.runs(), 4);
    assert_eq!(srv.count("auth:password"), before);
}

#[test]
fn a_refused_password_is_never_sent_again_without_a_press() {
    let srv = server(CANARY);
    // The press is for this sign-in: for every other tab the login stays refused until a server accepts it
    // (PASSWORD_MANAGERS_CODE_R1, S4). Looked at while the manager runs again: its card may never be drawn, a quick
    // answer comes first.
    let vault = Arc::new(OnceLock::<(Arc<Store>, String)>::new());
    let (refused_meanwhile, theirs) = (Arc::new(AtomicBool::new(false)), vault.clone());
    let noted = refused_meanwhile.clone();
    // Changed in the manager between the two presses.
    let lab = Lab::new(ONE, &["127.0.0.1"], move |n, _| {
        if n == 1 {
            return Ok(VaultSecret::from_slice(b"old"));
        }
        let (store, id) = theirs.get().expect("set before the sign-in");
        noted.store(store.lock().unwrap().is_rejected(id), Ordering::SeqCst);
        Ok(VaultSecret::from_slice(CANARY.as_bytes()))
    });
    assert!(vault.set((lab.store.clone(), lab.id.clone())).is_ok());
    let t = lab.target(&srv);
    let (broker, rx) = UiBroker::with_sign_in(
        &t,
        lab.sign_in(Managers::OnConnect),
        Some(lab.store.clone()),
    );
    let (store, id) = (lab.store.clone(), lab.id.clone());
    let seen = pane(rx, None, move |m| match m.at.phase() {
        Phase::Stopped(Stop::Refused) => {
            assert!(store.lock().unwrap().is_rejected(&id));
            press(Choice::GetAgain)
        }
        _ => None,
    });
    connect(&t, broker).expect("the new one");
    assert_eq!(seen.questions(), [Phase::Stopped(Stop::Refused)]);
    assert_eq!(
        (lab.runs(), srv.count("auth:password:alice:bad")),
        (2, 1),
        "one press, one more"
    );
    assert!(refused_meanwhile.load(Ordering::SeqCst));
    assert!(!lab.store.lock().unwrap().is_rejected(&lab.id));

    // Refused, then typed: the note names the manager, and no second copy is offered.
    let lab = Lab::new(ONE, &["127.0.0.1"], gives("old"));
    let t = lab.target(&srv);
    let mut sign_in = lab.sign_in(Managers::OnConnect);
    sign_in.remember = vec![RememberSlot {
        hop: 0,
        host: "127.0.0.1".into(),
        port: srv.port(),
        user: "alice".into(),
        session: "s".into(),
        made_for: String::new(),
        target: true,
    }];
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in.clone(), Some(lab.store.clone()));
    let seen = pane(rx, Some(CANARY), |m| match m.at.phase() {
        Phase::Stopped(_) => press(Choice::TypePassword),
        _ => None,
    });
    connect(&t, broker).expect("typed");
    assert_eq!(
        seen.others(),
        ["Password | The server refused the password from 1Password (\"lab-root\")."]
    );
    // The next tab doesn't send it either.
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(lab.store.clone()));
    let seen = pane(rx, None, |m| match m.at.phase() {
        Phase::Stopped(_) => press(Choice::Cancel),
        _ => None,
    });
    connect(&t, broker).unwrap_err();
    assert_eq!(seen.questions(), [Phase::Stopped(Stop::RefusedElsewhere)]);
    assert_eq!(lab.runs(), 1);
}

/// Opens `n` tabs at once on `t` and waits until all signed in or ended; the ends they had.
fn together(lab: &Lab, t: &Target, n: usize) -> Vec<(bool, Seen)> {
    let tabs: Vec<_> = (0..n)
        .map(|_| {
            let (broker, rx) = UiBroker::with_sign_in(
                t,
                lab.sign_in(Managers::OnConnect),
                Some(lab.store.clone()),
            );
            let seen = pane(rx, None, |m| match m.at.phase() {
                Phase::Stopped(_) => press(Choice::Cancel),
                _ => None,
            });
            let t = t.clone();
            (
                std::thread::spawn(move || connect(&t, broker).is_ok()),
                seen,
            )
        })
        .collect();
    (tabs.into_iter())
        .map(|(h, seen)| (h.join().unwrap(), seen))
        .collect()
}

/// Answers once all `n` tabs wait for it.
fn after(pw: &'static str) -> impl Fn(usize, &FetchContext<'_>) -> Given + Send + Sync {
    move |_, _| {
        std::thread::sleep(Duration::from_millis(1500));
        Ok(VaultSecret::from_slice(pw.as_bytes()))
    }
}

#[test]
fn many_tabs_get_it_with_one_run() {
    let srv = server(CANARY);
    let lab = Lab::new(ONE, &["127.0.0.1"], after(CANARY));
    let tabs = together(&lab, &lab.target(&srv), 6);
    assert!(tabs.iter().all(|(ok, _)| *ok));
    assert_eq!(lab.runs(), 1);
    assert_eq!(srv.count("auth:password:alice:ok"), 6);
}

#[test]
fn a_wrong_password_reaches_the_server_once_however_many_tabs_wait() {
    let srv = server(CANARY);
    let lab = Lab::new(ONE, &["127.0.0.1"], after("old"));
    let tabs = together(&lab, &lab.target(&srv), 6);
    assert!(tabs.iter().all(|(ok, _)| !ok));
    assert_eq!(lab.runs(), 1);
    assert_eq!(srv.count("auth:password"), 1, "no lockout");
    let ends: Vec<Phase> = tabs.iter().flat_map(|(_, s)| s.questions()).collect();
    let of = |s| ends.iter().filter(|p| **p == Phase::Stopped(s)).count();
    assert_eq!((of(Stop::Refused), of(Stop::RefusedElsewhere)), (1, 5));
}

#[test]
fn a_slow_manager_says_so_and_can_be_left() {
    let srv = server(CANARY);
    let stopped = Arc::new(AtomicBool::new(false));
    let s2 = stopped.clone();
    let lab = Lab::new(ONE, &["127.0.0.1"], move |_, ctx| {
        while !ctx.cancel.is_some_and(|c| c.is_cancelled()) {
            std::thread::sleep(Duration::from_millis(20));
        }
        s2.store(true, Ordering::SeqCst);
        Err(Error::Cancelled)
    });
    let t = lab.target(&srv);
    let (broker, rx) = UiBroker::with_sign_in(
        &t,
        lab.sign_in(Managers::OnConnect),
        Some(lab.store.clone()),
    );
    let seen = pane(rx, Some(CANARY), |m| match m.at.phase() {
        Phase::Slow => press(Choice::TypePassword),
        _ => None,
    });
    connect(&t, broker).expect("typed");
    assert_eq!(seen.phases(), [Phase::Working, Phase::Slow]);
    wait_for("the program to be stopped", || {
        stopped.load(Ordering::SeqCst)
    });
}

#[test]
fn a_login_changed_meanwhile_isnt_sent() {
    let srv = server(CANARY);
    let lab = Lab::new(ONE, &["127.0.0.1"], after(CANARY));
    let t = lab.target(&srv);
    // Its host list is another one by the time the password comes.
    let (store, id) = (lab.store.clone(), lab.id.clone());
    let edit = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        let mut s = store.lock().unwrap();
        let mut c = s.details(&id).unwrap();
        c.hosts = vec!["127.0.0.1".into(), "other.lab.example".into()];
        c.source = Some(ExternalRef::OnePassword {
            item_ref: "op://Lab/other/password".into(),
        });
        s.update(&id, c).unwrap();
    });
    let (broker, rx) = UiBroker::with_sign_in(
        &t,
        lab.sign_in(Managers::OnConnect),
        Some(lab.store.clone()),
    );
    let seen = pane(rx, None, |m| match m.at.phase() {
        Phase::Stopped(_) => press(Choice::Cancel),
        _ => None,
    });
    connect(&t, broker).unwrap_err();
    edit.join().unwrap();
    assert_eq!(seen.questions(), [Phase::Stopped(Stop::Changed)]);

    // The saved session leads elsewhere by then.
    let lab = Lab::new(ONE, &["127.0.0.1"], gives(CANARY));
    let t = lab.target(&srv);
    let mut sign_in = lab.sign_in(Managers::OnConnect);
    sign_in.target.as_mut().unwrap().still = myxterm_sshterm::broker::Still::new(|| false);
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(lab.store.clone()));
    let seen = pane(rx, None, |_| None);
    connect(&t, broker).unwrap_err();
    assert!(seen.others()[0].contains("wasn't sent: the saved session was changed"));
    assert_eq!(srv.count("auth:password"), 0);
}

#[test]
fn the_rules_of_a_stored_password_hold_here_too() {
    let srv = server(CANARY);
    // Another host, another user, a key accepted just now, another port (the login is for the broker's).
    let other = server(CANARY);
    for case in ["host", "user", "key", "port"] {
        let hosts: &[&str] = match case {
            "host" => &["10.9.8.7"],
            _ => &["127.0.0.1"],
        };
        let lab = Lab::new(ONE, hosts, gives(CANARY));
        let mut t = lab.target(&srv);
        let sign_in = lab.sign_in(Managers::OnConnect);
        if case == "user" {
            t.hop.user = "bob".into();
        }
        if case == "key" {
            std::fs::write(&t.known_hosts[0], "").unwrap();
        }
        let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(lab.store.clone()));
        if case == "port" {
            t = lab.target(&other);
        }
        let seen = pane(rx, None, |_| press(Choice::Allow));
        connect(&t, broker).unwrap_err();
        assert!(seen.phases().is_empty(), "{case}: {:?}", seen.phases());
        assert_eq!(lab.runs(), 0, "{case}");
        assert!(seen.others().last().unwrap().len() > "Password | ".len());
    }
    assert_eq!(srv.count("auth:password"), 0);
    assert_eq!(other.count("auth:password"), 0);
}

#[test]
fn a_jump_host_gets_its_own_login_and_only_if_it_names_it() {
    for (hosts, runs) in [(["127.0.0.1"], 1), (["127.0.0.*"], 0)] {
        let (jump, end) = (server(CANARY), server("typed-at-the-target"));
        let lab = Lab::new(ONE, &hosts, gives(CANARY));
        let mut t = lab.target(&end);
        t.known_hosts = vec![known(lab.dir.path(), &[&jump, &end])];
        t.jumps = vec![Hop::new("127.0.0.1", jump.port(), "alice")];
        let sign_in = SignIn {
            jumps: vec![JumpCredential {
                hop: 0,
                host: "127.0.0.1".into(),
                port: jump.port(),
                user: "alice".into(),
                plan: lab.plan(),
                prod: false,
            }],
            managers: Managers::OnConnect,
            ..SignIn::default()
        };
        let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(lab.store.clone()));
        let seen = pane(rx, None, |_| None);
        // The target has no login of its own: its card is cancelled.
        connect(&t, broker).unwrap_err();
        assert_eq!(lab.runs(), runs);
        assert_eq!(jump.count("auth:password:alice:ok"), runs);
        assert_eq!(end.count("auth:password"), 0, "never to the target");
        assert_eq!(seen.others().len(), 1);
    }
}

#[test]
fn a_keyboard_interactive_password_question_is_answered_too() {
    let srv = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::KeyboardInteractive],
            kbd_rounds: vec![("Password: ".into(), CANARY.into())],
            kbd_prompts_per_round: 1,
            ..Default::default()
        },
    );
    let lab = Lab::new(ONE, &["127.0.0.1"], |n, _| {
        Ok(VaultSecret::from_slice(match n {
            1 => b"old",
            _ => CANARY.as_bytes(),
        }))
    });
    let t = lab.target(&srv);
    let (broker, rx) = UiBroker::with_sign_in(
        &t,
        lab.sign_in(Managers::OnConnect),
        Some(lab.store.clone()),
    );
    let seen = pane(rx, None, |m| match m.at.phase() {
        Phase::Stopped(_) => press(Choice::GetAgain),
        _ => None,
    });
    connect(&t, broker).expect("signed in");
    assert_eq!(seen.questions(), [Phase::Stopped(Stop::Refused)]);
    assert_eq!(lab.runs(), 2);
}

#[test]
fn a_server_that_hung_up_meanwhile_is_named() {
    let srv = server(CANARY);
    let handles = srv.handles.clone();
    let lab = Lab::new(ONE, &["127.0.0.1"], move |_, _| {
        std::thread::sleep(Duration::from_millis(3500));
        Ok(VaultSecret::from_slice(CANARY.as_bytes()))
    });
    let t = lab.target(&srv);
    let (broker, rx) = UiBroker::with_sign_in(
        &t,
        lab.sign_in(Managers::OnConnect),
        Some(lab.store.clone()),
    );
    let seen = pane(rx, None, |_| None);
    let _session = open(&t, broker);
    wait_for("the fetch", || lab.runs() == 1);
    drop((handles, srv));
    wait_for("the end", || !seen.failures.lock().unwrap().is_empty());
    let failures = seen.failures.lock().unwrap().clone();
    let Failure::Other { message, .. } = &failures[0] else {
        panic!("{failures:?}");
    };
    assert!(
        message.starts_with("The server ended the connection while 1Password was waiting."),
        "{message}"
    );
}

/// PASSWORD_MANAGERS_CODE_R1, M1: a stop before anybody agreed, then "Try again": the question that names the send still comes.
#[test]
fn trying_again_still_asks_before_anything_runs() {
    let stops = [Stop::NotTrusted, Stop::Locked, Stop::ProgramMissing];
    for case in ["ask", "prod", "presence"] {
        for (stop, first) in stops.into_iter().flat_map(|s| [(s, true), (s, false)]) {
            let what = format!("{case} {stop:?}, before the connection: {first}");
            let srv = server(CANARY);
            let lab = Lab::with(ONE, &["127.0.0.1"], stop != Stop::NotTrusted, gives(CANARY));
            lab.locked.store(stop == Stop::Locked, Ordering::SeqCst);
            (lab.missing).store(stop == Stop::ProgramMissing, Ordering::SeqCst);
            let t = lab.target(&srv);
            let mut sign_in = lab.sign_in(match case {
                "ask" => Managers::Ask,
                _ => Managers::OnConnect,
            });
            sign_in.prod = case == "prod";
            sign_in.target.as_mut().unwrap().require_presence = case == "presence";
            let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(lab.store.clone()));
            let (store, runs) = (lab.store.clone(), lab.runs.clone());
            let (locked, missing) = (lab.locked.clone(), lab.missing.clone());
            let seen = pane(rx, None, move |m| match m.at.phase() {
                Phase::Stopped(_) => {
                    // Put right meanwhile.
                    locked.store(false, Ordering::SeqCst);
                    missing.store(false, Ordering::SeqCst);
                    (store.lock().unwrap().confirm_provider(&program(ONE))).unwrap();
                    press(Choice::TryAgain)
                }
                Phase::Consent => {
                    assert_eq!(runs.load(Ordering::SeqCst), 0);
                    press(Choice::Allow)
                }
                _ => None,
            });
            match first {
                true => {
                    let _session = open(&t, broker);
                    wait_for("the shell", || srv.count("shell") == 1);
                }
                false => drop(connect(&t, broker).unwrap_or_else(|e| panic!("{what}: {e}"))),
            }
            assert_eq!(
                seen.questions(),
                [Phase::Stopped(stop), Phase::Consent],
                "{what}"
            );
            assert_eq!(lab.runs(), 1, "{what}");
        }
    }
}

/// PASSWORD_MANAGERS_CODE_R1, S1: old gear hangs up on a wrong password. That is no reason for the next tab to send it.
#[test]
fn a_server_that_hangs_up_on_it_gets_it_once_however_many_tabs_wait() {
    let srv = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            hang_up_on_password: true,
            ..Default::default()
        },
    );
    let lab = Lab::new(ONE, &["127.0.0.1"], after("old"));
    let tabs = together(&lab, &lab.target(&srv), 5);
    assert!(tabs.iter().all(|(ok, _)| !ok));
    assert_eq!((lab.runs(), srv.count("auth:password")), (1, 1));
    // The SSH library says "refused" for it, or that the connection is gone: the same for whoever waits.
    let ends: Vec<Phase> = tabs.iter().flat_map(|(_, s)| s.questions()).collect();
    assert_eq!(ends.len(), 4, "{ends:?}");
    assert!(
        ends.iter()
            .all(|p| matches!(p, Phase::Stopped(Stop::Unanswered | Stop::RefusedElsewhere)))
    );
}

/// The same finding: the tab that sent it is gone before the server answered.
#[test]
fn a_tab_that_ends_without_an_answer_doesnt_pass_the_turn_on() {
    let srv = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password_answer_after: Some(Duration::from_secs(30)),
            ..Default::default()
        },
    );
    let lab = Lab::new(ONE, &["127.0.0.1"], after("old"));
    let t = lab.target(&srv);
    let tab = || {
        let (broker, rx) = UiBroker::with_sign_in(
            &t,
            lab.sign_in(Managers::OnConnect),
            Some(lab.store.clone()),
        );
        let seen = pane(rx, None, |m| match m.at.phase() {
            Phase::Stopped(_) => press(Choice::Cancel),
            _ => None,
        });
        (broker, seen)
    };
    let (broker, _first) = tab();
    let cfg = t.connect_config();
    let first = std::thread::spawn(move || {
        myxterm_sshterm::runtime().unwrap().block_on(async {
            let end = myxterm_ssh::connect(cfg, broker);
            (tokio::time::timeout(Duration::from_secs(3), end).await).is_err()
        })
    });
    wait_for("the first tab's fetch", || lab.runs() == 1);
    let others: Vec<_> = (0..3)
        .map(|_| {
            let ((broker, seen), t) = (tab(), t.clone());
            let h = std::thread::spawn(move || connect(&t, broker).is_ok());
            (h, seen)
        })
        .collect();
    assert!(first.join().unwrap(), "closed while the server thinks");
    for (h, seen) in others {
        assert!(!h.join().unwrap());
        assert_eq!(seen.questions(), [Phase::Stopped(Stop::Unanswered)]);
    }
    assert_eq!((lab.runs(), srv.count("auth:password")), (1, 1));
}

/// The same finding: a server that takes longer than the ten seconds of a turn gets one more, not all of them.
#[test]
fn a_server_that_answers_late_gets_one_more_not_all() {
    let srv = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(CANARY.into()),
            password_answer_after: Some(Duration::from_secs(14)),
            ..Default::default()
        },
    );
    let lab = Lab::new(ONE, &["127.0.0.1"], after("old"));
    let mut t = lab.target(&srv);
    t.timeout = Some(Duration::from_secs(50));
    let tabs = together(&lab, &t, 5);
    assert!(tabs.iter().all(|(ok, _)| !ok));
    assert_eq!((lab.runs(), srv.count("auth:password")), (1, 2));
    let ends: Vec<Phase> = tabs.iter().flat_map(|(_, s)| s.questions()).collect();
    let of = |s| ends.iter().filter(|p| **p == Phase::Stopped(s)).count();
    assert_eq!((of(Stop::Refused), of(Stop::RefusedElsewhere)), (2, 3));
}

/// PASSWORD_MANAGERS_CODE_R1, S2: refused once, then right as the first of two factors. The second is another question.
#[test]
fn the_second_factor_isnt_a_second_try_of_a_refused_password() {
    let srv = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::KeyboardInteractive],
            kbd_rounds: vec![("Password: ".into(), CANARY.into())],
            kbd_prompts_per_round: 1,
            kbd_then_password: true,
            password: Some("second".into()),
            ..Default::default()
        },
    );
    let lab = Lab::new(ONE, &["127.0.0.1"], |n, _| {
        Ok(VaultSecret::from_slice(match n {
            1 => b"old",
            _ => CANARY.as_bytes(),
        }))
    });
    let t = lab.target(&srv);
    let (broker, rx) = UiBroker::with_sign_in(
        &t,
        lab.sign_in(Managers::OnConnect),
        Some(lab.store.clone()),
    );
    let mut stops = 0;
    let seen = pane(rx, Some("second"), move |m| match m.at.phase() {
        Phase::Stopped(_) => {
            stops += 1;
            press(match stops {
                1 => Choice::GetAgain,
                _ => Choice::Cancel,
            })
        }
        _ => None,
    });
    connect(&t, broker).expect("signed in with both");
    assert_eq!(seen.questions(), [Phase::Stopped(Stop::Refused)]);
    assert_eq!(seen.others().len(), 1);
    assert!(seen.others()[0].starts_with("Password"));
    assert_eq!((lab.runs(), srv.count("auth:password")), (2, 1));
}

/// PASSWORD_MANAGERS_CODE_R1, S9: refused with one method, asked for with the other on the same connection. The engine tries the
/// questions first, then the password.
#[test]
fn refused_with_one_method_it_isnt_sent_with_the_other_by_itself() {
    let srv = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::KeyboardInteractive, MethodKind::Password],
            kbd_rounds: vec![("Password: ".into(), "another".into())],
            kbd_prompts_per_round: 1,
            password: Some(CANARY.into()),
            ..Default::default()
        },
    );
    let lab = Lab::new(ONE, &["127.0.0.1"], gives(CANARY));
    let t = lab.target(&srv);
    let (broker, rx) = UiBroker::with_sign_in(
        &t,
        lab.sign_in(Managers::OnConnect),
        Some(lab.store.clone()),
    );
    // Types something else at the questions until the engine turns to the password.
    let seen = pane(rx, Some("typed"), |m| match m.at.phase() {
        Phase::Stopped(_) => press(Choice::TypePassword),
        _ => None,
    });
    connect(&t, broker).unwrap_err();
    assert!(srv.count("auth:password:alice:bad") > 0, "it got there");
    assert_eq!(srv.count("auth:password:alice:ok"), 0);
    assert_eq!(lab.runs(), 1);
    assert_eq!(seen.questions(), [Phase::Stopped(Stop::Refused)]);
}

/// PASSWORD_MANAGERS_CODE_R1, S9: the saved session is changed while a tab waits for another one's answer.
#[test]
fn a_session_changed_while_the_tab_is_held_gets_nothing() {
    let srv = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(CANARY.into()),
            password_answer_after: Some(Duration::from_secs(3)),
            ..Default::default()
        },
    );
    let lab = Lab::new(ONE, &["127.0.0.1"], after(CANARY));
    let t = lab.target(&srv);
    let same = Arc::new(AtomicBool::new(true));
    let tabs: Vec<_> = (0..2)
        .map(|_| {
            let mut sign_in = lab.sign_in(Managers::OnConnect);
            let (now, flag, events) = (same.clone(), same.clone(), srv.log.clone());
            sign_in.target.as_mut().unwrap().still =
                myxterm_sshterm::broker::Still::new(move || now.load(Ordering::SeqCst));
            let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(lab.store.clone()));
            let seen = pane(rx, None, move |m| {
                if m.at.phase() == Phase::Holding {
                    // Once the first one sent it.
                    wait_for("the password", || {
                        (events.lock().unwrap().iter()).any(|e| e.starts_with("auth:password"))
                    });
                    flag.store(false, Ordering::SeqCst);
                }
                None
            });
            let t = t.clone();
            (
                std::thread::spawn(move || connect(&t, broker).is_ok()),
                seen,
            )
        })
        .collect();
    let ends: Vec<(bool, Seen)> = (tabs.into_iter())
        .map(|(h, seen)| (h.join().unwrap(), seen))
        .collect();
    assert_eq!(ends.iter().filter(|(ok, _)| *ok).count(), 1);
    assert_eq!(srv.count("auth:password"), 1);
    let (_, held) = ends.iter().find(|(ok, _)| !ok).unwrap();
    assert!(held.phases().contains(&Phase::Holding));
    assert!(held.others()[0].contains("wasn't sent: the saved session was changed"));
}

/// PASSWORD_MANAGERS_CODE_R1, S9: a jump host and the target, each with its own login in a manager.
#[test]
fn both_hops_are_settled_before_the_connection() {
    let (jump, end) = (server(CANARY), server(CANARY));
    let lab = Lab::new(ProviderKind::KeePassXc, &["127.0.0.1"], database);
    let mut t = lab.target(&end);
    t.known_hosts = vec![known(lab.dir.path(), &[&jump, &end])];
    t.jumps = vec![Hop::new("127.0.0.1", jump.port(), "alice")];
    let sign_in = SignIn {
        jumps: vec![JumpCredential {
            hop: 0,
            host: "127.0.0.1".into(),
            port: jump.port(),
            user: "alice".into(),
            plan: lab.plan(),
            prod: false,
        }],
        ..lab.sign_in(Managers::OnConnect)
    };
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(lab.store.clone()));
    let hops = Arc::new(Mutex::new(Vec::new()));
    let (asked, events) = (hops.clone(), [jump.log.clone(), end.log.clone()]);
    let seen = pane(rx, None, move |m| match m.at.phase() {
        Phase::DatabasePassword { .. } => {
            assert!(events.iter().all(|e| e.lock().unwrap().is_empty()));
            asked.lock().unwrap().push(m.hop.is_target());
            Some(Reply::DatabasePassword(Secret::new(DB_PASSWORD)))
        }
        _ => None,
    });
    let _session = open(&t, broker);
    wait_for("the shell", || end.count("shell") == 1);
    assert_eq!(*hops.lock().unwrap(), [false, true]);
    assert_eq!(seen.questions().len(), 2);
    for s in [&jump, &end] {
        assert_eq!(s.count("auth:password:alice:ok"), 1);
    }
}

/// PASSWORD_MANAGERS_CODE_R1, S8: the session key is pasted on the card; the question that names the send still comes.
#[test]
fn a_pasted_session_key_unlocks_bitwarden_and_agrees_to_nothing_else() {
    let key = "aB3+/x9Z".repeat(11);
    let srv = server(CANARY);
    let lab = Lab::new(ProviderKind::Bitwarden, &["127.0.0.1"], gives(CANARY));
    lab.locked.store(true, Ordering::SeqCst);
    let t = lab.target(&srv);
    let sign_in = lab.sign_in(Managers::Ask);
    let (broker, rx) = UiBroker::with_sign_in(&t, sign_in, Some(lab.store.clone()));
    let (events, line) = (srv.log.clone(), format!("export BW_SESSION=\"{key}\"\n"));
    let mut pastes = 0;
    let seen = pane(rx, None, move |m| match m.at.phase() {
        Phase::Stopped(Stop::Locked) => {
            assert!(events.lock().unwrap().is_empty());
            pastes += 1;
            Some(Reply::SessionKey(Secret::new(match pastes {
                1 => "my master password",
                _ => &line,
            })))
        }
        Phase::Consent => press(Choice::Allow),
        _ => None,
    });
    let _session = open(&t, broker);
    wait_for("the shell", || srv.count("shell") == 1);
    let locked = Phase::Stopped(Stop::Locked);
    assert_eq!(seen.questions(), [locked, locked, Phase::Consent]);
    assert_eq!(
        lab.session.lock().unwrap().as_deref(),
        Some(key.as_bytes()),
        "not the first, which is no key"
    );
    let all = seen.debug.lock().unwrap().clone();
    assert!(!all.contains(&key) && !all.contains("my master password"));
}
