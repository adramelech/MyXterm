//! Tests of `multi_input.rs` (kept apart so `tests/mi_mirror_alloc.rs` compiles that file without them).

use crate::multi_input::*;
use smallvec::SmallVec;
use std::time::{Duration, Instant};

/// A member that is in, made the only way the app can: by Start, for an unguarded live pane.
fn in_() -> Member {
    at_start(Guard::None, Live::Yes)
}

fn out(w: Why) -> Member {
    Member::out(w)
}

const LIVES: [Live; 4] = [Live::Yes, Live::Ended, Live::SigningIn, Live::Locked];
const GUARDS: [Guard; 3] = [Guard::None, Guard::Prod, Guard::Admin];
const WHYS: [Why; 9] = [
    Why::Prod,
    Why::Admin,
    Why::You,
    Why::Joined,
    Why::New,
    Why::Container,
    Why::SigningIn,
    Why::Ended,
    Why::Locked,
];

fn members() -> Vec<Member> {
    let mut v = vec![in_()];
    v.extend(WHYS.iter().map(|w| out(*w)));
    v
}

#[test]
fn a_pane_receives_only_when_on_and_in() {
    for b in [Broadcast::Off, Broadcast::Ready, Broadcast::On] {
        for m in members() {
            assert_eq!(
                receives(b, m),
                b == Broadcast::On && m == in_(),
                "{b:?} {m:?}"
            );
        }
    }
}

#[test]
fn start_takes_only_unguarded_live_panes() {
    for g in GUARDS {
        for l in LIVES {
            let m = at_start(g, l);
            assert_eq!(m.is_in(), g == Guard::None && l == Live::Yes, "{g:?} {l:?}");
        }
    }
    assert_eq!(
        at_start(Guard::Prod, Live::Ended),
        out(Why::Prod),
        "the guard is named first"
    );
    assert_eq!(at_start(Guard::Admin, Live::Yes), out(Why::Admin));
    assert_eq!(at_start(Guard::None, Live::SigningIn), out(Why::SigningIn));
    assert_eq!(at_start(Guard::None, Live::Locked), out(Why::Locked));
}

/// M1: no background event (a guard change, liveness coming back, a reconnect) ever makes a member that is out
/// come in, whatever the guard was, is, and whatever the pane's liveness.
#[test]
fn no_background_event_adds_a_receiver() {
    for m in members() {
        for was in GUARDS {
            for now in GUARDS {
                for l in LIVES {
                    let after = demoted(m, was, now, l);
                    if !m.is_in() {
                        assert_eq!(after, m, "{m:?} {was:?}->{now:?} {l:?}: unchanged");
                    }
                    assert!(
                        !after.is_in() || m.is_in(),
                        "{m:?} {was:?}->{now:?} {l:?} came in"
                    );
                }
            }
        }
    }
}

#[test]
fn a_member_goes_out_when_it_becomes_guarded_or_loses_liveness() {
    assert_eq!(
        demoted(in_(), Guard::None, Guard::Prod, Live::Yes),
        out(Why::Prod)
    );
    assert_eq!(
        demoted(in_(), Guard::None, Guard::Admin, Live::Yes),
        out(Why::Admin)
    );
    assert_eq!(
        demoted(in_(), Guard::Admin, Guard::Prod, Live::Yes),
        out(Why::Prod),
        "class changed"
    );
    // An included PROD pane stays in while it stays PROD; untagged it stays in, re-tagged it goes out.
    assert_eq!(demoted(in_(), Guard::Prod, Guard::Prod, Live::Yes), in_());
    assert_eq!(demoted(in_(), Guard::Prod, Guard::None, Live::Yes), in_());
    assert_eq!(
        demoted(in_(), Guard::None, Guard::None, Live::Ended),
        out(Why::Ended)
    );
    assert_eq!(
        demoted(in_(), Guard::None, Guard::None, Live::SigningIn),
        out(Why::SigningIn)
    );
    assert_eq!(
        demoted(in_(), Guard::None, Guard::None, Live::Locked),
        out(Why::Locked)
    );
    // A guard that goes away doesn't bring a PROD pane in: one act still does.
    assert_eq!(
        demoted(out(Why::Prod), Guard::Prod, Guard::None, Live::Yes),
        out(Why::Prod)
    );
}

