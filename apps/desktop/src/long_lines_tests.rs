//! Long lines without wrapping (TERM-146) in a real pane: the switch, the bar, the wheel, the keys, and that nothing of
//! it reaches the program or the grid's size.

use super::super::TerminalEvent;
use super::super::mouse_report_tests::at;
use super::super::scrollbar_tests::{Wire, pane, pane_fed, settle};
use super::*;
use gpui::{
    EntityInputHandler as _, Modifiers, MouseButton, ScrollDelta, TestAppContext, VisualTestContext,
};
use std::io::Write as _;

/// `n` columns whose text tells where it is.
fn wide(n: usize) -> String {
    (0..n / 5).map(|i| format!("{:04}.", i * 5)).collect()
}

fn toggle(term: &Entity<TerminalView>, cx: &mut VisualTestContext) {
    term.update_in(cx, |t, window, cx| {
        t.toggle_long_lines(&ToggleLongLines, window, cx)
    });
    settle(cx);
}

/// (first column shown, longest line); `None` while lines wrap.
fn place(term: &Entity<TerminalView>, cx: &mut VisualTestContext) -> Option<(usize, usize)> {
    term.read_with(cx, |t, _| t.session.sideways().map(|s| (s.offset, s.total)))
}

fn first_line(term: &Entity<TerminalView>, cx: &mut VisualTestContext) -> String {
    term.read_with(cx, |t, _| {
        let snap = t.session.snapshot(&t.palette);
        snap.lines[0].text.trim_end().to_string()
    })
}

fn sent(wire: &Wire) -> String {
    String::from_utf8_lossy(&std::mem::take(&mut *wire.0.lock().expect("wire"))).into_owned()
}

fn turn(cx: &mut VisualTestContext, at: Point<Pixels>, x: f32, y: f32, shift: bool) {
    cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(x), px(y))),
        modifiers: Modifiers {
            shift,
            ..Modifiers::none()
        },
        ..Default::default()
    });
    cx.run_until_parked();
}

/// The bar: a thumb as wide as the share in view, back to the same column from every place of it.
#[test]
fn the_thumb_and_the_column_agree() {
    let at = |offset, total| Sideways { offset, total };
    assert_eq!(thumb(at(0, 80), 80, 600.0), None, "everything fits: no bar");
    assert_eq!(thumb(at(0, 0), 80, 600.0), None);
    assert_eq!(thumb(at(0, 160), 80, 0.0), None, "no room");
    assert_eq!(thumb(at(0, 160), 80, 600.0), Some((0.0, 300.0)));
    assert_eq!(thumb(at(80, 160), 80, 600.0), Some((300.0, 300.0)));
    let (_, w) = thumb(at(0, 20_000), 80, 600.0).expect("a bar");
    assert_eq!(w, SB_MIN_THUMB, "never too small to take");
    for (total, cols, track) in [(160, 80, 600.0), (20_000, 80, 900.0), (301, 300, 50.0)] {
        for offset in [0, 1, (total - cols) / 2, total - cols] {
            let (x, w) = thumb(at(offset, total), cols, track).expect("a bar");
            assert!(x >= 0.0 && x + w <= track + 0.01);
            let back = column_for(at(0, total), cols, x, track, w);
            assert!(back.abs_diff(offset) <= 1, "{offset} of {total}: {back}");
        }
    }
    assert_eq!(column_for(at(0, 160), 80, -50.0, 600.0, 300.0), 0);
    assert_eq!(column_for(at(0, 160), 80, 9999.0, 600.0, 300.0), 80);
}

