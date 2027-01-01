//! The handles of the session list and of the Files panel (SESS-136), by mouse, in every place they are drawn.

use super::hosts_ui_tests::{in_profile, open};
use super::panel_tests::{files_of, settle, ssh_tab, tab_of, window_of_last};
use super::tab_window::ui_tests::in_main_window;
use super::*;
use gpui::{Bounds, Modifiers, Pixels, Point, TestAppContext, VisualTestContext};

macro_rules! child {
    ($(#[$doc:meta])* $name:ident, $child:ident) => {
        $(#[$doc])*
        #[test]
        fn $name() {
            in_profile(concat!("workspace::side_handle_tests::", stringify!($child)));
        }
    };
}

const LIST: &str = "side-handle-sessions";
const LIST_ARROW: &str = "side-arrow-sessions";
const FILES: &str = "side-handle-files";
const FILES_ARROW: &str = "side-arrow-files";

/// A window of 1800 x 900 in which nothing opens the Files panel by itself.
fn start(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(crate::bindings);
    cx.update(crate::text_input::bind_keys);
    let (ws, cx) = open(cx, 3);
    cx.simulate_resize(gpui::size(px(1800.0), px(900.0)));
    cx.update(|window, _| window.activate_window());
    ws.update(cx, |ws, cx| {
        ws.upd_timer = None;
        ws.toasts.clear();
        (ws.sidebar_open, ws.files_auto, ws.files_open) = (true, false, false);
        cx.notify();
    });
    cx.run_until_parked();
    (ws, cx)
}

/// (the list is open, its width, the main window's Files panel is open, the width of these)
type State = (bool, Option<f32>, bool, Option<f32>);

fn state(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> State {
    cx.run_until_parked();
    ws.read_with(cx, |ws, cx| {
        let dock = ws.dock_visible(MAIN_STRIP, cx);
        (ws.sidebar_open, ws.sidebar_width, dock, ws.files_width)
    })
}

fn shown(id: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.debug_bounds(id).is_some()
}

fn bounds(id: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    cx.run_until_parked();
    cx.debug_bounds(id)
        .unwrap_or_else(|| panic!("{id} isn't drawn"))
}

fn at(x: f32, y: f32) -> Point<Pixels> {
    gpui::point(px(x), px(y))
}

fn press(p: Point<Pixels>, button: MouseButton, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(p, None, Modifiers::none());
    cx.simulate_mouse_down(p, button, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_up(p, button, Modifiers::none());
    cx.run_until_parked();
}

fn press_arrow(id: &'static str, cx: &mut VisualTestContext) {
    press(bounds(id, cx).center(), MouseButton::Left, cx);
}

fn double_click(p: Point<Pixels>, cx: &mut VisualTestContext) {
    for click_count in [1, 2] {
        cx.simulate_event(MouseDownEvent {
            position: p,
            button: MouseButton::Left,
            click_count,
            ..Default::default()
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: p,
            button: MouseButton::Left,
            click_count,
            ..Default::default()
        });
        cx.run_until_parked();
    }
}

/// On the strip, above its arrow.
fn on_strip(id: &'static str, cx: &mut VisualTestContext) -> Point<Pixels> {
    let b = bounds(id, cx);
    gpui::point(b.center().x, b.top() + px(200.0))
}

/// A drag to `to`; `see` looks before the button comes up.
fn drag(
    from: Point<Pixels>,
    to: Point<Pixels>,
    cx: &mut VisualTestContext,
    see: impl FnOnce(&mut VisualTestContext),
) {
    cx.simulate_mouse_move(from, None, Modifiers::none());
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    for k in 1..=5 {
        let p = from + (to - from) * (k as f32 / 5.0);
        cx.simulate_mouse_move(p, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }
    see(cx);
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
}

/// Takes the strip above its arrow to `x`.
fn take(
    id: &'static str,
    x: f32,
    cx: &mut VisualTestContext,
    see: impl FnOnce(&mut VisualTestContext),
) {
    let from = on_strip(id, cx);
    drag(from, gpui::point(px(x), from.y), cx, see)
}

/// The same with the arrow: all that can be taken of a closed panel.
fn take_arrow(
    id: &'static str,
    x: f32,
    cx: &mut VisualTestContext,
    see: impl FnOnce(&mut VisualTestContext),
) {
    let from = bounds(id, cx).center();
    drag(from, gpui::point(px(x), from.y), cx, see)
}

fn near(a: Option<f32>, b: f32) -> bool {
    a.is_some_and(|a| (a - b).abs() <= 1.0)
}

/// What the next start has.
fn next_start(cx: &mut VisualTestContext) -> (bool, Option<f32>, Option<f32>) {
    let next = cx.update(|_, app| {
        app.open_window(gpui::WindowOptions::default(), |window, cx| {
            cx.new(|cx| Workspace::new(window, cx))
        })
        .expect("a second one")
    });
    cx.run_until_parked();
    cx.update(|_, app| {
        let r = next.update(app, |ws, window, _| {
            let r = (ws.sidebar_open, ws.sidebar_width, ws.files_width);
            window.remove_window();
            r
        });
        r.expect("open")
    })
}

child!(
    /// The list's handle: drag, all the way to the edge, arrow, and the next start, on the left and on the right.
    the_session_list_is_dragged_closed_and_opened,
    list_child
);

#[gpui::test]
#[ignore = "child"]
fn list_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    for right in [false, true] {
        ws.update(cx, |ws, cx| {
            (ws.sidebar_right, ws.sidebar_width) = (right, None);
            cx.notify();
        });
        // `w` px from the edge where the list is.
        let x = |w: f32| if right { 1800.0 - w } else { w };
        take(LIST, x(404.0), cx, |_| {});
        assert!(near(state(&ws, cx).1, 400.0), "{:?}", state(&ws, cx));
        // The least is kept until half of it...
        take(LIST, x(110.0), cx, |cx| assert!(shown("session-tree", cx)));
        assert!(state(&ws, cx).0 && near(state(&ws, cx).1, 180.0));
        take(LIST, x(300.0), cx, |_| {});
        // ...then it is gone, which shows before the button comes up; back again before that, it is there again.
        let from = on_strip(LIST, cx);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        for (w, there) in [(200.0, true), (20.0, false), (240.0, true), (2.0, false)] {
            let to = gpui::point(px(x(w)), from.y);
            cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
            assert_eq!(shown("session-tree", cx), there, "{w}");
            assert!(state(&ws, cx).0, "nothing holds yet");
        }
        cx.simulate_mouse_up(at(x(2.0), 300.0), MouseButton::Left, Modifiers::none());
        assert!(!state(&ws, cx).0 && near(state(&ws, cx).1, 296.0));
        assert_eq!(next_start(cx), (false, Some(296.0), None));
        // Only the arrow is left, at the edge, over the terminal no wider than it is seen.
        let b = bounds(LIST_ARROW, cx);
        let edge = if right { b.right() } else { b.left() };
        assert_eq!(f32::from(edge), x(0.0));
        assert_eq!(b.size, gpui::size(px(8.0), px(48.0)));
        // It opens the list at its last width, and closes it.
        press_arrow(LIST_ARROW, cx);
        assert!(state(&ws, cx).0 && near(state(&ws, cx).1, 296.0));
        let open = bounds(LIST_ARROW, cx);
        assert_eq!(
            open.size,
            gpui::size(px(24.0), px(24.0)),
            "a pointer target"
        );
        if !right {
            // On the right the other panel's arrow is there as well.
            assert_eq!(open.center().y, b.center().y, "at the same height");
        }
        press_arrow(LIST_ARROW, cx);
        assert!(!state(&ws, cx).0);
        take_arrow(LIST_ARROW, x(60.0), cx, |cx| {
            assert!(!shown("session-tree", cx), "too little")
        });
        assert!(!state(&ws, cx).0 && near(state(&ws, cx).1, 296.0));
        take_arrow(LIST_ARROW, x(354.0), cx, |cx| {
            assert!(shown("session-tree", cx))
        });
        assert!(state(&ws, cx).0 && near(state(&ws, cx).1, 350.0));
        assert_eq!(next_start(cx), (true, Some(350.0), None));
        // A double click on the strip: the usual width.
        double_click(on_strip(LIST, cx), cx);
        assert_eq!(state(&ws, cx).1, None);
        // All of it by mouse, and the terminal has the keyboard.
        assert_eq!(t.types(cx), "k", "right: {right}");
    }
}

child!(
    /// The Files panel's handle: the same, and the commands for the keyboard.
    the_files_panel_is_dragged_closed_and_opened,
    files_child
);

#[gpui::test]
#[ignore = "child"]
fn files_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    assert!(!shown(FILES, cx), "the Hosts page has no Files panel");
    let blocked = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, cx| {
            ["a-files-wider", "a-files-narrower"]
                .map(|id| ws.command_blocked(MAIN_STRIP, id, cx).is_some())
        })
    };
    assert_eq!(blocked(cx), [true, true]);
    let t = ssh_tab(&ws, "lab-a", cx);
    assert_eq!(blocked(cx), [false, false]);
    assert_eq!(bounds(FILES_ARROW, cx).right(), px(1800.0));
    press_arrow(FILES_ARROW, cx);
    assert_eq!(state(&ws, cx), (true, None, true, None));
    let dock = bounds("files-dock-0", cx);
    assert_eq!((dock.size.width, dock.right()), (px(380.0), px(1800.0)));
    take(FILES, 1800.0 - 504.0, cx, |_| {});
    assert!(near(state(&ws, cx).3, 500.0));
    // As wide as it gets: 60 % of the window beside the list.
    take(FILES, 300.0, cx, |_| {});
    let most = (1800.0 - 268.0) * 0.6;
    assert!(near(state(&ws, cx).3, most), "{:?}", state(&ws, cx));
    take(FILES, 1800.0 - 504.0, cx, |_| {});
    take(FILES, 1795.0, cx, |cx| assert!(!shown("files-dock-0", cx)));
    let closed = state(&ws, cx);
    assert!(!closed.2 && near(closed.3, 500.0), "{closed:?}");
    press_arrow(FILES_ARROW, cx);
    assert_eq!(bounds("files-dock-0", cx).size.width, px(500.0));
    assert_eq!(t.types(cx), "k");
    cx.dispatch_action(crate::NarrowFiles);
    assert!(near(state(&ws, cx).3, 460.0));
    // A hidden one is shown first.
    press_arrow(FILES_ARROW, cx);
    cx.dispatch_action(crate::WidenFiles);
    assert!(state(&ws, cx).2 && near(state(&ws, cx).3, 500.0));
    assert_eq!(next_start(cx), (true, None, Some(500.0)));
}

child!(
    /// A double click on an arrow is one click: what is under the pointer after it, here a session, gets nothing.
    a_double_click_on_an_arrow_opens_nothing,
    double_child
);

#[gpui::test]
#[ignore = "child"]
fn double_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    // In a window as high as that a session comes under the arrow.
    let row = (0..9).find_map(|i| cx.debug_bounds(format!("session-row-{i}").leak()));
    let row = row.expect("a session").center().y;
    press_arrow(LIST_ARROW, cx);
    let down = row - bounds(LIST_ARROW, cx).center().y;
    cx.simulate_resize(gpui::size(px(1800.0), px(900.0) + down * 2.0));
    let p = gpui::point(px(7.0), bounds(LIST_ARROW, cx).center().y);
    let tabs = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.tabs.len());
    let before = tabs(cx);
    double_click(p, cx);
    assert!(state(&ws, cx).0, "opened once");
    let under = (0..9).any(|i| {
        let row = cx.debug_bounds(format!("session-row-{i}").leak());
        row.is_some_and(|b| b.contains(&p))
    });
    assert!(under, "a session is there");
    assert!(ws.read_with(cx, |ws, _| ws.selected.is_none()));
    assert_eq!(tabs(cx), before);
    // The Files panel's: the terminal comes under it.
    double_click(bounds(FILES_ARROW, cx).center(), cx);
    double_click(bounds(FILES_ARROW, cx).center(), cx);
    assert!(!state(&ws, cx).2, "opened and closed");
    assert_eq!(t.types(cx), "k");
}

