use std::cell::Cell;
use std::net::IpAddr;
use std::rc::Rc;
use std::time::{Duration, Instant};

use myxterm_keysym::named;
use myxterm_screen::fake::{Did, FakeDesk};
use myxterm_screen::input::{Button, Held, Rules};
use myxterm_screen::keys::Stroke;
use myxterm_screen::person::Person;
use myxterm_screen::{Hit, Monitor};
use myxterm_screen_engine::gate::{
    Dropped, Gate, MAX_CLICKS_PER_SECOND, MAX_KEYS_PER_SECOND, MAX_MOVES_PER_SECOND,
};
use myxterm_screen_engine::limits::{Noes, Whole};

const A: u32 = b'a' as u32;

fn secs(n: f64) -> Duration {
    Duration::from_secs_f64(n)
}

struct Test {
    gate: Gate<Rules<FakeDesk>>,
    desk: FakeDesk,
    built: Rc<Cell<u32>>,
    start: Instant,
}

impl Test {
    fn new() -> Test {
        let start = Instant::now();
        let mut gate = Gate::new(start);
        gate.beat(start);
        Test {
            gate,
            desk: FakeDesk::new(),
            built: Rc::default(),
            start,
        }
    }

    fn at(&self, s: f64) -> Instant {
        self.start + secs(s)
    }

    fn give(&mut self, guest: u64, s: f64) -> bool {
        let (desk, built, now) = (self.desk.clone(), Rc::clone(&self.built), self.at(s));
        self.gate.give(guest, now, || {
            built.set(built.get() + 1);
            let monitor = Monitor {
                id: 1,
                device: "screen 1".into(),
                x: 0,
                y: 0,
                width: 800,
                height: 600,
                first: true,
            };
            Some(Rules::new(desk, monitor))
        })
    }

    fn key(&mut self, guest: u64, down: bool, s: f64) -> Result<Hit, Dropped> {
        let now = self.at(s);
        self.gate.key(guest, A, down, now)
    }

    /// Whether the letter A was let go since the last look at the desk.
    fn let_go(&self) -> bool {
        self.desk
            .did()
            .iter()
            .any(|d| matches!(d, Did::Stroke(Stroke::Key(k, false)) if k.code == b'A'))
    }
}

#[test]
fn no_hand_before_control_and_none_after() {
    let mut t = Test::new();
    assert_eq!(t.key(7, true, 0.1), Err(Dropped::NoControl));
    let now = t.at(0.1);
    assert_eq!(t.gate.pointer(7, (5, 5), 1, now), Err(Dropped::NoControl));
    assert_eq!(t.built.get(), 0, "a hand was built for a guest who looks");

    assert!(t.give(7, 0.2));
    assert_eq!(t.built.get(), 1);
    assert_eq!(t.key(7, true, 0.3), Ok(Hit::Done));
    assert_eq!(t.key(8, true, 0.3), Err(Dropped::NoControl));

    t.desk.did();
    t.gate.take_back();
    assert!(t.let_go());
    assert_eq!(t.key(7, true, 0.4), Err(Dropped::NoControl));
    assert!(t.desk.did().is_empty());
}

#[test]
fn control_moves_from_one_guest_to_another() {
    let mut t = Test::new();
    assert!(t.give(1, 0.0));
    t.key(1, true, 0.1).unwrap();
    t.desk.did();
    assert!(t.give(2, 0.2));
    assert!(t.let_go());
    assert_eq!(t.gate.in_control(), Some(2));
    assert_eq!(t.key(1, true, 0.3), Err(Dropped::NoControl));
    assert!(!t.gate.left(1));
    assert!(t.gate.left(2));
    assert_eq!(t.gate.in_control(), None);
}

#[test]
fn a_silent_guest_holds_nothing() {
    let mut t = Test::new();
    t.give(1, 0.0);
    t.key(1, true, 1.0).unwrap();
    t.desk.did();
    t.gate.beat(t.start + secs(2.0));
    // Meanwhile it is asked twice a second whether the person would be seen.
    assert_eq!(t.gate.next(t.at(2.0)), t.at(2.5));
    t.gate.pass(t.start + secs(3.9));
    assert_eq!(t.gate.next(t.at(3.9)), t.at(4.0));
    assert!(!t.let_go());
    t.gate.pass(t.start + secs(4.0));
    assert!(t.let_go());
    // It keeps control, and what it says next counts.
    assert_eq!(t.key(1, true, 4.1), Ok(Hit::Done));
}

