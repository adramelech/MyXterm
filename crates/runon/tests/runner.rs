//! The runner against the in-process russh server of crates/ssh (no Docker, loopback only): exact command, host-key
//! policy, planned-method-only authentication, the always-on auth stop, stdin closed, timeout, cancel, output cap.

#[path = "../../ssh/tests/support/mod.rs"]
mod support;

use myxterm_runon::outcome::StopTracker;
use myxterm_runon::plan::{AuthPlan, Endpoint, Env, Target};
use myxterm_runon::runner::NoSecrets;
use myxterm_runon::{
    ExecSettings, Failure, HostResult, HostState, RunEvent, Secrets, StopRule, run_stage,
};
use myxterm_ssh::{AgentSource, KnownHosts, Secret};
use russh::MethodKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::*;

fn trust(kh: &Path, server: &TestServer) {
    KnownHosts::add(kh, "127.0.0.1", server.port(), &server.host_key, false).unwrap();
}

fn target(id: usize, server: &TestServer, user: &str, auth: AuthPlan) -> Target {
    Target {
        id,
        session_id: format!("s{id}"),
        name: format!("host{id}"),
        folder: vec![],
        env: Env::Other("lab".into()),
        endpoint: Endpoint::new("127.0.0.1", server.port(), user),
        jumps: vec![],
        auth,
        certificates: vec![],
        also: vec![],
        folded: vec![],
    }
}

fn settings(kh: &Path) -> ExecSettings {
    let mut s = ExecSettings::new(vec![kh.to_path_buf()]);
    s.agent = AgentSource::Disabled;
    s.connect_timeout = Duration::from_secs(5);
    s.exec_timeout = Duration::from_secs(10);
    s
}

/// Runs one stage to the end and returns the host results by target id, in event order.
async fn run(
    targets: Vec<Target>,
    command: &str,
    s: ExecSettings,
    secrets: Arc<dyn Secrets>,
    rule: StopRule,
    cancel_after: Option<Duration>,
) -> (Vec<(usize, HostResult)>, bool) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let h = run_stage(
        &tokio::runtime::Handle::current(),
        targets,
        Arc::from(command),
        s,
        secrets,
        StopTracker::new(rule),
        move |e| {
            let _ = tx.send(e);
        },
    );
    if let Some(d) = cancel_after {
        tokio::time::sleep(d).await;
        h.cancel();
    }
    let mut out = Vec::new();
    loop {
        match tokio::time::timeout(Duration::from_secs(30), rx.recv())
            .await
            .expect("stage hung")
        {
            Some(RunEvent::Host { target, result }) => out.push((target, *result)),
            Some(RunEvent::StageDone { cancelled }) => return (out, cancelled),
            None => panic!("runner ended without StageDone"),
        }
    }
}

fn key_server() -> (TestServer, tempfile::TempDir, PathBuf, PathBuf) {
    let client = ed25519(42);
    let server = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            accepted_key: Some(client.public_key().clone()),
            password: Some("pw".into()),
            ..Default::default()
        },
    );
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    let key = write_key(d.path(), "id_run", &client);
    (server, d, kh, key)
}

fn keys(key: &Path) -> AuthPlan {
    AuthPlan::KeyFiles {
        files: vec![key.to_path_buf()],
    }
}

