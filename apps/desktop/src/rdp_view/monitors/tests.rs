use super::super::pane_ui_tests::{connected, sent};
use super::*;
use gpui::{TestAppContext, VisualTestContext, WindowHandle};

type Tab<'a> = (Entity<RdpView>, &'a mut VisualTestContext);

fn with<R>(
    rdp: &Entity<RdpView>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&mut RdpView, &mut Context<RdpView>) -> R,
) -> R {
    let r = cx.update(|_, cx| rdp.update(cx, f));
    cx.run_until_parked();
    r
}

fn event(rdp: &Entity<RdpView>, e: Event, cx: &mut VisualTestContext) {
    with(rdp, cx, |v, cx| v.took(vec![Update::Event(e)], cx));
}

fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(RESIZE_DEBOUNCE * 2);
    cx.run_until_parked();
}

fn windows(rdp: &Entity<RdpView>, cx: &mut VisualTestContext) -> Vec<AnyWindowHandle> {
    with(rdp, cx, |v, _| {
        v.monitors.shown.iter().map(|s| s.window).collect()
    })
}

fn open_windows(cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| cx.windows().len())
}

/// On both monitors, and the remote has drawn for them.
fn on_two(cx: &mut TestAppContext) -> Tab<'_> {
    two_monitors_for_test(cx);
    let (rdp, _, cx) = connected(cx);
    with(&rdp, cx, |v, cx| {
        v.sharp = RdpSharp::Always;
        v.use_monitors(cx);
    });
    settle(cx);
    let size = with(&rdp, cx, |v, _| {
        v.monitors.layout.as_ref().map(Layout::size)
    });
    let (width, height) = size.expect("asked for");
    event(&rdp, Event::DesktopSize { width, height }, cx);
    (rdp, cx)
}

fn of(w: AnyWindowHandle, cx: &mut VisualTestContext) -> VisualTestContext {
    let w: WindowHandle<MonitorWindow> = w.downcast().expect("a monitor's window");
    VisualTestContext::from_window(w.into(), cx)
}

fn middle(rdp: &Entity<RdpView>, i: usize, cx: &mut VisualTestContext) -> gpui::Point<Pixels> {
    with(rdp, cx, |v, _| {
        v.monitors.shown[i].seen.get().picture.center()
    })
}

/// One window per monitor, the remote is asked for exactly their pictures, and the tab gets it back.
#[gpui::test]
fn a_desktop_goes_onto_the_monitors_and_back(cx: &mut TestAppContext) {
    let (rdp, cx) = on_two(cx);
    assert_eq!((windows(&rdp, cx).len(), open_windows(cx)), (2, 3));
    let layout = with(&rdp, cx, |v, _| v.arranged().cloned()).expect("arranged");
    with(&rdp, cx, |v, _| {
        for (i, s) in v.monitors.shown.iter().enumerate() {
            let seen = s.seen.get();
            let (part, size) = (layout.part(i), seen.picture.size);
            let px = |v: Pixels| f32::from(v) * seen.device;
            assert!((px(size.width) - f32::from(part.w)).abs() < 2.0);
            assert!((px(size.height) - f32::from(part.h)).abs() < 2.0);
            assert!(size.height < seen.window.height, "the strip is above it");
        }
        assert!(v.monitors_exact());
    });
    assert_eq!(layout.part(1).x, layout.part(0).w);
    let asked = sent(&rdp, cx);
    assert_eq!(
        asked.iter().filter(|c| c.starts_with("Monitors")).count(),
        1
    );
    assert!(!asked.iter().any(|c| c.starts_with("Resize")), "{asked:?}");
    // The tab: a card, and no input from there.
    assert!(cx.debug_bounds("rdp-monitors-back").is_some());
    let click = |cx: &mut VisualTestContext| {
        cx.simulate_click(gpui::point(px(30.0), px(700.0)), gpui::Modifiers::none());
        cx.run_until_parked();
    };
    click(cx);
    cx.simulate_keystrokes("enter");
    assert!(sent(&rdp, cx).is_empty() && !with(&rdp, cx, |v, _| v.captured));

    let at = cx.debug_bounds("rdp-monitors-back").expect("card").center();
    cx.simulate_click(at, gpui::Modifiers::none());
    settle(cx);
    assert_eq!((windows(&rdp, cx).len(), open_windows(cx)), (0, 1));
    let back = sent(&rdp, cx);
    assert!(back.iter().any(|c| c.starts_with("Resize")), "{back:?}");
    assert!(with(&rdp, cx, |v, _| v.is_live()), "still connected");
}

