use super::*;
use crate::workspace::hosts_ui_tests;
use gpui::{Modifiers, TestAppContext};

#[test]
fn the_list_is_bounded_and_counts_repeats() {
    let mut n = Notices::default();
    n.add("Saved", Severity::Info);
    n.add("Saved", Severity::Info);
    n.add("No route", Severity::Warning);
    assert_eq!((n.len(), n.unseen), (2, 1));
    assert_eq!(n.get(0).map(|n| n.text.as_str()), Some("No route"));
    assert_eq!(n.get(1).map(|n| n.times), Some(2));
    for i in 0..500 {
        n.add(&format!("{i}"), Severity::Warning);
    }
    assert_eq!((n.len(), n.unseen), (MAX, MAX));
    assert_eq!(n.get(0).map(|n| n.text.as_str()), Some("499"));
}

#[test]
fn messages_stay_readable_after_they_went() {
    hosts_ui_tests::in_profile("workspace::notices::tests::notices_child");
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn notices_child(cx: &mut TestAppContext) {
    let (ws, cx) = hosts_ui_tests::open(cx, 1);
    let texts = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            let n = cx.default_global::<Notices>();
            (0..n.len())
                .filter_map(|i| n.get(i).map(|n| n.text.clone()))
                .collect::<Vec<_>>()
        })
    };
    cx.update(|_, cx| cx.default_global::<Notices>().notes.clear());
    ws.update(cx, |ws, cx| {
        ws.toasts.clear();
        ws.push_toast("Saved a".into(), cx);
        ws.banner = Some("The port is taken".into());
        cx.notify();
    });
    cx.run_until_parked();
    // Drawn again: a banner that stays is one note.
    ws.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(texts(cx), ["The port is taken", "Saved a"]);
    let before = cx.update(|window, cx| window.focused(cx));
    let button = cx.debug_bounds("notices-button").expect("the button");
    cx.simulate_click(button.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("notices-sheet").is_some());
    assert_eq!(cx.update(|_, cx| cx.global::<Notices>().unseen), 0);
    // By keyboard only: take one away, copy the other, close.
    cx.simulate_keystrokes("delete");
    assert_eq!(texts(cx), ["Saved a"]);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some("Saved a"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("notices-sheet").is_none());
    assert!(before.is_none() || cx.update(|window, cx| window.focused(cx)).is_some());
}

/// BUG-253: in a small window (or at 200 %) the parts of a sheet keep their height, and the last one is reached
/// with the wheel.
#[gpui::test]
fn a_sheet_in_a_small_window_scrolls(cx: &mut gpui::TestAppContext) {
    struct Small(FocusHandle);
    impl Render for Small {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let row = |id: &'static str| div().h(px(60.0)).debug_selector(move || id.into());
            sheet_frame("small", "Small", &self.0, 500.0)
                .child(row("first"))
                .children(["a", "b", "c", "d"].map(row))
                .child(row("last"))
                .footer(row("buttons"))
                .finish()
        }
    }
    let (_, cx) = cx.add_window_view(|_, cx| Small(cx.focus_handle()));
    cx.simulate_resize(gpui::size(px(400.0), px(300.0)));
    cx.run_until_parked();
    let first = cx.debug_bounds("first").expect("drawn");
    assert_eq!(f32::from(first.size.height), 60.0);
    assert!(cx.debug_bounds("last").expect("laid out").top() > px(300.0));
    let buttons = cx.debug_bounds("buttons").expect("drawn");
    assert!(buttons.bottom() < px(300.0), "always in view");
    cx.simulate_event(gpui::ScrollEvent {
        position: first.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-2000.0))),
        ..Default::default()
    });
    cx.run_until_parked();
    let last = cx.debug_bounds("last").expect("drawn");
    assert!(last.bottom() <= buttons.top(), "{last:?}");
}

/// Opened with its button or from the command box, the list gives the keyboard back to the terminal when it closes.
#[test]
#[cfg_attr(
    feature = "mac-app-store",
    ignore = "opens a local terminal, which this edition has not; the list is the same code"
)]
fn a_closed_list_gives_the_keyboard_to_the_terminal() {
    hosts_ui_tests::in_profile("workspace::notices::tests::keyboard_back_child");
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn keyboard_back_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(crate::bindings);
    cx.update(crate::text_input::bind_keys);
    let (ws, cx) = hosts_ui_tests::open(cx, 1);
    ws.update_in(cx, |ws, window, cx| ws.open_local(window, cx));
    cx.run_until_parked();
    let in_terminal = |cx: &mut gpui::VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let ws = ws.read(cx);
            match ws.tabs.get(ws.active_in(window)) {
                Some(Tab::Terminal(t)) => t.pane().view.focus_handle(cx).is_focused(window),
                _ => false,
            }
        })
    };
    assert!(in_terminal(cx));
    for by_button in [true, false] {
        if by_button {
            ws.update(cx, |ws, cx| {
                ws.toasts.clear();
                ws.push_toast("Saved a".into(), cx)
            });
            cx.run_until_parked();
            let button = cx.debug_bounds("notices-button").expect("the button");
            cx.simulate_click(button.center(), Modifiers::default());
        } else {
            let open = if cfg!(target_os = "macos") {
                "cmd-k"
            } else {
                "ctrl-shift-k"
            };
            cx.simulate_keystrokes(open);
            cx.simulate_input("notifications");
            cx.simulate_keystrokes("enter");
        }
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.sheet.is_some()), "{by_button}");
        // Its cross: a key would need its release first.
        ws.update_in(cx, |ws, window, cx| {
            let sheet = ws.sheet.as_ref().expect("open").view.clone();
            let sheet = sheet.downcast::<NoticesSheet>().expect("the list");
            window.defer(cx, move |_, cx| sheet.update(cx, |_, cx| cx.emit(Closed)));
        });
        assert!(in_terminal(cx), "by its button: {by_button}");
    }
}
