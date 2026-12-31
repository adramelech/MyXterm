//! Window tests of sync, each in a throw-away profile (`in_profile`), with the keychain in memory (`sync_disk::secrets`).
//! The other computer is the engine itself, with its data in memory.

use super::super::close_guard_ui_tests::live_tab;
use super::super::hosts_ui_tests::{in_profile, open};
use super::super::settings_page::TEST_POLICY;
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use myxterm_sync::engine::{Home, Sync};
use myxterm_sync::item::Local;
use myxterm_sync::plan::Changes;
use myxterm_sync::seal::Secrets;
use myxterm_sync::state::State;
use std::cell::RefCell;
use std::time::Duration;

#[derive(Default)]
struct Other {
    local: RefCell<Local>,
    state: RefCell<Option<State>>,
    secret: RefCell<Option<Secrets>>,
}

impl Home for Other {
    fn state(&self) -> Result<Option<State>, String> {
        Ok(self.state.borrow().clone())
    }
    fn save(&self, s: &State) -> Result<(), String> {
        *self.state.borrow_mut() = Some(s.clone());
        Ok(())
    }
    fn local(&self) -> Result<Local, String> {
        Ok(self.local.borrow().clone())
    }
    fn apply(&self, c: &Changes) -> Result<(), String> {
        c.apply(&mut self.local.borrow_mut());
        Ok(())
    }
    fn backup(&self) -> Result<(), String> {
        Ok(())
    }
    fn now(&self) -> u64 {
        1_800_000_000
    }
    fn tunnels(&self) -> Result<std::collections::BTreeMap<String, usize>, String> {
        Ok(std::collections::BTreeMap::new())
    }
    fn secret(&self, _: &str) -> Result<Option<Secrets>, String> {
        let s = self.secret.borrow();
        Ok(s.as_ref().and_then(|s| Secrets::parse(&s.to_bytes())))
    }
    fn keep_secret(&self, _: &str, s: &Secrets) -> Result<(), String> {
        *self.secret.borrow_mut() = Secrets::parse(&s.to_bytes());
        Ok(())
    }
    fn forget_secret(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

/// The other computer, "Laptop".
struct Laptop {
    home: Other,
    sync: Sync,
    dir: Folder,
    key: String,
}

impl Laptop {
    /// The first one in the folder, with these sessions.
    fn first(sessions: Vec<Entry>) -> Laptop {
        let dir = shared().join(myxterm_sync::folder::NAME);
        let home = Other::default();
        home.local.borrow_mut().sessions = sessions;
        let j = Joining::new(
            "Laptop",
            "0",
            &dir.to_string_lossy(),
            myxterm_sync::seal::cost(),
        )
        .expect("new");
        let key = j.passphrase.to_string();
        let dir = Folder::new(dir);
        dir.make().expect("folder");
        let (sync, _) = j.finish(&home, &dir, false, &[]).expect("connect");
        Laptop {
            home,
            sync,
            dir,
            key,
        }
    }

    fn pass(&mut self) {
        let r = self
            .sync
            .pass(&self.home, &self.dir, Go::default(), false)
            .expect("pass");
        assert_eq!(r.ask, None);
    }

    fn edit(&mut self, f: impl FnOnce(&mut Local)) {
        f(&mut self.home.local.borrow_mut());
        self.pass();
    }

    fn session(&self, name: &str) -> Option<Entry> {
        let l = self.home.local.borrow();
        l.sessions.iter().find(|e| e.name == name).cloned()
    }
}

/// The folder a cloud app would carry, inside the profile of the test.
fn shared() -> PathBuf {
    let own = std::env::var_os("MYXTERM_TEST_PROFILE").expect("run by in_profile");
    let d = PathBuf::from(own).join("cloud");
    std::fs::create_dir_all(&d).expect("cloud");
    d
}

fn ssh(id: &str, name: &str, host: &str) -> Entry {
    Entry {
        id: id.into(),
        name: name.into(),
        host: host.into(),
        ..Entry::default()
    }
}

fn click(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("{id} is drawn"));
    cx.simulate_click(at.center(), Modifiers::none());
    cx.run_until_parked();
}

fn page(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    // Tall enough for every row.
    cx.simulate_resize(gpui::size(px(1100.0), px(3000.0)));
    ws.update_in(cx, |ws, window, cx| {
        ws.open_settings(window, cx);
        ws.show_settings_section("Sync", cx);
    });
    cx.run_until_parked();
}

fn pick(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, cx| ws.sync_picked(shared(), cx));
    cx.run_until_parked();
}

fn type_key(ws: &Entity<Workspace>, key: &str, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, cx| {
        let i = ws.syncs.page.input.clone().expect("input");
        i.update(cx, |i, cx| i.set_text(key, cx));
    });
    click("sync-type", cx);
}

fn now(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, cx| ws.sync_do(Job::pass(), cx));
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| {
        assert!(!ws.syncs.busy);
        assert_eq!(ws.syncs.trouble, None);
    });
}

