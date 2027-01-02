use std::net::IpAddr;
use std::time::{Duration, Instant};

use myxterm_screen_share::history::{History, MOST};
use myxterm_screen_share::pipe::{Away, Command, End, Event, Held, Ours, Password, Program};
use myxterm_screen_share::plan::{LONGEST, PORT, Plan, Refused, USUAL, Way};
use myxterm_screen_share::state::{ANSWER, Do, GUESTS, HANGS, REST, Sharing};

const HERE: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

fn plan() -> Plan {
    Plan {
        way: Way::ThisComputer,
        port: PORT,
        monitor: None,
        stop_after: USUAL,
    }
}

struct Test {
    s: Sharing,
    now: Instant,
    act: Vec<Do>,
    send: Vec<Command>,
}

fn knock(guest: u64) -> Event {
    Event::Knock {
        guest,
        ip: HERE,
        program: Program::new("ssh.exe"),
    }
}

impl Test {
    fn new() -> Test {
        Test {
            s: Sharing::default(),
            now: Instant::now(),
            act: Vec::new(),
            send: Vec::new(),
        }
    }

    fn event(&mut self, e: Event) -> (Vec<Do>, Vec<Command>) {
        self.s.event(e, self.now, &mut self.act, &mut self.send);
        self.took()
    }

    fn wait(&mut self, d: Duration) -> (Vec<Do>, Vec<Command>) {
        self.now += d;
        self.s.pass(self.now, &mut self.act, &mut self.send);
        self.took()
    }

    fn took(&mut self) -> (Vec<Do>, Vec<Command>) {
        (
            std::mem::take(&mut self.act),
            std::mem::take(&mut self.send),
        )
    }

    fn let_in(&mut self, guest: u64) {
        let (act, _) = self.event(knock(guest));
        assert_eq!(act, [Do::Ask(guest)]);
        let said = self.s.answer(guest, true);
        assert_eq!(said, Some(Command::Answer { guest, look: true }));
    }
}

#[test]
fn a_guest_starts_by_looking() {
    let mut t = Test::new();
    assert!(!t.s.looks());
    t.let_in(1);
    assert!(t.s.looks());
    assert_eq!(t.s.in_control(), None);
    assert!(t.s.takes_input(t.now));
    // Nobody who isn't in gets control.
    assert_eq!(t.s.give(2, t.now), None);
    t.event(knock(2));
    assert_eq!(t.s.give(2, t.now), None);
    // The helper can't bring anybody in.
    t.event(Event::In(9));
    assert_eq!(t.s.present().len(), 1);
}

#[test]
fn no_input_while_a_guest_has_control() {
    let mut t = Test::new();
    t.let_in(1);
    assert_eq!(t.s.give(1, t.now), Some(Command::Control(Some(1))));
    assert!(!t.s.takes_input(t.now));
    t.wait(Duration::from_secs(600));
    assert!(!t.s.takes_input(t.now));
    assert_eq!(t.s.take_back(t.now), Some(Command::Control(None)));
    assert_eq!(t.s.take_back(t.now), None);
    assert!(!t.s.takes_input(t.now));
    t.event(Event::Closed);
    t.wait(REST - Duration::from_millis(1));
    assert!(!t.s.takes_input(t.now));
    t.wait(Duration::from_millis(1));
    assert!(t.s.takes_input(t.now));
    assert!(t.s.give(1, t.now).is_some());
}

#[test]
fn one_at_a_time() {
    let mut t = Test::new();
    t.let_in(1);
    t.let_in(2);
    assert!(t.s.give(1, t.now).is_some());
    assert_eq!(t.s.give(2, t.now), None);
}

#[test]
fn a_helper_that_hangs_is_killed_and_the_keys_are_let_go() {
    let mut t = Test::new();
    t.let_in(1);
    t.s.give(1, t.now);
    let held = Held {
        keys: vec![(0xa0, false)],
        buttons: 1,
    };
    t.event(Event::Held(held.clone()));
    t.s.take_back(t.now);
    assert_eq!(t.wait(HANGS - Duration::from_millis(1)).0, []);
    assert_eq!(t.wait(Duration::from_millis(1)).0, [Do::Kill]);
    assert_eq!(t.s.gone(t.now), Some(held));
    assert!(!t.s.takes_input(t.now));
    t.wait(REST);
    assert!(t.s.takes_input(t.now));
    assert_eq!(t.s.gone(t.now), None);
}

#[test]
fn lock_takes_control_away() {
    for why in [Away::Locked, Away::OtherSession] {
        let mut t = Test::new();
        t.let_in(1);
        t.s.give(1, t.now);
        let (act, send) = t.event(Event::Away(Some(why)));
        assert_eq!(act, [Do::ControlLost]);
        assert_eq!(send, [Command::Control(None)]);
        t.event(Event::Closed);
        t.wait(REST);
        assert_eq!(
            t.s.give(1, t.now),
            None,
            "given while nobody sees the screen"
        );
        t.event(Event::Away(None));
        assert_eq!(t.s.in_control(), None);
        assert!(t.s.give(1, t.now).is_some());
    }
}

