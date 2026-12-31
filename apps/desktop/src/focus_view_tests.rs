use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use gpui::{TestAppContext, VisualTestContext};

const CHILD: &str = "workspace::focus_view::tests::";

#[test]
fn the_window_decides_when_the_bars_go_and_come_back() {
    use FocusView::*;
    let on = On { was_full: false };
    assert_eq!(Asked.seen(false), Asked, "still going there: the bars stay");
    assert_eq!(Asked.seen(true), on);
    assert_eq!(on.seen(true), on);
    // Left with the system's own button or key.
    assert_eq!(on.seen(false), Off);
    assert_eq!(On { was_full: true }.seen(false), Off);
    assert_eq!(Off.seen(true), Off, "full screen alone hides nothing");
}

#[test]
fn only_the_panes_are_left() {
    in_profile(&format!("{CHILD}bars_child"));
}

/// APP-003.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by only_the_panes_are_left"]
fn bars_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    ws.update(cx, |ws, cx| {
        ws.demo = false;
        ws.sidebar_open = true;
        ws.bar_pinned = true;
        cx.notify();
    });
    let look = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let status = cx.debug_bounds("status-left").is_some();
        let arrow = cx.debug_bounds("side-arrow-sessions").is_some();
        let sidebar = ws.read_with(cx, |ws, _| ws.sidebar_drawn());
        (status, arrow, sidebar)
    };
    let all = (true, true, true);
    let none = (false, false, false);
    let full = |cx: &mut VisualTestContext| cx.update(|w, _| w.is_fullscreen());
    let toggle = |cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, cx| ws.toggle_focus_view(window, cx));
        cx.run_until_parked();
    };
    assert_eq!(look(cx), all);

    toggle(cx);
    assert!(full(cx));
    assert_eq!(look(cx), none);
    ws.read_with(cx, |ws, cx| {
        assert!(!ws.toasts.is_empty(), "says how to leave");
        assert!(ws.command_checked(MAIN_STRIP, "a-focus-view", cx));
    });
    toggle(cx);
    assert!(!full(cx));
    assert_eq!(look(cx), all);

    // The window was full screen already: it stays so.
    cx.update(|w, _| w.toggle_fullscreen());
    assert_eq!(look(cx), all);
    toggle(cx);
    assert_eq!(look(cx), none);
    toggle(cx);
    assert!(full(cx));
    assert_eq!(look(cx), all);

    // The sidebar is asked for: it is there at once, not hidden behind the view.
    toggle(cx);
    ws.update(cx, |ws, cx| ws.toggle_sidebar(cx));
    assert_eq!(look(cx), all);

    // Full screen ends without the command.
    toggle(cx);
    assert_eq!(look(cx), none);
    cx.update(|w, _| {
        w.toggle_fullscreen();
        w.refresh();
    });
    assert_eq!(look(cx), all);

    // A mark that may never be hidden keeps the status bar.
    ws.update(cx, |ws, _| ws.demo = true);
    toggle(cx);
    assert_eq!(look(cx), (true, false, false));
}
