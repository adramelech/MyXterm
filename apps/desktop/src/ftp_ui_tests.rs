//! PROTO-006 in the real workspace: FTP and FTPS sessions against loopback mock servers, in a throw-away profile. The
//! engine is the real one on its own thread, the credential store an in-memory one (never the system keychain).

#[path = "../../../crates/files/tests/ftp_mock/mod.rs"]
mod ftp_mock;
#[path = "../../../crates/ftp/tests/mock/mod.rs"]
mod tls_mock;

use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use crate::file_conn::Conn;
use crate::file_conn::ftp::{FtpAsk, PIN_SCOPE};
use gpui::{Focusable, Modifiers, TestAppContext, VisualTestContext};
use myxterm_sessions::ftp::{FtpMode, FtpOptions};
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

struct Ui<'a> {
    ws: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
}

fn ui(cx: &mut TestAppContext) -> Ui<'_> {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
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
            let i = ws.ftp_tab_of(&e.id).expect("an FTP tab");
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

    fn with_vault(&mut self, v: &Entity<CommanderView>, vault: &Vault) {
        let vault = vault.clone();
        v.update(self.cx, |v, cx| {
            v.connection()
                .clone()
                .update(cx, |c, _| c.set_ftp_vault(vault))
        });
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
    matches!(c.ftp_ask(), Some(FtpAsk::Password { .. }))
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
    let fp = myxterm_ftp::sha256_fingerprint(&cert);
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

const HERE: &str = "workspace::ftp_open::ftp_ui_tests::";

#[test]
fn a_plain_ftp_session_asks_first_then_signs_in_and_lists() {
    in_profile(&format!("{HERE}plain_child"));
}

/// Nothing is sent before "Connect without encryption" (Enter alone doesn't press it); a refused password asks again;
/// the start folder is shown; opening the session again shows the same tab, and the question isn't asked twice on
/// this computer. The password is in no file.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_plain_ftp_session_asks_first_then_signs_in_and_lists"]
fn plain_child(cx: &mut TestAppContext) {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts::default());
    mock.add_dir(b"/pub");
    mock.add_file(b"/pub/readme.txt", b"hello");
    let mut ui = ui(cx);
    let mut e = session("files", mock.addr.port(), FtpMode::Plain, None);
    e.ftp.folder = Some("/pub".into());
    let e = ui.add(e);
    let v = ui.open(&e);
    assert!(ui.drawn("ftp-plain-yes"), "the plain-FTP card");
    ui.keys("enter");
    assert_eq!(
        v.read_with(ui.cx, |v, cx| v.connection().read(cx).ftp_ask().cloned()),
        Some(FtpAsk::Plain),
        "Enter presses nothing"
    );
    assert!(mock.log().is_empty(), "nothing was sent: {:?}", mock.log());

    ui.click("ftp-plain-yes");
    ui.wait(&v, "the password card", is_password);
    assert!(mock.log().is_empty(), "still nothing: {:?}", mock.log());
    ui.type_password("nope-canary");
    ui.wait(&v, "refused", |c| {
        matches!(c.ftp_ask(), Some(FtpAsk::Password { why: Some(w) }) if !w.contains("nope-canary"))
    });
    ui.type_password(PASS);
    ui.ready(&v);
    ui.listed(&v, "readme.txt");
    v.read_with(ui.cx, |v, _| {
        assert_eq!(v.label(), format!("tester@127.0.0.1:{}", mock.addr.port()));
        assert_eq!(v.title(), "files");
    });

    let again = ui.open(&e);
    assert_eq!(again, v, "one tab per session");
    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, cx| c.ftp_connect(cx))
    });
    ui.wait(
        &v,
        "asked for the password, not for the consent",
        is_password,
    );
    let consent = myxterm_paths::config_dir()
        .unwrap()
        .join("ftp-plain-consent.toml");
    assert!(consent.exists());
    assert_in_no_file(PASS);
    assert_in_no_file("nope-canary");
}