#[test]
fn without_a_word_from_the_app() {
    let mut t = Test::new();
    t.give(1, 0.0);
    t.key(1, true, 4.0).unwrap();
    t.desk.did();
    assert!(!t.gate.pass(t.start + secs(4.9)).end);
    assert!(!t.gate.grey());
    // Also when nobody looked at the clock in between.
    assert_eq!(t.key(1, true, 5.0), Err(Dropped::Grey));
    assert!(t.gate.grey());
    assert!(t.let_go());

    let mut again = Test::new();
    again.give(1, 0.0);
    again.gate.pass(again.start + secs(5.0));
    again.gate.beat(again.start + secs(6.0));
    assert!(!again.gate.grey());
    assert_eq!(again.key(1, true, 6.1), Ok(Hit::Done));

    let passed = t.gate.pass(t.start + secs(15.0));
    assert!(passed.end && passed.lost);
    assert_eq!(t.gate.in_control(), None);
}

#[test]
fn a_locked_screen_takes_control_away_after_a_while() {
    let mut t = Test::new();
    t.give(1, 0.0);
    t.key(1, true, 0.5).unwrap();
    t.desk.did();
    t.gate.away(true, t.start + secs(1.0));
    assert!(t.let_go());
    assert_eq!(t.key(1, true, 1.5), Err(Dropped::Grey));
    for s in [2.0, 4.0, 6.0, 8.0, 10.0] {
        t.gate.beat(t.start + secs(s));
    }
    assert_eq!(t.gate.in_control(), Some(1));
    let passed = t.gate.pass(t.start + secs(11.0));
    assert!(passed.lost && !passed.end);
    t.gate.away(false, t.start + secs(11.5));
    assert_eq!(t.key(1, true, 11.6), Err(Dropped::NoControl));
    // Nor is it given while the picture is grey.
    t.gate.away(true, t.start + secs(12.0));
    assert!(!t.give(1, 12.1));
    assert_eq!(t.built.get(), 1);
}

#[test]
fn a_flood_of_keys() {
    let mut t = Test::new();
    t.give(1, 0.0);
    for _ in 0..MAX_KEYS_PER_SECOND {
        assert_ne!(t.key(1, true, 0.5), Err(Dropped::TooMany));
    }
    assert_eq!(t.key(1, true, 0.9), Err(Dropped::TooMany));
    t.desk.did();
    // Letting go still works, or the key would stay down.
    assert_eq!(t.key(1, false, 0.9), Ok(Hit::Done));
    assert!(t.let_go());
    assert_ne!(t.key(1, true, 1.6), Err(Dropped::TooMany));
}

/// A wheel that never stops, and a mouse that sends more than a hand can move.
#[test]
fn a_flood_of_clicks_and_moves() {
    let mut t = Test::new();
    t.give(1, 0.0);
    let wheel = 8;
    let clicks = |t: &mut Test, n: u32, s: f64| {
        let now = t.at(s);
        (0..n)
            .map(|_| {
                let r = t.gate.pointer(1, (5, 5), wheel, now);
                let _ = t.gate.pointer(1, (5, 5), 0, now);
                r
            })
            .last()
            .unwrap()
    };
    assert_eq!(clicks(&mut t, MAX_CLICKS_PER_SECOND, 0.5), Ok(Hit::Done));
    t.desk.did();
    assert_eq!(clicks(&mut t, 5, 0.6), Err(Dropped::TooMany));
    assert!(!t.desk.did().iter().any(|d| matches!(d, Did::Wheel(..))));
    // A button that was too many isn't pressed later by a mere move.
    let now = t.at(0.7);
    assert_eq!(t.gate.pointer(1, (5, 5), 1, now), Err(Dropped::TooMany));
    let now = t.at(1.8);
    assert_eq!(t.gate.pointer(1, (6, 6), 1, now), Ok(Hit::Done));
    assert!(!t.desk.did().iter().any(|d| matches!(d, Did::Button(..))));
    let _ = t.gate.pointer(1, (6, 6), 0, now);
    let _ = t.gate.pointer(1, (6, 6), 1, now);
    assert!(t.desk.did().contains(&Did::Button(Button::Left, true)));

    for n in 0..MAX_MOVES_PER_SECOND {
        let _ = t.gate.pointer(1, (n as u16 % 800, 7), 1, now);
    }
    assert_eq!(t.gate.pointer(1, (9, 9), 1, now), Err(Dropped::TooMany));
    // Letting go works all the same.
    assert_eq!(t.gate.pointer(1, (9, 9), 0, now), Ok(Hit::Done));
    assert!(t.desk.did().contains(&Did::Button(Button::Left, false)));
}

