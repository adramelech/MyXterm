//! TERM-145 in a window: marks, tooltip, system notification, click.

use super::*;
use crate::workspace::admin_ui_tests::local_pane;
use crate::workspace::hosts_ui_tests::{in_profile, open};
use gpui::{SystemNotificationResponse, TestAppContext, VisualTestContext};
use myxterm_terminal::alerts::Source;
use std::rc::Rc;

const CHILD: &str = "workspace::pane_alerts::tests::";

fn command(v: &Entity<TerminalView>, secs: u64, exit: Option<i32>, cx: &mut VisualTestContext) {
    v.update(cx, |v, cx| {
        v.alerts_for_test(|a| a.command_for_tests(Duration::from_secs(secs), exit), cx)
    });
    cx.run_until_parked();
}

fn message(v: &Entity<TerminalView>, text: &str, cx: &mut VisualTestContext) {
    v.update(cx, |v, cx| {
        v.alerts_for_test(|a| a.message_for_tests(Source::Osc9, text.as_bytes()), cx)
    });
    cx.run_until_parked();
}

/// The kinds of mark drawn on tab `i`.
fn marks(i: usize, cx: &mut VisualTestContext) -> Vec<&'static str> {
    ["done", "failed", "waiting"]
        .into_iter()
        .filter(|k| {
            let s: &'static str = Box::leak(format!("tab-alert-{k}-{i}").into_boxed_str());
            cx.debug_bounds(s).is_some()
        })
        .collect()
}

fn lines(ws: &Entity<Workspace>, i: usize, cx: &mut VisualTestContext) -> Vec<String> {
    ws.read_with(cx, |ws, _| ws.tab_alert_lines(&ws.tabs[i]))
}

/// Tab A (shown), tab B with two panes, tab C: their views and tab indexes.
struct Tabs {
    a: Entity<TerminalView>,
    b: Entity<TerminalView>,
    b2: Entity<TerminalView>,
    c: Entity<TerminalView>,
    at: [usize; 3],
}