#[test]
fn a_plain_ftp_prod_session_asks_at_every_connect() {
    in_profile(&format!("{HERE}plain_prod_child"));
}

/// R1 Q3 on PROD: two presses, and again at the next connect; an answer is never kept.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_plain_ftp_prod_session_asks_at_every_connect"]
fn plain_prod_child(cx: &mut TestAppContext) {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts::default());
    let mut ui = ui(cx);
    let e = ui.add(session(
        "live",
        mock.addr.port(),
        FtpMode::Plain,
        Some("prod"),
    ));
    let v = ui.open(&e);
    for _ in 0..2 {
        ui.click("ftp-plain-yes");
        assert!(ui.drawn("ftp-plain-yes"), "the first press only arms");
        ui.click("ftp-plain-yes");
        ui.wait(&v, "the password card", is_password);
        // Not connected: closes at once. Connected: names its host first (UI_SPEC §5), idle or not.
        let asks = |ui: &mut Ui| {
            ui.ws.read_with(ui.cx, |ws, cx| {
                let i = ws.ftp_tab_of(&e.id).unwrap();
                (ws.close_asks(&[i], cx), ws.close_sheet_text(&[i], cx))
            })
        };
        assert!(!asks(&mut ui).0);
        ui.type_password(PASS);
        ui.ready(&v);
        let (ask, sheet) = asks(&mut ui);
        assert!(ask && sheet.prod, "{sheet:?}");
        assert!(sheet.hosts[0].address.contains("tester@127.0.0.1"));
        v.update(ui.cx, |v, cx| {
            v.connection().clone().update(cx, |c, cx| c.ftp_connect(cx))
        });
        ui.wait(&v, "asked again", |c| c.ftp_ask() == Some(&FtpAsk::Plain));
    }
    // Opening the session again doesn't press anything for the user.
    ui.open(&e);
    assert!(ui.drawn("ftp-plain-yes"));
}

#[test]
fn an_untrusted_certificate_is_trusted_for_this_host_and_port_only() {
    in_profile(&format!("{HERE}certificate_child"));
}

/// R1 Q2: the certificate card before anything is sent (typed password included), the pin for exactly this address,
/// and the next connection asks nothing.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_untrusted_certificate_is_trusted_for_this_host_and_port_only"]
fn certificate_child(cx: &mut TestAppContext) {
    let (mock, fp) = tls_server();
    mock.add_file(b"/a.txt", b"a");
    let mut ui = ui(cx);
    let e = ui.add(session(
        "ftps",
        mock.addr.port(),
        FtpMode::ExplicitTls,
        None,
    ));
    let v = ui.open(&e);
    ui.type_password(PASS);
    ui.wait(
        &v,
        "the certificate card",
        |c| matches!(c.ftp_ask(), Some(FtpAsk::Certificate(i)) if i.sha256 == fp),
    );
    assert_eq!(mock.log(), ["AUTH TLS"], "no name, no password");
    ui.keys("enter");
    assert!(ui.drawn("ftp-cert-trust"), "no default button");
    // In a small window both answers are still there to press.
    ui.cx.simulate_resize(gpui::size(px(760.0), px(520.0)));
    ui.cx.run_until_parked();
    for id in ["ftp-cert-no", "ftp-cert-trust"] {
        let b = ui.cx.debug_bounds(id).expect("drawn");
        assert!(b.right() <= px(760.0), "{id}: {b:?}");
    }
    ui.cx.simulate_resize(gpui::size(px(1280.0), px(900.0)));
    ui.cx.run_until_parked();
    ui.click("ftp-cert-trust");
    ui.ready(&v);
    ui.listed(&v, "a.txt");
    let pins = std::fs::read_to_string(crate::rdp_view::pins_path().unwrap()).unwrap();
    assert!(
        pins.contains(&format!("{PIN_SCOPE} localhost:{}", mock.addr.port())),
        "{pins}"
    );
    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, cx| c.ftp_connect(cx))
    });
    ui.wait(&v, "the password again", is_password);
    let focus = v.read_with(ui.cx, |v, cx| v.focus_handle(cx));
    ui.cx.update(|window, cx| window.focus(&focus, cx));
    ui.type_password(PASS);
    ui.ready(&v);
    assert_in_no_file(PASS);
}

