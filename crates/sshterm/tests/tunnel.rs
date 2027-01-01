//! Standalone tunnels on the built-in engine (TUN-004, issue #335) against the in-process russh server of
//! crates/ssh: password, keyboard-interactive + one-time code, wrong password, Cancel, host-key hard stop, no prompt
//! loop on reconnect, key-only automatic reconnect, an awaited Stop, a refused forward. A relay in front of the
//! server lets a test cut the connection while the server keeps running.

#[path = "../../ssh/tests/support/mod.rs"]
mod support;

use myxterm_ssh::{AgentSource, Answer, PromptKind, Secret};
use myxterm_sshterm::tunnel::{Attempt, MakeAttempt, Policy, Runner};
use myxterm_sshterm::{
    Ask, Card, CredentialPlan, Hop, Reply, Request, SignIn, Target, UiBroker, Vault,
};
use myxterm_tunnels::{Event, Kind, Reconnect, State, Tunnel, Via, Wait};
use russh::MethodKind;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::{ServerOpts, TestServer, ed25519, write_key};
use tokio::sync::mpsc;

const RIGHT: &str = "CANARY-tunnel-7d1e-never-shown";
const CODE: &str = "492817";

fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A TCP relay in front of the server: `cut()` ends every relayed connection (the network dropped), new ones still
/// go through.
struct Relay {
    port: u16,
    live: Arc<Mutex<Vec<TcpStream>>>,
    accepted: Arc<AtomicUsize>,
}

impl Relay {
    fn new(to: u16) -> Relay {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let live: Arc<Mutex<Vec<TcpStream>>> = Arc::default();
        let accepted = Arc::new(AtomicUsize::new(0));
        let (lv, acc) = (live.clone(), accepted.clone());
        std::thread::spawn(move || {
            for c in l.incoming() {
                let Ok(a) = c else { break };
                acc.fetch_add(1, Ordering::SeqCst);
                let Ok(b) = TcpStream::connect(("127.0.0.1", to)) else {
                    continue;
                };
                lv.lock()
                    .unwrap()
                    .extend([a.try_clone().unwrap(), b.try_clone().unwrap()]);
                for (mut r, mut w) in [(a.try_clone().unwrap(), b.try_clone().unwrap()), (b, a)] {
                    std::thread::spawn(move || {
                        let _ = std::io::copy(&mut r, &mut w);
                        let _ = w.shutdown(std::net::Shutdown::Both);
                    });
                }
            }
        });
        Relay {
            port,
            live,
            accepted,
        }
    }

    fn cut(&self) {
        for s in self.live.lock().unwrap().drain(..) {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }

    fn connections(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }
}

/// An echo server: what a tunnel carries comes back.
fn echo() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut s) = c else { break };
            std::thread::spawn(move || {
                let mut buf = [0u8; 1024];
                while let Ok(n) = s.read(&mut buf) {
                    if n == 0 || s.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            });
        }
    });
    port
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn echoes_through(port: u16) -> bool {
    let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    if s.write_all(b"through-the-tunnel").is_err() {
        return false;
    }
    let mut buf = [0u8; 18];
    s.read_exact(&mut buf).is_ok() && &buf == b"through-the-tunnel"
}

fn known_hosts(dir: &Path, server: &TestServer, port: u16) -> PathBuf {
    let p = dir.join("known_hosts");
    std::fs::write(
        &p,
        format!("[127.0.0.1]:{port} {}\n", server.host_key.to_openssh()),
    )
    .unwrap();
    p
}

fn target(port: u16, kh: PathBuf) -> Target {
    let mut t = Target::new(Hop::new("127.0.0.1", port, "alice"), vec![kh]);
    t.agent = AgentSource::Disabled;
    t.timeout = Some(Duration::from_secs(10));
    t
}

fn local_tunnel(listen: u16, to: u16) -> Tunnel {
    let mut t = Tunnel::new("web", Kind::Local, listen, Via::Session("s-1".into()));
    t.id = "t-1".into();
    t.target_host = Some("127.0.0.1".into());
    t.target_port = Some(to);
    t.engine = myxterm_tunnels::Engine::Builtin;
    t
}

