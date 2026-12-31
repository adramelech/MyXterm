//! An FTP/FTPS connection as the app opens it ([`Files::start_ftp_sign_in`]): what the UI is told, what is sent when,
//! and what happens after the connection broke. Loopback mocks only.

#[path = "../../ftp/tests/mock/mod.rs"]
mod tls_mock;

mod ftp_mock;

use myxterm_files::ftp_signin::{FtpPassword, FtpVault, Remember};
use myxterm_files::{Event, Files, FtpLogin, FtpStop, FtpWho};
use myxterm_ftp::{CertPin, Config, Security, sha256_fingerprint};
use myxterm_vault::{CredentialStore, MemoryStore, Secret};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

const PASS: &str = "pw-for-tests";

type Store = Mutex<CredentialStore<MemoryStore>>;

fn vault(tag: &str) -> Arc<Store> {
    let dir = std::env::temp_dir().join(format!("mx-ftp-session-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    Arc::new(Mutex::new(
        CredentialStore::load(dir.join("credentials.toml"), MemoryStore::new()).unwrap(),
    ))
}

fn config(host: &str, port: u16, security: Security) -> Config {
    let mut c = Config::new(host, security);
    c.port = port;
    c.connect_timeout = Duration::from_secs(5);
    c.reply_timeout = Duration::from_secs(5);
    c.data_timeout = Duration::from_secs(5);
    c
}

fn typed(pw: &str, remember: Option<Remember>) -> FtpWho {
    FtpWho::Password(FtpPassword::Typed {
        password: Secret::from_slice(pw.as_bytes()),
        remember,
    })
}

struct Open {
    files: Files,
    rx: mpsc::Receiver<Event>,
}

fn open(config: Config, who: FtpWho, prod: bool, vault: Arc<dyn FtpVault>) -> Open {
    let (tx, rx) = mpsc::channel();
    let files = Files::start_ftp_sign_in(
        FtpLogin {
            config,
            user: "tester".into(),
            who,
            prod,
            vault,
        },
        "tester@mock",
        move |e| {
            let _ = tx.send(e);
        },
    );
    Open { files, rx }
}

impl Open {
    fn next(&self) -> Event {
        loop {
            let e = self
                .rx
                .recv_timeout(Duration::from_secs(20))
                .expect("event in time");
            if !matches!(
                e,
                Event::TransferStarted { .. } | Event::TransferProgress { .. }
            ) {
                return e;
            }
        }
    }

    fn ready(&self) -> myxterm_files::FtpSignedIn {
        let Event::FtpSignedIn(s) = self.next() else {
            panic!("expected FtpSignedIn")
        };
        assert!(matches!(self.next(), Event::Ready { .. }));
        *s
    }

    fn list(&self, generation: u64) -> Event {
        self.files.list("/", generation);
        self.next()
    }
}

/// The TLS mock on a thread of its own: these tests are plain threads.
fn tls_server(opts: tls_mock::Opts) -> (tls_mock::Mock, tokio::sync::oneshot::Sender<()>) {
    let (tx, rx) = mpsc::channel();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            tx.send(tls_mock::Mock::start(opts).await).ok().unwrap();
            let _ = stopped.await;
        });
    });
    (rx.recv().unwrap(), stop)
}

fn tls_opts() -> (tls_mock::Opts, [u8; 32]) {
    let (cert, key) = tls_mock::self_signed(&["localhost"]);
    let fp = sha256_fingerprint(&cert);
    (
        tls_mock::Opts {
            tls: Some(tls_mock::server_config(cert, key)),
            ..Default::default()
        },
        fp,
    )
}

