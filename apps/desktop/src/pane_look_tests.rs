//! The card "This terminal" (TERM-108) in a real pane.

use super::super::scrollbar_tests::{pane_fed, settle};
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use std::io::Write as _;

#[test]
fn own_highlighting_wins_over_the_settings() {
    use Colouring::*;
    for (own, on, rich, want) in [
        (AsSet, false, true, None),
        (AsSet, true, false, Some(false)),
        (AsSet, true, true, Some(true)),
        (Off, true, true, None),
        (Standard, false, true, Some(false)),
        (Rich, false, false, Some(true)),
    ] {
        assert_eq!(own.resolve(on, rich), want, "{own:?} {on} {rich}");
    }
}

fn shown(cx: &mut VisualTestContext, what: &'static str) -> bool {
    cx.run_until_parked();
    cx.debug_bounds(what).is_some()
}

/// The card takes the keyboard when it is asked for and gives it back, its keys and clicks reach no program, and the
/// terminal under it keeps its size.
#[gpui::test]
fn the_card_changes_this_terminal_and_sends_nothing(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (term, wire, mut feed, cx) = pane_fed(cx, b"sw1#");
    let grid = |cx: &mut VisualTestContext| term.read_with(cx, |t, _| t.session.size());
    let before = grid(cx);
    term.update_in(cx, |t, window, cx| t.open_look(&ThisTerminal, window, cx));
    assert!(shown(cx, "pane-look"));
    assert_eq!(grid(cx), before);
    term.update_in(cx, |t, window, _| {
        assert!(!t.focus.is_focused(window));
        assert!(t.look.card.as_ref().unwrap().stops[LARGER].is_focused(window));
    });

    // Its stops are gone round with Tab, and typing goes nowhere.
    for _ in 0..STOPS {
        cx.simulate_keystrokes("tab");
    }
    cx.simulate_keystrokes("a b c");
    term.update_in(cx, |t, window, _| {
        assert!(t.look.card.as_ref().unwrap().stops[LARGER].is_focused(window));
    });

    // The size: this pane's zoom.
    let was = term.read_with(cx, |t, _| t.font_size);
    let at = cx.debug_bounds("pane-look-larger").expect("+").center();
    cx.simulate_click(at, Modifiers::none());
    settle(cx);
    assert_eq!(term.read_with(cx, |t, _| t.font_size), was + 1.0);

    // The colours of this pane alone, at once.
    let settings = cx.update(|_, cx| crate::theme::terminal_look(cx).scheme);
    term.update(cx, |t, cx| t.look_picked(Row::Colours, "sand", cx));
    settle(cx);
    term.read_with(cx, |t, _| {
        assert_eq!(t.palette.background, Scheme::Sand.palette().background);
    });
    assert_eq!(
        cx.update(|_, cx| crate::theme::terminal_look(cx).scheme),
        settings
    );
    term.update(cx, |t, cx| t.look_picked(Row::Colours, USUAL, cx));
    settle(cx);
    term.read_with(cx, |t, _| {
        assert_ne!(t.palette.background, Scheme::Sand.palette().background)
    });

    // The character set of what comes from now on; the session's own options stay.
    term.update(cx, |t, cx| t.look_picked(Row::Charset, "iso-8859-1", cx));
    feed.write_all(b"\r\ncaf\xe9").expect("feed");
    settle(cx);
    let text = term.read_with(cx, |t, _| {
        assert_eq!(t.options.charset, None);
        t.session.snapshot(&t.palette).lines[1].text.clone()
    });
    assert_eq!(text.trim_end(), "caf\u{e9}");

    cx.simulate_keystrokes("escape");
    assert!(!shown(cx, "pane-look"));
    term.update_in(cx, |t, window, _| assert!(t.focus.is_focused(window)));
    assert!(wire.0.lock().expect("wire").is_empty(), "nothing was sent");
}

/// A list opens over the card; Escape closes the list first, and the card has the keyboard again.
#[gpui::test]
fn a_list_closes_before_the_card(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (term, _wire, _feed, cx) = pane_fed(cx, b"sw1#");
    term.update_in(cx, |t, window, cx| t.open_look(&ThisTerminal, window, cx));
    settle(cx);
    let at = (cx.debug_bounds("pane-look-highlight").expect("button")).center();
    cx.simulate_click(at, Modifiers::none());
    settle(cx);
    // "As in Settings", Off.
    cx.simulate_keystrokes("down enter");
    settle(cx);
    term.update_in(cx, |t, window, _| {
        assert_eq!(t.look.colouring, Colouring::Off);
        let card = t.look.card.as_ref().expect("stays open");
        assert!(card.list.is_none());
        assert!(card.stops[Row::Highlight.stop()].is_focused(window));
    });
    cx.simulate_click(at, Modifiers::none());
    settle(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(shown(cx, "pane-look"));
    cx.simulate_keystrokes("escape");
    assert!(!shown(cx, "pane-look"));
}
