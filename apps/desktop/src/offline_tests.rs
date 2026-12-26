use super::*;
use crate::workspace::hosts_ui_tests;
use gpui::TestAppContext;

/// The switch in Settings: the update gate closes at once, the status bar says it, own links are copied.
#[test]
fn offline_mode_closes_the_update_gate() {
    hosts_ui_tests::in_profile_with("offline::tests::offline_child", &[]);
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn offline_child(cx: &mut TestAppContext) {
    let (ws, cx) = hosts_ui_tests::open(cx, 1);
    assert!(!on());
    assert!(cx.debug_bounds("offline-plate").is_none());
    ws.update_in(cx, |ws, w, cx| ws.open_settings_words("offline", w, cx));
    cx.run_until_parked();
    let at = cx
        .debug_bounds("setting-control-offline")
        .expect("the switch")
        .center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(on());
    assert!(cx.debug_bounds("offline-plate").is_some());
    cx.update(|_, cx| open_own("https://myxterm.org", cx));
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some("https://myxterm.org"));
    assert!(
        crate::app_settings::load().0.offline,
        "kept for the next start"
    );
}
