//! Keys and mouse on a desk that only writes down what reached it.

use myxterm_keysym::{from_char, named as n};
use myxterm_screen::fake::{Did, FakeDesk};
use myxterm_screen::input::{Button, Held, Meets, Rules};
use myxterm_screen::keys::{Stroke, Vk};
use myxterm_screen::{Hand, Hit, Monitor};

fn monitor() -> Monitor {
    Monitor {
        id: 1,
        device: "screen 1".into(),
        x: -1000,
        y: 100,
        width: 1000,
        height: 800,
        first: false,
    }
}

fn hand() -> (FakeDesk, Rules<FakeDesk>) {
    let desk = FakeDesk::new();
    (desk.clone(), Rules::new(desk, monitor()))
}

fn key(code: u8, down: bool) -> Did {
    let extended = false;
    Did::Stroke(Stroke::Key(Vk { code, extended }, down))
}

fn ext(code: u8, down: bool) -> Did {
    let extended = true;
    Did::Stroke(Stroke::Key(Vk { code, extended }, down))
}

fn text(ch: char) -> Did {
    Did::Stroke(Stroke::Text(ch))
}

fn sym(ch: char) -> u32 {
    from_char(ch).unwrap()
}

#[test]
fn letters() {
    let (desk, mut h) = hand();
    for ch in ['a', 'A', 'ж', '€', '😀', '@'] {
        assert_eq!(h.key(sym(ch), true), Hit::Done);
        assert_eq!(h.key(sym(ch), false), Hit::Done);
    }
    // Without the guest's Shift "A" and "@" are no keys here (it has Caps Lock on, or another layout).
    let mut expected = vec![key(b'A', true), key(b'A', false)];
    expected.extend(['A', 'ж', '€', '😀', '@'].map(text));
    assert_eq!(desk.did(), expected);
    h.key(n::SHIFT_L, true);
    h.key(sym('A'), true);
    h.key(sym('A'), true);
    // Shift goes up first, and the guest calls the key "a" then.
    h.key(n::SHIFT_L, false);
    h.key(sym('a'), false);
    let expected = [
        key(0xa0, true),
        key(b'A', true),
        key(b'A', true),
        key(0xa0, false),
        key(b'A', false),
    ];
    assert_eq!(desk.did(), expected);
    // Caps Lock here would turn the key's letter over.
    desk.desktop().caps_lock = true;
    h.key(sym('a'), true);
    h.key(sym('5'), true);
    assert_eq!(desk.did(), [text('a'), key(b'5', true)]);
    assert!(h.held().keys.len() == 1);
}

#[test]
fn shortcuts() {
    let (desk, mut h) = hand();
    h.key(n::CONTROL_L, true);
    // c, the Russian letter on the same key (both of its symbols), one of no layout.
    for s in [sym('c'), 0x06d3, 0x0100_0441] {
        assert_eq!(h.key(s, true), Hit::Done);
        h.key(s, false);
    }
    assert_eq!(h.key(sym('語'), true), Hit::NoSuchKey);
    h.key(n::CONTROL_L, false);
    let c = [key(b'C', true), key(b'C', false)];
    let expected = [&[key(0xa2, true)][..], &c, &c, &c, &[key(0xa2, false)]].concat();
    assert_eq!(desk.did(), expected);
    // A Russian layout here: the letter's own place, and the Latin key for Latin letters.
    desk.desktop().layout = vec![('с', b'C', 0)];
    h.key(n::SUPER_L, true);
    h.key(sym('с'), true);
    h.key(sym('с'), false);
    h.key(sym('v'), true);
    let expected = [
        ext(0x5b, true),
        key(b'C', true),
        key(b'C', false),
        key(b'V', true),
    ];
    assert_eq!(desk.did(), expected);
}

#[test]
fn alt_gr() {
    let (desk, mut h) = hand();
    // "Level 3 shift" is swallowed.
    h.key(n::LEVEL3_SHIFT, true);
    h.key(sym('€'), true);
    h.key(sym('€'), false);
    h.key(n::LEVEL3_SHIFT, false);
    assert_eq!(desk.did(), [text('€')]);
    // As Ctrl and Alt: lifted for a letter that is elsewhere here, kept where it is the same.
    h.key(n::CONTROL_L, true);
    h.key(n::ALT_R, true);
    desk.did();
    h.key(sym('@'), true);
    let expected = [
        key(0xa2, false),
        ext(0xa5, false),
        text('@'),
        key(0xa2, true),
        ext(0xa5, true),
    ];
    assert_eq!(desk.did(), expected);
    desk.desktop().layout = vec![('@', b'Q', 6)];
    h.key(sym('@'), true);
    h.key(sym('t'), true);
    assert_eq!(desk.did(), [key(b'Q', true), key(b'T', true)]);
}