#[gpui::test]
fn the_switch_joins_lines_and_tells_the_program_nothing(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let line = wide(400);
    let (term, wire, mut feed, cx) = pane_fed(cx, format!("{line}\r\nshort\r\n").as_bytes());
    settle(cx);
    let size = term.read_with(cx, |t, _| t.session.size());
    let cols = usize::from(size.cols);
    assert!(cols < 200);
    assert_eq!(place(&term, cx), None, "off by default");
    let wrapped = first_line(&term, cx);
    toggle(&term, cx);
    assert!(term.read_with(cx, |t, _| t.long_lines()));
    assert_eq!(place(&term, cx), Some((0, 400)));
    assert_eq!(first_line(&term, cx), line[..cols]);

    // The keys: only here do the chords mean this.
    let (right, left) = if cfg!(target_os = "macos") {
        ("cmd-alt-right", "cmd-alt-left")
    } else {
        ("ctrl-shift-end", "ctrl-shift-home")
    };
    cx.update(|_, cx| {
        let map = myxterm_keymap::Keymap::default();
        cx.bind_keys(crate::keybinds::bindings_of(
            &map,
            cfg!(target_os = "macos"),
        ))
    });
    cx.simulate_keystrokes(right);
    assert_eq!(place(&term, cx), Some((cols / 2, 400)));
    cx.simulate_keystrokes(right);
    cx.simulate_keystrokes(left);
    assert_eq!(place(&term, cx), Some((cols / 2, 400)));

    // A full-screen program gets the plain screen, the keys and the wheel; the view comes back after it.
    feed.write_all(b"\x1b[?1049h\x1b[Hfull").expect("feed");
    settle(cx);
    assert_eq!(place(&term, cx), None);
    assert_eq!(first_line(&term, cx), "full");
    assert_eq!(sent(&wire), "");
    cx.simulate_keystrokes(right);
    settle(cx);
    assert!(
        cfg!(target_os = "macos") || !sent(&wire).is_empty(),
        "the program's key"
    );
    // What is typed there is the program's: it doesn't move the view under it.
    cx.simulate_keystrokes("q");
    settle(cx);
    assert!(sent(&wire).ends_with('q'), "typed into the program");
    feed.write_all(b"\x1b[?1049l").expect("feed");
    settle(cx);
    assert_eq!(place(&term, cx), Some((cols / 2, 400)));

    // Off again: wrapped as before, and never another size.
    toggle(&term, cx);
    assert_eq!(place(&term, cx), None);
    assert_eq!(first_line(&term, cx), wrapped);
    assert_eq!(term.read_with(cx, |t, _| t.session.size()), size);
}

#[gpui::test]
fn the_wheel_moves_sideways_or_up_never_both(cx: &mut TestAppContext) {
    let mut out: String = (0..200).map(|i| format!("{i} {}\r\n", wide(400))).collect();
    out += "$ ";
    let (term, wire, cx) = pane(cx, out.as_bytes());
    toggle(&term, cx);
    let (cell, line) = term.read_with(cx, |t, _| (f32::from(t.cell.0), f32::from(t.cell.1)));
    let pos = at(&term, cx, 5.0, 5.0);
    let up = |term: &Entity<TerminalView>, cx: &mut VisualTestContext| {
        term.read_with(cx, |t, _| t.session.scroll_position().0)
    };
    // The trackpad: the longer way counts, and parts of a column add up.
    turn(cx, pos, -10.0 * cell, 3.0, false);
    assert_eq!((place(&term, cx).unwrap().0, up(&term, cx)), (10, 0));
    turn(cx, pos, -0.6 * cell, 0.0, false);
    turn(cx, pos, -0.6 * cell, 0.0, false);
    assert_eq!(place(&term, cx).unwrap().0, 11);
    turn(cx, pos, 2.0, 3.0 * line, false);
    assert_eq!(place(&term, cx).unwrap().0, 11);
    let back = up(&term, cx);
    assert!(back > 0);
    // Shift and the wheel, as either system says it.
    turn(cx, pos, 0.0, -4.0 * cell, true);
    turn(cx, pos, -4.0 * cell, 0.0, true);
    assert_eq!((place(&term, cx).unwrap().0, up(&term, cx)), (19, back));
    turn(cx, pos, 1000.0 * cell, 0.0, true);
    assert_eq!(place(&term, cx).unwrap().0, 0);
    // Turned off, Shift and the wheel scroll up and down again (REG-041).
    toggle(&term, cx);
    turn(cx, pos, 0.0, -1000.0 * line, true);
    assert_eq!(up(&term, cx), 0);
    turn(cx, pos, 0.0, 3.0 * line, true);
    assert_eq!(up(&term, cx), 3);
    assert_eq!(sent(&wire), "");
}

