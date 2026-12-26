//! The figures in the status bar with made-up hosts: whose they are, when a host is asked for them, and what a draw of
//! them costs. Release-gate cases of UI_SPEC §5 for PROD.

use super::super::close_guard_ui_tests::live_tab_in;
use super::super::hosts_ui_tests::{in_profile, open};
use super::super::sidebar_history::Side;
use super::super::sidebar_monitor::tests::{click, fake, front, pass, tab, view_of};
use super::super::tab_window::hooks::renders;
use super::*;
use crate::monitor::tests::Host as FakeHost;
use gpui::{TestAppContext, VisualTestContext, WindowVisibility};
use std::sync::Arc;
use std::sync::atomic::Ordering;

const CHILD: &str = "workspace::status_monitor::tests::";

/// A workspace as it is after the first start: the setting on, the panel closed.
fn bar(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (ws, cx) = open(cx, 2);
    cx.simulate_resize(gpui::size(px(1600.0), px(900.0)));
    ws.update(cx, |ws, _| {
        // The launch update check draws whenever it likes.
        ws.upd_timer = None;
        assert!(ws.monitor_bar, "on by default");
        assert!(!ws.side_shown(Side::Monitor));
    });
    cx.run_until_parked();
    (ws, cx)
}

/// Start was pressed for the session of tab `key` before.
fn agreed(ws: &Entity<Workspace>, name: &str, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, cx| {
        let store = ws.store.as_ref().expect("store");
        let e = (store.entries().iter()).find(|e| e.name == name);
        let e = e.expect("session");
        ws.monitor_hosts.push(format!("{} {}:22", e.id, e.host));
        cx.notify();
    });
    cx.run_until_parked();
}

/// A watched host whose CPUs are `busy` percent busy.
fn watched(
    ws: &Entity<Workspace>,
    name: &str,
    busy: u64,
    cx: &mut VisualTestContext,
) -> (u64, Arc<FakeHost>) {
    let (key, host) = tab(ws, name, None, cx);
    host.busy.store(busy, Ordering::Release);
    agreed(ws, name, cx);
    pass(5, cx);
    (key, host)
}

