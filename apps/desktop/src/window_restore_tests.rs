//! Issue #342: detached windows come back with their tabs.

use super::super::hosts_ui_tests::{in_profile, open};
use super::super::tab_window::ui_tests::in_main_window;
use super::*;
use gpui::{TestAppContext, VisualTestContext};
use myxterm_sessions::workspaces::SavedPane;

fn ssh(n: usize, window: Option<usize>) -> SavedTab {
    SavedTab {
        panes: vec![SavedPane::ssh(&format!("ops@192.0.2.{n}"))],
        window,
        ..SavedTab::default()
    }
}

fn place_at(x: i32) -> SavedPlace {
    SavedPlace {
        x,
        y: 60,
        width: 700,
        height: 500,
        ..SavedPlace::default()
    }
}

/// Two tabs of the main window, two of a second one (which shows its second) and one of a third.
fn three_windows() -> SavedWorkspace {
    SavedWorkspace {
        active: 1,
        tabs: vec![
            ssh(1, None),
            ssh(2, None),
            ssh(3, Some(0)),
            ssh(4, Some(0)),
            ssh(5, Some(1)),
        ],
        windows: vec![
            SavedWindow {
                active: 3,
                place: Some(place_at(90)),
            },
            SavedWindow {
                active: 4,
                place: None,
            },
        ],
        ..SavedWorkspace::default()
    }
}

/// The address of the tab each window shows.
fn shown(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    ws.read_with(cx, |ws, _| {
        (0..ws.strips.len())
            .map(|s| match ws.tabs.get(ws.active_of(s)) {
                Some(Tab::Cold(t)) => t.saved.panes[0].address.clone().unwrap_or_default(),
                _ => String::new(),
            })
            .collect()
    })
}

#[test]
fn windows_come_back_with_their_tabs() {
    in_profile("workspace::window_restore::tests::come_back_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by windows_come_back_with_their_tabs"]
fn come_back_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let main = ws.read_with(cx, |ws, _| ws.main);
    let w = three_windows();
    in_main_window(&ws, cx, |ws, window, cx| {
        ws.add_cold_tabs(&w, true, false, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(cx.cx.update(|app| app.windows().len()), 3);
    assert_eq!(
        shown(&ws, cx),
        ["ops@192.0.2.2", "ops@192.0.2.4", "ops@192.0.2.5"]
    );
    // Nothing connected, and the main window is the one in front.
    ws.read_with(cx, |ws, _| {
        assert!(!ws.tabs.iter().any(|t| matches!(t, Tab::Terminal(_))));
        assert!(ws.strips.iter().all(|s| s.handle.is_some()));
    });
    assert_eq!(cx.cx.update(|app| app.active_window()), Some(main));
    // The card is drawn in its own window, where it was.
    let h = ws.read_with(cx, |ws, _| ws.strips[1].handle.expect("open"));
    let at = cx
        .cx
        .update(|app| h.update(app, |_, window, _| window.bounds()))
        .expect("window");
    assert_eq!(at.origin.x, px(90.0));
    assert_eq!(at.size.width, px(700.0));
    // Saved again, it is the same.
    let again = ws.read_with(cx, |ws, cx| ws.snapshot(true, cx));
    assert_eq!(again.windows.len(), 2);
    assert_eq!(again.windows[0].active, 3);
    assert_eq!(again.windows[0].place.as_ref().map(|p| p.x), Some(90));
    let of = |w: &SavedWorkspace| w.tabs.iter().map(|t| t.window).collect::<Vec<_>>();
    assert_eq!(of(&again), of(&w));
    // A template is one window.
    let plain = ws.read_with(cx, |ws, cx| ws.snapshot(false, cx));
    assert!(plain.windows.is_empty() && plain.tabs.iter().all(|t| t.window.is_none()));

    // A tab that isn't connected moves back like any other; the window left without tabs closes.
    let win = ws.read_with(cx, |ws, _| ws.strips[2].win);
    let h = ws.read_with(cx, |ws, _| ws.strips[2].handle.expect("open"));
    cx.cx
        .update(|app| {
            h.update(app, |_, window, app| {
                ws.update(app, |ws, cx| ws.move_window_to_main(win, window, cx))
            })
        })
        .expect("window");
    cx.run_until_parked();
    assert_eq!(cx.cx.update(|app| app.windows().len()), 2);
    assert_eq!(shown(&ws, cx)[0], "ops@192.0.2.5");
}

#[test]
fn a_window_that_cannot_come_back_leaves_its_tabs() {
    in_profile("workspace::window_restore::tests::fails_child");
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_window_that_cannot_come_back_leaves_its_tabs"]
fn fails_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let before = ws.read_with(cx, |ws, _| ws.tabs.len());
    super::super::tab_window::hooks::FAIL_NEXT_WINDOW.with(|f| f.set(true));
    in_main_window(&ws, cx, |ws, window, cx| {
        ws.add_cold_tabs(&three_windows(), true, false, window, cx)
    });
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.tabs.len(), before + 5);
        assert_eq!(ws.strips.len(), 2, "the other one opened");
        assert!(ws.banner.is_some());
    });
}

/// Every tab of a window that isn't a terminal comes back in the main window.
#[test]
fn a_place_goes_to_the_file_and_back() {
    let p = wg::Saved {
        x: -1200.4,
        y: 30.6,
        width: 900.0,
        height: 600.0,
        mode: wg::Mode::Maximized,
        display: Some("d".into()),
    };
    let f = to_file(&p);
    assert_eq!((f.x, f.y), (-1200, 31));
    let back = from_file(&f);
    assert_eq!((back.mode, back.display), (p.mode, p.display));
}
