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
    assert_eq!(found("ssh://web.example."), ["a", "b"]);
}

/// Whatever way its host is written, a PROD host has its plate.
#[test]
fn a_host_is_prod_by_what_it_means() {
    let entry = |kind: Kind, host: &str| Entry {
        id: host.into(),
        name: host.into(),
        kind,
        host: host.into(),
        environment: Some("prod".into()),
        ..Entry::default()
    };
    let all = [
        entry(Kind::Ssh, "192.0.2.7"),
        entry(Kind::Ssh, "db1.example."),
        entry(Kind::Ssh, "0x7f.1"),
        entry(Kind::Telnet, "sw1.example"),
    ];
    for l in [
        "ssh://192.0.2.7",
        "ssh://3221225991",
        "ssh://0xC0.0.519",
        "ssh://0300.0.2.7",
        "ssh://[::ffff:192.0.2.7]",
        "ssh://eve@DB1.example",
        "ssh://db1.example.",
        "ssh://127.0.0.1",
        "ssh://2130706433",
        "telnet://sw1.example.",
    ] {
        assert!(is_prod_link(&Link::read(l).expect(l), &all), "{l}");
    }
    for l in [
        "ssh://192.0.2.8",
        "ssh://db1.example:2222",
        "ssh://sw1.example",
    ] {
        assert!(!is_prod_link(&Link::read(l).expect(l), &all), "{l}");
    }
}

/// The board and the monitor call it PROD because of the SSH session it goes through; the card does too.
#[test]
fn a_session_is_prod_on_the_card_by_its_way() {
    let entry = |id: &str, kind: Kind, env: Option<&str>| Entry {
        id: id.into(),
        name: id.into(),
        kind,
        host: format!("{id}.example"),
        environment: env.map(Into::into),
        ..Entry::default()
    };
    let mut switch = entry("sw1", Kind::Telnet, Some("lab"));
    switch.desktop.tunnel_via = Some("gate".into());
    let link = Link::read("telnet://sw1.example").expect("link");
    // The gate itself, or a jump host on its way at a PROD session's address.
    let mut hops = entry("gate", Kind::Ssh, None);
    hops.jump = Some("db1.example".into());
    let ways = [
        vec![entry("gate", Kind::Ssh, Some("prod"))],
        vec![hops, entry("db1", Kind::Ssh, Some("prod"))],
    ];
    for mut all in ways {
        all.push(switch.clone());
        assert!(!switch.is_prod() && waits(&switch, &all) && is_prod_link(&link, &all));
        for kind in [Kind::Telnet, Kind::Rlogin, Kind::Rdp] {
            let e = Entry {
                kind,
                ..switch.clone()
            };
            let env = crate::ssh_tab::env_of(&e, &all);
            assert_eq!(env.as_deref(), Some("prod"), "{kind:?}");
        }
        let old = Entry {
            kind: Kind::Rlogin,
            ..switch.clone()
        };
        assert!(crate::rlogin::is_prod(&old, &all), "its own switch, too");
        // The session window's list of SSH sessions says the same.
        let prod = crate::ssh_tab::ProdHosts::of(&all);
        for v in &all {
            let same = crate::ssh_tab::way_is_prod(v, &all);
            assert_eq!(prod.way(v), same, "{}", v.id);
        }
        assert!(prod.way(&all[0]));
    }
    let all = [entry("gate", Kind::Ssh, None), switch.clone()];
    assert!(!waits(&switch, &all) && !is_prod_link(&link, &all));
}

#[test]
fn a_prod_session_from_a_link_waits_for_connect() {
    in_profile(&format!("{CHILD}prod_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_prod_session_from_a_link_waits_for_connect"]
fn prod_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    let save =
        |name: &str, env: Option<&str>, command: Option<&str>, cx: &mut VisualTestContext| {
            let mut e =
                myxterm_sessions::entry(name, &format!("{name}.example"), Some("ops"), None);
            e.environment = env.map(Into::into);
            e.ssh.remote_command = command.map(Into::into);
            ws.update(cx, |ws, _| {
                ws.store.as_mut().expect("store").add(e).expect("saved")
            })
        };
    let db = save("db1", Some("prod"), None, cx);
    let job = save("job1", None, Some("reboot"), cx);
    // Every tab that isn't cold has started to connect.
    let opened = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| {
            (ws.tabs.iter())
                .map(|t| match t {
                    Tab::Cold(c) => (true, c.prod, c.saved.panes[0].session.clone()),
                    _ => (false, false, None),
                })
                .collect::<Vec<_>>()
        })
    };
    let before = opened(cx).len();
    let follow = |link: &str, row: &'static str, cx: &mut VisualTestContext| {
        // Nobody typed for a while: the card comes by itself.
        cx.executor().advance_clock(CALM);
        come(&ws, &[link], cx);
        assert!(card(&ws, cx).is_some(), "{link}");
        cx.executor().advance_clock(ARMING);
        press(row, cx);
        assert!(card(&ws, cx).is_none(), "{link}");
    };
    follow("ssh://db1.example", "link-way-0", cx);
    assert_eq!(opened(cx)[before..], [(true, true, Some(db.clone()))]);
    ws.read_with(cx, |ws, _| {
        assert!(
            matches!(&ws.tabs[ws.active_of(MAIN_STRIP)], Tab::Cold(c) if c.has_session(&db)),
            "in front"
        );
    });
    // The same link again finds that tab, and still nothing connects.
    follow("ssh://db1.example.", "link-way-0", cx);
    assert_eq!(opened(cx).len(), before + 1);
    // So does a session whose command would run.
    follow("ssh://job1.example", "link-way-0", cx);
    assert_eq!(opened(cx)[before + 1..], [(true, false, Some(job))]);
    // And the same host without its session: the name in the link would be enough to connect.
    follow("ssh://eve@db1.example", "link-way-0", cx);
    assert_eq!(opened(cx)[before + 2..], [(true, true, None)]);
    assert!(ws.read_with(cx, |ws, _| {
        matches!(ws.tabs.last(), Some(Tab::Cold(c))
            if c.ask.quick.as_ref().is_some_and(|q| q.target.user.as_deref() == Some("eve")))
    }));
    // Many that can't be read are one message.
    let said = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.toasts.len());
    let toasts = said(cx);
    come(
        &ws,
        &["file:///etc/passwd", "ssh://-x", "ssh://256.1.1.1"],
        cx,
    );
    come(&ws, &["ssh://0x"], cx);
    assert_eq!(said(cx), toasts + 1);
}
