//! Which hosts are asked, by the panel's buttons and the tabs in front, with made-up hosts. Release-gate cases of
//! UI_SPEC §5 for PROD.

use super::super::close_guard_ui_tests::live_tab;
use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use crate::monitor::tests::Host as FakeHost;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use std::sync::atomic::Ordering;
use std::time::Duration;

const CHILD: &str = "workspace::sidebar_monitor::tests::";

/// A tab of a new session named `name`, in front, on a made-up host.
pub(in crate::workspace) fn tab(
    ws: &Entity<Workspace>,
    name: &str,
    env: Option<&str>,
    cx: &mut VisualTestContext,
) -> (u64, Arc<FakeHost>) {
    let host = FakeHost::new(cx);
    let key = ws.update_in(cx, |ws, window, cx| {
        let key = live_tab(ws, name, env, cx);
        fake(ws, key, host.clone());
        ws.activate(ws.tab_index(key).expect("tab"), window, cx);
        key
    });
    cx.run_until_parked();
    (key, host)
}

/// Tab `key` is on `host` from now on.
pub(in crate::workspace) fn fake(ws: &mut Workspace, key: u64, host: Arc<FakeHost>) {
    let id = view_of(ws, key).entity_id();
    ws.monitor.fakes.push((id, host));
}

pub(in crate::workspace) fn view_of(ws: &Workspace, key: u64) -> Entity<TerminalView> {
    match &ws.tabs[ws.tab_index(key).expect("tab")] {
        Tab::Terminal(t) => t.panes[0].view.clone(),
        _ => panic!("terminal tab"),
    }
}

pub(in crate::workspace) fn front(ws: &Entity<Workspace>, key: u64, cx: &mut VisualTestContext) {
    ws.update_in(cx, |ws, window, cx| {
        ws.activate(ws.tab_index(key).expect("tab"), window, cx)
    });
    cx.run_until_parked();
}