/// SSH_CERTIFICATES_R1 M4: a host its certificate proves runs like a recorded one; one whose certificate failed isn't
/// connected, and the row says why; one that a recorded key contradicts never gets the saved password.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn certified_hosts_run_and_doubtful_ones_get_no_password() {
    use russh::keys::ssh_key::certificate::{Builder, CertType};
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let server = |until: u64| {
        let key = ed25519(1).public_key().key_data().clone();
        let mut b = Builder::new(vec![3; 16], key, now - 3600, until).unwrap();
        b.cert_type(CertType::Host).unwrap();
        b.valid_principal("127.0.0.1").unwrap();
        TestServer::start(
            1,
            ServerOpts {
                methods: vec![MethodKind::Password],
                password: Some("pw".into()),
                host_certificates: vec![b.sign(&ed25519(50)).unwrap()],
                ..Default::default()
            },
        )
    };
    let (good, expired, differs) = (server(now + 3600), server(now - 60), server(now + 3600));
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    std::fs::write(
        &kh,
        format!(
            "@cert-authority 127.0.0.1 {}\n[127.0.0.1]:{} {}\n",
            host_key_of(&ed25519(50)).to_openssh(),
            differs.port(),
            host_key_of(&ed25519(9)).to_openssh()
        ),
    )
    .unwrap();
    let pw = || AuthPlan::StoredPassword {
        credential: "cred-1".into(),
        label: "ops".into(),
    };
    let secrets = Arc::new(FixedSecret("pw", Mutex::default()));
    let mut s = settings(&kh);
    s.concurrency = 1;
    let rule = StopRule {
        first_failure: false,
        max_failures: None,
    };
    let targets = [&good, &expired, &differs]
        .iter()
        .enumerate()
        .map(|(i, x)| target(i, x, "tester", pw()))
        .collect();
    let (r, _) = run(targets, "uptime", s, secrets.clone(), rule, None).await;
    assert!(
        matches!(r[0].1.state, HostState::Finished { .. }),
        "{:?}",
        r[0].1.state
    );
    let why = |i: usize| match &r[i].1.state {
        HostState::NotStarted { failure } => format!("{failure:?}"),
        other => panic!("{other:?}"),
    };
    assert!(
        why(1).starts_with("HostKey") && why(1).contains("it expired on"),
        "{}",
        why(1)
    );
    assert!(why(2).contains("known_hosts has another key"), "{}", why(2));
    assert_eq!(
        secrets.1.lock().unwrap().len(),
        1,
        "one password left the store"
    );
    assert_eq!(expired.count("auth:"), 0);
    assert_eq!(differs.count("auth:password"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runs_the_exact_command_and_records_ip_and_host_key() {
    let (server, _d, kh, key) = key_server();
    trust(&kh, &server);
    let cmd = "printf '%s' \"$HOME\" | wc -c; echo 'a  b'";
    let (r, cancelled) = run(
        vec![target(0, &server, "tester", keys(&key))],
        cmd,
        settings(&kh),
        Arc::new(NoSecrets),
        StopRule::default(),
        None,
    )
    .await;
    assert!(!cancelled);
    let res = &r[0].1;
    // The canned server reply: exit 7, the command echoed, "err" on stderr.
    assert_eq!(
        res.state,
        HostState::Finished {
            exit: Some(7),
            signal: None
        }
    );
    assert_eq!(
        res.stdout.text(),
        format!("ran: {cmd}\n"),
        "sent byte for byte, not re-quoted"
    );
    assert_eq!(res.stderr.text(), "err\n");
    assert_eq!(res.connected_ip.as_deref(), Some("127.0.0.1"));
    assert_eq!(
        res.host_key.as_deref(),
        Some(server.host_key.fingerprint().as_str())
    );
    assert!(res.duration.is_some());
    let ev = server.events();
    assert!(ev.iter().any(|e| e == &format!("exec:{cmd}")));
    assert!(
        !ev.iter().any(|e| e.starts_with("pty")
            || e.starts_with("shell")
            || e.starts_with("direct-tcpip"))
    );
}

/// Host keys must already be trusted: unknown = that host fails, nothing is sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unknown_host_key_fails_that_host_and_nothing_is_sent() {
    let (server, _d, kh, key) = key_server();
    std::fs::write(&kh, b"").unwrap();
    let (r, _) = run(
        vec![target(0, &server, "tester", keys(&key))],
        "uptime",
        settings(&kh),
        Arc::new(NoSecrets),
        StopRule::default(),
        None,
    )
    .await;
    assert!(
        matches!(&r[0].1.state, HostState::NotStarted { failure: Failure::HostKey(m) } if m.contains("known_hosts")),
        "{:?}",
        r[0].1.state
    );
    let ev = server.events();
    assert!(
        !ev.iter()
            .any(|e| e.starts_with("auth:") || e.starts_with("exec")),
        "{ev:?}"
    );
}

/// [`FixedSecret`] for a vault that knows the replaced keys of these ports.
struct Replaced(FixedSecret, Vec<u16>);
impl Secrets for Replaced {
    fn password(&self, credential: &str, host: &str, user: &str, prod: bool) -> Option<Secret> {
        self.0.password(credential, host, user, prod)
    }
    fn host_key_replaced(&self, host: &str, port: u16) -> bool {
        host == "127.0.0.1" && self.1.contains(&port)
    }
}

/// HOST_KEY_REPLACE_R3: known_hosts has the replaced key, but nobody signed in to the host since. Its rows fail with
/// the reason, the vault isn't read for them and nothing is sent; more of them than the sign-in stop allows don't keep
/// the next host from running.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replaced_host_key_gets_no_saved_password_and_the_other_hosts_run() {
    let (held, _d, kh, _key) = key_server();
    let (fine, _d2, kh2, _key2) = key_server();
    trust(&kh, &held);
    trust(&kh2, &fine);
    let both = [&kh, &kh2].map(|p| std::fs::read_to_string(p).unwrap());
    std::fs::write(&kh, both.concat()).unwrap();
    let pw = || AuthPlan::StoredPassword {
        credential: "cred-1".into(),
        label: "ops".into(),
    };
    let mut targets: Vec<_> = (0..4)
        .map(|i| target(i, &held, &format!("user{i}"), pw()))
        .collect();
    targets.push(target(4, &fine, "tester", pw()));
    let secrets = Arc::new(Replaced(
        FixedSecret("pw", Mutex::default()),
        vec![held.port()],
    ));
    let mut s = settings(&kh);
    s.concurrency = 1;
    let rule = StopRule {
        first_failure: false,
        max_failures: None,
    };
    let (r, _) = run(targets, "uptime", s, secrets.clone(), rule, None).await;
    assert_eq!(r.len(), 5);
    for (_, x) in &r[..4] {
        let HostState::NotStarted {
            failure: f @ Failure::HostKey(_),
        } = &x.state
        else {
            panic!("{:?}", x.state);
        };
        let text = f.text();
        assert!(
            text.contains("key was replaced") && text.contains("from a tab first"),
            "{text}"
        );
    }
    assert_eq!(
        r[4].1.state,
        HostState::Finished {
            exit: Some(7),
            signal: None
        }
    );
    assert_eq!(held.count("auth:password"), 0);
    assert_eq!(
        *secrets.0.1.lock().unwrap(),
        vec!["cred-1:127.0.0.1:tester:false".to_string()],
        "the vault was read for the other host only"
    );
}

