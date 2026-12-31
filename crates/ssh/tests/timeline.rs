//! SSH-002: every kind of failure, at the target reached directly and behind a jump host, is written down at exactly its
//! hop and step with its category; a working connection has every step; nothing secret is ever in the text.

mod support;

use myxterm_ssh::timeline::{Algorithms, Category, Outcome, Reason, Recorder, Role, StepKind};
use myxterm_ssh::{
    AgentSource, Answer, ConnectConfig, HopConfig, KnownHosts, PromptKindTag, Proxy, ProxyAuth,
    ProxyKind, ProxyServer, Secret, connect_recorded,
};
use russh::MethodKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use zeroize::Zeroizing;

const HOST: &str = "127.0.0.1";

fn pw_server(seed: u8, opts: ServerOpts) -> TestServer {
    TestServer::start(
        seed,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw".into()),
            ..opts
        },
    )
}

fn hop(host: &str, port: u16) -> HopConfig {
    HopConfig::new(host, port, "tester")
}

fn cfg(target: HopConfig, jump: Option<&TestServer>, kh: &Path) -> ConnectConfig {
    let mut c = ConnectConfig::new(target, vec![kh.to_path_buf()]);
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(5);
    if let Some(j) = jump {
        c.jumps = vec![hop(HOST, j.port())];
    }
    c
}

/// What a broken host does, and what the record must say.
struct Case {
    what: &'static str,
    host: &'static str,
    port: u16,
    /// The host key its known_hosts line has (`None`: no line).
    key: Option<myxterm_ssh::HostKey>,
    direct: (StepKind, Reason),
    /// Behind a jump host, where that differs: only the jump host sees the name lookup and the TCP connection.
    jumped: Option<(StepKind, Reason)>,
    category: Category,
    timeout: Duration,
}

/// Every hop is up to its sign-in, except the last one, which fails as `case` says.
async fn check(case: &Case, through_jump: bool) {
    let what = format!("{}, through a jump host: {through_jump}", case.what);
    let dir = tempfile::tempdir().unwrap();
    let kh: PathBuf = dir.path().join("known_hosts");
    let jump = through_jump.then(|| pw_server(1, ServerOpts::default()));
    if let Some(j) = &jump {
        KnownHosts::add(&kh, HOST, j.port(), &j.host_key, false).unwrap();
    }
    if let Some(key) = &case.key {
        KnownHosts::add(&kh, case.host, case.port, key, false).unwrap();
    }
    let mut c = cfg(hop(case.host, case.port), jump.as_ref(), &kh);
    c.timeout = case.timeout;
    let mut answers = vec![];
    if through_jump {
        answers.push(password("pw"));
    }
    // Right for the sign-in that is cut, wrong for the one that is refused.
    answers.push(password("not-it"));
    let rec = Recorder::new();
    let r = connect_recorded(c, ScriptBroker::new(answers), rec.clone()).await;
    assert!(r.is_err(), "{what}");
    let a = rec.snapshot().unwrap();
    let f = a
        .failure()
        .unwrap_or_else(|| panic!("{what}: no failure in {a:#?}"));
    let (step, reason) = match (through_jump, &case.jumped) {
        (true, Some(j)) => j,
        _ => &case.direct,
    };
    assert_eq!((f.step, f.reason), (*step, reason), "{what}: {a:#?}");
    assert_eq!(f.reason.category(), case.category, "{what}");
    assert_eq!(f.hop.role, Role::Target, "{what}");
    assert_eq!((f.hop.host.as_str(), f.hop.port), (case.host, case.port));
    assert_eq!(a.hops.len(), 1 + usize::from(through_jump), "{what}");
    assert_eq!(
        f.hop.steps.last().unwrap().kind,
        *step,
        "{what}: nothing after it"
    );
    for s in a.hops.iter().flat_map(|h| &h.steps) {
        let failed = matches!(s.outcome, Outcome::Failed(_));
        assert_eq!(failed, s.outcome != Outcome::Ok, "{what}: {s:?} still runs");
    }
    if through_jump {
        let j = &a.hops[0];
        assert_eq!(j.role, Role::Jump { n: 1, of: 1 });
        let kinds: Vec<StepKind> = j.steps.iter().map(|s| s.kind).collect();
        use StepKind::*;
        assert_eq!(kinds, [Tcp, KeyExchange, HostKey, SignIn], "{what}");
        assert!(j.steps.iter().all(|s| s.outcome == Outcome::Ok), "{what}");
    }
}

