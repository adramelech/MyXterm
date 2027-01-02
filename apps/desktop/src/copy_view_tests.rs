//! Copy mode in a real pane: what the keys do, and that the program hears none of them.

use super::super::scrollbar_tests::{Wire, pane_fed, settle};
use super::*;
use gpui::{TestAppContext, VisualTestContext};
use std::io::Write as _;

fn sent(wire: &Wire) -> String {
    String::from_utf8_lossy(&std::mem::take(&mut *wire.0.lock().expect("wire"))).into_owned()
}

fn clipboard(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| cx.read_from_clipboard().and_then(|i| i.text()))
}

fn note(t: &Entity<TerminalView>, cx: &mut VisualTestContext) -> String {
    t.read_with(cx, |t, _| {
        t.break_note
            .as_ref()
            .map_or(String::new(), |n| n.text.clone())
    })
}

#[gpui::test]
fn keys_move_mark_and_copy_and_the_program_hears_nothing(cx: &mut TestAppContext) {
    let (term, wire, _feed, cx) = pane_fed(cx, b"alpha beta gamma\r\nsecond line\r\n$ ");
    settle(cx);
    sent(&wire);
    let on = |cx: &mut VisualTestContext| term.read_with(cx, |t, _| t.copy_mode());
    cx.update(|_, cx| {
        crate::held_key::watch_keys(cx);
        cx.bind_keys([gpui::KeyBinding::new("f9", CopyMode, Some("Terminal"))]);
    });
    crate::held_key::hold("f9", false, cx);
    assert!(on(cx), "a key that stays down doesn't end it");
    assert!(cx.debug_bounds("copy-plate").is_some());
    cx.simulate_keystrokes("enter");
    assert!(on(cx) && note(&term, cx).contains("V starts marking"));
    cx.simulate_keystrokes("2 k 0 w v e");
    assert_eq!(
        term.read_with(cx, |t, _| t.session.selection_text())
            .as_deref(),
        Some("beta")
    );
    // Keys without a meaning, a paste, a click, a wheel and committed text go nowhere.
    cx.simulate_keystrokes("x tab f5 ctrl-z alt-x backspace");
    cx.simulate_input("ж");
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("rm -rf x".into())));
    cx.dispatch_action(Paste);
    assert!(note(&term, cx).contains("Not sent"));
    settle(cx);
    assert_eq!(sent(&wire), "");
    cx.simulate_keystrokes("y");
    cx.run_until_parked();
    assert!(!on(cx));
    assert_eq!(clipboard(cx).as_deref(), Some("beta"));
    assert!(cx.debug_bounds("copy-plate").is_none());
    // Esc: first the mark, then the mode; after it the keys are the program's again.
    cx.dispatch_action(CopyMode);
    cx.simulate_keystrokes("shift-v escape");
    assert!(on(cx) && !term.read_with(cx, |t, _| t.session.has_selection()));
    cx.simulate_keystrokes("escape");
    assert!(!on(cx));
    // The session's own thread writes: give it time.
    settle(cx);
    assert_eq!(sent(&wire), "");
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_eq!(sent(&wire), "\u{1b}");
}

#[gpui::test]
fn labels_pick_text_and_stay_with_it(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (term, wire, mut feed, cx) = pane_fed(
        cx,
        b"see https://example.org/a and 192.0.2.7\r\n/etc/hosts\r\n",
    );
    settle(cx);
    sent(&wire);
    cx.dispatch_action(PickText);
    cx.run_until_parked();
    let labels = |cx: &mut VisualTestContext| term.read_with(cx, |t, _| t.pick_labels());
    let l = labels(cx);
    assert_eq!(
        l,
        [(0, 4, "d".into()), (0, 30, "j".into()), (1, 0, "f".into())]
    );
    // Output pushes the text up: the labels move with it and don't change.
    feed.write_all(b"10.0.0.1 is new\r\n").expect("feed");
    settle(cx);
    cx.run_until_parked();
    let l = labels(cx);
    assert!(l.contains(&(0, 30, "j".into())) && l.len() == 4, "{l:?}");
    cx.simulate_keystrokes("j");
    cx.run_until_parked();
    assert_eq!(clipboard(cx).as_deref(), Some("192.0.2.7"));
    assert!(!term.read_with(cx, |t, _| t.copy_mode()));
    // From copy mode Esc goes back to it, and a letter that is no label is none.
    cx.dispatch_action(CopyMode);
    cx.simulate_keystrokes("f z");
    assert_eq!(labels(cx).len(), 4);
    cx.simulate_keystrokes("escape");
    assert!(term.read_with(cx, |t, _| t.copy_mode()));
    cx.simulate_keystrokes("q");
    assert_eq!(sent(&wire), "");
}

#[gpui::test]
fn find_moves_the_cursor_and_a_new_session_starts_without_it(cx: &mut TestAppContext) {
    let (term, wire, _feed, cx) = pane_fed(cx, b"one needle\r\ntwo\r\nthree\r\n");
    settle(cx);
    sent(&wire);
    cx.dispatch_action(CopyMode);
    cx.simulate_keystrokes("/");
    cx.run_until_parked();
    cx.simulate_input("needle");
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.simulate_keystrokes("v e y");
    assert_eq!(clipboard(cx).as_deref(), Some("needle"));
    // With nothing to pick, copy mode doesn't stay on behind the note.
    cx.dispatch_action(ClearScrollback);
    cx.dispatch_action(PickText);
    assert!(note(&term, cx).contains("No address"));
    assert!(!term.read_with(cx, |t, _| t.copy_mode()));
    assert_eq!(sent(&wire), "");
}

/// Esc ends copy mode; held a moment longer it isn't for the program. The next press is.
#[gpui::test]
fn the_rest_of_the_key_that_ends_copy_mode_is_not_sent(cx: &mut TestAppContext) {
    let (term, wire, _feed, cx) = pane_fed(cx, b"$ ");
    settle(cx);
    sent(&wire);
    cx.dispatch_action(CopyMode);
    assert!(term.read_with(cx, |t, _| t.copy_mode()));
    crate::held_key::hold("escape", true, cx);
    settle(cx);
    assert!(!term.read_with(cx, |t, _| t.copy_mode()));
    assert_eq!(sent(&wire), "");
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_eq!(sent(&wire), "\u{1b}");
}