#[test]
fn include_all_takes_in_only_panes_out_for_their_class() {
    for m in members() {
        for l in LIVES {
            let after = included_all(m, l);
            let class = matches!(m.why(), Some(Why::Prod | Why::Admin));
            if class {
                assert_eq!(after, included(m, l), "{m:?} {l:?}");
            } else {
                assert_eq!(after, m, "{m:?} {l:?}: never touched");
            }
        }
    }
    assert_eq!(included(out(Why::New), Live::Yes), in_());
    assert_eq!(
        included(out(Why::Prod), Live::Locked),
        out(Why::Prod),
        "a pane that can't take input stays out as it was: Include all still offers it"
    );
}

#[test]
fn the_mirror_goes_to_other_members_only_from_a_member() {
    let ms = [in_(), out(Why::Prod), in_(), out(Why::You), in_()];
    assert_eq!(&receivers(Broadcast::On, 0, ms)[..], &[2, 4]);
    assert_eq!(&receivers(Broadcast::On, 2, ms)[..], &[0, 4]);
    assert!(
        receivers(Broadcast::On, 1, ms).is_empty(),
        "an excluded source stays local"
    );
    assert!(receivers(Broadcast::Off, 0, ms).is_empty());
    assert!(
        receivers(Broadcast::Ready, 0, ms).is_empty(),
        "Ready mirrors nothing"
    );
    assert!(
        !receivers(Broadcast::On, 0, [in_(); MAX]).spilled(),
        "nine panes stay inline"
    );
}

fn arm(at: Instant) -> Arm {
    Arm {
        tab: 7,
        target: Target::AllGuarded,
        facts: facts(),
        focused: 1,
        at,
    }
}

fn facts() -> SmallVec<[Fact; MAX]> {
    SmallVec::from_slice(&[
        Fact {
            id: 1,
            member: in_(),
            guard: Guard::None,
        },
        Fact {
            id: 2,
            member: out(Why::Prod),
            guard: Guard::Prod,
        },
    ])
}

const LATER: Duration = Duration::from_millis(600);

#[test]
fn a_confirm_in_the_first_500_ms_is_ignored() {
    let t0 = Instant::now();
    let a = arm(t0);
    let f = facts();
    for ms in [0, 1, 250, 499] {
        let now = t0 + Duration::from_millis(ms);
        assert_eq!(
            confirm(&a, 7, Target::AllGuarded, &f, 1, now, Press::CLICK),
            Confirm::Ignore,
            "{ms} ms"
        );
    }
    for ms in [500, 600, 9_999, 10_000] {
        let now = t0 + Duration::from_millis(ms);
        assert_eq!(
            confirm(&a, 7, Target::AllGuarded, &f, 1, now, Press::CLICK),
            Confirm::Accept,
            "{ms} ms"
        );
    }
}

#[test]
fn a_double_click_or_a_held_key_never_confirms() {
    let t0 = Instant::now();
    let a = arm(t0);
    let f = facts();
    for clicks in [2, 3] {
        let press = Press {
            clicks,
            repeat: false,
        };
        assert_eq!(
            confirm(&a, 7, Target::AllGuarded, &f, 1, t0 + LATER, press),
            Confirm::Ignore
        );
        assert!(!press.single(), "a multi-click doesn't arm either");
    }
    let held = Press {
        clicks: 1,
        repeat: true,
    };
    assert_eq!(
        confirm(&a, 7, Target::AllGuarded, &f, 1, t0 + LATER, held),
        Confirm::Ignore
    );
    assert!(!held.single());
}

#[test]
fn an_arm_expires_after_ten_seconds() {
    let t0 = Instant::now();
    let a = arm(t0);
    let f = facts();
    let late = t0 + ARM_MAX + Duration::from_millis(1);
    assert_eq!(
        confirm(&a, 7, Target::AllGuarded, &f, 1, late, Press::CLICK),
        Confirm::Cancel
    );
    assert!(arm_stands(&a, 7, &f, 1, t0 + ARM_MAX));
    assert!(!arm_stands(&a, 7, &f, 1, late));
}