child!(
    /// A drag tells the terminal its new size once, when it ends.
    a_drag_is_one_window_change,
    size_child
);

#[gpui::test]
#[ignore = "child"]
fn size_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    press_arrow(FILES_ARROW, cx);
    settle(cx);
    let told = || t.sizes.0.lock().expect("sizes").len();
    for (id, x) in [(FILES, 1200.0), (LIST, 420.0)] {
        let before = told();
        take(id, x, cx, |cx| {
            settle(cx);
            assert_eq!(told(), before, "nothing while it moves");
        });
        settle(cx);
        assert_eq!(told(), before + 1, "{id}");
    }
}

child!(
    /// A window of its own has the handle of its Files panel, and none of the session list.
    a_window_of_its_own_has_the_files_handle,
    detached_child
);

#[gpui::test]
#[ignore = "child"]
fn detached_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    in_main_window(&ws, cx, |ws, window, cx| {
        ws.move_tab_to_new_window(tab_of(ws, &t), window, cx)
    });
    cx.run_until_parked();
    let mut there = window_of_last(&ws, cx);
    let cx = &mut there;
    cx.simulate_resize(gpui::size(px(1200.0), px(700.0)));
    assert!(shown(FILES_ARROW, cx) && !shown(LIST, cx));
    press_arrow(FILES_ARROW, cx);
    let dock = bounds("files-dock-1", cx);
    assert_eq!((dock.size.width, dock.right()), (px(380.0), px(1200.0)));
    take(FILES, 1200.0 - 604.0, cx, |_| {});
    assert_eq!(bounds("files-dock-1", cx).size.width, px(600.0));
    take(FILES, 1199.0, cx, |_| {});
    assert!(!shown("files-dock-1", cx) && shown(FILES_ARROW, cx));
    assert_eq!(t.types(cx), "k");
}