#[gpui::test]
fn the_bar_is_taken_and_paged_and_starts_no_selection(cx: &mut TestAppContext) {
    let (term, _wire, cx) = pane(cx, format!("{}\r\n", wide(600)).as_bytes());
    let bar = |term: &Entity<TerminalView>, cx: &mut VisualTestContext| {
        term.read_with(cx, |t, _| {
            let (_, _, left, len, x, w) = t.side_thumb()?;
            let y = t.bounds.expect("laid out").bottom() - px(2.0);
            Some((
                point(px(left + x + w / 2.0), y),
                point(px(left + len - 1.0), y),
                len - w,
            ))
        })
    };
    assert!(bar(&term, cx).is_none(), "wrapped: no bar");
    toggle(&term, cx);
    let (grid, cols) = term.read_with(cx, |t, _| (t.session.size(), t.session.size().cols));
    let (held, end, travel) = bar(&term, cx).expect("a bar");
    let none = Modifiers::none();
    cx.simulate_mouse_move(held, None, none);
    assert!(
        term.read_with(cx, |t, _| t.side_wide()),
        "wider under the pointer"
    );
    cx.simulate_mouse_down(held, MouseButton::Left, none);
    // Out of the pane too.
    let to = held + point(px(travel / 2.0), px(400.0));
    cx.simulate_mouse_move(to, MouseButton::Left, none);
    settle(cx);
    let (x, total) = place(&term, cx).unwrap();
    assert!(x.abs_diff((total - usize::from(cols)) / 2) <= 1, "{x}");
    cx.simulate_mouse_up(to, MouseButton::Left, none);
    settle(cx);
    cx.simulate_mouse_move(held, None, none);
    assert_eq!(place(&term, cx).unwrap().0, x, "released");
    // A press beside the thumb: one pane on.
    cx.simulate_mouse_down(end, MouseButton::Left, none);
    cx.simulate_mouse_up(end, MouseButton::Left, none);
    settle(cx);
    let most = total - usize::from(cols);
    assert_eq!(
        place(&term, cx).unwrap().0,
        (x + usize::from(cols)).min(most)
    );
    term.read_with(cx, |t, _| {
        assert!(!t.session.has_selection() && !t.selecting);
        assert_eq!(t.session.size(), grid, "the bar takes no row");
    });
}

/// A drag past the right end goes on along the line, and what is copied is one line.
#[gpui::test]
fn a_selection_dragged_past_the_edge_goes_on(cx: &mut TestAppContext) {
    let line = wide(300);
    let (term, _wire, cx) = pane(cx, format!("{line}\r\n").as_bytes());
    toggle(&term, cx);
    let none = Modifiers::none();
    let from = at(&term, cx, 0.0, 0.0) - point(px(3.0), px(0.0));
    let to = point(
        term.read_with(cx, |t, _| t.bounds.expect("laid out").right()) + px(60.0),
        from.y,
    );
    cx.simulate_mouse_down(from, MouseButton::Left, none);
    cx.simulate_mouse_move(to, MouseButton::Left, none);
    for _ in 0..200 {
        cx.executor().advance_clock(super::super::AUTOSCROLL_TICK);
        cx.run_until_parked();
    }
    let (x, total) = place(&term, cx).unwrap();
    let cols = term.read_with(cx, |t, _| usize::from(t.session.size().cols));
    assert_eq!(x, total - cols);
    assert!(
        term.read_with(cx, |t, _| t.autoscroll.is_none()),
        "nothing runs on at the end of the line"
    );
    cx.simulate_mouse_up(to, MouseButton::Left, none);
    assert_eq!(
        term.read_with(cx, |t, _| t.session.selection_text()),
        Some(line)
    );
}

/// An address that the pane's edge cuts opens whole, never the part in sight.
#[gpui::test]
fn a_click_on_a_cut_address_means_the_whole_one(cx: &mut TestAppContext) {
    let url = format!("https://web.example/{}", "p".repeat(200));
    let (term, _wire, cx) = pane(cx, format!("see {url} there\r\n").as_bytes());
    toggle(&term, cx);
    let at = at(&term, cx, 40.0, 0.0);
    let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
    cx.simulate_click(at, secondary);
    cx.run_until_parked();
    let card = term.read_with(cx, |t, _| t.link_card.as_ref().map(|c| c.uri.clone()));
    assert_eq!(card, Some(url));
}

