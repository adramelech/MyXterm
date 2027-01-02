//! BUG-340 (issue #523): when MyXterm keeps a password typed for a tab on the system's `ssh`, with the real `ssh` of this
//! machine, the options a tab has and the real askpass helper. The server is an `sshd` with an account of its own where
//! the machine gives us one (`MXT_SSHD_*`, CI on Linux): an ordinary user's `sshd` can't check a password. Elsewhere it
//! is the test server of crates/ssh.
#![cfg(unix)]

#[path = "../../ssh/tests/support/mod.rs"]
mod support;

use myxterm_ssh::{Answer, Secret};
use myxterm_sshterm::broker::{RememberOffer, RememberSlot, Reply, Request, SignIn, Vault};
use myxterm_sshterm::sole::{Place, Turn};
use myxterm_sshterm::system::{At, OpenSsh, Probe as _, SystemGuard, SystemSignIn};
use myxterm_vault::{CredentialStore, Destination, MemoryStore};
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// An `sshd` on a free loopback port with keys of its own in `d`. `None` where the machine can't do it.
fn sshd(d: &Path) -> Option<(Kill, u16)> {
    let skip = |why: &str| {
        let needed = cfg!(target_os = "macos") || std::env::var_os("MYXTERM_NEEDS_SSHD").is_some();
        assert!(!needed, "this machine should have everything: {why}");
        eprintln!("SKIP: {why}");
        None
    };
    if !Path::new("/usr/sbin/sshd").is_file() {
        return skip("no /usr/sbin/sshd");
    }
    for name in ["host", "id"] {
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(d.join(name))
            .status();
        if !made.is_ok_and(|s| s.success()) {
            return skip("no ssh-keygen");
        }
    }
    std::fs::copy(d.join("id.pub"), d.join("authorized")).expect("copy");
    let port = (TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()))
        .expect("a port")
        .port();
    let p = d.display();
    let conf = format!(
        "Port {port}\nListenAddress 127.0.0.1\nHostKey {p}/host\nAuthorizedKeysFile {p}/authorized\nPidFile {p}/pid\n\
         StrictModes no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n"
    );
    std::fs::write(d.join("sshd.conf"), conf).expect("write");
    let child = Command::new("/usr/sbin/sshd")
        .args(["-D", "-e", "-f"])
        .arg(d.join("sshd.conf"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let child = Kill(child.expect("sshd"));
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Some((child, port));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    skip("sshd doesn't run as an ordinary user here")
}

/// `None`: not within ten seconds.
fn within<T>(mut look: impl FnMut() -> Option<T>) -> Option<T> {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if let Some(t) = look() {
            return Some(t);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

#[test]
fn a_tab_with_a_lasting_master_is_known_to_be_signed_in() {
    let keys = tempfile::tempdir().expect("dir");
    let d = keys.path().canonicalize().expect("canonical");
    let Some((_sshd, port)) = sshd(&d) else {
        return;
    };
    let cm = sockets();
    let mut options: Vec<String> = vec!["-F".into(), "none".into()];
    for o in [
        format!("ControlPath={}/%C", cm.path().display()),
        format!("Port={port}"),
        format!("IdentityFile={}/id", d.display()),
        format!("UserKnownHostsFile={}/known", d.display()),
        "IdentitiesOnly=yes".into(),
        "IdentityAgent=none".into(),
        "StrictHostKeyChecking=no".into(),
    ] {
        options.extend(["-o".into(), o]);
    }
    let probe = OpenSsh {
        program: "ssh".into(),
        options: options.clone(),
        destination: "127.0.0.1".into(),
    };
    let place = Place::new(cm.path(), format!("a tab {}", cm.path().display()));
    // The tab's ssh: it keeps its shell for as long as its input is open.
    let mut ssh = Command::new("ssh");
    ssh.args(&options)
        .args(["-o", "ControlMaster=auto", "-o", "ControlPersist=15"])
        .args(["--", "127.0.0.1", "cat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let ssh = Kill(ssh.spawn().expect("ssh"));
    let sign_in = SystemSignIn::bind(cm.path()).expect("bind");
    let (guard, mut requests) = sign_in.start(
        ssh.0.id(),
        probe.clone(),
        SignIn::default(),
        alone(&place),
        None,
    );
    let told = within(|| {
        std::iter::from_fn(|| requests.try_recv().ok()).find(|r| matches!(r, Request::SignedIn))
    });
    let master = probe.master();
    // Nothing in the process table leads from it to the tab, which is why nobody was told before BUG-340.
    let parent = master.and_then(myxterm_vault::askpass::parent_pid);
    // The master goes on for 15 s after its tab: end it here.
    let _ = Command::new("ssh")
        .args(&options)
        .args(["-O", "exit", "--", "127.0.0.1"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status();
    assert!(
        told.is_some(),
        "signed in, and nobody was told (master {master:?})"
    );
    assert!(
        master.is_some_and(|m| m != ssh.0.id()),
        "a daemon: {master:?}"
    );
    assert!(parent.is_some_and(|p| p != ssh.0.id()), "{parent:?}");
    // Its socket is gone, so the next tab signs in itself.
    assert!(within(|| matches!(place.turn(), Turn::Sole(_)).then_some(())).is_some());
    drop(guard);
}

/// Not a test: `ssh` runs this file as its askpass helper ([`helper`]), as it runs MyXterm in a tab.
#[test]
fn askpass_helper() {
    let Ok(prompt) = std::env::var("MXT_ASKPASS_PROMPT") else {
        return;
    };
    let out = std::fs::OpenOptions::new().write(true).open("/dev/fd/3");
    let code = myxterm_vault::askpass::run_helper(&prompt, &mut out.expect("ssh's pipe"));
    std::process::exit(code);
}

/// The helper for `SSH_ASKPASS`. `exec` keeps the process a child of `ssh`, which the broker checks.
fn helper(d: &Path) -> PathBuf {
    let path = d.join("askpass");
    let own = std::env::current_exe().expect("exe");
    let text = format!(
        "#!/bin/sh\nexport MXT_ASKPASS_PROMPT=\"$1\"\nexec 3>&1 >/dev/null\nexec '{}' --exact askpass_helper --nocapture\n",
        own.display()
    );
    std::fs::write(&path, text).expect("write");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).expect("mode");
    path
}

/// A server that takes a password, and a key.
struct Server {
    port: u16,
    user: String,
    password: String,
    key: PathBuf,
    _own: Option<support::TestServer>,
}

fn server(d: &Path) -> Server {
    if let Ok(port) = std::env::var("MXT_SSHD_PORT") {
        let var = |name: &str| std::env::var(name).expect(name);
        return Server {
            port: port.parse().expect("a port"),
            user: var("MXT_SSHD_USER"),
            password: var("MXT_SSHD_PASSWORD"),
            key: var("MXT_SSHD_KEY").into(),
            _own: None,
        };
    }
    let key = support::ed25519(71);
    let path = support::write_key(d, "user", &key);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).expect("mode");
    let own = support::TestServer::start(
        72,
        support::ServerOpts {
            methods: vec![russh::MethodKind::PublicKey, russh::MethodKind::Password],
            password: Some("right-pw-340".into()),
            accepted_key: Some(key.public_key().clone()),
            ..Default::default()
        },
    );
    Server {
        port: own.port(),
        user: "ops".into(),
        password: "right-pw-340".into(),
        key: path,
        _own: Some(own),
    }
}

/// A private folder for control sockets, with a short path: a socket's name has 104 bytes at most.
fn sockets() -> tempfile::TempDir {
    let cm = (tempfile::Builder::new().prefix("mxcm").tempdir_in("/tmp")).expect("dir");
    std::fs::set_permissions(cm.path(), std::fs::Permissions::from_mode(0o700)).expect("mode");
    cm
}

impl Server {
    fn options(&self, cm: &Path, name: &str, more: &[&str]) -> Vec<String> {
        let mut options: Vec<String> = vec!["-F".into(), "none".into()];
        let own = [
            format!("ControlPath={}/{name}", cm.display()),
            format!("Port={}", self.port),
            format!("User={}", self.user),
            format!("UserKnownHostsFile={}/known", cm.display()),
            "IdentityAgent=none".into(),
            "IdentitiesOnly=yes".into(),
            "StrictHostKeyChecking=no".into(),
        ];
        for o in own.into_iter().chain(more.iter().map(|o| o.to_string())) {
            options.extend(["-o".into(), o]);
        }
        options
    }

    /// Another program's `ssh` at the same socket, signed in with the key.
    fn stranger(&self, cm: &Path, name: &str) -> Kill {
        let key = format!("IdentityFile={}", self.key.display());
        let ssh = (Command::new("ssh").args(self.options(cm, name, &[&key])))
            .args(["-o", "BatchMode=yes", "-M", "-N", "--", "127.0.0.1"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let ssh = Kill(ssh.expect("ssh"));
        assert!(within(|| cm.join(name).exists().then_some(())).is_some());
        ssh
    }
}

type Store = Mutex<CredentialStore<MemoryStore>>;

/// A tab on the system's `ssh`, of a saved session.
struct Tab {
    options: Vec<String>,
    ssh: Kill,
    requests: tokio::sync::mpsc::Receiver<Request>,
    store: Arc<Store>,
    _guard: SystemGuard,
}

/// What a tab came to.
#[derive(Debug, Default)]
struct Seen {
    /// Why the first card had no box.
    no_box: Option<String>,
    cards: usize,
    signed_in: bool,
    notes: Vec<String>,
    remembered: Option<String>,
}

impl Tab {
    fn open(s: &Server, cm: &Path, name: &str, at: At, more: &[&str]) -> Tab {
        let options = s.options(cm, name, more);
        let sign_in = SystemSignIn::bind(cm).expect("bind");
        let mut ssh = Command::new("ssh");
        ssh.args(&options)
            .args(["-o", "ControlMaster=auto", "-o", "ControlPersist=15"])
            .args(["-T", "--", "127.0.0.1"])
            .envs(sign_in.env(&helper(cm)))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let ssh = Kill(ssh.spawn().expect("ssh"));
        let probe = OpenSsh {
            program: "ssh".into(),
            options: options.clone(),
            destination: "127.0.0.1".into(),
        };
        let slot = RememberSlot {
            hop: 0,
            host: "127.0.0.1".into(),
            port: s.port,
            user: s.user.clone(),
            session: "saved".into(),
            made_for: String::new(),
            target: true,
        };
        let plan = SignIn {
            remember: vec![slot],
            ..SignIn::default()
        };
        // Of this program alone: what another one keeps doesn't count here.
        let list = cm.join(format!("credentials-{name}-{}.toml", std::process::id()));
        let store = CredentialStore::load(list, MemoryStore::new()).expect("store");
        let store: Arc<Store> = Arc::new(Mutex::new(store));
        let vault: Arc<dyn Vault> = store.clone();
        let (guard, requests) = sign_in.start(ssh.0.id(), probe, plan, at, Some(vault));
        Tab {
            options,
            ssh,
            requests,
            store,
            _guard: guard,
        }
    }

    /// Types `answers` into the cards, "Remember" ticked, until the password's fate is known. `at_card` runs while the
    /// first card is up.
    fn run(&mut self, answers: &[&str], at_card: impl FnMut()) -> Seen {
        self.run_with(answers, at_card, || {})
    }

    /// The same, and `after` runs when the first card is answered.
    fn run_with(
        &mut self,
        answers: &[&str],
        mut at_card: impl FnMut(),
        mut after: impl FnMut(),
    ) -> Seen {
        let mut seen = Seen::default();
        let end = Instant::now() + Duration::from_secs(40);
        while Instant::now() < end {
            match self.requests.try_recv() {
                Ok(Request::Card(card)) => {
                    let first = seen.cards == 0;
                    if first {
                        at_card();
                    }
                    if let RememberOffer::Unavailable(why) = &card.remember {
                        seen.no_box = Some(why.clone());
                    }
                    let answer = answers.get(seen.cards).expect("one card too many");
                    seen.cards += 1;
                    let typed = Reply::AnswerAndRemember(Answer::Secret(Secret::new(*answer)));
                    card.answer(typed);
                    if first {
                        after();
                    }
                    // Nothing will be said later: it was said on the card.
                    if seen.no_box.is_some() && seen.cards == answers.len() {
                        return seen;
                    }
                }
                Ok(Request::SignedIn) => seen.signed_in = true,
                Ok(Request::Remembered { credential, .. }) => {
                    seen.remembered = Some(credential);
                    return seen;
                }
                Ok(Request::Note(n)) => {
                    let last = n.text.contains("Password not saved");
                    seen.notes.push(n.text);
                    if last {
                        return seen;
                    }
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        panic!("nobody said what became of the password: {seen:?}");
    }

    fn stored(&self) -> usize {
        self.store.lock().expect("store").list().len()
    }

    /// The password that was stored, for this user on this host.
    fn password(&self, s: &Server, seen: &Seen) -> String {
        let to = Destination {
            user: Some(&s.user),
            host: "127.0.0.1",
            encrypted: true,
            prod: false,
            exact_scope: false,
            confirmed: true,
            in_band: false,
        };
        let id = seen.remembered.as_deref().expect("stored");
        let release = self.store.release_to(id, &to).expect("release");
        String::from_utf8(release.secret.expose().to_vec()).expect("text")
    }
}

impl Drop for Tab {
    /// The master goes on for 15 s after its tab: end it here.
    fn drop(&mut self) {
        let _ = Command::new("ssh")
            .args(&self.options)
            .args(["-O", "exit", "--", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// `place` with its turn: this tab signs in alone there.
fn alone(place: &Place) -> At {
    let Turn::Sole(sole) = place.turn() else {
        panic!("nobody else signs in here");
    };
    At {
        place: Some(place.clone()),
        sole: Some(sole),
        doubt: None,
        persists: true,
    }
}

/// A place where nobody signs in while another one is taken. Two names share a lock file once in 4096 times: then that name
/// is busy too, and the tab takes another.
fn another(cm: &Path) -> Place {
    (0..8)
        .map(|n| Place::new(cm, format!("apart {n} {}", cm.display())))
        .find(|p| matches!(p.turn(), Turn::Sole(_)))
        .expect("a name of its own")
}

/// Keys play no part.
const NO_KEYS: &[&str] = &["PubkeyAuthentication=no", "KbdInteractiveAuthentication=no"];

#[test]
fn the_password_that_signed_in_is_kept_and_only_that_one() {
    let cm = sockets();
    let s = server(cm.path());
    let place = Place::new(cm.path(), format!("wrong first {}", cm.path().display()));
    let mut tab = Tab::open(&s, cm.path(), "a", alone(&place), NO_KEYS);
    let right = s.password.clone();
    let seen = tab.run(&["wrong", &right], || {});
    assert!(seen.signed_in && seen.cards == 2, "{seen:?}");
    assert_eq!((tab.stored(), tab.password(&s, &seen)), (1, right));
    // The next tab has nothing to type: it rides this master.
    assert!(matches!(place.turn(), Turn::Shared));
    assert!(matches!(tab.ssh.0.try_wait(), Ok(None)), "the tab runs");
}

/// ssh asks once, gets a wrong password, and goes on to the key: signed in, but not with what was typed.
#[test]
fn a_wrong_password_before_a_key_sign_in_is_not_kept() {
    let cm = sockets();
    let s = server(cm.path());
    let key = format!("IdentityFile={}", s.key.display());
    let more = [
        "PreferredAuthentications=password,publickey",
        "NumberOfPasswordPrompts=1",
        &key,
    ];
    let place = Place::new(cm.path(), format!("then a key {}", cm.path().display()));
    let mut tab = Tab::open(&s, cm.path(), "a", alone(&place), &more);
    let seen = tab.run(&["wrong"], || {});
    assert!(seen.signed_in, "{seen:?}");
    let said = seen
        .notes
        .iter()
        .any(|n| n.contains("signed in another way"));
    assert!(said && seen.remembered.is_none(), "{seen:?}");
    assert_eq!(tab.stored(), 0);
}

/// Two tabs of the same session at once: only one of them could be the master at one socket.
#[test]
fn two_tabs_that_sign_in_at_once_both_keep_their_password() {
    let cm = sockets();
    let s = server(cm.path());
    let place = Place::new(cm.path(), format!("two {}", cm.path().display()));
    let mut first = Tab::open(&s, cm.path(), "a", alone(&place), NO_KEYS);
    // What `SshTarget::sign_in_at` does with a name where another tab is signing in.
    assert!(matches!(place.turn(), Turn::Busy));
    let apart = another(cm.path());
    let mut second = Tab::open(&s, cm.path(), "b", alone(&apart), NO_KEYS);
    for tab in [&mut second, &mut first] {
        let seen = tab.run(&[&s.password], || {});
        assert!(seen.signed_in, "{seen:?}");
        assert_eq!(tab.password(&s, &seen), s.password);
    }
}

/// Another program's `ssh` takes the socket while the card is up. Its connection proves nothing about what is typed, right
/// or wrong, and the tab says that it doesn't know.
#[test]
fn a_strangers_master_is_no_proof() {
    let cm = sockets();
    let s = server(cm.path());
    let place = Place::new(cm.path(), format!("stranger {}", cm.path().display()));
    let mut tab = Tab::open(&s, cm.path(), "a", alone(&place), NO_KEYS);
    let mut other = None;
    let seen = tab.run(&["wrong", &s.password], || {
        other = Some(s.stranger(cm.path(), "a"));
    });
    assert!(!seen.signed_in && seen.cards == 2, "{seen:?}");
    assert!(
        seen.notes.iter().any(|n| n.contains("couldn't find out")),
        "{seen:?}"
    );
    assert_eq!(tab.stored(), 0);
}

/// The same between a wrong password and the server's next question: the tab saw that master as its own at first.
#[test]
fn a_strangers_master_after_the_answer_is_no_proof() {
    let cm = sockets();
    let s = server(cm.path());
    let place = Place::new(cm.path(), format!("meanwhile {}", cm.path().display()));
    let mut tab = Tab::open(&s, cm.path(), "a", alone(&place), NO_KEYS);
    let mut other = None;
    let come = || other = Some(s.stranger(cm.path(), "a"));
    let seen = tab.run_with(&["wrong", &s.password], || {}, come);
    assert_eq!(seen.cards, 2, "{seen:?}");
    assert!(
        seen.notes.iter().any(|n| n.contains("couldn't find out")),
        "{seen:?}"
    );
    assert_eq!(tab.stored(), 0);
}

/// Two tabs that start at the socket of a master that was killed. ssh clears it away and both sign in, the first one with
/// a wrong password, the second one with the right one: the second one's master must not count for the first.
#[test]
fn two_tabs_at_a_dead_masters_socket_keep_nothing_and_say_so() {
    let cm = sockets();
    let s = server(cm.path());
    let place = Place::new(cm.path(), format!("dead {}", cm.path().display()));
    drop(alone(&place));
    // Another program's ssh, killed: its socket stays.
    drop(s.stranger(cm.path(), "a"));
    assert!(cm.path().join("a").exists());
    let rider = || At {
        place: Some(place.clone()),
        persists: true,
        ..At::default()
    };
    let mut first = Tab::open(&s, cm.path(), "a", rider(), NO_KEYS);
    let mut second = Tab::open(&s, cm.path(), "a", rider(), NO_KEYS);
    for (tab, answer) in [(&mut first, "wrong"), (&mut second, s.password.as_str())] {
        let seen = tab.run(&[answer], || {});
        let why = seen.no_box.expect("no box");
        assert!(why.contains("another connection was there"), "{why}");
    }
    // The second one is signed in, for longer than a password has to wait.
    assert!(within(|| cm.path().join("a").exists().then_some(())).is_some());
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!((first.stored(), second.stored()), (0, 0));
}

/// The folder that a second program of the same user shares with this one. Set: this process is that program.
const SECOND: &str = "MXT_SECOND_PROGRAM";

/// Not a test: another MyXterm of the same user ([`Program`]). It signs in at the common place, says so while its card is
/// up, waits for a word, types a wrong password and then the right one, and says what it has kept.
#[test]
fn second_program() {
    let Some(cm) = std::env::var_os(SECOND).map(PathBuf::from) else {
        return;
    };
    let word = || std::io::stdin().read_line(&mut String::new()).expect("in");
    let say = |text: &str| println!("\nMXT {text}");
    let s = server(&cm);
    let place = common(&cm);
    let mut tab = Tab::open(&s, &cm, "a", alone(&place), NO_KEYS);
    let seen = tab.run(&["wrong", &s.password], || {
        say("card");
        word();
    });
    assert_eq!((tab.stored(), seen.cards), (1, 2), "{seen:?}");
    assert_eq!(tab.password(&s, &seen), s.password);
    say("kept the right one");
    word();
}

/// The place where both programs want to sign in.
fn common(cm: &Path) -> Place {
    Place::new(cm, format!("both {}", cm.display()))
}

struct Program {
    child: Kill,
    lines: std::io::Lines<BufReader<std::process::ChildStdout>>,
}

impl Program {
    fn start(s: &Server, cm: &Path) -> Program {
        let mut child = Command::new(std::env::current_exe().expect("exe"))
            .args(["--exact", "second_program", "--nocapture"])
            .env(SECOND, cm)
            .env("MXT_SSHD_PORT", s.port.to_string())
            .env("MXT_SSHD_USER", &s.user)
            .env("MXT_SSHD_PASSWORD", &s.password)
            .env("MXT_SSHD_KEY", &s.key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("a second program");
        let lines = BufReader::new(child.stdout.take().expect("out")).lines();
        Program {
            child: Kill(child),
            lines,
        }
    }

    /// Reads on until it says `text`. It gives up by itself after 40 s, and then its output ends.
    fn says(&mut self, text: &str) {
        let said = (self.lines.by_ref()).any(|l| l.is_ok_and(|l| l == format!("MXT {text}")));
        assert!(said, "the second program never said {text:?}");
    }

    fn go_on(&mut self) {
        let mut to = self.child.0.stdin.as_ref().expect("in");
        to.write_all(b"\n").expect("write");
    }
}

/// Two programs of one user sign in to the same host at once. The one that comes second sees that the turn is taken and
/// signs in at a place of its own, so neither counts the other's connection as the proof of its own password.
#[test]
fn two_programs_that_sign_in_at_once_keep_only_their_own_password() {
    let cm = sockets();
    let s = server(cm.path());
    let mut other = Program::start(&s, cm.path());
    other.says("card");
    assert!(matches!(common(cm.path()).turn(), Turn::Busy));
    // What `SshTarget::sign_in_at` does then.
    let apart = another(cm.path());
    let mut tab = Tab::open(&s, cm.path(), "b", alone(&apart), NO_KEYS);
    let seen = tab.run(&[&s.password], || {});
    assert!(seen.signed_in, "{seen:?}");
    assert_eq!(tab.password(&s, &seen), s.password);
    // This connection is up while the other program types a wrong password: it keeps the right one only.
    other.go_on();
    other.says("kept the right one");
    other.go_on();
}

/// A program that is killed while it signs in leaves no turn behind, and its connection proves nothing here.
#[test]
fn a_program_that_is_killed_gives_its_turn_back() {
    let cm = sockets();
    let s = server(cm.path());
    let mut other = Program::start(&s, cm.path());
    other.says("card");
    assert!(matches!(common(cm.path()).turn(), Turn::Busy));
    drop(other);
    let turn = within(|| Some(common(cm.path()).turn()).filter(|t| matches!(t, Turn::Sole(_))));
    assert!(turn.is_some(), "the turn is free again");
}

/// The other program is signed in. This one can't know that and gets its turn, but `ssh` rides the connection that is
/// there: it asks for no password, and none is kept.
#[test]
fn a_tab_beside_another_programs_connection_keeps_nothing() {
    let cm = sockets();
    let s = server(cm.path());
    let mut other = Program::start(&s, cm.path());
    other.says("card");
    other.go_on();
    other.says("kept the right one");
    let mut tab = Tab::open(&s, cm.path(), "a", alone(&common(cm.path())), NO_KEYS);
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        match tab.requests.try_recv() {
            Ok(Request::Card(_)) => panic!("ssh has nothing to ask"),
            Ok(Request::Remembered { .. }) => panic!("nothing was typed"),
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    assert!(matches!(tab.ssh.0.try_wait(), Ok(None)), "it is connected");
    assert_eq!(tab.stored(), 0);
    other.go_on();
}