child!(
    /// What the pages are told of their width is what they have, and what is drawn beside the list keeps clear of its
    /// handle.
    widths_count_the_handles,
    widths_child
);

#[gpui::test]
#[ignore = "child"]
fn widths_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    for (list, right, dock) in [
        (true, false, true),
        (false, false, true),
        (true, true, false),
        (false, true, false),
    ] {
        ws.update(cx, |ws, cx| {
            (ws.sidebar_open, ws.sidebar_right, ws.files_open) = (list, right, dock);
            cx.notify();
        });
        cx.run_until_parked();
        let pane = t.view.read_with(cx, |v, _| v.test_bounds()).expect("drawn");
        let (main, room) = in_main_window(&ws, cx, |ws, window, cx| {
            (ws.main_width(window, cx), ws.toast_room(window))
        });
        // A closed one takes nothing.
        let of = 1800.0 - if list { 268.0 } else { 0.0 } - if dock { 388.0 } else { 0.0 };
        assert_eq!(main, of, "{list} {right} {dock}");
        assert!(f32::from(pane.size.width) <= main && f32::from(pane.size.width) > main - 40.0);
        assert_eq!(room, if right && list { 268.0 } else { 0.0 });
    }
    // A page, which may scroll at its right edge, ends before the arrow there.
    let terminal = ws.read_with(cx, |ws, _| tab_of(ws, &t));
    for (list, end) in [(false, 24.0), (true, 268.0 + 8.0)] {
        in_main_window(&ws, cx, |ws, window, cx| {
            ws.sidebar_open = list;
            ws.activate(0, window, cx);
        });
        cx.run_until_parked();
        let main = in_main_window(&ws, cx, |ws, window, cx| ws.main_width(window, cx));
        assert_eq!(main, 1800.0 - end, "the Hosts page");
        let arrow = bounds(LIST_ARROW, cx).size;
        assert_eq!(arrow, gpui::size(px(24.0), px(24.0)), "beside a page");
    }
    in_main_window(&ws, cx, |ws, window, cx| {
        ws.sidebar_open = false;
        ws.activate(terminal, window, cx);
    });
    // Both panels are hidden at the right edge: each arrow is there for the mouse, one below the other.
    let (a, b) = (bounds(LIST_ARROW, cx), bounds(FILES_ARROW, cx));
    assert_eq!((a.right(), b.right()), (px(1800.0), px(1800.0)));
    assert_eq!((a.size, b.size), (gpui::size(px(8.0), px(48.0)), a.size));
    assert!(a.bottom() <= b.top(), "{a:?} {b:?}");
    press_arrow(FILES_ARROW, cx);
    assert_eq!((state(&ws, cx).0, state(&ws, cx).2), (false, true));
    press_arrow(LIST_ARROW, cx);
    assert_eq!((state(&ws, cx).0, state(&ws, cx).2), (true, true));
}

