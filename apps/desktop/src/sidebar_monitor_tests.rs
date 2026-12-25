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
fn tab(
    ws: &Entity<Workspace>,
    name: &str,
    env: Option<&str>,
    cx: &mut VisualTestContext,
) -> (u64, Arc<FakeHost>) {
    let host = FakeHost::new(cx);
    let key = ws.update_in(cx, |ws, window, cx| {
        let key = live_tab(ws, name, env, cx);
        ws.monitor
            .fakes
            .push((view_of(ws, key).entity_id(), host.clone()));
        ws.activate(ws.tab_index(key).expect("tab"), window, cx);
        key
    });
    cx.run_until_parked();
    (key, host)
}

fn view_of(ws: &Workspace, key: u64) -> Entity<TerminalView> {
    match &ws.tabs[ws.tab_index(key).expect("tab")] {
        Tab::Terminal(t) => t.panes[0].view.clone(),
        _ => panic!("terminal tab"),
    }
}

fn front(ws: &Entity<Workspace>, key: u64, cx: &mut VisualTestContext) {
    ws.update_in(cx, |ws, window, cx| {
        ws.activate(ws.tab_index(key).expect("tab"), window, cx)
    });
    cx.run_until_parked();
}

fn click(what: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(what).expect(what).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn pass(secs: u64, cx: &mut VisualTestContext) {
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
            Front::Host(h) => ws
                .monitor_of(&h.link)
                .map(|w| w.monitor.read(cx).phase.clone()),
            Front::None(..) => None,
        };
        (label, prod, phase)
    })
}

#[test]
fn a_host_is_asked_only_after_start() {
    in_profile(&format!("{CHILD}start_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_host_is_asked_only_after_start"]
fn start_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    let (a, one) = tab(&ws, "one", None, cx);
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Monitor, cx));
    cx.simulate_resize(gpui::size(px(1024.0), px(900.0)));
    cx.run_until_parked();
    let (label, prod, phase) = shown(&ws, cx);
    assert_eq!(
        (label.as_str(), prod, phase),
        ("ops@one.example.test", false, None)
    );
    pass(10, cx);
    assert_eq!(one.asked(), "", "the panel alone sends nothing");

    click("monitor-start", cx);
    assert_eq!(one.asked(), "(csmd");
    pass(6, cx);
    assert_eq!(one.asked(), "sss");
    assert_eq!(shown(&ws, cx).2, Some(Phase::Running));

    // Another host in front: nothing of the first one is left on screen, and it isn't asked by itself.
    let (b, two) = tab(&ws, "two", None, cx);
    assert_eq!(shown(&ws, cx), ("ops@two.example.test".into(), false, None));
    assert!(
        cx.debug_bounds("monitor-start").is_some() && cx.debug_bounds("monitor-stop").is_none()
    );
    pass(5, cx);
    one.asked();
    pass(100, cx);
    assert_eq!(two.asked(), "");
    assert_eq!(one.asked(), ")", "a minute out of sight");

    // Back: it was said yes to. So was a new connection of the same session.
    front(&ws, a, cx);
    assert!(one.asked().starts_with("(s"));
    let kept = crate::app_settings::load().0;
    assert_eq!(kept.monitor_hosts.len(), 1);
    assert!(kept.monitor_hosts[0].ends_with(" one.example.test:22"));
    let again = FakeHost::new(cx);
    ws.update(cx, |ws, cx| {
        let id = view_of(ws, a).entity_id();
        ws.monitor.fakes.retain(|(i, _)| *i != id);
        ws.monitor.fakes.push((id, again.clone()));
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(again.asked(), "(csmd");

    // Hidden, there are no questions; Stop ends it and is remembered.
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Monitor, cx));
    pass(5, cx);
    again.asked();
    pass(20, cx);
    assert_eq!(again.asked(), "");
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Monitor, cx));
    cx.run_until_parked();
    assert_eq!(again.asked(), "s");
    let stop = ws.read_with(cx, |ws, _| ws.monitor.scroll.clone());
    stop.scroll_to_bottom();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    click("monitor-stop", cx);
    assert_eq!(again.asked(), ")");
    assert!(crate::app_settings::load().0.monitor_hosts.is_empty());
    front(&ws, b, cx);
    front(&ws, a, cx);
    pass(5, cx);
    assert_eq!(again.asked(), "");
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
    let (a, sw) = tab(&ws, "sw", None, cx);
    *sw.software.lock().expect("software") = "SSH-2.0-Cisco-1.25";
    ws.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("monitor-start").is_none(),
        "not even offered"
    );

    // OpenSSH, but a menu answers.
    *sw.software.lock().expect("software") = "SSH-2.0-OpenSSH_7.4";
    *sw.greeting.lock().expect("greeting") = "% Invalid input\n";
    ws.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    click("monitor-start", cx);
    pass(30, cx);
    assert_eq!(sw.asked(), "()");
    assert!(matches!(
        shown(&ws, cx).2,
        Some(Phase::Stopped(Stopped::NotAShell(_)))
    ));
    assert!(
        crate::app_settings::load().0.monitor_hosts.is_empty(),
        "forgotten"
    );
    let (_, _other) = tab(&ws, "other", None, cx);
    front(&ws, a, cx);
    pass(30, cx);
    assert_eq!(sw.asked(), "");
}