#[test]
fn a_changed_certificate_is_a_stop_without_a_way_to_accept_it() {
    in_profile(&format!("{HERE}changed_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_changed_certificate_is_a_stop_without_a_way_to_accept_it"]
fn changed_child(cx: &mut TestAppContext) {
    let (mock, _) = tls_server();
    let port = mock.addr.port();
    let mut ui = ui(cx);
    let pins = crate::rdp_view::pins_path().unwrap();
    std::fs::create_dir_all(pins.parent().unwrap()).unwrap();
    myxterm_tlstrust::pins::PinStore::open(&pins)
        .unwrap()
        .insert_new(
            PIN_SCOPE,
            "localhost",
            port,
            myxterm_tlstrust::CertPin([7; 32]),
        )
        .unwrap();
    let e = ui.add(session("ftps", port, FtpMode::ExplicitTls, None));
    let v = ui.open(&e);
    ui.type_password(PASS);
    ui.wait(
        &v,
        "the changed card",
        |c| matches!(c.ftp_ask(), Some(FtpAsk::Changed { pinned, .. }) if *pinned == [7; 32]),
    );
    assert_eq!(mock.log(), ["AUTH TLS"]);
    assert!(ui.drawn("ftp-changed-back") && !ui.drawn("ftp-cert-trust"));
    // Nothing accepts it: not Enter, not the engine call behind the other card's button.
    ui.keys("enter");
    v.update(ui.cx, |v, cx| {
        v.connection()
            .clone()
            .update(cx, |c, cx| c.ftp_trust([7; 32], cx))
    });
    assert!(ui.drawn("ftp-changed-back"));
    let text = std::fs::read_to_string(&pins).unwrap();
    assert!(text.contains("07"), "the old pin stays: {text}");
    ui.click("ftp-changed-back");
    assert!(ui.drawn("ftp-connect"));
}

#[test]
fn remember_assigns_the_credential_and_writes_no_password() {
    in_profile(&format!("{HERE}remember_child"));
}

/// Plain FTP: "Remember" needs "may be sent unencrypted" too; then the session gets the credential's id, and the
/// next connection signs in with it, saying it went out unencrypted.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by remember_assigns_the_credential_and_writes_no_password"]
fn remember_child(cx: &mut TestAppContext) {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts::default());
    let mut ui = ui(cx);
    let vault = vault();
    let e = ui.add(session("files", mock.addr.port(), FtpMode::Plain, None));
    let v = ui.open(&e);
    ui.with_vault(&v, &vault);
    ui.click("ftp-plain-yes");
    ui.cx.simulate_input(PASS);
    // Password -> Remember, Space ticks it; Sign in without the second box is refused on the card.
    ui.keys("tab space");
    ui.keys("shift-tab enter");
    assert!(
        ui.drawn("cmd-ftp-card") && mock.log().is_empty(),
        "{:?}",
        mock.log()
    );
    ui.keys("tab tab space");
    ui.keys("shift-tab shift-tab enter");
    ui.ready(&v);
    let saved = ui
        .ws
        .read_with(ui.cx, |ws, _| ws.entry_by_id(&e.id).cloned().unwrap());
    let id = saved.credential.expect("assigned");
    assert!(ui.sessions_file().contains(&id));
    assert_in_no_file(PASS);

    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, cx| c.ftp_connect(cx))
    });
    ui.ready(&v);
    v.read_with(ui.cx, |v, cx| {
        let c = v.connection().read(cx);
        assert!(
            c.ftp()
                .unwrap()
                .signed
                .as_ref()
                .unwrap()
                .unencrypted_credential
        );
        assert!(
            v.notice_text().is_some_and(|n| n.contains("unencrypted")),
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
    ui.click("ftp-plain-yes");
    ui.click("ftp-plain-yes");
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
    // The keyboard: nothing is selected, so Enter answers nothing.
    let focus = v.read_with(ui.cx, |v, _| v.card_focus_for_test());
    ui.cx.update(|window, cx| window.focus(&focus, cx));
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

#[test]
fn closing_an_ftp_tab_asks_only_while_work_runs() {
    in_profile(&format!("{HERE}close_child"));
}

/// Its connection ends with the tab, so a running transfer asks, with "confirm closing" off too; an idle one closes.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by closing_an_ftp_tab_asks_only_while_work_runs"]
fn close_child(cx: &mut TestAppContext) {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts {
        slow_retr: Some(Duration::from_millis(400)),
        ..Default::default()
    });
    mock.add_file(b"/big.bin", &vec![7u8; 64 * 1024 * 40]);
    let mut ui = ui(cx);
    let e = ui.add(session("files", mock.addr.port(), FtpMode::Plain, None));
    let v = ui.open(&e);
    ui.click("ftp-plain-yes");
    ui.type_password(PASS);
    ui.ready(&v);
    ui.ws.update(ui.cx, |ws, cx| {
        ws.confirm_close = false;
        let i = ws.ftp_tab_of(&e.id).unwrap();
        assert!(!ws.close_asks(&[i], cx), "idle: closes at once");
    });
    let to = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, cx| {
            c.download(
                vec![("/big.bin".into(), "big.bin".into(), 0)],
                to,
                myxterm_files::Mode::Copy,
                myxterm_files::ExistingFolder::KeepBoth,
                cx,
            )
        })
    });
    ui.wait(&v, "running", |c| !c.transfers.active.is_empty());
    ui.ws.update_in(ui.cx, |ws, window, cx| {
        let i = ws.ftp_tab_of(&e.id).unwrap();
        assert!(ws.close_asks(&[i], cx));
        ws.request_close(vec![i], window, cx);
        assert!(ws.pending_close.is_some() && ws.ftp_tab_of(&e.id).is_some());
        let s = ws.close_sheet_text(&[i], cx);
        assert!(s.tail.contains("stops part-way"), "{s:?}");
        assert_eq!(s.tail.matches("transfer").count(), 1, "named once: {s:?}");
        assert!(s.hosts[0].address.contains("tester@127.0.0.1"), "{s:?}");
    });
}

