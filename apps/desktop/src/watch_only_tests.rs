//! "Watch only" (SAFE-002): the list of every way to a pane's program, each tried against the lock.

use super::super::scrollbar_tests::{Wire, pane_fed, settle};
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use std::io::Write as _;
use std::time::Duration;

fn sent(wire: &Wire) -> String {
    String::from_utf8_lossy(&std::mem::take(&mut *wire.0.lock().expect("wire"))).into_owned()
}

/// Its name; whether the pane must say why nothing happened (what the user did here himself); how to go it.
type Way = (
    &'static str,
    bool,
    fn(&Entity<TerminalView>, &mut VisualTestContext),
);

fn on(
    term: &Entity<TerminalView>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&mut TerminalView, &mut Context<TerminalView>),
) {
    term.update(cx, f);
}

/// Every way from the app to a pane's program. A new one belongs here (`the_ways_are_all_listed` finds it).
const WAYS: [Way; 12] = [
    ("a key", true, |_, cx| cx.simulate_keystrokes("enter")),
    ("a letter", true, |_, cx| cx.simulate_input("q")),
    ("a paste", true, |t, cx| {
        on(t, cx, |t, cx| t.paste_text(Some("ls".into()), cx))
    }),
    ("a multi-line paste", true, |t, cx| {
        on(t, cx, |t, cx| t.paste_text(Some("a\nb\n".into()), cx));
        cx.simulate_keystrokes("enter");
    }),
    // The history sheet, the sidebar's history and snippets, and the snippet sheet say it at their own place.
    ("a snippet or a command from the history", false, |t, cx| {
        on(t, cx, |t, cx| {
            let _ = t.insert_command("uptime", cx);
        })
    }),
    ("a key from another pane", false, |t, cx| {
        on(t, cx, |t, cx| t.send_input(b"x", cx))
    }),
    ("a paste from another pane", false, |t, cx| {
        on(t, cx, |t, cx| t.send_paste("ls", false, cx))
    }),
    ("the path of an uploaded file", false, |t, cx| {
        on(t, cx, |t, cx| t.insert_path("'/tmp/a b'", cx))
    }),
    ("a saved password", false, |t, cx| {
        on(t, cx, |t, _| {
            let _ = t.session.write_secret(b"hunter2", None);
        })
    }),
    ("the answer to a file transfer", false, |t, cx| {
        on(t, cx, |t, _| {
            let _ = t.session.raw_writer().send(b"**\x18B0100".to_vec());
        })
    }),
    ("the mouse", false, |t, cx| {
        let at = t.read_with(cx, |t, _| t.bounds.expect("laid out").center());
        cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::default());
    }),
    ("the focus", false, |t, cx| {
        cx.update(|w, cx| w.blur(cx));
        cx.run_until_parked();
        cx.update(|w, cx| t.read(cx).focus.clone().focus(w, cx));
    }),
];

#[gpui::test]
fn no_way_leads_to_a_locked_program(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (term, wire, mut feed, cx) = pane_fed(cx, b"");
    feed.write_all(b"$ \x1b[?1000h\x1b[?1006h\x1b[?1004h")
        .expect("feed");
    settle(cx);
    sent(&wire);
    for (name, says, act) in WAYS {
        for locked in [true, false] {
            on(&term, cx, |t, cx| {
                t.break_note = None;
                if t.watch_only() != locked {
                    t.press_watch(cx);
                }
            });
            act(&term, cx);
            settle(cx);
            let got = sent(&wire);
            assert_eq!(got.is_empty(), locked, "{name}, locked: {locked}: {got:?}");
            let note = term.read_with(cx, |t, _| t.strip_note_for_test());
            let said = note.is_some_and(|n| n.contains("watch only"));
            assert_eq!(said, locked && says, "{name}, locked: {locked}");
        }
    }
    // The program's own questions to the terminal are answered still, and its output shows.
    on(&term, cx, |t, cx| t.press_watch(cx));
    feed.write_all(b"\r\nstill here\x1b[6n").expect("feed");
    settle(cx);
    assert!(sent(&wire).starts_with("\x1b["), "cursor position report");
    assert!(term.read_with(cx, |t, _| t.text_for_test().contains("still here")));
}