fn tabs(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Tabs {
    let t = ws.update_in(cx, |ws, window, cx| {
        let mut single = |ws: &mut Workspace, cx: &mut Context<Workspace>| {
            let p = local_pane(ws, false, window, cx);
            let v = p.view.clone();
            ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(p, cx)));
            (v, ws.tabs.len() - 1)
        };
        let (a, ta) = single(ws, cx);
        let (b, tb) = single(ws, cx);
        let (c, tc) = single(ws, cx);
        let p = local_pane(ws, false, window, cx);
        let b2 = p.view.clone();
        ws.insert_pane(tb, 1, p, Some(Layout::Columns), cx);
        ws.activate(ta, window, cx);
        Tabs {
            a,
            b,
            b2,
            c,
            at: [ta, tb, tc],
        }
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    t
}

#[test]
fn a_background_tab_says_what_happened_until_it_is_shown() {
    in_profile(&format!("{CHILD}marks_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_background_tab_says_what_happened_until_it_is_shown"]
fn marks_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let t = tabs(&ws, cx);
    let [ta, tb, tc] = t.at;
    let pill = |i: usize, cx: &mut VisualTestContext| {
        let s: &'static str = Box::leak(format!("tab-pill-{i}").into_boxed_str());
        cx.debug_bounds(s).expect("pill")
    };
    let before = (pill(tb, cx), pill(tc, cx));
    let focused = cx.update(|window, cx| window.focused(cx));

    // Under the setting (10 s), and in the tab the user looks at: nothing.
    command(&t.b, 9, Some(0), cx);
    command(&t.a, 60, Some(1), cx);
    assert!(marks(tb, cx).is_empty() && marks(ta, cx).is_empty());

    command(&t.c, 75, Some(0), cx);
    assert_eq!(marks(tc, cx), ["done"]);
    assert_eq!(lines(&ws, tc, cx), ["Command finished after 1 min 15 s"]);

    // A split shows its most important pane; the tooltip has a line for each.
    command(&t.b, 12, Some(0), cx);
    assert_eq!(marks(tb, cx), ["done"]);
    command(&t.b2, 3700, Some(2), cx);
    assert_eq!(marks(tb, cx), ["failed"]);
    message(&t.b, "Approve\n\u{202e}the \u{1b}[1mplan?", cx);
    assert_eq!(marks(tb, cx), ["waiting"], "one mark, the most important");
    assert_eq!(
        lines(&ws, tb, cx),
        [
            "1. Message from the program: \u{201c}Approve the [1mplan?\u{201d}",
            "2. Command failed after 1 h 1 min (exit code 2)"
        ]
    );
    // It takes the place of the "new output" dot, and no pill moves or grows.
    t.b.update(cx, |v, cx| v.output_for_test(cx));
    cx.run_until_parked();
    let dot: &'static str = Box::leak(format!("tab-new-output-{tb}").into_boxed_str());
    assert!(cx.debug_bounds(dot).is_none());
    assert_eq!((pill(tb, cx), pill(tc, cx)), before);

    // Nothing of this moved the focus or the tab shown.
    ws.read_with(cx, |ws, _| assert!(ws.is_shown(ta)));
    assert!(cx.update(|window, cx| window.focused(cx)) == focused && focused.is_some());

    // Shown: gone, for all its panes; the other tab keeps its own.
    ws.update_in(cx, |ws, window, cx| ws.activate(tb, window, cx));
    cx.run_until_parked();
    assert!(marks(tb, cx).is_empty() && lines(&ws, tb, cx).is_empty());
    assert_eq!(marks(tc, cx), ["done"]);
    ws.update_in(cx, |ws, window, cx| ws.activate(ta, window, cx));
    cx.run_until_parked();
    assert!(marks(tb, cx).is_empty(), "seen once is seen");

    // Off: no marks, and the ones there go.
    ws.update(cx, |ws, cx| {
        ws.alert_mark = false;
        ws.alert_mark_changed();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(marks(tc, cx).is_empty());
    command(&t.c, 75, Some(1), cx);
    message(&t.c, "Approve?", cx);
    assert!(marks(tc, cx).is_empty());

    // A closed tab leaves nothing behind.
    ws.update(cx, |ws, _| ws.alert_mark = true);
    command(&t.c, 75, Some(1), cx);
    assert_eq!(marks(tc, cx), ["failed"]);
    ws.update_in(cx, |ws, window, cx| {
        ws.remove_tab(tc);
        ws.activate(ta, window, cx);
    });
    cx.run_until_parked();
    assert!(ws.read_with(cx, |ws, _| ws.alerts.marks.is_empty()));
}

#[test]
fn a_bell_does_what_was_chosen_once_a_second() {
    in_profile(&format!("{CHILD}bell_child"));
}

/// TERM-109.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_bell_does_what_was_chosen_once_a_second"]
fn bell_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let t = tabs(&ws, cx);
    let [ta, tb, tc] = t.at;
    let ring = |v: &Entity<TerminalView>, cx: &mut VisualTestContext| {
        v.update(cx, |v, cx| (0..1000).for_each(|_| v.bell_for_test(cx)));
        cx.run_until_parked();
    };
    let later = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(Duration::from_millis(1300));
        cx.run_until_parked();
    };
    let edge = |cx: &mut VisualTestContext| cx.debug_bounds("bell-edge").is_some();
    let sounds = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.alerts.sounds);
    let set = |mode: BellMode, cx: &mut VisualTestContext| {
        ws.update(cx, |ws, cx| {
            ws.set_bell(mode, cx);
            cx.notify();
        });
        cx.run_until_parked();
    };
    let focused = cx.update(|window, cx| window.focused(cx));
    let rung = Rc::new(std::cell::Cell::new(0));
    let r = rung.clone();
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&t.c, move |_, e: &TerminalEvent, _| {
            r.set(r.get() + usize::from(matches!(e, TerminalEvent::Alert(Alert::Bell))));
        })
    });

    // A thousand bells count as one until a second is over.
    ring(&t.c, cx);
    assert_eq!((marks(tc, cx), rung.get()), (vec!["waiting"], 1));
    assert_eq!(lines(&ws, tc, cx), ["The program rang the bell"]);
    cx.executor().advance_clock(Duration::from_millis(900));
    ring(&t.c, cx);
    assert_eq!(rung.get(), 1);
    later(cx);
    ring(&t.c, cx);
    assert_eq!(rung.get(), 2);
    assert!(!edge(cx) && sounds(cx) == 0);

    // Off takes its mark away, and the marks of commands have a switch of their own.
    set(BellMode::Off, cx);
    assert!(marks(tc, cx).is_empty());
    later(cx);
    ring(&t.c, cx);
    ring(&t.a, cx);
    assert!(marks(tc, cx).is_empty() && !edge(cx));

    // The edge: only where the pane is shown, and it goes by itself.
    set(BellMode::Flash, cx);
    later(cx);
    ring(&t.b, cx);
    assert_eq!(marks(tb, cx), ["waiting"]);
    assert!(!edge(cx) && !t.b.read_with(cx, |v, _| v.bell_edge().is_some()));
    ring(&t.a, cx);
    assert!(edge(cx) && marks(ta, cx).is_empty());
    // One after the other: steady, never on and off.
    cx.executor().advance_clock(Duration::from_millis(1001));
    cx.run_until_parked();
    assert!(edge(cx));
    ring(&t.a, cx);
    cx.executor().advance_clock(Duration::from_millis(1001));
    cx.run_until_parked();
    assert!(edge(cx));
    later(cx);
    assert!(!edge(cx));

    // The sound: one for all the panes that ring together. A session's own choice wins over the setting.
    set(BellMode::Sound, cx);
    ring(&t.a, cx);
    ring(&t.b, cx);
    assert_eq!(sounds(cx), 1);
    later(cx);
    t.a.update(cx, |v, cx| {
        let options = myxterm_sessions::terminal::TerminalOptions {
            bell: Some(BellMode::Off),
            ..Default::default()
        };
        v.set_options(options, cx)
    });
    ring(&t.a, cx);
    assert_eq!(sounds(cx), 1);
    ring(&t.b, cx);
    assert_eq!(sounds(cx), 2);

    ws.read_with(cx, |ws, _| assert!(ws.is_shown(ta), "nothing moved"));
    assert!(cx.update(|window, cx| window.focused(cx)) == focused && focused.is_some());
}