/// APP-110: a monitor's window has a root of its own, and shows nothing of the desktop while MyXterm is locked.
#[gpui::test]
fn the_lock_covers_the_monitors(cx: &mut TestAppContext) {
    use crate::workspace::app_lock::set_locked_for_test;
    let (rdp, cx) = on_two(cx);
    let first = windows(&rdp, cx)[0];
    let at = middle(&rdp, 0, cx);
    let drawn = |cx: &mut VisualTestContext| {
        let _ = cx.update(|_, cx| first.update(cx, |_, w, _| w.refresh()));
        cx.run_until_parked();
        let mut there = of(first, cx);
        there.debug_bounds("rdp-one-window").is_some()
    };
    assert!(drawn(cx), "the strip is there");
    of(first, cx).simulate_click(at, gpui::Modifiers::none());
    assert!(
        with(&rdp, cx, |v, _| v.captured),
        "the desktop has the keyboard"
    );
    sent(&rdp, cx);
    let name = with(&rdp, cx, |v, _| v.title());
    let titles = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| cx.defer(monitor_titles));
        cx.run_until_parked();
        let all = windows(&rdp, cx);
        all.into_iter()
            .map(|w| of(w, cx).window_title().unwrap_or_default())
            .collect::<Vec<_>>()
    };
    assert_eq!(titles(cx), [name.clone(), name.clone()]);
    set_locked_for_test(true);
    let shown = drawn(cx);
    let hidden = titles(cx);
    let closed = of(first, cx).simulate_close();
    let mut there = of(first, cx);
    there.simulate_click(at, gpui::Modifiers::none());
    there.simulate_input("secret");
    there.simulate_keystrokes("enter");
    let got = sent(&rdp, cx);
    set_locked_for_test(false);
    assert!(!shown, "nothing of the tab is drawn");
    assert_eq!(hidden, ["MyXterm", "MyXterm"], "nor named");
    assert!(!closed && windows(&rdp, cx).len() == 2, "nor closed");
    assert_eq!(titles(cx), [name.clone(), name]);
    assert!(
        got.is_empty(),
        "no click and no key goes to the computer: {got:?}"
    );
    assert!(drawn(cx), "and back");
}

/// The session's own choice opens them after Connected, but never over another tab or program.
#[gpui::test]
fn monitors_open_by_themselves_only_in_front(cx: &mut TestAppContext) {
    two_monitors_for_test(cx);
    let (rdp, _, cx) = connected(cx);
    let start = |v: &mut RdpView, cx: &mut Context<RdpView>| v.monitors_at_start(cx);
    with(&rdp, cx, start);
    assert_eq!(windows(&rdp, cx).len(), 0, "not asked for");
    with(&rdp, cx, |v, _| v.monitors.own = Some(RdpMonitors::All));
    with(&rdp, cx, |v, _| v.visible = false);
    with(&rdp, cx, start);
    assert_eq!(windows(&rdp, cx).len(), 0, "another tab is in front");
    with(&rdp, cx, |v, _| v.visible = true);
    cx.deactivate_window();
    with(&rdp, cx, start);
    assert_eq!(windows(&rdp, cx).len(), 0, "another program is in front");
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    with(&rdp, cx, start);
    assert_eq!(windows(&rdp, cx).len(), 2);

    // Chosen monitors that aren't there: the tab keeps the desktop and says so.
    with(&rdp, cx, |v, cx| {
        v.leave_monitors(None, cx);
        v.monitors.own = Some(RdpMonitors::These(vec!["gone".into(), "too".into()]));
        v.use_monitors(cx);
    });
    assert_eq!(windows(&rdp, cx).len(), 0);
    assert!(with(&rdp, cx, |v, _| v.notice.is_some()));
}

