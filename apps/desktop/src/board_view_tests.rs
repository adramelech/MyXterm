//! Which hosts the board asks, when, and what its rows say, with made-up hosts. Release-gate cases of UI_SPEC §5 for
//! PROD.

use super::super::close_guard_ui_tests::live_tab;
use super::super::hosts_ui_tests::{in_profile, open};
use super::super::sidebar_monitor::tests::{click, fake, front, pass};
use super::*;
use crate::monitor::tests::Host as FakeHost;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use std::sync::atomic::Ordering;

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
    click("board-watch", cx);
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

    // Another tab in front: one answer may be on its way, then nothing at all; the connections go.
    front(&ws, 0, cx);
    pass(12, cx);
    (a.asked(), b.asked());
    pass(150, cx);
    assert_eq!((a.asked(), b.asked()), (")".into(), ")".into()));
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
    v.update(cx, |v, cx| v.retry(Some(&id), cx));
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

    // PROD hosts are watched once the setting says so; a deleted session leaves the board.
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
    pass(1, cx);
    assert_eq!(tries(&v, cx), ["imported-000"]);
    assert_eq!(v.read_with(cx, |v, _| v.rows.len()), 4);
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
fn wrong_passwords_stop_after_three() {
    in_profile(&format!("{CHILD}password_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by wrong_passwords_stop_after_three"]
fn password_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 6);
    let names: Vec<String> = (0..6).map(|i| format!("imported-{i:03}")).collect();
    for n in &names {
        edit(&ws, n, cx, |e| e.credential = Some("shared".into()));
    }
    let behind: Vec<_> = (names.iter())
        .map(|n| (n.as_str(), Fake::Fails(Fault::SignIn)))
        .collect();
    let v = watching(&ws, &behind, cx);
    pass(2000, cx);
    assert_eq!(tries(&v, cx), names[..3]);
    assert!(cx.debug_bounds("board-held").is_some());
    // By hand three more, not six.
    v.update(cx, |v, cx| v.retry(None, cx));
    pass(60, cx);
    assert_eq!(tries(&v, cx).len(), 3);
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
                self.roll.next(now, |_| false);
                r.why = Some(Why::new(Fault::Network, tr!("It can't be reached.")));
                self.roll.failed(&r.entry.id, Fault::Network, now);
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
            self.roll.next(now, |_| false);
            self.roll.up(&r.entry.id);
        }
        self.at = ids.get(4).cloned();
        self.arrange();
        cx.notify();
    }
}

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
            v.rows = entries.into_iter().map(Row::new).collect();
            v.draw_made_up(cx);
        });
    }
}
