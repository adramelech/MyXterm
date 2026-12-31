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

    // Without a saved session there is nothing to keep them in.
    let at = cx.debug_bounds("pane-look-keep").expect("Keep").center();
    cx.simulate_click(at, Modifiers::none());
    settle(cx);
    term.read_with(cx, |t, _| assert_eq!(t.look.kept, None));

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

/// "Keep for the session": what goes into the saved session is what another pane then starts with.
#[gpui::test]
fn what_is_kept_comes_back_in_another_pane(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (term, _wire, _feed, cx) = pane_fed(cx, b"sw1#");
    let plain = myxterm_sessions::terminal::TerminalOptions::default();
    let kept = term.update(cx, |t, cx| {
        let mut o = plain.clone();
        t.keep_in(&mut o);
        assert_eq!(o, plain, "nothing of its own");
        t.look_picked(Row::Colours, "sand", cx);
        t.look_picked(Row::Highlight, "off", cx);
        t.look_picked(Row::Charset, "cp437", cx);
        t.zoom(1.0, cx);
        t.zoom(1.0, cx);
        t.keep_in(&mut o);
        o
    });
    assert_eq!(kept.scheme.as_deref(), Some("sand"));
    assert_eq!(kept.highlight.as_deref(), Some("off"));
    assert_eq!(
        (kept.charset.as_deref(), kept.zoom),
        (Some("cp437"), Some(2))
    );
    assert_eq!(kept.font, None);
    term.update(cx, |t, cx| {
        // As in a new pane.
        t.look = Look::default();
        t.zoom = 0.0;
        t.set_options(kept.clone(), cx);
        assert_eq!(t.look.scheme, Some(Scheme::Sand));
        assert_eq!((t.look.colouring, t.zoom), (Colouring::Off, 2.0));
        assert_eq!(t.session.charset().name(), "cp437");
        // The session is edited elsewhere: what the pane chose since stays.
        t.look_picked(Row::Colours, USUAL, cx);
        let mut edited = kept.clone();
        edited.highlight = None;
        t.set_options(edited, cx);
        assert_eq!((t.look.scheme, t.look.colouring), (None, Colouring::AsSet));
        assert_eq!(t.zoom, 2.0);
        // Taken back, and an id of a newer version.
        let mut other = plain.clone();
        other.scheme = Some("neon".into());
        t.set_options(other, cx);
        assert_eq!((t.look.scheme, t.zoom), (None, 0.0));
        assert_eq!(t.session.charset().name(), "utf-8");
    });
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
    // "Off" is a narrower button.
    let at = (cx.debug_bounds("pane-look-highlight").expect("button")).center();
    cx.simulate_click(at, Modifiers::none());
    settle(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(shown(cx, "pane-look"));
    cx.simulate_keystrokes("escape");
    assert!(!shown(cx, "pane-look"));
}