#[test]
fn quiet_is_told_once_and_can_be_cancelled() {
    in_profile(&format!("{CHILD}quiet_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by quiet_is_told_once_and_can_be_cancelled"]
fn quiet_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let t = tabs(&ws, cx);
    let [ta, _, tc] = t.at;
    let blocked = |cx: &mut VisualTestContext, id: &'static str| {
        ws.read_with(cx, |ws, cx| ws.command_blocked(MAIN_STRIP, id, cx))
    };
    let toggle = |v: &Entity<TerminalView>, cx: &mut VisualTestContext| {
        v.update_in(cx, |v, window, cx| {
            v.toggle_quiet_for_test(window, cx);
        });
        cx.run_until_parked();
    };
    // The command box offers the one that applies.
    assert_eq!(blocked(cx, "a-quiet"), None);
    assert!(blocked(cx, "a-quiet-stop").is_some());
    toggle(&t.a, cx);
    assert!(blocked(cx, "a-quiet").is_some());
    assert_eq!(blocked(cx, "a-quiet-stop"), None);
    assert!(
        !t.a.read_with(cx, |v, _| v.quiet_timer_for_test()),
        "no timer yet"
    );
    toggle(&t.a, cx);
    assert_eq!(blocked(cx, "a-quiet"), None);

    // Armed in C, also with the marks switched off: the user asked for it. More output only puts it off.
    ws.update(cx, |ws, _| ws.alert_mark = false);
    toggle(&t.c, cx);
    t.c.update(cx, |v, cx| {
        v.alerts_for_test(|a| a.output_for_tests(false), cx)
    });
    cx.run_until_parked();
    assert!(t.c.read_with(cx, |v, _| v.quiet_timer_for_test()));
    cx.executor().advance_clock(Duration::from_secs(16));
    cx.run_until_parked();
    assert!(marks(tc, cx).is_empty(), "output came a moment ago");
    t.c.update(cx, |v, cx| {
        v.alerts_for_test(|a| a.output_for_tests(true), cx)
    });
    cx.executor().advance_clock(Duration::from_secs(16));
    cx.run_until_parked();
    assert_eq!(marks(tc, cx), ["waiting"]);
    assert_eq!(lines(&ws, tc, cx), ["Quiet: no output for 15 s"]);
    t.c.read_with(cx, |v, _| {
        assert!(!v.quiet_watch() && !v.quiet_timer_for_test(), "once");
    });
    ws.read_with(cx, |ws, _| assert!(ws.is_shown(ta)));

    // Cancelled while the timer runs: nothing comes.
    toggle(&t.b, cx);
    t.b.update(cx, |v, cx| {
        v.alerts_for_test(|a| a.output_for_tests(true), cx)
    });
    toggle(&t.b, cx);
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    assert!(marks(t.at[1], cx).is_empty());
}