/// R1 Q2: an untrusted certificate stops before the user name and the password; with the pin the same sign-in works;
/// another certificate than the pinned one is a stop that names both.
#[test]
fn a_certificate_is_judged_before_anything_is_sent() {
    let (opts, fp) = tls_opts();
    let (mock, _stop) = tls_server(opts);
    let c = config("localhost", mock.addr.port(), Security::ExplicitTls);
    let o = open(c.clone(), typed(PASS, None), false, vault("cert"));
    let Event::FtpStopped(FtpStop::Untrusted(info)) = o.next() else {
        panic!("expected Untrusted")
    };
    assert_eq!(info.sha256, fp);
    assert_eq!(mock.log(), ["AUTH TLS"], "no name, no password");

    let mut wrong = c.clone();
    wrong.pinned_cert = Some(CertPin([7; 32]));
    let o = open(wrong, typed(PASS, None), false, vault("cert2"));
    match o.next() {
        Event::FtpStopped(FtpStop::CertificateChanged { pinned, presented }) => {
            assert_eq!((pinned, presented.sha256), ([7; 32], fp));
        }
        other => panic!("expected CertificateChanged, got {other:?}"),
    }
    assert!(!mock.log().iter().any(|l| l.starts_with("USER")));

    let mut pinned = c;
    pinned.pinned_cert = Some(CertPin(fp));
    let o = open(pinned, typed(PASS, None), false, vault("cert3"));
    assert!(!o.ready().unencrypted_credential);
    assert!(matches!(o.list(1), Event::Listing { .. }));
    let log = mock.log();
    let user = log.iter().position(|l| l == "USER tester").unwrap();
    assert!(log[..user].iter().any(|l| l == "PROT P"), "{log:?}");
}

#[test]
fn a_refused_login_says_so_and_anonymous_sends_nothing_of_the_users() {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts::default());
    let c = config("127.0.0.1", mock.addr.port(), Security::Unencrypted);
    let o = open(c, typed("nope-canary", None), false, vault("refused"));
    match o.next() {
        Event::FtpStopped(FtpStop::Refused { reason, stored }) => {
            assert!(!reason.contains("nope-canary"), "{reason}");
            assert_eq!(stored, None);
        }
        other => panic!("expected Refused, got {other:?}"),
    }

    let (mock, _stop) = tls_server(tls_mock::Opts::default());
    let c = config("127.0.0.1", mock.addr.port(), Security::Unencrypted);
    let o = open(c, FtpWho::Anonymous, false, vault("anon"));
    o.ready();
    let log = mock.log();
    assert_eq!(&log[..2], ["USER anonymous", "PASS anonymous@"]);
}

/// Drops every control connection the mock has, as a server that ends idle sessions does.
fn break_connections(relay: &Relay) {
    for s in relay.open.lock().unwrap().drain(..) {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
}

/// A byte relay in front of a mock's control port, so a test can cut the connection.
struct Relay {
    port: u16,
    open: Arc<Mutex<Vec<std::net::TcpStream>>>,
    /// Refuses new connections from now on.
    closed: Arc<std::sync::atomic::AtomicBool>,
}

fn relay(to: std::net::SocketAddr) -> Relay {
    use std::net::{TcpListener, TcpStream};
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let open: Arc<Mutex<Vec<TcpStream>>> = Arc::default();
    let closed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (o, stop) = (open.clone(), closed.clone());
    std::thread::spawn(move || {
        for a in l.incoming().flatten() {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                continue;
            }
            let b = TcpStream::connect(to).unwrap();
            for (mut from, mut to) in [
                (a.try_clone().unwrap(), b.try_clone().unwrap()),
                (b.try_clone().unwrap(), a.try_clone().unwrap()),
            ] {
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut from, &mut to);
                    let _ = to.shutdown(std::net::Shutdown::Both);
                });
            }
            o.lock().unwrap().push(a);
        }
    });
    Relay { port, open, closed }
}

fn logins(mock: &ftp_mock::Mock) -> usize {
    mock.log().iter().filter(|l| l.starts_with("PASS")).count()
}