/// What the draws since the last call showed: the pane whose host stood there, and the figures beside it.
fn frames(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(EntityId, Option<String>)> {
    ws.update(cx, |ws, cx| {
        (ws.monitor.bar).update(cx, |b, _| std::mem::take(&mut b.frames))
    })
}

const NOTHING: &str = "\u{2013} \u{2013} \u{2013} \u{2013}";

#[test]
fn the_figures_are_the_front_hosts_own_and_never_old() {
    in_profile(&format!("{CHILD}own_child"));
}

/// TAB_LOOK_R1 M10.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_figures_are_the_front_hosts_own_and_never_old"]
fn own_child(cx: &mut TestAppContext) {
    let (ws, cx) = bar(cx);
    let (a, one) = watched(&ws, "one", 10, cx);
    let (b, _two) = watched(&ws, "two", 90, cx);
    let (pa, pb) = ws.read_with(cx, |ws, _| {
        (view_of(ws, a).entity_id(), view_of(ws, b).entity_id())
    });
    let own = |f: &[(EntityId, Option<String>)], pane: EntityId, cpu: &str| {
        assert!(!f.is_empty());
        for (p, shown) in f {
            assert_eq!(*p, pane, "the host in front");
            let shown = shown.as_deref().expect("room for figures");
            // The share of the CPUs needs two answers.
            let first = shown.split(' ').next().expect("CPU");
            assert!([UNKNOWN, cpu].contains(&first), "{shown}");
        }
        assert_eq!(f[0].1.as_deref(), Some(NOTHING), "first nothing at all");
        let last = f.last().expect("a draw").1.as_deref().expect("figures");
        assert!(last.starts_with(cpu) && last.contains("25% 80%"), "{last}");
    };
    frames(&ws, cx);
    // Within the same two seconds, so that the monitor of the other one still runs.
    for _ in 0..2 {
        front(&ws, a, cx);
        pass(6, cx);
        own(&frames(&ws, cx), pa, "10%");
        front(&ws, b, cx);
        pass(6, cx);
        own(&frames(&ws, cx), pb, "90%");
    }

    // A split: they follow the pane with the keyboard.
    front(&ws, a, cx);
    ws.update(cx, |ws, cx| {
        let (view, session) = {
            let Tab::Terminal(t) = &ws.tabs[ws.tab_index(b).expect("tab")] else {
                panic!("terminal tab")
            };
            (t.pane().view.clone(), t.pane().session.clone())
        };
        let i = ws.tab_index(a).expect("tab");
        let Tab::Terminal(t) = &mut ws.tabs[i] else {
            panic!("terminal tab")
        };
        t.panes.push(Pane {
            view,
            session,
            files: None,
            conn: None,
            link: None,
            dock: Some(false),
            auto_dock: false,
            member: Member::IDLE,
            guard: Guard::None,
        });
        cx.notify();
    });
    pass(4, cx);
    for (i, pane, cpu) in [(1, pb, "90%"), (0, pa, "10%"), (1, pb, "90%")] {
        frames(&ws, cx);
        ws.update(cx, |ws, cx| {
            let at = ws.tab_index(a).expect("tab");
            if let Tab::Terminal(t) = &mut ws.tabs[at] {
                t.focused = i;
            }
            cx.notify();
        });
        pass(6, cx);
        own(&frames(&ws, cx), pane, cpu);
    }

    // The other host falls silent: what it said last isn't what it does now, and the second time it is given up.
    let focus = |i: usize, cx: &mut VisualTestContext| {
        ws.update(cx, |ws, cx| {
            let at = ws.tab_index(a).expect("tab");
            if let Tab::Terminal(t) = &mut ws.tabs[at] {
                t.focused = i;
            }
            cx.notify();
        })
    };
    focus(0, cx);
    pass(6, cx);
    own(&frames(&ws, cx), pa, "10%");
    *one.silent.lock().expect("silent") = "s".into();
    pass(15, cx);
    let shown = frames(&ws, cx);
    assert_eq!(shown.last().expect("draw").1.as_deref(), Some(NOTHING));
    pass(15, cx);
    let shown = frames(&ws, cx);
    assert_eq!(
        shown.last().expect("draw").1,
        None,
        "the reason is the button's"
    );
    focus(1, cx);
    pass(6, cx);
    own(&frames(&ws, cx), pb, "90%");

    // The link drops: no digit in the frame that says so, nor later.
    frames(&ws, cx);
    let view = ws.read_with(cx, |ws, _| view_of(ws, b));
    view.update(cx, |v, cx| v.lose_for_test(cx));
    pass(5, cx);
    let after = frames(&ws, cx);
    assert!(!after.is_empty() && after.iter().all(|(p, f)| *p == pb && f.is_none()));
    assert!(cx.debug_bounds("status-cpu").is_none());
    assert!(
        cx.debug_bounds("status-monitor").is_some(),
        "the button stays"
    );
}

/// Drawn beside another pane than it was offered for: nothing.
#[gpui::test]
fn figures_offered_for_another_pane_are_dropped(cx: &mut TestAppContext) {
    let ids = [0, 1, 2].map(|_| cx.new(|_| ()).entity_id());
    let bar = cx.new(|_| MonitorBar::new(WeakEntity::new_invalid()));
    bar.update(cx, |b, cx| {
        b.offer(Offer {
            figures: true,
            at: Some((ids[0], ids[2])),
            ..Offer::default()
        });
        let brief = Brief {
            cpu: Some(0.1),
            ..Brief::default()
        };
        assert!(!b.heard(ids[2], Some(brief.clone()), cx), "drawn");
        assert!(b.heard(ids[2], Some(brief.clone()), cx), "nothing new");
        assert!(b.beside(ids[0]) && b.readout.brief().is_some());
        assert_eq!(
            b.spoken(),
            "Host monitor. CPU 10%, memory \u{2013}, fullest disk \u{2013}, network \u{2013}"
        );
        assert!(!b.beside(ids[1]) && b.readout.brief().is_none());
        assert!(!b.heard(ids[2], Some(brief), cx) && b.readout.brief().is_none());
    });
}

#[test]
fn the_bar_asks_no_host_the_panel_would_not() {
    in_profile(&format!("{CHILD}asks_child"));
}

/// TAB_LOOK_R1 M11, UI_SPEC §5.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_bar_asks_no_host_the_panel_would_not"]
fn asks_child(cx: &mut TestAppContext) {
    let (ws, cx) = bar(cx);
    // Never started: not asked, and no room for figures.
    let (_, new) = tab(&ws, "new", None, cx);
    pass(10, cx);
    assert_eq!(new.asked(), "");
    assert!(cx.debug_bounds("status-figures").is_none());

    // PROD: even one that was remembered as something else waits for Start in its tab.
    let (p, db) = tab(&ws, "db", Some("prod"), cx);
    agreed(&ws, "db", cx);
    pass(10, cx);
    assert_eq!(db.asked(), "");
    assert!(cx.debug_bounds("status-figures").is_none());
    click("status-monitor", cx);
    assert_eq!(db.asked(), "", "the button only opens the panel");
    assert!(
        cx.debug_bounds("monitor-asks-with-bar").is_some(),
        "said before Start: asked with the panel closed too"
    );
    click("monitor-start", cx);
    ws.update(cx, |ws, cx| {
        ws.monitor.set_processes(true);
        ws.toggle_side_panel(Side::Monitor, cx)
    });
    pass(5, cx);
    db.asked();
    pass(10, cx);
    let asked = db.asked();
    assert_eq!(
        asked, "sssss",
        "goes on with the panel closed, without the process list"
    );
    assert!(cx.debug_bounds("status-cpu").is_some());
    // Another tab of the same session waits for its own.
    let (_, again) = {
        let key = ws.update_in(cx, |ws, window, cx| {
            let key = super::super::close_guard_ui_tests::live_tab(ws, "db2", Some("prod"), cx);
            fake(ws, key, db.clone());
            ws.activate(ws.tab_index(key).expect("tab"), window, cx);
            key
        });
        cx.run_until_parked();
        (key, db.clone())
    };
    pass(3, cx);
    again.asked();
    pass(10, cx);
    assert_eq!(again.asked(), "");
    assert!(cx.debug_bounds("status-figures").is_none());
    // Turned off for PROD: what runs ends.
    front(&ws, p, cx);
    pass(3, cx);
    ws.update(cx, |ws, cx| {
        ws.monitor_prod = false;
        cx.notify();
    });
    pass(3, cx);
    assert!(db.asked().ends_with(')'));
    assert!(cx.debug_bounds("status-figures").is_none());

    // Remembered: asked while its tab is in front and the window can be seen, with the panel closed.
    let (web, host) = watched(&ws, "web", 10, cx);
    assert!(host.asked().starts_with("(csmd"));
    pass(10, cx);
    assert_eq!(host.asked(), "sssss");
    cx.simulate_visibility_change(WindowVisibility::Hidden);
    pass(3, cx);
    host.asked();
    // Something may still draw, for instance output.
    for _ in 0..10 {
        ws.update(cx, |_, cx| cx.notify());
        pass(1, cx);
    }
    assert_eq!(host.asked(), "", "hidden");
    frames(&ws, cx);
    cx.simulate_visibility_change(WindowVisibility::Visible);
    pass(4, cx);
    assert!(host.asked().starts_with('s'), "seen again");
    let shown = frames(&ws, cx);
    assert_eq!(shown[0].1.as_deref(), Some(NOTHING), "nothing old");
    assert!(
        shown
            .last()
            .expect("draw")
            .1
            .as_deref()
            .expect("figures")
            .starts_with("10%")
    );
    // Another tab in front; the Settings page; the setting off.
    front(&ws, p, cx);
    pass(3, cx);
    host.asked();
    pass(10, cx);
    assert_eq!(host.asked(), "", "in the background");
    front(&ws, web, cx);
    pass(5, cx);
    assert!(cx.debug_bounds("status-cpu").is_some());
    ws.update(cx, |ws, cx| ws.toggle_monitor_bar(cx));
    pass(3, cx);
    host.asked();
    pass(10, cx);
    assert_eq!(host.asked(), "", "the setting is off");
    assert!(cx.debug_bounds("status-figures").is_none());
    assert!(!crate::app_settings::load().0.monitor_bar);
}

#[test]
fn a_host_that_cannot_be_watched_and_a_container_show_no_figures() {
    in_profile(&format!("{CHILD}none_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_host_that_cannot_be_watched_and_a_container_show_no_figures"]
fn none_child(cx: &mut TestAppContext) {
    let (ws, cx) = bar(cx);
    let tip = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
        ws.update(cx, |ws, cx| ws.monitor.bar.read(cx).tip())
    };
    // OpenSSH in front of a menu: the panel's own reason, no dashes.
    let (_, sw) = tab(&ws, "sw", None, cx);
    *sw.greeting.lock().expect("greeting") = "% Invalid input\n";
    agreed(&ws, "sw", cx);
    pass(30, cx);
    assert_eq!(sw.asked(), "()");
    assert!(cx.debug_bounds("status-figures").is_none());
    assert!(tip(&ws, cx).contains("doesn't answer like a Linux shell"));
    // Not even OpenSSH.
    let (_, cisco) = tab(&ws, "cisco", None, cx);
    *cisco.software.lock().expect("software") = "SSH-2.0-Cisco-1.25";
    agreed(&ws, "cisco", cx);
    pass(5, cx);
    assert_eq!(cisco.asked(), "");
    assert!(tip(&ws, cx).contains("Not supported"));

    // In a container the figures would be read as the container's.
    let host = FakeHost::new(cx);
    ws.update_in(cx, |ws, window, cx| {
        let place = myxterm_containers::Place {
            engine: myxterm_containers::Engine::Docker,
            id: myxterm_containers::Id::new(&"a".repeat(64)).expect("id"),
            name: "nginx".into(),
            what: myxterm_containers::What::Shell,
        };
        let key = live_tab_in(ws, "docker", None, Some(place), cx);
        fake(ws, key, host.clone());
        ws.activate(ws.tab_index(key).expect("tab"), window, cx);
    });
    agreed(&ws, "docker", cx);
    pass(10, cx);
    assert_eq!(host.asked(), "");
    assert!(cx.debug_bounds("status-figures").is_none());

    // No button on a page without a host.
    ws.update_in(cx, |ws, window, cx| ws.activate(0, window, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("status-monitor").is_none());
}

#[test]
fn figures_give_way_whole_and_before_the_host() {
    in_profile(&format!("{CHILD}narrow_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by figures_give_way_whole_and_before_the_host"]
fn narrow_child(cx: &mut TestAppContext) {
    let (ws, cx) = bar(cx);
    watched(&ws, "a-host-with-a-long-name", 10, cx);
    let whole = cx.debug_bounds("status-host").expect("host").size.width;
    let mut seen = std::collections::BTreeSet::new();
    for w in (320..=1600).rev().step_by(20) {
        cx.simulate_resize(gpui::size(px(w as f32), px(900.0)));
        cx.run_until_parked();
        let row = cx.debug_bounds("status-figures").expect("figures");
        let n = (IDS.iter())
            .take_while(|id| {
                let b = cx.debug_bounds(id).expect("figure");
                b.top() < row.bottom()
            })
            .count();
        for id in &IDS[..n] {
            let b = cx.debug_bounds(id).expect("figure");
            assert!(b.right() <= row.right() + px(0.5), "{id} is whole at {w}");
        }
        for id in &IDS[n..] {
            let b = cx.debug_bounds(id).expect("figure");
            assert!(b.top() >= row.bottom(), "{id} is gone at {w}");
        }
        let host = cx.debug_bounds("status-host").expect("host").size.width;
        if n > 0 {
            assert_eq!(host, whole, "{n} figures at {w}, the host is whole");
        }
        let button = cx.debug_bounds("status-monitor").expect("button");
        assert_eq!((button.size.width, button.top()), (px(BUTTON), row.top()));
        seen.insert(n);
    }
    assert_eq!(seen.into_iter().collect::<Vec<_>>(), [0, 1, 2, 3, 4]);
}

#[test]
fn the_same_figures_draw_nothing_and_new_ones_move_nothing() {
    in_profile(&format!("{CHILD}draws_child"));
}

/// TAB_LOOK_R1 S7.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_same_figures_draw_nothing_and_new_ones_move_nothing"]
fn draws_child(cx: &mut TestAppContext) {
    let (ws, cx) = bar(cx);
    let (_, host) = watched(&ws, "one", 5, cx);
    pass(10, cx);
    let main = ws.read_with(cx, |ws, _| ws.main.window_id());
    host.asked();
    let n = renders(main);
    pass(10, cx);
    assert_eq!(host.asked().replace("cmd", ""), "sssss");
    assert!(renders(main) - n <= 1, "at most the draw of every 30 s");
    pass(110, cx);
    let drawn = renders(main) - n;
    assert!((3..=6).contains(&drawn), "but one each 30 s: {drawn}");

    let at = IDS.map(|id| cx.debug_bounds(id).expect("figure"));
    let n = renders(main);
    host.busy.store(100, Ordering::Release);
    pass(2, cx);
    assert_eq!(renders(main) - n, 1, "one draw for one answer");
    assert!(
        frames(&ws, cx)
            .last()
            .expect("draw")
            .1
            .as_deref()
            .expect("figures")
            .starts_with("100%")
    );
    assert_eq!(
        IDS.map(|id| cx.debug_bounds(id).expect("figure")),
        at,
        "nothing moved"
    );
}

#[test]
fn a_figure_and_the_command_open_the_panel() {
    in_profile(&format!("{CHILD}open_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_figure_and_the_command_open_the_panel"]
fn open_child(cx: &mut TestAppContext) {
    let (ws, cx) = bar(cx);
    let (a, _host) = watched(&ws, "one", 5, cx);
    let open = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.side_shown(Side::Monitor));
    click("status-cpu", cx);
    assert!(open(cx));
    let view = ws.read_with(cx, |ws, _| view_of(ws, a));
    cx.update(|w, cx| assert!(view.focus_handle(cx).is_focused(w), "the keyboard stays"));
    cx.dispatch_action(ToggleMonitorPanel);
    assert!(!open(cx));
    cx.dispatch_action(ToggleMonitorPanel);
    assert!(open(cx));
    pass(3, cx);
    // Beside Stop: the setting.
    ws.read_with(cx, |ws, _| ws.monitor.scroll_down());
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    click("monitor-in-bar", cx);
    assert!(cx.debug_bounds("status-figures").is_none());
    assert!(!crate::app_settings::load().0.monitor_bar);
}

/// Not a check: what an answer that changes the figures costs with 2000 sessions, against a draw without them.
#[test]
#[ignore = "a measurement, run by hand"]
fn cost_of_the_figures() {
    in_profile(&format!("{CHILD}cost_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by cost_of_the_figures"]
fn cost_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2_000);
    ws.update(cx, |ws, cx| ws.toggle_monitor_bar(cx));
    cx.simulate_resize(gpui::size(px(1400.0), px(900.0)));
    let (_, _host) = watched(&ws, "one", 5, cx);
    let mut median = |of: &mut dyn FnMut(usize, &mut VisualTestContext)| {
        let mut all: Vec<_> = (0..400)
            .map(|i| {
                let from = std::time::Instant::now();
                of(i, cx);
                cx.run_until_parked();
                from.elapsed()
            })
            .collect();
        all.sort();
        (all[40], all[200], all[380])
    };
    let off = median(&mut |_, cx| ws.update(cx, |_, cx| cx.notify()));
    median(&mut |i, cx| {
        if i == 0 {
            ws.update(cx, |ws, cx| ws.toggle_monitor_bar(cx))
        }
    });
    let on = median(&mut |_, cx| ws.update(cx, |_, cx| cx.notify()));
    let news = |i: usize, vary: bool, cx: &mut VisualTestContext| {
        ws.update(cx, |ws, cx| {
            ws.monitor.bar.update(cx, |b, cx| {
                let m = b.readout.at().expect("pointed").1;
                let cpu = if vary { (i % 100) as f32 / 100.0 } else { 0.5 };
                let brief = Brief {
                    cpu: Some(cpu),
                    net: Some((1000.0, 2000.0)),
                    ..Brief::default()
                };
                b.heard(m, Some(brief), cx);
            })
        })
    };
    let changed = median(&mut |i, cx| news(i, true, cx));
    let same = median(&mut |i, cx| news(i, false, cx));
    println!(
        "p10, median, p95: a draw, figures off {off:?}, on {on:?}; an answer that changes them {changed:?}, that doesn't {same:?}"
    );
}
