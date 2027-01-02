//! The database tab against a made-up server. Release-gate cases of UI_SPEC §5 for PROD.

use super::super::close_guard_ui_tests::live_tab;
use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use myxterm_db::fail::ServerError;
use myxterm_db::made_up::{Play, Rows, SECRET, serve};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const CHILD: &str = "workspace::db_view::tests::";

/// A way that ends at the made-up server. Its runtime runs only while [`pump`] waits, on the test's own thread.
struct Fake {
    rt: Mutex<tokio::runtime::Runtime>,
    play: Mutex<Play>,
    /// How often somebody connected.
    opened: Arc<AtomicUsize>,
    /// The connection's task is lost at once, as after a panic in it.
    lost: bool,
}

impl Fake {
    fn new(play: Play) -> Arc<Fake> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        Arc::new(Fake {
            rt: Mutex::new(rt),
            play: Mutex::new(play),
            opened: Arc::default(),
            lost: false,
        })
    }
    fn opened(&self) -> usize {
        self.opened.load(Ordering::SeqCst)
    }
    /// The statements that came, without the client's own questions.
    fn asked(&self) -> Vec<String> {
        let seen = self.play.lock().unwrap().seen.clone();
        let seen = seen.lock().unwrap();
        (seen.iter())
            .filter(|(t, _)| *t == b'P')
            .map(|(_, b)| String::from_utf8_lossy(b).trim_matches('\0').to_owned())
            .filter(|s| !s.contains("pg_") && !s.contains("rolsuper"))
            .collect()
    }
}

impl Way for Fake {
    fn stations(&self) -> Vec<Hop> {
        vec![Hop {
            user: "ops".into(),
            host: "web-1.example.test".into(),
            port: 22,
            key: "SHA256:made-up".into(),
        }]
    }
    fn opener(&self, host: String, port: u16) -> Opener {
        assert_eq!((host.as_str(), port), ("localhost", 5432));
        let (play, opened) = (self.play.lock().unwrap().clone(), self.opened.clone());
        Arc::new(move || {
            let (play, opened) = (play.clone(), opened.clone());
            Box::pin(async move {
                opened.fetch_add(1, Ordering::SeqCst);
                Ok(Box::new(serve(&play)) as Box<dyn myxterm_db::wire::Stream>)
            })
        })
    }
    fn start(&self, work: futures::future::BoxFuture<'static, ()>) {
        if !self.lost {
            drop(self.rt.lock().unwrap().spawn(work));
        }
    }
}

type Shown = (Entity<DbView>, Arc<Fake>);

/// A database tab in front, its form filled in.
fn tab(
    ws: &Entity<Workspace>,
    env: Option<&str>,
    way: Arc<Fake>,
    cx: &mut VisualTestContext,
) -> Shown {
    let (env, on) = (env.map(str::to_owned), way.clone());
    ws.update_in(cx, |ws, window, cx| {
        ws.open_database_on(None, env, on, window, cx)
    });
    let v = ws.read_with(cx, |ws, _| {
        let found = ws.tabs.iter().rev().find_map(|t| match t {
            Tab::Db(v) => Some(v.clone()),
            _ => None,
        });
        found.expect("the tab")
    });
    v.update(cx, |v, cx| {
        v.form.user.update(cx, |f, cx| f.set_text("app", cx));
        v.form.database.update(cx, |f, cx| f.set_text("orders", cx));
        let p = Zeroizing::new(SECRET.to_owned());
        v.form.password.update(cx, |f, cx| f.set_for_test(&p, cx));
    });
    pass(cx);
    (v, way)
}

/// Past the moment in which a key isn't taken.
fn pass(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(JUST_UP + Duration::from_millis(10));
    cx.run_until_parked();
}

fn pump((v, way): &Shown, cx: &mut VisualTestContext, done: impl Fn(&DbView) -> bool) {
    for _ in 0..400 {
        cx.run_until_parked();
        if v.read_with(cx, |v, _| done(v)) {
            return;
        }
        let rt = way.rt.lock().unwrap();
        rt.block_on(async { tokio::time::sleep(Duration::from_millis(5)).await });
    }
    let said = v.read_with(cx, |v, _| v.said.clone());
    panic!("it didn't come: {said:?}");
}