#[test]
fn keys_that_are_never_sent() {
    let (desk, mut h) = hand();
    let mut dropped = vec![
        n::PRINT,
        n::SYS_REQ,
        n::PAUSE,
        n::BREAK,
        n::SCROLL_LOCK,
        n::NUM_LOCK,
        n::CAPS_LOCK,
        0,
        0x7f,
        0xfe50, // a dead accent
        0xff20, // Multi_key
        0xffbd + 0x4000,
        u32::MAX,
    ];
    // XF86keysym.h: power, sleep, programs, sound, brightness; and the newer range.
    dropped.extend(0x1008_fe00..=0x1008_ffff);
    dropped.extend(0x1008_1000..=0x1008_1300);
    for s in dropped {
        assert_eq!(h.key(s, true), Hit::NoSuchKey, "{s:#x}");
        assert_eq!(h.key(s, false), Hit::Done);
    }
    assert!(desk.did().is_empty() && h.held().is_empty());
}

#[test]
fn every_named_key_is_its_own() {
    let (desk, mut h) = hand();
    let mut seen = Vec::new();
    for s in (0xfe00..=0xffff).filter(|s| *s != n::LEFT_TAB) {
        if h.key(s, true) == Hit::Done {
            seen.extend(desk.did());
            h.key(s, false);
            desk.did();
        }
    }
    let count = seen.len();
    // 5 for editing, 11 for moving, 27 of the number pad and its "=", F1 to F24, 10 modifiers.
    assert_eq!(count, 5 + 11 + 27 + 1 + 24 + 10);
    seen.sort_by_key(|d| format!("{d:?}"));
    seen.dedup();
    // Alt and Meta are the same two keys, and a number pad has one comma.
    assert_eq!(seen.len(), count - 3);
}

#[test]
fn sixteen_keys_and_not_one_more() {
    let (desk, mut h) = hand();
    for ch in 'a'..='p' {
        assert_eq!(h.key(sym(ch), true), Hit::Done);
    }
    assert_eq!(h.key(sym('q'), true), Hit::NoSuchKey);
    assert_eq!(h.key(sym('a'), true), Hit::Done, "a repeat");
    assert_eq!(h.held().keys.len(), 16);
    desk.did();
    h.release_all();
    let ups: Vec<Did> = (b'A'..=b'P').rev().map(|c| key(c, false)).collect();
    assert_eq!(desk.did(), ups);
    assert!(h.held().is_empty());
}

#[test]
fn keys_look_at_the_window_in_front() {
    for (meets, hit) in [
        (Meets::Ours, Hit::Ours),
        (Meets::Higher, Hit::Higher),
        (Meets::Resting, Hit::Resting),
        (Meets::Away, Hit::Away),
    ] {
        let (desk, mut h) = hand();
        h.key(n::SHIFT_L, true);
        desk.did();
        desk.desktop().front = Some(meets);
        assert_eq!(h.key(sym('a'), true), hit);
        assert_eq!(h.key(sym('ж'), true), hit);
        assert_eq!(h.key(n::RETURN, true), hit);
        assert!(desk.did().is_empty());
        // Letting go is always allowed.
        assert_eq!(h.key(n::SHIFT_L, false), Hit::Done);
        assert_eq!(desk.did(), [key(0xa0, false)]);
    }
}

#[test]
fn the_pointer_moves_then_looks_then_presses() {
    let (desk, mut h) = hand();
    desk.desktop().windows = vec![
        ((-1000, 100, -900, 200), Meets::Ours),
        ((-900, 100, -800, 200), Meets::Higher),
    ];
    assert_eq!(h.pointer(5, 5, 1), Hit::Ours);
    assert_eq!(h.pointer(105, 5, 0), Hit::Done);
    assert_eq!(h.pointer(105, 5, 4), Hit::Higher);
    assert_eq!(h.pointer(105, 5, 4 | 16), Hit::Higher);
    // Pressed over ours, then dragged out: no press comes later by itself.
    assert_eq!(h.pointer(500, 500, 4), Hit::Done);
    let moves = [
        Did::Move(-995, 105),
        Did::Move(-895, 105),
        Did::Move(-895, 105),
        Did::Move(-895, 105),
        Did::Move(-500, 600),
    ];
    assert_eq!(desk.did(), moves);
    assert!(h.held().is_empty());
    assert_eq!(h.pointer(500, 500, 0), Hit::Done);
    assert_eq!(h.pointer(600, 500, 1), Hit::Done);
    assert_eq!(h.pointer(600, 500, 1 | 8), Hit::Done);
    assert_eq!(h.pointer(600, 500, 1 | 64), Hit::Done);
    // Beyond the edge is the edge.
    assert_eq!(h.pointer(u16::MAX, 800, 0), Hit::Done);
    let expected = [
        Did::Move(-500, 600),
        Did::Move(-400, 600),
        Did::Button(Button::Left, true),
        Did::Move(-400, 600),
        Did::Wheel(0, -1),
        Did::Move(-400, 600),
        Did::Wheel(1, 0),
        Did::Move(-1, 899),
        Did::Button(Button::Left, false),
    ];
    assert_eq!(desk.did(), expected);
    desk.desktop().front = Some(Meets::Away);
    assert_eq!(h.pointer(5, 5, 1), Hit::Away);
    assert!(desk.did().is_empty());
}