/// A click on the other monitor moves the keyboard there; the first window going behind doesn't let go of it.
#[gpui::test]
fn the_keyboard_follows_the_click_to_another_monitor(cx: &mut TestAppContext) {
    let (rdp, cx) = on_two(cx);
    let all = windows(&rdp, cx);
    let (a, b) = (middle(&rdp, 0, cx), middle(&rdp, 1, cx));
    let layout = with(&rdp, cx, |v, _| v.arranged().cloned()).expect("arranged");
    let (mut first, mut second) = (of(all[0], cx), of(all[1], cx));
    sent(&rdp, cx);
    let press = |w: &mut VisualTestContext, at| {
        w.update(|window, _| window.activate_window());
        w.simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::none());
        w.simulate_mouse_up(at, MouseButton::Left, gpui::Modifiers::none());
        w.run_until_parked();
    };
    let x_of = |rdp: &Entity<RdpView>, cx: &mut VisualTestContext| {
        let at = with(rdp, cx, |v, _| v.last_pointer).expect("moved");
        at.0
    };
    press(&mut first, a);
    assert!(with(&rdp, cx, |v, _| v.captured));
    assert!(x_of(&rdp, cx) < layout.part(1).x);
    press(&mut second, b);
    with(&rdp, cx, |v, _| {
        assert!(v.captured, "the first window's loss of focus let go");
        assert_eq!(v.monitors.keys, Some(all[1].window_id()));
    });
    assert!(x_of(&rdp, cx) >= layout.part(1).x);
    sent(&rdp, cx);
    second.simulate_keystrokes("ctrl-c");
    let keys = sent(&rdp, cx);
    assert!(keys.iter().any(|c| c.starts_with("Key")), "{keys:?}");

    // A drag that began on the first monitor goes on over the second.
    first.simulate_mouse_down(a, MouseButton::Left, gpui::Modifiers::none());
    let beyond = gpui::point(a.x + px(1920.0), a.y);
    first.simulate_mouse_move(beyond, MouseButton::Left, gpui::Modifiers::none());
    assert!(x_of(&rdp, cx) >= layout.part(1).x);
    first.simulate_mouse_up(beyond, MouseButton::Left, gpui::Modifiers::none());

    // Another program in front: the keyboard is let go.
    press(&mut second, b);
    second.deactivate_window();
    assert!(!with(&rdp, cx, |v, _| v.captured));
}

/// Unplugged, refused, unanswered, closed or disconnected: the windows go, the connection only in the last case.
#[gpui::test]
fn everything_ends_in_one_window_again(cx: &mut TestAppContext) {
    let (rdp, cx) = on_two(cx);
    let again = |cx: &mut VisualTestContext| {
        with(&rdp, cx, |v, cx| {
            v.notice = None;
            v.use_monitors(cx);
        });
        settle(cx);
        assert_eq!(windows(&rdp, cx).len(), 2);
    };
    let back = |cx: &mut VisualTestContext, said: bool| {
        cx.run_until_parked();
        assert_eq!((windows(&rdp, cx).len(), open_windows(cx)), (0, 1));
        assert_eq!(with(&rdp, cx, |v, _| v.notice.is_some()), said);
    };
    cx.simulate_display_removed(DisplayId::new(2));
    back(cx, true);
    assert_eq!(with(&rdp, cx, |v, _| v.monitors.count), 1);
    two_monitors_for_test(cx);

    again(cx);
    event(&rdp, Event::MonitorsUnavailable, cx);
    back(cx, true);

    with(&rdp, cx, |v, _| v.remote = (1280, 720));
    again(cx);
    cx.executor().advance_clock(ANSWER);
    back(cx, true);

    again(cx);
    let one = windows(&rdp, cx)[1];
    let mut w = of(one, cx);
    assert!(w.simulate_close());
    assert_eq!(
        open_windows(cx),
        2,
        "the other one went; this one is the system's to close"
    );
    w.update(|window, _| window.remove_window());
    back(cx, false);

    again(cx);
    with(&rdp, cx, |v, cx| v.reconnect(cx));
    back(cx, false);
    with(&rdp, cx, |v, _| assert!(matches!(v.phase, Phase::Card)));
}