#[test]
fn background_ftp_events_leave_the_keyboard_where_it_is() {
    in_profile(&format!("{HERE}focus_child"));
}

/// The certificate question and a lost connection come from the network: the local panel keeps the keyboard, and so
/// does another tab. Opening many sessions connects none of them, and a saved workspace brings the tab back idle.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by background_ftp_events_leave_the_keyboard_where_it_is"]
fn focus_child(cx: &mut TestAppContext) {
    let (mock, _) = tls_server();
    let mut ui = ui(cx);
    let e = ui.add(session(
        "ftps",
        mock.addr.port(),
        FtpMode::ExplicitTls,
        None,
    ));
    let other = ui.add(session("other", 1, FtpMode::ExplicitTls, None));
    let v = ui.open(&e);
    ui.cx.simulate_input(PASS);
    ui.keys("enter");
    // At once, before the answer: to the local panel.
    let local = v.read_with(ui.cx, |v, _| v.local_focus_for_test());
    ui.cx.update(|window, cx| window.focus(&local, cx));
    ui.wait(&v, "the certificate card", |c| {
        matches!(c.ftp_ask(), Some(FtpAsk::Certificate(_)))
    });
    assert!(ui.cx.update(|window, _| local.is_focused(window)));

    let ids = vec![e.id.clone(), other.id.clone()];
    ui.ws
        .update_in(ui.cx, |ws, window, cx| ws.open_many(&ids, window, cx));
    ui.cx.run_until_parked();
    let (o, saved) = ui.ws.read_with(ui.cx, |ws, cx| {
        let i = ws.ftp_tab_of(&other.id).expect("a tab");
        let Tab::Commander(o) = &ws.tabs[i] else {
            unreachable!()
        };
        (
            o.clone(),
            ws.saved_tab_of(&ws.tabs[i], true, cx).expect("saved"),
        )
    });
    assert_eq!(saved.panes[0].session.as_deref(), Some(other.id.as_str()));
    assert!(matches!(ui.conn(&o), Conn::Asking(a) if matches!(*a, FtpAsk::Connect { .. })));
    let w = myxterm_sessions::workspaces::SavedWorkspace {
        tabs: vec![saved],
        ..Default::default()
    };
    ui.ws.update_in(ui.cx, |ws, window, cx| {
        let before = ws.tabs.len();
        ws.add_cold_tabs(&w, false, true, window, cx);
        assert_eq!(ws.tabs.len(), before + 1);
        let Some(Tab::Commander(v)) = ws.tabs.last() else {
            panic!("an FTP tab")
        };
        assert!(v.read(cx).ftp_idle(cx));
    });
}

