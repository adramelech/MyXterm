//! PROTO-006 and PROTO-007 in the real workspace: FTP, FTPS and S3 sessions against loopback mock servers, in a
//! throw-away profile. The engine is the real one on its own thread, the credential store an in-memory one (never the
//! system keychain). What both kinds of session share is one test, run for each ([`both!`]).

#[path = "../../../crates/files/tests/ftp_mock/mod.rs"]
mod ftp_mock;
#[path = "../../../crates/ftp/tests/mock/mod.rs"]
mod tls_mock;

use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use crate::file_conn::Conn;
use crate::file_conn::own::Ask;
use gpui::{Focusable, Modifiers, TestAppContext, VisualTestContext};
use myxterm_file_login::{SignIn, Why};
use myxterm_s3_mock as s3_mock;
use myxterm_sessions::ftp::{FtpMode, FtpOptions};
use myxterm_sessions::s3::{S3Options, S3Security, S3Service};
use myxterm_vault::{CredentialStore, MemoryStore};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PASS: &str = "pw-for-tests";
type Vault = Arc<Mutex<CredentialStore<MemoryStore>>>;

/// A saved FTP session in the profile's sessions file.
fn session(name: &str, port: u16, mode: FtpMode, env: Option<&str>) -> Entry {
    Entry {
        name: name.into(),
        kind: Kind::Ftp,
        host: if mode == FtpMode::Plain {
            "127.0.0.1"
        } else {
            "localhost"
        }
        .into(),
        port: Some(port),
        user: Some("tester".into()),
        environment: env.map(str::to_string),
        ftp: FtpOptions {
            mode,
            ..FtpOptions::default()
        },
        ..Entry::default()
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Proto {
    Ftp,
    S3,
}
use Proto::{Ftp, S3};

impl Proto {
    fn user(self) -> &'static str {
        match self {
            Ftp => "tester",
            S3 => s3_mock::ID,
        }
    }

    fn secret(self) -> &'static str {
        match self {
            Ftp => PASS,
            S3 => s3_mock::SECRET,
        }
    }

    /// From the secret to "Remember": S3 has the session token in between.
    fn to_remember(self) -> &'static str {
        match self {
            Ftp => "tab",
            S3 => "tab tab",
        }
    }

    fn back_to_secret(self) -> &'static str {
        match self {
            Ftp => "shift-tab",
            S3 => "shift-tab shift-tab",
        }
    }
}

/// A mock of either protocol. Its files are in the folder a session of [`Server::session`] opens.
enum Server {
    Ftp(ftp_mock::Mock),
    Ftps(tls_mock::Mock, [u8; 32]),
    S3(s3_mock::Mock, [u8; 32]),
}

impl Server {
    /// Without encryption.
    fn plain(p: Proto) -> Server {
        match p {
            Ftp => Server::Ftp(ftp_mock::Mock::spawn(ftp_mock::Opts::default())),
            S3 => Server::S3(s3_mock::spawn(s3_mock::Opts::default()), [0; 32]),
        }
    }

    /// With a certificate nobody knows.
    fn tls(p: Proto) -> Server {
        match p {
            Ftp => {
                let (mock, fp) = tls_server();
                Server::Ftps(mock, fp)
            }
            S3 => {
                let (cert, key) = s3_mock::self_signed(&["localhost"]);
                let fp = myxterm_tlstrust::sha256_fingerprint(&cert);
                let opts = s3_mock::Opts {
                    tls: Some(s3_mock::server_config(cert, key)),
                    ..Default::default()
                };
                Server::S3(s3_mock::spawn(opts), fp)
            }
        }
    }

    fn s3(&self) -> &s3_mock::Mock {
        match self {
            Server::S3(m, _) => m,
            _ => panic!("not S3"),
        }
    }

    fn proto(&self) -> Proto {
        match self {
            Server::Ftp(_) | Server::Ftps(..) => Ftp,
            Server::S3(..) => S3,
        }
    }

    fn port(&self) -> u16 {
        match self {
            Server::Ftp(m) => m.addr.port(),
            Server::Ftps(m, _) => m.addr.port(),
            Server::S3(m, _) => m.addr.port(),
        }
    }

    fn fingerprint(&self) -> [u8; 32] {
        match self {
            Server::Ftp(_) => unreachable!(),
            Server::Ftps(_, fp) | Server::S3(_, fp) => *fp,
        }
    }

    fn session(&self, name: &str, env: Option<&str>) -> Entry {
        let plain = match self {
            Server::Ftp(_) => true,
            Server::Ftps(..) => false,
            Server::S3(m, _) => m.opts.tls.is_none(),
        };
        let mode = if plain {
            FtpMode::Plain
        } else {
            FtpMode::ExplicitTls
        };
        let e = session(name, self.port(), mode, env);
        match self.proto() {
            Ftp => e,
            S3 => Entry {
                kind: Kind::S3,
                user: Some(s3_mock::ID.into()),
                ftp: FtpOptions::default(),
                s3: S3Options {
                    service: S3Service::Custom,
                    region: "us-east-1".into(),
                    security: if plain {
                        S3Security::Plain
                    } else {
                        S3Security::Https
                    },
                    bucket: Some("bucket".into()),
                    ..S3Options::default()
                },
                ..e
            },
        }
    }

    /// What the server got so far.
    fn sent(&self) -> Vec<String> {
        match self {
            Server::Ftp(m) => m.log(),
            Server::Ftps(m, _) => m.log(),
            Server::S3(m, _) => m.ops().iter().map(|o| o.to_string()).collect(),
        }
    }

    /// How often a login or a signature reached it.
    fn logins(&self) -> usize {
        match self.proto() {
            Ftp => self.sent().iter().filter(|l| l.starts_with("PASS")).count(),
            S3 => self.sent().len(),
        }
    }

    /// The engine's path of `name` in the session's folder.
    fn path(&self, name: &str) -> String {
        match self.proto() {
            Ftp => format!("/{name}"),
            S3 => format!("/bucket/{name}"),
        }
    }

    fn put(&self, name: &str, data: &[u8]) {
        match self {
            Server::Ftp(m) => {
                if let Some((dir, _)) = name.split_once('/') {
                    m.add_dir(format!("/{dir}").as_bytes());
                }
                m.add_file(format!("/{name}").as_bytes(), data)
            }
            Server::Ftps(m, _) => m.add_file(format!("/{name}").as_bytes(), data),
            Server::S3(m, _) => {
                m.put(name, data);
            }
        }
    }

    fn get(&self, name: &str) -> Option<Vec<u8>> {
        match self {
            Server::Ftp(m) => m.file(format!("/{name}").as_bytes()),
            Server::Ftps(..) => unreachable!(),
            Server::S3(m, _) => m.get(name),
        }
    }

    fn label(&self) -> String {
        match self.proto() {
            Ftp => format!("tester@127.0.0.1:{}", self.port()),
            S3 => format!("{}@127.0.0.1:{}/bucket", s3_mock::ID, self.port()),
        }
    }
}

/// One test for both protocols, each in a profile of its own.
macro_rules! both {
    ($(#[$doc:meta])* $test:ident, $ftp:ident, $s3:ident, $body:ident) => {
        #[test]
        fn $test() {
            in_profile(&format!("{HERE}{}", stringify!($ftp)));
            in_profile(&format!("{HERE}{}", stringify!($s3)));
        }

        #[gpui::test]
        #[ignore = "runs in a throw-away profile"]
        fn $ftp(cx: &mut TestAppContext) {
            $body(cx, Ftp);
        }

        #[gpui::test]
        #[ignore = "runs in a throw-away profile"]
        fn $s3(cx: &mut TestAppContext) {
            $body(cx, S3);
        }
    };
}

struct Ui<'a> {
    ws: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
}

fn ui(cx: &mut TestAppContext) -> Ui<'_> {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    cx.update(|_, cx| crate::bindings(cx));
    cx.simulate_resize(gpui::size(px(1280.0), px(900.0)));
    Ui { ws, cx }
}

impl Ui<'_> {
    fn add(&mut self, e: Entry) -> Entry {
        self.ws.update(self.cx, |ws, _| {
            let id = ws.store.as_mut().expect("store").add(e).expect("add");
            ws.entry_by_id(&id).cloned().expect("entry")
        })
    }

    /// Opens the session as a double-click does.
    fn open(&mut self, e: &Entry) -> Entity<CommanderView> {
        let e = e.clone();
        let view = self.ws.update_in(self.cx, |ws, window, cx| {
            ws.open_entry(&e, false, window, cx);
            let i = ws.files_tab_of(&e, cx).expect("a files tab");
            match &ws.tabs[i] {
                Tab::Commander(v) => v.clone(),
                _ => unreachable!(),
            }
        });
        self.cx.run_until_parked();
        view
    }

    fn conn(&mut self, v: &Entity<CommanderView>) -> Conn {
        v.read_with(self.cx, |v, cx| v.connection().read(cx).conn.clone())
    }

    fn wait(&mut self, v: &Entity<CommanderView>, what: &str, done: impl Fn(&FileConn) -> bool) {
        let start = Instant::now();
        loop {
            self.cx.run_until_parked();
            if v.read_with(self.cx, |v, cx| done(v.connection().read(cx))) {
                self.cx.run_until_parked();
                return;
            }
            if start.elapsed() > Duration::from_secs(20) {
                panic!("{what}: {:?}", self.conn(v));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn ready(&mut self, v: &Entity<CommanderView>) {
        self.wait(v, "ready", |c| c.conn == Conn::Ready);
    }

    /// Until the remote list shows `name`.
    fn listed(&mut self, v: &Entity<CommanderView>, name: &str) {
        let start = Instant::now();
        loop {
            self.cx.run_until_parked();
            let names = v.read_with(self.cx, |v, _| v.remote_names());
            if names.iter().any(|n| n == name) {
                return;
            }
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{name}: {names:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn no_toasts(&mut self) {
        self.ws.update(self.cx, |ws, cx| {
            ws.toasts.clear();
            cx.notify();
        });
        self.cx.run_until_parked();
    }

    fn later(&mut self, ms: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(ms));
        self.cx.run_until_parked();
    }

    fn drawn(&mut self, id: &'static str) -> bool {
        self.cx.debug_bounds(id).is_some()
    }

    fn click(&mut self, id: &'static str) {
        let at = self
            .cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("{id} drawn"));
        self.cx.simulate_click(at.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    /// Each key down and up, as a keyboard sends them (a button is pressed by the pair).
    fn keys(&mut self, keys: &'static str) {
        for k in keys.split(' ') {
            self.cx.simulate_keystrokes(k);
            let keystroke = gpui::Keystroke::parse(k).expect("a key");
            self.cx.simulate_event(gpui::KeyUpEvent { keystroke });
            self.cx.run_until_parked();
        }
    }

    fn type_password(&mut self, pw: &str) {
        self.cx.simulate_input(pw);
        self.keys("enter");
    }

    /// The user pressed Connect again.
    fn connect(&mut self, v: &Entity<CommanderView>) {
        v.update(self.cx, |v, cx| {
            v.connection()
                .clone()
                .update(cx, |c, cx| c.login_connect(cx))
        });
    }

    fn login<R>(&mut self, v: &Entity<CommanderView>, f: impl FnOnce(&SignIn) -> R) -> R {
        v.read_with(self.cx, |v, cx| f(v.connection().read(cx).login().unwrap()))
    }

    fn with_vault(&mut self, v: &Entity<CommanderView>, vault: &Vault) {
        let vault = vault.clone();
        v.update(self.cx, |v, cx| {
            v.connection()
                .clone()
                .update(cx, |c, _| c.set_login_vault(vault))
        });
    }

    /// The keyboard is on the server's list.
    fn on_list(&mut self, v: &Entity<CommanderView>) {
        let first = |v: &CommanderView| v.remote_names().first().cloned();
        let name = v.read_with(self.cx, |v, _| first(v)).expect("a list");
        v.update(self.cx, |v, _| v.cursor_for_test(&name));
        let list = v.read_with(self.cx, |v, cx| v.focus_handle(cx));
        self.cx.update(|window, cx| window.focus(&list, cx));
        self.cx.run_until_parked();
    }

    /// What the engine would tell.
    fn told(&mut self, v: &Entity<CommanderView>, e: myxterm_files::Event) {
        v.update(self.cx, |v, cx| {
            v.connection()
                .clone()
                .update(cx, |c, cx| c.told_for_test(e, cx))
        });
        self.cx.run_until_parked();
    }

    /// `file`, `len` bytes long, on its way to the bucket.
    fn upload(&mut self, v: &Entity<CommanderView>, file: &str, len: usize) {
        let path = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(file);
        std::fs::write(&path, vec![7; len]).unwrap();
        v.update(self.cx, |v, cx| {
            v.connection().clone().update(cx, |c, cx| {
                let to = "/bucket".into();
                c.upload(vec![path], to, myxterm_files::Mode::Copy, cx)
            })
        });
    }

    fn until(&mut self, what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn sessions_file(&self) -> String {
        std::fs::read_to_string(myxterm_sessions::data_dir().unwrap().join("sessions.toml"))
            .unwrap()
    }
}

fn vault() -> Vault {
    let path = myxterm_sessions::data_dir()
        .unwrap()
        .join("test-credentials.toml");
    Arc::new(Mutex::new(
        CredentialStore::load(&path, MemoryStore::new()).unwrap(),
    ))
}

fn is_password(c: &FileConn) -> bool {
    matches!(c.login_ask(), Some(Ask::Secret { .. }))
}

/// Every file of the profile, for "the password is in no file".
fn assert_in_no_file(secret: &str) {
    fn walk(d: &std::path::Path, secret: &[u8], seen: &mut usize) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, secret, seen);
            } else if let Ok(b) = std::fs::read(&p) {
                *seen += 1;
                assert!(!b.windows(secret.len()).any(|w| w == secret), "{p:?}");
            }
        }
    }
    let mut seen = 0;
    let home = std::env::var_os("HOME").expect("the throw-away profile");
    walk(std::path::Path::new(&home), secret.as_bytes(), &mut seen);
    assert!(seen > 0);
}

/// The TLS mock on a thread of its own.
fn tls_server() -> (tls_mock::Mock, [u8; 32]) {
    let (cert, key) = tls_mock::self_signed(&["localhost"]);
    let fp = myxterm_tlstrust::sha256_fingerprint(&cert);
    let opts = tls_mock::Opts {
        tls: Some(tls_mock::server_config(cert, key)),
        ..Default::default()
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            tx.send(tls_mock::Mock::start(opts).await).ok().unwrap();
            std::future::pending::<()>().await;
        });
    });
    (rx.recv().unwrap(), fp)
}

