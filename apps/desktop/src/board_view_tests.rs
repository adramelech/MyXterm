//! Which hosts the board asks, when, and what its rows say, with made-up hosts. Release-gate cases of UI_SPEC §5 for
//! PROD.

use super::super::close_guard_ui_tests::live_tab;
use super::super::hosts_ui_tests::{in_profile, open};
use super::super::sidebar_monitor::tests::{click, fake, front, pass};
use super::*;
use crate::monitor::tests::Host as FakeHost;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use myxterm_runon::plan::{Candidate, Endpoint, Resolved};
use std::sync::atomic::{AtomicUsize, Ordering};

const CHILD: &str = "workspace::board_view::tests::";

fn board(ws: &Entity<Workspace>, cx: &VisualTestContext) -> Entity<Board> {
    ws.read_with(cx, |ws, _| {
        let found = ws.tabs.iter().find_map(|t| match t {
            Tab::Board(v) => Some(v.clone()),
            _ => None,
        });
        found.expect("the board")
    })
}

fn ids(ws: &Entity<Workspace>, cx: &VisualTestContext) -> Vec<String> {
    ws.read_with(cx, |ws, _| {
        let store = ws.store.as_ref().expect("store");
        store.entries().iter().map(|e| e.id.clone()).collect()
    })
}

#[test]
fn each_page_opens_from_its_command() {
    in_profile(&format!("{CHILD}commands_child"));
}

/// The commands of the menus and the palette, in the running workspace: a page that reads the workspace while the
/// workspace opens it takes the program down.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by each_page_opens_from_its_command"]
fn commands_child(cx: &mut TestAppContext) {
    use super::super::processes_view::tests::{Scripted, in_front};
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 3);
    // It answers nothing that a page understands.
    in_front(&ws, None, &Scripted::new(|_| String::new()), cx);
    let sheets: [Box<dyn gpui::Action>; 3] = [
        Box::new(crate::HostProcesses),
        Box::new(crate::HostStock),
        Box::new(crate::HostContainers),
    ];
    let there = |cx: &VisualTestContext| {
        ws.read_with(cx, |ws, _| ws.sheet.is_some() || ws.containers.is_some())
    };
    for a in sheets {
        let name = a.name();
        cx.update(|window, cx| window.dispatch_action(a, cx));
        cx.run_until_parked();
        assert!(there(cx), "{name}");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!there(cx), "{name}");
    }
    let shown = |side, cx: &VisualTestContext| ws.read_with(cx, |ws, _| ws.side_shown(side));
    cx.dispatch_action(crate::ToggleRunbookPanel);
    cx.run_until_parked();
    assert!(shown(super::super::sidebar_history::Side::Runbook, cx));
    // The graphics cards are a part of it.
    cx.dispatch_action(crate::ToggleMonitorPanel);
    cx.run_until_parked();
    assert!(shown(super::super::sidebar_history::Side::Monitor, cx));
    cx.dispatch_action(crate::BoardOfHosts);
    cx.run_until_parked();
    let v = board(&ws, cx);
    assert!(v.read_with(cx, |v, _| v.choice.is_some() && v.tries.is_empty()));
    assert!(cx.debug_bounds("board-watch").is_some());
    // Once more, now that it is there.
    cx.dispatch_action(crate::BoardOfHosts);
    cx.run_until_parked();
    assert_eq!(v, board(&ws, cx));
}

/// Sign-ins that made-up hosts were sent.
static SENT: AtomicUsize = AtomicUsize::new(0);

fn sent() -> usize {
    SENT.swap(0, Ordering::AcqRel)
}

pub(super) fn linked(h: Arc<FakeHost>) -> (Arc<dyn Channels>, String) {
    let link = Arc::new(crate::monitor::tests::Link(h));
    (link, "ops@made-up.example.test".into())
}

