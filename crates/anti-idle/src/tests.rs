use super::*;

const MIN: Duration = Duration::from_secs(60);
const PROMPT: &str = "fw01# ";

fn quiet_for(t0: Instant, d: Duration) -> Now {
    Now {
        now: t0 + d,
        since_write: d,
        since_output: d,
        slept: false,
        screen_locked: false,
    }
}

fn at(before: &str) -> Look<'_> {
    Look {
        before: Some(before),
        after: false,
        modes: false,
        open: true,
        pending: false,
    }
}

fn known(setting: Setting) -> (AntiIdle, Instant) {
    let t0 = Instant::now();
    let mut a = AntiIdle::new(setting, false, t0);
    for _ in 0..LINES {
        a.line(Line::Behind(PROMPT));
    }
    assert_eq!(a.prompt(), Some(PROMPT));
    (a, t0)
}

/// A1: an answered question is not a prompt.
#[test]
fn a_question_that_was_answered_is_no_prompt() {
    let t0 = Instant::now();
    let mut a = AntiIdle::new(Setting::default(), false, t0);
    a.line(Line::Behind(PROMPT));
    a.line(Line::Behind("Proceed? [y/N] "));
    assert_eq!(a.prompt(), None);
    assert_eq!(
        a.look(quiet_for(t0, 4 * MIN), at("Proceed? [y/N] ")),
        Do::Wait(4 * MIN)
    );
    assert_eq!(a.not(), Some(Not::NoPrompt));
    a.line(Line::Behind(PROMPT));
    a.line(Line::Behind(PROMPT));
    assert_eq!(a.prompt(), None, "two lines are not enough");
    a.line(Line::Behind(PROMPT));
    assert_eq!(a.prompt(), Some(PROMPT));
    // One line somewhere else forgets it.
    a.line(Line::Behind("Destination filename [startup-config]? "));
    assert_eq!(a.prompt(), None);
}

/// A2: vim's `:w`, `cat > file` and a question for a secret.
#[test]
fn an_empty_prompt_never_counts() {
    let mut a = AntiIdle::new(Setting::default(), false, Instant::now());
    for _ in 0..9 {
        a.line(Line::Behind(""));
        a.line(Line::Behind("  "));
    }
    assert_eq!(a.prompt(), None);
    let (mut a, _) = known(Setting::default());
    a.line(Line::Unread);
    assert_eq!(a.prompt(), None);
    let long = "x".repeat(MAX_PROMPT + 1);
    for _ in 0..9 {
        a.line(Line::Behind(&long));
    }
    assert_eq!(a.prompt(), None);
}

/// A line that was completed with Tab, or an empty Enter, neither helps nor hurts at the same prompt.
#[test]
fn a_line_not_followed_key_by_key() {
    let (mut a, _) = known(Setting::default());
    a.line(Line::Whole("fw01# show run"));
    a.line(Line::Whole(PROMPT));
    assert_eq!(a.prompt(), Some(PROMPT));
    a.line(Line::Whole("Destination filename [startup-config]? "));
    assert_eq!(a.prompt(), None);
    for _ in 0..9 {
        a.line(Line::Whole("anything"));
    }
    assert_eq!(a.prompt(), None, "nothing is learned from such lines");
}

#[test]
fn a_prompt_with_a_clock_is_named_as_such() {
    let mut a = AntiIdle::new(Setting::default(), false, Instant::now());
    for i in 0..4 {
        a.line(Line::Behind(&format!("12:0{i} fw01# ")));
    }
    assert_eq!(a.not(), Some(Not::PromptChanges));
}

#[test]
fn keys_go_at_the_known_prompt_only_and_after_the_quiet() {
    let (mut a, t0) = known(Setting::default());
    assert_eq!(a.look(quiet_for(t0, MIN), at(PROMPT)), Do::Wait(3 * MIN));
    let due = quiet_for(t0, 4 * MIN);
    let no = [
        Look {
            before: None,
            ..at("")
        },
        Look {
            after: true,
            ..at(PROMPT)
        },
        Look {
            modes: true,
            ..at(PROMPT)
        },
        Look {
            open: false,
            ..at(PROMPT)
        },
        Look {
            pending: true,
            ..at(PROMPT)
        },
        at(""),
        at("--More--"),
        at("fw01# rel"),
        at("fw01#"),
    ];
    for look in no {
        assert_eq!(a.look(due, look), Do::Wait(4 * MIN), "{look:?}");
        assert_eq!(a.not(), Some(Not::NotAtPrompt));
    }
    assert_eq!(a.pressed(), 0);
    assert_eq!(a.look(due, at(PROMPT)), Do::Press(Keys::SpaceBackspace));
    assert_eq!((a.pressed(), a.not()), (1, None));
    assert_eq!(
        a.look(quiet_for(t0, 4 * MIN + SETTLE), at(PROMPT)),
        Do::Wait(4 * MIN - SETTLE)
    );
}