fn policy() -> Policy {
    Policy {
        reconnect: Reconnect {
            initial_delay: Duration::from_millis(100),
            ..Reconnect::default()
        },
        prod: false,
        wildcard_listener: false,
    }
}

/// Every event the runner sent, as `Debug` (canary check) and as states.
#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<Event>>>);

impl Events {
    fn runner(&self) -> Runner {
        let e = self.0.clone();
        Runner::new(move |ev| e.lock().unwrap().push(ev))
    }
    fn states(&self) -> Vec<State> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                Event::State { state, .. } => Some(state.clone()),
                Event::Log { .. } => None,
            })
            .collect()
    }
    fn last(&self) -> State {
        self.states().last().cloned().unwrap_or(State::Stopped)
    }
    fn debug(&self) -> String {
        format!("{:?}", self.0.lock().unwrap())
    }
    fn ups(&self) -> usize {
        self.states().iter().filter(|s| **s == State::Up).count()
    }
}

/// Cards a fake pane saw, and every request's `Debug`.
#[derive(Clone, Default)]
struct Pane {
    cards: Arc<Mutex<Vec<String>>>,
    debug: Arc<Mutex<Vec<String>>>,
}

impl Pane {
    fn cards(&self) -> Vec<String> {
        self.cards.lock().unwrap().clone()
    }
}

fn card_kind(c: &Card) -> String {
    match &c.ask {
        Ask::Ssh(p) => match &p.kind {
            PromptKind::Password => "password".into(),
            PromptKind::KeyboardInteractive { prompts, .. } => format!(
                "kbd:{}",
                prompts.first().map(|q| q.text.as_str()).unwrap_or("")
            ),
            PromptKind::HostKey { .. } => "hostkey".into(),
            PromptKind::KeyPassphrase { .. } => "passphrase".into(),
        },
        Ask::ConfirmRelease { .. } => "confirm".into(),
        Ask::Manager(m) => format!("manager {:?}", m.at.phase()),
        _ => "other".into(),
    }
}

/// A pane on its own thread answering cards with `answer`.
fn pane(
    mut rx: mpsc::Receiver<Request>,
    mut answer: impl FnMut(&Card) -> Reply + Send + 'static,
) -> Pane {
    let p = Pane::default();
    let q = p.clone();
    std::thread::spawn(move || {
        while let Some(r) = rx.blocking_recv() {
            q.debug.lock().unwrap().push(format!("{r:?}"));
            if let Request::Card(c) = r {
                q.cards.lock().unwrap().push(card_kind(&c));
                let reply = answer(&c);
                c.answer(reply);
            }
        }
    });
    p
}

fn secret(s: &str) -> Reply {
    Reply::Answer(Answer::Secret(Secret::new(s)))
}

/// A user-started attempt whose cards a fake pane answers.
fn by_hand(t: &Target, answer: impl FnMut(&Card) -> Reply + Send + 'static) -> (Attempt, Pane) {
    let (broker, rx) = UiBroker::with_sign_in(t, SignIn::default(), None);
    let p = pane(rx, answer);
    (
        Attempt {
            target: t.clone(),
            broker,
            requests: None,
        },
        p,
    )
}

/// Unattended attempts as the app makes them; every request they put on their queue is kept for the test.
fn automatic(t: &Target, seen: Arc<Mutex<Vec<String>>>) -> MakeAttempt {
    automatic_with(t, SignIn::default(), None, seen)
}

fn automatic_with(
    t: &Target,
    plan: SignIn,
    vault: Option<Arc<dyn Vault>>,
    seen: Arc<Mutex<Vec<String>>>,
) -> MakeAttempt {
    let t = t.clone();
    Arc::new(move || {
        let (broker, mut rx) = UiBroker::unattended(&t, plan.clone(), vault.clone());
        let seen = seen.clone();
        std::thread::spawn(move || {
            while let Some(r) = rx.blocking_recv() {
                seen.lock().unwrap().push(format!("{r:?}"));
            }
        });
        Ok(Attempt {
            target: t.clone(),
            broker,
            requests: None,
        })
    })
}

fn password_server(methods: Vec<MethodKind>) -> TestServer {
    TestServer::start(
        3,
        ServerOpts {
            methods,
            password: Some(RIGHT.into()),
            ..Default::default()
        },
    )
}