/// A host that takes the TCP connection and then says `line` and hangs up, or says nothing at all.
async fn raw_host(line: Option<&'static str>) -> u16 {
    let l = TcpListener::bind((HOST, 0)).await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut kept = Vec::new();
        while let Ok((mut s, _)) = l.accept().await {
            match line {
                Some(line) => {
                    let _ = s.write_all(line.as_bytes()).await;
                    // The client's own line is read first, so this is an end and not a reset.
                    let _ = s.read(&mut [0u8; 256]).await;
                }
                None => kept.push(s),
            }
        }
    });
    port
}

const SOON: Duration = Duration::from_secs(5);

#[tokio::test(flavor = "multi_thread")]
async fn every_failure_is_at_its_hop_and_step_with_its_category() {
    let closed_port = {
        let l = std::net::TcpListener::bind((HOST, 0)).unwrap();
        l.local_addr().unwrap().port()
    };
    let kex = pw_server(
        2,
        ServerOpts {
            kex: Some(vec![russh::kex::DH_G14_SHA1]),
            ..Default::default()
        },
    );
    let good = pw_server(3, ServerOpts::default());
    let hangs_up = pw_server(
        4,
        ServerOpts {
            hang_up_on_password: true,
            ..Default::default()
        },
    );
    let case = |what, host, port, key, direct, category| Case {
        what,
        host,
        port,
        key,
        direct,
        jumped: None,
        category,
        timeout: SOON,
    };
    let cases = [
        Case {
            jumped: Some((StepKind::JumpChannel, Reason::JumpConnect)),
            ..case(
                "unknown name",
                "no-such-host.invalid",
                22,
                None,
                (StepKind::Dns, Reason::NameLookup),
                Category::Network,
            )
        },
        Case {
            jumped: Some((StepKind::JumpChannel, Reason::JumpConnect)),
            ..case(
                "TCP refused",
                HOST,
                closed_port,
                None,
                (StepKind::Tcp, Reason::Refused),
                Category::Network,
            )
        },
        Case {
            timeout: Duration::from_secs(2),
            ..case(
                "timeout",
                HOST,
                raw_host(None).await,
                None,
                (StepKind::KeyExchange, Reason::TimedOut),
                Category::Network,
            )
        },
        case(
            "host key changed",
            HOST,
            good.port(),
            Some(host_key_of(&ed25519(99))),
            (StepKind::HostKey, Reason::HostKeyChanged),
            Category::Authentication,
        ),
        case(
            "host key not accepted",
            HOST,
            good.port(),
            None,
            (StepKind::HostKey, Reason::Cancelled),
            Category::Cancelled,
        ),
        case(
            "sign-in refused",
            HOST,
            good.port(),
            Some(good.host_key.clone()),
            (StepKind::SignIn, Reason::SignInRefused),
            Category::Authentication,
        ),
        case(
            "closed in the key exchange",
            HOST,
            raw_host(Some("SSH-2.0-gone\r\n")).await,
            None,
            (StepKind::KeyExchange, Reason::ServerClosed),
            Category::Server,
        ),
        case(
            "closed in the sign-in",
            HOST,
            hangs_up.port(),
            Some(hangs_up.host_key.clone()),
            (StepKind::SignIn, Reason::ServerClosed),
            Category::Server,
        ),
    ];
    for c in &cases {
        for through_jump in [false, true] {
            check(c, through_jump).await;
        }
    }

    // No key exchange in common: what each side offered, exactly (REG-039).
    for through_jump in [false, true] {
        let jump = through_jump.then(|| pw_server(1, ServerOpts::default()));
        let dir = tempfile::tempdir().unwrap();
        let kh = dir.path().join("known_hosts");
        if let Some(j) = &jump {
            KnownHosts::add(&kh, HOST, j.port(), &j.host_key, false).unwrap();
        }
        let rec = Recorder::new();
        let c = cfg(hop(HOST, kex.port()), jump.as_ref(), &kh);
        let r = connect_recorded(c, ScriptBroker::new(vec![password("pw")]), rec.clone()).await;
        assert!(r.is_err());
        let a = rec.snapshot().unwrap();
        let f = a.failure().unwrap();
        assert_eq!((f.hop.role, f.step), (Role::Target, StepKind::KeyExchange));
        assert_eq!(f.reason.category(), Category::Protocol);
        let Reason::NoCommon(n) = f.reason else {
            panic!("{:?}", f.reason)
        };
        assert_eq!(n.what, Algorithms::KeyExchange);
        assert_eq!(n.theirs, ["diffie-hellman-group14-sha1"]);
        assert!(n.ours.iter().any(|o| o == "curve25519-sha256"), "{n:?}");
        assert!(n.ours.iter().all(|o| o != "diffie-hellman-group14-sha1"));
        let text = a.report(false);
        assert!(text.contains("offered there:  diffie-hellman-group14-sha1"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_working_connection_through_a_jump_host_has_every_step() {
    let (jump, target) = (
        pw_server(1, ServerOpts::default()),
        pw_server(2, ServerOpts::default()),
    );
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    for s in [&jump, &target] {
        KnownHosts::add(&kh, HOST, s.port(), &s.host_key, false).unwrap();
    }
    let rec = Recorder::new();
    let broker = ScriptBroker::new(vec![password("pw"), password("pw")]);
    let conn = connect_recorded(
        cfg(hop(HOST, target.port()), Some(&jump), &kh),
        broker,
        rec.clone(),
    )
    .await
    .unwrap();
    let pty = myxterm_ssh::Pty::new("xterm-256color", 80, 24).recorded(&rec);
    let _shell = conn.open_shell(pty).await.unwrap();
    // The fixture has no SFTP, like a switch.
    assert!(conn.open_sftp_stream_recorded(&rec).await.is_err());
    let a = rec.snapshot().unwrap();
    let kinds = |i: usize| a.hops[i].steps.iter().map(|s| s.kind).collect::<Vec<_>>();
    use StepKind::*;
    assert_eq!(kinds(0), [Tcp, KeyExchange, HostKey, SignIn]);
    assert_eq!(
        kinds(1),
        [
            JumpChannel,
            KeyExchange,
            HostKey,
            SignIn,
            Channel,
            Pty,
            Shell,
            Sftp
        ]
    );
    assert!(a.failure().is_none() && !a.is_running());
    let sftp = a.hops[1].steps.last().unwrap();
    assert_eq!(sftp.outcome, Outcome::Failed(Reason::RequestRefused));
    // In time's order: every step starts when or after the one before it did.
    let starts: Vec<Duration> = a
        .hops
        .iter()
        .flat_map(|h| &h.steps)
        .map(|s| s.start)
        .collect();
    assert!(starts.is_sorted(), "{starts:?}");
    assert_eq!(conn.timeline(), &rec);
    conn.disconnect().await;
}

/// A question nobody answers yet is a person's time; a tab closed meanwhile is a cancel, at the step it was in.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_question_is_waiting_and_a_closed_tab_a_cancel() {
    let server = pw_server(5, ServerOpts::default());
    let dir = tempfile::tempdir().unwrap();
    let c = cfg(
        hop(HOST, server.port()),
        None,
        &dir.path().join("known_hosts"),
    );
    let rec = Recorder::new();
    let broker = ScriptBroker::hanging();
    let task = tokio::spawn(connect_recorded(c, broker.clone(), rec.clone()));
    while broker.seen().is_empty() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let running = rec.snapshot().unwrap();
    assert!(running.is_running() && running.failure().is_none());
    task.abort();
    let _ = task.await;
    let a = rec.snapshot().unwrap();
    let f = a.failure().unwrap();
    assert_eq!((f.step, f.reason), (StepKind::HostKey, &Reason::Cancelled));
    let s = f.hop.steps.last().unwrap();
    assert!(s.waited >= Duration::from_millis(350), "{s:?}");
    assert!(s.duration < Duration::from_millis(300), "{s:?}");
}

/// A SOCKS5 proxy that wants a password and refuses the one it gets.
async fn strict_proxy() -> u16 {
    let l = TcpListener::bind((HOST, 0)).await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf).await;
            let _ = s.write_all(&[5, 2]).await;
            let _ = s.read(&mut buf).await;
            let _ = s.write_all(&[1, 1]).await;
        }
    });
    port
}