/// A sign-in with a saved login, each to an account of its own, past the ledger that the real one is asked from.
pub(super) async fn log_in(login: &'static str, right: Option<Arc<FakeHost>>) -> Opened {
    static HOSTS: AtomicUsize = AtomicUsize::new(0);
    let host = format!("h{}.example.test", HOSTS.fetch_add(1, Ordering::AcqRel));
    let auth = AuthPlan::StoredPassword {
        credential: login.into(),
        label: login.into(),
    };
    let plan = RunPlan::build(
        "t",
        "true",
        vec![Candidate {
            session_id: host.clone(),
            name: host.clone(),
            folder: Vec::new(),
            env: myxterm_runon::plan::Env::from_tag(Some("lab")),
            resolved: Ok(Resolved {
                endpoint: Endpoint::new(host.clone(), 22, "ops"),
                jumps: Vec::new(),
                auth,
                certificates: Vec::new(),
            }),
        }],
    );
    let t = plan.targets[0].clone();
    let pass = ledger().enter(used(&t), host).await;
    let pass = pass.map_err(|s| Why::held(&t, &s))?;
    SENT.fetch_add(1, Ordering::AcqRel);
    match right {
        Some(h) => {
            pass.fine();
            Ok(linked(h))
        }
        None => {
            drop(pass);
            let state = HostState::NotStarted {
                failure: Failure::Auth("made up".into()),
            };
            let n = NotIn {
                state,
                signing_in: true,
                held: None,
                other_server: false,
            };
            Err(Why::of(n, &t))
        }
    }
}

/// The board with all saved sessions, behind each what `behind` says by its name. Nothing was asked before "Watch".
fn watching(
    ws: &Entity<Workspace>,
    behind: &[(&str, Fake)],
    cx: &mut VisualTestContext,
) -> Entity<Board> {
    ws.update_in(cx, |ws, window, cx| ws.open_board(Vec::new(), window, cx));
    cx.run_until_parked();
    let (v, all) = (board(ws, cx), ids(ws, cx));
    v.update(cx, |v, _| {
        assert!(v.choice.is_some() && v.tries.is_empty());
        v.fakes = (behind.iter())
            .map(|(n, f)| ((*n).to_owned(), f.clone()))
            .collect();
        v.choice.as_mut().expect("the choice").picked = all;
    });
    cx.run_until_parked();
    assert!(v.read_with(cx, |v, _| v.tries.is_empty()));
    let at = cx.debug_bounds("board-watch");
    click("board-watch", cx);
    assert!(
        v.read_with(cx, |v, _| v.choice.is_none()),
        "\"Watch\" at {at:?}, notices at {:?}",
        cx.debug_bounds("toasts")
    );
    pass(1, cx);
    v
}

fn tries(v: &Entity<Board>, cx: &mut VisualTestContext) -> Vec<String> {
    v.update(cx, |v, _| std::mem::take(&mut v.tries))
}

fn edit(ws: &Entity<Workspace>, name: &str, cx: &mut VisualTestContext, f: impl Fn(&mut Entry)) {
    ws.update(cx, |ws, cx| {
        let store = ws.store.as_mut().expect("store");
        let e = (store.entries().iter()).find(|e| e.name == name);
        let mut e = e.expect("session").clone();
        f(&mut e);
        store.update(e).expect("update");
        cx.notify();
    });
    cx.run_until_parked();
}

/// The words of the row of `name`; `None`: it shows figures.
fn says(v: &Entity<Board>, name: &str, cx: &VisualTestContext) -> Option<String> {
    v.read_with(cx, |v, _| {
        let r = v.rows.iter().find(|r| r.entry.name == name);
        v.state(r.expect("row")).text
    })
}

fn host(cx: &VisualTestContext) -> Arc<FakeHost> {
    FakeHost::on(cx.executor())
}