/// The sources: whoever writes to a session is one of `WAYS`, and the session has one door.
#[test]
fn the_ways_are_all_listed() {
    let mut found = Vec::new();
    let mut dirs = vec![std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src"
    ))];
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(dir).expect("src").flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
                continue;
            }
            let name = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if !name.ends_with(".rs") || name.ends_with("_tests.rs") {
                continue;
            }
            let src = std::fs::read_to_string(&p).expect("source");
            let code = src.split("#[cfg(test)]\nmod ").next().unwrap_or(&src);
            let (mut in_fn, mut before) = (String::new(), "");
            for l in code.lines() {
                let t = l.trim_start();
                let head = t.split("fn ").next().unwrap_or(t);
                if t.contains("fn ") && (head.is_empty() || head.starts_with("pub")) {
                    let rest = &t[head.len() + 3..];
                    in_fn = rest.split(['(', '<']).next().unwrap_or("").into();
                }
                for call in [
                    "write(",
                    "write_secret(",
                    "paste(",
                    "offer(",
                    "send_break(",
                    "raw_writer(",
                    "may_switch_lines(",
                    "send_late(",
                ] {
                    let broken = before.ends_with("session") && t.starts_with(&format!(".{call}"));
                    // `live`: the built-in Mosh client's own side of the session.
                    if broken
                        || t.contains(&format!("session.{call}"))
                        || t.contains(&format!("live.{call}"))
                    {
                        found.push(format!("{name} {in_fn} {call}"));
                    }
                }
                before = t;
            }
        }
    }
    found.sort();
    found.dedup();
    let known = [
        "focus_report.rs tell_focus write(",
        "root_password.rs root_answer write_secret(",
        // Input the pane took before a long gap; needs a yes, and a lock refuses that (`late_input_asks_the_lock`).
        "mosh_late.rs send_mosh_late send_late(",
        "slow_paste.rs paste_now paste(",
        "slow_paste.rs slow_step offer(",
        "slow_paste.rs stop_slow write(",
        "terminal_view.rs may_switch_lines may_switch_lines(",
        "terminal_view.rs scroll_wheel write(",
        "terminal_view.rs send_break send_break(",
        "terminal_view.rs send_input write(",
        "terminal_view.rs send_mouse write(",
        "terminal_view.rs send_saved_password write_secret(",
        "terminal_view.rs settle_type_ahead write(",
        "terminal_view.rs typed write(",
        // Built for tests only. A paste into a tmux pane goes past the session and asks `input_dropped` itself.
        "tmux_pane.rs write_for_test write(",
        "zmodem_card.rs zm_accept raw_writer(",
        "zmodem_card.rs zm_decline raw_writer(",
    ];
    assert_eq!(
        found, known,
        "a new way: into WAYS above, then into this list"
    );

    // In the terminal crate everything that sends goes through `admits` (the terminal's own replies are not input).
    let lib = include_str!("../../../crates/terminal/src/lib.rs");
    let code = lib.split("#[cfg(test)]\nmod ").next().unwrap_or(lib);
    for (door, times) in [
        ("sender.send(Msg::Input(", 2),
        ("h.write(", 1),
        ("h.secret(", 1),
        ("h.offer(", 1),
        ("h.send_break(", 1),
        ("h.sender()", 1),
        ("self.admits(", 4),
        ("self.watched()", 3),
    ] {
        assert_eq!(code.matches(door).count(), times, "{door}");
    }
}

/// The yes to late input of a Mosh pane is a way to the program, too: it asks the lock first and spoils the line for the
/// history. And a lock ends a paste that still goes out, and lets nothing late go out by itself.
#[test]
fn late_input_asks_the_lock() {
    let src = include_str!("mosh_late.rs");
    let yes = src.split("fn send_mosh_late").nth(1).expect("the yes");
    let at = |what: &str| yes.find(what).unwrap_or_else(|| panic!("{what}"));
    assert!(at("self.locked_out(cx) || self.session.input_dropped()") < at("line_buf.poison()"));
    assert!(at("line_buf.poison()") < at("live.send_late()"));
    assert!(src.contains("ask_before_late(self.link.prod() || self.watch_only())"));
    let lock = include_str!("watch_only.rs");
    assert!(lock.contains("self.stop_mosh_paste(cx);") && lock.contains("self.mosh_late_rule();"));
}