/// R1 M12: off PROD the next operation signs in again; on PROD, and once a session became PROD, nothing does: the
/// connection is over and says so.
#[test]
fn a_broken_connection_signs_in_again_only_off_prod() {
    for (start_prod, becomes_prod) in [(false, false), (true, false), (false, true)] {
        let mock = ftp_mock::Mock::spawn(ftp_mock::Opts::default());
        let relay = relay(mock.addr);
        let c = config("127.0.0.1", relay.port, Security::Unencrypted);
        let o = open(c, typed(PASS, None), start_prod, vault("relogin"));
        o.ready();
        assert!(matches!(o.list(1), Event::Listing { .. }));
        if becomes_prod {
            o.files.set_ftp_prod(true);
        }
        break_connections(&relay);
        // The operation on the broken connection fails and is not repeated by itself.
        assert!(matches!(o.list(2), Event::Error { .. }));
        assert_eq!(logins(&mock), 1);
        if start_prod || becomes_prod {
            assert!(matches!(o.list(3), Event::Error { .. }));
            let Event::Unavailable { reason } = o.next() else {
                panic!("expected Unavailable")
            };
            assert!(reason.contains("lost"), "{reason}");
            assert!(matches!(
                o.next(),
                Event::FtpStopped(FtpStop::Failed { .. })
            ));
            assert_eq!(logins(&mock), 1, "PROD: no second login by itself");
        } else {
            assert!(matches!(o.list(3), Event::Listing { .. }));
            assert_eq!(logins(&mock), 2);
        }
    }
}

/// One failed login ends it: no password goes out again and again with every click.
#[test]
fn a_second_login_that_fails_is_the_last_one() {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts::default());
    let relay = relay(mock.addr);
    let c = config("127.0.0.1", relay.port, Security::Unencrypted);
    let o = open(c, typed(PASS, None), false, vault("last"));
    o.ready();
    relay
        .closed
        .store(true, std::sync::atomic::Ordering::Relaxed);
    break_connections(&relay);
    assert!(matches!(o.list(1), Event::Error { .. }));
    assert!(matches!(o.list(2), Event::Error { .. }));
    assert!(matches!(o.next(), Event::Unavailable { .. }));
    assert!(matches!(o.next(), Event::FtpStopped(_)));
}

/// A cancelled download gives the one login back: it isn't replaced (which PROD forbids), and browsing goes on.
#[test]
fn a_cancelled_download_keeps_the_login() {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts {
        slow_retr: Some(Duration::from_millis(5)),
        ..Default::default()
    });
    mock.add_file(b"/big.bin", &vec![5u8; 64 << 20]);
    let dir = std::env::temp_dir().join(format!("mx-ftp-cancel-dl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let c = config("127.0.0.1", mock.addr.port(), Security::Unencrypted);
    let o = open(c, typed(PASS, None), true, vault("canceldl"));
    o.ready();
    let id = o.files.download("/big.bin", dir.clone());
    while !matches!(o.rx.recv().unwrap(), Event::TransferProgress { .. }) {}
    o.files.cancel(id);
    assert!(matches!(o.next(), Event::TransferCancelled { .. }));
    assert!(matches!(o.list(1), Event::Listing { .. }));
    assert_eq!(logins(&mock), 1);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "nothing left");
    let _ = std::fs::remove_dir_all(&dir);
}

/// "Remember" comes back with the sign-in, for the app to assign to the session.
#[test]
fn a_remembered_password_is_reported_with_the_sign_in() {
    let (opts, fp) = tls_opts();
    let (mock, _stop) = tls_server(opts);
    let mut c = config("localhost", mock.addr.port(), Security::ExplicitTls);
    c.pinned_cert = Some(CertPin(fp));
    let v = vault("remember");
    let remember = Some(Remember {
        session: "s1".into(),
        allow_unencrypted: false,
    });
    let o = open(c.clone(), typed(PASS, remember), false, v.clone());
    let (id, _) = o.ready().remembered.expect("ticked").expect("stored");
    drop(o);
    let who = FtpWho::Password(FtpPassword::Stored {
        credential: id,
        confirmed: false,
    });
    let o = open(c, who, true, v);
    assert!(!o.ready().unencrypted_credential, "FTPS");
}

/// A credential of the store for the mock's login.
fn stored(v: &Store, confirm: bool, password: &str) -> String {
    let mut c = myxterm_vault::Credential::new("ops", myxterm_vault::Kind::Password);
    c.username = Some("tester".into());
    c.hosts = vec!["127.0.0.1".into()];
    c.allow_unencrypted = true;
    c.require_presence = confirm;
    let secret = Secret::from_slice(password.as_bytes());
    v.lock().unwrap().add(c, &secret).unwrap()
}