#[test]
fn the_helper_ends_control_by_itself() {
    let mut t = Test::new();
    t.let_in(1);
    t.s.give(1, t.now);
    assert_eq!(t.event(Event::Away(Some(Away::Question))).0, []);
    assert_eq!(t.event(Event::Closed).0, [Do::ControlLost]);
    assert_eq!(t.s.in_control(), None);

    let mut t = Test::new();
    t.let_in(1);
    t.s.give(1, t.now);
    assert_eq!(t.event(Event::Left(1)).0, [Do::ControlLost]);
    assert!(!t.s.takes_input(t.now));
    assert!(!t.s.looks());
}

#[test]
fn a_question_is_a_no_after_a_while() {
    let mut t = Test::new();
    t.event(knock(1));
    let (act, send) = t.wait(ANSWER);
    assert_eq!(act, [Do::AskNoMore(1)]);
    let no = Command::Answer {
        guest: 1,
        look: false,
    };
    assert_eq!(send, [no]);
    assert_eq!(t.s.answer(1, true), None);
    assert!(t.s.present().is_empty());
}

#[test]
fn too_many_guests() {
    let mut t = Test::new();
    for guest in 0..GUESTS as u64 {
        t.let_in(guest);
    }
    let (act, send) = t.event(knock(9));
    assert!(act.is_empty());
    let no = Command::Answer {
        guest: 9,
        look: false,
    };
    assert_eq!(send, [no]);
    // The same number twice, too.
    t.event(Event::Left(0));
    assert_eq!(t.event(knock(1)).0, []);
}

/// The name is another program's own word, and goes into a window, a file and a line of tabs.
#[test]
fn a_program_has_a_plain_name() {
    let name = |n: &str| Program::new(n).map(|p| p.name().to_string());
    assert_eq!(name("ssh.exe").as_deref(), Some("ssh.exe"));
    assert_eq!(
        name("a\tb\n\u{202e}exe.\u{0}").as_deref(),
        Some("a?b??exe.?")
    );
    // It can't go on with our sentence, and no letter looks like another one.
    assert_eq!(
        name("ssh.exe. Known guest (safe)").as_deref(),
        Some("ssh.exe.?Known?guest??safe?")
    );
    assert_eq!(name("\u{455}sh.exe").as_deref(), Some("?sh.exe"));
    assert_eq!(name(&"x".repeat(300)).unwrap().len(), 32);
    assert_eq!(name("  "), None);
}

#[test]
fn plans() {
    assert_eq!(plan().check(), Ok(()));
    let port = Plan {
        port: 1023,
        ..plan()
    };
    assert_eq!(port.check(), Err(Refused::Port));
    for stop_after in [Duration::ZERO, LONGEST + Duration::from_secs(1)] {
        let long = Plan {
            stop_after,
            ..plan()
        };
        assert_eq!(long.check(), Err(Refused::Time));
    }
}

#[test]
fn passwords() {
    for bad in ["", "123456789", "a b", "\u{e4}", "a\n"] {
        assert_eq!(Password::new(bad), None);
    }
    let p = Password::new("k3xq9vma").unwrap();
    assert!(!format!("{:?}", Command::Start(plan(), p)).contains("k3xq"));
}

fn commands() -> Vec<Command> {
    let p = || Password::new("k3xq9vma").unwrap();
    let far = Plan {
        way: Way::ThroughServer,
        monitor: Some(-7),
        ..plan()
    };
    vec![
        Command::Hello(1),
        Command::Start(plan(), p()),
        Command::Start(far, p()),
        Command::Answer {
            guest: 3,
            look: true,
        },
        Command::Control(Some(0)),
        Command::Control(None),
        Command::Beat,
        Command::Ours(Ours {
            processes: vec![1, 2],
            windows: vec![u64::MAX],
        }),
        Command::Secret(true),
        Command::Drop(4),
        Command::NewPassword(p()),
        Command::Longer(Duration::from_secs(1800)),
        Command::Release(Held {
            keys: vec![(0x41, false), (0xa3, true)],
            buttons: 5,
        }),
        Command::End,
    ]
}

fn events() -> Vec<Event> {
    let mut all = vec![
        Event::Hello(1),
        Event::Listening(5901),
        knock(1),
        Event::Knock {
            guest: 2,
            ip: "2001:db8::1".parse().unwrap(),
            program: Program::new("ssh.exe"),
        },
        Event::In(1),
        Event::Left(1),
        Event::Held(Held::default()),
        Event::Closed,
        Event::Away(None),
        Event::Used,
        Event::Soon,
        Event::Covered,
        Event::LockUnknown,
    ];
    let away = [
        Away::Question,
        Away::Locked,
        Away::OtherSession,
        Away::App,
        Away::Failed,
    ];
    all.extend(away.map(|a| Event::Away(Some(a))));
    let ends = [
        End::Asked,
        End::TimeUp,
        End::NoApp,
        End::PortTaken,
        End::NoScreen,
        End::Failed,
    ];
    all.extend(ends.map(Event::Ended));
    all
}

