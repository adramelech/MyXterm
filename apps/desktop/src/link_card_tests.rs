//! SESS-004: a link of another program is a card, and nothing connects before a row is pressed.

use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};

const CHILD: &str = "workspace::link_card::tests::";

fn come(ws: &Entity<Workspace>, links: &[&str], cx: &mut VisualTestContext) {
    let links = links.iter().map(|l| clean(l)).collect();
    ws.update(cx, |ws, cx| ws.links_in(links, cx));
    cx.run_until_parked();
}

fn card(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<LinkSheet>> {
    ws.read_with(cx, |ws, _| {
        (ws.sheet.as_ref()).and_then(|s| s.view.clone().downcast::<LinkSheet>().ok())
    })
}

fn press(row: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(row).expect(row).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

#[test]
fn a_link_waits_on_a_card() {
    in_profile(&format!("{CHILD}card_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_link_waits_on_a_card"]
fn card_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    super::super::workspaces_view::PARKED_PANES.set(true);
    let tabs = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.tabs.len());
    let before = tabs(cx);
    // Nobody used MyXterm in this run: the card comes by itself.
    come(&ws, &["ssh://ops:hunter2@web.example:2222/x"], cx);
    let sheet = card(&ws, cx).expect("the card");
    sheet.read_with(cx, |s, _| {
        assert_eq!(s.link.target(), "ops@web.example:2222");
        assert!(s.link.had_password);
        assert_eq!(s.ways, [Way::New]);
    });
    // Enter and a press right after it came do nothing.
    cx.simulate_keystrokes("enter");
    press("link-way-0", cx);
    assert!(card(&ws, cx).is_some() && tabs(cx) == before);
    // Another one waits its turn, the same one twice only once.
    come(&ws, &["telnet://192.0.2.7", "telnet://192.0.2.7:23"], cx);
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.links.waiting.len(), 1);
        assert!(
            ws.toasts
                .iter()
                .any(|t| matches!(t.actions[..], [ToastAction::ShowLink]))
        );
    });
    cx.executor().advance_clock(ARMING);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(
        card(&ws, cx).is_none() && tabs(cx) == before,
        "nothing opened"
    );
    ws.update(cx, |ws, cx| {
        ws.in_main(cx, |ws, window, cx| ws.show_link(window, cx))
    });
    cx.run_until_parked();
    let sheet = card(&ws, cx).expect("the next one");
    sheet.read_with(cx, |s, _| assert_eq!(s.link.target(), "192.0.2.7:23"));
    cx.simulate_keystrokes("escape");
    // Somebody is typing here: only a message, and the keyboard stays.
    cx.simulate_keystrokes("a");
    come(&ws, &["ssh://web.example"], cx);
    assert!(card(&ws, cx).is_none());
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.links.waiting.len(), 1);
        assert!(
            ws.toasts
                .iter()
                .any(|t| matches!(t.actions[..], [ToastAction::ShowLink]))
        );
    });
    // What can't be read is said, once for each start, and is no card.
    come(&ws, &["ssh://-oProxyCommand=x", "file:///etc/passwd"], cx);
    ws.read_with(cx, |ws, _| assert_eq!(ws.links.waiting.len(), 1));
    // Without a user name it opens as a tab that asks for one: nothing has connected.
    ws.update(cx, |ws, cx| {
        ws.in_main(cx, |ws, window, cx| ws.show_link(window, cx))
    });
    cx.run_until_parked();
    cx.executor().advance_clock(ARMING);
    press("link-way-0", cx);
    assert!(card(&ws, cx).is_none());
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.tabs.len(), before + 1);
        assert!(matches!(ws.tabs.last(), Some(Tab::Cold(_))));
    });
}

#[test]
fn a_page_can_not_fill_the_window() {
    in_profile(&format!("{CHILD}many_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_page_can_not_fill_the_window"]
fn many_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    let links: Vec<String> = (0..40).map(|i| format!("ssh://ops@h{i}.example")).collect();
    let links: Vec<&str> = links.iter().map(String::as_str).collect();
    come(&ws, &links, cx);
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.links.waiting.len(), MAX - 1, "one is shown")
    });
}

#[test]
fn the_card_offers_the_saved_sessions_first() {
    let entry = |name: &str, kind: Kind, host: &str, user: Option<&str>, port: Option<u16>| Entry {
        id: name.into(),
        name: name.into(),
        kind,
        host: host.into(),
        user: user.map(Into::into),
        port,
        ..Entry::default()
    };
    let all = [
        entry("a", Kind::Ssh, "Web.example", Some("ops"), None),
        entry("b", Kind::Ssh, "web.example", Some("root"), Some(22)),
        entry("c", Kind::Ssh, "web.example", Some("ops"), Some(2222)),
        entry("d", Kind::Telnet, "web.example", None, None),
        entry("e", Kind::Ssh, "web2.example", Some("ops"), None),
    ];
    let found = |l: &str| -> Vec<String> {
        let l = Link::read(l).unwrap();
        saved(&l, &all).map(|e| e.name.clone()).collect()
    };
    assert_eq!(found("ssh://web.example"), ["a", "b"]);
    assert_eq!(found("ssh://ops@web.example"), ["a"]);
    assert_eq!(found("ssh://ops@web.example:2222"), ["c"]);
    assert_eq!(found("ssh://eve@web.example"), [""; 0]);
    assert_eq!(found("telnet://web.example"), ["d"]);
}