#[test]
fn the_board_asks_its_hosts_while_it_is_seen() {
    in_profile(&format!("{CHILD}seen_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_board_asks_its_hosts_while_it_is_seen"]
fn seen_child(cx: &mut TestAppContext) {
    // Real threads (the check for updates) may wake while it waits.
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 4);
    let (a, b) = (host(cx), host(cx));
    let v = watching(
        &ws,
        &[
            ("imported-000", Fake::Host(a.clone())),
            ("imported-001", Fake::Fails(Fault::Network)),
            ("imported-002", Fake::Hangs),
            ("imported-003", Fake::Host(b.clone())),
        ],
        cx,
    );
    assert_eq!(tries(&v, cx).len(), 4, "each once");
    // One that can't be reached and one that says nothing hold up nobody.
    pass(3, cx);
    for h in [&a, &b] {
        assert!(h.asked().starts_with("(csmd"));
    }
    let counts = |v: &Entity<Board>, cx: &VisualTestContext| v.read_with(cx, |v, _| v.counts());
    assert_eq!(counts(&v, cx), [4, 2, 0, 1]);
    assert_eq!(says(&v, "imported-000", cx), None);
    assert!(
        says(&v, "imported-001", cx)
            .expect("words")
            .contains("tried again")
    );
    // Every ten seconds, and what failed is tried again after half a minute.
    a.asked();
    pass(20, cx);
    let asked = a.asked().matches('s').count();
    assert!((1..=3).contains(&asked), "{asked}");
    pass(15, cx);
    assert_eq!(tries(&v, cx), ["imported-001"]);

    // Another tab in front: one answer may be on its way, then nothing at all. The connections stay a while: a short
    // look elsewhere isn't a new sign-in at each host.
    front(&ws, 0, cx);
    pass(12, cx);
    a.asked();
    b.asked();
    pass(150, cx);
    assert_eq!((a.asked(), b.asked()), (")".into(), ")".into()));
    assert!(v.read_with(cx, |v, _| v.rows[0].up.is_some()));
    front(&ws, v.entity_id().as_u64(), cx);
    pass(2, cx);
    assert!(a.asked().starts_with("(cs"));
    assert!(!tries(&v, cx).contains(&"imported-000".to_owned()));
    front(&ws, 0, cx);
    pass(100, cx);
    a.asked();
    b.asked();
    pass(520, cx);
    v.read_with(cx, |v, _| {
        assert!(v.rows.iter().all(|r| r.up.is_none() && r.task.is_none()));
        assert!(v.leaving.is_none() && v.rows[0].brief.is_some());
    });
    pass(3600, cx);
    assert_eq!((a.asked(), b.asked()), (String::new(), String::new()));
    assert!(tries(&v, cx).is_empty(), "nobody looks, nobody is asked");

    // Back: all again.
    let key = v.entity_id().as_u64();
    front(&ws, key, cx);
    pass(2, cx);
    assert_eq!(tries(&v, cx).len(), 4);
    assert!(a.asked().starts_with("(cs"));

    // The chosen hosts are remembered, by id.
    let kept = crate::app_settings::load().0.board_hosts;
    assert_eq!(kept, ids(&ws, cx));

    // A busy host is marked after a minute, quietly: no toast, and the keyboard stays.
    a.busy.store(100, Ordering::Release);
    let focused = v.read_with(cx, |v, _| v.focus.clone());
    let toasts = ws.read_with(cx, |ws, _| ws.toasts.len());
    pass(100, cx);
    assert_eq!(counts(&v, cx)[2], 1);
    assert_eq!(ws.read_with(cx, |ws, _| ws.toasts.len()), toasts);
    assert!(cx.update(|window, _| focused.is_focused(window)));

    // Its tab closed: the channels go at once.
    ws.update_in(cx, |ws, window, cx| {
        let i = ws.tab_index(key).expect("tab");
        ws.request_close(vec![i], window, cx)
    });
    drop(v);
    cx.run_until_parked();
    a.asked();
    pass(30, cx);
    assert!(!a.asked().contains('s'));
}

#[test]
fn a_sign_in_that_ends_behind_the_lock_asks_nothing() {
    in_profile(&format!("{CHILD}locked_child"));
}

/// TRAIN_1_JOINS_R1, B3: the board was signing in when MyXterm was locked. The host is asked once somebody can see it again,
/// over the same connection.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_sign_in_that_ends_behind_the_lock_asks_nothing"]
fn locked_child(cx: &mut TestAppContext) {
    use super::super::app_lock::tests::lock_as_if_asked;
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 2);
    let (up, late) = (host(cx), host(cx));
    let v = watching(
        &ws,
        &[
            ("imported-000", Fake::Host(up.clone())),
            (
                "imported-001",
                Fake::Late(late.clone(), Duration::from_secs(20)),
            ),
        ],
        cx,
    );
    pass(3, cx);
    assert!(up.asked().starts_with("(csmd"));
    lock_as_if_asked(&ws, true, cx);
    pass(12, cx);
    up.asked();
    pass(60, cx);
    assert_eq!(late.asked(), "", "signed in, and not asked");
    assert!(!up.asked().contains('s'));
    assert!(v.read_with(cx, |v, _| v.rows.iter().all(|r| r.up.is_some())));
    assert_eq!(tries(&v, cx).len(), 2);

    lock_as_if_asked(&ws, false, cx);
    pass(3, cx);
    assert!(late.asked().starts_with("(csmd"));
    assert!(up.asked().contains('s'));
    assert!(tries(&v, cx).is_empty(), "no second sign-in");
}