/// A4 and question 3: a device that shows `^H` keeps the space.
#[test]
fn a_line_that_is_not_the_prompt_again_ends_it() {
    for left in ["fw01#  ^H", "Proceed? [y/N] ", ""] {
        let (mut a, t0) = known(Setting::default());
        let due = quiet_for(t0, 4 * MIN);
        assert!(matches!(a.look(due, at(PROMPT)), Do::Press(_)));
        assert_eq!(a.look(due, at(left)), Do::Stop(End::LineChanged));
        // For this connection, whatever comes.
        for _ in 0..LINES {
            a.line(Line::Behind(PROMPT));
        }
        assert_eq!(a.look(due, at(PROMPT)), Do::Stop(End::LineChanged));
        assert_eq!((a.prompt(), a.not()), (None, None));
    }
}

/// The review's answer 3: before the first Enter the harmless pair must have come back clean. Enter follows it at once: the
/// device doesn't count the pair, so its own time would be over before the next turn.
#[test]
fn enter_waits_for_a_space_that_was_harmless() {
    let enter = Setting {
        keys: Keys::Enter,
        ..Setting::default()
    };
    let (mut a, t0) = known(enter);
    let due = quiet_for(t0, 4 * MIN);
    let after = Now {
        now: t0 + 4 * MIN + SETTLE,
        ..quiet_for(t0, SETTLE)
    };
    assert_eq!(a.look(due, at(PROMPT)), Do::Press(Keys::SpaceBackspace));
    assert_eq!(a.look(after, at(PROMPT)), Do::Press(Keys::Enter));
    assert!(matches!(a.look(after, at(PROMPT)), Do::Wait(_)));
    assert_eq!(a.look(due, at(PROMPT)), Do::Press(Keys::Enter));

    // Something of the person's came up in between, or the space did something.
    for (look, then) in [
        (
            Look {
                pending: true,
                ..at(PROMPT)
            },
            Do::Wait(4 * MIN - SETTLE),
        ),
        (at("fw01#  ^H"), Do::Stop(End::LineChanged)),
    ] {
        let (mut a, _) = known(enter);
        assert_eq!(a.look(due, at(PROMPT)), Do::Press(Keys::SpaceBackspace));
        assert_eq!(a.look(after, look), then);
    }
}

/// R2 S4: a serial line doesn't end when the cable is moved. Each Enter has a space before it that something answered.
#[test]
fn on_a_serial_line_every_enter_is_proven() {
    let t0 = Instant::now();
    let mut a = AntiIdle::new(
        Setting {
            keys: Keys::Enter,
            ..Setting::default()
        },
        true,
        t0,
    );
    for _ in 0..LINES {
        a.line(Line::Behind(PROMPT));
    }
    let due = quiet_for(t0, 4 * MIN);
    let echoed = quiet_for(t0, SETTLE);
    for _ in 0..3 {
        assert_eq!(a.look(due, at(PROMPT)), Do::Press(Keys::SpaceBackspace));
        assert_eq!(a.look(echoed, at(PROMPT)), Do::Press(Keys::Enter));
        assert!(matches!(a.look(echoed, at(PROMPT)), Do::Wait(_)));
    }
    // Nothing came back: the old prompt still stands on the screen, but nobody is there who wrote it.
    assert_eq!(a.look(due, at(PROMPT)), Do::Press(Keys::SpaceBackspace));
    let silent = Now {
        since_output: 4 * MIN,
        ..echoed
    };
    assert!(matches!(a.look(silent, at(PROMPT)), Do::Wait(_)));
    assert_eq!((a.prompt(), a.not()), (None, Some(Not::NoPrompt)));
    assert!(matches!(a.look(due, at(PROMPT)), Do::Wait(_)));
}