/// Security review FTP_APP_R1 MUST-1: "Confirm before use" is agreed to for one sign-in. Unasked nothing is sent, and
/// after the connection broke nothing signs in again by itself, off PROD too.
#[test]
fn a_credential_that_asks_first_is_never_sent_by_itself() {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts::default());
    let relay = relay(mock.addr);
    let c = config("127.0.0.1", relay.port, Security::Unencrypted);
    let v = vault("asks");
    let id = stored(&v, true, PASS);
    let who = |confirmed| {
        FtpWho::Password(FtpPassword::Stored {
            credential: id.clone(),
            confirmed,
        })
    };
    let o = open(c.clone(), who(false), false, v.clone());
    assert!(matches!(o.next(), Event::FtpStopped(FtpStop::Vault { .. })));
    assert!(mock.log().is_empty(), "{:?}", mock.log());

    let o = open(c, who(true), false, v);
    o.ready();
    assert!(matches!(o.list(1), Event::Listing { .. }));
    break_connections(&relay);
    assert!(matches!(o.list(2), Event::Error { .. }));
    assert!(matches!(o.list(3), Event::Error { .. }));
    assert!(matches!(o.next(), Event::Unavailable { .. }));
    assert_eq!(logins(&mock), 1);
}

/// The one login by itself, refused (the password was changed meanwhile): the credential is marked rejected for every
/// connection.
#[test]
fn a_saved_password_refused_at_the_second_login_is_marked_rejected() {
    let good = ftp_mock::Mock::spawn(ftp_mock::Opts::default());
    let relay = relay(good.addr);
    let c = config("127.0.0.1", relay.port, Security::Unencrypted);
    let v = vault("again");
    let id = stored(&v, false, PASS);
    let who = FtpWho::Password(FtpPassword::Stored {
        credential: id.clone(),
        confirmed: false,
    });
    let o = open(c, who, false, v.clone());
    o.ready();
    good.state.lock().unwrap().locked = true;
    break_connections(&relay);
    assert!(matches!(o.list(1), Event::Error { .. }));
    assert!(matches!(o.list(2), Event::Error { .. }));
    assert!(matches!(o.next(), Event::Unavailable { .. }));
    match o.next() {
        Event::FtpStopped(FtpStop::Refused { stored, .. }) => assert_eq!(stored, Some(id.clone())),
        other => panic!("expected Refused, got {other:?}"),
    }
    assert!(v.lock().unwrap().is_rejected(&id));
}

/// The login works, then the connection ends before the tab is ready: nothing was stored, so there is no credential
/// that belongs to no session.
#[test]
fn a_password_is_remembered_only_once_the_connection_is_there() {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts {
        hang_up_at: Some("RNFR"),
        ..Default::default()
    });
    let c = config("127.0.0.1", mock.addr.port(), Security::Unencrypted);
    let v = vault("half");
    let remember = Some(Remember {
        session: "s1".into(),
        allow_unencrypted: true,
    });
    let o = open(c, typed(PASS, remember), false, v.clone());
    assert!(matches!(o.next(), Event::Unavailable { .. }));
    assert_eq!(logins(&mock), 1, "it did sign in");
    assert!(v.lock().unwrap().list().is_empty());
    assert!(v.lock().unwrap().secrets().is_empty());
}

/// Dropping the handle (the tab was closed, or Cancel) while signing in ends it before the password goes out.
#[test]
fn dropping_the_handle_stops_a_sign_in() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let c = config("127.0.0.1", port, Security::Unencrypted);
    let o = open(c, typed(PASS, None), false, vault("drop"));
    // A server that never greets.
    let (mut s, _) = l.accept().unwrap();
    drop(o.files);
    use std::io::Read;
    s.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
    let mut got = Vec::new();
    let r = s.read_to_end(&mut got);
    assert!(r.is_ok() && got.is_empty(), "closed at once: {r:?} {got:?}");
    assert!(o.rx.recv_timeout(Duration::from_secs(2)).is_err());
}