/// A file dragged from another program over a window of ours: it must not be dropped there.
#[test]
fn a_button_is_never_let_go_over_our_window() {
    let by_guest = |h: &mut Rules<FakeDesk>| {
        h.pointer(10, 10, 0);
    };
    let by_end = |h: &mut Rules<FakeDesk>| h.release_all();
    for (free, end) in [(true, true), (true, false), (false, true), (false, false)] {
        let (desk, mut h) = hand();
        h.pointer(900, 700, 1);
        let ours = if free {
            (-1000, 100, -500, 900)
        } else {
            (-1000, 100, 0, 900)
        };
        desk.desktop().windows = vec![(ours, Meets::Ours)];
        h.pointer(10, 10, 1);
        assert_eq!(h.held().buttons, 1);
        desk.did();
        if end {
            by_end(&mut h)
        } else {
            by_guest(&mut h)
        }
        let mut did = desk.did();
        if !end {
            assert_eq!(did.remove(0), Did::Move(-990, 110));
        }
        assert_eq!(did[..2], [key(0x1b, true), key(0x1b, false)]);
        let place = if free { (-500, 100) } else { (-1, 100) };
        assert_eq!(did[2], Did::Move(place.0, place.1));
        assert_eq!(did[3..], [Did::Button(Button::Left, false)]);
        assert!(h.held().is_empty());
    }
}

#[test]
fn everything_is_let_go_at_the_end() {
    let (desk, mut h) = hand();
    h.key(n::CONTROL_R, true);
    h.key(n::SUPER_L, true);
    h.pointer(3, 3, 1 | 4);
    let held = h.held();
    assert_eq!((held.keys.len(), held.buttons), (2, 5));
    desk.did();
    drop(h);
    let let_go = [
        Did::Button(Button::Left, false),
        Did::Button(Button::Right, false),
        ext(0x5b, false),
        ext(0xa3, false),
    ];
    assert_eq!(desk.did(), let_go);
    // And from another process, which knows only what was held. It never holds more than a hand can, and the keys
    // that change others, which the helper adds.
    drop(Rules::holding(desk.clone(), monitor(), &held));
    let mut did = desk.did();
    did.sort_by_key(|d| format!("{d:?}"));
    let mut expected = let_go.to_vec();
    expected.sort_by_key(|d| format!("{d:?}"));
    assert_eq!(did, expected);
    let many = Held {
        keys: vec![held.keys[0]; 40],
        buttons: 0xff,
    };
    drop(Rules::holding(desk.clone(), monitor(), &many));
    assert_eq!(desk.did().len(), 16 + 8 + 3);
    drop(Rules::new(desk.clone(), monitor()));
    assert!(desk.did().is_empty());
}

/// The keys go first: Escape with the guest's Ctrl and Shift would open the Task Manager.
#[test]
fn escape_comes_without_the_guests_keys() {
    let (desk, mut h) = hand();
    h.pointer(900, 700, 1);
    h.key(n::SHIFT_L, true);
    h.key(n::CONTROL_L, true);
    desk.desktop().windows = vec![((-1000, 100, 0, 900), Meets::Ours)];
    desk.did();
    h.release_all();
    assert_eq!(
        desk.did()[..3],
        [key(0xa2, false), key(0xa0, false), key(0x1b, true)]
    );
}

/// The system took the watch for the person away: a press ends at once, and no other one begins.
#[test]
fn nothing_stays_down_that_nobody_saw() {
    for seen in [0, 1] {
        let (desk, mut h) = hand();
        desk.desktop().seen = Some(seen);
        assert_eq!(h.key(n::SHIFT_L, true), Hit::Unwatched);
        assert!(h.held().is_empty());
        assert_eq!(desk.did().len(), seen as usize * 2, "down and up");

        desk.desktop().seen = Some(seen);
        assert_eq!(h.pointer(900, 700, 1), Hit::Unwatched);
        assert!(h.held().is_empty());
        let pressed = desk.did().contains(&Did::Button(Button::Left, true));
        assert_eq!(pressed, seen == 1);
        // Seen again, the button the guest holds since then is no new press.
        desk.desktop().seen = None;
        h.pointer(901, 700, 1);
        assert!(h.held().is_empty());
        h.pointer(901, 700, 0);
        h.pointer(901, 700, 1);
        assert_eq!(h.held().buttons, 1);
    }
}