struct FixedSecret(&'static str, Mutex<Vec<String>>);
impl Secrets for FixedSecret {
    fn password(&self, credential: &str, host: &str, user: &str, prod: bool) -> Option<Secret> {
        self.1
            .lock()
            .unwrap()
            .push(format!("{credential}:{host}:{user}:{prod}"));
        Some(Secret::new(self.0))
    }
    fn host_key_replaced(&self, _: &str, _: u16) -> bool {
        false
    }
}

/// B5: only the planned method; a refused key never falls through to a password, and a password plan never offers
/// keys. The stored password is released once, for the plan's own host and user.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_fall_through_between_methods() {
    let (server, d, kh, _key) = key_server();
    trust(&kh, &server);
    let wrong = write_key(d.path(), "id_wrong", &ed25519(99));
    let secrets = Arc::new(FixedSecret("pw", Mutex::default()));
    let (r, _) = run(
        vec![target(0, &server, "tester", keys(&wrong))],
        "uptime",
        settings(&kh),
        secrets.clone(),
        StopRule::default(),
        None,
    )
    .await;
    assert!(
        matches!(
            &r[0].1.state,
            HostState::NotStarted {
                failure: Failure::Auth(_)
            }
        ),
        "{:?}",
        r[0].1.state
    );
    assert_eq!(
        server.count("auth:password"),
        0,
        "no fall-through to a password"
    );
    assert!(
        secrets.1.lock().unwrap().is_empty(),
        "the vault was not even asked"
    );

    let offers_before = server.count("auth:offer");
    let pw = AuthPlan::StoredPassword {
        credential: "cred-1".into(),
        label: "ops".into(),
    };
    let (r, _) = run(
        vec![target(0, &server, "tester", pw)],
        "uptime",
        settings(&kh),
        secrets.clone(),
        StopRule::default(),
        None,
    )
    .await;
    assert_eq!(
        r[0].1.state,
        HostState::Finished {
            exit: Some(7),
            signal: None
        }
    );
    assert_eq!(
        *secrets.1.lock().unwrap(),
        vec!["cred-1:127.0.0.1:tester:false".to_string()]
    );
    assert_eq!(
        server.count("auth:offer"),
        offers_before,
        "a password plan offers no keys"
    );
    assert_eq!(server.count("auth:password:tester:ok"), 1);
}