/// TERM-151: a click with the modifier on an address opens a card with every way and its exact target. What is typed on
/// at once chooses nothing, and no key reaches the server.
#[gpui::test]
fn a_clicked_address_offers_its_ways_and_opens_none(cx: &mut TestAppContext) {
    let (term, _wire, cx) = pane(cx, b"up 192.0.2.7:2222 again\r\n");
    let told = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = told.clone();
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&term, move |_, ev: &TerminalEvent, _| match ev {
            TerminalEvent::ConnectTo(t) => seen.borrow_mut().push(format!("connect {t}")),
            TerminalEvent::OpenAddress(a, how) => {
                (seen.borrow_mut()).push(format!("{} {}", how.key(), a.target(*how)))
            }
            _ => {}
        })
    });
    let click = |cx: &mut VisualTestContext| {
        let at = at(&term, cx, 6.0, 0.0);
        let secondary = cx.update(|_, cx| Modifiers::secondary_key(cx));
        cx.simulate_click(at, secondary);
        cx.run_until_parked();
    };
    let card = |cx: &mut VisualTestContext| {
        term.read_with(cx, |t, _| t.link_card.as_ref().map(|c| c.uri.clone()))
    };
    // Older than the time in which nothing chooses.
    let armed = |cx: &mut VisualTestContext| {
        term.update(cx, |t, _| {
            t.link_armed_at =
                std::time::Instant::now().checked_sub(std::time::Duration::from_secs(1))
        })
    };
    click(cx);
    assert_eq!(card(cx).as_deref(), Some("192.0.2.7:2222"));
    for row in ["ssh", "telnet", "web", "ping"] {
        let name: &'static str = Box::leak(format!("address-choice-{row}").into_boxed_str());
        assert!(cx.debug_bounds(name).is_some(), "{row}");
    }
    // The second click of a double one, and what was typed on.
    let row = cx.debug_bounds("address-choice-telnet").unwrap().center();
    cx.simulate_click(row, Modifiers::none());
    cx.simulate_keystrokes("w");
    assert!(told.borrow().is_empty() && card(cx).is_some());

    armed(cx);
    cx.simulate_click(row, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(told.borrow_mut().drain(..).collect::<Vec<_>>().len(), 1);
    assert!(card(cx).is_none());
    // Enter is SSH, which goes on in the connection box; Escape is nothing.
    click(cx);
    armed(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        told.borrow_mut().drain(..).collect::<Vec<_>>(),
        ["connect 192.0.2.7:2222"]
    );
    click(cx);
    armed(cx);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(told.borrow().is_empty() && card(cx).is_none());
}

/// Typing, the input method's place and a reconnect.
#[gpui::test]
fn the_typed_line_stays_in_sight_and_the_switch_over_a_reconnect(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (term, _wire, mut feed, cx) = pane_fed(cx, b"");
    toggle(&term, cx);
    feed.write_all(wide(300).as_bytes()).expect("feed");
    settle(cx);
    term.update_in(cx, |t, window, cx| {
        t.session.scroll_sideways(-1000);
        t.replace_and_mark_text_in_range(None, "に", None, window, cx);
    });
    settle(cx);
    let (x, _) = place(&term, cx).unwrap();
    assert!(x > 0);
    term.update_in(cx, |t, window, cx| {
        let b = t.bounds.expect("laid out");
        let at = t.bounds_for_range(0..0, b, window, cx).expect("a place");
        let col = f32::from(at.left() - b.left() - t.pad.0) / f32::from(t.cell.0);
        assert_eq!(x + col.round() as usize, 300);
        assert!(at.right() <= b.right());
    });
    // The setting is for panes without a switch of their own.
    assert_eq!(term.read_with(cx, |t, _| t.long_lines), Some(true));
    term.update(cx, |t, _| {
        let (spec, ..) = super::super::scrollbar_tests::test_stream();
        let size = t.session.size();
        t.session = super::super::Session::spawn_stream(spec, size, |_| {}).expect("session");
        assert!(!t.session.long_lines());
        t.apply_long_lines();
        assert!(
            t.session.long_lines(),
            "a new session gets the pane's switch"
        );
    });
}

/// Settings > Terminal reaches every pane that has no switch of its own.
#[gpui::test]
fn the_setting_is_the_default_of_a_pane(cx: &mut TestAppContext) {
    let (term, _wire, cx) = pane(cx, format!("{}\r\n", wide(300)).as_bytes());
    let frame = |term: &Entity<TerminalView>, cx: &mut VisualTestContext| {
        term.update(cx, |_, cx| cx.notify());
        settle(cx);
        place(term, cx).is_some()
    };
    assert!(!frame(&term, cx));
    set_default(true);
    let on = frame(&term, cx);
    toggle(&term, cx);
    let own = frame(&term, cx);
    set_default(false);
    assert!(on && !own);
}