#[test]
fn the_board_leaves_alone_what_says_no() {
    in_profile(&format!("{CHILD}quiet_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_board_leaves_alone_what_says_no"]
fn quiet_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 5);
    ws.update(cx, |ws, _| ws.monitor_prod = false);
    edit(&ws, "imported-000", cx, |e| {
        e.environment = Some("prod".into())
    });
    edit(&ws, "imported-001", cx, |e| e.ssh.no_monitor = true);
    let (bsd, moved) = (host(cx), host(cx));
    *bsd.greeting.lock().expect("greeting") = "MYXMON1 FreeBSD 4096\n";
    let v = watching(
        &ws,
        &[
            ("imported-002", Fake::Host(bsd.clone())),
            ("imported-003", Fake::Host(moved.clone())),
            ("imported-004", Fake::Fails(Fault::Person)),
        ],
        cx,
    );
    assert_eq!(
        tries(&v, cx),
        ["imported-002", "imported-003", "imported-004"]
    );
    pass(5, cx);
    assert!(
        says(&v, "imported-000", cx)
            .expect("words")
            .contains("PROD")
    );
    // It isn't a Linux host: remembered, as by the panel, and not tried again by itself.
    ws.read_with(cx, |ws, _| assert_eq!(ws.monitor_not.len(), 1));
    pass(700, cx);
    assert!(
        tries(&v, cx).is_empty(),
        "a person has to do something first"
    );
    let id = ids(&ws, cx)[2].clone();
    v.update(cx, |v, cx| v.retry(&id, cx));
    pass(2, cx);
    assert_eq!(tries(&v, cx), ["imported-002"]);

    // The session leads elsewhere now: nothing of the old host stays beside its name.
    moved.asked();
    assert!(v.read_with(cx, |v, _| v.rows[3].brief.is_some()));
    v.update(cx, |v, _| {
        v.fakes.insert("imported-003".into(), Fake::Hangs);
    });
    edit(&ws, "imported-003", cx, |e| e.host = "10.9.9.9".into());
    pass(12, cx);
    assert_eq!(tries(&v, cx), ["imported-003"]);
    assert!(v.read_with(cx, |v, _| v.rows[3].brief.is_none()));
    assert!(moved.asked().ends_with(')'));

    // Also where the setting allows it a PROD host is signed in to only by a press; a deleted session leaves the board.
    ws.update(cx, |ws, cx| {
        ws.monitor_prod = true;
        let id = ws.store.as_ref().expect("store").entries()[4].id.clone();
        ws.store
            .as_mut()
            .expect("store")
            .remove(&id)
            .expect("removed");
        cx.notify();
    });
    v.update(cx, |v, cx| {
        v.fakes.insert("imported-000".into(), Fake::Hangs);
        v.news(cx);
    });
    pass(60, cx);
    assert!(tries(&v, cx).is_empty());
    assert_eq!(v.read_with(cx, |v, _| v.rows.len()), 4);
    let id = ids(&ws, cx)[0].clone();
    v.update(cx, |v, cx| v.retry(&id, cx));
    pass(1, cx);
    assert_eq!(tries(&v, cx), ["imported-000"]);
}