/// Another tab in front: the monitors stay as they are, and the tab is told to rest once they close.
#[gpui::test]
fn another_tab_leaves_the_monitors_alone(cx: &mut TestAppContext) {
    let (rdp, cx) = on_two(cx);
    sent(&rdp, cx);
    cx.update(|window, cx| rdp.update(cx, |v, cx| v.set_visible(false, window, cx)));
    cx.run_until_parked();
    assert_eq!(windows(&rdp, cx).len(), 2);
    assert!(sent(&rdp, cx).is_empty());
    with(&rdp, cx, |v, cx| v.leave_monitors(None, cx));
    let rest = sent(&rdp, cx);
    assert_eq!(rest.last().map(String::as_str), Some("Visible(false)"));
}

/// The windows don't outlive the tab, and don't keep it.
#[gpui::test]
fn the_windows_close_with_the_tab(cx: &mut TestAppContext) {
    struct Empty;
    impl Render for Empty {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    let (rdp, cx) = on_two(cx);
    let weak = rdp.downgrade();
    drop(rdp);
    // What the workspace does with a closed tab: nothing of it is drawn or held any more.
    cx.update(|window, cx| {
        window.replace_root(cx, |_, _| Empty);
        window.refresh();
    });
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(weak.upgrade().is_none(), "something keeps the closed tab");
    assert_eq!(open_windows(cx), 1);
}

/// "In front" is what the window was told by the system, not which of our windows the application calls active.
#[gpui::test]
fn in_front_is_what_the_window_was_told(cx: &mut TestAppContext) {
    let (rdp, _, cx) = connected(cx);
    let home = with(&rdp, cx, |v, _| v.home);
    cx.deactivate_window();
    cx.cx.update(|cx| {
        let _ = home.update(cx, |_, window, _| window.activate_window());
        assert_eq!(cx.active_window(), Some(home), "the application says so");
        assert!(!in_front(home, cx), "the window hasn't been told");
    });
    cx.run_until_parked();
    assert!(cx.cx.update(|cx| in_front(home, cx)));
}

/// The monitor with the keyboard is unplugged while two stay: nothing is held on the remote any more, and the next
/// click takes the keyboard as always.
#[gpui::test]
fn unplugging_the_monitor_with_the_keyboard_lets_go(cx: &mut TestAppContext) {
    monitors_for_test(3, cx);
    let (rdp, _, cx) = connected(cx);
    with(&rdp, cx, |v, cx| v.use_monitors(cx));
    settle(cx);
    let size = with(&rdp, cx, |v, _| {
        v.monitors.layout.as_ref().map(Layout::size)
    });
    let (width, height) = size.expect("asked for");
    event(&rdp, Event::DesktopSize { width, height }, cx);
    let all = windows(&rdp, cx);
    let at = middle(&rdp, 2, cx);
    let mut third = of(all[2], cx);
    let press = |w: &mut VisualTestContext, at| {
        w.update(|window, _| window.activate_window());
        w.simulate_click(at, gpui::Modifiers::none());
        w.run_until_parked();
    };
    press(&mut third, at);
    assert!(with(&rdp, cx, |v, _| v.captured));
    sent(&rdp, cx);
    cx.simulate_display_removed(DisplayId::new(3));
    settle(cx);
    assert_eq!(windows(&rdp, cx), all[..2]);
    with(&rdp, cx, |v, _| {
        assert!(
            !v.captured,
            "the keyboard stayed with a window that is gone"
        );
        assert_eq!(v.monitors.keys, None);
    });
    let said = sent(&rdp, cx);
    assert_eq!(
        said.first().map(String::as_str),
        Some("ReleaseAll"),
        "{said:?}"
    );
    assert!(said.iter().any(|c| c.starts_with("Monitors")), "{said:?}");
}

/// All monitors of the desktop go in one message (a dock): the tab has it back, says why, and can start again.
#[gpui::test]
fn all_monitors_can_go_at_once(cx: &mut TestAppContext) {
    let (rdp, cx) = on_two(cx);
    sent(&rdp, cx);
    PLACES.with(|p| p.borrow_mut().clear());
    cx.simulate_display_removed(DisplayId::new(2));
    settle(cx);
    assert_eq!((windows(&rdp, cx).len(), open_windows(cx)), (0, 1));
    with(&rdp, cx, |v, _| {
        assert!(v.notice.is_some(), "no word why");
        assert!(v.monitors.layout.is_none() && v.monitors.answer.is_none());
    });
    let back = sent(&rdp, cx);
    assert!(back.iter().any(|c| c.starts_with("Resize")), "{back:?}");

    two_monitors_for_test(cx);
    with(&rdp, cx, |v, cx| v.use_monitors(cx));
    settle(cx);
    let again = sent(&rdp, cx);
    assert!(again.iter().any(|c| c.starts_with("Monitors")), "{again:?}");
}

/// More monitors than a layout may have: said before a window opens.
#[gpui::test]
fn too_many_monitors_open_nothing(cx: &mut TestAppContext) {
    monitors_for_test(17, cx);
    let (rdp, _, cx) = connected(cx);
    with(&rdp, cx, |v, cx| v.use_monitors(cx));
    assert_eq!((windows(&rdp, cx).len(), open_windows(cx)), (0, 1));
    assert!(with(&rdp, cx, |v, _| v.notice.is_some()));
}

/// The server hands the session over while its answer is still awaited: the old wait doesn't end the new one.
#[gpui::test]
fn a_handover_starts_the_wait_for_monitors_anew(cx: &mut TestAppContext) {
    two_monitors_for_test(cx);
    let (rdp, _, cx) = connected(cx);
    with(&rdp, cx, |v, cx| v.use_monitors(cx));
    settle(cx);
    cx.executor().advance_clock(ANSWER / 2);
    with(&rdp, cx, |v, cx| {
        assert!(v.monitors.answer.is_some());
        v.monitors_at_start(cx);
    });
    cx.executor().advance_clock(ANSWER);
    cx.run_until_parked();
    assert_eq!(windows(&rdp, cx).len(), 2);
}

/// In full screen on one monitor, drawn once.
fn on_one(cx: &mut TestAppContext, prod: bool) -> Tab<'_> {
    let (rdp, _, cx) = connected(cx);
    with(&rdp, cx, |v, cx| {
        v.prod = prod;
        v.sharp = RdpSharp::Always;
        v.full_screen_on_one(cx);
    });
    settle(cx);
    let (width, height, _) = with(&rdp, cx, |v, _| v.requested);
    event(&rdp, Event::DesktopSize { width, height }, cx);
    (rdp, cx)
}

