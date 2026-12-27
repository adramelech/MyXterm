use super::*;
use crate::workspace::{hosts_ui_tests, settings_page};
use gpui::TestAppContext;

/// The App Store edition never looks for updates: its offline mode doesn't speak of them, and a search for updates
/// doesn't lead there.
#[test]
fn the_store_edition_speaks_of_no_updates() {
    for text in [help(true), words(true), plate_tip(true)] {
        assert!(!text.is_empty() && !text.contains("update"), "{text}");
    }
    for text in [help(false), words(false), plate_tip(false)] {
        assert!(text.contains("update"), "{text}");
    }
    let row = (settings_page::SETTINGS.iter())
        .find(|d| d.id == SETTING)
        .expect("the switch");
    let shown = [
        row.help.to_string(),
        row.synonyms.into_iter().collect::<Vec<_>>().join(" "),
    ];
    for text in shown {
        assert_eq!(text.contains("update"), !crate::edition::STORE, "{text}");
    }
}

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