/// UI_SPEC §5: nothing signs in to production by itself. One press, one try.
#[test]
fn production_is_signed_in_to_by_a_press() {
    in_profile(&format!("{CHILD}production_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by production_is_signed_in_to_by_a_press"]
fn production_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 2);
    ws.update(cx, |ws, _| ws.monitor_prod = true);
    edit(&ws, "imported-000", cx, |e| {
        e.environment = Some("prod".into())
    });
    let (p, other) = (host(cx), host(cx));
    let v = watching(
        &ws,
        &[
            ("imported-000", Fake::Fails(Fault::Network)),
            ("imported-001", Fake::Host(other.clone())),
        ],
        cx,
    );
    assert_eq!(tries(&v, cx), ["imported-001"]);
    pass(700, cx);
    assert!(tries(&v, cx).is_empty());
    let id = ids(&ws, cx)[0].clone();
    let says_prod = |cx: &VisualTestContext| says(&v, "imported-000", cx).expect("words");
    assert!(says_prod(cx).contains("PROD"), "{}", says_prod(cx));
    // "Try all again" isn't for it.
    v.update(cx, |v, cx| {
        assert!(v.retried_together().is_empty());
        v.retry_all(cx)
    });
    pass(5, cx);
    assert!(tries(&v, cx).is_empty());

    // The button in its detail: one try, which fails, and none after it.
    v.update(cx, |v, cx| {
        v.at = Some(id.clone());
        cx.notify();
    });
    cx.run_until_parked();
    click("board-retry", cx);
    pass(2000, cx);
    assert_eq!(tries(&v, cx), ["imported-000"]);
    v.update(cx, |v, _| {
        v.fakes.insert("imported-000".into(), Fake::Host(p.clone()));
    });
    click("board-retry", cx);
    pass(5, cx);
    assert_eq!(tries(&v, cx), ["imported-000"]);
    assert!(p.asked().starts_with("(cs"));

    // Nobody looked for long: the press is over with the connection.
    let key = v.entity_id().as_u64();
    front(&ws, 0, cx);
    pass(700, cx);
    front(&ws, key, cx);
    pass(5, cx);
    assert_eq!(tries(&v, cx), ["imported-001"]);

    // One that becomes production while the board watches it by itself is left.
    other.asked();
    edit(&ws, "imported-001", cx, |e| {
        e.environment = Some("prod".into())
    });
    pass(15, cx);
    assert!(other.asked().ends_with(')'));
    assert!(tries(&v, cx).is_empty());
}

/// The menu of a folder adds hosts: they are listed first, nothing is connected to and nothing kept before "Watch".
#[test]
fn added_hosts_are_shown_before_anything_begins() {
    in_profile(&format!("{CHILD}added_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by added_hosts_are_shown_before_anything_begins"]
fn added_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 4);
    let all = ids(&ws, cx);
    let kept = |cx: &VisualTestContext| ws.read_with(cx, |ws, _| ws.board_hosts.clone());
    let add = |ids: &[String], cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, cx| ws.open_board(ids.to_vec(), window, cx));
        pass(3, cx);
        board(&ws, cx)
    };
    let picked = |v: &Entity<Board>, cx: &VisualTestContext| {
        v.read_with(cx, |v, _| {
            v.choice
                .as_ref()
                .map(|c| (c.picked.clone(), c.all[0].id.clone()))
        })
    };
    let v = add(&all[2..3], cx);
    assert_eq!(picked(&v, cx), Some((all[2..3].to_vec(), all[2].clone())));
    assert!(kept(cx).is_empty() && tries(&v, cx).is_empty());
    // How it would be signed in to stands beside it.
    v.read_with(cx, |v, _| {
        let ch = v.choice.as_ref().expect("choice");
        assert!(ch.plans.contains_key(&all[2]) && ch.plans.len() == 1);
    });
    v.update(cx, |v, _| {
        for n in 0..4 {
            v.fakes.insert(format!("imported-{n:03}"), Fake::Hangs);
        }
    });
    click("board-watch", cx);
    pass(2, cx);
    assert_eq!((kept(cx), tries(&v, cx).len()), (all[2..3].to_vec(), 1));

    // More for the board that runs: the page again. Escape: as it was.
    add(&all[0..1], cx);
    let both = vec![all[2].clone(), all[0].clone()];
    assert_eq!(picked(&v, cx).expect("choice").0, both);
    assert_eq!(kept(cx), all[2..3]);
    cx.simulate_keystrokes("escape");
    pass(3, cx);
    assert!(kept(cx) == all[2..3] && tries(&v, cx).is_empty());
    // Nothing new: it only comes to the front.
    add(&all[2..3], cx);
    assert!(picked(&v, cx).is_none());
}

