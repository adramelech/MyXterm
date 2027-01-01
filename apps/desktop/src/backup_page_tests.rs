//! Tests of `backup_page.rs`. Those with a window run in a throw-away profile (`in_profile`).

use super::super::close_guard_ui_tests::live_tab;
use super::super::hosts_ui_tests::{in_profile, in_profile_with, open};
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use std::sync::atomic::{AtomicUsize, Ordering};

/// How often MyXterm would have started again.
pub(super) static RESTARTS: AtomicUsize = AtomicUsize::new(0);

const T0: u64 = 1_800_000_000;

fn data() -> PathBuf {
    let d = myxterm_sessions::data_dir().expect("data dir");
    let own = PathBuf::from(std::env::var_os("MYXTERM_TEST_PROFILE").expect("run by in_profile"));
    assert!(d.starts_with(own), "not the throw-away profile: {d:?}");
    d
}

fn hist() -> History {
    let _ = data();
    history().expect("a history in the test profile")
}

fn reasons() -> Vec<Reason> {
    let (items, damaged) = hist().list(&[]).expect("list");
    assert_eq!(damaged, 0);
    items.iter().map(|i| i.reason).collect()
}

fn click(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("{id} is drawn"));
    cx.simulate_click(at.center(), Modifiers::none());
    cx.run_until_parked();
}

fn answer(ws: &Entity<Workspace>, a: sidebar_tree::Stop, cx: &mut VisualTestContext) {
    ws.update_in(cx, |ws, window, cx| ws.close_confirm(a, window, cx));
    cx.run_until_parked();
}

fn page(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update_in(cx, |ws, window, cx| {
        ws.open_settings(window, cx);
        ws.show_settings_section("Backups", cx);
    });
    cx.run_until_parked();
}

/// GPUI's test window draws no frame by itself.
fn first_frame(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, cx| ws.backups_first_frame(cx));
    cx.run_until_parked();
}

fn names(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    ws.read_with(cx, |ws, _| {
        ws.store.as_ref().expect("store").entries().len()
    })
}

fn snap(sessions: &str, more: &[(&str, &str)]) -> Snapshot {
    let d = tempfile::tempdir().expect("temp");
    std::fs::write(d.path().join("sessions.toml"), sessions).expect("write");
    for (f, t) in more {
        std::fs::write(d.path().join(f), t).expect("write");
    }
    Snapshot::take(d.path(), "0", Reason::Manual, T0).expect("snapshot")
}

#[test]
fn only_a_quit_that_was_asked_for_starts_again() {
    let mut r = Restart::No;
    r.go();
    assert!(!r.going(), "an ordinary quit stays a quit");
    r = Restart::Asked;
    assert!(!r.going(), "nothing starts while the guard still asks");
    r.go();
    assert!(r.going());
}

#[test]
fn the_contents_are_said_in_words() {
    let c = Contents {
        sessions: Some(12),
        tunnels: Some(1),
        workspaces: Some(0),
        settings: true,
        ..Contents::default()
    };
    assert_eq!(
        contents_text(&c),
        "12 sessions, 1 tunnel, 0 workspaces, settings"
    );
}

#[test]
fn the_card_says_what_goes_what_stays_and_when() {
    let s = snap("[[session]]\nname = \"a\"\n", &[]);
    let c = restore_card(&s, false, false, 0);
    assert_eq!(c.at, sidebar_tree::Stop::Cancel, "Cancel has the keyboard");
    assert_eq!(c.title, format!("Restore the backup of {}?", when(T0)));
    let text = c.lines.join("\n");
    for part in [
        "In it: 1 session.",
        "Saved passwords, keys, known host keys and what AI agents may do stay",
        "when MyXterm starts next",
        "The state before it is kept",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("trust") && !text.contains("PROD"));

    let c = restore_card(&s, true, true, 2);
    let text = c.lines.join("\n");
    assert!(text.contains("Restore only a file you trust"), "{text}");
    assert!(text.contains("login of their folder isn't taken"), "{text}");
    assert!(text.contains("2 sessions that are PROD now lose"), "{text}");
    assert_eq!(c.prod, 2, "drawn as a PROD question");
}