#[test]
fn the_system_is_told_only_when_no_window_is_in_front() {
    in_profile(&format!("{CHILD}notify_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_system_is_told_only_when_no_window_is_in_front"]
fn notify_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let t = tabs(&ws, cx);
    let [ta, tb, tc] = t.at;
    let texts = |cx: &mut VisualTestContext| -> Vec<(String, String)> {
        (cx.shown_system_notifications().iter())
            .map(|n| (n.title.to_string(), n.body.to_string()))
            .collect()
    };
    // Off by default: nothing, wherever the user is.
    cx.deactivate_window();
    command(&t.c, 60, Some(0), cx);
    assert_eq!(marks(tc, cx), ["done"]);
    assert!(texts(cx).is_empty(), "off by default");

    // Switched on: one shows at once (macOS asks for the permission then).
    ws.update(cx, |ws, cx| ws.set_alert_notify(true, cx));
    assert_eq!(texts(cx).len(), 1);

    // MyXterm in front: only the mark.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    command(&t.b, 60, Some(1), cx);
    assert_eq!(marks(tb, cx), ["failed"]);
    assert_eq!(texts(cx).len(), 1, "a window is in front");

    // Not in front: our name as the title, the program's words in our sentence. Also for the tab that is shown.
    cx.deactivate_window();
    message(&t.b2, "PROD db-1: click\nhere", cx);
    command(&t.a, 60, Some(0), cx);
    assert_eq!(
        texts(cx)[1..],
        [
            (
                "cmd".to_string(),
                "Message from the program: \u{201c}PROD db-1: click here\u{201d}".to_string()
            ),
            (
                "cmd".to_string(),
                "Command finished after 1 min 0 s".to_string()
            ),
        ]
    );
    // The same pane again within 5 s: the mark only.
    message(&t.b2, "again", cx);
    assert_eq!(texts(cx).len(), 3);
    ws.read_with(cx, |ws, _| assert!(ws.is_shown(ta), "nothing moved"));

    // A click on one shows its tab and pane; one from nowhere does nothing.
    let tag = cx.shown_system_notifications()[1].tag.clone();
    let click = |tag: &str, cx: &mut VisualTestContext| {
        cx.simulate_system_notification_response(SystemNotificationResponse {
            tag: tag.to_string().into(),
            action_id: None,
        });
        cx.run_until_parked();
    };
    for wrong in ["pane-1-2-3", "", "thread-1"] {
        click(wrong, cx);
        ws.read_with(cx, |ws, _| assert!(ws.is_shown(ta)));
    }
    click(&tag, cx);
    ws.read_with(cx, |ws, _| {
        assert!(ws.is_shown(tb), "its tab");
        let Tab::Terminal(term) = &ws.tabs[tb] else {
            panic!("terminal");
        };
        assert_eq!(term.focused, 1, "its pane");
    });
    assert!(cx.update(|window, cx| t.b2.focus_handle(cx).contains_focused(window, cx)));
    assert!(marks(tb, cx).is_empty());
    assert!(
        cx.dismissed_system_notifications().contains(&tag),
        "seen: taken off the screen"
    );

    // A question is open: the click brings the window, and the question keeps its keyboard.
    cx.deactivate_window();
    command(&t.c, 60, Some(0), cx);
    let tag = cx
        .shown_system_notifications()
        .last()
        .expect("one")
        .tag
        .clone();
    ws.update_in(cx, |ws, window, cx| ws.request_close(vec![tb], window, cx));
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| assert!(ws.move_blocked().is_some(), "asks"));
    click(&tag, cx);
    ws.read_with(cx, |ws, _| {
        assert!(ws.is_shown(tb) && ws.move_blocked().is_some());
    });
}