/// A slow paste that runs ends at the lock, with the mark that closes it: otherwise the program would take everything
/// typed after the unlock for pasted text.
#[gpui::test]
fn locking_ends_a_slow_paste(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (term, wire, mut feed, cx) = pane_fed(cx, b"");
    feed.write_all(b"\x1b[?2004h").expect("feed");
    settle(cx);
    on(&term, cx, |t, cx| {
        let options = myxterm_sessions::terminal::TerminalOptions {
            paste_line_ms: Some(500),
            ..Default::default()
        };
        t.set_options(options, cx);
        t.pasted("one\ntwo", false, false, cx);
    });
    for _ in 0..20 {
        // The writer is a real thread.
        std::thread::sleep(Duration::from_millis(1));
        cx.executor().advance_clock(Duration::from_millis(10));
        settle(cx);
    }
    on(&term, cx, |t, cx| t.press_watch(cx));
    settle(cx);
    assert!(term.read_with(cx, |t, _| t.slow_for_test()).is_none());
    let got = sent(&wire);
    assert!(got.starts_with("\x1b[200~one"), "{got:?}");
    assert!(
        got.ends_with("\x1b[201~") && !got.contains("two"),
        "{got:?}"
    );
}

#[gpui::test]
fn the_lock_outlives_the_connection_and_prod_asks_twice(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (term, _wire, _feed, cx) = pane_fed(cx, b"");
    let plate = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.debug_bounds("strip-watch").is_some()
    };
    let locked = |cx: &mut VisualTestContext| {
        term.read_with(cx, |t, _| (t.watch_only(), t.session.input_dropped()))
    };
    let size = term.read_with(cx, |t, _| t.grid_size());
    assert!(!plate(cx));
    cx.dispatch_action(ToggleWatchOnly);
    assert!(plate(cx) && locked(cx) == (true, true));
    cx.dispatch_action(ToggleWatchOnly);
    assert_eq!(locked(cx), (true, true), "the key is still down");
    assert_eq!(term.read_with(cx, |t, _| t.grid_size()), size);

    // Another session in the pane.
    let (spec, wire, _feed2) = super::super::scrollbar_tests::test_stream();
    on(&term, cx, |t, cx| {
        let identity = t.identity().clone();
        t.restart(Launch::Stream(spec), identity, cx)
            .expect("restart");
    });
    settle(cx);
    assert_eq!(locked(cx), (true, true));
    cx.simulate_keystrokes("a enter");
    settle(cx);
    assert_eq!(sent(&wire), "");

    // PROD: one press asks, a double press is one, and the question is gone after ten seconds.
    on(&term, cx, |t, _| t.link.set_prod(true));
    let press = |cx: &mut VisualTestContext, after: u64| {
        cx.executor().advance_clock(Duration::from_millis(after));
        cx.run_until_parked();
        on(&term, cx, |t, cx| t.press_watch(cx));
        cx.run_until_parked();
    };
    press(cx, 0);
    press(cx, 100);
    assert_eq!(locked(cx), (true, true));
    press(cx, 10_100);
    assert_eq!(locked(cx), (true, true), "asks again");
    press(cx, 600);
    assert_eq!(locked(cx), (false, false));
    assert!(!plate(cx));
}

/// The lock closes the compose box, whose text waits for the next time, as after Esc.
#[gpui::test]
fn locking_keeps_what_was_composed(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (term, wire, _feed, cx) = pane_fed(cx, b"");
    cx.update(|_, cx| crate::text_input::bind_keys(cx));
    let compose = |cx: &mut VisualTestContext| {
        let opened = term.update_in(cx, |t, window, cx| t.compose(window, cx));
        opened.expect("opens");
        settle(cx);
    };
    compose(cx);
    cx.simulate_input("interface vlan 7");
    on(&term, cx, |t, cx| t.press_watch(cx));
    settle(cx);
    assert!(term.read_with(cx, |t, _| t.watch_only() && t.pending_paste.is_none()));
    on(&term, cx, |t, cx| t.press_watch(cx));
    compose(cx);
    let text = term.read_with(cx, |t, cx| {
        let edit = t.pending_paste.as_ref().and_then(|p| p.edit.as_ref());
        edit.map(|e| e.rows.iter().map(|r| r.read(cx).text()).collect::<Vec<_>>())
    });
    assert_eq!(text, Some(vec!["interface vlan 7".to_string()]));
    assert_eq!(sent(&wire), "");
}

/// The key that locks while a text is being composed unlocks, too: the terminal has the keyboard then.
#[gpui::test]
fn the_key_that_locks_the_compose_box_away_unlocks(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (term, _wire, _feed, cx) = pane_fed(cx, b"");
    let opened = term.update_in(cx, |t, window, cx| t.compose(window, cx));
    opened.expect("opens");
    settle(cx);
    let on_it = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| term.read(cx).focus.is_focused(window))
    };
    assert!(!on_it(cx), "the box has it");
    term.update_in(cx, |t, window, cx| {
        t.toggle_watch(&ToggleWatchOnly, window, cx)
    });
    assert!(term.read_with(cx, |t, _| t.watch_only()) && on_it(cx));
}