/// The pins of the two protocols are apart.
fn pin_scope(p: Proto) -> &'static str {
    match p {
        Ftp => "ftps",
        S3 => "s3",
    }
}

/// What a server has got when its certificate is judged.
fn before_login(p: Proto) -> &'static [&'static str] {
    match p {
        Ftp => &["AUTH TLS"],
        S3 => &[],
    }
}

const HERE: &str = "workspace::ftp_open::ftp_ui_tests::";

both!(
    a_plain_ftp_session_asks_first_then_signs_in_and_lists,
    plain_child,
    s3_plain_child,
    plain
);

/// Nothing is sent before "Connect without encryption" (Enter alone doesn't press it); a refused password asks again;
/// the start folder is shown; opening the session again shows the same tab, and the question isn't asked twice on
/// this computer. The password is in no file.
fn plain(cx: &mut TestAppContext, p: Proto) {
    let mock = Server::plain(p);
    mock.put("pub/readme.txt", b"hello");
    let mut ui = ui(cx);
    let mut e = mock.session("files", None);
    match p {
        Ftp => e.ftp.folder = Some("/pub".into()),
        S3 => e.s3.folder = Some("pub".into()),
    }
    let e = ui.add(e);
    let v = ui.open(&e);
    assert!(ui.drawn("login-plain-yes"), "the card about no encryption");
    ui.keys("enter");
    assert_eq!(
        v.read_with(ui.cx, |v, cx| v.connection().read(cx).login_ask().cloned()),
        Some(Ask::Plain),
        "Enter presses nothing"
    );
    assert!(
        mock.sent().is_empty(),
        "nothing was sent: {:?}",
        mock.sent()
    );

    ui.click("login-plain-yes");
    ui.wait(&v, "the password card", is_password);
    assert!(mock.sent().is_empty(), "still nothing: {:?}", mock.sent());
    ui.type_password("nope-canary");
    ui.wait(&v, "refused", |c| {
        matches!(c.login_ask(), Some(Ask::Secret { why: Some(Why::Refused { reason, saved: false }) }) if !reason.contains("nope-canary"))
    });
    ui.type_password(p.secret());
    ui.ready(&v);
    ui.listed(&v, "readme.txt");
    v.read_with(ui.cx, |v, _| {
        assert_eq!(v.label(), mock.label());
        assert_eq!(v.title(), "files");
    });

    let again = ui.open(&e);
    assert_eq!(again, v, "one tab per session");
    ui.connect(&v);
    ui.wait(
        &v,
        "asked for the password, not for the consent",
        is_password,
    );
    let consent = myxterm_paths::config_dir()
        .unwrap()
        .join("ftp-plain-consent.toml");
    assert!(consent.exists());
    assert_in_no_file(p.secret());
    assert_in_no_file("nope-canary");
}

both!(
    a_plain_ftp_prod_session_asks_at_every_connect,
    plain_prod_child,
    s3_plain_prod_child,
    plain_prod
);

/// R1 Q3 on PROD: two presses, and again at the next connect; an answer is never kept.
fn plain_prod(cx: &mut TestAppContext, p: Proto) {
    let mock = Server::plain(p);
    let mut ui = ui(cx);
    let e = ui.add(mock.session("live", Some("prod")));
    let v = ui.open(&e);
    for _ in 0..2 {
        ui.click("login-plain-yes");
        assert!(ui.drawn("login-plain-yes"), "the first press only arms");
        ui.click("login-plain-yes");
        ui.wait(&v, "the password card", is_password);
        // Not connected: closes at once. Connected: names its host first (UI_SPEC §5), idle or not.
        let asks = |ui: &mut Ui| {
            ui.ws.read_with(ui.cx, |ws, cx| {
                let i = ws.files_tab_of(&e, cx).unwrap();
                (ws.close_asks(&[i], cx), ws.close_sheet_text(&[i], cx))
            })
        };
        assert!(!asks(&mut ui).0);
        ui.type_password(p.secret());
        ui.ready(&v);
        let (ask, sheet) = asks(&mut ui);
        assert!(ask && sheet.prod, "{sheet:?}");
        assert!(sheet.hosts[0].address.contains(&mock.label()));
        ui.connect(&v);
        ui.wait(&v, "asked again", |c| c.login_ask() == Some(&Ask::Plain));
    }
    // Opening the session again doesn't press anything for the user.
    ui.open(&e);
    assert!(ui.drawn("login-plain-yes"));
}

both!(
    an_untrusted_certificate_is_trusted_for_this_host_and_port_only,
    certificate_child,
    s3_certificate_child,
    certificate
);

/// R1 Q2: the certificate card before anything is sent (typed password included), the pin for exactly this address,
/// and the next connection asks nothing.
fn certificate(cx: &mut TestAppContext, p: Proto) {
    let mock = Server::tls(p);
    let fp = mock.fingerprint();
    mock.put("a.txt", b"a");
    let mut ui = ui(cx);
    let e = ui.add(mock.session("tls", None));
    let v = ui.open(&e);
    ui.type_password(p.secret());
    ui.wait(
        &v,
        "the certificate card",
        |c| matches!(c.login_ask(), Some(Ask::Certificate { info, .. }) if info.sha256 == fp),
    );
    assert_eq!(mock.sent(), before_login(p), "no name, no secret");
    ui.keys("enter");
    assert!(ui.drawn("login-cert-trust"), "no default button");
    // In a small window both answers are still there to press.
    ui.cx.simulate_resize(gpui::size(px(760.0), px(520.0)));
    ui.cx.run_until_parked();
    for id in ["login-cert-no", "login-cert-trust"] {
        let b = ui.cx.debug_bounds(id).expect("drawn");
        assert!(b.right() <= px(760.0), "{id}: {b:?}");
    }
    ui.cx.simulate_resize(gpui::size(px(1280.0), px(900.0)));
    ui.cx.run_until_parked();
    ui.click("login-cert-trust");
    ui.ready(&v);
    ui.listed(&v, "a.txt");
    let pins = std::fs::read_to_string(crate::rdp_view::pins_path().unwrap()).unwrap();
    assert!(
        pins.contains(&format!("{} localhost:{}", pin_scope(p), mock.port())),
        "{pins}"
    );
    // A new width is drawn at once, not at the next move of the mouse (a frame that finds it out can't ask for another).
    for (w, narrow) in [
        (Some(720.0), true),
        (None, false),
        (Some(720.0), true),
        (None, false),
    ] {
        ui.ws.update(ui.cx, |ws, cx| {
            ws.set_side_width(side_handle::Panel::Sessions, w, cx)
        });
        ui.cx.run_until_parked();
        let drawn = v.read_with(ui.cx, |v, _| v.drawn_narrow_for_test());
        assert_eq!(drawn, narrow, "{w:?}");
    }
    // Said in the strip for as long as it is so.
    let line = |ui: &mut Ui| v.read_with(ui.cx, |v, cx| v.own_line_for_test(cx));
    assert!(line(&mut ui).contains("certificate trusted by you"));
    ui.connect(&v);
    ui.wait(&v, "the password again", is_password);
    let focus = v.read_with(ui.cx, |v, cx| v.focus_handle(cx));
    ui.cx.update(|window, cx| window.focus(&focus, cx));
    ui.type_password(p.secret());
    ui.ready(&v);
    assert_in_no_file(p.secret());
}

both!(
    a_changed_certificate_is_a_stop_and_replaced_only_in_three_acts,
    changed_child,
    s3_changed_child,
    changed
);

fn changed(cx: &mut TestAppContext, p: Proto) {
    let mock = Server::tls(p);
    let port = mock.port();
    let mut ui = ui(cx);
    let pins = crate::rdp_view::pins_path().unwrap();
    std::fs::create_dir_all(pins.parent().unwrap()).unwrap();
    myxterm_tlstrust::pins::PinStore::open(&pins)
        .unwrap()
        .insert_new(
            pin_scope(p),
            "localhost",
            port,
            myxterm_tlstrust::CertPin([7; 32]),
        )
        .unwrap();
    let e = ui.add(mock.session("tls", None));
    let v = ui.open(&e);
    ui.type_password(p.secret());
    ui.wait(
        &v,
        "the changed card",
        |c| matches!(c.login_ask(), Some(Ask::Changed { pinned, .. }) if *pinned == [7; 32]),
    );
    assert_eq!(mock.sent(), before_login(p), "nothing of the login");
    assert!(ui.drawn("cert-back") && !ui.drawn("login-cert-trust"));
    // Nothing accepts it at once: not Enter, not the engine call behind the other card's button.
    ui.keys("enter");
    v.update(ui.cx, |v, cx| {
        v.connection()
            .clone()
            .update(cx, |c, cx| c.login_trust([7; 32], cx))
    });
    assert!(ui.drawn("cert-back"));
    let pinned = || std::fs::read_to_string(&pins).unwrap();
    // The whole pin: two bytes of it can be in the new certificate's fingerprint too, by chance.
    let old = ["07"; 32].join(":");
    assert!(pinned().contains(&old), "the old pin stays");
    ui.later(600);
    ui.click("cert-back");
    assert!(ui.drawn("login-connect") && pinned().contains(&old));

    // Replacing it (the warning must have been seen, in a window that is active): three acts, then the sign-in waits for Connect, which the same press can't also be.
    ui.connect(&v);
    ui.wait(&v, "the password again", is_password);
    let focus = v.read_with(ui.cx, |v, cx| v.focus_handle(cx));
    ui.cx.update(|window, cx| window.focus(&focus, cx));
    ui.type_password(p.secret());
    ui.wait(&v, "the changed card again", |c| {
        matches!(c.login_ask(), Some(Ask::Changed { .. }))
    });
    assert!(ui.drawn("cert-back"));
    ui.cx.update(|window, _| window.activate_window());
    ui.cx.run_until_parked();
    ui.later(5000);
    ui.click("cert-replace");
    ui.later(5000);
    ui.click("cert-confirm");
    assert!(pinned().contains(&old), "not without the tick");
    ui.click("cert-tick");
    ui.click("cert-confirm");
    ui.wait(&v, "back at Connect", |c| {
        let note = Some(myxterm_file_login::Note::PinReplaced);
        matches!(c.login_ask(), Some(Ask::Connect { note: n }) if *n == note)
    });
    assert!(!pinned().contains(&old), "{}", pinned());
    let sent = mock.sent();
    assert!(!format!("{sent:?}").contains(p.secret()), "{sent:?}");
    ui.click("login-connect");
    assert!(ui.drawn("login-connect"), "the same press");
    assert_eq!(mock.sent(), sent, "nothing more yet");
    ui.later(600);
    ui.click("login-connect");
    ui.wait(&v, "the password for the new one", is_password);
    let focus = v.read_with(ui.cx, |v, cx| v.focus_handle(cx));
    ui.cx.update(|window, cx| window.focus(&focus, cx));
    ui.type_password(p.secret());
    ui.ready(&v);
}

both!(
    remember_assigns_the_credential_and_writes_no_password,
    remember_child,
    s3_remember_child,
    remember
);

/// Plain FTP: "Remember" needs "may be sent unencrypted" too; then the session gets the credential's id, and the
/// next connection signs in with it, saying it went out unencrypted.
fn remember(cx: &mut TestAppContext, p: Proto) {
    let mock = Server::plain(p);
    let mut ui = ui(cx);
    let vault = vault();
    let e = ui.add(mock.session("files", None));
    let v = ui.open(&e);
    ui.with_vault(&v, &vault);
    ui.click("login-plain-yes");
    ui.cx.simulate_input(p.secret());
    // Password -> Remember, Space ticks it; Sign in without the second box is refused on the card.
    ui.keys(p.to_remember());
    ui.keys("space");
    ui.keys(p.back_to_secret());
    ui.keys("enter");
    assert!(
        ui.drawn("cmd-login-card") && mock.sent().is_empty(),
        "{:?}",
        mock.sent()
    );
    ui.keys(p.to_remember());
    ui.keys("tab space shift-tab");
    ui.keys(p.back_to_secret());
    ui.keys("enter");
    ui.ready(&v);
    let saved = ui
        .ws
        .read_with(ui.cx, |ws, _| ws.entry_by_id(&e.id).cloned().unwrap());
    let id = saved.credential.expect("assigned");
    assert!(ui.sessions_file().contains(&id));
    assert_in_no_file(p.secret());

    ui.connect(&v);
    ui.ready(&v);
    v.read_with(ui.cx, |v, cx| {
        let c = v.connection().read(cx);
        assert!(c.login().unwrap().signed().unwrap().unencrypted_credential);
        assert!(
            v.notice_text().is_some_and(|n| n.contains(match p {
                Ftp => "unencrypted",
                S3 => "over http",
            })),
            "{:?}",
            v.notice_text()
        );
    });
}