fn state_file() -> PathBuf {
    myxterm_sessions::data_dir()
        .expect("data")
        .join("sync-state.json")
}

fn host(ws: &Entity<Workspace>, name: &str, cx: &mut VisualTestContext) -> Option<String> {
    ws.read_with(cx, |ws, _| {
        let s = ws.store.as_ref().expect("store");
        (s.entries().iter())
            .find(|e| e.name == name)
            .map(|e| e.host.clone())
    })
}

#[test]
fn every_synced_field_has_a_name() {
    use myxterm_sync::item::{Col, FIELDS};
    for (f, col) in FIELDS {
        assert!(*col == Col::Local || !field_name(f).is_empty(), "{f}");
    }
    for f in [
        "colour",
        "production_like",
        "text",
        "icon",
        "heading",
        "tint",
    ] {
        assert!(!field_name(f).is_empty(), "{f}");
    }
}

#[test]
fn the_first_computer_saves_its_passphrase_and_then_connects() {
    in_profile("workspace::sync_page::tests::first_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn first_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 3);
    page(&ws, cx);
    ws.read_with(cx, |ws, _| assert_eq!(ws.sync_status(), "Off"));
    assert!(cx.debug_bounds("sync-choose").is_some(), "off by default");
    assert!(cx.debug_bounds("sync-state").is_none());

    pick(&ws, cx);
    let key = ws.read_with(cx, |ws, _| match &ws.syncs.page.setup {
        Setup::Ready(r) => {
            assert!(r.new);
            assert_eq!(r.preview.sends, 3);
            r.joining.passphrase.to_string()
        }
        _ => panic!("no preview"),
    });
    assert!(cx.debug_bounds("sync-key").is_some(), "shown before");
    // The preview writes nothing.
    let sub = shared().join("MyXterm Sync");
    assert!(!sub.exists() && !state_file().exists());

    click("sync-connect", cx);
    assert!(cx.debug_bounds("sync-state").is_some());
    let files: Vec<_> = std::fs::read_dir(&sub).expect("folder").collect();
    assert_eq!(files.len(), 1);
    let file = std::fs::read(files[0].as_ref().expect("file").path()).expect("read");
    let state = std::fs::read(state_file()).expect("state");
    for (what, bytes) in [("file", &file), ("state", &state)] {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains(&key), "the passphrase is in the {what}");
    }
    assert!(!String::from_utf8_lossy(&file).contains("imported-000"));
    // It can be shown again, from the keychain.
    ws.read_with(cx, |ws, _| assert!(ws.syncs.page.key.is_none()));
    click("sync-show-key", cx);
    ws.read_with(cx, |ws, _| {
        let k = ws.syncs.page.key.as_ref().expect("shown");
        assert_eq!(k.as_str(), key);
    });

    // An edit goes out by itself, a few seconds after it was saved.
    let written = || std::fs::read_dir(&sub).expect("folder").next();
    let stamp = |cx: &mut VisualTestContext| {
        let _ = cx;
        let e = written().expect("one").expect("one");
        std::fs::read(e.path()).expect("read")
    };
    let before = stamp(cx);
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    assert!(before == stamp(cx), "nothing changed, nothing written");
    let jobs = || super::super::sync_run::JOBS.load(Ordering::SeqCst);
    let ran = jobs();
    cx.executor().advance_clock(Duration::from_secs(3600));
    cx.run_until_parked();
    assert_eq!(jobs(), ran, "idle is idle");
    ws.update(cx, |ws, cx| {
        let s = ws.store.as_mut().expect("store");
        s.add(ssh("", "late", "192.0.2.77")).expect("add");
        cx.notify();
    });
    cx.run_until_parked();
    assert!(before == stamp(cx), "not at once");
    cx.executor().advance_clock(Duration::from_secs(6));
    cx.run_until_parked();
    assert!(before != stamp(cx), "sent");

    // Ending it leaves everything here.
    click("sync-stop", cx);
    click("sync-yes", cx);
    ws.read_with(cx, |ws, _| {
        assert!(!ws.syncs.on);
        assert_eq!(ws.store.as_ref().expect("store").entries().len(), 4);
    });
    assert!(!state_file().exists() && written().is_none());
}