/// UI_SPEC §5: a PROD host is asked for in each tab, after each connection, and not at all when Settings says so.
#[test]
fn a_prod_host_waits_for_start_every_time() {
    in_profile(&format!("{CHILD}prod_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_prod_host_waits_for_start_every_time"]
fn prod_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Monitor, cx));
    let (a, db) = tab(&ws, "db", Some("prod"), cx);
    let (label, prod, phase) = shown(&ws, cx);
    assert_eq!(
        (label.as_str(), prod, phase),
        ("ops@db.example.test", true, None)
    );
    // Enter in the terminal and on the panel's switch starts nothing.
    cx.simulate_keystrokes("enter");
    click("side-monitor", cx);
    cx.simulate_keystrokes("enter");
    pass(10, cx);
    assert_eq!(db.asked(), "", "no channel, nothing written");
    click("monitor-start", cx);
    assert_eq!(db.asked(), "(csmd");
    assert!(
        crate::app_settings::load().0.monitor_hosts.is_empty(),
        "never remembered"
    );

    // A new connection of the same tab.
    let again = FakeHost::new(cx);
    ws.update(cx, |ws, cx| {
        ws.monitor.fakes[0].1 = again.clone();
        db.ready.store(false, Ordering::Release);
        cx.notify();
    });
    pass(10, cx);
    assert_eq!(again.asked(), "");
    assert!(cx.debug_bounds("monitor-start").is_some());

    // Turned off: not offered, and what runs ends.
    click("monitor-start", cx);
    assert_eq!(again.asked(), "(csmd");
    ws.update(cx, |ws, cx| {
        ws.monitor_prod = false;
        cx.notify();
    });
    pass(3, cx);
    assert!(again.asked().ends_with(')'));
    assert!(cx.debug_bounds("monitor-start").is_none());
    ws.update(cx, |ws, cx| ws.start_monitor("ops@db.example.test", cx));
    pass(3, cx);
    assert_eq!(again.asked(), "");

    // A session that becomes PROD while it is watched, and was remembered as something else.
    let (b, web) = tab(&ws, "web", None, cx);
    click("monitor-start", cx);
    assert_eq!(web.asked(), "(csmd");
    ws.update(cx, |ws, cx| {
        let store = ws.store.as_mut().expect("store");
        let mut e = store
            .entries()
            .iter()
            .find(|e| e.name == "web")
            .expect("web")
            .clone();
        e.environment = Some("prod".into());
        store.update(e).expect("update");
        cx.notify();
    });
    pass(3, cx);
    assert!(web.asked().ends_with(')'));
    front(&ws, a, cx);
    front(&ws, b, cx);
    pass(5, cx);
    assert_eq!(web.asked(), "");
    assert!(!prod_allowed(true, true) && !prod_allowed(false, false) && prod_allowed(true, false));
}
