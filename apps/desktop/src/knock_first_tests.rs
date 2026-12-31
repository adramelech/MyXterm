//! SSH-114, review THREE_REQUESTS_R1 K14: no knock without a person's yes on this computer, and none through another way.
use super::*;
use crate::workspace::hosts_ui_tests;
use gpui::{TestAppContext, VisualTestContext};
use myxterm_sessions::{Engine, Proxy, ProxyKind};

fn knocking(id: &str, host: &str) -> Entry {
    let mut e = myxterm_sessions::entry(id, host, Some("ops"), None);
    e.id = id.into();
    e.ssh.engine = Some(Engine::Builtin);
    e.ssh.knock = KnockRow::typed("7000 8000/udp", None, None, None).ok();
    e
}

fn sent(e: &Entry) -> Result<bool, String> {
    let t = crate::connect::from_entry(e)?.builtin(Some("me"))?;
    Ok(t.hop.knocks.is_some())
}

#[test]
fn nothing_is_sent_before_somebody_here_said_yes() {
    let e = knocking("a", "192.0.2.1");
    assert!(sent(&e).expect_err("asked first").contains("ports"));
    // Nor by a target that was made without the question, as the editor's is.
    let made = crate::connect::checked(&e).expect("valid");
    assert!(made.builtin(Some("me")).is_err());
    agree([&e]).expect("kept");
    assert_eq!(sent(&e), Ok(true));

    // Another host, port, row or time, and a copy: each is a new question.
    let changes: [fn(&mut Entry); 5] = [
        |e| e.host = "192.0.2.2".into(),
        |e| e.port = Some(2222),
        |e| e.ssh.knock = KnockRow::typed("7000 8000", None, None, None).ok(),
        |e| e.ssh.knock = KnockRow::typed("7000 8000/udp", Some(300), None, None).ok(),
        |e| e.id = "b".into(),
    ];
    for change in changes {
        let mut other = e.clone();
        change(&mut other);
        assert!(sent(&other).is_err(), "{}", other.host);
    }
    // Moved there and back by sync: asked again.
    forget(&["a".into()]).expect("kept");
    assert!(sent(&e).is_err());
}

#[test]
fn a_row_that_makes_no_sense_connects_to_nothing() {
    let mut e = knocking("a", "192.0.2.1");
    e.ssh.knock.as_mut().expect("row").ports = "7000 ssh".into();
    agree([&e]).expect("kept");
    assert!(sent(&e).expect_err("no port").contains("ssh"));
    let mut e = knocking("a", "192.0.2.1");
    e.ssh.engine = Some(Engine::System);
    agree([&e]).expect("kept");
    if !crate::edition::STORE {
        assert!(
            sent(&e)
                .expect_err("the system's ssh can't")
                .contains("built-in")
        );
    }
    // Not to the host without its row, either.
    assert!(target_from_entry(&e).is_err() || crate::edition::STORE);
}

/// The engine sends nothing behind another host or a proxy, so there is nothing to agree to; it says so (`crates/ssh`).
#[test]
fn another_way_asks_nothing() {
    let mut jump = knocking("a", "192.0.2.1");
    jump.jump = Some("ops@gw.example".into());
    let mut proxy = knocking("a", "192.0.2.1");
    proxy.ssh.proxy = Some(Proxy {
        kind: ProxyKind::Socks5,
        host: "proxy.example".into(),
        port: 1080,
        username: None,
        credential: None,
    });
    let mut command = knocking("a", "192.0.2.1");
    command.ssh.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
    for e in [&jump, &proxy, &command] {
        assert!(used(e).is_none() && !open_question(e) && settled(e).is_ok());
    }
    assert!(myxterm_tunnels::SshVia::from_entry(&knocking("a", "192.0.2.1")).is_err());
}

/// A session behind a saved session that knocks: that one's own row, with that one's own yes.
#[test]
fn the_first_jump_host_is_knocked_on_as_itself() {
    let gate = knocking("gate", "192.0.2.1");
    let mut e = myxterm_sessions::entry("db", "10.0.0.9", Some("ops"), None);
    e.ssh.engine = Some(Engine::Builtin);
    e.jump = Some("ops@192.0.2.1".into());
    let all = vec![gate.clone(), e.clone()];
    let found = crate::ssh_tab::knocking_jump(&e, &all);
    assert_eq!(found.map(|g| g.id.as_str()), Some("gate"));
    // Second in the chain, it is reached from the first.
    e.jump = Some("ops@192.0.2.7,ops@192.0.2.1".into());
    assert!(crate::ssh_tab::knocking_jump(&e, &all).is_none());
    e.jump = None;
    assert!(crate::ssh_tab::knocking_jump(&e, &all).is_none());
}

#[test]
fn the_question_comes_before_the_tab() {
    hosts_ui_tests::in_profile("workspace::knock_first::tests::asked_child");
}

fn press(at: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(at).expect(at).center();
    cx.simulate_click(at, gpui::Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
#[ignore = "runs in a profile of its own"]
fn asked_child(cx: &mut TestAppContext) {
    let (ws, cx) = hosts_ui_tests::open(cx, 0);
    let ids: Vec<String> = ws.update(cx, |ws, _| {
        let store = ws.store.as_mut().expect("store");
        ["192.0.2.1", "192.0.2.2", "192.0.2.3"]
            .map(|h| {
                let mut e = knocking("", h);
                if h.ends_with('3') {
                    e.environment = Some("prod".into());
                }
                store.add(e).expect("saved")
            })
            .to_vec()
    });
    let tabs = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.tabs.len());
    let open = |cx: &mut VisualTestContext, id: &str| {
        ws.update_in(cx, |ws, window, cx| {
            let e = ws.entry_by_id(id).cloned().expect("session");
            ws.open_entry(&e, false, window, cx);
        });
        cx.run_until_parked();
    };
    let before = tabs(cx);
    open(cx, &ids[0]);
    assert!(cx.debug_bounds("knock-line").is_some());
    // A press that was meant for the list doesn't answer.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(cx.debug_bounds("knock-sheet").is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(tabs(cx), before);
    let ask = |cx: &mut VisualTestContext, id: &str| {
        ws.read_with(cx, |ws, _| {
            open_question(ws.entry_by_id(id).expect("session"))
        })
    };
    assert!(ask(cx, &ids[0]), "Esc is no yes");

    // Restored tabs wait too: "Connect all" leaves them out.
    let left_out = ws.read_with(cx, |ws, _| {
        let e = ws.entry_by_id(&ids[0]).expect("session");
        let pane = myxterm_sessions::workspaces::SavedPane::session(&e.id, &e.name, None);
        crate::cold::exclusion(&[ws.pane_facts(&pane)])
    });
    assert_eq!(left_out, Some(crate::cold::Exclusion::Knock));

    // One question for several; the PROD one opens without connecting and asks at its own Connect.
    ws.update_in(cx, |ws, window, cx| ws.open_many(&ids, window, cx));
    cx.run_until_parked();
    press("knock-agree", cx);
    assert_eq!(tabs(cx), before, "a click that was on its way");
    cx.executor().advance_clock(TYPE_AHEAD_GRACE);
    press("knock-agree", cx);
    assert_eq!(tabs(cx), before + 3);
    assert!(cx.debug_bounds("knock-sheet").is_none());
    assert_eq!(
        ids.iter().map(|id| ask(cx, id)).collect::<Vec<_>>(),
        [false, false, true]
    );
}