child!(
    /// Issue #448: the Files panel on the left, with the session list on either side. Its handle, its arrow and the widths
    /// are the ones it has on the right, mirrored, and no arrow lies on another one.
    the_files_panel_can_be_on_the_left,
    left_child
);

#[gpui::test]
#[ignore = "child"]
fn left_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let set = |list: bool, right: bool, dock: bool, cx: &mut VisualTestContext| {
        ws.update(cx, |ws, cx| {
            (ws.files_left, ws.files_width) = (true, None);
            (ws.sidebar_open, ws.sidebar_right, ws.files_open) = (list, right, dock);
            cx.notify();
        });
        // The arrows' places follow from the frame before.
        settle(cx);
    };
    for (list, right) in [(true, true), (true, false), (false, true), (false, false)] {
        let what = format!("list {list}, on the right {right}");
        // Where the tab's area begins.
        let from = if list && !right { 268.0 } else { 0.0 };
        set(list, right, true, cx);
        let dock = bounds("files-dock-0", cx);
        assert_eq!(dock.left(), px(from), "{what}");
        assert_eq!(bounds(FILES, cx).left(), dock.right(), "{what}");
        let pane = t.view.read_with(cx, |v, _| v.test_bounds()).expect("drawn");
        assert!(pane.left() >= dock.right() + px(8.0), "{what}: beside it");
        // Dragged to the right it gets wider, by as much.
        take(FILES, from + 504.0, cx, |_| {});
        assert_eq!(bounds("files-dock-0", cx).size.width, px(500.0), "{what}");
        assert!(!bounds(LIST_ARROW, cx).intersects(&bounds(FILES_ARROW, cx)));
        // Its arrow hides it, and brings it back.
        press_arrow(FILES_ARROW, cx);
        settle(cx);
        assert!(!shown("files-dock-0", cx), "{what}");
        let (a, b) = (bounds(LIST_ARROW, cx), bounds(FILES_ARROW, cx));
        assert_eq!(b.left(), px(if from > 0.0 { 268.0 } else { 0.0 }), "{what}");
        assert!(!a.intersects(&b), "{what}: {a:?} {b:?}");
        press_arrow(FILES_ARROW, cx);
        assert!(shown("files-dock-0", cx), "{what}");
        // Dragged to the edge it is gone.
        take(FILES, from + 1.0, cx, |_| {});
        assert!(!shown("files-dock-0", cx), "{what}");
        press_arrow(LIST_ARROW, cx);
        assert_eq!(state(&ws, cx).0, !list, "{what}: the list's own arrow");
    }
    assert_eq!(t.types(cx), "k", "the terminal kept the keyboard");
}