/// Issue #561: one window in full screen, the remote gets its size and keeps one monitor; a click and the way back.
#[gpui::test]
fn a_desktop_fills_one_monitor_and_comes_back(cx: &mut TestAppContext) {
    let (rdp, cx) = on_one(cx, false);
    let all = windows(&rdp, cx);
    assert_eq!((all.len(), open_windows(cx)), (1, 2));
    let said = sent(&rdp, cx);
    assert!(said.iter().any(|c| c.starts_with("Resize")), "{said:?}");
    assert!(!said.iter().any(|c| c.starts_with("Monitors")), "{said:?}");
    with(&rdp, cx, |v, _| {
        let seen = v.monitors.shown[0].seen.get();
        let strip = px(size::IDENTITY_STRIP_FLAT + size::BAND);
        assert_eq!(seen.picture.size.width, seen.window.width);
        assert_eq!(seen.picture.size.height, seen.window.height - strip);
        assert!(v.monitors_exact());
    });
    let mut w = of(all[0], cx);
    assert!(w.update(|window, _| window.is_fullscreen()));
    w.simulate_click(gpui::point(px(0.0), px(400.0)), gpui::Modifiers::none());
    w.run_until_parked();
    with(&rdp, cx, |v, _| {
        assert!(v.captured);
        assert_eq!(v.last_pointer.map(|p| p.0), Some(0));
    });
    // Another tab in front changes nothing; the answer of a server without other sizes neither.
    cx.update(|window, cx| rdp.update(cx, |v, cx| v.set_visible(false, window, cx)));
    event(&rdp, Event::ResizeUnavailable, cx);
    assert_eq!(windows(&rdp, cx).len(), 1);
    cx.update(|window, cx| rdp.update(cx, |v, cx| v.set_visible(true, window, cx)));
    with(&rdp, cx, |v, cx| v.leave_monitors(None, cx));
    assert_eq!((windows(&rdp, cx).len(), open_windows(cx)), (0, 1));
    with(&rdp, cx, |v, _| {
        assert!(v.is_live() && !v.captured && !v.monitors.one);
    });
}