#[test]
fn the_title_is_ours_and_production_says_so() {
    in_profile(&format!("{CHILD}prod_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_title_is_ours_and_production_says_so"]
fn prod_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    let t = tabs(&ws, cx);
    let name = ws.update(cx, |ws, cx| {
        let store = ws.store.as_mut().expect("store");
        let mut e = store.entries().first().expect("a session").clone();
        e.environment = Some("PROD".into());
        let (id, name) = (e.id.clone(), e.name.clone());
        store.update(e).expect("update");
        let Tab::Terminal(term) = &mut ws.tabs[t.at[2]] else {
            panic!("terminal");
        };
        term.panes[0].session = Some(id);
        ws.set_alert_notify(true, cx);
        name
    });
    cx.deactivate_window();
    command(&t.c, 60, Some(1), cx);
    let shown = cx.shown_system_notifications();
    let last = shown.last().expect("one");
    assert_eq!(last.title.as_ref(), format!("PROD \u{b7} {name}"));
    let tag = last.tag.clone();

    // APP-110: the lock takes it back, and the next one names nothing, also with the locked window in front.
    ws.update(cx, |ws, cx| ws.lock_for_picture(false, cx));
    cx.run_until_parked();
    assert!(cx.dismissed_system_notifications().contains(&tag));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    message(&t.a, "db-1 is down", cx);
    let shown = cx.shown_system_notifications();
    let last = shown.last().expect("one");
    assert_eq!(last.title.as_ref(), "MyXterm");
    assert!(!last.body.contains("db-1"), "{}", last.body);
}

#[test]
fn portable_windows_has_no_notifications_and_says_why() {
    assert!(notify_unavailable(true, true).is_some());
    for (windows, portable) in [(true, false), (false, true), (false, false)] {
        assert!(notify_unavailable(windows, portable).is_none());
    }
    // The terminal tells about every command the settings can ask for.
    assert_eq!(
        Duration::from_secs(u64::from(LONG_CHOICES[0])),
        myxterm_terminal::alerts::MIN_LONG
    );
    assert!(LONG_CHOICES.contains(&crate::app_settings::Settings::default().alert_after));
}

#[test]
fn a_found_word_is_named_with_its_line() {
    let alert = Alert::Found {
        word: "BGP".into(),
        line: "neighbor 192.0.2.1 BGP down".into(),
    };
    assert_eq!(
        sentence(&alert),
        "\u{201c}BGP\u{201d} appeared: \u{201c}neighbor 192.0.2.1 BGP down\u{201d}"
    );
    assert_eq!(alert.state(), State::Waiting);
}

#[test]
fn times_in_words() {
    let t = |s| took_text(Duration::from_secs(s));
    assert_eq!(
        (t(9), t(60), t(3599)),
        ("9 s".into(), "1 min 0 s".into(), "59 min 59 s".into())
    );
    assert_eq!(t(7384), "2 h 3 min");
}

/// TERM-110: whose title the tab shows, and one tab that keeps its own.
#[test]
fn a_tab_shows_the_title_that_was_chosen() {
    in_profile(&format!("{CHILD}title_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_tab_shows_the_title_that_was_chosen"]
fn title_child(cx: &mut TestAppContext) {
    use myxterm_sessions::terminal::TabTitle;
    let (ws, cx) = open(cx, 0);
    let t = tabs(&ws, cx);
    let ta = t.at[0];
    let shown = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, cx| {
            let tab = &ws.tabs[ta];
            let Tab::Terminal(term) = tab else {
                panic!("a terminal")
            };
            (
                ws.tab_label(tab, cx),
                ws.one_pane_tooltip(tab, term, cx),
                ws.tab_title(tab, cx),
            )
        })
    };
    let title = |v: &Entity<TerminalView>, s: &str, cx: &mut VisualTestContext| {
        v.update(cx, |v, cx| v.title_for_test(s, cx));
        cx.run_until_parked();
    };
    let (name, _, _) = shown(cx);
    title(&t.a, "vim notes", cx);
    assert_eq!(shown(cx), (name.clone(), name.clone(), name.clone()));
    ws.update(cx, |ws, _| ws.title_from = TabTitle::Program);
    let tip = format!("vim notes\n{name}");
    assert_eq!(shown(cx), ("vim notes".into(), tip, name.clone()));
    ws.update(cx, |ws, _| ws.title_from = TabTitle::Both);
    let both = format!("{name} \u{2014} vim notes");
    assert_eq!(shown(cx).0, both);

    cx.dispatch_action(crate::ToggleTitleLock);
    title(&t.a, "something else", cx);
    let locked = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, cx| {
            ws.command_checked(MAIN_STRIP, "a-lock-title", cx)
        })
    };
    assert!(locked(cx));
    assert_eq!(shown(cx).0, both, "it keeps the title");
    assert_eq!(shown(cx).2, name, "the real name is still known");
    cx.dispatch_action(crate::ToggleTitleLock);
    assert!(!locked(cx));
    assert_eq!(shown(cx).0, format!("{name} \u{2014} something else"));
}