/// SESS-002: that a folder's login may go to a host is said on this computer. A file brings no such yes with it, whatever
/// it says about where it is from; the rest of it stays.
#[test]
fn a_file_brings_no_agreement_about_a_folders_login() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("sessions.toml");
    let mut store = myxterm_sessions::Store::load(&path).expect("store");
    let mut e = myxterm_sessions::entry("db", "192.0.2.1", None, None);
    (e.folder, e.notes) = (vec!["Lab".into()], Some("rack 4".into()));
    let id = store.add(e).expect("add");
    let sign_in = Some(myxterm_sessions::FolderSignIn {
        with: Some(myxterm_sessions::SignInWith::Login("c-1".into())),
        root: None,
    });
    let set = myxterm_sessions::Op::SetFolderSignIn {
        path: vec!["Lab".into()],
        sign_in,
    };
    store.apply(set).expect("set");
    let offers = vec![store.offer(&id).expect("waits")];
    let agree = myxterm_sessions::Op::Agree {
        offers,
        prod: false,
    };
    store.apply(agree).expect("agree");
    assert!(store.get(&id).expect("entry").agreed.is_some());
    let text = std::fs::read_to_string(&path).expect("file");
    let read = |s: &Snapshot| {
        let text = s.text("sessions.toml").expect("sessions");
        let mut all = myxterm_sessions::sessions_in(text).expect("readable");
        assert!(myxterm_sessions::has_folder_sign_in(text));
        all.remove(0)
    };
    let (s, asks_again) = from_elsewhere(snap(&text, &[]));
    let e = read(&s);
    assert!(asks_again && e.agreed.is_none());
    assert_eq!((e.id.as_str(), e.notes.as_deref()), (&*id, Some("rack 4")));
    // It is still a backup that can be written and read.
    let again = Snapshot::parse(&s.to_bytes().expect("bytes")).expect("whole");
    assert!(read(&again).agreed.is_none());
    // This computer's own history keeps it: it isn't changed on its way.
    assert!(read(&snap(&text, &[])).agreed.is_some());
    // Nothing to take away, and nothing that can be read: as it was.
    let plain = "[[session]]\nname = \"a\"\n";
    let (s, asks_again) = from_elsewhere(snap(plain, &[]));
    assert_eq!((s.text("sessions.toml"), asks_again), (Some(plain), false));
    assert_eq!(myxterm_sessions::without_agreements("session = 3"), None);
    assert_eq!(myxterm_sessions::without_agreements("not a file"), None);
}

#[test]
fn sessions_that_would_lose_the_prod_guards_are_counted() {
    let entry = |id: &str, env: &str| Entry {
        id: id.into(),
        environment: Some(env.into()),
        ..myxterm_sessions::entry(id, "192.0.2.1", None, None)
    };
    let now = [
        entry("s-1", "prod"),
        entry("s-2", "prod"),
        entry("s-3", "lab"),
    ];
    let body = |env: &str| {
        format!(
            "[[session]]\nid = \"s-1\"\nname = \"a\"\nhost = \"h\"\nenvironment = \"{env}\"\n\
             [[session]]\nid = \"s-3\"\nname = \"c\"\nhost = \"h\"\n"
        )
    };
    assert_eq!(prod_lost(&now, &snap(&body("prod"), &[])), 0);
    assert_eq!(prod_lost(&now, &snap(&body("lab"), &[])), 1);
    // Its own labels count: they come back with it.
    let label =
        "version = 1\n[[label]]\nname = \"DR\"\ncolour = \"blue\"\nproduction_like = true\n";
    let with = snap(&body("DR"), &[("environments.toml", label)]);
    assert!(
        EnvLabels::from_toml(label).is_ok(),
        "the label file is right"
    );
    assert_eq!(prod_lost(&now, &with), 0);
    assert_eq!(prod_lost(&now, &snap(&body("DR"), &[])), 1);
}