/// Nobody has looked yet whether the bar is there and our windows are hidden (code review S3).
#[test]
fn grey_until_the_first_word_of_the_app() {
    let mut t = Test::new();
    t.gate = Gate::new(t.start);
    assert!(t.gate.grey() && t.gate.new_yet());
    assert!(!t.give(1, 0.1));
    t.gate.beat(t.start + secs(0.2));
    assert!(!t.gate.grey() && !t.gate.new_yet());
    assert!(t.give(1, 0.3));
}

#[test]
fn the_app_hears_what_is_held() {
    let mut t = Test::new();
    assert_eq!(t.gate.held_news(), None);
    t.give(1, 0.0);
    assert_eq!(t.gate.held_news(), None);
    t.gate
        .key(1, named::SHIFT_L, true, t.start + secs(0.1))
        .unwrap();
    let held = t.gate.held_news().expect("something is down");
    assert_eq!(held.keys.len(), 1);
    assert_eq!(t.gate.held_news(), None);
    t.gate.pointer(1, (9, 9), 1, t.start + secs(0.2)).unwrap();
    assert_eq!(t.gate.held_news().map(|h| h.buttons), Some(1));
    t.desk.did();
    t.gate.take_back();
    assert_eq!(t.gate.held_news(), Some(Held::default()));
    assert!(t.desk.did().contains(&Did::Button(Button::Left, false)));
}

#[test]
fn two_whole_pictures_a_second() {
    let start = Instant::now();
    let mut whole = Whole::default();
    assert_eq!(whole.take(start), Ok(()));
    assert_eq!(whole.take(start + secs(0.4)), Ok(()));
    let wait = whole.take(start + secs(0.5)).unwrap_err();
    assert_eq!(wait, start + secs(1.0));
    assert_eq!(whole.take(wait), Ok(()));
    assert_eq!(whole.take(wait), Err(start + secs(1.4)));
}

#[test]
fn a_no_counts() {
    let ip = |s: &str| s.parse::<IpAddr>().unwrap();
    let mut noes = Noes::default();
    assert!(noes.may_ask(ip("192.0.2.1")));
    noes.no(ip("192.0.2.1"));
    assert!(!noes.may_ask(ip("192.0.2.1")));
    assert!(!noes.may_ask(ip("::ffff:192.0.2.1")));
    assert!(noes.may_ask(ip("192.0.2.2")));
    noes.new_password();
    assert!(noes.may_ask(ip("192.0.2.1")));
    for n in 0..=255 {
        noes.no(IpAddr::from([198, 51, 100, n]));
    }
    assert!(!noes.may_ask(ip("192.0.2.1")));
}