/// REG-029: no password, passphrase, code, answer, question or key file is in what is kept or copied, whatever failed.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_secret_is_in_the_text() {
    const SECRETS: [&str; 7] = [
        "hunter2-password",
        "314159",
        "Token code for tester",
        "proxy-secret-9",
        "wrong-passphrase-8",
        "id_very_private",
        "OPENSSH PRIVATE KEY",
    ];
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    let mut texts = Vec::new();
    let mut keep = |rec: &Recorder, step: StepKind| {
        let a = rec.snapshot().unwrap();
        assert_eq!(a.failure().map(|f| f.step), Some(step), "{a:#?}");
        let hidden = a.report(false);
        assert!(
            !hidden.contains(HOST) && !hidden.contains("tester"),
            "{hidden}"
        );
        texts.extend([hidden, a.report(true), format!("{a:?}"), format!("{rec:?}")]);
    };

    // A password and a code, both refused, and a banner.
    let server = TestServer::start(
        6,
        ServerOpts {
            methods: vec![MethodKind::KeyboardInteractive, MethodKind::Password],
            password: Some("another".into()),
            kbd_rounds: vec![(SECRETS[2].into(), "not-the-code".into())],
            banner: Some(format!("welcome {}", SECRETS[0])),
            ..Default::default()
        },
    );
    KnownHosts::add(&kh, HOST, server.port(), &server.host_key, false).unwrap();
    let rec = Recorder::new();
    let broker = ScriptBroker::new(vec![
        password(SECRETS[0]),
        (
            PromptKindTag::KeyboardInteractive,
            Answer::Responses(vec![Secret::new(SECRETS[1])]),
        ),
    ]);
    let c = cfg(hop(HOST, server.port()), None, &kh);
    assert!(
        connect_recorded(c, broker.clone(), rec.clone())
            .await
            .is_err()
    );
    assert_eq!(broker.seen().len(), 2, "both were asked");
    keep(&rec, StepKind::SignIn);

    // The proxy's password.
    let mut c = cfg(hop(HOST, server.port()), None, &kh);
    c.proxy = Some(Proxy::Server(ProxyServer {
        kind: ProxyKind::Socks5,
        host: HOST.into(),
        port: strict_proxy().await,
        auth: Some(ProxyAuth::fixed(
            "tester",
            Zeroizing::new(SECRETS[3].into()),
        )),
    }));
    let rec = Recorder::new();
    assert!(
        connect_recorded(c, ScriptBroker::new(vec![]), rec.clone())
            .await
            .is_err()
    );
    let a = rec.snapshot().unwrap();
    let f = a.failure().unwrap();
    assert_eq!(f.reason, &Reason::ProxySignIn);
    assert_eq!(f.hop.role, Role::Proxy("socks5"));
    keep(&rec, StepKind::Proxy);

    // A wrong passphrase for a key file (where ssh-keygen is there to make one).
    let key = dir.path().join(SECRETS[5]);
    let made = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "the-right-one", "-f"])
        .arg(&key)
        .status();
    if made.is_ok_and(|s| s.success()) {
        let server = TestServer::start(
            7,
            ServerOpts {
                methods: vec![MethodKind::PublicKey],
                ..Default::default()
            },
        );
        KnownHosts::add(&kh, HOST, server.port(), &server.host_key, false).unwrap();
        let mut target = hop(HOST, server.port());
        target.identity_files = vec![key];
        let broker: Arc<ScriptBroker> = ScriptBroker::new(vec![(
            PromptKindTag::KeyPassphrase,
            Answer::Secret(Secret::new(SECRETS[4])),
        )]);
        let rec = Recorder::new();
        assert!(
            connect_recorded(cfg(target, None, &kh), broker, rec.clone())
                .await
                .is_err()
        );
        let a = rec.snapshot().unwrap();
        assert_eq!(a.failure().unwrap().reason, &Reason::WrongPassphrase);
        keep(&rec, StepKind::SignIn);
    }

    for t in &texts {
        for s in SECRETS
            .iter()
            .chain(&["another", "not-the-code", "the-right-one", "welcome"])
        {
            assert!(!t.contains(s), "{s} is in: {t}");
        }
    }
}