child!(
    /// Nothing is drawn while nobody touches the handles, open or closed.
    an_idle_handle_draws_nothing,
    idle_child
);

#[gpui::test]
#[ignore = "child"]
fn idle_child(cx: &mut TestAppContext) {
    use super::tab_window::hooks::renders;
    let (ws, cx) = start(cx);
    let _t = ssh_tab(&ws, "lab-a", cx);
    let main = ws.read_with(cx, |ws, _| ws.main).window_id();
    let pass = |cx: &mut VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(20));
        settle(cx);
        renders(main)
    };
    for _ in 0..2 {
        press_arrow(LIST_ARROW, cx);
        press_arrow(FILES_ARROW, cx);
        let before = pass(cx);
        assert!(before > 0);
        assert_eq!(pass(cx), before);
    }
}

child!(
    /// The panel that is hidden by its arrow has the keyboard: the terminal gets it, as after the shortcut.
    the_keyboard_leaves_a_panel_that_its_arrow_hides,
    focus_child
);

#[gpui::test]
#[ignore = "child"]
fn focus_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    files_of(&ws, &t, cx);
    for files in [true, false] {
        in_main_window(&ws, cx, |ws, window, cx| {
            (ws.sidebar_open, ws.files_open) = (true, true);
            window.focus(&ws.tree.focus, cx);
            cx.notify();
        });
        if files {
            press(bounds("files-dock-0", cx).center(), MouseButton::Left, cx);
        }
        assert_eq!(t.types(cx), "", "the panel has the keyboard ({files})");
        press_arrow(if files { FILES_ARROW } else { LIST_ARROW }, cx);
        let now = state(&ws, cx);
        assert_eq!((now.0, now.2), (files, !files));
        assert_eq!(t.types(cx), "k", "files: {files}");
    }
}

