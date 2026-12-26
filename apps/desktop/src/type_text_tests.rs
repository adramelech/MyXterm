use super::*;
use crate::rdp_view::RdpView;
use crate::workspace::hosts_ui_tests;
use crate::workspace::strips::MAIN_STRIP;
use gpui::{TestAppContext, VisualTestContext};
use myxterm_sessions::{Entry, Kind};

#[test]
fn what_is_typed_and_what_is_left_out() {
    let t = Text::of("one\r\ntwo\tthree\u{1b}[0m\r\n");
    assert_eq!(t.chars.iter().collect::<String>(), "one\ntwo\tthree[0m");
    assert_eq!((t.enters, t.left_out, t.covered), (1, 1, false));
    assert!(Text::of("S3cret!pass\n").covered);
    assert!(!Text::of("").covered && Text::of("\n\n").chars.is_empty());
}

#[test]
fn keys_go_to_the_tab_and_esc_stops_them() {
    hosts_ui_tests::in_profile("workspace::type_text::tests::typing_child");
}

/// A connected remote desktop in a tab of the main window, in front.
fn rdp_tab<'a>(
    env: Option<&str>,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Workspace>,
    Entity<RdpView>,
    &'a mut VisualTestContext,
) {
    let (ws, cx) = hosts_ui_tests::open(cx, 1);
    let entry = Entry {
        id: "s-lab".into(),
        name: "lab".into(),
        kind: Kind::Rdp,
        host: "192.0.2.10".into(),
        environment: env.map(Into::into),
        ..Default::default()
    };
    let rdp = ws.update_in(cx, |ws, window, cx| {
        let rdp = cx.new(|cx| RdpView::new(&entry, true, window, cx));
        rdp.update(cx, |v, _| v.connected_for_test(1280, 720));
        let at = ws.push_tab(MAIN_STRIP, Tab::Rdp(rdp.clone()));
        ws.activate(at, window, cx);
        rdp
    });
    cx.run_until_parked();
    (ws, rdp, cx)
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn typing_child(cx: &mut TestAppContext) {
    let (ws, rdp, cx) = rdp_tab(None, cx);
    let open = |text: &str, cx: &mut VisualTestContext| {
        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into())));
        ws.update_in(cx, |ws, window, cx| ws.type_clipboard(window, cx));
        cx.run_until_parked();
    };
    let sent = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| rdp.update(cx, |v, _| v.take_sent_for_test()))
            .iter()
            .filter(|c| c.contains("down: true"))
            .count()
    };
    sent(cx);
    open("ab\n\u{44f}\n", cx);
    assert_eq!(sent(cx), 0, "nothing before the button");
    cx.simulate_keystrokes("enter");
    for _ in 0..10 {
        cx.executor().advance_clock(NORMAL);
        cx.run_until_parked();
    }
    // a, b, Enter, я; not the last line break. The sheet closes by itself.
    assert_eq!(sent(cx), 4);
    assert!(ws.read_with(cx, |ws, _| ws.sheet.is_none()));

    open(&"a".repeat(100), cx);
    cx.simulate_keystrokes("enter");
    cx.executor().advance_clock(NORMAL);
    // A key in between goes nowhere; Esc stops.
    cx.simulate_keystrokes("z escape");
    let n = sent(cx);
    assert!((1..5).contains(&n), "{n}");
    cx.executor().advance_clock(NORMAL * 50);
    cx.run_until_parked();
    assert_eq!(sent(cx), 0);
    cx.simulate_keystrokes("escape");
    assert!(ws.read_with(cx, |ws, _| ws.sheet.is_none()));
}

#[test]
fn a_prod_host_needs_the_button() {
    hosts_ui_tests::in_profile("workspace::type_text::tests::prod_child");
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn prod_child(cx: &mut TestAppContext) {
    let (ws, rdp, cx) = rdp_tab(Some("prod"), cx);
    cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("reboot".into())));
    ws.update_in(cx, |ws, window, cx| ws.type_clipboard(window, cx));
    cx.run_until_parked();
    cx.update(|_, cx| rdp.update(cx, |v, _| v.take_sent_for_test()));
    cx.simulate_keystrokes("enter");
    cx.executor().advance_clock(NORMAL * 5);
    cx.run_until_parked();
    let sent = |cx: &mut VisualTestContext| {
        let all = cx.update(|_, cx| rdp.update(cx, |v, _| v.take_sent_for_test()));
        all.iter().filter(|c| c.contains("down: true")).count()
    };
    assert_eq!(sent(cx), 0);
    let at = cx.debug_bounds("type-start").expect("the button").center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(sent(cx) > 0);

    // BUG-254: started with the button, which is gone while it types; Esc still stops.
    cx.simulate_keystrokes("escape");
    sent(cx);
    cx.executor().advance_clock(NORMAL * 50);
    cx.run_until_parked();
    assert_eq!(sent(cx), 0);
    let typing = |cx: &mut VisualTestContext| {
        let view = ws.read_with(cx, |ws, _| ws.sheet.as_ref().map(|s| s.view.clone()));
        let sheet = view.and_then(|v| v.downcast::<TypeSheet>().ok());
        sheet.map(|s| s.read_with(cx, |s, _| s.typing.is_some()))
    };
    assert_eq!(typing(cx), Some(false), "stopped, not closed");
}
