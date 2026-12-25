//! "Connection details" in the window: from the card, the bar and the palette, by mouse and keyboard.

use super::super::close_guard_ui_tests::live_tab_in;
use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use crate::conn_details::tests::refused;
use crate::terminal_view::Launch;
use gpui::{AnyWindowHandle, Modifiers, TestAppContext, VisualTestContext};
use myxterm_ssh::timeline::{Outcome, Recorder};
use myxterm_sshterm::{Failure, Request};
use std::time::Duration;

const CHILD: &str = "workspace::conn_details_view::tests::";

type Requests = tokio::sync::mpsc::Sender<Request>;

fn never() -> StreamSpec {
    StreamSpec {
        connecting: None,
        connect: Box::new(|| {
            loop {
                std::thread::park();
            }
        }),
    }
}

fn failed() -> Request {
    Request::Failed(Failure::Other {
        message: "Permission denied".into(),
        kind: myxterm_ssh::ErrorKind::Auth,
        unreachable: false,
        agent_waiting: false,
    })
}

/// A tab on the built-in engine whose requests the test sends.
fn engine_tab(
    ws: &Entity<Workspace>,
    env: Option<&str>,
    cx: &mut VisualTestContext,
) -> (Entity<TerminalView>, Requests) {
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let view = ws.update_in(cx, |ws, window, cx| {
        let id = ws
            .store
            .as_mut()
            .expect("store")
            .add(Entry {
                name: "db".into(),
                host: "db.example".into(),
                environment: env.map(str::to_string),
                ..Entry::default()
            })
            .expect("add");
        let target = crate::connect::parse("ops@db.example").expect("target");
        let view =
            TerminalView::open_engine(never(), Identity::Ssh(target), rx, false, cx).expect("view");
        let prod = env == Some("prod");
        view.update(cx, |v, cx| v.rebind_safety(prod, env.map(Into::into), cx));
        let pane = ws.wire_pane(view.clone(), Some(id), window, cx);
        ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pane, cx)));
        ws.activate(ws.tabs.len() - 1, window, cx);
        view
    });
    cx.run_until_parked();
    (view, tx)
}

fn send(tx: &Requests, r: Request, cx: &mut VisualTestContext) {
    tx.try_send(r).expect("queue");
    cx.run_until_parked();
}

fn click(id: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} drawn"));
    cx.simulate_click(at.center(), Modifiers::none());
    cx.run_until_parked();
}

fn panel(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<Panel>> {
    ws.read_with(cx, |ws, _| {
        ws.conn_details.as_ref().map(|p| p.panel.clone())
    })
}

fn on(p: &Entity<Panel>, cx: &mut VisualTestContext) -> String {
    p.update_in(cx, |p, window, _| p.keyboard_on(window))
        .expect("the keyboard is on something of the panel")
}

/// Down and up: a button is pressed when the key comes up.
fn keys(k: &'static str, cx: &mut VisualTestContext) {
    for k in k.split(' ') {
        cx.simulate_keystrokes(k);
        let keystroke = gpui::Keystroke::parse(k).expect("key");
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        cx.run_until_parked();
    }
}

fn clipboard(cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| cx.read_from_clipboard().and_then(|i| i.text()))
        .expect("copied")
}

fn focused(view: &Entity<TerminalView>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, app| view.focus_handle(app).is_focused(window))
}