child!(
    /// The arrow stays in its place, whatever the terminal prints. The thumb of its scroll bar can be dragged there and
    /// taken there again: while the mouse is on the bar and the thumb is under the arrow, the arrow is gone. From the side
    /// the mouse gets the arrow.
    the_arrow_stays_and_the_scroll_thumb_can_be_taken,
    thumb_child
);

#[gpui::test]
#[ignore = "child"]
fn thumb_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let home = bounds(FILES_ARROW, cx);
    for lines in [60, 840] {
        let lines: String = (0..lines).map(|n| format!("line {n}\r\n")).collect();
        t.tx.send(lines.into_bytes()).expect("open");
        settle(cx);
        assert_eq!(bounds(FILES_ARROW, cx), home, "output moves nothing");
    }
    // Where the thumb is, and how far the view is scrolled back.
    let bar = |cx: &mut VisualTestContext| {
        let (back, thumb, _) = t.view.read_with(cx, |v, _| v.scrollbar_probe());
        (thumb.expect("a thumb"), back)
    };
    for (files, list_right) in [(false, false), (true, false), (false, true)] {
        ws.update(cx, |ws, cx| {
            (ws.files_open, ws.sidebar_right, ws.sidebar_open) = (files, list_right, !list_right);
            cx.notify();
        });
        let arrows: &[&'static str] = match list_right {
            true => &[LIST_ARROW, FILES_ARROW],
            false => &[FILES_ARROW],
        };
        for id in arrows {
            let home = bounds(id, cx);
            let from = bar(cx).0;
            let to = gpui::point(from.x, home.center().y);
            // Along the bar, not from the side.
            cx.simulate_mouse_move(from - at(0.0, 100.0), None, Modifiers::none());
            cx.run_until_parked();
            drag(from, to, cx, |_| {});
            let (thumb, back) = bar(cx);
            assert!((thumb.y - to.y).abs() < px(6.0), "it was dragged");
            assert!(!shown(id, cx), "{id}: the thumb has the place");
            // Taken again there, and dragged on.
            drag(thumb, thumb - at(0.0, 80.0), cx, |_| {});
            assert!(bar(cx).1 > back, "{id}");
            assert_eq!(bounds(id, cx), home, "back in its place");
            let there = bar(cx).0;
            drag(there, to, cx, |_| {});
            // Off the bar and back from the side: the arrow.
            cx.simulate_mouse_move(to - at(300.0, 0.0), None, Modifiers::none());
            assert_eq!(bounds(id, cx), home);
        }
        press_arrow(FILES_ARROW, cx);
        assert_eq!(state(&ws, cx).2, !files, "the arrow takes the press");
    }
}