/// Hand test row 1. The person's press let go of everything; what the guest still holds down begins nothing anew.
#[test]
fn the_person_comes_first() {
    let mut t = Test::new();
    assert!(t.give(7, 0.0));
    let at = (5, 5);
    let point = |t: &mut Test, buttons, s: f64| t.gate.pointer(7, at, buttons, t.start + secs(s));
    assert_eq!(point(&mut t, 1, 0.1), Ok(Hit::Done));
    assert_eq!(t.key(7, true, 0.1), Ok(Hit::Done));
    t.desk.did();
    t.desk.desktop().person = Person {
        came: true,
        busy: true,
        ..Person::default()
    };
    // Heard by the wake alone.
    t.gate.pass(t.start + secs(0.2));
    assert!(t.gate.held_news().is_none_or(|h| h.is_empty()));
    for s in [0.3, 0.4] {
        assert_eq!(point(&mut t, 1, s), Err(Dropped::Person));
        assert_eq!(point(&mut t, 1 | 4, s), Err(Dropped::Person));
        assert_eq!(t.key(7, true, s), Err(Dropped::Person));
    }
    assert!(t.desk.did().is_empty(), "the fence let go already");
    t.desk.desktop().person = Person::default();
    assert!(t.gate.in_control() == Some(7), "the guest goes on");
    // Still held since before: no press.
    assert_eq!(point(&mut t, 1 | 4, 1.5), Ok(Hit::Done));
    assert_eq!(t.key(7, true, 1.5), Err(Dropped::Person));
    assert_eq!(t.desk.did(), [Did::Move(5, 5)]);
    assert_eq!(t.key(7, false, 1.6), Ok(Hit::Done));
    assert_eq!(t.key(7, true, 1.6), Ok(Hit::Done));
    assert_eq!(point(&mut t, 0, 1.6), Ok(Hit::Done));
    assert_eq!(point(&mut t, 1, 1.6), Ok(Hit::Done));
    assert!(t.desk.did().contains(&Did::Button(Button::Left, true)));
}

#[test]
fn the_key_takes_back_without_the_app() {
    let mut t = Test::new();
    assert!(t.give(7, 0.0));
    t.key(7, true, 0.1).unwrap();
    t.desk.did();
    t.desk.desktop().person.back = true;
    t.gate.pass(t.start + secs(0.2));
    assert_eq!(t.gate.in_control(), None);
    assert!(t.desk.did().is_empty(), "the fence let go already");
    assert_eq!(t.key(7, true, 0.3), Err(Dropped::NoControl));
}

/// Windows took the watch for the person away while the guest holds a button and does nothing but hold it.
#[test]
fn what_is_held_is_looked_after() {
    let mut t = Test::new();
    assert!(t.give(7, 0.0));
    let now = t.start + secs(0.1);
    t.key(7, true, 0.1).unwrap();
    assert_eq!(t.gate.pointer(7, (5, 5), 1, now), Ok(Hit::Done));
    assert!(t.gate.next(now) <= now + secs(0.5));
    t.gate.pass(now + secs(0.5));
    assert!(t.gate.held_news().is_some_and(|h| h.buttons == 1));
    t.desk.desktop().seen = Some(0);
    t.gate.pass(now + secs(1.0));
    assert!(t.gate.held_news().is_some_and(|h| h.is_empty()));
    assert!(t.desk.did().contains(&Did::Button(Button::Left, false)));
    // The watch is back. The button that is still held is no new press.
    t.desk.desktop().seen = None;
    let again = t.gate.pointer(7, (6, 5), 1, now + secs(1.1));
    assert_eq!(again, Ok(Hit::Done));
    assert_eq!(t.desk.did(), [Did::Move(6, 5)]);
    assert_eq!(t.key(7, true, 1.3), Err(Dropped::Person));
}

/// What the watch couldn't let go of, the hand does.
#[test]
fn nothing_is_forgotten_that_is_still_down() {
    for back in [false, true] {
        let mut t = Test::new();
        assert!(t.give(7, 0.0));
        t.key(7, true, 0.1).unwrap();
        t.desk.did();
        t.desk.desktop().person = Person {
            came: !back,
            back,
            left: true,
            busy: true,
        };
        t.gate.pass(t.start + secs(0.2));
        assert_eq!(t.desk.did().len(), 1, "the key goes up");
    }
}

/// The same when the guest was still meanwhile, and only then moves on with the button down.
#[test]
fn a_button_held_since_before_is_no_press() {
    let mut t = Test::new();
    assert!(t.give(7, 0.0));
    let point = |t: &mut Test, buttons, s: f64| {
        let now = t.start + secs(s);
        assert_eq!(t.gate.pointer(7, (5, 5), buttons, now), Ok(Hit::Done));
        t.desk.did().contains(&Did::Button(Button::Left, true))
    };
    assert!(point(&mut t, 1, 0.1));
    t.desk.desktop().person.came = true;
    t.gate.pass(t.start + secs(0.2));
    assert!(!point(&mut t, 1, 1.5));
    assert!(!point(&mut t, 0, 1.6));
    assert!(point(&mut t, 1, 1.7));
}