#[test]
fn an_upload_in_place_asks_and_is_never_called_ordinary() {
    in_profile(&format!("{HERE}in_place_child"));
}

/// R1 B6: a server without rename. The card has no default, PROD takes two presses, the history says so.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_upload_in_place_asks_and_is_never_called_ordinary"]
fn in_place_child(cx: &mut TestAppContext) {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts {
        rename: false,
        ..Default::default()
    });
    let mut ui = ui(cx);
    let e = ui.add(session(
        "switch",
        mock.addr.port(),
        FtpMode::Plain,
        Some("prod"),
    ));
    let v = ui.open(&e);
    ui.click("login-plain-yes");
    ui.click("login-plain-yes");
    ui.type_password(PASS);
    ui.ready(&v);
    let dir = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let file = dir.join("startup.cfg");
    std::fs::write(&file, b"hostname sw1").unwrap();
    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, cx| {
            c.upload(
                vec![file.clone()],
                "/".into(),
                myxterm_files::Mode::Copy,
                cx,
            )
        })
    });
    ui.wait(&v, "the in-place question", |c| {
        c.in_place.shown().is_some()
    });
    assert!(ui.drawn("cmd-place-card"));
    assert!(
        mock.file(b"/startup.cfg").is_none(),
        "nothing under the real name"
    );
    // The upload that waits for the answer is work that a close would end.
    ui.ws.read_with(ui.cx, |ws, cx| {
        let i = ws.files_tab_of(&e, cx).unwrap();
        assert_eq!(ws.files_work_of(&[i], cx), 1);
        assert!(ws.close_asks(&[i], cx));
    });
    // The keyboard: nothing is selected, so Enter answers nothing.
    let focus = v.read_with(ui.cx, |v, _| v.card_focus_for_test());
    ui.cx.update(|window, cx| window.focus(&focus, cx));
    // BUG-234: typed for the list when the question came up.
    ui.keys("tab tab enter enter");
    ui.cx
        .executor()
        .advance_clock(crate::auth_card::TYPE_AHEAD_GRACE);
    ui.keys("enter");
    assert!(ui.drawn("cmd-place-card"));
    ui.keys("tab tab enter");
    assert!(
        ui.drawn("cmd-place-card"),
        "PROD: the first press only arms"
    );
    ui.keys("enter");
    ui.wait(&v, "written", |c| {
        c.transfers
            .history
            .iter()
            .any(|f| format!("{:?}", f).contains("not atomic"))
    });
    assert_eq!(
        mock.file(b"/startup.cfg").as_deref(),
        Some(&b"hostname sw1"[..])
    );
}

both!(
    closing_an_ftp_tab_asks_only_while_work_runs,
    close_child,
    s3_close_child,
    close
);

/// Its connection ends with the tab, so a running transfer asks, with "confirm closing" off too; an idle one closes.
fn close(cx: &mut TestAppContext, p: Proto) {
    let mock = match p {
        Ftp => Server::Ftp(ftp_mock::Mock::spawn(ftp_mock::Opts {
            slow_retr: Some(Duration::from_millis(400)),
            ..Default::default()
        })),
        S3 => {
            let m = Server::plain(p);
            m.s3().fail("GetObject", s3_mock::What::StallAfter(1000));
            m
        }
    };
    mock.put("big.bin", &vec![7u8; 64 * 1024 * 40]);
    let mut ui = ui(cx);
    let e = ui.add(mock.session("files", None));
    let v = ui.open(&e);
    ui.click("login-plain-yes");
    ui.type_password(p.secret());
    ui.ready(&v);
    ui.ws.update(ui.cx, |ws, cx| {
        ws.confirm_close = false;
        let i = ws.files_tab_of(&e, cx).unwrap();
        assert!(!ws.close_asks(&[i], cx), "idle: closes at once");
    });
    let big = mock.path("big.bin");
    let to = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, cx| {
            c.download(
                vec![(big, "big.bin".into(), 0)],
                to,
                myxterm_files::Mode::Copy,
                myxterm_files::ExistingFolder::KeepBoth,
                cx,
            )
        })
    });
    ui.wait(&v, "running", |c| !c.transfers.active.is_empty());
    ui.ws.update_in(ui.cx, |ws, window, cx| {
        let i = ws.files_tab_of(&e, cx).unwrap();
        assert!(ws.close_asks(&[i], cx));
        ws.request_close(vec![i], window, cx);
        assert!(ws.pending_close.is_some() && ws.files_tab_of(&e, cx).is_some());
        let s = ws.close_sheet_text(&[i], cx);
        assert!(s.tail.contains("stops part-way"), "{s:?}");
        assert_eq!(s.tail.matches("transfer").count(), 1, "named once: {s:?}");
        assert!(
            ws.closing_work(&[i], None, cx).is_empty(),
            "it is not work of a terminal tab's Files"
        );
        assert!(s.hosts[0].address.contains(&mock.label()), "{s:?}");
    });
}

both!(
    background_ftp_events_leave_the_keyboard_where_it_is,
    focus_child,
    s3_focus_child,
    focus
);

/// The certificate question and a lost connection come from the network: the local panel keeps the keyboard, and so
/// does another tab. Opening many sessions connects none of them, and a saved workspace brings the tab back idle.
fn focus(cx: &mut TestAppContext, p: Proto) {
    let mock = Server::tls(p);
    let mut ui = ui(cx);
    let e = ui.add(mock.session("tls", None));
    let mut other = mock.session("other", None);
    other.port = Some(1);
    let other = ui.add(other);
    let v = ui.open(&e);
    ui.cx.simulate_input(p.secret());
    ui.keys("enter");
    // At once, before the answer: to the local panel.
    let local = v.read_with(ui.cx, |v, _| v.local_focus_for_test());
    ui.cx.update(|window, cx| window.focus(&local, cx));
    ui.wait(&v, "the certificate card", |c| {
        matches!(c.login_ask(), Some(Ask::Certificate { .. }))
    });
    assert!(ui.cx.update(|window, _| local.is_focused(window)));

    let ids = vec![e.id.clone(), other.id.clone()];
    ui.ws
        .update_in(ui.cx, |ws, window, cx| ws.open_many(&ids, window, cx));
    ui.cx.run_until_parked();
    let (o, saved) = ui.ws.read_with(ui.cx, |ws, cx| {
        let i = ws.files_tab_of(&other, cx).expect("a tab");
        let Tab::Commander(o) = &ws.tabs[i] else {
            unreachable!()
        };
        (
            o.clone(),
            ws.saved_tab_of(&ws.tabs[i], true, cx).expect("saved"),
        )
    });
    assert_eq!(saved.panes[0].session.as_deref(), Some(other.id.as_str()));
    assert!(matches!(ui.conn(&o), Conn::Asking(a) if matches!(*a, Ask::Connect { .. })));
    let w = myxterm_sessions::workspaces::SavedWorkspace {
        tabs: vec![saved],
        ..Default::default()
    };
    ui.ws.update_in(ui.cx, |ws, window, cx| {
        let before = ws.tabs.len();
        ws.add_cold_tabs(&w, false, true, window, cx);
        assert_eq!(ws.tabs.len(), before + 1);
        let Some(Tab::Commander(v)) = ws.tabs.last() else {
            panic!("a files tab")
        };
        assert!(v.read(cx).login_idle(cx));
    });
}

both!(
    a_session_that_becomes_prod_stops_its_sign_in,
    becomes_prod_child,
    s3_becomes_prod_child,
    becomes_prod
);

/// The environment follows an edit at once; the target only from the next connection on.
fn becomes_prod(cx: &mut TestAppContext, p: Proto) {
    let mock = Server::plain(p);
    let mut ui = ui(cx);
    let e = ui.add(mock.session("files", None));
    let v = ui.open(&e);
    ui.click("login-plain-yes");
    ui.type_password(p.secret());
    ui.ready(&v);
    ui.ws.update(ui.cx, |ws, cx| {
        let mut n = ws.entry_by_id(&e.id).cloned().unwrap();
        n.name = "renamed".into();
        n.environment = Some("prod".into());
        n.port = Some(1);
        ws.store.as_mut().unwrap().update(n).expect("update");
        ws.rebind_open(cx);
    });
    ui.cx.run_until_parked();
    v.read_with(ui.cx, |v, cx| {
        assert!(v.is_prod());
        assert_eq!(v.title(), "files", "the new name is the new place's");
        assert_eq!(v.connection().read(cx).conn, Conn::Ready, "still connected");
        assert_eq!(v.label(), mock.label());
    });
    ui.connect(&v);
    ui.cx.run_until_parked();
    v.read_with(ui.cx, |v, cx| {
        let c = v.connection().read(cx);
        assert_eq!(c.login_ask(), Some(&Ask::Plain), "PROD: asked again");
        assert_eq!(c.login().unwrap().target().host_port().1, 1);
        assert_eq!(v.title(), "renamed");
    });
}

both!(
    a_prod_delete_over_ftp_is_one_folder_and_two_presses,
    prod_delete_child,
    s3_prod_delete_child,
    prod_delete
);

/// The Commander's own card and PROD rule, and R1 Q6: never a folder together with other items.
fn prod_delete(cx: &mut TestAppContext, p: Proto) {
    let mock = Server::plain(p);
    mock.put("old/a.txt", b"a");
    mock.put("keep.txt", b"k");
    let mut ui = ui(cx);
    let e = ui.add(mock.session("live", Some("prod")));
    let v = ui.open(&e);
    ui.click("login-plain-yes");
    ui.click("login-plain-yes");
    ui.type_password(p.secret());
    ui.ready(&v);
    ui.listed(&v, "keep.txt");
    let list = v.read_with(ui.cx, |v, cx| v.focus_handle(cx));
    ui.cx.update(|window, cx| window.focus(&list, cx));
    v.update(ui.cx, |v, _| v.mark_for_test(&["old", "keep.txt"]));
    v.update_in(ui.cx, |v, window, cx| v.delete_for_test(window, cx));
    assert!(v.read_with(ui.cx, |v, _| {
        v.card_actions_for_test().is_none()
            && v.notice_text()
                .is_some_and(|n| n.contains("one folder at a time"))
    }));

    v.update(ui.cx, |v, _| v.mark_for_test(&["old"]));
    v.update_in(ui.cx, |v, window, cx| v.delete_for_test(window, cx));
    ui.cx.run_until_parked();
    let actions = v
        .read_with(ui.cx, |v, _| v.card_actions_for_test())
        .expect("the card");
    let focus = v.read_with(ui.cx, |v, _| v.card_focus_for_test());
    ui.cx.update(|window, cx| window.focus(&focus, cx));
    ui.keys("enter");
    assert!(mock.get("old/a.txt").is_some(), "no default on PROD");
    // The card counts what is in the folder first; until then Delete does nothing.
    let start = Instant::now();
    while !v.read_with(ui.cx, |v, _| v.card_ready_for_test()) {
        assert!(start.elapsed() < Duration::from_secs(20), "counted");
        std::thread::sleep(Duration::from_millis(10));
        ui.cx.run_until_parked();
    }
    // To the last button (Delete): the first Enter arms, however long it is held (BUG-241); the second deletes.
    for _ in 0..actions {
        ui.keys("tab");
    }
    crate::held_key::hold("enter", p == Ftp, ui.cx);
    ui.cx.run_until_parked();
    assert!(
        v.read_with(ui.cx, |v, _| v.card_ready_for_test()),
        "armed only: the card is still there"
    );
    assert!(mock.get("old/a.txt").is_some(), "armed only");
    ui.keys("enter");
    let start = Instant::now();
    let there = |m: &Server| match m {
        Server::Ftp(m) => m.is_dir(b"/old"),
        _ => m.get("old/a.txt").is_some(),
    };
    while there(&mock) {
        assert!(start.elapsed() < Duration::from_secs(20), "deleted");
        ui.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(mock.get("keep.txt").is_some());
}

#[test]
fn newer_only_is_off_where_the_times_are_not_exact() {
    in_profile(&format!("{HERE}inexact_child"));
}

/// R1 M7: a server with nothing but LIST. "Newer only" is there, disabled for the mouse and the keyboard.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by newer_only_is_off_where_the_times_are_not_exact"]
fn inexact_child(cx: &mut TestAppContext) {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts {
        feat: vec![],
        ..Default::default()
    });
    mock.add_file(b"/a.txt", b"theirs");
    let mut ui = ui(cx);
    let e = ui.add(session("gear", mock.addr.port(), FtpMode::Plain, None));
    let v = ui.open(&e);
    ui.click("login-plain-yes");
    ui.type_password(PASS);
    ui.ready(&v);
    ui.listed(&v, "a.txt");
    let file = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("a.txt");
    std::fs::write(&file, b"mine, longer").unwrap();
    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, cx| {
            assert!(c.login_caps().is_some_and(|c| !c.exact_mtime));
            c.upload(
                vec![file.clone()],
                "/".into(),
                myxterm_files::Mode::Copy,
                cx,
            )
        })
    });
    ui.wait(&v, "the question", |c| !c.transfers.conflicts.is_empty());
    // BUG-234: the question took the keyboard from the list by itself. What was typed for the list answers nothing.
    let focus = v.read_with(ui.cx, |v, _| v.card_focus_for_test());
    ui.cx.update(|window, cx| {
        assert!(focus.is_focused(window));
        assert!(v.focus_handle(cx) == focus, "also when its tab comes back");
    });
    let marked = v.read_with(ui.cx, |v, _| v.conflict_selected_for_test());
    ui.keys("shift-tab enter");
    let still = v.read_with(ui.cx, |v, _| v.conflict_selected_for_test());
    assert_eq!(still, marked);
    let grace = crate::auth_card::TYPE_AHEAD_GRACE;
    ui.cx.executor().advance_clock(grace);
    let at = v.read_with(ui.cx, |v, _| v.newer_only_for_test());
    for _ in 0..20 {
        if v.read_with(ui.cx, |v, _| v.conflict_selected_for_test()) == Some(at) {
            break;
        }
        ui.keys("tab");
    }
    assert_eq!(
        v.read_with(ui.cx, |v, _| v.conflict_selected_for_test()),
        Some(at)
    );
    ui.keys("enter");
    ui.wait(&v, "still asked", |c| !c.transfers.conflicts.is_empty());
    assert_eq!(mock.file(b"/a.txt").as_deref(), Some(&b"theirs"[..]));
}