/// B5: three authentication failures in a row stop the run even with "stop after the first failure" off; the hosts
/// after them are "not run".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn three_auth_failures_in_a_row_stop_the_stage() {
    // S3: the stop never overshoots, whatever the concurrency (hosts still signing in count against it).
    for concurrency in [1, 5, 20] {
        let (server, _d, kh, _key) = key_server();
        trust(&kh, &server);
        let targets: Vec<_> = (0..6)
            .map(|i| {
                target(
                    i,
                    &server,
                    &format!("user{i}"),
                    AuthPlan::StoredPassword {
                        credential: "c".into(),
                        label: "c".into(),
                    },
                )
            })
            .collect();
        let mut s = settings(&kh);
        s.concurrency = concurrency;
        let rule = StopRule {
            first_failure: false,
            max_failures: None,
        };
        let (r, cancelled) = run(
            targets,
            "uptime",
            s,
            Arc::new(FixedSecret("bad", Mutex::default())),
            rule,
            None,
        )
        .await;
        assert!(!cancelled);
        assert_eq!(r.len(), 6);
        let auth = r.iter().filter(|(_, x)| x.state.is_auth_failure()).count();
        let skipped = r
            .iter()
            .filter(|(_, x)| matches!(x.state, HostState::Skipped { .. }))
            .count();
        assert_eq!((auth, skipped), (3, 3));
        assert_eq!(
            server.count("auth:password"),
            3,
            "nothing sent to the hosts after the stop"
        );
    }
}

/// C7: an exit status in hand is never "outcome unknown": a channel held open after it (a background child keeping
/// the pipes, as sshd does) gives "finished" plus a note, after a short grace.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_then_held_channel_is_finished() {
    let (server, _d, kh, key) = key_server();
    trust(&kh, &server);
    let (r, _) = run(
        vec![target(0, &server, "tester", keys(&key))],
        "hang-after-exit",
        settings(&kh),
        Arc::new(NoSecrets),
        StopRule::default(),
        None,
    )
    .await;
    let res = &r[0].1;
    assert_eq!(
        res.state,
        HostState::Finished {
            exit: Some(0),
            signal: None
        }
    );
    assert!(
        res.note
            .as_deref()
            .is_some_and(|n| n.contains("stayed open"))
    );
    assert_eq!(res.stdout.text(), "restarted\n");
    assert!(
        res.duration.unwrap() < Duration::from_secs(6),
        "the grace, not the 10 s limit"
    );
}

/// B8: no exit status before the limit is "timed out, outcome unknown"; a cancel mid-command is "cancelled, outcome
/// unknown". Canned server replies, so on every OS.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timeout_and_cancel_mid_command() {
    let (server, _d, kh, key) = key_server();
    trust(&kh, &server);
    let mut s = settings(&kh);
    s.exec_timeout = Duration::from_millis(400);
    let (r, _) = run(
        vec![target(0, &server, "tester", keys(&key))],
        "hang",
        s,
        Arc::new(NoSecrets),
        StopRule::default(),
        None,
    )
    .await;
    assert_eq!(r[0].1.state, HostState::TimedOut { sent: true });
    let (r, cancelled) = run(
        vec![target(0, &server, "tester", keys(&key))],
        "hang",
        settings(&kh),
        Arc::new(NoSecrets),
        StopRule::default(),
        Some(Duration::from_millis(700)),
    )
    .await;
    assert!(cancelled);
    assert_eq!(r[0].1.state, HostState::Cancelled { sent: true });
}