/// A password tunnel signs in through the card, carries bytes, and the typed password appears in no event, no pane
/// request and no server log line. Stop is reported only once the port is free again.
#[test]
fn a_password_tunnel_comes_up_carries_bytes_and_stops_cleanly() {
    let server = password_server(vec![MethodKind::Password]);
    let dir = tempfile::tempdir().unwrap();
    let t = target(
        server.port(),
        known_hosts(dir.path(), &server, server.port()),
    );
    let (to, listen) = (echo(), free_port());
    let tunnel = local_tunnel(listen, to);
    let events = Events::default();
    let mut runner = events.runner();
    let (first, pane) = by_hand(&t, |c| match card_kind(c).as_str() {
        "password" => secret(RIGHT),
        _ => Reply::Answer(Answer::Cancel),
    });
    let seen = Arc::new(Mutex::new(Vec::new()));
    runner
        .start(&tunnel, policy(), Some(first), automatic(&t, seen.clone()))
        .unwrap();
    wait_for("up", || runner.state("t-1") == State::Up);
    assert!(echoes_through(listen));
    assert_eq!(pane.cards(), ["password"]);
    assert_eq!(server.count("auth:password:alice:ok"), 1);
    assert!(runner.is_running("t-1"));

    assert!(runner.stop("t-1"));
    wait_for("stopped", || events.last() == State::Stopped);
    // M5: the port is free when Stopped arrives.
    TcpListener::bind(("127.0.0.1", listen)).expect("port free at Stopped");
    assert!(!runner.is_running("t-1"));

    let everything = format!(
        "{}{}{}",
        events.debug(),
        pane.debug.lock().unwrap().join("\n"),
        server.events().join("\n")
    );
    assert!(!everything.contains(RIGHT), "the password leaked");
}