#[test]
fn a_lost_connection_waits_for_the_user_and_takes_no_focus() {
    in_profile(&format!("{HERE}lost_child"));
}

/// A byte relay in front of the mock, so the test can cut the connection.
fn relay(to: std::net::SocketAddr) -> (u16, Arc<Mutex<Vec<std::net::TcpStream>>>) {
    use std::net::{Shutdown, TcpListener, TcpStream};
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let open: Arc<Mutex<Vec<TcpStream>>> = Arc::default();
    let kept = open.clone();
    std::thread::spawn(move || {
        for a in l.incoming().flatten() {
            let b = TcpStream::connect(to).unwrap();
            for (mut from, mut to) in [
                (a.try_clone().unwrap(), b.try_clone().unwrap()),
                (b.try_clone().unwrap(), a.try_clone().unwrap()),
            ] {
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut from, &mut to);
                    let _ = to.shutdown(Shutdown::Both);
                });
            }
            kept.lock().unwrap().push(a);
        }
    });
    (port, open)
}

/// PROD: a broken connection is noticed by the next operation, nothing signs in again by itself, the card offers
/// Reconnect, and that starts at the first question. The local panel keeps the keyboard throughout.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_lost_connection_waits_for_the_user_and_takes_no_focus"]
fn lost_child(cx: &mut TestAppContext) {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts::default());
    mock.add_file(b"/a.txt", b"a");
    let (port, open) = relay(mock.addr);
    let mut ui = ui(cx);
    let e = ui.add(session("live", port, FtpMode::Plain, Some("prod")));
    let v = ui.open(&e);
    ui.click("login-plain-yes");
    ui.click("login-plain-yes");
    ui.type_password(PASS);
    ui.ready(&v);
    ui.listed(&v, "a.txt");
    let logins = |m: &ftp_mock::Mock| m.log().iter().filter(|l| l.starts_with("PASS")).count();
    assert_eq!(logins(&mock), 1);
    let local = v.read_with(ui.cx, |v, _| v.local_focus_for_test());
    ui.cx.update(|window, cx| window.focus(&local, cx));
    for s in open.lock().unwrap().drain(..) {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, _| {
            // The first is told that the connection broke; the next one finds no way to a new one.
            for _ in 0..2 {
                let g = c.generation();
                c.list("/".into(), g);
            }
        })
    });
    ui.wait(&v, "lost", |c| matches!(c.conn, Conn::Unavailable(_)));
    std::thread::sleep(Duration::from_millis(200));
    ui.cx.run_until_parked();
    assert!(ui.drawn("cmd-reconnect"));
    assert_eq!(logins(&mock), 1, "nothing signed in again");
    assert!(ui.cx.update(|window, _| local.is_focused(window)));
    ui.click("cmd-reconnect");
    assert!(ui.drawn("login-plain-yes"), "from the first question");
}

both!(
    a_saved_login_stays_here_when_the_session_moved_meanwhile,
    moved_child,
    s3_moved_child,
    moved
);

/// A store that answers when the test says so, as the system's keychain does while it asks the user.
struct Waits {
    vault: Vault,
    asked: std::sync::mpsc::Sender<()>,
    answer: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl myxterm_files::ftp_signin::FtpVault for Waits {
    fn asks_first(
        &self,
        id: &str,
    ) -> Result<Option<myxterm_files::ftp_signin::AskFirst>, myxterm_vault::Error> {
        self.vault.asks_first(id)
    }
    fn login_name(&self, id: &str) -> myxterm_files::ftp_signin::LoginName {
        self.vault.login_name(id)
    }
    fn release_to(
        &self,
        id: &str,
        to: &myxterm_vault::Destination<'_>,
    ) -> Result<myxterm_vault::Release, myxterm_vault::Error> {
        self.asked.send(()).expect("the test");
        let _ = self.answer.lock().unwrap().recv();
        self.vault.release_to(id, to)
    }
    fn mark_rejected(&self, id: &str) {
        self.vault.mark_rejected(id)
    }
    fn accepted(&self, id: &str) {
        self.vault.accepted(id)
    }
    fn remember(
        &self,
        held: myxterm_vault::remember::Held,
    ) -> Result<(String, String), myxterm_vault::Error> {
        self.vault.remember(held)
    }
}

/// GHSA-46cm-f6wh-mw2h: the session is sent to another server while the store still answers for the old one. The login
/// it names is the new server's by now: the old one gets nothing.
fn moved(cx: &mut TestAppContext, p: Proto) {
    let mock = Server::plain(p);
    let mut ui = ui(cx);
    let vault = vault();
    let id = {
        let mut c = myxterm_vault::Credential::new("files", myxterm_vault::Kind::Password);
        c.username = Some(p.user().into());
        c.hosts = vec!["127.0.0.1".into(), "192.0.2.9".into()];
        c.allow_unencrypted = true;
        let secret = myxterm_vault::Secret::from_slice(p.secret().as_bytes());
        vault.lock().unwrap().add(c, &secret).unwrap()
    };
    let mut e = mock.session("files", None);
    e.credential = Some(id);
    let e = ui.add(e);
    let v = ui.open(&e);
    let (asked, was_asked) = std::sync::mpsc::channel();
    let (go, answer) = std::sync::mpsc::channel();
    let waits = Arc::new(Waits {
        vault,
        asked,
        answer: Mutex::new(answer),
    });
    v.update(ui.cx, |v, cx| {
        v.connection()
            .clone()
            .update(cx, |c, _| c.set_login_vault(waits))
    });
    ui.click("login-plain-yes");
    was_asked
        .recv_timeout(Duration::from_secs(20))
        .expect("the store is asked");
    ui.ws.update(ui.cx, |ws, _| {
        let mut now = e.clone();
        now.host = "192.0.2.9".into();
        ws.store
            .as_mut()
            .expect("store")
            .update(now)
            .expect("update");
    });
    go.send(()).expect("the store waits");
    ui.wait(&v, "not used, and said why", |c| {
        !matches!(c.conn, Conn::Starting)
    });
    assert_eq!(mock.logins(), 0, "{:?}", mock.sent());
    let ask = ui.login(&v, |l| l.asked().cloned());
    assert!(
        matches!(&ask, Some(Ask::Secret { why: Some(Why::Vault { reason }) }) if reason.contains("changed meanwhile"))
            || matches!(&ask, Some(Ask::Connect { .. })),
        "{ask:?}"
    );
}

both!(
    a_credential_that_asks_first_is_sent_only_after_the_card,
    confirm_child,
    s3_confirm_child,
    confirm
);

/// Security review FTP_APP_R1 MUST-1: "Confirm before use" at every connection, with no default button; nothing is
/// sent before, and nothing signs in again by itself when the connection broke. S4: then the keyboard is on the card,
/// not on Reconnect.
fn confirm(cx: &mut TestAppContext, p: Proto) {
    let mock = Server::plain(p);
    mock.put("a.txt", b"a");
    let (port, open) = relay(([127, 0, 0, 1], mock.port()).into());
    let mut ui = ui(cx);
    let vault = vault();
    let id = {
        let mut c = myxterm_vault::Credential::new("guarded", myxterm_vault::Kind::Password);
        c.username = Some(p.user().into());
        c.hosts = vec!["127.0.0.1".into()];
        c.allow_unencrypted = true;
        c.require_presence = true;
        let secret = myxterm_vault::Secret::from_slice(p.secret().as_bytes());
        vault.lock().unwrap().add(c, &secret).unwrap()
    };
    let mut e = mock.session("files", None);
    e.port = Some(port);
    e.credential = Some(id);
    // The credential signs in with its own name: that is who the question and the strip name.
    e.user = Some("the-sessions-user".into());
    let e = ui.add(e);
    let v = ui.open(&e);
    ui.with_vault(&v, &vault);
    ui.click("login-plain-yes");
    let label = |ui: &mut Ui| v.read_with(ui.cx, |v, _| v.label().to_string());
    assert!(label(&mut ui).starts_with(&format!("{}@", p.user())));
    let asks = |c: &FileConn| matches!(c.login_ask(), Some(Ask::Confirm { label, .. }) if label == "guarded");
    ui.wait(&v, "the saved password is asked about", asks);
    std::thread::sleep(Duration::from_millis(200));
    ui.keys("enter");
    ui.wait(&v, "Enter presses nothing", asks);
    assert!(
        mock.sent().is_empty(),
        "nothing was sent: {:?}",
        mock.sent()
    );
    ui.click("login-confirm-no");
    assert!(ui.drawn("login-connect") && mock.sent().is_empty());

    ui.click("login-connect");
    ui.wait(&v, "asked again", asks);
    ui.click("login-confirm-yes");
    ui.ready(&v);
    ui.listed(&v, "a.txt");
    assert!(!ui.login(&v, SignIn::holds_login));
    if p == S3 {
        // Each request opens a connection when it needs one: there is none to lose. Asked at every connect all the same.
        let sent = mock.logins();
        ui.connect(&v);
        ui.wait(&v, "asked at the next connect", asks);
        assert_eq!(mock.logins(), sent);
        return;
    }
    assert_eq!(mock.logins(), 1);

    let list = v.read_with(ui.cx, |v, cx| v.focus_handle(cx));
    ui.cx.update(|window, cx| window.focus(&list, cx));
    for s in open.lock().unwrap().drain(..) {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, _| {
            for _ in 0..2 {
                let g = c.generation();
                c.list("/".into(), g);
            }
        })
    });
    ui.wait(&v, "lost", |c| matches!(c.conn, Conn::Unavailable(_)));
    assert_eq!(mock.logins(), 1, "nothing signed in again");
    assert!(ui.drawn("cmd-reconnect"));
    // An Enter that was meant for the list.
    ui.keys("enter");
    assert!(matches!(ui.conn(&v), Conn::Unavailable(_)));
    ui.keys("tab enter");
    ui.wait(&v, "Reconnect asks like the first time", asks);
    assert_eq!(mock.logins(), 1);
}

both!(
    ticks_and_typed_passwords_end_with_their_question,
    ticks_child,
    s3_ticks_child,
    ticks
);

/// FTP_APP_R1 S5: a consent tick stays over a refused password, never over Cancel or another server. S6: a login that
/// works on a connection that then breaks leaves no typed password behind and no credential in the store.
fn ticks(cx: &mut TestAppContext, p: Proto) {
    let mock = match p {
        Ftp => Server::Ftp(ftp_mock::Mock::spawn(ftp_mock::Opts {
            hang_up_at: Some("RNFR"),
            ..Default::default()
        })),
        S3 => Server::plain(p),
    };
    let mut ui = ui(cx);
    let vault = vault();
    let e = ui.add(mock.session("files", None));
    let v = ui.open(&e);
    ui.with_vault(&v, &vault);
    ui.click("login-plain-yes");
    let ticks = |ui: &mut Ui| v.read_with(ui.cx, |v, _| v.login_ticks_for_test());
    ui.cx.simulate_input("wrong");
    ui.keys(p.to_remember());
    ui.keys("space tab space");
    assert_eq!(ticks(&mut ui), (true, true));
    ui.keys("shift-tab");
    ui.keys(p.back_to_secret());
    ui.keys("enter");
    ui.wait(&v, "refused", |c| {
        matches!(c.login_ask(), Some(Ask::Secret { why: Some(_) }))
    });
    assert_eq!(ticks(&mut ui), (true, true), "the same question");

    match p {
        Ftp => {
            ui.type_password(PASS);
            ui.wait(&v, "lost", |c| matches!(c.conn, Conn::Unavailable(_)));
        }
        S3 => ui.click("login-cancel"),
    }
    assert!(!ui.login(&v, SignIn::holds_login));
    assert!(vault.lock().unwrap().list().is_empty(), "nothing stored");
    let saved = ui
        .ws
        .read_with(ui.cx, |ws, _| ws.entry_by_id(&e.id).cloned().unwrap());
    assert_eq!(saved.credential, None);
    ui.click(match p {
        Ftp => "cmd-reconnect",
        S3 => "login-connect",
    });
    ui.wait(&v, "the password card", is_password);
    assert_eq!(ticks(&mut ui), (false, false));

    // Another host in the session while its card is ticked.
    ui.keys(p.to_remember());
    ui.keys("space tab space");
    assert_eq!(ticks(&mut ui), (true, true));
    ui.ws.update(ui.cx, |ws, cx| {
        let mut n = saved.clone();
        n.host = "localhost".into();
        ws.store.as_mut().unwrap().update(n).expect("update");
        ws.rebind_open(cx);
        // Without a draw in between.
        v.update(cx, |v, cx| {
            v.connection()
                .clone()
                .update(cx, |c, cx| c.login_connect(cx))
        });
    });
    ui.cx.run_until_parked();
    ui.click("login-plain-yes");
    ui.wait(&v, "the other server's card", is_password);
    assert_eq!(ticks(&mut ui), (false, false));
}