/// The cross-tab bug: an arm made in one tab never confirms in another.
#[test]
fn an_arm_is_for_its_own_tab_and_target_only() {
    let t0 = Instant::now();
    let a = arm(t0);
    let f = facts();
    let now = t0 + LATER;
    assert_eq!(
        confirm(&a, 8, Target::AllGuarded, &f, 1, now, Press::CLICK),
        Confirm::Cancel,
        "another tab"
    );
    assert_eq!(
        confirm(&a, 7, Target::Pane(2), &f, 1, now, Press::CLICK),
        Confirm::Cancel,
        "another target"
    );
    assert_eq!(
        confirm(&a, 7, Target::AllGuarded, &f, 2, now, Press::CLICK),
        Confirm::Cancel,
        "focus moved"
    );
    assert!(!arm_stands(&a, 8, &f, 1, now));
}

#[test]
fn any_change_to_the_tab_s_panes_cancels_the_arm() {
    let t0 = Instant::now();
    let a = arm(t0);
    let now = t0 + LATER;
    let mut changed = facts();
    changed[1].guard = Guard::Admin;
    let mut excluded = facts();
    excluded[0].member = out(Why::You);
    let mut added = facts();
    added.push(Fact {
        id: 3,
        member: out(Why::New),
        guard: Guard::Prod,
    });
    let mut removed = facts();
    removed.pop();
    for f in [changed, excluded, added, removed] {
        assert_eq!(
            confirm(&a, 7, Target::AllGuarded, &f, 1, now, Press::CLICK),
            Confirm::Cancel,
            "{f:?}"
        );
    }
}

#[test]
fn multi_input_ends_below_two_panes() {
    assert_eq!(after_leave(1, Broadcast::On), Broadcast::Off);
    assert_eq!(after_leave(0, Broadcast::Ready), Broadcast::Off);
    assert_eq!(after_leave(2, Broadcast::On), Broadcast::On);
    assert_eq!(after_leave(3, Broadcast::Off), Broadcast::Off);
}

/// The source-structure half of M1: outside this module nothing can make a member that is in (the state is
/// private), and inside it only the three writers do.
#[test]
fn only_the_three_writers_make_a_member_in() {
    let src = include_str!("multi_input.rs");
    let mut writers = Vec::new();
    let mut current = "";
    for line in src.lines() {
        if let Some(rest) = line.strip_prefix("pub(crate) fn ") {
            current = rest.split('(').next().unwrap_or("");
        }
        if line.contains("Member(State::In)") {
            writers.push(current);
        }
    }
    assert_eq!(
        writers,
        ["at_start", "included"],
        "Member(State::In) is made only here"
    );
    assert!(
        body(src, "included_all").contains("included(m, live)"),
        "Include all goes through included"
    );
}

fn body<'a>(src: &'a str, name: &str) -> &'a str {
    let at = src.find(&format!("fn {name}(")).expect("fn");
    let end = src[at..].find("\n}\n").expect("end");
    &src[at..at + end]
}

/// PR A2: the identity-strip control shows only while multi-input is on, says receiving only for a member that can
/// take input, and names the first reason otherwise (membership before liveness); an arm shows only on a pane that
/// is out.
#[test]
fn the_pane_control_says_what_the_pane_gets() {
    let out = Member::out;
    assert_eq!(
        shown(Broadcast::Off, in_(), Live::Yes, Guard::None, false),
        None
    );
    let s = shown(Broadcast::On, in_(), Live::Yes, Guard::Prod, true).expect("on");
    assert!(s.receiving && s.why.is_none() && !s.armed, "{s:?}");
    // Demoted while signing in, signed in since: out, with no stale reason.
    let s = shown(
        Broadcast::On,
        Member::out(Why::SigningIn),
        Live::Yes,
        Guard::None,
        false,
    )
    .expect("on");
    assert_eq!((s.member, s.receiving, s.why), (false, false, None));
    let s = shown(Broadcast::On, in_(), Live::SigningIn, Guard::None, false).expect("on");
    assert_eq!(
        (s.member, s.receiving, s.why),
        (true, false, Some(Why::SigningIn))
    );
    let s = shown(
        Broadcast::On,
        out(Why::Prod),
        Live::Ended,
        Guard::Prod,
        true,
    )
    .expect("on");
    assert_eq!(
        (s.member, s.receiving, s.why, s.armed),
        (false, false, Some(Why::Prod), true)
    );
    let s = shown(Broadcast::On, out(Why::You), Live::Yes, Guard::None, false).expect("on");
    assert_eq!((s.receiving, s.why), (false, Some(Why::You)));
}