#[test]
fn a_session_that_becomes_prod_stops_its_sign_in() {
    in_profile(&format!("{HERE}becomes_prod_child"));
}

/// The environment follows an edit at once; the target only from the next connection on.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_session_that_becomes_prod_stops_its_sign_in"]
fn becomes_prod_child(cx: &mut TestAppContext) {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts::default());
    let mut ui = ui(cx);
    let e = ui.add(session("files", mock.addr.port(), FtpMode::Plain, None));
    let v = ui.open(&e);
    ui.click("ftp-plain-yes");
    ui.type_password(PASS);
    ui.ready(&v);
    let port = mock.addr.port();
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
        assert!(v.is_prod() && v.title() == "renamed");
        assert_eq!(v.connection().read(cx).conn, Conn::Ready, "still connected");
        assert!(v.label().ends_with(&format!(":{port}")), "{}", v.label());
    });
    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, cx| c.ftp_connect(cx))
    });
    ui.cx.run_until_parked();
    v.read_with(ui.cx, |v, cx| {
        let c = v.connection().read(cx);
        assert_eq!(c.ftp_ask(), Some(&FtpAsk::Plain), "PROD: asked again");
        assert_eq!(c.ftp().unwrap().target.port, 1);
    });
}

#[test]
fn a_prod_delete_over_ftp_is_one_folder_and_two_presses() {
    in_profile(&format!("{HERE}prod_delete_child"));
}

/// The Commander's own card and PROD rule, and R1 Q6: never a folder together with other items.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_prod_delete_over_ftp_is_one_folder_and_two_presses"]
fn prod_delete_child(cx: &mut TestAppContext) {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts::default());
    mock.add_dir(b"/old");
    mock.add_file(b"/old/a.txt", b"a");
    mock.add_file(b"/keep.txt", b"k");
    let mut ui = ui(cx);
    let e = ui.add(session(
        "live",
        mock.addr.port(),
        FtpMode::Plain,
        Some("prod"),
    ));
    let v = ui.open(&e);
    ui.click("ftp-plain-yes");
    ui.click("ftp-plain-yes");
    ui.type_password(PASS);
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
    assert!(mock.is_dir(b"/old"), "no default on PROD");
    // To the last button (Delete): the first Enter arms, the second deletes.
    for _ in 0..actions {
        ui.keys("tab");
    }
    ui.keys("enter");
    ui.cx.run_until_parked();
    assert!(
        mock.is_dir(b"/old") && mock.file(b"/old/a.txt").is_some(),
        "armed only"
    );
    ui.keys("enter");
    let start = Instant::now();
    while mock.is_dir(b"/old") {
        assert!(start.elapsed() < Duration::from_secs(20), "deleted");
        ui.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(mock.file(b"/keep.txt").is_some());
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
    ui.click("ftp-plain-yes");
    ui.type_password(PASS);
    ui.ready(&v);
    ui.listed(&v, "a.txt");
    let file = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("a.txt");
    std::fs::write(&file, b"mine, longer").unwrap();
    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, cx| {
            assert!(c.ftp_caps().is_some_and(|c| !c.exact_mtime));
            c.upload(
                vec![file.clone()],
                "/".into(),
                myxterm_files::Mode::Copy,
                cx,
            )
        })
    });
    ui.wait(&v, "the question", |c| !c.transfers.conflicts.is_empty());
    let focus = v.read_with(ui.cx, |v, _| v.card_focus_for_test());
    ui.cx.update(|window, cx| window.focus(&focus, cx));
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
    ui.click("ftp-plain-yes");
    ui.click("ftp-plain-yes");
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
    assert!(ui.drawn("ftp-plain-yes"), "from the first question");
}

