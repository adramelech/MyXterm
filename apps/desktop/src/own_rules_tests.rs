use super::*;
use crate::workspace::hosts_ui_tests;
use gpui::TestAppContext;

fn spans(line: &str) -> Vec<(String, Role)> {
    let mut out = Vec::new();
    crate::terminal_view::highlighter(false).spans(line, &mut out);
    (out.iter())
        .map(|s| (line[s.start..s.end].to_owned(), s.role))
        .collect()
}

#[test]
fn rules_are_added_changed_and_removed() {
    hosts_ui_tests::in_profile("workspace::own_rules::tests::sheet_child");
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn sheet_child(cx: &mut TestAppContext) {
    let (ws, cx) = hosts_ui_tests::open(cx, 0);
    let kept = || crate::app_settings::load().0.highlight_rules;
    assert!(spans("customer-7 is here").is_empty());
    ws.update_in(cx, |ws, window, cx| ws.open_own_rules(window, cx));
    cx.run_until_parked();
    // The field has the keyboard; Enter adds.
    cx.simulate_input("Customer-7");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(kept().len(), 1);
    // At once, in any case, and in the Standard profile.
    assert_eq!(
        spans("customer-7 is here"),
        [("customer-7".to_owned(), Role::Warning)]
    );
    // The same word again changes nothing but its colour.
    cx.simulate_input("Customer-7");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(kept().len(), 1);

    let click = |id: &'static str, cx: &mut gpui::VisualTestContext| {
        let at = cx.debug_bounds(id).expect(id).center();
        cx.simulate_click(at, gpui::Modifiers::default());
        cx.run_until_parked();
    };
    click("own-rule-edit-0", cx);
    cx.simulate_input("9");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(kept()[0].text, "Customer-79");
    assert!(!kept()[0].tell, "only when asked");
    click("own-rule-edit-0", cx);
    click("own-rule-tell", cx);
    click("own-rule-add", cx);
    assert!(kept().len() == 1 && kept()[0].tell);
    click("own-rule-remove-0", cx);
    assert!(kept().is_empty() && spans("customer-7").is_empty());

    cx.simulate_keystrokes("escape");
    assert!(ws.read_with(cx, |ws, _| ws.sheet.is_none()));
}

#[test]
fn a_rule_that_does_not_work_is_kept_and_does_nothing() {
    let rule = |text: &str, colour: &str, pattern| HighlightRule {
        text: text.into(),
        colour: colour.into(),
        pattern,
        tell: false,
    };
    let rules = [
        rule("(", "error", true),
        rule("x", "ultraviolet", false),
        rule("(", "error", false),
    ];
    assert_eq!(compiled(&rules).len(), 1, "a bracket is a fine word");
}