/// Keyboard-interactive with a password round and a one-time code round (MFA): both cards, then up. Dynamic (SOCKS)
/// tunnel this time.
#[test]
fn keyboard_interactive_with_a_one_time_code_brings_a_socks_tunnel_up() {
    let server = TestServer::start(
        4,
        ServerOpts {
            methods: vec![MethodKind::KeyboardInteractive],
            kbd_rounds: vec![
                ("Password: ".into(), RIGHT.into()),
                ("Verification code: ".into(), CODE.into()),
            ],
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let t = target(
        server.port(),
        known_hosts(dir.path(), &server, server.port()),
    );
    let listen = free_port();
    let mut tunnel = local_tunnel(listen, 1);
    tunnel.kind = Kind::Dynamic;
    tunnel.target_host = None;
    tunnel.target_port = None;
    let events = Events::default();
    let mut runner = events.runner();
    let (first, pane) = by_hand(&t, |c| {
        let k = card_kind(c);
        if k.contains("Password") {
            Reply::Answer(Answer::Responses(vec![Secret::new(RIGHT)]))
        } else if k.contains("Verification code") {
            Reply::Answer(Answer::Responses(vec![Secret::new(CODE)]))
        } else {
            Reply::Answer(Answer::Cancel)
        }
    });
    runner
        .start(
            &tunnel,
            policy(),
            Some(first),
            automatic(&t, Arc::default()),
        )
        .unwrap();
    wait_for("up", || runner.state("t-1") == State::Up);
    assert_eq!(pane.cards(), ["kbd:Password: ", "kbd:Verification code: "]);
    // A SOCKS5 greeting is answered: the proxy listens.
    let mut s = TcpStream::connect(("127.0.0.1", listen)).unwrap();
    s.write_all(&[5, 1, 0]).unwrap();
    let mut reply = [0u8; 2];
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.read_exact(&mut reply).unwrap();
    assert_eq!(reply, [5, 0]);
    assert!(!events.debug().contains(RIGHT) && !events.debug().contains(CODE));
}

/// Wrong passwords: each typed answer is sent once (never re-sent by itself); after the engine's limit the tunnel
/// fails for good and nothing retries.
#[test]
fn wrong_passwords_fail_for_good_and_are_never_resent() {
    let server = password_server(vec![MethodKind::Password]);
    let dir = tempfile::tempdir().unwrap();
    let relay = Relay::new(server.port());
    let t = target(relay.port, known_hosts(dir.path(), &server, relay.port));
    let tunnel = local_tunnel(free_port(), echo());
    let events = Events::default();
    let mut runner = events.runner();
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    let (first, pane) = by_hand(&t, move |c| match card_kind(c).as_str() {
        "password" => secret(&format!("wrong-{}", n2.fetch_add(1, Ordering::SeqCst))),
        _ => Reply::Answer(Answer::Cancel),
    });
    runner
        .start(
            &tunnel,
            policy(),
            Some(first),
            automatic(&t, Arc::default()),
        )
        .unwrap();
    wait_for("failed", || {
        matches!(events.last(), State::Failed { retry_in: None, .. })
    });
    let typed = pane.cards().len();
    assert!(typed >= 1);
    assert_eq!(
        server.count("auth:password:alice:bad"),
        typed,
        "one try per typed answer"
    );
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(
        relay.connections(),
        1,
        "no automatic attempt after an auth failure"
    );
    let State::Failed { reason, .. } = events.last() else {
        unreachable!()
    };
    assert!(reason.to_lowercase().contains("auth"), "{reason}");
}

/// Cancel on the password card: nothing is sent, the tunnel is stopped, nothing retries.
#[test]
fn cancel_sends_nothing_and_stops() {
    let server = password_server(vec![MethodKind::Password]);
    let dir = tempfile::tempdir().unwrap();
    let relay = Relay::new(server.port());
    let t = target(relay.port, known_hosts(dir.path(), &server, relay.port));
    let tunnel = local_tunnel(free_port(), echo());
    let events = Events::default();
    let mut runner = events.runner();
    let (first, pane) = by_hand(&t, |_| Reply::Answer(Answer::Cancel));
    runner
        .start(
            &tunnel,
            policy(),
            Some(first),
            automatic(&t, Arc::default()),
        )
        .unwrap();
    wait_for("stopped", || {
        events.states().len() > 1 && events.last() == State::Stopped
    });
    assert_eq!(pane.cards(), ["password"]);
    assert_eq!(server.count("auth:password"), 0, "{:?}", server.events());
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(relay.connections(), 1);
}

/// A changed host key is a hard stop before any credential: no card, nothing sent, no retry.
#[test]
fn a_changed_host_key_is_a_hard_stop() {
    let server = password_server(vec![MethodKind::Password]);
    let dir = tempfile::tempdir().unwrap();
    let relay = Relay::new(server.port());
    let kh = dir.path().join("known_hosts");
    let other = support::host_key_of(&ed25519(99));
    std::fs::write(
        &kh,
        format!("[127.0.0.1]:{} {}\n", relay.port, other.to_openssh()),
    )
    .unwrap();
    let t = target(relay.port, kh);
    let tunnel = local_tunnel(free_port(), echo());
    let events = Events::default();
    let mut runner = events.runner();
    let (first, pane) = by_hand(&t, |_| secret(RIGHT));
    runner
        .start(
            &tunnel,
            policy(),
            Some(first),
            automatic(&t, Arc::default()),
        )
        .unwrap();
    wait_for("failed", || {
        matches!(events.last(), State::Failed { retry_in: None, .. })
    });
    assert!(pane.cards().is_empty(), "{:?}", pane.cards());
    assert_eq!(server.count("auth:password"), 0);
    let State::Failed { reason, .. } = events.last() else {
        unreachable!()
    };
    assert!(
        reason.to_lowercase().contains("host key changed"),
        "{reason}"
    );
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(relay.connections(), 1, "no retry after a host-key stop");
}

/// No prompt loop (Fable M1, M2): after a sign-in that needed a typed password, a drop goes to "Sign-in needed"
/// without connecting again. An automatic start of a password tunnel asks nothing and ends there too.
#[test]
fn a_drop_after_a_typed_sign_in_waits_for_the_user_and_automatic_starts_never_ask() {
    let server = password_server(vec![MethodKind::Password]);
    let dir = tempfile::tempdir().unwrap();
    let relay = Relay::new(server.port());
    let t = target(relay.port, known_hosts(dir.path(), &server, relay.port));
    let tunnel = local_tunnel(free_port(), echo());
    let events = Events::default();
    let mut runner = events.runner();
    let (first, pane) = by_hand(&t, |_| secret(RIGHT));
    let seen = Arc::new(Mutex::new(Vec::new()));
    runner
        .start(&tunnel, policy(), Some(first), automatic(&t, seen.clone()))
        .unwrap();
    wait_for("up", || runner.state("t-1") == State::Up);
    relay.cut();
    wait_for("waiting", || {
        matches!(
            events.last(),
            State::Waiting {
                wait: Wait::SignIn,
                ..
            }
        )
    });
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(relay.connections(), 1, "no automatic attempt");
    assert_eq!(pane.cards(), ["password"], "asked once");

    // Autostart (no attempt by hand): unattended, no card ever queued, waits for the user.
    let events2 = Events::default();
    let mut runner2 = events2.runner();
    let mut t2 = tunnel.clone();
    t2.bind_port = free_port();
    runner2
        .start(&t2, policy(), None, automatic(&t, seen.clone()))
        .unwrap();
    wait_for("waiting", || {
        matches!(
            events2.last(),
            State::Waiting {
                wait: Wait::SignIn,
                ..
            }
        )
    });
    assert!(
        !seen.lock().unwrap().iter().any(|r| r.starts_with("Card")),
        "{:?}",
        seen.lock().unwrap()
    );
    assert_eq!(
        server.count("auth:password"),
        1,
        "nothing sent automatically"
    );
}

/// M1: a credential that asks before each release is never released by an automatic attempt.
#[test]
fn an_automatic_attempt_never_releases_a_presence_gated_credential() {
    struct Never(AtomicUsize);
    impl Vault for Never {
        fn release_to(
            &self,
            _: &str,
            _: &myxterm_vault::Destination<'_>,
        ) -> Result<myxterm_vault::Release, myxterm_vault::Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(myxterm_vault::Error::Unavailable("test".into()))
        }
        fn mark_rejected(&self, _: &str) {}
    }
    let server = password_server(vec![MethodKind::Password]);
    let dir = tempfile::tempdir().unwrap();
    let t = target(
        server.port(),
        known_hosts(dir.path(), &server, server.port()),
    );
    let vault = Arc::new(Never(AtomicUsize::new(0)));
    let plan = SignIn {
        target: Some(CredentialPlan {
            still: Default::default(),
            id: "c-1".into(),
            label: "lab".into(),
            username: Some("alice".into()),
            require_presence: true,
            unproven: false,
            external: None,
        }),
        ..SignIn::default()
    };
    let seen = Arc::new(Mutex::new(Vec::new()));
    let events = Events::default();
    let mut runner = events.runner();
    runner
        .start(
            &local_tunnel(free_port(), echo()),
            policy(),
            None,
            automatic_with(&t, plan, Some(vault.clone()), seen.clone()),
        )
        .unwrap();
    wait_for("waiting", || {
        matches!(
            events.last(),
            State::Waiting {
                wait: Wait::SignIn,
                ..
            }
        )
    });
    assert_eq!(vault.0.load(Ordering::SeqCst), 0, "never read");
    assert!(!seen.lock().unwrap().iter().any(|r| r.starts_with("Card")));
    assert_eq!(server.count("auth:password"), 0);
}

/// Key-only tunnels: an automatic start signs in with the key (no card), and after a drop the tunnel reconnects by
/// itself. PROD never does.
#[test]
fn key_only_tunnels_start_and_reconnect_by_themselves_but_prod_does_not() {
    let key = ed25519(21);
    let server = TestServer::start(
        5,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(key.public_key().clone()),
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let relay = Relay::new(server.port());
    let mut t = target(relay.port, known_hosts(dir.path(), &server, relay.port));
    t.hop.identity_files = vec![write_key(dir.path(), "id", &key)];
    let to = echo();
    let tunnel = local_tunnel(free_port(), to);
    let events = Events::default();
    let mut runner = events.runner();
    let seen = Arc::new(Mutex::new(Vec::new()));
    runner
        .start(&tunnel, policy(), None, automatic(&t, seen.clone()))
        .unwrap();
    wait_for("up", || runner.state("t-1") == State::Up);
    assert!(echoes_through(tunnel.bind_port));
    relay.cut();
    wait_for("up again", || events.ups() == 2);
    assert!(echoes_through(tunnel.bind_port));
    assert!(!seen.lock().unwrap().iter().any(|r| r.starts_with("Card")));

    // PROD: a drop waits for "Start again".
    let mut prod = tunnel.clone();
    prod.id = "t-prod".into();
    prod.bind_port = free_port();
    let events2 = Events::default();
    let mut runner2 = events2.runner();
    runner2
        .start(
            &prod,
            Policy {
                prod: true,
                ..policy()
            },
            None,
            automatic(&t, seen.clone()),
        )
        .unwrap();
    wait_for("up", || runner2.state("t-prod") == State::Up);
    let before = relay.connections();
    relay.cut();
    wait_for("waiting", || {
        matches!(
            events2.last(),
            State::Waiting {
                wait: Wait::StartAgain,
                ..
            }
        )
    });
    std::thread::sleep(Duration::from_millis(500));
    // The non-PROD tunnel's own reconnect may add one; the PROD one adds none.
    assert!(relay.connections() <= before + 1);
    drop(runner);
}

/// A forward the server refuses after sign-in ends the connection (no signed-in connection left without its
/// forward) and fails for good.
#[test]
fn a_refused_remote_forward_closes_the_connection_and_fails() {
    let server = password_server(vec![MethodKind::Password]);
    let dir = tempfile::tempdir().unwrap();
    let t = target(
        server.port(),
        known_hosts(dir.path(), &server, server.port()),
    );
    let mut tunnel = local_tunnel(free_port(), echo());
    tunnel.kind = Kind::Remote;
    let events = Events::default();
    let mut runner = events.runner();
    let (first, _pane) = by_hand(&t, |_| secret(RIGHT));
    runner
        .start(
            &tunnel,
            policy(),
            Some(first),
            automatic(&t, Arc::default()),
        )
        .unwrap();
    wait_for("failed", || {
        matches!(events.last(), State::Failed { retry_in: None, .. })
    });
    let State::Failed { reason, .. } = events.last() else {
        unreachable!()
    };
    assert!(reason.contains("forward didn't start"), "{reason}");
    wait_for("server sees the disconnect", || {
        server.count("session:end") == 1
    });
}

/// HOST_KEY_REPLACE_R2 F2: the first remote tunnel after the server's key was replaced, signed in with nothing typed,
/// opens nothing on the server and waits; starting it again opens it.
#[test]
fn a_remote_tunnel_right_after_a_replaced_key_waits_for_a_second_start() {
    let server = TestServer::start(
        3,
        ServerOpts {
            accept_none: true,
            remote_forward: true,
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let t = target(
        server.port(),
        known_hosts(dir.path(), &server, server.port()),
    );
    let mut tunnel = local_tunnel(free_port(), echo());
    tunnel.kind = Kind::Remote;
    let events = Events::default();
    let mut runner = events.runner();
    assert!(myxterm_sshterm::replaced::note("127.0.0.1", server.port()));
    let mut start = |first: bool| {
        let mut t = t.clone();
        t.replaced = myxterm_sshterm::replaced::pending_for(&t);
        assert_eq!(t.replaced.len(), 1);
        let by_hand = first.then(|| by_hand(&t, |_| secret(RIGHT)).0);
        runner
            .start(&tunnel, policy(), by_hand, automatic(&t, Arc::default()))
            .unwrap();
    };
    for (by_hand, says) in [(false, "nobody was here"), (true, "Start the tunnel again")] {
        start(by_hand);
        wait_for("waiting", || {
            matches!(
                events.last(),
                State::Waiting {
                    wait: Wait::StartAgain,
                    ..
                }
            )
        });
        let State::Waiting { reason, .. } = events.last() else {
            unreachable!()
        };
        assert!(
            reason.contains("replaced just now") && reason.contains(says),
            "{reason}"
        );
        assert_eq!(server.count("tcpip-forward"), 0, "{:?}", server.events());
    }
    start(true);
    wait_for("up", || events.last() == State::Up);
    assert_eq!(server.count("tcpip-forward"), 1);
    myxterm_sshterm::replaced::withdraw("127.0.0.1", server.port());
}

/// Fable TUNNELS_SIGN_IN M6: an automatic attempt never starts a proxy command (a program run with nobody there);
/// the tunnel waits for Start again.
#[test]
fn an_automatic_attempt_never_runs_a_proxy_command() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("proxy-ran");
    let mut t = target(free_port(), dir.path().join("known_hosts"));
    t.proxy = Some(myxterm_ssh::Proxy::Command(vec![
        "/usr/bin/touch".into(),
        marker.display().to_string(),
    ]));
    let tunnel = local_tunnel(free_port(), echo());
    let events = Events::default();
    let mut runner = events.runner();
    let seen = Arc::new(Mutex::new(Vec::new()));
    runner
        .start(&tunnel, policy(), None, automatic(&t, seen.clone()))
        .unwrap();
    wait_for("waiting", || {
        matches!(
            events.last(),
            State::Waiting {
                wait: Wait::StartAgain,
                ..
            }
        )
    });
    std::thread::sleep(Duration::from_millis(200));
    assert!(!marker.exists(), "the proxy command ran unattended");
    assert!(seen.lock().unwrap().is_empty());
}

/// Code review S3: the connection drops right after the user typed a password: no automatic retry (it would send a
/// stored password and stop at the code). The engine reports this drop as an authentication failure (final) or a
/// network error (then the tunnel waits for Sign in); either way nothing reconnects by itself.
#[test]
fn a_drop_while_signing_in_by_hand_is_never_retried_by_itself() {
    let server = password_server(vec![MethodKind::Password]);
    let dir = tempfile::tempdir().unwrap();
    let relay = Arc::new(Relay::new(server.port()));
    let t = target(relay.port, known_hosts(dir.path(), &server, relay.port));
    let tunnel = local_tunnel(free_port(), echo());
    let events = Events::default();
    let mut runner = events.runner();
    let cut = relay.clone();
    let (first, pane) = by_hand(&t, move |_| {
        cut.cut();
        secret(RIGHT)
    });
    let seen = Arc::new(Mutex::new(Vec::new()));
    runner
        .start(&tunnel, policy(), Some(first), automatic(&t, seen.clone()))
        .unwrap();
    wait_for("given up", || {
        matches!(
            events.last(),
            State::Waiting {
                wait: Wait::SignIn,
                ..
            } | State::Failed { retry_in: None, .. }
        )
    });
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(relay.connections(), 1, "nothing reconnected by itself");
    assert!(
        !events.states().iter().any(|s| matches!(
            s,
            State::Failed {
                retry_in: Some(_),
                ..
            }
        )),
        "no retry was scheduled"
    );
    assert_eq!(pane.cards(), ["password"]);
    assert!(seen.lock().unwrap().is_empty());
    assert!(!events.debug().contains(RIGHT));
}

/// Code review S1: a tunnel whose session became PROD while it was up doesn't reconnect by itself after a drop. The same for
/// one whose session sync sent to another place (SYNC-001, code review N4).
#[test]
fn a_tunnel_that_became_prod_while_up_does_not_reconnect() {
    held_while_up(|r| r.set_prod("t-1", true), "PROD tunnels");
    held_while_up(|r| r.set_moved("t-1"), "leads to another place");
}

fn held_while_up(hold: impl Fn(&Runner), why: &str) {
    let key = ed25519(22);
    let server = TestServer::start(
        6,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(key.public_key().clone()),
            ..Default::default()
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let relay = Relay::new(server.port());
    let mut t = target(relay.port, known_hosts(dir.path(), &server, relay.port));
    t.hop.identity_files = vec![write_key(dir.path(), "id", &key)];
    let tunnel = local_tunnel(free_port(), echo());
    let events = Events::default();
    let mut runner = events.runner();
    let seen = Arc::new(Mutex::new(Vec::new()));
    runner
        .start(&tunnel, policy(), None, automatic(&t, seen))
        .unwrap();
    wait_for("up", || runner.state("t-1") == State::Up);
    hold(&runner);
    relay.cut();
    wait_for("waiting", || {
        matches!(
            events.last(),
            State::Waiting {
                wait: Wait::StartAgain,
                ..
            }
        )
    });
    let State::Waiting { reason, .. } = events.last() else {
        panic!("waits");
    };
    assert!(reason.contains(why), "{reason}");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(relay.connections(), 1, "no automatic reconnect");
}