#[test]
fn a_failed_connection_says_where_and_shows_its_steps() {
    in_profile(&format!("{CHILD}failed_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_failed_connection_says_where_and_shows_its_steps"]
fn failed_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let (view, tx) = engine_tab(&ws, Some("prod"), cx);
    let size = view.read_with(cx, |v, _| v.grid_size());
    send(&tx, Request::Timeline(Recorder::of(refused())), cx);
    send(&tx, failed(), cx);
    assert!(panel(&ws, cx).is_none(), "nothing opens by itself");

    // The card.
    click("failure-details", cx);
    let p = panel(&ws, cx).expect("open");
    assert!(cx.debug_bounds("conn-details").is_some());
    assert!(p.read_with(cx, |p, _| p.prod), "the PROD mark is there");
    let said: Vec<String> = p.read_with(cx, |p, _| p.lines().iter().map(Line::spoken).collect());
    assert!(said[0].ends_with("Jump host 2 of 2, edge.example: sign-in refused"));
    assert_eq!(said.len(), 8);
    for i in 0..said.len() {
        let id: &'static str = format!("conn-row-{i}").leak();
        assert!(cx.debug_bounds(id).is_some(), "row {i} drawn");
    }
    let bar = |i: usize, cx: &mut VisualTestContext| {
        let id: &'static str = format!("conn-bar-{i}").leak();
        cx.debug_bounds(id).expect("bar").size.width
    };
    assert!(
        bar(3, cx) > bar(6, cx) && bar(6, cx) > bar(2, cx),
        "longest first"
    );

    // The keyboard reaches every row, then the controls, and goes round.
    assert_eq!(on(&p, cx), said[0]);
    for want in &said[1..] {
        keys("down", cx);
        assert_eq!(&on(&p, cx), want);
    }
    for want in ["names", "copy", "close"] {
        keys("tab", cx);
        assert_eq!(on(&p, cx), want);
    }
    keys("tab", cx);
    assert_eq!(on(&p, cx), said[0]);
    // Enter folds an attempt.
    keys("enter", cx);
    assert_eq!(p.read_with(cx, |p, _| p.lines().len()), 1);
    keys("enter", cx);
    assert_eq!(p.read_with(cx, |p, _| p.lines().len()), 8);

    // Copy: names only after the choice.
    click("conn-copy", cx);
    let text = clipboard(cx);
    assert!(text.contains("failed at hop 2, port 22, sign-in"), "{text}");
    assert!(!text.contains("example") && !text.contains("ops"), "{text}");
    keys("shift-tab space", cx);
    keys("tab enter", cx);
    assert!(clipboard(cx).contains("ops@edge.example:22"));

    keys("escape", cx);
    assert!(panel(&ws, cx).is_none());
    assert_eq!(view.read_with(cx, |v, _| v.grid_size()), size);

    // The reconnect bar: the same words, and Details as its last stop.
    view.update(cx, |v, cx| {
        v.drop_for_test(cx);
        v.age_bar_for_test();
    });
    cx.run_until_parked();
    for wide in [1024.0, 1700.0] {
        cx.simulate_resize(gpui::size(px(wide), px(700.0)));
        cx.run_until_parked();
        let bar = cx.debug_bounds("reconnect-bar").expect("bar");
        for id in ["rc-reconnect", "rc-close", "rc-details"] {
            let b = cx.debug_bounds(id).expect(id);
            assert!(
                b.left() >= bar.left() && b.right() <= bar.right() && b.bottom() <= bar.bottom(),
                "{id} {b:?} in {bar:?}"
            );
        }
        if wide > 1500.0 {
            assert_eq!(bar.size.height, px(28.0), "no new row");
        }
    }
    cx.update(|window, app| window.focus(&view.focus_handle(app), app));
    cx.run_until_parked();
    assert!(focused(&view, cx));
    keys("shift-tab enter", cx);
    assert!(panel(&ws, cx).is_some(), "by the keyboard");
    keys("escape", cx);
    assert!(panel(&ws, cx).is_none() && focused(&view, cx), "given back");
}

#[test]
fn a_working_connection_has_them_too_and_five_attempts_are_kept() {
    in_profile(&format!("{CHILD}attempts_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_working_connection_has_them_too_and_five_attempts_are_kept"]
fn attempts_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let (view, mut tx) = engine_tab(&ws, None, cx);
    for i in 0..7u64 {
        if i > 0 {
            let (next, requests) = tokio::sync::mpsc::channel(8);
            tx = next;
            view.update(cx, |v, cx| {
                let launch = Launch::Engine {
                    spec: never(),
                    requests,
                    prod: false,
                };
                v.restart(launch, v.identity().clone(), cx)
                    .expect("restart")
            });
        }
        let mut a = refused();
        a.at += Duration::from_secs(i);
        if i == 6 {
            a.hops[1].steps[1].outcome = Outcome::Ok;
            a.hops.truncate(2);
        }
        send(&tx, Request::Timeline(Recorder::of(a)), cx);
    }
    let at: Vec<u64> = view.read_with(cx, |v, _| {
        (v.attempts().iter())
            .map(|a| {
                a.at.duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs()
            })
            .collect()
    });
    assert_eq!(at, [6, 5, 4, 3, 2], "the last five, newest first");
    ws.update_in(cx, |ws, window, cx| ws.open_conn_details(window, cx));
    cx.run_until_parked();
    let p = panel(&ws, cx).expect("open");
    let said: Vec<String> = p.read_with(cx, |p, _| p.lines().iter().map(Line::spoken).collect());
    assert!(said[0].ends_with(", connected"), "{}", said[0]);
    assert_eq!(
        said.iter()
            .filter(|s| s.ends_with("sign-in refused") && s.contains("Jump host"))
            .count(),
        4
    );
    assert!(cx.debug_bounds("rc-details").is_none());
    // A click outside closes it.
    cx.simulate_click(gpui::point(px(4.0), px(690.0)), Modifiers::none());
    cx.run_until_parked();
    assert!(panel(&ws, cx).is_none());
}

#[test]
fn the_systems_ssh_gets_no_invented_steps() {
    in_profile(&format!("{CHILD}system_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_systems_ssh_gets_no_invented_steps"]
fn system_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    ws.update_in(cx, |ws, window, cx| ws.open_conn_details(window, cx));
    ws.read_with(cx, |ws, _| {
        assert!(
            ws.conn_details.is_none() && ws.banner.is_some(),
            "no SSH tab"
        );
    });
    ws.update_in(cx, |ws, window, cx| {
        live_tab_in(ws, "web-1", None, None, cx);
        ws.activate(ws.tabs.len() - 1, window, cx);
        ws.open_conn_details(window, cx);
    });
    cx.run_until_parked();
    let p = panel(&ws, cx).expect("open");
    let lines = p.read_with(cx, |p, _| p.lines());
    assert!(matches!(&lines[..], [Line::Note(t)] if t.contains("system's ssh")));
    keys("tab", cx);
    assert_eq!(on(&p, cx), "copy", "no names to choose");
    keys("enter", cx);
    let text = clipboard(cx);
    assert!(
        text.contains("not known to MyXterm") && !text.contains("web-1"),
        "{text}"
    );
    keys("escape", cx);

    // In a detached window it is drawn there, and gives that window's keyboard back.
    let i = ws.read_with(cx, |ws, _| ws.tabs.len() - 1);
    ws.update_in(cx, |ws, window, cx| {
        ws.move_tab_to_new_window(i, window, cx)
    });
    cx.run_until_parked();
    let (win, handle): (_, AnyWindowHandle) = ws.read_with(cx, |ws, _| {
        let s = ws.strips.last().expect("strip");
        (s.win, s.handle.expect("window"))
    });
    let mut there = VisualTestContext::from_window(handle, cx);
    let cx = &mut there;
    cx.update(|window, app| ws.update(app, |ws, cx| ws.open_conn_details(window, cx)));
    cx.run_until_parked();
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.conn_details.as_ref().map(|p| p.win)),
        Some(win)
    );
    assert!(cx.debug_bounds("conn-details").is_some(), "drawn there");
    keys("escape", cx);
    assert!(panel(&ws, cx).is_none());
    let view = ws.read_with(cx, |ws, _| match ws.tabs.last() {
        Some(Tab::Terminal(t)) => t.panes[0].view.clone(),
        _ => panic!("tab"),
    });
    assert!(focused(&view, cx));
}