child!(
    /// Windows that draw their own frame (Linux) are resized at their edge. The arrow of a hidden panel is there, too, and
    /// takes its presses; beside it the edge is the window's.
    the_arrow_takes_the_press_at_the_windows_edge,
    frame_child
);

#[gpui::test]
#[ignore = "child"]
fn frame_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    let main = ws.read_with(cx, |ws, _| ws.main);
    cx.cx.simulate_window_decorations_change(
        main,
        gpui::Decorations::Client {
            tiling: gpui::Tiling::default(),
        },
    );
    ws.update(cx, |ws, cx| {
        ws.sidebar_open = false;
        cx.notify();
    });
    let y = bounds(LIST_ARROW, cx).center().y;
    // Beside the arrow: nothing reaches the terminal.
    drag(at(2.0, 300.0), at(400.0, 300.0), cx, |_| {});
    assert!(!t.view.read_with(cx, |v, _| v.has_selection()));
    assert!(!state(&ws, cx).0);
    press(gpui::point(px(2.0), y), MouseButton::Left, cx);
    assert!(state(&ws, cx).0, "the list is shown");
    press(
        gpui::point(px(1798.0), bounds(FILES_ARROW, cx).center().y),
        MouseButton::Left,
        cx,
    );
    assert!(state(&ws, cx).2, "the Files panel is shown");
}

child!(
    /// The button came up where nobody saw it, for example in another program: the next frame ends the drag.
    a_drag_whose_end_nobody_saw_is_over,
    lost_child
);

#[gpui::test]
#[ignore = "child"]
fn lost_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    settle(cx);
    let told = t.sizes.0.lock().expect("sizes").len();
    let from = on_strip(LIST, cx);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    for x in [300.0, 404.0] {
        let to = gpui::point(px(x), from.y);
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    }
    assert!(ws.read_with(cx, |ws, _| ws.side_drag.is_some()));
    cx.update(|window, cx| {
        cx.stop_active_drag(window);
        window.refresh();
    });
    settle(cx);
    assert!(ws.read_with(cx, |ws, _| ws.side_drag.is_none()));
    assert_eq!(crate::app_settings::load().0.sidebar_width, Some(400));
    let now = t.sizes.0.lock().expect("sizes").len();
    assert_eq!(now, told + 1, "the terminal has its size");
}

child!(
    /// Both panels are hidden: text is selected from the window's edge, where a pointer that is pushed to the left ends
    /// up, and the terminal's scroll bar is at the other edge.
    a_hidden_panel_leaves_the_mouse_to_what_is_there,
    edges_child
);

#[gpui::test]
#[ignore = "child"]
fn edges_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    ws.update(cx, |ws, cx| {
        (ws.sidebar_open, ws.sidebar_width) = (false, Some(300.0));
        cx.notify();
    });
    let lines: String = (0..300)
        .map(|n| format!("line {n} with some text\r\n"))
        .collect();
    t.tx.send(lines.into_bytes()).expect("open");
    settle(cx);
    drag(at(2.0, 600.0), at(600.0, 600.0), cx, |_| {});
    assert!(t.view.read_with(cx, |v, _| v.has_selection()));
    drag(at(1798.0, 800.0), at(1798.0, 300.0), cx, |_| {});
    assert!(t.view.read_with(cx, |v, _| v.scrollbar_probe().0) > 0);
    assert_eq!(state(&ws, cx), (false, Some(300.0), false, None));
}