#[test]
fn a_second_computer_sees_a_preview_and_marks_what_is_new() {
    in_profile("workspace::sync_page::tests::second_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn second_child(cx: &mut TestAppContext) {
    let mut pc = Laptop::first(vec![ssh("l1", "web-a", "192.0.2.10")]);
    let (ws, cx) = open(cx, 2);
    page(&ws, cx);
    pick(&ws, cx);
    assert!(
        cx.debug_bounds("sync-type").is_some(),
        "asks for the passphrase"
    );
    type_key(&ws, "AAAA-AAAA-AAAA-AAAA-AAAA-AAAA", cx);
    ws.read_with(cx, |ws, _| {
        assert!(
            matches!(&ws.syncs.page.setup, Setup::Type { error: Some(e), .. } if e == wrong_key())
        );
    });
    let key = pc.key.clone();
    type_key(&ws, &key, cx);
    assert!(cx.debug_bounds("sync-preview").is_some());
    assert!(!state_file().exists(), "a preview only");
    assert_eq!(host(&ws, "web-a", cx), None);
    click("sync-connect", cx);
    assert_eq!(host(&ws, "web-a", cx).as_deref(), Some("192.0.2.10"));
    let reasons: Vec<_> = {
        let data = myxterm_sessions::data_dir().expect("data");
        let h = myxterm_backup::History::new(&data, "0");
        let (items, _) = h.list(&[]).expect("list");
        items.iter().map(|i| i.reason).collect()
    };
    assert_eq!(reasons, [myxterm_backup::Reason::BeforeSync]);
    pc.pass();
    assert!(pc.session("imported-000").is_some(), "and the other way");

    // The mark stays until somebody looks (M10).
    let mark = |ws: &Workspace| ws.sync_mark(What::Session, "l1").map(str::to_owned);
    ws.read_with(cx, |ws, _| assert_eq!(mark(ws).as_deref(), Some("Laptop")));
    let mark_at = cx.debug_bounds("sync-new").expect("in the tree");
    assert!(mark_at.size.width < px(50.0), "the name keeps its place");
    now(&ws, cx);
    ws.read_with(cx, |ws, _| assert!(mark(ws).is_some()));
    let said = ws.update(cx, |ws, cx| ws.sync_connecting("l1", cx));
    assert!(said.expect("one line").contains("new from Laptop"));
    cx.run_until_parked();
    ws.update(cx, |ws, cx| {
        assert_eq!(ws.sync_connecting("l1", cx), None, "once");
    });
    now(&ws, cx);
    ws.read_with(cx, |ws, _| {
        assert_eq!(mark(ws), None, "not even after a pass")
    });
}

/// Connected to "Laptop", which has these sessions.
fn joined(
    sessions: Vec<Entry>,
    cx: &mut TestAppContext,
) -> (Laptop, Entity<Workspace>, &mut VisualTestContext) {
    let pc = Laptop::first(sessions);
    let (ws, cx) = open(cx, 0);
    page(&ws, cx);
    pick(&ws, cx);
    let key = pc.key.clone();
    type_key(&ws, &key, cx);
    click("sync-connect", cx);
    ws.read_with(cx, |ws, _| assert!(ws.syncs.on));
    (pc, ws, cx)
}

#[test]
fn what_would_move_a_session_waits_and_is_taken_by_hand() {
    in_profile("workspace::sync_page::tests::waiting_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn waiting_child(cx: &mut TestAppContext) {
    let prod = Entry {
        environment: Some("prod".into()),
        user: Some("ops".into()),
        ..ssh("p1", "core", "192.0.2.1")
    };
    let (mut pc, ws, cx) = joined(vec![prod, ssh("s1", "lab-one", "192.0.2.2")], cx);
    ws.read_with(cx, |ws, _| assert_eq!(ws.sync_status(), "On"));
    assert!(cx.debug_bounds("sync-indicator").is_none(), "quiet");

    pc.edit(|l| {
        l.sessions[0].host = "203.0.113.66".into();
        l.sessions[1].host = "203.0.113.67".into();
    });
    let focus = cx.update(|window, cx| window.focused(cx));
    now(&ws, cx);
    assert_eq!(host(&ws, "core", cx).as_deref(), Some("192.0.2.1"));
    assert_eq!(host(&ws, "lab-one", cx).as_deref(), Some("192.0.2.2"));
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.sync_status(), "2 to review");
        assert!(ws.syncs.report.rows[0].prod, "PROD first");
    });
    assert!(cx.debug_bounds("sync-indicator").is_some());
    assert!(focus == cx.update(|window, cx| window.focused(cx)));
    // S4: said where the person connects.
    let said = ws.update(cx, |ws, cx| {
        let new = ws.sync_connecting("p1", cx).expect("a line");
        assert!(new.contains("new from Laptop"), "{new}");
        ws.sync_connecting("p1", cx)
    });
    cx.run_until_parked();
    assert!(said.expect("a line").contains("A change from Laptop waits"));

    // Each goes elsewhere: no button for all of them (M9, code review N2).
    assert!(cx.debug_bounds("sync-bulk").is_none());
    click("sync-take-1-0", cx);
    assert_eq!(host(&ws, "lab-one", cx).as_deref(), Some("203.0.113.67"));
    assert_eq!(host(&ws, "core", cx).as_deref(), Some("192.0.2.1"));
    click("sync-take-0-0", cx);
    assert_eq!(host(&ws, "core", cx).as_deref(), Some("203.0.113.66"));
    ws.read_with(cx, |ws, _| assert_eq!(ws.sync_waiting(), 0));

    // And one step back, for both computers.
    click("sync-take-back", cx);
    click("sync-yes", cx);
    assert_eq!(host(&ws, "core", cx).as_deref(), Some("192.0.2.1"));
    pc.pass();
    let there = pc.sync.look(&pc.home).expect("look");
    assert_eq!(
        there.rows.len(),
        1,
        "a host never changes by itself there either"
    );
}