pub(in crate::workspace) fn click(what: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(what).expect(what).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

pub(in crate::workspace) fn pass(secs: u64, cx: &mut VisualTestContext) {
    for _ in 0..secs {
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    }
}

/// The drawn head's name and PROD mark, and the phase of the host in front.
fn shown(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (String, bool, Option<Phase>) {
    ws.update(cx, |ws, cx| {
        let (label, prod, _) = ws.monitor_body(cx);
        let phase = match ws.monitor_front(cx) {
            Front::Host(h) => ws.monitor_of(&h).map(|w| w.monitor.read(cx).phase.clone()),
            Front::None(..) => None,
        };
        (label, prod, phase)
    })
}

/// The switch of session `name`, as the session editor sets it.
fn say(ws: &Entity<Workspace>, name: &str, on: bool, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, cx| {
        let store = ws.store.as_mut().expect("store");
        let e = (store.entries().iter()).find(|e| e.name == name);
        let mut e = e.expect("session").clone();
        e.ssh.no_monitor = !on;
        store.update(e).expect("update");
        cx.notify();
    });
    cx.run_until_parked();
}

fn off(ws: &Entity<Workspace>, name: &str, cx: &mut VisualTestContext) -> bool {
    ws.read_with(cx, |ws, _| {
        let store = ws.store.as_ref().expect("store");
        let e = (store.entries().iter()).find(|e| e.name == name);
        e.expect("session").ssh.no_monitor
    })
}

#[test]
fn the_host_in_front_is_asked_until_stop() {
    in_profile(&format!("{CHILD}start_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_host_in_front_is_asked_until_stop"]
fn start_child(cx: &mut TestAppContext) {
    // Real threads (the check for updates) may wake while it waits.
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 2);
    // With the figures in the status bar it is asked without the panel too: status_monitor_tests.
    ws.update(cx, |ws, cx| ws.toggle_monitor_bar(cx));
    let (a, one) = tab(&ws, "one", None, cx);
    pass(5, cx);
    assert_eq!(one.asked(), "", "nobody looks");
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Monitor, cx));
    cx.simulate_resize(gpui::size(px(1024.0), px(900.0)));
    cx.run_until_parked();
    assert_eq!(one.asked(), "(csmd", "by itself");
    pass(6, cx);
    assert_eq!(one.asked(), "sss");
    let (label, prod, phase) = shown(&ws, cx);
    assert_eq!(
        (label.as_str(), prod, phase),
        ("ops@one.example.test", false, Some(Phase::Running))
    );
    assert!(cx.debug_bounds("monitor-start").is_none());

    // Another host in front: nothing of the first one is left on screen.
    let (b, two) = tab(&ws, "two", None, cx);
    assert_eq!(shown(&ws, cx).0, "ops@two.example.test");
    assert!(two.asked().starts_with("(cs"));
    pass(5, cx);
    one.asked();
    pass(100, cx);
    assert_eq!(one.asked(), ")", "a minute out of sight");

    // Hidden, there are no questions.
    front(&ws, a, cx);
    assert!(one.asked().starts_with("(cs"));
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Monitor, cx));
    pass(5, cx);
    one.asked();
    pass(20, cx);
    assert_eq!(one.asked(), "");
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Monitor, cx));
    cx.run_until_parked();
    assert_eq!(one.asked(), "s");

    // Stop ends it, is written into the session, and holds for its next connection. The other session goes on.
    let scroll = ws.read_with(cx, |ws, _| ws.monitor.scroll.clone());
    scroll.scroll_to_bottom();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    click("monitor-stop", cx);
    assert_eq!(one.asked(), ")");
    assert!(off(&ws, "one", cx) && !off(&ws, "two", cx));
    let again = FakeHost::new(cx);
    ws.update(cx, |ws, cx| {
        let id = view_of(ws, a).entity_id();
        ws.monitor.fakes.retain(|(i, _)| *i != id);
        ws.monitor.fakes.push((id, again.clone()));
        cx.notify();
    });
    front(&ws, b, cx);
    two.asked();
    pass(4, cx);
    assert!(two.asked().contains('s'));
    front(&ws, a, cx);
    pass(5, cx);
    assert_eq!(again.asked(), "");
    assert_eq!(shown(&ws, cx).2, None);

    // Start turns it on again, for the session too; the session's own switch ends it at once.
    click("monitor-start", cx);
    assert_eq!(again.asked(), "(csmd");
    assert!(!off(&ws, "one", cx));
    say(&ws, "one", false, cx);
    pass(1, cx);
    assert!(again.asked().ends_with(')'));
    pass(10, cx);
    assert_eq!(again.asked(), "");
    say(&ws, "one", true, cx);
    pass(1, cx);
    assert!(again.asked().starts_with("(cs"));
}