#[test]
fn a_credential_that_asks_first_is_sent_only_after_the_card() {
    in_profile(&format!("{HERE}confirm_child"));
}

/// Security review FTP_APP_R1 MUST-1: "Confirm before use" at every connection, with no default button; nothing is
/// sent before, and nothing signs in again by itself when the connection broke. S4: then the keyboard is on the card,
/// not on Reconnect.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_credential_that_asks_first_is_sent_only_after_the_card"]
fn confirm_child(cx: &mut TestAppContext) {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts::default());
    mock.add_file(b"/a.txt", b"a");
    let (port, open) = relay(mock.addr);
    let logins = |m: &ftp_mock::Mock| m.log().iter().filter(|l| l.starts_with("PASS")).count();
    let mut ui = ui(cx);
    let vault = vault();
    let id = {
        let mut c = myxterm_vault::Credential::new("guarded", myxterm_vault::Kind::Password);
        c.username = Some("tester".into());
        c.hosts = vec!["127.0.0.1".into()];
        c.allow_unencrypted = true;
        c.require_presence = true;
        let secret = myxterm_vault::Secret::from_slice(PASS.as_bytes());
        vault.lock().unwrap().add(c, &secret).unwrap()
    };
    let mut e = session("files", port, FtpMode::Plain, None);
    e.credential = Some(id);
    let e = ui.add(e);
    let v = ui.open(&e);
    ui.with_vault(&v, &vault);
    ui.click("ftp-plain-yes");
    let asks = |c: &FileConn| matches!(c.ftp_ask(), Some(FtpAsk::Confirm { label, .. }) if label == "guarded");
    ui.wait(&v, "the saved password is asked about", asks);
    std::thread::sleep(Duration::from_millis(200));
    ui.keys("enter");
    ui.wait(&v, "Enter presses nothing", asks);
    assert!(mock.log().is_empty(), "nothing was sent: {:?}", mock.log());
    ui.click("ftp-confirm-no");
    assert!(ui.drawn("ftp-connect") && mock.log().is_empty());

    ui.click("ftp-connect");
    ui.wait(&v, "asked again", asks);
    ui.click("ftp-confirm-yes");
    ui.ready(&v);
    ui.listed(&v, "a.txt");
    assert_eq!(logins(&mock), 1);
    assert!(!v.read_with(ui.cx, |v, cx| v.connection().read(cx).ftp_holds_login()));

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
    assert_eq!(logins(&mock), 1, "nothing signed in again");
    assert!(ui.drawn("cmd-reconnect"));
    // An Enter that was meant for the list.
    ui.keys("enter");
    assert!(matches!(ui.conn(&v), Conn::Unavailable(_)));
    ui.keys("tab enter");
    ui.wait(&v, "Reconnect asks like the first time", asks);
    assert_eq!(logins(&mock), 1);
}

#[test]
fn ticks_and_typed_passwords_end_with_their_question() {
    in_profile(&format!("{HERE}ticks_child"));
}