/// The strip is there whole, above the picture, for every desktop and whoever has the keyboard; the name stands out for
/// three seconds each time the desktop takes it, and nothing changes its size for that.
#[gpui::test]
fn the_strip_of_a_full_screen_desktop_always_stays(cx: &mut TestAppContext) {
    for prod in [false, true] {
        let (rdp, cx) = on_one(cx, prod);
        let mut w = of(windows(&rdp, cx)[0], cx);
        let shows = |w: &mut VisualTestContext, cx: &mut VisualTestContext| {
            w.run_until_parked();
            let strip = w.debug_bounds("rdp-strip").expect("the strip");
            let seen = with(&rdp, cx, |v, _| v.monitors.shown[0].seen.get());
            assert_eq!(f32::from(strip.origin.y), 0.0);
            assert_eq!(
                f32::from(strip.size.height),
                size::IDENTITY_STRIP_FLAT + size::BAND
            );
            assert_eq!(seen.picture.origin.y, strip.bottom());
            w.debug_bounds("stands-out").is_some()
        };
        assert!(!shows(&mut w, cx));
        sent(&rdp, cx);
        w.simulate_click(gpui::point(px(500.0), px(400.0)), gpui::Modifiers::none());
        assert!(shows(&mut w, cx), "it took the keyboard");
        cx.executor().advance_clock(Duration::from_secs(2));
        assert!(shows(&mut w, cx));
        cx.executor().advance_clock(Duration::from_secs(2));
        assert!(!shows(&mut w, cx));
        with(&rdp, cx, |v, cx| v.release_keyboard(cx));
        assert!(!shows(&mut w, cx));
        let said = sent(&rdp, cx);
        assert!(!said.iter().any(|c| c.starts_with("Resize")), "{said:?}");
        with(&rdp, cx, |v, cx| v.leave_monitors(None, cx));
    }
}

/// The session's own choice opens it after Connected, and its monitor going away ends it.
#[gpui::test]
fn full_screen_opens_by_itself_and_ends_with_its_monitor(cx: &mut TestAppContext) {
    let (rdp, _, cx) = connected(cx);
    with(&rdp, cx, |v, cx| {
        v.monitors.own = Some(RdpMonitors::One);
        v.monitors_at_start(cx);
    });
    settle(cx);
    assert_eq!(windows(&rdp, cx).len(), 1);
    with(&rdp, cx, |v, cx| {
        assert!(v.monitors.one);
        v.monitors.shown[0].display.id = DisplayId::new(77);
        v.displays_changed(cx);
    });
    assert_eq!((windows(&rdp, cx).len(), open_windows(cx)), (0, 1));
    assert!(with(&rdp, cx, |v, _| v.notice.is_some()));
}