#[test]
fn the_pace_is_chosen_and_kept() {
    in_profile(&format!("{CHILD}pace_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_pace_is_chosen_and_kept"]
fn pace_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 1);
    let h = host(cx);
    let v = watching(&ws, &[("imported-000", Fake::Host(h.clone()))], cx);
    pass(5, cx);
    click("board-pace", cx);
    click("board-pace", cx);
    assert_eq!(crate::app_settings::load().0.board_every, 60);
    pass(12, cx);
    h.asked();
    pass(180, cx);
    let asked = h.asked().matches('s').count();
    assert!((2..=3).contains(&asked), "{asked}");
    click("board-pace", cx);
    assert_eq!(v.read_with(cx, |v, _| v.every), pace(10));
    assert_eq!((pace(0), pace(7)), (pace(10), pace(10)));
}

#[test]
fn the_board_uses_the_connection_of_an_open_tab() {
    in_profile(&format!("{CHILD}tab_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_board_uses_the_connection_of_an_open_tab"]
fn tab_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let hosts = [host(cx), host(cx)];
    let keys: Vec<u64> = ws.update_in(cx, |ws, _, cx| {
        let make = |(name, h): (&str, &Arc<FakeHost>)| {
            let key = live_tab(ws, name, None, cx);
            fake(ws, key, h.clone());
            key
        };
        ["one", "two"].into_iter().zip(&hosts).map(make).collect()
    });
    // The tabs are signed in as "ops". A session that is another account's doesn't get their connection.
    for name in ["one", "two"] {
        edit(&ws, name, cx, |e| e.user = Some("ops".into()));
    }
    let lent = |name: &str, cx: &mut VisualTestContext| {
        ws.update(cx, |ws, cx| {
            let store = ws.store.as_ref().expect("store");
            let e = store.entries().iter().find(|e| e.name == name);
            let e = e.expect("session").clone();
            ws.monitor_link(&e, cx).map(|l| l.host)
        })
    };
    assert_eq!(lent("one", cx).as_deref(), Some("ops@one.example.test"));
    for other in [
        |e: &mut Entry| e.user = Some("admin".into()),
        |e: &mut Entry| e.port = Some(2222),
        |e: &mut Entry| e.jump = Some("bastion.example.test".into()),
        |e: &mut Entry| e.host = "other.example.test".into(),
    ] {
        let before = ws.read_with(cx, |ws, _| {
            let store = ws.store.as_ref().expect("store");
            let e = store.entries().iter().find(|e| e.name == "one");
            e.expect("session").clone()
        });
        edit(&ws, "one", cx, other);
        assert_eq!(lent("one", cx), None);
        edit(&ws, "one", cx, |e| *e = before.clone());
    }
    let v = watching(&ws, &[], cx);
    assert!(tries(&v, cx).is_empty(), "no sign-in of its own");
    pass(3, cx);
    for h in &hosts {
        assert!(h.asked().starts_with("(cs"));
    }

    // Sorted by a figure the rows change places, but not under the pointer.
    hosts[1].busy.store(80, Ordering::Release);
    hosts[0].busy.store(10, Ordering::Release);
    click("board-by-cpu", cx);
    let over = cx.debug_bounds("board-rows").expect("rows").center();
    cx.simulate_mouse_move(over, None, Modifiers::none());
    pass(25, cx);
    let order = |cx: &VisualTestContext| v.read_with(cx, |v, _| v.order.clone());
    assert_eq!(order(cx), [0, 1], "a press must not hit another host");
    cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, Modifiers::none());
    pass(12, cx);
    assert_eq!(order(cx), [1, 0]);

    // The keyboard: down to the second row, Enter comes to its tab; a held Enter does nothing.
    v.update_in(cx, |v, window, cx| window.focus(&v.focus, cx));
    cx.simulate_keystrokes("down down");
    v.read_with(cx, |v, _| assert_eq!(v.position(), Some(1)));
    assert!(cx.debug_bounds("board-detail").is_some());
    let enter = |held: bool, cx: &mut VisualTestContext| {
        cx.simulate_event(KeyDownEvent {
            keystroke: gpui::Keystroke::parse("enter").expect("key"),
            is_held: held,
            prefer_character_input: false,
        });
        cx.run_until_parked();
    };
    let active =
        |cx: &VisualTestContext| ws.read_with(cx, |ws, _| ws.tabs[ws.active_of(MAIN_STRIP)].key());
    enter(true, cx);
    assert_eq!(active(cx), v.entity_id().as_u64());
    enter(false, cx);
    assert_eq!(active(cx), keys[0]);
}

