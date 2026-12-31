//! The lock in the real windows (APP-110): what is drawn, what a key does, what the system's answer does. The system is
//! a made-up one; the real one asks a person.

use super::super::close_guard_ui_tests::live_tab;
use super::super::hosts_ui_tests::{in_profile, open};
use super::super::settings_page::TEST_POLICY;
use super::super::sidebar_monitor::tests::click;
use super::*;
use gpui::{TestAppContext, VisualTestContext};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const CHILD: &str = "workspace::app_lock::tests::";
const MIN: Duration = Duration::from_secs(60);

struct Fake {
    way: Mutex<Result<Way, NoWay>>,
    answer: Mutex<Answer>,
    asked: AtomicUsize,
}

impl System for Fake {
    fn way(&self) -> Result<Way, NoWay> {
        self.way.lock().expect("way").clone()
    }
    fn ask(&self, _: &str, _: Option<isize>) -> Answer {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.answer.lock().expect("answer").clone()
    }
    fn idle(&self) -> Option<Duration> {
        None
    }
}

fn system(
    ws: &Entity<Workspace>,
    way: Result<Way, NoWay>,
    cx: &mut VisualTestContext,
) -> Arc<Fake> {
    let fake = Arc::new(Fake {
        way: Mutex::new(way),
        answer: Mutex::new(Answer::Yes),
        asked: AtomicUsize::new(0),
    });
    let system = fake.clone();
    ws.update(cx, |ws, _| ws.lock.system = system);
    fake
}

fn lock(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update_in(cx, |ws, w, cx| ws.lock_now(w, cx));
    cx.run_until_parked();
}

fn is_locked(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    let core = ws.read_with(cx, |ws, _| ws.is_locked());
    assert_eq!(core, locked(), "the flag for the others says the same");
    core
}

fn asked(f: &Fake) -> usize {
    f.asked.load(Ordering::SeqCst)
}

fn say(f: &Fake, a: Answer) {
    *f.answer.lock().expect("answer") = a;
}

fn drawn(id: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(id).is_some()
}

#[test]
fn a_locked_window_draws_nothing_and_takes_no_key() {
    in_profile(&format!("{CHILD}locked_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_locked_window_draws_nothing_and_takes_no_key"]
fn locked_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    let os = system(&ws, Ok(Way::MacOwner), cx);
    ws.update_in(cx, |ws, w, cx| {
        let key = live_tab(ws, "secret-host", Some("prod"), cx);
        ws.activate(ws.tab_index(key).expect("tab"), w, cx);
    });
    cx.run_until_parked();
    let tabs = ws.read_with(cx, |ws, _| ws.tabs.len());
    assert!(drawn("tab-pill-0", cx), "the strip is there");
    let had = cx
        .update(|w, cx| w.focused(cx))
        .expect("the terminal has the keyboard");

    lock(&ws, cx);
    assert!(is_locked(&ws, cx));
    assert!(
        drawn("app-lock", cx) && !drawn("tab-pill-0", cx),
        "only the card"
    );
    assert_eq!(asked(&os), 0, "locking asks nobody here");

    // Commands and typing go nowhere; the palette, a new tab and Quit don't work.
    cx.simulate_input("rm -rf");
    for k in [
        "cmd-k",
        "ctrl-shift-k",
        "cmd-t",
        "ctrl-shift-t",
        "cmd-w",
        "ctrl-shift-w",
        "escape",
    ] {
        cx.simulate_keystrokes(k);
    }
    cx.dispatch_action(Quit);
    cx.dispatch_action(OpenPalette);
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.tabs.len(), tabs);
        assert!(ws.palette.is_none() && ws.pending_close.is_none());
    });
    assert!(is_locked(&ws, cx));
    // The window's own close button.
    let closes = ws.update_in(cx, |ws, w, cx| ws.request_quit(w, cx));
    assert!(!closes, "a passer-by can't end the connections");
    ws.read_with(cx, |ws, _| {
        assert!(
            ws.pending_close.is_none() && !ws.pending_quit,
            "nor is anything asked behind the card"
        )
    });

    // No, then nothing, then yes.
    for (a, open) in [
        (Answer::No, false),
        (Answer::Cancelled, false),
        (Answer::Yes, true),
    ] {
        say(&os, a);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(!is_locked(&ws, cx), open);
    }
    assert_eq!(asked(&os), 3);
    assert!(drawn("tab-pill-0", cx) && !drawn("app-lock", cx));
    assert_eq!(
        cx.update(|w, cx| w.focused(cx)),
        Some(had),
        "the keyboard is back"
    );
}