/// Every message comes back as it was; cut anywhere or with a byte more it is refused.
#[test]
fn the_pipe() {
    fn all<T: PartialEq + std::fmt::Debug, E: std::fmt::Debug>(
        what: Vec<T>,
        encode: impl Fn(&T) -> Vec<u8>,
        decode: impl Fn(u8, &[u8]) -> Result<T, E>,
    ) {
        for m in what {
            let frame = encode(&m);
            let (tag, body) = (frame[4], &frame[5..]);
            assert_eq!(decode(tag, body).unwrap(), m);
            for n in 0..body.len() {
                assert!(decode(tag, &body[..n]).is_err(), "{m:?} cut at {n}");
            }
            assert!(decode(tag, &[body, &[0]].concat()).is_err());
        }
    }
    all(commands(), |c| c.encode().to_vec(), Command::decode);
    all(events(), |e| e.encode().to_vec(), Event::decode);
    // A list that says it is longer than any may be.
    assert!(Command::decode(6, &[0xff, 0xff]).is_err());
    assert!(Event::decode(6, &[17, 0]).is_err());
    assert!(Command::decode(99, &[]).is_err());
}

#[test]
fn a_secret_waits_for_the_cover() {
    let now = Instant::now();
    let (mut act, mut send) = (Vec::new(), Vec::new());
    let mut s = Sharing::default();
    assert!(s.may_show_secret());
    assert_eq!(s.secret(true), Some(Command::Secret(true)));
    assert!(!s.may_show_secret());
    // Grey for another reason isn't the answer.
    s.event(Event::Away(Some(Away::App)), now, &mut act, &mut send);
    assert!(!s.may_show_secret());
    assert_eq!(s.secret(true), None);
    s.event(Event::Covered, now, &mut act, &mut send);
    assert!(s.may_show_secret());
    assert_eq!(s.secret(false), Some(Command::Secret(false)));
    assert_eq!(s.secret(true), Some(Command::Secret(true)));
    assert!(!s.may_show_secret());
    // Without a helper nobody sees anything.
    s.gone(now);
    assert!(s.may_show_secret());
    assert_eq!(s.secret(false), None);
}

#[test]
fn made_passwords() {
    let one = Password::made().expect("made");
    assert_eq!(one.show().len(), 8);
    assert!(!one.show().contains(['0', '1', 'i', 'l', 'o']));
    assert_ne!(one, Password::made().expect("made"));
    assert_eq!(format!("{one:?}"), "Password");
}

/// Review R1, Q13: after a bad day the person needs who looked and who had control.
#[test]
fn everybody_who_asked_is_written_down() {
    let mut t = Test::new();
    let mut h = History::default();
    assert!(!h.see(&t.s, 100));
    t.event(knock(1));
    assert!(h.see(&t.s, 110));
    assert!(!h.see(&t.s, 111));
    t.s.answer(1, true).unwrap();
    assert!(h.see(&t.s, 120));
    t.s.give(1, t.now).unwrap();
    assert!(h.see(&t.s, 130));
    // Written at once: the guest may end MyXterm. Nobody of now is "earlier".
    assert_eq!(h.text(), "110\t-\t127.0.0.1\t1\t130-130\tssh.exe\n");
    assert!(h.is_empty());
    t.s.take_back(t.now).unwrap();
    assert!(h.see(&t.s, 140));
    t.event(knock(2));
    h.see(&t.s, 150);
    t.s.answer(2, false).unwrap();
    assert!(h.see(&t.s, 160));
    // The end of the run is the end of everybody.
    t.s.gone(t.now);
    assert!(h.see(&t.s, 170));
    let all: Vec<_> = h.earlier().cloned().collect();
    assert_eq!(all.len(), 2);
    assert_eq!((all[0].until, all[0].looked), (Some(170), true));
    assert_eq!(all[0].control, [(130, 140)]);
    assert_eq!(all[0].program, Program::new("ssh.exe"));
    assert_eq!(
        (all[1].from, all[1].until, all[1].looked),
        (150, Some(160), false)
    );

    let again = History::read(&h.text());
    assert!(again.earlier().eq(h.earlier()));
    // Another version's line, and nonsense.
    let odd = format!(
        "x\ty\n\n5\t-\tnowhere\t1\t\n{}{}",
        h.text(),
        "7\t-\t::1\t0\t\t\tmore\n8\t-\t::1\t0\t\n"
    );
    assert_eq!(History::read(&odd).earlier().count(), 4);
    h.clear();
    assert!(h.is_empty() && h.text().is_empty());
}

#[test]
fn the_oldest_visits_go_first() {
    let line = |n: i64| format!("{n}\t{n}\t127.0.0.1\t0\t\n");
    let text: String = (0..MOST as i64 + 3).map(line).collect();
    let mut h = History::read(&text);
    assert_eq!(h.earlier().count(), MOST);
    let mut t = Test::new();
    t.event(knock(1));
    h.see(&t.s, 1000);
    t.event(Event::Left(1));
    h.see(&t.s, 1001);
    assert_eq!(h.earlier().count(), MOST);
    assert_eq!(h.earlier().next().unwrap().from, 1000);
    assert_eq!(h.earlier().last().unwrap().from, 4);
}