/// A6, A13: its own keys don't keep it alive, only the person's.
#[test]
fn it_ends_when_nobody_was_there() {
    let (mut a, t0) = known(Setting::default());
    let mut d = Duration::ZERO;
    let mut pressed = 0;
    loop {
        d += 4 * MIN;
        let now = Now {
            since_write: 4 * MIN,
            since_output: 4 * MIN,
            ..quiet_for(t0, d)
        };
        match a.look(now, at(PROMPT)) {
            Do::Press(_) => {
                pressed += 1;
                assert!(matches!(a.look(now, at(PROMPT)), Do::Wait(_)));
            }
            Do::Stop(why) => {
                assert_eq!((why, d), (End::Nobody, 120 * MIN));
                break;
            }
            Do::Wait(w) => panic!("{w:?}"),
        }
    }
    assert_eq!(pressed, 29);
    let (mut a, t0) = known(Setting::default());
    a.person(t0 + 60 * MIN);
    let later = quiet_for(t0, 170 * MIN);
    assert!(matches!(a.look(later, at(PROMPT)), Do::Press(_)));
}

#[test]
fn sleep_and_a_locked_screen_end_it() {
    for (slept, screen_locked, why) in [(true, false, End::Slept), (false, true, End::ScreenLocked)]
    {
        let (mut a, t0) = known(Setting::default());
        let now = Now {
            slept,
            screen_locked,
            ..quiet_for(t0, 4 * MIN)
        };
        assert_eq!(a.look(now, at(PROMPT)), Do::Stop(why));
        assert_eq!(a.end(), Some(why));
        // R2 S1: in the two seconds after a press, too.
        let (mut a, _) = known(Setting::default());
        let due = quiet_for(t0, 4 * MIN);
        assert!(matches!(a.look(due, at(PROMPT)), Do::Press(_)));
        assert_eq!(a.look(now, at(PROMPT)), Do::Stop(why));
    }
    let s = Duration::from_secs;
    assert!(!super::slept(s(3), s(243), s(241)));
    assert!(
        super::slept(s(0), s(3600), s(240)),
        "the timer waited with the clock"
    );
    assert!(super::slept(s(3600), s(3840), s(3840)), "the clock ran on");
}

/// A11: a switch on a serial line that restarted by itself.
#[test]
fn a_serial_line_that_spoke_by_itself_has_no_prompt() {
    let t0 = Instant::now();
    for (serial, prompt) in [(true, None), (false, Some(PROMPT))] {
        let mut a = AntiIdle::new(Setting::default(), serial, t0);
        for _ in 0..LINES {
            a.line(Line::Behind(PROMPT));
        }
        let now = Now {
            since_output: 5 * MIN,
            ..quiet_for(t0, 9 * MIN)
        };
        let _ = a.look(now, at(PROMPT));
        assert_eq!(a.prompt(), prompt);
    }
}

/// A8: a policy only takes away.
#[test]
fn a_policy_only_tightens() {
    let enter = Setting {
        keys: Keys::Enter,
        hours: 8,
        ..Setting::default()
    };
    let p = Policy::current();
    assert_eq!(
        p.tighten(enter, true),
        Some(enter),
        "there is no policy file yet"
    );
    assert_eq!(Policy { forbid: true, ..p }.tighten(enter, false), None);
    let prod = Policy {
        forbid_prod: true,
        ..p
    };
    assert_eq!(
        (prod.tighten(enter, true), prod.tighten(enter, false)),
        (None, Some(enter))
    );
    let no_enter = Policy {
        forbid_enter: true,
        ..p
    };
    assert_eq!(
        no_enter.tighten(enter, false),
        None,
        "not a space instead: that was not asked for"
    );
    let cap = Policy {
        max_hours: Some(3),
        ..p
    };
    assert_eq!(cap.tighten(enter, false).map(|s| s.hours), Some(3));
    assert_eq!(
        cap.tighten(Setting::default(), false).map(|s| s.hours),
        Some(2)
    );
    assert_eq!(p.tighten(Setting { hours: 3, ..enter }, false), None);
    assert_eq!(
        p.tighten(
            Setting {
                minutes: 0,
                ..enter
            },
            false
        ),
        None
    );
}

#[test]
fn a_prompt_is_in_no_debug_text() {
    let (a, _) = known(Setting::default());
    assert!(!format!("{a:?}").contains("fw01"));
}

#[test]
fn what_is_written_down() {
    #[derive(serde::Serialize, serde::Deserialize)]
    struct File {
        s: Setting,
    }
    let s = Setting {
        keys: Keys::Enter,
        ..Setting::default()
    };
    let text = toml::to_string(&File { s }).unwrap();
    assert_eq!(text, "[s]\nminutes = 4\nhours = 2\nkeys = \"enter\"\n");
    assert_eq!(toml::from_str::<File>(&text).unwrap().s, s);
    assert!(toml::from_str::<File>("[s]\nfree_text = \"reload\"\n").is_err());
}