#[test]
fn an_anonymous_session_signs_in_without_a_password() {
    in_profile(&format!("{HERE}anonymous_child"));
}

/// No password card, nothing of the user's is sent; then the Commander's own keys and cards.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_anonymous_session_signs_in_without_a_password"]
fn anonymous_child(cx: &mut TestAppContext) {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts {
        user: "anonymous",
        pass: "anonymous@",
        ..Default::default()
    });
    mock.add_file(b"/a.txt", b"from the server");
    mock.add_file(b"/m.txt", b"moves here");
    let here = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("work");
    std::fs::create_dir_all(&here).unwrap();
    std::fs::write(here.join("up.txt"), b"moves there").unwrap();
    let mut ui = ui(cx);
    let mut e = session("public", mock.addr.port(), FtpMode::Plain, None);
    e.ftp.anonymous = true;
    e.user = None;
    let e = ui.add(e);
    let v = ui.open(&e);
    ui.click("login-plain-yes");
    ui.ready(&v);
    ui.listed(&v, "a.txt");
    assert_eq!(&mock.log()[..2], ["USER anonymous", "PASS anonymous@"]);
    assert_eq!(
        v.read_with(ui.cx, |v, _| v.label().to_string()),
        format!("anonymous@127.0.0.1:{}", mock.addr.port())
    );
    work(&mut ui, &v, &here, &Server::Ftp(mock));
}

/// The Commander's own keys and cards: a completed download, a rename, a move in both directions. On the server are
/// `a.txt` and `m.txt`, in `here` is `up.txt`.
fn work(ui: &mut Ui, v: &Entity<CommanderView>, here: &std::path::Path, mock: &Server) {
    v.update(ui.cx, |v, cx| v.go_local_for_test(here, cx));
    let until = |ui: &mut Ui, what: &str, done: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            ui.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
        ui.cx.run_until_parked();
    };
    let focus = |ui: &mut Ui, remote: bool| {
        let h = v.read_with(ui.cx, |v, cx| {
            if remote {
                v.focus_handle(cx)
            } else {
                v.local_focus_for_test()
            }
        });
        ui.cx.update(|window, cx| window.focus(&h, cx));
        ui.cx.run_until_parked();
    };
    let start = Instant::now();
    while !v
        .read_with(ui.cx, |v, _| v.local_names())
        .contains(&"up.txt".to_string())
    {
        assert!(start.elapsed() < Duration::from_secs(20), "the local list");
        ui.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }

    // F5, then Enter on the card (Copy is its default off PROD).
    focus(ui, true);
    v.update(ui.cx, |v, _| v.mark_for_test(&["a.txt"]));
    ui.keys("f5 enter");
    until(ui, "downloaded", &|| {
        std::fs::read(here.join("a.txt")).is_ok_and(|b| b == b"from the server")
    });
    ui.wait(v, "in the history", |c| {
        c.transfers.active.is_empty() && c.transfers.history.len() == 1
    });
    assert!(mock.get("a.txt").is_some(), "a copy leaves the source");

    v.update(ui.cx, |v, _| v.mark_for_test(&["m.txt"]));
    ui.keys("f6 enter");
    until(ui, "moved here", &|| {
        std::fs::read(here.join("m.txt")).is_ok_and(|b| b == b"moves here")
            && mock.get("m.txt").is_none()
    });

    v.update(ui.cx, |v, _| v.mark_local_for_test(&["up.txt"]));
    focus(ui, false);
    ui.keys("f6 enter");
    until(ui, "moved there", &|| {
        mock.get("up.txt").is_some_and(|b| b == b"moves there") && !here.join("up.txt").exists()
    });

    ui.listed(v, "up.txt");
    v.update(ui.cx, |v, _| v.cursor_for_test("up.txt"));
    focus(ui, true);
    // The caret is before the extension.
    ui.keys("f2");
    ui.cx.simulate_input("-2");
    ui.keys("enter");
    until(ui, "renamed", &|| {
        mock.get("up-2.txt").is_some() && mock.get("up.txt").is_none()
    });
    ui.listed(v, "up-2.txt");
}

both!(
    the_session_editor_saves_ftp_and_the_open_tab_follows,
    editor_child,
    s3_editor_child,
    editor
);

/// The editor's own Save, and an edit reaches the open tab: PROD at once, host and port from the next connection on. The tab offers no way to edit a
/// server's file in place: the action does nothing there.
fn editor(cx: &mut TestAppContext, p: Proto) {
    let mock = match p {
        Ftp => Server::Ftp(ftp_mock::Mock::spawn(ftp_mock::Opts {
            user: "anonymous",
            pass: "anonymous@",
            ..Default::default()
        })),
        S3 => Server::plain(p),
    };
    mock.put("a.txt", b"a");
    let port = mock.port().to_string();
    let mut ui = ui(cx);
    ui.ws.update_in(ui.cx, |ws, window, cx| {
        ws.open_editor(None, vec![], window, cx)
    });
    let editor = |ui: &mut Ui| {
        ui.ws
            .read_with(ui.cx, |ws, _| ws.editor.clone().expect("the editor"))
    };
    let ed = editor(&mut ui);
    ed.update(ui.cx, |ed, cx| match p {
        Ftp => ed.save_ftp_for_test("127.0.0.1", &port, false, cx),
        S3 => ed.save_s3_for_test(&format!("http://127.0.0.1:{port}/"), "bucket", false, cx),
    });
    ui.cx.run_until_parked();
    let e = ui.ws.read_with(ui.cx, |ws, _| {
        assert!(ws.editor.is_none(), "saved and closed");
        let all = ws.store.as_ref().unwrap().entries();
        all.iter().find(|e| e.kind.files_only()).cloned().unwrap()
    });
    assert_eq!((e.host.as_str(), e.port), ("127.0.0.1", port.parse().ok()));
    match p {
        Ftp => {
            assert!(e.ftp.anonymous && e.ftp.mode == FtpMode::Plain);
            assert!(ui.sessions_file().contains("version = 4"));
        }
        S3 => {
            assert_eq!(e.s3.security, S3Security::Plain);
            assert_eq!(e.s3.bucket.as_deref(), Some("bucket"));
            assert_eq!(e.s3.region, "us-east-1", "what most servers say");
            assert!(ui.sessions_file().contains("version = 5"));
        }
    }

    let v = ui.open(&e);
    ui.click("login-plain-yes");
    if p == S3 {
        // The session has no access key ID: the card asks for it too.
        ui.wait(&v, "the sign-in card", is_password);
        ui.cx.simulate_input(p.user());
        ui.keys("tab");
        ui.type_password(p.secret());
    }
    ui.ready(&v);
    ui.listed(&v, "a.txt");
    v.update(ui.cx, |v, _| v.mark_for_test(&["a.txt"]));
    let sent = mock.sent().len();
    ui.cx.dispatch_action(crate::EditInLocalEditor);
    ui.cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(mock.sent().len(), sent, "no file was fetched to edit it");

    ui.ws.update_in(ui.cx, |ws, window, cx| {
        ws.open_editor(Some(e.id.clone()), vec![], window, cx)
    });
    let ed = editor(&mut ui);
    if p == S3 {
        // A saved credential signs in with its own key ID, whatever the field says.
        ui.cx.run_until_parked();
        assert!(!ui.drawn("s3-other-key"));
        let mut c = myxterm_vault::Credential::new("saved", myxterm_vault::Kind::Password);
        c.username = Some("the-credentials-key".into());
        crate::vault_io::remember_details(&c);
        ed.update(ui.cx, |ed, cx| ed.credential_for_test(c.id.clone(), cx));
        ui.cx.run_until_parked();
        assert!(ui.drawn("s3-other-key"));
    }
    ed.update(ui.cx, |ed, cx| match p {
        Ftp => ed.save_ftp_for_test("localhost", "1", true, cx),
        S3 => ed.save_s3_for_test("localhost:1", "bucket", true, cx),
    });
    ui.cx.run_until_parked();
    v.read_with(ui.cx, |v, cx| {
        assert!(v.is_prod());
        let c = v.connection().read(cx);
        assert_eq!(c.conn, Conn::Ready);
        assert_eq!(c.login().unwrap().target().host_port().0, "127.0.0.1");
    });
    ui.connect(&v);
    ui.cx.run_until_parked();
    v.read_with(ui.cx, |v, cx| {
        let c = v.connection().read(cx);
        assert_eq!(c.login_ask(), Some(&Ask::Plain), "asked for the new place");
        let at = c.login().unwrap().target().host_port();
        assert_eq!(at, ("localhost".to_string(), 1));
    });
}

/// Signed in to an S3 server over http, with this listed.
fn s3_open(ui: &mut Ui, mock: &Server, e: Entry, shows: &str) -> (Entry, Entity<CommanderView>) {
    let e = ui.add(e);
    let v = ui.open(&e);
    for _ in 0..if e.is_prod() { 2 } else { 1 } {
        ui.click("login-plain-yes");
    }
    ui.wait(&v, "the sign-in card", is_password);
    ui.type_password(mock.proto().secret());
    ui.ready(&v);
    ui.listed(&v, shows);
    (e, v)
}

#[test]
fn an_s3_session_is_a_commander_like_any_other() {
    in_profile(&format!("{HERE}s3_files_child"));
}

/// Download, upload, move and rename with the Commander's keys; then what S3 has not is said before it is asked for:
/// nothing beside the buckets, no renamed folder. The strip says what is known about the connection.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_s3_session_is_a_commander_like_any_other"]
fn s3_files_child(cx: &mut TestAppContext) {
    let mock = Server::plain(S3);
    mock.put("a.txt", b"from the server");
    mock.put("m.txt", b"moves here");
    mock.put("dir/x", b"x");
    let here = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("work");
    std::fs::create_dir_all(&here).unwrap();
    std::fs::write(here.join("up.txt"), b"moves there").unwrap();
    let mut ui = ui(cx);
    let e = mock.session("files", None);
    let (_, v) = s3_open(&mut ui, &mock, e, "a.txt");
    let line = |ui: &mut Ui| v.read_with(ui.cx, |v, cx| v.own_line_for_test(cx));
    assert!(line(&mut ui).ends_with("region us-east-1 \u{b7} own connection"));
    work(&mut ui, &v, &here, &mock);
    // Known since the first upload, and said once, of the connection.
    assert!(line(&mut ui).contains("writes checked before"));

    let notice = |ui: &mut Ui| v.read_with(ui.cx, |v, _| v.notice_text().unwrap_or_default());
    let remote = v.read_with(ui.cx, |v, cx| v.focus_handle(cx));
    let sent = mock.sent().len();
    ui.cx.update(|window, cx| window.focus(&remote, cx));
    v.update(ui.cx, |v, _| v.cursor_for_test("dir"));
    ui.keys("f2");
    assert!(notice(&mut ui).contains("can't rename a folder"));
    assert_eq!(mock.sent().len(), sent);

    // Up, to the buckets.
    v.update(ui.cx, |v, cx| v.go_remote_for_test("/", cx));
    ui.listed(&v, "bucket");
    let sent = mock.sent().len();
    v.update(ui.cx, |v, _| v.cursor_for_test("bucket"));
    for key in ["f7", "f8", "f6", "f2"] {
        v.update(ui.cx, |v, _| v.clear_notice_for_test());
        ui.keys(key);
        assert!(notice(&mut ui).contains("Buckets are"), "{key}");
        assert!(v.read_with(ui.cx, |v, _| v.card_actions_for_test().is_none()));
    }
    let local = v.read_with(ui.cx, |v, _| v.local_focus_for_test());
    ui.cx.update(|window, cx| window.focus(&local, cx));
    ui.cx.run_until_parked();
    v.update(ui.cx, |v, _| v.mark_local_for_test(&["a.txt"]));
    ui.keys("f5");
    assert!(notice(&mut ui).contains("Open a bucket first"));
    assert!(v.read_with(ui.cx, |v, _| v.card_actions_for_test().is_none()));
    assert_eq!(mock.sent().len(), sent, "nothing was tried");
}