#[test]
fn a_restore_comes_before_every_settings_file_and_after_the_hand_over() {
    let main = include_str!("main.rs");
    let at = |s: &str| main.find(s).unwrap_or_else(|| panic!("{s}"));
    let restore = at("\n    restore_backup(data.as_deref());");
    assert!(at("handover::begin(") < restore);
    assert!(restore < at("lang::install_at_start()"));
    assert!(restore < at("app_settings::saved_ui_scale()"));
}

#[test]
fn without_a_profile_of_its_own_a_test_has_no_history() {
    if std::env::var_os("MYXTERM_TEST_PROFILE").is_none() {
        assert!(history().is_none());
    }
}

#[test]
fn a_backup_is_made_restored_and_cancelled_on_the_page() {
    in_profile("workspace::backup_page::tests::page_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_backup_is_made_restored_and_cancelled_on_the_page"]
fn page_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 3);
    page(&ws, cx);
    assert!(cx.debug_bounds("backup-restore-0").is_none(), "empty");
    click("backup-now", cx);
    assert_eq!(reasons(), [Reason::Manual]);
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.backups.notice, Some(("Backed up.".into(), false)));
        assert!(ws.backups_status().starts_with("Newest: "));
    });
    click("backup-now", cx);
    ws.read_with(cx, |ws, _| {
        let said = ws.backups.notice.as_ref().expect("said");
        assert!(said.0.contains("Nothing has changed"), "{said:?}");
    });

    click("backup-restore-0", cx);
    ws.read_with(cx, |ws, _| {
        let c = ws.tree.confirm.as_ref().expect("asks first");
        assert_eq!(c.at, sidebar_tree::Stop::Cancel);
    });
    answer(&ws, sidebar_tree::Stop::Cancel, cx);
    assert!(!hist().staged(), "Cancel prepares nothing");

    click("backup-restore-0", cx);
    let before = std::fs::read(data().join("sessions.toml")).expect("sessions");
    answer(&ws, sidebar_tree::Stop::Confirm, cx);
    assert!(hist().staged());
    assert_eq!(
        std::fs::read(data().join("sessions.toml")).expect("sessions"),
        before,
        "nothing is replaced while MyXterm runs"
    );
    assert!(cx.debug_bounds("backup-waiting").is_some());
    click("backup-cancel", cx);
    assert!(!hist().staged());
    assert!(cx.debug_bounds("backup-waiting").is_none());
}