/// B8: the connection drops mid-command: "sent, outcome unknown".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_connection_is_outcome_unknown() {
    let (server, _d, kh, key) = key_server();
    trust(&kh, &server);
    let t = target(0, &server, "tester", keys(&key));
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(700)).await;
        // Stopping the server ends its sessions: the client's transport closes.
        tokio::task::spawn_blocking(move || drop(server))
            .await
            .unwrap();
    });
    let (r, _) = run(
        vec![t],
        "hang",
        settings(&kh),
        Arc::new(NoSecrets),
        StopRule::default(),
        None,
    )
    .await;
    assert!(
        matches!(&r[0].1.state, HostState::OutcomeUnknown { .. }),
        "{:?}",
        r[0].1.state
    );
}

#[cfg(unix)]
mod shell {
    use super::*;

    fn shell_server() -> (TestServer, tempfile::TempDir, PathBuf, PathBuf) {
        let client = ed25519(43);
        let server = TestServer::start(
            2,
            ServerOpts {
                methods: vec![MethodKind::PublicKey],
                accepted_key: Some(client.public_key().clone()),
                exec_shell: true,
                ..Default::default()
            },
        );
        let d = tempfile::tempdir().unwrap();
        let kh = d.path().join("known_hosts");
        trust(&kh, &server);
        let key = write_key(d.path(), "id_sh", &client);
        (server, d, kh, key)
    }

    /// stdin is closed at once: `cat` ends instead of waiting for the timeout.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stdin_is_closed_immediately() {
        let (server, _d, kh, key) = shell_server();
        let mut s = settings(&kh);
        s.exec_timeout = Duration::from_secs(5);
        let (r, _) = run(
            vec![target(0, &server, "t", keys(&key))],
            "cat; echo done",
            s,
            Arc::new(NoSecrets),
            StopRule::default(),
            None,
        )
        .await;
        assert_eq!(
            r[0].1.state,
            HostState::Finished {
                exit: Some(0),
                signal: None
            }
        );
        assert_eq!(r[0].1.stdout.text(), "done\n");
        assert!(r[0].1.duration.unwrap() < Duration::from_secs(4));
    }

    /// B8: a timeout after the command was sent is "timed out, outcome unknown", never "failed".
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn timeout_after_sending_is_outcome_unknown() {
        let (server, _d, kh, key) = shell_server();
        let mut s = settings(&kh);
        s.exec_timeout = Duration::from_millis(400);
        let (r, _) = run(
            vec![target(0, &server, "t", keys(&key))],
            "sleep 5",
            s,
            Arc::new(NoSecrets),
            StopRule::default(),
            None,
        )
        .await;
        assert_eq!(r[0].1.state, HostState::TimedOut { sent: true });
        assert_eq!(
            r[0].1.state.knowledge(),
            myxterm_runon::Knowledge::SentOutcomeUnknown
        );
    }

    /// B8: cancel reports honestly: the running host "cancelled, outcome unknown", the queued one "not started".
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancel_tells_sent_from_never_started() {
        let (server, _d, kh, key) = shell_server();
        let mut s = settings(&kh);
        s.concurrency = 1;
        let t = vec![
            target(0, &server, "t", keys(&key)),
            target(1, &server, "u", keys(&key)),
        ];
        let (r, cancelled) = run(
            t,
            "sleep 5",
            s,
            Arc::new(NoSecrets),
            StopRule::default(),
            Some(Duration::from_millis(800)),
        )
        .await;
        assert!(cancelled);
        let state = |id| r.iter().find(|(t, _)| *t == id).unwrap().1.state.clone();
        assert_eq!(state(0), HostState::Cancelled { sent: true });
        assert_eq!(state(1), HostState::Cancelled { sent: false });
        assert_eq!(
            server.count("exec:"),
            1,
            "the queued host was never started"
        );
    }

    /// Output is capped per stream, head and tail kept; the cap holds for a command printing far more.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn output_is_capped_with_head_and_tail() {
        let (server, _d, kh, key) = shell_server();
        let mut s = settings(&kh);
        s.stream_cap = 64 * 1024;
        let cmd = "echo FIRST; head -c 3000000 /dev/zero | tr '\\0' x; echo; echo LAST";
        let (r, _) = run(
            vec![target(0, &server, "t", keys(&key))],
            cmd,
            s,
            Arc::new(NoSecrets),
            StopRule::default(),
            None,
        )
        .await;
        let o = &r[0].1.stdout;
        assert_eq!(
            r[0].1.state,
            HostState::Finished {
                exit: Some(0),
                signal: None
            }
        );
        assert!(o.truncated());
        assert_eq!(o.head.len() + o.tail.len(), 64 * 1024);
        assert!(o.total > 3_000_000);
        let text = o.text();
        assert!(text.starts_with("FIRST\n") && text.ends_with("LAST\n"));
    }
}