#[test]
fn a_key_that_may_not_list_buckets_asks_which_one() {
    in_profile(&format!("{HERE}s3_bucket_child"));
}

/// The secret isn't asked for again, a name that is none is refused on the card, and a bucket that isn't there asks
/// once more. Typed names are for this tab: the session stays as it was saved.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_key_that_may_not_list_buckets_asks_which_one"]
fn s3_bucket_child(cx: &mut TestAppContext) {
    let mock = Server::plain(S3);
    mock.put("a.txt", b"a");
    let no = || s3_mock::What::Reply(403, vec![], s3_mock::error_xml("AccessDenied", "no"));
    mock.s3().fail_n("ListBuckets", 0, 100, no());
    let mut ui = ui(cx);
    let mut e = mock.session("files", None);
    e.s3.bucket = None;
    let e = ui.add(e);
    let v = ui.open(&e);
    ui.click("login-plain-yes");
    ui.type_password(S3.secret());
    let bucket = |c: &FileConn| matches!(c.login_ask(), Some(Ask::Bucket { .. }));
    ui.wait(&v, "the bucket card", bucket);
    assert!(ui.drawn("login-bucket-yes"));
    let sent = mock.sent().len();
    ui.cx.simulate_input("No Bucket");
    ui.keys("enter");
    assert!(
        bucket_card(&mut ui, &v) && mock.sent().len() == sent,
        "not a name"
    );
    v.update(ui.cx, |v, cx| v.set_bucket_for_test("missing-one", cx));
    ui.click("login-bucket-yes");
    ui.wait(&v, "asked again, with the reason", |c| {
        matches!(c.login_ask(), Some(Ask::Bucket { why: Some(_) }))
    });
    v.update(ui.cx, |v, cx| v.set_bucket_for_test("bucket", cx));
    ui.click("login-bucket-yes");
    ui.ready(&v);
    ui.listed(&v, "a.txt");
    assert_eq!(
        v.read_with(ui.cx, |v, _| v.label().to_string()),
        mock.label()
    );
    let saved = ui
        .ws
        .read_with(ui.cx, |ws, _| ws.entry_by_id(&e.id).cloned().unwrap());
    assert_eq!(saved.s3.bucket, None);

    // Some servers say the same of a wrong secret: it can be typed again on the same card.
    let mut e = mock.session("other", None);
    e.s3.bucket = None;
    let e = ui.add(e);
    let v = ui.open(&e);
    ui.click("login-plain-yes");
    ui.type_password("not-the-secret");
    ui.wait(&v, "the bucket card", bucket);
    v.update(ui.cx, |v, cx| v.set_bucket_for_test("bucket", cx));
    ui.keys("tab");
    ui.cx.simulate_input(S3.secret());
    ui.keys("enter");
    ui.ready(&v);
    ui.listed(&v, "a.txt");
}

fn bucket_card(ui: &mut Ui, v: &Entity<CommanderView>) -> bool {
    matches!(ui.conn(v), Conn::Asking(a) if matches!(*a, Ask::Bucket { .. }))
}

#[test]
fn a_certificate_that_cant_be_pinned_has_no_trust_button() {
    in_profile(&format!("{HERE}s3_no_pin_child"));
}

/// With the bucket in the host name every bucket is another server, and a pin is for one: the card shows the
/// certificate and what to do instead, and nothing behind it trusts it either.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_certificate_that_cant_be_pinned_has_no_trust_button"]
fn s3_no_pin_child(cx: &mut TestAppContext) {
    let mock = Server::tls(S3);
    let mut ui = ui(cx);
    let mut e = mock.session("tls", None);
    e.s3.addressing = myxterm_sessions::s3::S3Addressing::VirtualHost;
    e.s3.bucket = None; // so the host is the server's own name
    let e = ui.add(e);
    let v = ui.open(&e);
    ui.type_password(S3.secret());
    ui.wait(&v, "the certificate card", |c| {
        matches!(c.login_ask(), Some(Ask::Certificate { .. }))
    });
    assert!(ui.drawn("login-cert-no") && !ui.drawn("login-cert-trust"));
    v.update(ui.cx, |v, cx| {
        v.connection()
            .clone()
            .update(cx, |c, cx| c.login_trust(mock.fingerprint(), cx))
    });
    ui.cx.run_until_parked();
    assert!(ui.drawn("login-cert-no") && mock.sent().is_empty());
    assert!(!crate::rdp_view::pins_path().unwrap().exists());
}

#[test]
fn an_unknown_outcome_offers_a_look_and_no_retry() {
    in_profile(&format!("{HERE}s3_unknown_child"));
}

/// The server closes without an answer after it stored the object: neither done nor failed, not in "Retry all", and
/// one press shows the folder.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_unknown_outcome_offers_a_look_and_no_retry"]
fn s3_unknown_child(cx: &mut TestAppContext) {
    use crate::file_conn::Outcome;
    let mock = Server::plain(S3);
    mock.put("a.txt", b"a");
    let mut ui = ui(cx);
    let e = mock.session("files", None);
    let (_, v) = s3_open(&mut ui, &mock, e, "a.txt");
    let file = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("up.txt");
    std::fs::write(&file, b"up").unwrap();
    mock.s3().fail("PutObject", s3_mock::What::DoThenClose);
    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, cx| {
            let to = "/bucket".into();
            c.upload(vec![file.clone()], to, myxterm_files::Mode::Copy, cx)
        })
    });
    let is_unknown = |c: &FileConn| {
        (c.transfers.history.iter()).any(
            |f| matches!(&f.outcome, Outcome::Unknown { target, .. } if target == "/bucket/up.txt"),
        )
    };
    ui.wait(&v, "unknown", is_unknown);
    let id = v.read_with(ui.cx, |v, cx| {
        let t = &v.connection().read(cx).transfers;
        assert!(t.failed().is_empty(), "nothing for Retry all");
        assert!(t.history.iter().all(|f| !f.can_retry()));
        t.history[0].id
    });
    ui.cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(100));
    ui.cx.run_until_parked();
    v.update(ui.cx, |v, cx| v.go_remote_for_test("/", cx));
    ui.listed(&v, "bucket");
    let look: &'static str = Box::leak(format!("cmd-look-{id}").into_boxed_str());
    // A message about the upload may lie over the row for a moment.
    ui.no_toasts();
    ui.click(look);
    ui.listed(&v, "up.txt");
    // The same without a mouse.
    v.update(ui.cx, |v, cx| v.go_remote_for_test("/", cx));
    ui.listed(&v, "bucket");
    ui.on_list(&v);
    ui.keys("shift-tab enter");
    ui.listed(&v, "up.txt");
    let list = v.read_with(ui.cx, |v, cx| v.focus_handle(cx));
    assert!(ui.cx.update(|window, _| list.is_focused(window)));
}

#[test]
fn an_unfinished_upload_can_be_removed_from_the_queue() {
    in_profile(&format!("{HERE}s3_leftover_child"));
}

/// The parts of an upload that never became a file are a row with "Remove". That it didn't work is said on the row,
/// which stays; the upload's ID is nowhere.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_unfinished_upload_can_be_removed_from_the_queue"]
fn s3_leftover_child(cx: &mut TestAppContext) {
    let mock = Server::plain(S3);
    mock.put("a.txt", b"a");
    let mut ui = ui(cx);
    let e = mock.session("files", None);
    let (_, v) = s3_open(&mut ui, &mock, e, "a.txt");
    // A little more than one part.
    let file = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("big.bin");
    std::fs::write(&file, vec![7; 9 << 20]).unwrap();
    mock.s3()
        .fail("CompleteMultipartUpload", s3_mock::What::Close);
    let no = s3_mock::What::Reply(403, vec![], s3_mock::error_xml("AccessDenied", "not you"));
    mock.s3().fail("AbortMultipartUpload", no);
    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, cx| {
            let to = "/bucket".into();
            c.upload(vec![file.clone()], to, myxterm_files::Mode::Copy, cx)
        })
    });
    let left = |c: &FileConn| c.login().unwrap().leftovers().all().to_vec();
    ui.wait(&v, "the parts and the outcome", |c| {
        left(c).len() == 1 && c.transfers.active.is_empty()
    });
    // Folded, the title row still says that something is left which may cost money.
    let fold = |ui: &mut Ui, folded| {
        use crate::transfers_pane::{Kept, Place, keep};
        let to = Kept {
            height: None,
            folded,
        };
        ui.cx.update(|_, cx| keep(Place::Commander, to, cx));
        ui.cx.run_until_parked();
        ui.cx.debug_bounds("transfers-left").is_some()
    };
    assert_eq!((fold(&mut ui, true), fold(&mut ui, false)), (true, false));
    let id = ui.login(&v, |l| l.leftovers().all()[0].upload.upload_id.clone());
    let mut said = Vec::new();
    v.read_with(ui.cx, |v, cx| {
        said.extend(v.notice_text());
        said.push(format!(
            "{:?}",
            v.connection().read(cx).transfers.history[0]
        ));
    });
    ui.no_toasts(); // one may lie over the row
    ui.click("cmd-leftover-remove-0");
    ui.cx.run_until_parked();
    assert_eq!(mock.s3().count("AbortMultipartUpload"), 0, "it only warns");
    ui.click("cmd-leftover-remove-0");
    ui.wait(&v, "why it didn't work", |c| {
        left(c).first().is_some_and(|l| {
            !l.removing && l.failed.as_ref().is_some_and(|w| w.contains("not you"))
        })
    });
    said.extend(ui.login(&v, |l| l.leftovers().all()[0].failed.clone()));
    // Without a mouse. A letter doesn't get to the list, and Escape takes the first press back.
    ui.on_list(&v);
    ui.keys("shift-tab enter escape a enter");
    std::thread::sleep(Duration::from_millis(100));
    ui.cx.run_until_parked();
    assert_eq!(mock.s3().count("AbortMultipartUpload"), 1);
    ui.keys("enter");
    ui.wait(&v, "removed", |c| left(c).is_empty());
    // The outcome's "Show" is another row: Enter doesn't press it. Without any row the keyboard is on the list again.
    let list = v.read_with(ui.cx, |v, cx| v.focus_handle(cx));
    let on_list = |ui: &mut Ui| ui.cx.update(|window, _| list.is_focused(window));
    ui.keys("enter");
    assert!(!on_list(&mut ui));
    v.update(ui.cx, |v, cx| {
        v.connection()
            .clone()
            .update(cx, |c, _| c.transfers.history.clear());
        cx.notify();
    });
    ui.cx.run_until_parked();
    assert!(on_list(&mut ui), "nothing is left to do there");
    assert!(!ui.drawn("cmd-leftover-remove-0") && mock.s3().st().uploads.is_empty());
    said.extend(v.read_with(ui.cx, |v, _| v.notice_text()));
    assert!(said.last().unwrap().contains("big.bin"), "{said:?}");
    assert!(!said.iter().any(|t| t.contains(&id)), "{said:?}");
}

#[test]
fn a_rename_on_the_server_is_shown_and_can_be_stopped() {
    in_profile(&format!("{HERE}s3_rename_child"));
}