#[test]
fn restart_now_goes_through_the_quit_guard() {
    in_profile("workspace::backup_page::tests::restart_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by restart_now_goes_through_the_quit_guard"]
fn restart_child(cx: &mut TestAppContext) {
    use super::super::quit_tests::QUITS;
    let (ws, cx) = open(cx, 1);
    ws.update(cx, |ws, cx| live_tab(ws, "prod-a", Some("prod"), cx));
    let h = hist();
    h.snapshot(Reason::Manual, T0).expect("snapshot");
    let (items, _) = h.list(&[]).expect("list");
    h.stage(&Snapshot::read(&items[0].path).expect("read"))
        .expect("stage");
    page(&ws, cx);
    let restart = |cx: &mut VisualTestContext| click("backup-restart", cx);
    let state = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.backups.restart);

    restart(cx);
    assert!(
        ws.read_with(cx, |ws, _| ws.pending_quit),
        "asks: a live session"
    );
    assert_eq!(
        (state(cx), QUITS.load(Ordering::SeqCst)),
        (Restart::Asked, 0)
    );
    ws.update(cx, |ws, cx| {
        ws.drop_pending_close();
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(state(cx), Restart::No, "a cancelled restart is forgotten");

    // So an ordinary quit later doesn't start MyXterm again.
    ws.update_in(cx, |ws, window, cx| {
        assert!(!ws.request_quit(window, cx));
        ws.confirm_pending(window, cx);
    });
    cx.run_until_parked();
    assert_eq!((state(cx), QUITS.load(Ordering::SeqCst)), (Restart::No, 1));

    restart(cx);
    ws.update_in(cx, |ws, window, cx| ws.confirm_pending(window, cx));
    cx.run_until_parked();
    assert_eq!(
        (state(cx), QUITS.load(Ordering::SeqCst)),
        (Restart::Going, 2)
    );
    assert_eq!(
        RESTARTS.load(Ordering::SeqCst),
        0,
        "only after the work of the end"
    );
    cx.cx.update(|app| app.shutdown());
    // One new copy in every edition; the App Store edition's was up before the end (review MAS code R1, H7).
    let store = usize::from(crate::edition::STORE);
    let before = super::super::quit_tests::RELAUNCHES.load(Ordering::SeqCst);
    assert_eq!(
        (RESTARTS.load(Ordering::SeqCst), before),
        (1 - store, store)
    );
}

#[test]
fn unreadable_sessions_offer_the_newest_backup() {
    in_profile("workspace::backup_page::tests::damaged_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by unreadable_sessions_offer_the_newest_backup"]
fn damaged_child(cx: &mut TestAppContext) {
    super::super::hosts_ui_tests::profile(2);
    let h = hist();
    h.snapshot(Reason::Automatic, T0).expect("snapshot");
    let file = data().join("sessions.toml");
    std::fs::write(&file, "[[session").expect("damage");
    let (ws, cx) = cx.add_window_view(Workspace::new);
    cx.simulate_resize(gpui::size(px(1024.0), px(700.0)));
    first_frame(&ws, cx);
    ws.read_with(cx, |ws, _| {
        assert!(ws.store.is_none());
        let said = ws.banner.clone().expect("the error is still said");
        assert!(said.contains("couldn't be read"), "{said}");
    });
    cx.executor().advance_clock(AFTER_START * 2);
    cx.run_until_parked();
    assert_eq!(
        reasons(),
        [Reason::Automatic],
        "no backup of the damaged state"
    );

    click("rescue-restore", cx);
    answer(&ws, sidebar_tree::Stop::Confirm, cx);
    assert!(cx.debug_bounds("rescue-restart").is_some());
    assert_eq!(
        std::fs::read(&file).expect("file"),
        b"[[session",
        "untouched until the next start"
    );
    let (held, done) = h.start(T0 + 9, Duration::ZERO);
    assert!(matches!(done, Start::Restored(_)), "{done:?}");
    assert_eq!(Store::load(&file).expect("loads").entries().len(), 2);
    drop(held);
}

#[test]
fn missing_sessions_offer_the_newest_backup() {
    in_profile("workspace::backup_page::tests::missing_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by missing_sessions_offer_the_newest_backup"]
fn missing_child(cx: &mut TestAppContext) {
    super::super::hosts_ui_tests::profile(2);
    hist().snapshot(Reason::Automatic, T0).expect("snapshot");
    std::fs::remove_file(data().join("sessions.toml")).expect("remove");
    // With its `.bak` beside it, a missing file is an error like a damaged one.
    let _ = std::fs::remove_file(data().join("sessions.toml.bak"));
    std::fs::write(data().join("settings.toml"), "").expect("another state");
    let (ws, cx) = cx.add_window_view(Workspace::new);
    cx.simulate_resize(gpui::size(px(1024.0), px(700.0)));
    first_frame(&ws, cx);
    assert!(cx.debug_bounds("rescue-restore").is_some());
    cx.executor().advance_clock(AFTER_START * 2);
    cx.run_until_parked();
    assert_eq!(reasons().len(), 1, "no backup of a state without sessions");
    click("rescue-close", cx);
    assert!(cx.debug_bounds("rescue-bar").is_none());
    assert_eq!(names(&ws, cx), 0);
}

#[test]
fn a_fresh_profile_offers_nothing() {
    in_profile("workspace::backup_page::tests::fresh_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_fresh_profile_offers_nothing"]
fn fresh_child(cx: &mut TestAppContext) {
    let (ws, cx) = cx.add_window_view(Workspace::new);
    cx.simulate_resize(gpui::size(px(1024.0), px(700.0)));
    first_frame(&ws, cx);
    assert!(cx.debug_bounds("rescue-bar").is_none());
}

#[test]
fn snapshots_come_after_the_start_and_then_at_most_every_half_hour() {
    in_profile("workspace::backup_page::tests::automatic_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by snapshots_come_after_the_start_and_then_at_most_every_half_hour"]
fn automatic_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    let pass = |d: Duration, cx: &mut VisualTestContext| {
        cx.executor().advance_clock(d);
        cx.run_until_parked();
    };
    let add = |n: &str, cx: &mut VisualTestContext| {
        ws.update(cx, |ws, cx| {
            let e = myxterm_sessions::entry(n, "192.0.2.7", None, None);
            ws.store.as_mut().expect("store").add(e).expect("add");
            cx.notify();
        });
        cx.run_until_parked();
    };
    first_frame(&ws, cx);
    assert_eq!(reasons(), [], "not while the window comes up");
    pass(AFTER_START, cx);
    assert_eq!(reasons(), [Reason::Automatic]);

    add("one", cx);
    pass(EVERY / 2, cx);
    add("two", cx);
    assert_eq!(reasons().len(), 1, "one timer, from the first change");
    pass(EVERY / 2, cx);
    let (items, _) = hist().list(&[]).expect("list");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].contents.sessions, Some(3), "with both changes");
    assert!(!ws.read_with(cx, |ws, _| ws.backups.timer));
    pass(EVERY * 3, cx);
    assert_eq!(reasons().len(), 2, "no change, no timer, no backup");
}

#[test]
fn an_import_keeps_the_state_before_it() {
    in_profile("workspace::backup_page::tests::import_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_import_keeps_the_state_before_it"]
fn import_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    let csv = |name: &str, body: &str| {
        let p = data().with_file_name(name);
        std::fs::write(&p, body).expect("write");
        p
    };
    let import = |p: PathBuf, cx: &mut VisualTestContext| {
        ws.update(cx, |ws, cx| ws.read_import(ImportSource::Csv, p, cx));
        cx.run_until_parked();
    };
    import(csv("a.csv", "host\n192.0.2.10\n192.0.2.11\n"), cx);
    assert_eq!((names(&ws, cx), reasons().len()), (2, 0), "only asked");
    answer(&ws, sidebar_tree::Stop::Confirm, cx);
    assert_eq!(names(&ws, cx), 4);
    let (items, _) = hist().list(&[]).expect("list");
    assert_eq!(items[0].reason, Reason::BeforeImport);
    assert_eq!(
        items[0].contents.sessions,
        Some(2),
        "taken before the import"
    );

    // A history that can't be written stops no import; the page says so.
    std::fs::remove_dir_all(hist().dir()).expect("remove");
    std::fs::write(hist().dir(), "in the way").expect("write");
    import(csv("b.csv", "host\n192.0.2.12\n"), cx);
    answer(&ws, sidebar_tree::Stop::Confirm, cx);
    assert_eq!(names(&ws, cx), 5);
    ws.read_with(cx, |ws, _| {
        assert!(ws.backups.failed.is_some());
        assert_eq!(ws.banner, None, "no error over the work");
    });
}

#[test]
fn a_table_comes_in_goes_out_and_comes_back_without_doubles() {
    in_profile("workspace::backup_page::tests::csv_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_table_comes_in_goes_out_and_comes_back_without_doubles"]
fn csv_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let dir = data().parent().expect("parent").join("mine");
    std::fs::create_dir(&dir).expect("dir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let open = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&dir, open).expect("chmod");
    }

    // The template, from the first card.
    ws.update_in(cx, |ws, window, cx| {
        ws.import_sessions(ImportSource::Csv, window, cx);
        let c = ws.tree.confirm.as_ref().expect("card");
        assert_eq!(c.alt.as_deref(), Some("Save a template…"));
    });
    answer(&ws, sidebar_tree::Stop::Alt, cx);
    let d = dir.clone();
    cx.simulate_new_path_selection(move |_| Some(d.join("t.csv")));
    cx.run_until_parked();
    let read = |p: &str| std::fs::read_to_string(dir.join(p)).expect("written");
    assert!(read("t.csv").contains("192.0.2.10"), "{}", read("t.csv"));

    // It imports as it is; a line without a host is left out by its number.
    let bad = format!("{}no-host,,,,,,,,,\r\n", read("t.csv"));
    std::fs::write(dir.join("in.csv"), bad).expect("write");
    let import = |f: &str, cx: &mut VisualTestContext| {
        let p = dir.join(f);
        ws.update(cx, |ws, cx| ws.read_import(ImportSource::Csv, p, cx));
        cx.run_until_parked();
    };
    import("in.csv", cx);
    ws.read_with(cx, |ws, _| {
        let c = ws.tree.confirm.as_ref().expect("asks");
        assert_eq!(c.title, "Import 1 session from CSV table?");
        let text = c.lines.join("\n");
        assert!(text.contains("1 line left out: line 3"), "{text}");
    });
    answer(&ws, sidebar_tree::Stop::Confirm, cx);
    assert_eq!(names(&ws, cx), 1);

    ws.update(cx, |ws, cx| ws.export_csv(cx));
    let d = dir.clone();
    cx.simulate_new_path_selection(move |_| Some(d.join("out.csv")));
    cx.run_until_parked();
    assert!(read("out.csv").contains("192.0.2.10"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&dir).expect("dir").permissions().mode() & 0o777;
        assert_eq!(mode, 0o755, "the user's own folder keeps its permissions");
    }
    import("out.csv", cx);
    ws.read_with(cx, |ws, _| {
        assert!(ws.tree.confirm.is_none(), "nothing new: no question");
    });
    assert_eq!(names(&ws, cx), 1);
}

#[test]
fn an_exported_backup_can_be_restored_from_its_file() {
    in_profile("workspace::backup_page::tests::export_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_exported_backup_can_be_restored_from_its_file"]
fn export_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    page(&ws, cx);
    click("backup-export", cx);
    let p = data().with_file_name("mine.json");
    let to = p.clone();
    cx.simulate_new_path_selection(move |_| Some(to));
    cx.run_until_parked();
    ws.update(cx, |ws, cx| ws.restore_from(p.clone(), true, cx));
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| {
        let c = ws.tree.confirm.as_ref().expect("asks");
        assert!(c.lines.join(" ").contains("a file you trust"));
    });
    answer(&ws, sidebar_tree::Stop::Cancel, cx);

    // Another file, or one whose sessions this version can't open: said, never asked about.
    let mut newer = std::fs::read_to_string(data().join("sessions.toml")).expect("sessions");
    newer.insert_str(0, "unknown_key = 1\n");
    let bytes = snap(&newer, &[]).to_bytes().expect("bytes");
    for (body, why) in [
        (b"{}".to_vec(), "not a usable MyXterm backup"),
        (bytes, "can't read the sessions"),
    ] {
        std::fs::write(&p, body).expect("write");
        ws.update(cx, |ws, cx| ws.restore_from(p.clone(), true, cx));
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            assert!(ws.tree.confirm.is_none(), "{why}");
            let said = ws.backups.notice.clone().expect("said");
            assert!(said.1 && said.0.contains(why), "{said:?}");
        });
    }
}

#[test]
fn demo_mode_keeps_no_backups() {
    in_profile_with(
        "workspace::backup_page::tests::demo_child",
        &[("MYXTERM_DEMO", "1")],
    );
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by demo_mode_keeps_no_backups"]
fn demo_child(cx: &mut TestAppContext) {
    let (ws, cx) = cx.add_window_view(Workspace::new);
    cx.simulate_resize(gpui::size(px(1024.0), px(700.0)));
    first_frame(&ws, cx);
    cx.executor().advance_clock(EVERY);
    cx.run_until_parked();
    page(&ws, cx);
    assert!(cx.debug_bounds("backup-now").is_none());
    ws.update(cx, |ws, cx| ws.back_up_now(cx));
    cx.run_until_parked();
    assert!(!data().join("history").exists());
}