/// FTP_APP_R1 S5: a consent tick stays over a refused password, never over Cancel or another server. S6: a login that
/// works on a connection that then breaks leaves no typed password behind and no credential in the store.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by ticks_and_typed_passwords_end_with_their_question"]
fn ticks_child(cx: &mut TestAppContext) {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts {
        hang_up_at: Some("RNFR"),
        ..Default::default()
    });
    let mut ui = ui(cx);
    let vault = vault();
    let e = ui.add(session("files", mock.addr.port(), FtpMode::Plain, None));
    let v = ui.open(&e);
    ui.with_vault(&v, &vault);
    ui.click("ftp-plain-yes");
    let ticks = |ui: &mut Ui| v.read_with(ui.cx, |v, _| v.ftp_ticks_for_test());
    ui.cx.simulate_input("wrong");
    ui.keys("tab space tab space");
    assert_eq!(ticks(&mut ui), (true, true));
    ui.keys("shift-tab shift-tab enter");
    ui.wait(&v, "refused", |c| {
        matches!(c.ftp_ask(), Some(FtpAsk::Password { why: Some(_) }))
    });
    assert_eq!(ticks(&mut ui), (true, true), "the same question");

    ui.type_password(PASS);
    ui.wait(&v, "lost", |c| matches!(c.conn, Conn::Unavailable(_)));
    assert!(!v.read_with(ui.cx, |v, cx| v.connection().read(cx).ftp_holds_login()));
    assert!(vault.lock().unwrap().list().is_empty(), "nothing stored");
    let saved = ui
        .ws
        .read_with(ui.cx, |ws, _| ws.entry_by_id(&e.id).cloned().unwrap());
    assert_eq!(saved.credential, None);
    ui.click("cmd-reconnect");
    ui.wait(&v, "the password card", is_password);
    assert_eq!(ticks(&mut ui), (false, false));

    // Another host in the session while its card is ticked.
    ui.keys("tab space tab space");
    assert_eq!(ticks(&mut ui), (true, true));
    ui.ws.update(ui.cx, |ws, cx| {
        let mut n = saved.clone();
        n.host = "localhost".into();
        ws.store.as_mut().unwrap().update(n).expect("update");
        ws.rebind_open(cx);
        // Without a draw in between.
        v.update(cx, |v, cx| {
            v.connection().clone().update(cx, |c, cx| c.ftp_connect(cx))
        });
    });
    ui.cx.run_until_parked();
    ui.click("ftp-plain-yes");
    ui.wait(&v, "the other server's card", is_password);
    assert_eq!(ticks(&mut ui), (false, false));
}

#[test]
fn an_anonymous_session_signs_in_without_a_password() {
    in_profile(&format!("{HERE}anonymous_child"));
}

/// No password card, nothing of the user's is sent; then the Commander's own keys and cards: a completed download, a
/// rename, a move in both directions.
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
    ui.click("ftp-plain-yes");
    ui.ready(&v);
    ui.listed(&v, "a.txt");
    assert_eq!(&mock.log()[..2], ["USER anonymous", "PASS anonymous@"]);
    assert_eq!(
        v.read_with(ui.cx, |v, _| v.label().to_string()),
        format!("anonymous@127.0.0.1:{}", mock.addr.port())
    );
    v.update(ui.cx, |v, cx| v.go_local_for_test(&here, cx));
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
    focus(&mut ui, true);
    v.update(ui.cx, |v, _| v.mark_for_test(&["a.txt"]));
    ui.keys("f5 enter");
    until(&mut ui, "downloaded", &|| {
        std::fs::read(here.join("a.txt")).is_ok_and(|b| b == b"from the server")
    });
    ui.wait(&v, "in the history", |c| {
        c.transfers.active.is_empty() && c.transfers.history.len() == 1
    });
    assert!(mock.file(b"/a.txt").is_some(), "a copy leaves the source");

    v.update(ui.cx, |v, _| v.mark_for_test(&["m.txt"]));
    ui.keys("f6 enter");
    until(&mut ui, "moved here", &|| {
        std::fs::read(here.join("m.txt")).is_ok_and(|b| b == b"moves here")
            && mock.file(b"/m.txt").is_none()
    });

    v.update(ui.cx, |v, _| v.mark_local_for_test(&["up.txt"]));
    focus(&mut ui, false);
    ui.keys("f6 enter");
    until(&mut ui, "moved there", &|| {
        mock.file(b"/up.txt").is_some_and(|b| b == b"moves there") && !here.join("up.txt").exists()
    });

    ui.listed(&v, "up.txt");
    v.update(ui.cx, |v, _| v.cursor_for_test("up.txt"));
    focus(&mut ui, true);
    // The caret is before the extension.
    ui.keys("f2");
    ui.cx.simulate_input("-2");
    ui.keys("enter");
    until(&mut ui, "renamed", &|| {
        mock.file(b"/up-2.txt").is_some() && mock.file(b"/up.txt").is_none()
    });
    ui.listed(&v, "up-2.txt");
}