child!(
    /// The same at the height of the arrows: they are as wide as the terminal's empty edge, so a selection starts on the
    /// first and on the last column there as in every other line, at every size of the interface.
    a_hidden_panels_arrow_leaves_every_column_to_the_mouse,
    columns_child
);

#[gpui::test]
#[ignore = "child"]
fn columns_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    cx.simulate_resize(gpui::size(px(1180.0), px(760.0)));
    // With a scroll bar, and text in every column.
    t.tx.send("0123456789".repeat(3000).into_bytes())
        .expect("open");
    ws.update(cx, |ws, cx| {
        ws.sidebar_open = false;
        cx.notify();
    });
    for size in [1.0, 1.25, 1.5, 2.0] {
        cx.simulate_scale_factor_change(size);
        settle(cx);
        let (grid, cell, cols) = t.view.read_with(cx, |v, _| v.grid_for_test());
        let end = grid.left() + cell * f32::from(cols);
        let middle = grid.left() + cell * f32::from(cols / 2);
        for (id, x) in [
            (LIST_ARROW, grid.left() + px(1.0)),
            (FILES_ARROW, end - cell + px(1.0)),
        ] {
            let arrow = bounds(id, cx);
            for y in [
                arrow.top() + px(1.0),
                arrow.center().y,
                arrow.bottom() - px(1.0),
            ] {
                // A click ends the selection before.
                press(gpui::point(middle, y), MouseButton::Left, cx);
                assert!(!t.view.read_with(cx, |v, _| v.has_selection()));
                drag(gpui::point(x, y), gpui::point(middle, y), cx, |_| {});
                assert!(
                    t.view.read_with(cx, |v, _| v.has_selection()),
                    "{size} {id} {y:?}"
                );
                assert_eq!(state(&ws, cx), (false, None, false, None), "{size} {id}");
            }
            // No part of a column is under it, but for less than a pixel by rounding.
            let over = if id == LIST_ARROW {
                arrow.right() - grid.left()
            } else {
                end - arrow.left()
            };
            assert!(over < px(1.0), "{size} {id}: {over:?}");
        }
    }
}

child!(
    /// No mouse button on a handle takes the keyboard.
    no_button_on_a_handle_takes_the_keyboard,
    buttons_child
);

#[gpui::test]
#[ignore = "child"]
fn buttons_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "lab-a", cx);
    // Of a closed panel only the arrow is there for the mouse.
    for button in [MouseButton::Right, MouseButton::Middle] {
        press(bounds(FILES_ARROW, cx).center(), button, cx);
        assert_eq!(t.types(cx), "k", "{button:?}");
    }
    press_arrow(FILES_ARROW, cx);
    for id in [LIST, FILES] {
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            press(on_strip(id, cx), button, cx);
            assert_eq!(t.types(cx), "k", "{id} {button:?}");
        }
    }
}

child!(
    /// The mouse moves by three pixels between press and release: still a click on the arrow.
    an_unsteady_click_on_the_arrow_is_a_click,
    unsteady_child
);

#[gpui::test]
#[ignore = "child"]
fn unsteady_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let _t = ssh_tab(&ws, "lab-a", cx);
    for by in [1.0, 3.0] {
        ws.update(cx, |ws, cx| {
            (ws.sidebar_open, ws.sidebar_width) = (false, Some(300.0));
            cx.notify();
        });
        let p = bounds(LIST_ARROW, cx).center();
        drag(p, p + at(0.0, by), cx, |_| {});
        assert!(state(&ws, cx).0, "moved by {by}");
    }
    // Further with the open one: a drag.
    let p = bounds(LIST_ARROW, cx).center();
    drag(p, p + at(40.0, 0.0), cx, |_| {});
    let (open, width, ..) = state(&ws, cx);
    assert!(open && near(width, 340.0), "{open} {width:?}");
}

#[path = "transfers_tests.rs"]
mod transfers;