#[test]
fn a_wrong_password_goes_out_once() {
    in_profile(&format!("{CHILD}password_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_wrong_password_goes_out_once"]
fn password_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 8);
    let right = host(cx);
    let names: Vec<String> = (0..8).map(|i| format!("imported-{i:03}")).collect();
    // Six hosts of a login whose password is wrong, two of another that is right.
    let behind = |a: Option<&Arc<FakeHost>>| -> Vec<(&str, Fake)> {
        (names.iter().enumerate())
            .map(|(i, n)| {
                let fake = match i {
                    2 | 5 => Fake::Login("good", Some(right.clone())),
                    _ => Fake::Login("shared", a.cloned()),
                };
                (n.as_str(), fake)
            })
            .collect()
    };
    let v = watching(&ws, &behind(None), cx);
    pass(2000, cx);
    assert_eq!(sent(), 3, "the wrong one once, the right one at both");
    assert!(cx.debug_bounds("board-held").is_some());
    let faults = |v: &Entity<Board>, cx: &VisualTestContext| {
        v.read_with(cx, |v, _| {
            let of = |f: Fault| {
                let why = v.rows.iter().filter_map(|r| r.why.as_ref());
                why.filter(|w| w.fault == f && w.again.is_some()).count()
            };
            (of(Fault::SignIn), of(Fault::Held))
        })
    };
    assert_eq!(faults(&v, cx), (1, 5));
    // The button for all doesn't send it again, nor does another board.
    v.update(cx, |v, cx| v.retry_all(cx));
    pass(60, cx);
    ws.update_in(cx, |ws, window, cx| {
        let i = ws.tab_index(v.entity_id().as_u64()).expect("tab");
        ws.request_close(vec![i], window, cx)
    });
    drop(v);
    cx.run_until_parked();
    let v = watching(&ws, &behind(None), cx);
    pass(60, cx);
    assert_eq!(sent(), 2, "only the right one");
    assert_eq!(faults(&v, cx), (0, 6));

    // The button of one host: once more, for this host.
    let press = |v: &Entity<Board>, cx: &mut VisualTestContext| {
        let id = ids(&ws, cx)[0].clone();
        v.update(cx, |v, cx| {
            v.at = Some(id);
            cx.notify();
        });
        cx.run_until_parked();
        click("board-retry", cx);
        pass(60, cx);
    };
    press(&v, cx);
    assert_eq!((sent(), faults(&v, cx)), (1, (1, 5)));
    // The password is right now: the others follow.
    v.update(cx, |v, _| {
        v.fakes = (behind(Some(&right)).into_iter())
            .map(|(n, f)| (n.to_owned(), f))
            .collect();
    });
    press(&v, cx);
    assert_eq!((sent(), faults(&v, cx)), (6, (0, 0)));
    assert!(cx.debug_bounds("board-held").is_none());
}

/// On QA's small window everything can be reached, and with hosts that show figures the page has its columns.
#[test]
fn the_board_fits_a_small_window() {
    in_profile(&format!("{CHILD}small_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_board_fits_a_small_window"]
fn small_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 80);
    cx.simulate_resize(gpui::size(px(800.0), px(500.0)));
    let v = watching(&ws, &[], cx);
    v.update(cx, |v, cx| v.draw_made_up(cx));
    for (w, h) in [(800.0, 500.0), (1280.0, 800.0)] {
        cx.simulate_resize(gpui::size(px(w), px(h)));
        cx.run_until_parked();
        let rows = cx.debug_bounds("board-rows").expect("rows");
        // A press on them reaches them beside the notices, which stay until they are answered.
        v.update(cx, |v, cx| {
            v.at = Some(v.rows[3].entry.id.clone());
            cx.notify();
        });
        ws.update(cx, |ws, cx| {
            ws.push_toast("A made-up notice.".into(), cx);
        });
        cx.run_until_parked();
        let notices = cx.debug_bounds("toasts").expect("a notice");
        for part in ["board-retry", "board-open"] {
            let b = cx.debug_bounds(part).unwrap_or_else(|| panic!("{part}"));
            assert!(
                !notices.contains(&b.center()),
                "{part} {b:?}, notices {notices:?}"
            );
        }
        v.update(cx, |v, cx| {
            v.at = None;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(rows.size.height >= px(ROW_H * 3.0), "{w}x{h}: {rows:?}");
        for part in [
            "board-choose",
            "board-limit-disk",
            "board-by-cpu",
            "board-row-0",
        ] {
            let b = cx.debug_bounds(part).unwrap_or_else(|| panic!("{part}"));
            assert!(
                b.left() >= px(0.0) && b.right() <= px(w) && b.bottom() <= px(h),
                "{part} at {w}x{h}: {b:?}"
            );
        }
        assert!(
            cx.debug_bounds("board-row-79").is_none(),
            "only what is in sight is drawn"
        );
    }
    // The choice: the filter's keys move in the list, Enter ticks.
    click("board-choose", cx);
    let picked = |cx: &VisualTestContext| {
        v.read_with(cx, |v, _| v.choice.as_ref().expect("choice").picked.len())
    };
    assert_eq!(picked(cx), 80);
    cx.simulate_input("imported-07");
    v.read_with(cx, |v, _| {
        assert_eq!(v.choice.as_ref().expect("choice").found.len(), 10)
    });
    cx.simulate_keystrokes("down enter");
    assert_eq!(picked(cx), 79);
    cx.simulate_keystrokes("escape");
    assert!(v.read_with(cx, |v, _| v.choice.is_none()));
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.board_hosts.len()),
        80,
        "as it was"
    );
}