/// The board of hosts signs in by the same rules, and sends nothing by itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_alone_asks_nobody_and_runs_nothing() {
    use myxterm_runon::runner::sign_in;
    let (server, d, kh, key) = key_server();
    let t = target(0, &server, "ops", keys(&key));
    // Its key isn't known yet.
    let refused = sign_in(&t, &settings(&kh), Arc::new(NoSecrets), None).await;
    assert!(matches!(
        refused.err().map(|n| n.state),
        Some(HostState::NotStarted {
            failure: Failure::HostKey(_)
        })
    ));
    trust(&kh, &server);
    let conn = sign_in(&t, &settings(&kh), Arc::new(NoSecrets), None).await;
    let conn = conn.unwrap_or_else(|s| panic!("{s:?}"));
    assert!(!conn.is_closed());
    let x = conn.exec_command("echo hi").await;
    assert!(x.is_ok(), "channels can be opened on it");
    drop(conn);

    // Another key, and a saved password that isn't there: refused, not asked for.
    let other = write_key(d.path(), "id_other", &ed25519(43));
    let saved = AuthPlan::StoredPassword {
        credential: "c".into(),
        label: "c".into(),
    };
    for auth in [keys(&other), saved] {
        let t = target(0, &server, "ops", auth);
        let refused = sign_in(&t, &settings(&kh), Arc::new(NoSecrets), None).await;
        assert!(matches!(
            refused.err().map(|n| n.state),
            Some(HostState::NotStarted {
                failure: Failure::Auth(_)
            })
        ));
    }
}

/// Hosts of the board: servers that all want "right", in one known_hosts file.
fn password_servers(
    n: usize,
    after: Option<Duration>,
) -> (Vec<TestServer>, tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    let servers: Vec<_> = (0..n)
        .map(|_| {
            TestServer::start(
                1,
                ServerOpts {
                    methods: vec![MethodKind::Password],
                    password: Some("right".into()),
                    password_answer_after: after,
                    ..Default::default()
                },
            )
        })
        .collect();
    for s in &servers {
        trust(&kh, s);
    }
    (servers, d, kh)
}

fn saved(credential: &str) -> AuthPlan {
    AuthPlan::StoredPassword {
        credential: credential.into(),
        label: credential.into(),
    }
}