fn press(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(id).expect(id).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn signed_in(t: &Shown, cx: &mut VisualTestContext) {
    press("db-connect", cx);
    pump(t, cx, |v| {
        matches!(v.stage, Stage::Ready) && v.tree.asked.is_empty()
    });
}

fn type_in(t: &Shown, sql: &str, cx: &mut VisualTestContext) {
    t.0.update_in(cx, |v, window, cx| {
        v.set_query(sql, cx);
        window.focus(&v.lines[0].focus_handle(cx), cx);
    });
    cx.run_until_parked();
}

fn run_key(held: bool, cx: &mut VisualTestContext) {
    let keystroke = gpui::Keystroke::parse(crate::platform::key("cmd-enter", "ctrl-enter"))
        .expect("a keystroke");
    cx.simulate_event(KeyDownEvent {
        keystroke,
        is_held: held,
        prefer_character_input: false,
    });
    cx.run_until_parked();
}

fn said(v: &Entity<DbView>, cx: &VisualTestContext) -> String {
    v.read_with(cx, |v, _| {
        v.said.as_ref().map_or(String::new(), |s| s.1.clone())
    })
}

#[test]
fn it_connects_by_a_press_and_shows_rows() {
    in_profile(&format!("{CHILD}rows_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by it_connects_by_a_press_and_shows_rows"]
fn rows_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 1);
    let t = tab(&ws, None, Fake::new(Play::default()), cx);
    let (v, way) = (t.0.clone(), t.1.clone());
    pass(cx);
    assert_eq!(way.opened(), 0, "nothing connects by itself");
    assert!(
        cx.debug_bounds("db-strip").is_none(),
        "nobody has said who it is"
    );
    signed_in(&t, cx);
    assert_eq!(way.opened(), 1);
    assert!(cx.debug_bounds("db-strip").is_some());
    let title = v.read_with(cx, |v, _| v.title());
    assert_eq!(title, "ops@web-1.example.test \u{203a} orders @ localhost");
    // The password isn't kept.
    v.read_with(cx, |v, _| assert!(v.password.is_none()));

    // The tree: a table opens, and a double click puts its statement in the field without running it.
    let names = |cx: &VisualTestContext| -> Vec<String> {
        v.read_with(cx, |v, _| {
            v.tree.lines.iter().map(|l| l.name.clone()).collect()
        })
    };
    assert_eq!(names(cx), ["public", "pg_catalog"]);
    press("db-twig-open-0", cx);
    pump(&t, cx, |v| v.tree.lines.len() == 4);
    assert_eq!(names(cx), ["public", "orders", "recent", "pg_catalog"]);
    cx.simulate_keystrokes("down right");
    pump(&t, cx, |v| {
        v.tree.asked.is_empty() && v.tree.lines.len() == 7
    });
    let more = v.read_with(cx, |v, _| v.tree.lines[2].more.clone());
    assert_eq!(more, "integer \u{b7} key");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sql = v.read_with(cx, |v, cx| v.query(cx));
    assert_eq!(sql, "SELECT * FROM \"public\".\"orders\"");
    assert_eq!(way.asked(), Vec::<String>::new());

    // The keyboard is in the field: the keys run it.
    run_key(false, cx);
    pump(&t, cx, |v| v.running.is_none() && v.table.is_some());
    assert_eq!(way.asked(), [sql]);
    v.read_with(cx, |v, _| {
        let t = v.table.as_ref().expect("rows");
        assert_eq!(t.rows.len(), 3);
        assert!(t.rows[1][1].is_none(), "NULL");
        assert_eq!(&*t.rows[0][1].as_ref().expect("a value").text, "");
    });
    // Empty text and NULL say what they are.
    let below = |cx: &mut VisualTestContext| cx.debug_bounds("db-value").is_some();
    press("db-cell-1-1", cx);
    assert!(below(cx));
    assert_eq!(
        v.read_with(cx, |v, _| v.table.as_ref().map(|t| t.at)),
        Some((1, 1))
    );
    cx.simulate_keystrokes("up left");
    assert_eq!(
        v.read_with(cx, |v, _| v.table.as_ref().map(|t| t.at)),
        Some((0, 0))
    );

    press("db-copy", cx);
    cx.run_until_parked();
    let copied = cx
        .read_from_clipboard()
        .and_then(|c| c.text())
        .expect("copied");
    assert_eq!(copied.lines().count(), 4, "{copied}");
    assert_eq!(said(&v, cx), "3 rows copied.");

    // Refused before it is sent.
    type_in(&t, "commit", cx);
    press("db-run", cx);
    assert!(said(&v, cx).contains("BEGIN"), "{}", said(&v, cx));
    type_in(&t, "PREPARE TRANSACTION 'x'", cx);
    press("db-run", cx);
    assert!(said(&v, cx).contains("PREPARE"), "{}", said(&v, cx));
    assert_eq!(way.asked().len(), 1);
}

#[test]
fn prod_is_marked_and_a_held_or_early_key_runs_nothing() {
    in_profile(&format!("{CHILD}prod_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by prod_is_marked_and_a_held_or_early_key_runs_nothing"]
fn prod_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 1);
    let powers = Play {
        powers: &["superuser"],
        ..Play::default()
    };
    let t = tab(&ws, Some("prod"), Fake::new(powers), cx);
    let (v, way) = (t.0.clone(), t.1.clone());
    signed_in(&t, cx);
    ws.read_with(cx, |ws, cx| {
        let i = ws.tabs.len() - 1;
        assert_eq!(ws.tab_env(&ws.tabs[i], cx).as_deref(), Some("prod"));
        assert_eq!(
            ws.tab_title(&ws.tabs[i], cx),
            "PROD \u{b7} ops@web-1.example.test \u{203a} orders @ localhost"
        );
    });
    v.read_with(cx, |v, _| {
        assert_eq!(v.welcome.as_ref().expect("in").powers, ["superuser"]);
        assert!(v.about_for_test().iter().any(|a| a.contains("superuser")));
    });
    type_in(&t, "SELECT 1", cx);

    // A key that was on its way when the tab came to the front.
    ws.update_in(cx, |ws, window, cx| {
        let i = ws.tabs.len() - 1;
        ws.activate(i, window, cx);
    });
    run_key(false, cx);
    assert_eq!(way.asked().len(), 0);
    // Held.
    pass(cx);
    run_key(true, cx);
    run_key(true, cx);
    assert_eq!(way.asked().len(), 0);
    assert!(v.read_with(cx, |v, _| v.running.is_none()));
}

#[test]
fn the_users_word_and_the_session_make_it_prod() {
    in_profile(&format!("{CHILD}live_env_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_users_word_and_the_session_make_it_prod"]
fn live_env_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    // Opened on a session's terminal that becomes PROD afterwards.
    let id = ws.update_in(cx, |ws, _, cx| {
        live_tab(ws, "one", Some("lab"), cx);
        ws.store.as_ref().expect("store").entries()[0].id.clone()
    });
    let way = Fake::new(Play::default());
    ws.update_in(cx, |ws, window, cx| {
        ws.open_database_on(Some(id), Some("lab".into()), way, window, cx)
    });
    let env = |cx: &VisualTestContext| {
        ws.read_with(cx, |ws, cx| {
            let t = ws.tabs.last().expect("tab");
            let Tab::Db(v) = t else { panic!("the tab") };
            (ws.tab_env(t, cx), v.read(cx).environment(cx))
        })
    };
    let lab = Some("lab".to_owned());
    assert_eq!(env(cx), (lab.clone(), lab.clone()));
    let v = ws.read_with(cx, |ws, _| match ws.tabs.last() {
        Some(Tab::Db(v)) => v.clone(),
        _ => panic!("the tab"),
    });
    v.update(cx, |v, _| v.form.prod = true);
    assert_eq!(env(cx).0.as_deref(), Some("prod"));
    v.update(cx, |v, _| v.form.prod = false);
    assert_eq!(env(cx), (lab.clone(), lab));
    ws.update(cx, |ws, _| {
        let store = ws.store.as_mut().expect("store");
        let mut e = store.entries()[0].clone();
        e.environment = Some("prod".into());
        store.update(e).expect("update");
    });
    let (tab, own) = env(cx);
    assert_eq!(
        (tab.as_deref(), own.as_deref()),
        (Some("prod"), Some("prod"))
    );
}

#[test]
fn a_statement_can_be_stopped_and_a_lost_connection_keeps_the_rows() {
    in_profile(&format!("{CHILD}stop_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_statement_can_be_stopped_and_a_lost_connection_keeps_the_rows"]
fn stop_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 1);
    let hang = Play {
        rows: Rows::Hang,
        ..Play::default()
    };
    let cancels = hang.cancels.clone();
    let t = tab(&ws, None, Fake::new(hang), cx);
    let v = t.0.clone();
    signed_in(&t, cx);
    // (What asks for something with "pg_" doesn't count as the user's in `asked`.)
    type_in(&t, "SELECT slow()", cx);
    press("db-run", cx);
    assert!(cx.debug_bounds("db-run").is_none());
    // At once: it never gets to the server.
    press("db-stop", cx);
    pump(&t, cx, |v| v.running.is_none());
    assert_eq!((cancels.load(Ordering::SeqCst), t.1.asked().len()), (0, 0));
    assert!(said(&v, cx).starts_with("Stopped"), "{}", said(&v, cx));
    // While it runs there.
    press("db-run", cx);
    let way = t.1.clone();
    pump(&t, cx, move |_| way.asked().len() == 1);
    press("db-stop", cx);
    pump(&t, cx, |v| v.running.is_none());
    assert_eq!(cancels.load(Ordering::SeqCst), 1);
    assert!(said(&v, cx).starts_with("Stopped"), "{}", said(&v, cx));

    // The connection goes while a statement runs, over rows that are there.
    v.update(cx, |v, cx| {
        v.table = Some(Table {
            run: 7,
            columns: Vec::new(),
            rows: Arc::default(),
            widths: Vec::new(),
            end: End::More,
            closed: false,
            at: (0, 0),
            x: 0.0,
        });
        let why = Some(Fail::Lost(std::io::ErrorKind::NotConnected));
        v.event(
            Event::Ended {
                why,
                running: Some(8),
            },
            cx,
        );
    });
    cx.run_until_parked();
    v.read_with(cx, |v, _| {
        assert!(matches!(v.stage, Stage::Ended));
        assert!(v.table.as_ref().is_some_and(|t| t.closed));
        assert!(v.line.is_none());
    });
    let s = said(&v, cx);
    assert!(
        s.contains("Open the database again") && s.contains("still be running"),
        "{s}"
    );
    assert!(
        cx.debug_bounds("db-strip").is_some(),
        "it still says what it was"
    );
    // By hand only.
    let opened = t.1.opened();
    pass(cx);
    assert_eq!(t.1.opened(), opened);
}

#[test]
fn a_lost_task_costs_its_own_tab_only() {
    in_profile(&format!("{CHILD}lost_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_lost_task_costs_its_own_tab_only"]
fn lost_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 1);
    let mut way = Fake::new(Play::default());
    Arc::get_mut(&mut way).expect("alone").lost = true;
    let t = tab(&ws, None, way, cx);
    press("db-connect", cx);
    pump(&t, cx, |v| matches!(v.stage, Stage::Form));
    assert!(said(&t.0, cx).contains("unexpectedly"));
    // The password isn't there for a second try by itself.
    t.0.read_with(cx, |v, _| assert!(v.password.is_none()));
}

#[test]
fn an_unknown_certificate_waits_for_a_person() {
    in_profile(&format!("{CHILD}certificate_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_unknown_certificate_waits_for_a_person"]
fn certificate_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 1);
    let t = tab(&ws, Some("prod"), Fake::new(Play::default()), cx);
    let v = t.0.clone();
    let info = CertInfo {
        subject: "CN=db.example.test".into(),
        issuer: "CN=db.example.test".into(),
        sans: Vec::new(),
        not_before: None,
        not_after: None,
        sha256: [7; 32],
        error: "unknown issuer".into(),
    };
    let pin = CertPin(info.sha256);
    let place = v.update(cx, |v, cx| {
        let goal = v.typed_goal(cx).expect("a goal");
        let place = v.place(&goal.host, goal.port).pin_scope();
        v.goal = Some(goal);
        v.stage = Stage::Connecting;
        v.password = Some(Zeroizing::new(SECRET.to_owned()));
        let why = Some(Fail::Certificate(Box::new(CertFailure::Untrusted(info))));
        v.event(Event::Ended { why, running: None }, cx);
        place
    });
    cx.run_until_parked();
    let looked = || {
        let store = PinStore::open(&pins_path().expect("a folder")).expect("readable");
        store.lookup(&place, "localhost", 5432)
    };
    assert_eq!(looked(), Lookup::Unpinned);
    // Enter does nothing here, and PROD needs two presses.
    cx.simulate_keystrokes("enter");
    press("db-cert-trust", cx);
    assert_eq!((looked(), t.1.opened()), (Lookup::Unpinned, 0));
    press("db-cert-trust", cx);
    pump(&t, cx, |v| matches!(v.stage, Stage::Ready));
    assert_eq!(looked(), Lookup::Pinned(pin));
    // For this way only.
    let store = PinStore::open(&pins_path().expect("a folder")).expect("readable");
    assert_eq!(store.lookup("", "localhost", 5432), Lookup::Unpinned);
}

#[test]
fn the_field_takes_lines_and_never_runs_a_paste() {
    in_profile(&format!("{CHILD}field_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_field_takes_lines_and_never_runs_a_paste"]
fn field_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 1);
    let t = tab(&ws, None, Fake::new(Play::default()), cx);
    let (v, way) = (t.0.clone(), t.1.clone());
    cx.update(|_, cx| crate::text_input::bind_keys(cx));
    signed_in(&t, cx);
    let query = |cx: &VisualTestContext| v.read_with(cx, |v, cx| v.query(cx));
    type_in(&t, "", cx);
    cx.simulate_input("SELECT");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("1");
    assert_eq!(query(cx), "SELECT\n1");
    cx.simulate_keystrokes("backspace backspace");
    cx.run_until_parked();
    assert_eq!(query(cx), "SELECT");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
        " a,\n b\r\nFROM t\n".into(),
    ));
    cx.simulate_keystrokes(crate::platform::key("cmd-v", "ctrl-v"));
    cx.run_until_parked();
    assert_eq!(query(cx), "SELECT a,\n b\nFROM t");
    assert_eq!(way.asked().len(), 0);

    run_key(false, cx);
    pump(&t, cx, |v| v.running.is_none() && v.table.is_some());
    type_in(&t, "SELECT 2", cx);
    cx.simulate_keystrokes("alt-up");
    assert_eq!(query(cx), "SELECT a,\n b\nFROM t");
    cx.simulate_keystrokes("alt-down");
    assert_eq!(query(cx), "SELECT 2");
    assert_eq!(way.asked().len(), 1);
}

#[test]
fn the_command_needs_an_ssh_tab() {
    in_profile(&format!("{CHILD}command_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_command_needs_an_ssh_tab"]
fn command_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 1);
    let n = ws.read_with(cx, |ws, _| ws.tabs.len());
    cx.dispatch_action(crate::HostDatabase);
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.tabs.len(), n);
        assert!(ws.banner.as_ref().is_some_and(|b| b.contains("SSH")));
    });
}

/// Every text that a person may see holds the server's words as they are and nothing that changes its meaning.
#[gpui::test]
fn the_servers_words_are_marked_as_its_own(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let way = Fake::new(Play::default());
        let v = cx.new(|cx| DbView::new(gpui::WeakEntity::new_invalid(), None, None, way, cx));
        let evil = ServerError {
            severity: "ERROR".into(),
            code: "42P01".into(),
            message: "no\u{202e}table\u{1b}[31m".into(),
            detail: String::new(),
            hint: String::new(),
            position: Some(3),
        };
        let s = v.read(cx).words(&Fail::Server(Box::new(evil)));
        assert!(s.starts_with("The database says:"), "{s}");
        assert!(!s.contains('\u{202e}') && !s.contains('\u{1b}'), "{s}");
    });
}