/// Without a saved session there is nothing to write Stop into: it holds for the connection.
#[test]
fn stop_holds_for_an_unsaved_connection() {
    in_profile(&format!("{CHILD}unsaved_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by stop_holds_for_an_unsaved_connection"]
fn unsaved_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    let (a, one) = tab(&ws, "one", None, cx);
    ws.update(cx, |ws, cx| {
        let at = ws.tab_index(a).expect("tab");
        if let Tab::Terminal(t) = &mut ws.tabs[at] {
            t.panes[0].session = None;
        }
        cx.notify();
    });
    pass(4, cx);
    assert!(one.asked().starts_with("(cs"));
    ws.update(cx, |ws, cx| ws.stop_monitor(cx));
    pass(1, cx);
    assert!(one.asked().ends_with(')'));
    let (_, _two) = tab(&ws, "two", None, cx);
    front(&ws, a, cx);
    pass(10, cx);
    assert_eq!(one.asked(), "");
    assert!(!off(&ws, "one", cx), "it isn't that session's tab");
    // The next connection is asked again.
    let again = FakeHost::new(cx);
    ws.update(cx, |ws, cx| {
        ws.monitor.fakes[0].1 = again.clone();
        one.ready.store(false, Ordering::Release);
        cx.notify();
    });
    pass(3, cx);
    assert!(again.asked().starts_with("(cs"));
}

#[test]
fn a_device_is_not_asked_twice() {
    in_profile(&format!("{CHILD}device_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_device_is_not_asked_twice"]
fn device_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Monitor, cx));
    cx.simulate_resize(gpui::size(px(1024.0), px(900.0)));
    // Neither is asked before the test has said what it is.
    let device = |software: &'static str, name: &str, cx: &mut VisualTestContext| {
        let host = FakeHost::new(cx);
        *host.software.lock().expect("software") = software;
        *host.greeting.lock().expect("greeting") = "% Invalid input\n";
        let key = ws.update_in(cx, |ws, window, cx| {
            let key = live_tab(ws, name, None, cx);
            fake(ws, key, host.clone());
            ws.activate(ws.tab_index(key).expect("tab"), window, cx);
            key
        });
        cx.run_until_parked();
        (key, host)
    };
    let (_, cisco) = device("SSH-2.0-Cisco-1.25", "cisco", cx);
    pass(10, cx);
    assert_eq!(cisco.asked(), "");
    assert!(
        cx.debug_bounds("monitor-start").is_none(),
        "not even offered"
    );

    // OpenSSH, but a menu answers.
    let (a, sw) = device("SSH-2.0-OpenSSH_7.4", "sw", cx);
    pass(30, cx);
    assert_eq!(sw.asked(), "()", "once");
    assert!(matches!(
        shown(&ws, cx).2,
        Some(Phase::Stopped(Stopped::NotAShell(_)))
    ));
    let kept = crate::app_settings::load().0.monitor_not;
    assert!(kept.len() == 1 && kept[0].ends_with(" sw.example.test:22"));
    let (_, _other) = tab(&ws, "other", None, cx);
    front(&ws, a, cx);
    pass(30, cx);
    assert_eq!(sw.asked(), "");
    // Its next connection isn't asked, only offered.
    let again = FakeHost::new(cx);
    ws.update(cx, |ws, cx| {
        let id = view_of(ws, a).entity_id();
        let i = (ws.monitor.fakes.iter()).position(|(p, _)| *p == id);
        ws.monitor.fakes[i.expect("fake")].1 = again.clone();
        sw.ready.store(false, Ordering::Release);
        cx.notify();
    });
    pass(10, cx);
    assert_eq!(again.asked(), "");
    click("monitor-start", cx);
    assert!(again.asked().starts_with("(cs"));
    assert!(crate::app_settings::load().0.monitor_not.is_empty());
}

/// Settings > Security: PROD hosts are asked as any other, or not at all.
#[test]
fn prod_hosts_are_asked_unless_settings_says_no() {
    in_profile(&format!("{CHILD}prod_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by prod_hosts_are_asked_unless_settings_says_no"]
fn prod_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Monitor, cx));
    let (_, db) = tab(&ws, "db", Some("prod"), cx);
    assert!(db.asked().starts_with("(cs"));
    let (label, prod, _) = shown(&ws, cx);
    assert_eq!((label.as_str(), prod), ("ops@db.example.test", true));

    // Turned off: what runs ends, and there is no Start.
    ws.update(cx, |ws, cx| {
        ws.monitor_prod = false;
        cx.notify();
    });
    pass(3, cx);
    assert!(db.asked().ends_with(')'));
    assert!(cx.debug_bounds("monitor-start").is_none());
    ws.update(cx, |ws, cx| {
        let Front::Host(h) = ws.monitor_front(cx) else {
            panic!("host")
        };
        ws.start_monitor(&h.link, true, cx);
    });
    pass(3, cx);
    assert_eq!(db.asked(), "");

    // A session that becomes PROD while it is watched.
    let (_, web) = tab(&ws, "web", None, cx);
    assert!(web.asked().starts_with("(cs"));
    ws.update(cx, |ws, cx| {
        let store = ws.store.as_mut().expect("store");
        let e = store.entries().iter().find(|e| e.name == "web");
        let mut e = e.expect("web").clone();
        e.environment = Some("prod".into());
        store.update(e).expect("update");
        cx.notify();
    });
    pass(3, cx);
    assert!(web.asked().ends_with(')'));
    pass(5, cx);
    assert_eq!(web.asked(), "");
    assert!(!prod_allowed(true, true) && !prod_allowed(false, false) && prod_allowed(true, false));
}