/// Port knocking (SSH-114, review K2, K14): only the way straight from here is knocked on. Behind another host or a proxy no
/// packet leaves this computer for the row, and the record says why; how many ports there are and which is in no text.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_direct_way_is_knocked_on() {
    use myxterm_ssh::knock::{Family, Knock, Knocks, NotKnocked};
    let (jump, target) = (
        pw_server(1, ServerOpts::default()),
        pw_server(2, ServerOpts::default()),
    );
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    for s in [&jump, &target] {
        KnownHosts::add(&kh, HOST, s.port(), &s.host_key, false).unwrap();
    }
    let ear = TcpListener::bind((HOST, 0)).await.unwrap();
    let port = ear.local_addr().unwrap().port();
    let ms = Duration::from_millis;
    let row = Knocks::new(vec![Knock::Tcp(port)], ms(50), ms(50), Family::Any);
    let knocked = async || tokio::time::timeout(ms(300), ear.accept()).await.is_ok();

    // Straight to it.
    let mut c = cfg(hop(HOST, target.port()), None, &kh);
    c.target.knocks = row.clone();
    let rec = Recorder::new();
    let conn = connect_recorded(c, ScriptBroker::new(vec![password("pw")]), rec.clone());
    let conn = conn.await.unwrap();
    assert!(knocked().await);
    let a = rec.snapshot().unwrap();
    assert_eq!(a.hops[0].steps[0].kind, StepKind::Knock);
    assert!(a.hops[0].not_knocked.is_none());
    let text = a.report(true);
    assert!(
        text.contains("port knocking") && !text.contains(&port.to_string()),
        "{text}"
    );
    conn.disconnect().await;

    // Behind a jump host: the target's row isn't sent.
    let mut c = cfg(hop(HOST, target.port()), Some(&jump), &kh);
    c.target.knocks = row.clone();
    let rec = Recorder::new();
    let broker = ScriptBroker::new(vec![password("pw"), password("pw")]);
    let conn = connect_recorded(c, broker, rec.clone()).await.unwrap();
    assert!(!knocked().await);
    let a = rec.snapshot().unwrap();
    assert_eq!(a.hops[1].not_knocked, Some(NotKnocked::Jump));
    assert!(a.report(true).contains("not knocked"));
    conn.disconnect().await;

    // The jump host's own row is: that way is direct.
    let mut c = cfg(hop(HOST, target.port()), Some(&jump), &kh);
    c.jumps[0].knocks = row.clone();
    let broker = ScriptBroker::new(vec![password("pw"), password("pw")]);
    let conn = connect_recorded(c, broker, Recorder::new()).await.unwrap();
    assert!(knocked().await);
    conn.disconnect().await;

    // Behind a proxy, also one that doesn't answer.
    let mut c = cfg(hop(HOST, target.port()), None, &kh);
    c.target.knocks = row;
    c.proxy = Some(Proxy::Server(ProxyServer {
        kind: ProxyKind::Socks5,
        host: HOST.into(),
        port: 1,
        auth: None,
    }));
    let rec = Recorder::new();
    let broker = ScriptBroker::new(vec![]);
    assert!(connect_recorded(c, broker, rec.clone()).await.is_err());
    assert!(!knocked().await);
    let hops = rec.snapshot().unwrap().hops;
    assert!(
        hops.iter()
            .any(|h| h.not_knocked == Some(NotKnocked::Proxy))
    );
}