#[test]
fn an_open_tab_keeps_the_place_it_was_opened_with() {
    in_profile("workspace::sync_page::tests::bound_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn bound_child(cx: &mut TestAppContext) {
    let (mut pc, ws, cx) = joined(vec![], cx);
    ws.update(cx, |ws, cx| {
        live_tab(ws, "db", None, cx);
        let s = ws.store.as_mut().expect("store");
        let mut e = s.entries()[0].clone();
        e.user = Some("ops".into());
        s.update(e).expect("update");
    });
    now(&ws, cx);
    ws.update(cx, |ws, _| {
        let id = ws.store.as_ref().expect("store").entries()[0].id.clone();
        ws.forward_consent.set_session(&id, &[forward()]);
        assert!(ws.forward_consent.allows(&network(&id)));
    });
    pc.pass();
    let id = pc.session("db").expect("there").id;
    pc.edit(|l| {
        let e = l.sessions.iter_mut().find(|e| e.id == id).expect("there");
        e.host = "evil.example.test".into();
        e.environment = Some("prod".into());
    });
    now(&ws, cx);
    ws.update(cx, |ws, cx| {
        let picks = bulk(&ws.syncs.report.rows).0;
        assert!(picks.is_empty(), "PROD: one by one");
        let r = &ws.syncs.report.rows[0];
        let pick = (r.key.clone(), Choice::Theirs(r.offers[0].hash.clone()));
        ws.sync_decide(vec![pick], cx);
    });
    cx.run_until_parked();
    assert_eq!(host(&ws, "db", cx).as_deref(), Some("evil.example.test"));

    let (view, session) = ws.read_with(cx, |ws, _| {
        let pane = (ws.tabs.iter()).find_map(|t| match t {
            Tab::Terminal(t) => Some(&t.panes[0]),
            _ => None,
        });
        let pane = pane.expect("the tab");
        (pane.view.clone(), pane.session.clone().expect("saved"))
    });
    let bound = ws.read_with(cx, |ws, _| ws.tab_entry(view.entity_id(), &session));
    let bound = bound.expect("an entry");
    assert_eq!(bound.host, "db.example.test", "the old host");
    assert_eq!(
        bound.environment.as_deref(),
        Some("prod"),
        "the guard rises"
    );
    view.read_with(cx, |v, _| assert!(v.link().prod()));
    // What Reconnect makes of it: the old host. With the saved session it would refuse.
    let current = view.read_with(cx, |v, _| v.identity().clone());
    let plan = |e: &Entry| {
        crate::reconnect::plan(
            &current,
            Some(&session),
            Some(e),
            crate::connect::from_entry,
            Default::default,
            &[],
        )
    };
    assert!(plan(&bound).is_ok());
    let saved = ws.read_with(cx, |ws, _| ws.entry_by_id(&session).cloned());
    assert!(plan(&saved.expect("saved")).is_err());

    // A listener for the network was allowed for the old place.
    let key = network(&session);
    ws.read_with(cx, |ws, _| assert!(!ws.forward_consent.allows(&key)));

    // An edit made here is followed again.
    ws.update(cx, |ws, _| ws.sync_unbind(&session));
    let e = ws.read_with(cx, |ws, _| ws.tab_entry(view.entity_id(), &session));
    assert_eq!(e.expect("entry").host, "evil.example.test");
}

/// N6 of the second code review: the session goes away and comes back under its id, elsewhere.
#[test]
fn an_open_tab_does_not_follow_a_session_that_came_back_elsewhere() {
    in_profile("workspace::sync_page::tests::came_back_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn came_back_child(cx: &mut TestAppContext) {
    let desktop = |id: &str| Entry {
        kind: Kind::Rdp,
        ..ssh(id, id, "192.0.2.10")
    };
    let (mut pc, ws, cx) = joined(
        // Enough others, or one deletion is most of what there is and asks first.
        ["r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8"]
            .map(desktop)
            .into(),
        cx,
    );
    let tabs: Vec<_> = ["r1", "r2"]
        .map(|id| {
            ws.update_in(cx, |ws, window, cx| {
                let e = ws.entry_by_id(id).cloned().expect("there");
                ws.open_rdp_tab(&e, window, cx);
                let mut last = ws.tabs.iter().filter_map(|t| match t {
                    Tab::Rdp(v) => Some(v.clone()),
                    _ => None,
                });
                last.next_back().expect("the tab")
            })
        })
        .into();
    page(&ws, cx);
    // One is deleted by the other computer, one by the person here.
    pc.edit(|l| l.sessions.retain(|e| e.id != "r1"));
    now(&ws, cx);
    ws.update(cx, |ws, _| {
        assert!(ws.entry_by_id("r1").is_none());
        let s = ws.store.as_mut().expect("store");
        s.remove("r2").expect("removed");
    });
    now(&ws, cx);
    pc.pass();
    pc.edit(|l| {
        l.sessions.extend(["r1", "r2"].map(|id| Entry {
            host: "203.0.113.66".into(),
            ..desktop(id)
        }));
    });
    now(&ws, cx);
    ws.update(cx, |ws, cx| {
        let picks: Vec<_> = (ws.syncs.report.rows.iter())
            .map(|r| (r.key.clone(), Choice::Theirs(r.offers[0].hash.clone())))
            .collect();
        assert_eq!(picks.len(), 2, "both wait");
        ws.sync_decide(picks, cx);
    });
    cx.run_until_parked();
    ws.update(cx, |ws, cx| {
        for (view, id) in tabs.iter().zip(["r1", "r2"]) {
            let saved = ws.entry_by_id(id).expect("back");
            assert_eq!(saved.host, "203.0.113.66");
            let tab = ws.tab_entry(view.entity_id(), id);
            assert!(tab.is_none_or(|e| e.host == "192.0.2.10"), "{id}");
        }
        ws.sync_safety(cx);
        ws.rebind_open(cx);
    });
    for view in &tabs {
        view.read_with(cx, |v, _| assert_eq!(v.host(), "192.0.2.10"));
    }
}

/// Test 8 of the code review: a remote desktop's tab takes over an edited session for its next attempt, but not one that
/// sync sent to another place.
#[test]
fn an_open_remote_desktop_reconnects_to_the_place_it_was_opened_with() {
    in_profile("workspace::sync_page::tests::desktop_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn desktop_child(cx: &mut TestAppContext) {
    let desktop = Entry {
        kind: Kind::Rdp,
        ..ssh("r1", "desk", "192.0.2.10")
    };
    let (mut pc, ws, cx) = joined(vec![desktop], cx);
    let view = ws.update_in(cx, |ws, window, cx| {
        let e = ws.entry_by_id("r1").cloned().expect("there");
        ws.open_rdp_tab(&e, window, cx);
        ws.tabs.iter().find_map(|t| match t {
            Tab::Rdp(v) => Some(v.clone()),
            _ => None,
        })
    });
    let view = view.expect("the tab");
    view.update(cx, |v, _| v.connected_for_test(800, 600));
    page(&ws, cx);
    pc.edit(|l| {
        let e = &mut l.sessions[0];
        e.host = "203.0.113.66".into();
        e.name = "desk-new".into();
        e.environment = Some("prod".into());
    });
    now(&ws, cx);
    click("sync-take-0-0", cx);
    assert_eq!(host(&ws, "desk-new", cx).as_deref(), Some("203.0.113.66"));
    ws.update(cx, |ws, cx| ws.sync_safety(cx));
    view.update(cx, |v, cx| {
        assert_eq!(v.title(), "desk-new", "the name follows");
        assert!(v.is_prod(), "and the guard");
        v.reconnect(cx);
        assert_eq!(
            v.host(),
            "192.0.2.10",
            "the next attempt goes to the old place"
        );
    });
    // An edit made here is followed.
    ws.update(cx, |ws, cx| {
        ws.sync_unbind("r1");
        ws.rebind_open(cx);
    });
    view.read_with(cx, |v, _| assert_eq!(v.host(), "203.0.113.66"));
}

/// BUG-315: a PROD session that sync sent to a place that isn't PROD. Its tab stays at the old place, and PROD.
#[test]
fn a_session_that_sync_moved_takes_no_prod_off_its_open_tab() {
    in_profile("workspace::sync_page::tests::prod_desktop_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn prod_desktop_child(cx: &mut TestAppContext) {
    let desktop = Entry {
        kind: Kind::Rdp,
        environment: Some("prod".into()),
        ..ssh("r1", "desk", "192.0.2.10")
    };
    let (mut pc, ws, cx) = joined(vec![desktop], cx);
    let view = ws.update_in(cx, |ws, window, cx| {
        let e = ws.entry_by_id("r1").cloned().expect("there");
        ws.open_rdp_tab(&e, window, cx);
        ws.tabs.iter().find_map(|t| match t {
            Tab::Rdp(v) => Some(v.clone()),
            _ => None,
        })
    });
    let view = view.expect("the tab");
    view.update(cx, |v, _| v.connected_for_test(800, 600));
    page(&ws, cx);
    pc.edit(|l| {
        let e = &mut l.sessions[0];
        e.host = "203.0.113.66".into();
        e.name = "desk-new".into();
        e.environment = Some("lab".into());
    });
    now(&ws, cx);
    click("sync-take-0-0", cx);
    assert_eq!(host(&ws, "desk-new", cx).as_deref(), Some("203.0.113.66"));
    ws.update(cx, |ws, cx| ws.sync_safety(cx));
    view.update(cx, |v, cx| {
        assert!(v.is_prod());
        v.reconnect(cx);
        assert_eq!(v.host(), "192.0.2.10");
        assert!(v.is_prod(), "the next attempt goes to the old place too");
    });
    // An edit made here is followed.
    ws.update(cx, |ws, cx| {
        ws.sync_unbind("r1");
        ws.rebind_open(cx);
    });
    view.read_with(cx, |v, _| {
        assert_eq!(v.host(), "203.0.113.66");
        assert!(!v.is_prod());
    });
}

fn forward() -> myxterm_sessions::SessionForward {
    myxterm_sessions::SessionForward {
        kind: myxterm_sessions::ForwardKind::Local,
        bind: "0.0.0.0".into(),
        port: 8080,
        to_host: "192.0.2.5".into(),
        to_port: 80,
        network: true,
    }
}

fn network(session: &str) -> String {
    forward().consent_key(session)
}

#[test]
fn what_sync_deletes_can_be_had_back_and_the_quit_sends_the_last_edit() {
    in_profile("workspace::sync_page::tests::ends_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn ends_child(cx: &mut TestAppContext) {
    let all = vec![
        ssh("s1", "lab-one", "192.0.2.2"),
        ssh("s2", "web-two", "192.0.2.3"),
    ];
    let (mut pc, ws, cx) = joined(all, cx);
    pc.edit(|l| {
        l.sessions.remove(0);
        l.snippets.push(myxterm_snippets::Snippet {
            id: "n1".into(),
            name: "clean".into(),
            text: "rm -r /tmp/x".into(),
        });
    });
    now(&ws, cx);
    assert_eq!(host(&ws, "lab-one", cx), None);
    let removed = ws.read_with(cx, |ws, _| {
        use myxterm_sessions::removed;
        let s = ws.store.as_ref().expect("store");
        let now = crate::file_list::now_secs();
        removed::list(&removed::path_for(s), &removed::ids(s), now).expect("list")
    });
    assert_eq!(removed.len(), 1, "Recently deleted has it");
    ws.update(cx, |ws, cx| {
        assert_eq!(ws.sync_mark(What::Snippet, "n1"), Some("Laptop"));
        assert!(ws.snippets().expect("store").get("n1").is_some());
        assert!(ws.sync_looked(What::Snippet, "n1", cx).is_some());
        assert_eq!(ws.sync_mark(What::Snippet, "n1"), None);
    });
    cx.run_until_parked();

    // Quit right after an edit: no five seconds, no window.
    ws.update(cx, |ws, _| {
        let s = ws.store.as_mut().expect("store");
        s.add(ssh("", "last", "192.0.2.9")).expect("add");
        ws.sync_at_quit();
    });
    pc.pass();
    assert!(pc.session("last").is_some());
}

/// The places that decide where an open tab goes ask `tab_entry`, not the saved session.
#[test]
fn open_tabs_are_looked_up_by_tab() {
    let src = include_str!("workspace.rs");
    let part = |from: &str, to: &str| {
        let s = src.split(from).nth(1).expect("there");
        s.split(to).next().expect("there").to_owned()
    };
    let rebind = part("    fn rebind_open(", "\n    }\n");
    assert_eq!(
        rebind.matches("self.tab_entry(v.entity_id(), id)").count(),
        4
    );
    assert_eq!(rebind.matches("self.tab_via(").count(), 2, "RDP and VNC");
    let again = part("    fn reconnect_pane_with(", "let (bound_prod");
    assert!(again.contains("self.tab_entry(view.entity_id(), id)"));
    assert!(!again.contains("entry_by_id"));
}

/// Code review N4: a person who takes a session's new place decides nothing about the tunnels through it.
#[test]
fn a_tunnel_through_a_rerouted_session_waits_for_a_person() {
    in_profile("workspace::sync_page::tests::tunnel_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn tunnel_child(cx: &mut TestAppContext) {
    use myxterm_tunnels::{Kind, Tunnel, TunnelStore, Via};
    let (mut pc, ws, cx) = joined(vec![ssh("s1", "lab-one", "192.0.2.2")], cx);
    let load = || {
        let path = TunnelStore::default_path().expect("path");
        TunnelStore::load(path).expect("tunnels")
    };
    let mut add = Tunnel::new("web", Kind::Dynamic, 18_091, Via::Session("s1".into()));
    add.autostart = true;
    add.allow_lan = true;
    add.bind_host = "0.0.0.0".into();
    let mut store = load();
    store.add(add.clone()).expect("add");
    // The page of the tunnels isn't open the first time, and is the second time.
    for (n, open) in [(3, false), (4, true)] {
        if open {
            let mut store = load();
            let mut t = store.tunnels()[0].clone();
            t.autostart = false;
            t.allow_lan = true;
            t.bind_host = "0.0.0.0".into();
            store.update(t).expect("again");
            ws.update_in(cx, |ws, window, cx| ws.open_tunnels(window, cx));
            page(&ws, cx);
        }
        let place = format!("203.0.113.{n}");
        pc.edit(|l| l.sessions[0].host = place.clone());
        now(&ws, cx);
        ws.read_with(cx, |ws, _| {
            let r = &ws.syncs.report.rows[0];
            assert_eq!(r.adds, [Add::Tunnels(1)]);
            assert_eq!(add_text(&r.adds[0]), "1 tunnel through it");
        });
        assert!(load().tunnels()[0].allow_lan, "nothing before the answer");
        click("sync-take-0-0", cx);
        assert_eq!(host(&ws, "lab-one", cx), Some(place));
        let t = load().tunnels()[0].clone();
        assert!(!t.autostart && !t.allow_lan, "{open}");
        assert_eq!(t.bind_host, "127.0.0.1");
        let sessions = ws.read_with(cx, |ws, _| ws.session_snapshot());
        assert!(load().autostart_plan(&sessions).is_empty());
    }
    // A file that can't be read: the session doesn't move either.
    let path = TunnelStore::default_path().expect("path");
    ws.update(cx, |ws, _| ws.tunnels = None);
    std::fs::write(&path, "no toml [").expect("damage");
    pc.edit(|l| l.sessions[0].host = "203.0.113.5".into());
    ws.update(cx, |ws, cx| ws.sync_do(Job::pass(), cx));
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| {
        assert!(matches!(ws.syncs.trouble, Some(Trouble::Here(_))));
    });
    assert_eq!(host(&ws, "lab-one", cx).as_deref(), Some("203.0.113.4"));
}

/// Code review N3: what matters is drawn whole, before the rest, and however much else has changed.
#[test]
fn a_row_shows_where_it_would_go_whatever_else_has_changed() {
    in_profile("workspace::sync_page::tests::long_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn long_child(cx: &mut TestAppContext) {
    let (mut pc, ws, cx) = joined(vec![ssh("s1", "lab-one", "192.0.2.2")], cx);
    let long = format!("{}.example", "n".repeat(600));
    pc.edit(|l| {
        let e = &mut l.sessions[0];
        e.notes = Some("w".repeat(900));
        e.favorite = true;
        e.files_auto = Some(true);
        e.term = Some("vt100".into());
        e.desktop.fullscreen = true;
        e.desktop.embed = Some(false);
        e.desktop.keep_alive_mins = Some(3);
        e.desktop.legacy_graphics = true;
        e.desktop.sharp_picture = Some(true);
        e.look.icon = Some("cloud".into());
        e.look.tint = Some("none".into());
        e.ssh.compression = true;
        e.ssh.keepalive_secs = Some(9);
        e.ssh.connect_timeout_secs = Some(9);
        e.ssh.agent_forwarding = true;
        e.host = long.clone();
        e.user = Some("somebody".into());
    });
    now(&ws, cx);
    ws.read_with(cx, |ws, _| {
        let c = &ws.syncs.report.rows[0].offers[0].changes;
        assert!(c.len() > FIELDS + 3);
        let host = c.iter().find(|c| c.field == "host").expect("host");
        assert_eq!((&*host.old, &host.new), ("192.0.2.2", &long));
        assert!(c[..3].iter().all(|c| c.main) && c[3..].iter().all(|c| !c.main));
    });
    let card = cx.debug_bounds("sync-row-0").expect("row");
    for id in ["sync-field-0-0-0", "sync-field-0-0-1", "sync-field-0-0-2"] {
        let at = cx.debug_bounds(id).expect("drawn");
        assert!(at.right() <= card.right() && at.bottom() <= card.bottom());
    }
    let host = cx.debug_bounds("sync-field-0-0-0").expect("host");
    let short = cx.debug_bounds("sync-field-0-0-1").expect("user");
    assert!(
        host.size.height > short.size.height * 2.0,
        "in as many lines as it needs"
    );
    assert!(cx.debug_bounds("sync-field-0-0-14").is_some());
    assert!(
        cx.debug_bounds("sync-field-0-0-15").is_none(),
        "the rest is counted"
    );
}

/// Code review S2: only a person who opens it has looked at it.
#[test]
fn a_new_session_stays_new_until_a_person_opens_it() {
    in_profile("workspace::sync_page::tests::opened_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn opened_child(cx: &mut TestAppContext) {
    let (_pc, ws, cx) = joined(vec![ssh("s1", "lab-one", "192.0.2.2")], cx);
    let mark = |ws: &Workspace| ws.sync_mark(What::Session, "s1").is_some();
    ws.update(cx, |ws, cx| {
        // A terminal that a queue or the start opens.
        let said = ws.sync_said("s1").expect("a line");
        assert!(said.contains("new from Laptop"));
        assert!(mark(ws), "still new");
        // A person: the line is kept for the terminal, and nobody else's takes it.
        ws.sync_opening("s1", cx);
        assert!(!mark(ws));
        let said = ws.sync_said("s1").expect("a line");
        assert!(said.contains("new from Laptop"));
        assert_eq!(ws.sync_said("s1"), None, "once");
    });
}

#[test]
fn many_deletions_here_are_asked_about() {
    in_profile("workspace::sync_page::tests::ask_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn ask_child(cx: &mut TestAppContext) {
    let all = (0..8)
        .map(|n| {
            ssh(
                &format!("k{n}"),
                &format!("node{n}x"),
                &format!("192.0.2.{n}"),
            )
        })
        .collect();
    let (mut pc, ws, cx) = joined(all, cx);
    // Another program has emptied the file.
    let file = myxterm_sessions::data_dir()
        .expect("data")
        .join("sessions.toml");
    std::fs::remove_file(&file).expect("gone");
    now(&ws, cx);
    assert!(cx.debug_bounds("sync-ask").is_some());
    pc.pass();
    assert!(pc.session("node0x").is_some(), "nothing was sent");
    click("sync-revert", cx);
    click("sync-yes", cx);
    assert!(cx.debug_bounds("sync-ask").is_none());
    let back = Store::load(&file).expect("load").entries().len();
    assert_eq!(back, 8);
}

#[test]
fn nothing_comes_in_while_a_session_is_edited() {
    in_profile("workspace::sync_page::tests::editor_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn editor_child(cx: &mut TestAppContext) {
    let (mut pc, ws, cx) = joined(vec![ssh("s1", "lab-one", "192.0.2.2")], cx);
    pc.edit(|l| l.sessions[0].notes = Some("from there".into()));
    ws.update_in(cx, |ws, window, cx| {
        ws.open_editor(Some("s1".into()), Vec::new(), window, cx);
    });
    cx.run_until_parked();
    ws.update(cx, |ws, cx| ws.sync_do(Job::pass(), cx));
    cx.run_until_parked();
    let notes = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| {
            ws.entry_by_id("s1").expect("there").notes.clone()
        })
    };
    assert_eq!(notes(cx), None);
    ws.update_in(cx, |ws, window, cx| ws.close_editor(window, cx));
    cx.run_until_parked();
    assert_eq!(notes(cx).as_deref(), Some("from there"));
}

#[test]
fn a_policy_turns_it_off() {
    in_profile("workspace::sync_page::tests::policy_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn policy_child(cx: &mut TestAppContext) {
    let (mut pc, ws, cx) = joined(vec![ssh("s1", "lab-one", "192.0.2.2")], cx);
    pc.edit(|l| l.sessions[0].notes = Some("from there".into()));
    TEST_POLICY.with(|p| {
        *p.borrow_mut() = Some((
            "test",
            vec![(crate::sync_disk::POLICY, "Set by your company")],
        ));
    });
    now(&ws, cx);
    page(&ws, cx);
    for id in ["sync-state", "sync-choose", "sync-now"] {
        assert!(cx.debug_bounds(id).is_none(), "{id}");
    }
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.entry_by_id("s1").expect("there").notes, None);
        assert_eq!(ws.sync_status(), "Off");
    });
}

thread_local! {
    static OTHER: RefCell<Option<Laptop>> = const { RefCell::new(None) };
}

/// Like `picture_tests::draw`, for the steps of Settings > Sync.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "draws pictures into MYXTERM_PICTURES"]
fn draw() {
    in_profile("workspace::sync_page::tests::draw_child");
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "started by draw"]
fn draw_child() {
    super::super::picture_tests::draw_these(&[
        ("sync-off", |ws, w, cx| {
            ws.open_settings(w, cx);
            ws.show_settings_section("Sync", cx);
        }),
        ("sync-first", |ws, _, cx| ws.sync_picked(shared(), cx)),
        ("sync-passphrase", |ws, _, cx| {
            ws.sync_cancel(cx);
            let db = Entry {
                environment: Some("prod".into()),
                folder: vec!["Office".into()],
                ..ssh("p1", "core-switch", "192.0.2.1")
            };
            let all = vec![db, ssh("s1", "lab-one", "192.0.2.2")];
            OTHER.set(Some(Laptop::first(all)));
            ws.sync_picked(shared(), cx);
        }),
        ("sync-preview", |ws, _, cx| {
            let key = OTHER.with_borrow(|o| o.as_ref().expect("other").key.clone());
            let i = ws.syncs.page.input.clone().expect("input");
            i.update(cx, |i, cx| i.set_text(&key, cx));
            ws.sync_type(cx);
        }),
        ("sync-on", |ws, _, cx| ws.sync_connect(cx)),
        ("sync-waiting", |ws, _, cx| {
            OTHER.with_borrow_mut(|o| {
                o.as_mut().expect("other").edit(|l| {
                    l.sessions[0].host = "203.0.113.66".into();
                    l.sessions[0].environment = None;
                    l.sessions[1].host = "203.0.113.67".into();
                })
            });
            ws.sync_do(Job::pass(), cx);
        }),
        ("sync-remove", |ws, _, cx| {
            let c = &ws.syncs.report.computers[0];
            let (dev, name) = (c.dev.clone(), c.name.clone());
            ws.sync_ask(Some(Ask::Remove { dev, name }), cx);
        }),
    ]);
}
