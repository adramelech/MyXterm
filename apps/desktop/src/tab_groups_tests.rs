//! APP-126 through the workspace, in GPUI's test windows. The order and the drops themselves are tested in
//! `myxterm-tab-groups`.

use super::super::close_guard_ui_tests::live_tab;
use super::super::hosts_ui_tests::{in_profile, open};
use super::super::strips::MAIN_STRIP;
use super::*;
use gpui::{TestAppContext, VisualTestContext};

/// The keys of the main window's tabs behind Hosts.
fn order(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<u64> {
    ws.read_with(cx, |ws, _| ws.tabs.iter().skip(1).map(Tab::key).collect())
}

fn at(ws: &Workspace, key: u64) -> usize {
    ws.tab_index(key).expect("open")
}

fn drawn(cx: &mut VisualTestContext, name: String) -> bool {
    // GPUI keeps the names of the last frame only by leaking them.
    cx.debug_bounds(Box::leak(name.into_boxed_str())).is_some()
}

#[test]
fn pins_and_groups_in_a_window() {
    in_profile("workspace::tab_groups_view::tests::pins_and_groups_child");
}

#[gpui::test]
#[ignore = "run by pins_and_groups_in_a_window with its own profile"]
fn pins_and_groups_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let [a, b, prod, last] = ws.update(cx, |ws, cx| {
        [
            live_tab(ws, "lab-a", Some("lab"), cx),
            live_tab(ws, "lab-b", Some("lab"), cx),
            live_tab(ws, "db", Some("prod"), cx),
            live_tab(ws, "last", Some("lab"), cx),
        ]
    });
    cx.run_until_parked();

    // Hosts stays, a pinned tab comes right behind it.
    ws.update(cx, |ws, cx| {
        assert!(ws.groups_blocked(0).is_some());
        ws.toggle_pin(0, cx);
        assert!(matches!(ws.tabs[0], Tab::Home));
        ws.toggle_pin(at(ws, last), cx);
    });
    assert_eq!(order(&ws, cx), [last, a, b, prod]);

    // A new group asks for its name at once; Enter keeps what is there and gives the keyboard back.
    ws.update_in(cx, |ws, window, cx| {
        ws.activate(at(ws, a), window, cx);
        ws.new_group(at(ws, a), window, cx);
        assert!(ws.naming_group.is_some());
    });
    cx.run_until_parked();
    cx.simulate_input("Databases");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let id = ws.read_with(cx, |ws, _| {
        assert!(ws.naming_group.is_none());
        let g = ws.groups.group_of(a).expect("grouped");
        assert_eq!(g.name, "Databases");
        g.id
    });
    // The PROD tab goes to the other tab of its group.
    ws.update(cx, |ws, cx| ws.join_group(at(ws, prod), id, cx));
    cx.run_until_parked();
    assert_eq!(order(&ws, cx), [last, a, prod, b]);
    let n = id.raw();
    assert!(drawn(cx, format!("tab-group-{n}")));
    assert!(!drawn(cx, format!("tab-group-prod-{n}")), "its tab says so");

    // Folded, only the active tab is drawn; what is hidden still says PROD.
    ws.update(cx, |ws, cx| ws.toggle_fold(id, cx));
    cx.run_until_parked();
    let (ia, ip) = ws.read_with(cx, |ws, _| (at(ws, a), at(ws, prod)));
    assert!(drawn(cx, format!("tab-pill-{ia}")));
    assert!(!drawn(cx, format!("tab-pill-{ip}")));
    assert!(drawn(cx, format!("tab-group-prod-{n}")));
    // The user goes to it: it is drawn, and no other.
    ws.update_in(cx, |ws, window, cx| ws.activate(ip, window, cx));
    cx.run_until_parked();
    assert!(drawn(cx, format!("tab-pill-{ip}")) && !drawn(cx, format!("tab-pill-{ia}")));
    assert!(!drawn(cx, format!("tab-group-prod-{n}")));

    // Dropped on the label, a tab joins; Hosts and the pinned one stay first.
    ws.update(cx, |ws, cx| ws.drop_tab_on(at(ws, b), Onto::Group(id), cx));
    cx.run_until_parked();
    assert_eq!(order(&ws, cx)[0], last);
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.groups.members(&ws.strip_keys(MAIN_STRIP), id).len(), 3);
    });

    // A saved workspace has it all, and brings it back as tabs that connect to nothing.
    let w = ws.read_with(cx, |ws, cx| ws.snapshot(true, cx));
    assert!(w.tabs[0].pinned && w.tabs[0].group.is_none());
    assert_eq!(w.groups.len(), 1);
    assert!(w.groups[0].name == "Databases" && w.groups[0].folded);
    assert!(w.tabs[1..].iter().all(|t| t.group == Some(0) && !t.pinned));
    let back = ws.update_in(cx, |ws, window, cx| {
        ws.add_cold_tabs(&w, false, false, window, cx)
    });
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| {
        assert_eq!(back.len(), 4);
        assert!(ws.groups.is_pinned(back[0]));
        let g = ws.groups.group_of(back[1]).expect("its group");
        assert!(g.id != id && g.name == "Databases" && g.folded);
        assert_eq!(ws.groups.group_of(back[3]).map(|g| g.id), Some(g.id));
    });

    // Closing the group is one question about all its live tabs.
    ws.update_in(cx, |ws, window, cx| {
        ws.run_group_action(id, Action::CloseGroup, window, cx);
        assert_eq!(ws.pending_tabs().expect("asks").len(), 3);
        assert!(ws.tab_index(prod).is_some(), "nothing closed yet");
    });
}

#[test]
fn the_list_at_the_side() {
    in_profile("workspace::tab_groups_view::tests::the_list_at_the_side_child");
}

/// The list draws the same tabs, takes no keyboard and goes again; every window follows the setting.
#[gpui::test]
#[ignore = "run by the_list_at_the_side with its own profile"]
fn the_list_at_the_side_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let [a, b] = ws.update(cx, |ws, cx| {
        [
            live_tab(ws, "lab-a", Some("lab"), cx),
            live_tab(ws, "db", Some("prod"), cx),
        ]
    });
    ws.update_in(cx, |ws, window, cx| ws.activate(at(ws, a), window, cx));
    cx.run_until_parked();
    let focus = |cx: &mut VisualTestContext| cx.update(|window, cx| window.focused(cx));
    let before = focus(cx);
    assert!(!drawn(cx, "tab-list".into()), "a bar at first");

    ws.update(cx, |ws, cx| ws.set_tabs_side(true, cx));
    cx.run_until_parked();
    assert!(drawn(cx, "tab-list".into()));
    assert_eq!(focus(cx), before, "the keyboard stays in the terminal");
    let ib = ws.read_with(cx, |ws, _| at(ws, b));
    let pill = cx
        .debug_bounds(Box::leak(format!("tab-pill-{ib}").into_boxed_str()))
        .expect("in the list");
    assert!(pill.size.width > px(100.0), "a row, not a tab of the bar");
    cx.simulate_click(pill.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| assert_eq!(ws.active_of(MAIN_STRIP), ib));
    // The next start has it, too.
    assert!(crate::app_settings::load().0.tabs_side);

    ws.update(cx, |ws, cx| ws.set_tabs_side(false, cx));
    cx.run_until_parked();
    assert!(!drawn(cx, "tab-list".into()));
}