/// Two tabs on one connection: one channel, one `df`.
#[test]
fn tabs_that_share_a_connection_share_its_monitor() {
    in_profile(&format!("{CHILD}shared_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by tabs_that_share_a_connection_share_its_monitor"]
fn shared_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    let host = FakeHost::new(cx);
    *host.silent.lock().expect("silent") = "d".into();
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Monitor, cx));
    let [a, b] = ["db", "db2"].map(|name| {
        let key = ws.update_in(cx, |ws, window, cx| {
            let key = live_tab(ws, name, None, cx);
            fake(ws, key, host.clone());
            ws.activate(ws.tab_index(key).expect("tab"), window, cx);
            key
        });
        // The df that hangs costs the first one its channel once.
        pass(15, cx);
        (key, host.asked())
    });
    assert_eq!(a.1.matches('d').count(), 1, "{}", a.1);
    assert!(b.1.contains('s') && !b.1.contains(['(', 'd']), "{}", b.1);
    let (a, b) = (a.0, b.0);
    // Stop in the second ends it there, and Start again: the df that never came back is not forgotten.
    ws.update(cx, |ws, cx| ws.stop_monitor(cx));
    pass(3, cx);
    assert!(host.asked().ends_with(')'));
    assert!(off(&ws, "db2", cx) && !off(&ws, "db", cx));
    front(&ws, a, cx);
    pass(40, cx);
    let asked = host.asked();
    assert!(asked.starts_with("(cs") && !asked.contains('d'), "{asked}");
    front(&ws, b, cx);
    assert_eq!(shown(&ws, cx).2, None, "stopped here");
}

/// Not a check: prints what one draw of the main window costs with the panel on and off, for 2000 sessions.
#[test]
#[ignore = "a measurement, run by hand"]
fn cost_of_a_draw() {
    in_profile(&format!("{CHILD}cost_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by cost_of_a_draw"]
fn cost_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2_000);
    cx.simulate_resize(gpui::size(px(1400.0), px(900.0)));
    let (_, _host) = tab(&ws, "one", None, cx);
    let draws = |cx: &mut VisualTestContext| {
        let mut all: Vec<_> = (0..200)
            .map(|_| {
                let from = std::time::Instant::now();
                ws.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                from.elapsed()
            })
            .collect();
        all.sort();
        (all[100], all[190])
    };
    let off = draws(cx);
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Monitor, cx));
    cx.run_until_parked();
    pass(20, cx);
    let on = draws(cx);
    let sync = ws.update_in(cx, |ws, window, cx| {
        let from = std::time::Instant::now();
        for _ in 0..1000 {
            ws.sync_monitor(window, cx);
        }
        from.elapsed() / 1000
    });
    println!("median, p95: panel off {off:?}, on {on:?}; sync_monitor {sync:?}");
}

#[test]
fn the_status_bar_opens_the_monitor() {
    in_profile(&format!("{CHILD}door_child"));
}

