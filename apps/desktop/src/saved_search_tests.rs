use super::*;
use crate::workspace::hosts_ui_tests;
use gpui::{Modifiers, TestAppContext, VisualTestContext};

#[test]
fn a_settings_file_is_cleaned() {
    let mut list = vec![
        "  env:prod   core ".to_string(),
        "env:prod core".into(),
        " ".into(),
    ];
    assert_eq!(checked(&list), ["env:prod core"]);
    list.extend((0..50).map(|i| i.to_string()));
    assert_eq!(checked(&list).len(), MAX);
}

#[test]
fn a_search_is_kept_and_used_again() {
    hosts_ui_tests::in_profile("workspace::saved_search::tests::kept_child");
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn kept_child(cx: &mut TestAppContext) {
    let (ws, cx) = hosts_ui_tests::open(cx, 3);
    let click = |name: &'static str, cx: &mut VisualTestContext| {
        cx.run_until_parked();
        let at = cx.debug_bounds(name).unwrap_or_else(|| panic!("{name}"));
        cx.simulate_click(at.center(), Modifiers::default());
        cx.run_until_parked();
    };
    let saved = || crate::app_settings::load().0.saved_searches;
    assert!(cx.debug_bounds("filter-save").is_none());
    ws.update(cx, |ws, cx| ws.set_filter("kind:rdp  -env:lab".into(), cx));
    click("filter-save", cx);
    assert_eq!(saved(), ["kind:rdp -env:lab"]);
    // The chip clears its own search and brings it back.
    click("saved-search-0", cx);
    assert_eq!(ws.read_with(cx, |ws, _| ws.filter.clone()), "");
    click("saved-search-0", cx);
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.filter.clone()),
        "kind:rdp -env:lab"
    );
    click("filter-save", cx);
    assert!(saved().is_empty());
    assert!(cx.debug_bounds("saved-search-0").is_none());
}