/// OPERATIONS_R1 M2: a wrong password for many hosts goes out once, however many are tried at a time and whatever
/// other logins do meanwhile; nothing sends it again before somebody allows it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_board_sends_a_wrong_password_once() {
    use myxterm_runon::ledger::{Key, Ledger};
    use myxterm_runon::runner::{Gate, sign_in};
    /// The login "good" is right, every other one is wrong.
    struct Two;
    impl Secrets for Two {
        fn password(&self, c: &str, _: &str, _: &str, _: bool) -> Option<Secret> {
            Some(Secret::new(if c == "good" { "right" } else { "wrong" }))
        }
        fn host_key_replaced(&self, _: &str, _: u16) -> bool {
            false
        }
    }
    let (servers, _d, kh) = password_servers(8, None);
    let gate = Gate {
        ledger: Arc::new(Ledger::default()),
        server: |_| true,
    };
    let go = |i: usize, login: &str| {
        let (t, s) = (target(i, &servers[i], "ops", saved(login)), settings(&kh));
        let gate = Some(gate.clone());
        tokio::spawn(async move { sign_in(&t, &s, Arc::new(Two), gate).await.map(drop) })
    };
    let bad = |s: &TestServer| s.count("auth:password:ops:bad");
    let all = |servers: &[TestServer]| servers.iter().map(bad).sum::<usize>();
    let tries: Vec<_> = (0..8)
        .map(|i| (i, go(i, if i % 2 == 0 { "bad" } else { "good" })))
        .collect();
    let (mut refused, mut held) = (0, 0);
    for (i, t) in tries {
        match t.await.unwrap() {
            Ok(()) => assert_eq!(i % 2, 1),
            Err(n) if n.signing_in => refused += 1,
            Err(n) => {
                assert_eq!(n.held.expect("why").key, Key::Login("bad".into()));
                held += 1;
            }
        }
    }
    assert_eq!((refused, held, all(&servers)), (1, 3, 1));
    // Again, by itself: nothing. Allowed for one host: once more, there.
    for i in [0, 2, 4] {
        assert!(
            go(i, "bad")
                .await
                .unwrap()
                .expect_err("held")
                .held
                .is_some()
        );
    }
    assert_eq!(all(&servers), 1);
    gate.ledger.allow(&[Key::Login("bad".into())]);
    let tried: Vec<_> = [0, 2, 4, 6].map(|i| go(i, "bad")).into();
    for t in tried {
        assert!(t.await.unwrap().is_err());
    }
    assert_eq!(all(&servers), 2);
}

/// M3: what times out after the password was sent was a sign-in, and stops it as a refusal does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_sign_in_counts_as_a_refused_one() {
    use myxterm_runon::ledger::{Key, Ledger};
    use myxterm_runon::runner::{Gate, sign_in};
    let (servers, _d, kh) = password_servers(2, Some(Duration::from_secs(30)));
    let gate = Gate {
        ledger: Arc::new(Ledger::default()),
        server: |_| true,
    };
    let mut s = settings(&kh);
    s.connect_timeout = Duration::from_secs(2);
    s.sign_in_timeout = Some(Duration::from_secs(2));
    for (i, server) in servers.iter().enumerate() {
        let t = target(i, server, "ops", saved("slow"));
        let secrets = Arc::new(FixedSecret("wrong", Mutex::default()));
        let why = sign_in(&t, &s, secrets, Some(gate.clone())).await;
        let why = why.map(drop).expect_err("no answer");
        assert_eq!((why.signing_in, why.held.is_some()), (i == 0, i == 1));
    }
    assert!(gate.ledger.stopped(&[Key::Login("slow".into())]).is_some());
    assert_eq!(servers[1].count("auth:password"), 0);

    // A host that isn't there is no sign-in, and stops nothing.
    let mut t = target(3, &servers[0], "ops", saved("other"));
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    t.endpoint.port = port.local_addr().unwrap().port();
    drop(port);
    let why = sign_in(&t, &s, Arc::new(NoSecrets), Some(gate.clone())).await;
    let why = why.map(drop).expect_err("nobody there");
    assert!(!why.signing_in && why.held.is_none());
    assert!(gate.ledger.stopped(&[Key::Login("other".into())]).is_none());
}

/// S11: a server that can't be watched isn't signed in to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_kind_of_server_gets_no_sign_in() {
    use myxterm_runon::ledger::Ledger;
    use myxterm_runon::runner::{Gate, sign_in};
    let (servers, _d, kh) = password_servers(1, None);
    let gate = Gate {
        ledger: Arc::new(Ledger::default()),
        server: |name| !name.starts_with("SSH-2.0-"),
    };
    let t = target(0, &servers[0], "ops", saved("good"));
    let secrets = Arc::new(FixedSecret("right", Mutex::default()));
    let why = sign_in(&t, &settings(&kh), secrets.clone(), Some(gate)).await;
    let why = why.map(drop).expect_err("another server");
    assert!(why.other_server && !why.signing_in);
    assert_eq!(servers[0].count("auth:"), 0);
    assert!(
        secrets.1.lock().unwrap().is_empty(),
        "the vault wasn't read"
    );
}