/// S3 renames by copying: a row while it runs, with "Stop", and then what came of it.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_rename_on_the_server_is_shown_and_can_be_stopped"]
fn s3_rename_child(cx: &mut TestAppContext) {
    let mock = Server::plain(S3);
    mock.put("a.txt", b"a");
    let mut ui = ui(cx);
    let e = mock.session("files", None);
    let (_, v) = s3_open(&mut ui, &mock, e, "a.txt");
    mock.s3().fail("CopyObject", s3_mock::What::Silence);
    let remote = v.read_with(ui.cx, |v, cx| v.focus_handle(cx));
    ui.cx.update(|window, cx| window.focus(&remote, cx));
    v.update(ui.cx, |v, _| v.cursor_for_test("a.txt"));
    ui.keys("f2");
    ui.cx.simulate_input("-2");
    ui.keys("enter");
    let start = Instant::now();
    while mock.s3().count("CopyObject") == 0 {
        assert!(start.elapsed() < Duration::from_secs(20), "the copy");
        ui.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    ui.no_toasts();
    assert!(ui.drawn("transfers-active"), "the title row counts it");
    ui.click("cmd-rename-stop");
    assert!(!ui.drawn("cmd-rename-stop"), "once is enough");
    ui.wait(&v, "stopped", |c| c.renames().is_empty());
    ui.listed(&v, "a.txt");
    assert!(!ui.drawn("cmd-rename-stop"));
    assert!(came_of(&mut ui, &v).contains("the old name is untouched"));
    assert!(mock.get("a.txt").is_some() && mock.get("a-2.txt").is_none());

    // Without a mouse: Escape on its row.
    mock.s3().fail("CopyObject", s3_mock::What::Silence);
    ui.on_list(&v);
    v.update(ui.cx, |v, _| v.cursor_for_test("a.txt"));
    ui.keys("f2");
    ui.cx.simulate_input("-3");
    ui.keys("enter");
    ui.until("the second copy", || mock.s3().count("CopyObject") == 2);
    ui.keys("shift-tab escape");
    ui.wait(&v, "stopped by key", |c| c.renames().is_empty());
    ui.listed(&v, "a.txt");
    assert!(mock.get("a.txt").is_some() && mock.get("a-3.txt").is_none());
}

/// The newest row of the queue, which is a rename.
fn came_of(ui: &mut Ui, v: &Entity<CommanderView>) -> String {
    v.read_with(ui.cx, |v, cx| {
        let c = v.connection().read(cx);
        match &c.transfers.history[0].outcome {
            crate::file_conn::Outcome::Rename(_, why) => why.clone(),
            o => panic!("{o:?}"),
        }
    })
}

#[test]
fn what_came_of_a_rename_stays_on_screen() {
    in_profile(&format!("{HERE}s3_rename_end_child"));
}

/// The old name's DELETE gets no answer: nobody knows whether it is there. That outlives other notices and folders.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by what_came_of_a_rename_stays_on_screen"]
fn s3_rename_end_child(cx: &mut TestAppContext) {
    let mock = Server::plain(S3);
    mock.put("a.txt", b"a");
    mock.put("b.txt", b"b");
    mock.put("dir/x", b"x");
    let mut ui = ui(cx);
    let e = mock.session("files", None);
    let (_, v) = s3_open(&mut ui, &mock, e, "a.txt");
    mock.s3()
        .fail_n("DeleteObject", 0, 100, s3_mock::What::Close);
    ui.on_list(&v);
    v.update(ui.cx, |v, _| v.cursor_for_test("b.txt"));
    ui.keys("f2");
    ui.cx.simulate_input("-2");
    ui.keys("enter");
    ui.wait(&v, "a row", |c| {
        c.renames().is_empty() && !c.transfers.history.is_empty()
    });
    assert!(came_of(&mut ui, &v).contains("unknown"));
    ui.listed(&v, "b.txt");
    v.update(ui.cx, |v, _| v.cursor_for_test("dir"));
    ui.keys("f2");
    assert!(v.read_with(ui.cx, |v, _| v.notice_text().is_some()));
    v.update(ui.cx, |v, cx| v.go_remote_for_test("/", cx));
    ui.listed(&v, "bucket");
    let id = v.read_with(ui.cx, |v, cx| {
        v.connection().read(cx).transfers.history[0].id
    });
    let look: &'static str = Box::leak(format!("cmd-look-{id}").into_boxed_str());
    ui.no_toasts();
    ui.click(look);
    ui.listed(&v, "b.txt");
    let on = v.read_with(ui.cx, |v, _| v.selected_for_test());
    assert_eq!(on.as_deref(), Some("b.txt"));
}

#[test]
fn a_rename_on_prod_needs_the_second_press() {
    in_profile(&format!("{HERE}s3_prod_rename_child"));
}

/// It copies and deletes: said before it, and on PROD Enter only names what would happen. Another name is another
/// question.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_rename_on_prod_needs_the_second_press"]
fn s3_prod_rename_child(cx: &mut TestAppContext) {
    let mock = Server::plain(S3);
    mock.put("a.txt", b"a");
    let mut ui = ui(cx);
    let e = mock.session("live", Some("prod"));
    let (_, v) = s3_open(&mut ui, &mock, e, "a.txt");
    ui.on_list(&v);
    let sent = mock.sent().len();
    ui.keys("f2");
    assert!(ui.drawn("cmd-rename-about"));
    ui.cx.simulate_input("-2");
    ui.keys("enter");
    // Another name: that takes a first press again, however its text comes.
    crate::files_panel::text_without_a_key("3", ui.cx);
    ui.keys("enter");
    std::thread::sleep(Duration::from_millis(100));
    ui.cx.run_until_parked();
    assert_eq!(mock.sent().len(), sent, "nothing was sent for one press");
    ui.keys("enter");
    ui.until("renamed", || mock.get("a-23.txt").is_some());
    ui.listed(&v, "a-23.txt");
    assert_eq!(mock.s3().count("CopyObject"), 1);
}

#[test]
fn parts_of_unfinished_uploads_are_not_forgotten() {
    in_profile(&format!("{HERE}s3_left_child"));
}

/// Closing the tab names them. A new connection takes them away without a click, or says that it can't; and what the
/// old one says while it closes is still heard.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by parts_of_unfinished_uploads_are_not_forgotten"]
fn s3_left_child(cx: &mut TestAppContext) {
    use s3_mock::What::{Close, Reply, Silence};
    const ABORT: &str = "AbortMultipartUpload";
    let mock = Server::plain(S3);
    mock.put("a.txt", b"a");
    let mut ui = ui(cx);
    let e = mock.session("files", None);
    let (e, v) = s3_open(&mut ui, &mock, e, "a.txt");
    let left = |c: &FileConn| c.login().unwrap().leftovers().all().to_vec();
    let again = |ui: &mut Ui| {
        ui.connect(&v);
        ui.wait(&v, "the sign-in card", is_password);
        ui.cx.simulate_input(S3.secret());
        ui.keys("enter");
        ui.ready(&v);
        ui.listed(&v, "a.txt");
    };

    mock.s3().fail("CompleteMultipartUpload", Close);
    ui.upload(&v, "big.bin", 9 << 20);
    ui.wait(&v, "a row", |c| {
        left(c).len() == 1 && c.transfers.active.is_empty()
    });
    assert!(ui.login(&v, |l| l.leftovers().all()[0].by_itself));
    ui.ws.update(ui.cx, |ws, cx| {
        let i = ws.files_tab_of(&e, cx).unwrap();
        assert!(ws.close_asks(&[i], cx));
        for quit in [false, true] {
            ws.pending_quit = quit;
            let tail = ws.close_sheet_text(&[i], cx).tail;
            assert!(
                tail.contains("big.bin") && tail.contains("stay on the server"),
                "{tail}"
            );
        }
        ws.pending_quit = false;
    });

    // Neither the closing connection nor the new one may remove them: the row stays, and says so.
    let no = || Reply(403, vec![], s3_mock::error_xml("AccessDenied", "not you"));
    mock.s3().fail_n(ABORT, 0, 1000, no());
    ui.connect(&v);
    assert!(!ui.login(&v, |l| l.leftovers().all()[0].by_itself));
    again(&mut ui);
    ui.wait(&v, "both said no", |c| {
        mock.s3().count(ABORT) >= 2 && left(c)[0].failed.is_some() && !left(c)[0].removing
    });

    // Parts on their way and a last step without an answer when the user reconnects: the old connection tells.
    mock.s3().fail("PutObject", Silence);
    ui.upload(&v, "small.txt", 0);
    ui.until("the last step", || mock.s3().count("PutObject") == 1);
    mock.s3().fail_n("UploadPart", 0, 1000, Silence);
    let before = mock.s3().count("UploadPart");
    ui.upload(&v, "second.bin", 20 << 20);
    // A part on its way, not only the server's word that it began: before that nobody here knows the upload's name.
    ui.until("parts", || mock.s3().count("UploadPart") > before);
    again(&mut ui);
    ui.wait(&v, "a row for the second", |c| {
        (left(c).iter()).any(|l| l.upload.path == "/bucket/second.bin" && l.failed.is_some())
    });
    let small = |c: &FileConn| {
        let f = c.transfers.history.iter().find(|f| f.name == "small.txt");
        f.cloned().expect("on the list")
    };
    ui.wait(&v, "the last word on the first", |c| {
        small(c).open.is_none()
    });
    v.read_with(ui.cx, |v, cx| {
        let f = small(v.connection().read(cx));
        assert!(
            matches!(f.outcome, crate::file_conn::Outcome::Unknown { .. }) && !f.can_retry(),
            "{f:?}"
        );
    });

    mock.s3().st().faults.clear();
    again(&mut ui);
    ui.wait(&v, "taken away without a click", |c| left(c).is_empty());
    assert!(mock.s3().st().uploads.is_empty());
}

#[test]
fn a_connection_that_ends_by_itself_leaves_nothing_to_press() {
    in_profile(&format!("{HERE}s3_ended_child"));
}

/// The keyboard is on the list when the server refuses the key, or shows another certificate: letters and Enter do
/// nothing, and the certificate can't be trusted from there.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_connection_that_ends_by_itself_leaves_nothing_to_press"]
fn s3_ended_child(cx: &mut TestAppContext) {
    use myxterm_files::{Event, S3Stop};
    let mock = Server::tls(S3);
    mock.put("a.txt", b"a");
    let mut ui = ui(cx);
    let e = ui.add(mock.session("files", None));
    let v = ui.open(&e);
    ui.type_password(S3.secret());
    let certificate = |c: &FileConn| matches!(c.login_ask(), Some(Ask::Certificate { .. }));
    ui.wait(&v, "the certificate", certificate);
    let (host, info) = match ui.conn(&v) {
        Conn::Asking(a) => match *a {
            Ask::Certificate { host, info, .. } => (host, info),
            a => panic!("{a:?}"),
        },
        c => panic!("{c:?}"),
    };
    ui.click("login-cert-trust");
    ui.ready(&v);
    ui.listed(&v, "a.txt");

    ui.on_list(&v);
    let refused = S3Stop::Refused {
        reason: "expired".into(),
        stored: None,
    };
    ui.told(&v, Event::S3Stopped(refused));
    let sent = mock.sent().len();
    ui.wait(&v, "asked for the key again", is_password);
    ui.cx.simulate_input("abc");
    ui.keys("enter");
    ui.wait(&v, "still asked", is_password);
    assert_eq!(mock.sent().len(), sent);
    // Tab goes to the field. A line's end or a space that came with a paste is not part of a key.
    ui.keys("tab");
    ui.type_password(&format!("{} ", S3.secret()));
    ui.ready(&v);
    ui.listed(&v, "a.txt");

    let mut other = info.clone();
    other.sha256 = [9; 32];
    let presented = S3Stop::Untrusted { host, info: other };
    ui.told(&v, Event::S3Stopped(presented));
    assert!(ui.drawn("login-cert-no") && !ui.drawn("login-cert-trust"));
    v.update(ui.cx, |v, cx| {
        v.connection()
            .clone()
            .update(cx, |c, cx| c.login_trust([9; 32], cx))
    });
    ui.wait(&v, "not trusted", certificate);

    // Region and pin are read in every language in half of a 900 px window, beside a long key ID.
    ui.click("login-cert-no");
    ui.connect(&v);
    ui.wait(&v, "the sign-in card", is_password);
    ui.type_password(S3.secret());
    ui.ready(&v);
    ui.cx
        .simulate_resize(gpui::size(gpui::px(900.0), gpui::px(700.0)));
    for lang in myxterm_l10n::Lang::SHIPPED {
        myxterm_l10n::install(lang);
        ui.cx.update(|window, _| window.refresh());
        ui.cx.run_until_parked();
        let all = ui.cx.debug_bounds("cmd-identity").expect("the strip");
        let facts = ui
            .cx
            .debug_bounds("cmd-identity-facts")
            .expect("region and pin");
        assert!(
            facts.right() <= all.right(),
            "{lang:?}: {facts:?} in {all:?}"
        );
    }
}

#[test]
fn the_strip_shows_the_region_the_server_told() {
    in_profile(&format!("{HERE}s3_region_child"));
}

/// The session says us-east-1. What requests are signed for is another one, and that is what the strip says, for
/// each bucket.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_strip_shows_the_region_the_server_told"]
fn s3_region_child(cx: &mut TestAppContext) {
    let mock = Server::S3(
        s3_mock::spawn(s3_mock::Opts {
            region: "eu-west-3",
            ..Default::default()
        }),
        [0; 32],
    );
    mock.put("a.txt", b"a");
    (mock.s3().st().buckets).insert("other".into(), Default::default());
    let mut ui = ui(cx);
    let e = mock.session("files", None);
    assert_eq!(e.s3.region, "us-east-1");
    let (_, v) = s3_open(&mut ui, &mock, e, "a.txt");
    let line = |ui: &mut Ui| v.read_with(ui.cx, |v, cx| v.own_line_for_test(cx));
    assert!(line(&mut ui).ends_with("region eu-west-3 \u{b7} own connection"));
    v.update(ui.cx, |v, cx| v.go_remote_for_test("/other", cx));
    ui.wait(&v, "the other bucket's", |c| {
        c.login().unwrap().region("/other") == Some("eu-west-3")
    });
}

#[test]
fn a_refused_stored_key_is_marked_and_a_token_is_never_stored() {
    in_profile(&format!("{HERE}s3_stored_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_refused_stored_key_is_marked_and_a_token_is_never_stored"]
fn s3_stored_child(cx: &mut TestAppContext) {
    let mock = Server::S3(
        s3_mock::spawn(s3_mock::Opts {
            token: true,
            ..Default::default()
        }),
        [0; 32],
    );
    mock.put("a.txt", b"a");
    let mut ui = ui(cx);
    let vault = vault();
    let id = {
        let mut c = myxterm_vault::Credential::new("old key", myxterm_vault::Kind::Password);
        c.username = Some(s3_mock::ID.into());
        c.hosts = vec!["127.0.0.1".into()];
        c.allow_unencrypted = true;
        let secret = myxterm_vault::Secret::from_slice(b"changed-since");
        vault.lock().unwrap().add(c, &secret).unwrap()
    };
    let mut e = mock.session("files", None);
    e.credential = Some(id);
    let e = ui.add(e);
    let v = ui.open(&e);
    ui.with_vault(&v, &vault);
    ui.click("login-plain-yes");
    ui.wait(&v, "refused, as a saved one", |c| {
        matches!(
            c.login_ask(),
            Some(Ask::Secret {
                why: Some(Why::Refused { saved: true, .. })
            })
        )
    });
    // Not sent again by the next connect either.
    let sent = mock.sent().len();
    ui.connect(&v);
    ui.wait(&v, "typed from now on", is_password);
    assert_eq!(mock.sent().len(), sent);
    ui.cx.simulate_input(S3.secret());
    ui.keys("tab");
    ui.cx.simulate_input(s3_mock::TOKEN);
    ui.keys("enter");
    ui.ready(&v);
    ui.listed(&v, "a.txt");
    assert_in_no_file(S3.secret());
    assert_in_no_file(s3_mock::TOKEN);

    // Temporary keys and "Remember": said on the card, before anything goes out.
    let o = ui.add(mock.session("other", None));
    let v = ui.open(&o);
    ui.with_vault(&v, &vault);
    ui.click("login-plain-yes");
    ui.cx.simulate_input(S3.secret());
    ui.keys("tab");
    ui.cx.simulate_input(s3_mock::TOKEN);
    ui.keys("tab space tab space shift-tab shift-tab");
    let sent = mock.sent().len();
    ui.keys("enter");
    assert_eq!(
        v.read_with(ui.cx, |v, _| v.login_ticks_for_test()),
        (true, true)
    );
    assert!(ui.drawn("cmd-login-card") && !ui.login(&v, SignIn::holds_login));
    assert_eq!(mock.sent().len(), sent);
}

impl Ui<'_> {
    /// Saves the edited session, as the editor does.
    fn save(&mut self, e: &Entry) {
        self.ws.update(self.cx, |ws, cx| {
            (ws.store.as_mut().expect("store").update(e.clone())).expect("saved");
            ws.rebind_open(cx);
            ws.tabs_changed(cx);
        });
        self.cx.run_until_parked();
    }

    /// Opens the session as Enter does; the files tab in front then.
    fn enter(&mut self, e: &Entry) -> Entity<CommanderView> {
        self.ws.update_in(self.cx, |ws, window, cx| {
            ws.open_entry(e, false, window, cx)
        });
        self.cx.run_until_parked();
        self.ws
            .read_with(self.cx, |ws, _| match &ws.tabs[ws.active_of(MAIN_STRIP)] {
                Tab::Commander(v) => v.clone(),
                _ => panic!("no files tab in front"),
            })
    }

    /// Answers what a session of `mock` asks first, and signs in.
    fn sign_in(&mut self, v: &Entity<CommanderView>, mock: &Server) {
        let tls = match mock {
            Server::Ftp(_) => false,
            Server::Ftps(..) => true,
            Server::S3(m, _) => m.opts.tls.is_some(),
        };
        if !tls {
            self.click("login-plain-yes");
        }
        self.wait(v, "the password card", is_password);
        self.type_password(mock.proto().secret());
        if tls {
            self.wait(v, "the certificate card", |c| {
                matches!(c.login_ask(), Some(Ask::Certificate { .. }))
            });
            self.click("login-cert-trust");
        }
        self.ready(v);
    }

    /// Every lookup that brings the tab of session `e` to the front, or says that it is open: whether it finds `v`.
    fn finds(&mut self, v: &Entity<CommanderView>, e: &Entry) -> [(&'static str, bool); 5] {
        let id = &e.id;
        self.ws.read_with(self.cx, |ws, cx| {
            let is_v = |i: usize| matches!(&ws.tabs[i], Tab::Commander(of) if of == v);
            let click = ws.tab_to_show(id, cx).is_some_and(|(i, _)| is_v(i));
            [
                ("Enter", ws.files_tab_of(e, cx).is_some_and(is_v)),
                ("a single click", click),
                ("the mark in the tree", ws.is_open(id, cx)),
                ("the question of a team's session", ws.is_open_live(id, cx)),
                (
                    "Open all",
                    ws.already_open(id, cx) != crate::cold::AlreadyOpen::No,
                ),
            ]
        })
    }
}

/// One detail of `e` changed at a time, each of them leading to other files.
fn elsewhere(e: &Entry) -> Vec<(&'static str, Entry)> {
    let with = |what, f: &dyn Fn(&mut Entry)| {
        let mut e = e.clone();
        e.name = "elsewhere".into();
        f(&mut e);
        (what, e)
    };
    let mut all = vec![
        with("host", &|e| e.host = "files.example".into()),
        with("port", &|e| e.port = Some(1)),
        with("user", &|e| e.user = Some("somebody-else".into())),
        with("kind", &|e| e.kind = Kind::Ssh),
    ];
    if e.kind == Kind::S3 {
        all.extend([
            with("region", &|e| e.s3.region = "eu-west-1".into()),
            with("bucket", &|e| e.s3.bucket = Some("other".into())),
            with("no bucket", &|e| e.s3.bucket = None),
            with("security", &|e| {
                e.s3.security = match e.s3.security {
                    S3Security::Plain => S3Security::Https,
                    S3Security::Https => S3Security::Plain,
                }
            }),
        ]);
    } else {
        all.extend([
            with("mode", &|e| {
                e.ftp.mode = match e.ftp.mode {
                    FtpMode::Plain => FtpMode::ExplicitTls,
                    _ => FtpMode::Plain,
                }
            }),
            with("anonymous", &|e| {
                e.ftp.anonymous = true;
                e.user = None;
            }),
        ]);
    }
    all
}

both!(
    an_edited_session_never_shows_its_old_servers_files,
    elsewhere_child,
    s3_elsewhere_child,
    moved_plain
);

both!(
    a_moved_session_never_takes_prod_off_its_old_servers_files,
    moved_prod_child,
    s3_moved_prod_child,
    moved_prod
);

/// Review R2 S1: a tab that is still at the PROD server its session was edited away from stays PROD, until its next
/// connection, which is to where the session leads. A session that becomes PROD guards at once wherever it leads, and an
/// edit at the same place counts both ways.
fn moved_prod(cx: &mut TestAppContext, p: Proto) {
    let (a, b) = (Server::plain(p), Server::plain(p));
    a.put("old/a.txt", b"a");
    let mut ui = ui(cx);
    let e = ui.add(a.session("files", Some("prod")));
    let v = ui.open(&e);
    ui.click("login-plain-yes");
    ui.click("login-plain-yes");
    ui.type_password(p.secret());
    ui.ready(&v);
    let is = |ui: &mut Ui, prod: bool, when: &str| {
        ui.ws.read_with(ui.cx, |ws, cx| {
            let t = v.read(cx);
            assert_eq!(t.is_prod(), prod, "{when}");
            assert_eq!(t.asks_on_close(cx), prod, "{when}: the close question");
            let c = t.connection().read(cx);
            assert_eq!(c.is_prod(), prod, "{when}: deletes");
            let env = ws.tab_env(&Tab::Commander(v.clone()), cx);
            assert_eq!(env.as_deref() == Some("prod"), prod, "{when}: the strip");
        });
    };
    let lab = |e: &Entry| Entry {
        environment: Some("lab".into()),
        ..e.clone()
    };
    is(&mut ui, true, "PROD");
    ui.save(&lab(&e));
    is(&mut ui, false, "the same server, now lab");
    ui.save(&e);
    is(&mut ui, true, "and back");
    for (what, moved) in elsewhere(&e) {
        for env in [None, Some("lab")] {
            let moved = Entry {
                environment: env.map(str::to_string),
                ..moved.clone()
            };
            ui.save(&moved);
            is(&mut ui, true, &format!("another {what}, {env:?}"));
            ui.save(&moved);
            is(&mut ui, true, &format!("another {what}, {env:?}, twice"));
            ui.save(&e);
        }
        ui.save(&lab(&e));
        ui.save(&moved);
        is(&mut ui, true, &format!("another {what} that is PROD"));
        ui.save(&lab(&e));
        is(&mut ui, false, &format!("back from another {what}"));
        ui.save(&e);
    }

    // Connecting anew: the question before an unencrypted connection is the one of a server that isn't PROD.
    let moved = Entry {
        id: e.id.clone(),
        ..b.session("elsewhere", Some("lab"))
    };
    ui.save(&moved);
    is(&mut ui, true, "until it connects anew");
    let logins = a.logins();
    ui.connect(&v);
    ui.cx.run_until_parked();
    v.read_with(ui.cx, |v, _| assert!(!v.is_prod(), "asks for the new one"));
    ui.click("login-plain-yes");
    ui.type_password(p.secret());
    ui.ready(&v);
    is(&mut ui, false, "at the new server");
    assert_eq!(v.read_with(ui.cx, |v, _| v.title()), "elsewhere");
    assert_eq!(a.logins(), logins, "nothing went to the old server");
}

both!(
    /// The same for FTPS and for S3 over https.
    an_edited_session_never_shows_its_old_servers_files_with_tls,
    tls_elsewhere_child,
    s3_tls_elsewhere_child,
    moved_tls
);

fn moved_plain(cx: &mut TestAppContext, p: Proto) {
    leads_elsewhere(cx, &Server::plain(p), &Server::plain(p));
}

fn moved_tls(cx: &mut TestAppContext, p: Proto) {
    leads_elsewhere(cx, &Server::tls(p), &Server::tls(p));
}

/// BUG-314: a session edited to lead elsewhere isn't open in the tab that shows its old server's files, whichever way it
/// is opened, and that tab keeps its name. What doesn't change where it leads changes neither.
fn leads_elsewhere(cx: &mut TestAppContext, a: &Server, b: &Server) {
    a.put("old.txt", b"old");
    b.put("new.txt", b"new");
    let mut ui = ui(cx);
    let e = ui.add(a.session("files", None));
    let old = ui.enter(&e);
    ui.sign_in(&old, a);
    ui.listed(&old, "old.txt");

    let mut same = e.clone();
    same.name = "renamed".into();
    same.notes = Some("the archive".into());
    same.environment = Some("lab".into());
    same.favorite = true;
    if e.kind == Kind::S3 {
        same.s3.folder = Some("pub".into());
    } else {
        same.ftp.folder = Some("/pub".into());
    }
    ui.save(&same);
    assert!(ui.finds(&old, &e).iter().all(|(_, found)| *found));
    assert_eq!(ui.enter(&same), old);
    assert_eq!(old.read_with(ui.cx, |v, _| v.title()), "renamed");
    ui.save(&e);

    let mut wrong = Vec::new();
    for (what, moved) in elsewhere(&e) {
        ui.save(&moved);
        wrong.extend(
            (ui.finds(&old, &moved).into_iter())
                .filter(|(_, found)| *found)
                .map(|(way, _)| format!("{what}: {way}")),
        );
        let title = old.read_with(ui.cx, |v, _| v.title());
        if title != "files" {
            wrong.push(format!("{what}: the tab is called {title}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    ui.save(&e);
    assert!(ui.finds(&old, &e).iter().all(|(_, found)| *found));

    let logins = a.logins();
    let moved = Entry {
        id: e.id.clone(),
        ..b.session("elsewhere", None)
    };
    ui.save(&moved);
    let new = ui.enter(&moved);
    assert_ne!(new, old, "the old server's files under the new name");
    ui.sign_in(&new, b);
    ui.listed(&new, "new.txt");
    assert_eq!(a.logins(), logins, "nothing went to the old server");
    assert_eq!(ui.conn(&old), Conn::Ready, "and that tab goes on");
    ui.ws.read_with(ui.cx, |ws, cx| {
        assert_eq!(ws.tabs.len(), 3, "Hosts and both");
        assert_eq!(new.read(cx).title(), "elsewhere");
        assert_eq!(old.read(cx).title(), "files");
    });
    assert!(ui.finds(&new, &moved).iter().all(|(_, found)| *found));
    assert_eq!(ui.enter(&moved), new);
    // Its next connection is to where the session leads now, and so is its name from then on.
    ui.connect(&old);
    ui.cx.run_until_parked();
    old.read_with(ui.cx, |v, cx| {
        let target = v.connection().read(cx).login().expect("a login").target();
        assert_eq!(target.host_port().1, b.port());
        assert_eq!(v.title(), "elsewhere");
    });
}

both!(
    a_tab_that_never_connected_follows_its_session,
    follows_child,
    s3_follows_child,
    follows
);

/// Nothing of the old place is in the tab: a mistyped address is corrected and opened again in the same tab.
fn follows(cx: &mut TestAppContext, p: Proto) {
    let mock = Server::plain(p);
    mock.put("a.txt", b"a");
    let mut ui = ui(cx);
    let right = mock.session("files", None);
    // Nobody listens there any more.
    let gone = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = gone.local_addr().expect("an address").port();
    drop(gone);
    let wrong = ui.add(Entry {
        port: Some(port),
        ..right.clone()
    });
    let v = ui.enter(&wrong);
    ui.click("login-plain-yes");
    ui.wait(&v, "the password card", is_password);
    ui.type_password(p.secret());
    ui.wait(&v, "failed", |c| matches!(c.conn, Conn::Unavailable(_)));
    let right = Entry {
        id: wrong.id.clone(),
        name: "corrected".into(),
        ..right
    };
    ui.save(&right);
    assert!(ui.finds(&v, &right).iter().all(|(_, found)| *found));
    assert_eq!(ui.enter(&right), v);
    ui.sign_in(&v, &mock);
    ui.listed(&v, "a.txt");
    ui.ws.read_with(ui.cx, |ws, cx| {
        assert_eq!(ws.tabs.len(), 2);
        assert_eq!(v.read(cx).title(), "corrected");
    });
}