impl Board {
    /// Figures of made-up hosts, without asking any.
    fn draw_made_up(&mut self, cx: &mut Context<Self>) {
        use myxterm_monitor::proc::{Memory, Mount};
        self.pictured = true;
        let now = Duration::from_secs(60 * 170);
        self.born -= now;
        let ids: Vec<String> = self.rows.iter().map(|r| r.entry.id.clone()).collect();
        self.roll = Roll::default();
        self.roll.set(&ids);
        for (i, r) in self.rows.iter_mut().enumerate() {
            r.down();
            if i % 7 == 3 {
                self.roll.next(now, |_| true);
                r.why = Some(Why::new(Fault::Network, tr!("It can't be reached.")));
                self.roll.failed(&r.entry.id, Fault::Network, false, now);
                continue;
            }
            let wave = |m: usize| ((m * (i + 3)) as f32 / 23.0).sin().abs() * 0.6;
            for m in (0..170).filter(|m| !(60..75).contains(m)) {
                let busy = if i == 2 { 0.95 } else { wave(m) };
                let b = Brief {
                    cpu: Some(busy),
                    load: Some([busy * 4.0, 1.0, 1.0].map(Into::into)),
                    memory: Some(Memory {
                        total: 16 << 30,
                        used: (4 + i as u64 % 9) << 30,
                        ..Memory::default()
                    }),
                    disk: Some(Mount {
                        source: "/dev/vda1".into(),
                        path: "/srv".into(),
                        total: 100 << 30,
                        used: 50 << 30,
                        percent: if i == 4 { 93 } else { 30 + i as u8 % 40 },
                    }),
                    net: Some((f64::from(busy) * 9e5, f64::from(busy) * 4e6)),
                };
                let at = Duration::from_secs(60 * m as u64);
                r.trail.add(at, &b);
                r.alarm.feed(at, &b, &self.limits);
                r.brief = Some(b);
            }
            (r.fresh, r.phase) = (true, Phase::Running);
            self.roll.next(now, |_| true);
            self.roll.up(&r.entry.id);
        }
        self.at = ids.get(4).cloned();
        self.arrange();
        cx.notify();
    }
}

#[cfg(target_os = "macos")]
impl Workspace {
    /// The board with made-up figures of the saved sessions.
    pub(in crate::workspace) fn board_for_picture(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = self.store.as_ref().expect("store");
        let ids = store.entries().iter().map(|e| e.id.clone()).collect();
        self.open_board(ids, window, cx);
        let view = self.tabs.iter().find_map(|t| match t {
            Tab::Board(v) => Some(v.clone()),
            _ => None,
        });
        let entries = self.session_snapshot();
        view.expect("the board").update(cx, |v, cx| {
            v.choice = None;
            let own = |e: Entry| (e.clone(), myxterm_sessions::Resolved::own(&e));
            v.rows = (entries.into_iter().map(own))
                .map(|(e, s)| Row::new(e, s))
                .collect();
            v.draw_made_up(cx);
        });
    }
}