#[test]
fn a_detached_window_is_covered_and_has_no_telling_title() {
    in_profile(&format!("{CHILD}detached_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_detached_window_is_covered_and_has_no_telling_title"]
fn detached_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    system(&ws, Ok(Way::MacOwner), cx);
    ws.update_in(cx, |ws, w, cx| {
        for name in ["secret-one", "secret-two"] {
            live_tab(ws, name, Some("prod"), cx);
        }
        let last = ws.tabs.len() - 1;
        ws.move_tab_to_new_window(last, w, cx);
    });
    cx.run_until_parked();
    let title = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| ws.strips.last().expect("a strip").title.clone())
    };
    assert!(title(cx).contains("secret-two"), "{}", title(cx));
    lock(&ws, cx);
    assert!(is_locked(&ws, cx));
    assert_eq!(title(cx), "MyXterm");
    let handle = ws.read_with(cx, |ws, _| {
        ws.strips.last().and_then(|s| s.handle).expect("its window")
    });
    let mut there = VisualTestContext::from_window(handle, cx);
    there.run_until_parked();
    assert!(there.debug_bounds("app-lock").is_some(), "the card");
    // Opened from there, too, and then every window is.
    there.simulate_keystrokes("enter");
    there.run_until_parked();
    assert!(!is_locked(&ws, cx));
    assert!(title(cx).contains("secret-two"));
}

#[test]
fn it_locks_only_if_it_can_be_unlocked() {
    in_profile(&format!("{CHILD}no_way_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by it_locks_only_if_it_can_be_unlocked"]
fn no_way_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    let os = system(&ws, Err(NoWay::NoAction), cx);
    let minutes = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.lock.minutes);
    lock(&ws, cx);
    assert!(!is_locked(&ws, cx));
    ws.update_in(cx, |ws, w, cx| {
        assert!(ws.banner.take().is_some(), "it says why");
        ws.lock_choose(5, w, cx);
    });
    cx.run_until_parked();
    assert_eq!(minutes(cx), 0, "can't be turned on");
    assert!(ws.read_with(cx, |ws, _| ws.lock.trouble.is_some()));

    // polkit is there, but nothing on this desktop asks: known only after trying.
    *os.way.lock().expect("way") = Ok(Way::Polkit);
    say(&os, Answer::NoWay("no agent".into()));
    ws.update_in(cx, |ws, w, cx| ws.lock_choose(5, w, cx));
    cx.run_until_parked();
    assert_eq!((minutes(cx), asked(&os)), (0, 1));
    lock(&ws, cx);
    assert!(!is_locked(&ws, cx), "nor by hand");
    say(&os, Answer::Yes);
    ws.update_in(cx, |ws, w, cx| ws.lock_choose(5, w, cx));
    cx.run_until_parked();
    assert_eq!((minutes(cx), asked(&os)), (5, 3));
    lock(&ws, cx);
    assert!(is_locked(&ws, cx));
    assert_eq!(asked(&os), 3, "once shown is enough");

    // The way is gone while it is locked: quitting is offered, and takes two presses.
    assert!(!drawn("app-lock-quit", cx));
    say(&os, Answer::NoWay("gone".into()));
    click("app-lock-open", cx);
    assert!(is_locked(&ws, cx));
    let quits = || super::super::quit_tests::QUITS.load(Ordering::SeqCst);
    let before = quits();
    click("app-lock-quit", cx);
    assert_eq!(quits(), before, "asked once more");
    click("app-lock-quit", cx);
    assert_eq!(quits(), before + 1);
}

#[test]
fn it_locks_after_the_time_without_input() {
    in_profile(&format!("{CHILD}idle_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by it_locks_after_the_time_without_input"]
fn idle_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    system(&ws, Ok(Way::WindowsHello), cx);
    let pass = |t: Duration, cx: &mut VisualTestContext| {
        cx.executor().advance_clock(t);
        cx.run_until_parked();
    };
    pass(90 * MIN, cx);
    assert!(!is_locked(&ws, cx), "off by default");
    ws.update_in(cx, |ws, w, cx| ws.lock_choose(5, w, cx));
    cx.run_until_parked();
    pass(4 * MIN, cx);
    cx.simulate_keystrokes("a");
    pass(4 * MIN, cx);
    cx.simulate_mouse_move(
        gpui::point(px(300.0), px(300.0)),
        None,
        gpui::Modifiers::none(),
    );
    pass(4 * MIN, cx);
    assert!(!is_locked(&ws, cx), "a key and the mouse count");
    pass(2 * MIN, cx);
    assert!(is_locked(&ws, cx));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!is_locked(&ws, cx));
    pass(6 * MIN, cx);
    assert!(is_locked(&ws, cx), "and again");
}

#[test]
fn a_policy_keeps_it_on_and_short() {
    in_profile(&format!("{CHILD}policy_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_policy_keeps_it_on_and_short"]
fn policy_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    system(&ws, Ok(Way::MacOwner), cx);
    let counts = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.lock_minutes());
    assert_eq!(counts(cx), 0);
    TEST_POLICY.with(|p| *p.borrow_mut() = Some(("a policy", vec![(SETTING, "by the company")])));
    assert_eq!(counts(cx), 15);
    ws.update(cx, |ws, _| ws.lock.minutes = 60);
    assert_eq!(counts(cx), 15);
    TEST_POLICY.with(|p| *p.borrow_mut() = None);
}