#[test]
fn the_session_editor_saves_ftp_and_the_open_tab_follows() {
    in_profile(&format!("{HERE}editor_child"));
}

/// The editor's own Save, and an edit reaches the open tab: PROD at once, host and port from the next connection on. The tab offers no way to edit a
/// server's file in place: the action does nothing there.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_session_editor_saves_ftp_and_the_open_tab_follows"]
fn editor_child(cx: &mut TestAppContext) {
    let mock = ftp_mock::Mock::spawn(ftp_mock::Opts {
        user: "anonymous",
        pass: "anonymous@",
        ..Default::default()
    });
    mock.add_file(b"/a.txt", b"a");
    let port = mock.addr.port().to_string();
    let mut ui = ui(cx);
    ui.ws.update_in(ui.cx, |ws, window, cx| {
        ws.open_editor(None, vec![], window, cx)
    });
    let editor = |ui: &mut Ui| {
        ui.ws
            .read_with(ui.cx, |ws, _| ws.editor.clone().expect("the editor"))
    };
    let ed = editor(&mut ui);
    ed.update(ui.cx, |ed, cx| {
        ed.save_ftp_for_test("127.0.0.1", &port, false, cx)
    });
    ui.cx.run_until_parked();
    let e = ui.ws.read_with(ui.cx, |ws, _| {
        assert!(ws.editor.is_none(), "saved and closed");
        let all = ws.store.as_ref().unwrap().entries();
        all.iter().find(|e| e.kind == Kind::Ftp).cloned().unwrap()
    });
    assert_eq!((e.host.as_str(), e.port), ("127.0.0.1", port.parse().ok()));
    assert!(e.ftp.anonymous && e.ftp.mode == FtpMode::Plain);
    assert!(ui.sessions_file().contains("version = 4"));

    let v = ui.open(&e);
    ui.click("ftp-plain-yes");
    ui.ready(&v);
    ui.listed(&v, "a.txt");
    v.update(ui.cx, |v, _| v.mark_for_test(&["a.txt"]));
    let sent = mock.log().len();
    ui.cx.dispatch_action(crate::EditInLocalEditor);
    ui.cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(mock.log().len(), sent, "no file was fetched to edit it");

    ui.ws.update_in(ui.cx, |ws, window, cx| {
        ws.open_editor(Some(e.id.clone()), vec![], window, cx)
    });
    let ed = editor(&mut ui);
    ed.update(ui.cx, |ed, cx| {
        ed.save_ftp_for_test("localhost", "1", true, cx)
    });
    ui.cx.run_until_parked();
    v.read_with(ui.cx, |v, cx| {
        assert!(v.is_prod());
        let c = v.connection().read(cx);
        assert_eq!(c.conn, Conn::Ready);
        assert_eq!(c.ftp().unwrap().target.host, "127.0.0.1");
    });
    v.update(ui.cx, |v, cx| {
        v.connection().clone().update(cx, |c, cx| c.ftp_connect(cx))
    });
    ui.cx.run_until_parked();
    v.read_with(ui.cx, |v, cx| {
        let c = v.connection().read(cx);
        assert_eq!(c.ftp_ask(), Some(&FtpAsk::Plain), "asked for the new place");
        let t = &c.ftp().unwrap().target;
        assert_eq!((t.host.as_str(), t.port), ("localhost", 1));
    });
}