/// TAB_LOOK_R1 S6: on SSH tabs only; it opens, never closes, and the keyboard stays in the terminal.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_status_bar_opens_the_monitor"]
fn door_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    cx.simulate_resize(gpui::size(px(1024.0), px(900.0)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("status-monitor").is_none(),
        "the Hosts page"
    );
    let hosts = [("one", None), ("db", Some("prod"))].map(|(name, env)| tab(&ws, name, env, cx));
    for (key, host) in &hosts {
        front(&ws, *key, cx);
        ws.update(cx, |ws, cx| {
            ws.sidebar_open = false;
            cx.notify()
        });
        cx.run_until_parked();
        for _ in 0..2 {
            click("status-monitor", cx);
            assert!(ws.read_with(cx, |ws, _| ws.side_shown(Side::Monitor)));
            assert!(cx.debug_bounds("side-monitor-body").is_some());
        }
        assert_eq!(host.asked().matches('(').count(), 1, "one channel");
        let view = ws.read_with(cx, |ws, _| view_of(ws, *key));
        cx.update(|w, cx| assert!(view.focus_handle(cx).is_focused(w)));
    }
    assert_eq!(shown(&ws, cx).0, "ops@db.example.test", "the host in front");
}

#[test]
fn the_scroll_bar_has_its_own_room_beside_the_figures() {
    in_profile(&format!("{CHILD}low_child"));
}

/// BUG-271: in a low sidebar the bar lay over the ends of the figures, which stand at the right edge.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_scroll_bar_has_its_own_room_beside_the_figures"]
fn low_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    let (_, _host) = tab(&ws, "one", None, cx);
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Monitor, cx));
    cx.run_until_parked();
    cx.simulate_resize(gpui::size(px(1024.0), px(420.0)));
    pass(6, cx);
    let scrolls = ws.read_with(cx, |ws, _| ws.monitor.scroll.max_offset().y);
    assert!(scrolls > px(0.0), "the panel is low enough to scroll");
    let body = cx.debug_bounds("side-monitor-body").expect("the panel");
    let figure = cx.debug_bounds("monitor-figure-Load").expect("a figure");
    let room = body.right() - figure.right();
    assert!(room >= px(crate::page_scroll::ROOM), "{room:?}");
}

#[test]
fn the_figures_can_be_selected_and_copied() {
    in_profile(&format!("{CHILD}copy_child"));
}

/// A figure with its name, on one line; the next answer of the host doesn't take the mark away, and the keyboard stays.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_figures_can_be_selected_and_copied"]
fn copy_child(cx: &mut TestAppContext) {
    use gpui::MouseButton;
    let (ws, cx) = open(cx, 2);
    cx.update(|_, cx| crate::select_text::init(cx));
    let (key, _host) = tab(&ws, "one", None, cx);
    front(&ws, key, cx);
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Monitor, cx));
    cx.simulate_resize(gpui::size(px(1024.0), px(900.0)));
    pass(6, cx);
    let value = cx.debug_bounds("monitor-figure-Load").expect("a figure");
    let y = value.center().y;
    let from = gpui::point(
        cx.debug_bounds("side-monitor-body")
            .expect("the panel")
            .left()
            + px(5.0),
        y,
    );
    let to = gpui::point(value.right() - px(0.5), y);
    let none = Modifiers::none();
    cx.simulate_mouse_move(from, None, none);
    cx.simulate_mouse_down(from, MouseButton::Left, none);
    cx.simulate_mouse_move(to, MouseButton::Left, none);
    cx.simulate_mouse_up(to, MouseButton::Left, none);
    pass(4, cx);
    cx.simulate_keystrokes(crate::platform::key("cmd-c", "ctrl-shift-c"));
    let copied = cx.read_from_clipboard().and_then(|i| i.text());
    let copied = copied.expect("copied");
    let mut words = copied.split_whitespace();
    assert_eq!(words.next(), Some("Load"), "{copied:?}");
    assert_eq!(
        words.filter_map(|w| w.parse::<f32>().ok()).count(),
        3,
        "{copied:?}"
    );
    assert!(!copied.contains('\n'), "{copied:?}");
    let view = ws.read_with(cx, |ws, _| view_of(ws, key));
    cx.update(|w, cx| assert!(view.focus_handle(cx).is_focused(w)));
}
