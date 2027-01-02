//! The lock in the real windows (APP-110): what is drawn, what a key does, what the system's answer does. The system is
//! a made-up one; the real one asks a person.

use super::super::close_guard_ui_tests::live_tab;
use super::super::hosts_ui_tests::{in_profile, open};
use super::super::settings_page::TEST_POLICY;
use super::super::sidebar_monitor::tests::click;
use super::*;
use gpui::{TestAppContext, VisualTestContext};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const CHILD: &str = "workspace::app_lock::tests::";
const MIN: Duration = Duration::from_secs(60);

struct Fake {
    way: Mutex<Result<Way, NoWay>>,
    answer: Mutex<Answer>,
    asked: AtomicUsize,
    admin: AtomicBool,
    /// Whether the system was told to hide its pictures of the windows, each time.
    hidden: Mutex<Vec<bool>>,
}

impl System for Fake {
    fn way(&self) -> Result<Way, NoWay> {
        self.way.lock().expect("way").clone()
    }
    fn ask(&self, _: Way, _: &str, _: Option<isize>) -> Answer {
        self.asked.fetch_add(1, Ordering::SeqCst);
        self.answer.lock().expect("answer").clone()
    }
    fn idle(&self) -> Option<Duration> {
        None
    }
    fn pictures(&self, hide: bool, _: &mut gpui::AsyncApp) {
        self.hidden.lock().expect("hidden").push(hide);
    }
    fn admin_window(&self) -> bool {
        self.admin.load(Ordering::SeqCst)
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
        admin: AtomicBool::new(false),
        hidden: Mutex::default(),
    });
    let system = fake.clone();
    ws.update(cx, |ws, _| ws.lock.system = system);
    fake
}

fn lock(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update_in(cx, |ws, w, cx| ws.lock_now(w, cx));
    cx.run_until_parked();
}

/// For the tests of what goes on behind the lock.
pub(in super::super) fn lock_as_if_asked(
    ws: &Entity<Workspace>,
    on: bool,
    cx: &mut VisualTestContext,
) {
    if on {
        system(ws, Ok(Way::MacOwner), cx);
        ws.update(cx, |ws, cx| ws.lock_with(Why::Hand, cx));
    } else {
        cx.simulate_keystrokes("enter");
    }
    cx.run_until_parked();
    assert_eq!(is_locked(ws, cx), on);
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
fn it_is_switched_on_only_if_it_can_be_unlocked() {
    in_profile(&format!("{CHILD}no_way_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by it_is_switched_on_only_if_it_can_be_unlocked"]
fn no_way_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    // Root, or a rule of the administrator: a click would unlock.
    let os = system(&ws, Err(NoWay::NoQuestion), cx);
    let minutes = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.lock.minutes);
    lock(&ws, cx);
    assert!(!is_locked(&ws, cx));
    ws.update_in(cx, |ws, w, cx| {
        assert!(ws.banner.take().is_some(), "it says why");
        ws.lock_choose(5, w, cx);
    });
    cx.run_until_parked();
    assert_eq!(minutes(cx), 0, "can't be turned on");
    ws.read_with(cx, |ws, _| {
        let said = ws.lock.trouble.as_deref().expect("why");
        assert!(said.contains("without asking"), "{said}");
    });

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
    // EDIT-001: a text that isn't saved.
    let dir = tempfile::tempdir().expect("folder");
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "one\n").expect("write");
    let (place, path) = (crate::editor_view::Place::Local, file.display().to_string());
    cx.executor().allow_parking();
    ws.update_in(cx, |ws, w, cx| ws.open_text(place, &path, false, w, cx));
    cx.run_until_parked();
    let text = ws.read_with(cx, |ws, _| {
        (ws.tabs.iter()).find_map(|t| match t {
            Tab::Editor(v) => Some(v.clone()),
            _ => None,
        })
    });
    text.expect("the editor")
        .update(cx, |v, cx| v.type_for_test("x", cx));
    lock(&ws, cx);
    assert!(is_locked(&ws, cx));
    assert_eq!(asked(&os), 3, "once shown is enough");

    // The way is gone while it is locked: quitting is offered, and takes two presses.
    assert!(!drawn("app-lock-quit", cx));
    say(&os, Answer::No);
    click("app-lock-open", cx);
    assert!(!drawn("app-lock-quit", cx), "it worked before");
    *os.way.lock().expect("way") = Err(NoWay::NoPolkit);
    click("app-lock-open", cx);
    assert!(is_locked(&ws, cx));
    let quits = || super::super::quit_tests::QUITS.load(Ordering::SeqCst);
    let before = quits();
    let loses = |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.lock.quit_armed.clone());
    assert_eq!(loses(cx), None);
    click("app-lock-quit", cx);
    assert_eq!(quits(), before, "asked once more");
    let said = loses(cx).expect("what that ends");
    assert!(
        said.contains("1 file in an editor tab (not saved)"),
        "{said}"
    );
    assert!(!said.contains("a.txt") && drawn("app-lock-said", cx));
    click("app-lock-quit", cx);
    assert_eq!(quits(), before + 1);
}

#[test]
fn the_locks_quit_names_every_loss_and_a_held_key_is_one_press() {
    in_profile(&format!("{CHILD}loses_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_locks_quit_names_every_loss_and_a_held_key_is_one_press"]
fn loses_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    let os = system(&ws, Ok(Way::MacOwner), cx);
    let mut e = myxterm_sessions::entry("db1", "db1.example", Some("ops"), None);
    e.environment = Some("prod".into());
    ws.update_in(cx, |ws, w, cx| {
        let id = ws.store.as_mut().expect("store").add(e).expect("saved");
        live_tab(ws, "secret-host", Some("prod"), cx);
        // A device gets its firmware, and a detail of a session is half edited.
        ws.open_nettools(w, cx);
        let page = ws.nettools_page().expect("the page");
        let serve = page.read(cx).serve_for_test(cx);
        serve.update(cx, |v, cx| v.show_for_test(true, cx));
        ws.edit_host_for_test(&id, "db2.example", w, cx);
        let l = ws.quit_loses(cx);
        assert!(l.detail && l.asks && l.work.transfers == 1, "{l:?}");
        assert!(!ws.request_quit(w, cx), "the ordinary way asks");
        ws.tree.confirm = None;
    });
    lock(&ws, cx);
    *os.way.lock().expect("way") = Err(NoWay::NoPolkit);
    click("app-lock-open", cx);
    let quits = || super::super::quit_tests::QUITS.load(Ordering::SeqCst);
    let before = quits();
    cx.simulate_keystrokes("tab");
    // Held: one press, whether the system marks the repeats or reports them as presses (X11).
    crate::held_key::hold("enter", true, cx);
    cx.simulate_keystrokes("enter enter");
    assert_eq!(quits(), before, "still the first press");
    let said = ws.read_with(cx, |ws, _| ws.lock.quit_armed.clone());
    let said = said.expect("what the second press ends");
    for part in [
        "an edited session",
        "open session",
        "1 transfer in progress",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    for name in ["db1", "db2", "example", "secret", "192.0.2", "c2960"] {
        assert!(!said.contains(name), "{name}: {said}");
    }
    // The key is up, and a moment has passed.
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").expect("a key"),
    });
    cx.executor().advance_clock(crate::held_key::SAME_PRESS);
    cx.simulate_keystrokes("enter");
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

#[test]
fn an_unlock_way_that_is_lost_locks_and_leaves_quit() {
    in_profile(&format!("{CHILD}lost_child"));
}

/// S1: the computer's sleep and the time without input lock whenever the lock is on, whatever the system can do now.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_unlock_way_that_is_lost_locks_and_leaves_quit"]
fn lost_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    let os = system(&ws, Ok(Way::WindowsPassword), cx);
    ws.update_in(cx, |ws, w, cx| ws.lock_choose(5, w, cx));
    cx.run_until_parked();
    // As on another computer, or with a way that changed: it never worked.
    ws.update(cx, |ws, _| ws.lock.proven = None);
    ws.update(cx, |ws, cx| ws.lock_auto(Why::Sleep, cx));
    cx.run_until_parked();
    assert!(is_locked(&ws, cx), "the lid closed");
    assert!(!drawn("app-lock-quit", cx));
    // Whoever passes by and closes the question, however often, gets no Quit.
    say(&os, Answer::Cancelled);
    for _ in 0..3 {
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(is_locked(&ws, cx) && !drawn("app-lock-quit", cx));
    }
    // An account with a PIN only: no password can be right, and nothing says so.
    say(&os, Answer::No);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(is_locked(&ws, cx) && drawn("app-lock-quit", cx));
    say(&os, Answer::Yes);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!is_locked(&ws, cx));

    *os.way.lock().expect("way") = Err(NoWay::NoPolkit);
    cx.executor().advance_clock(6 * MIN);
    cx.run_until_parked();
    assert!(is_locked(&ws, cx), "the time counts all the same");
    let before = asked(&os);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(asked(&os), before, "nobody to ask");
    assert!(drawn("app-lock-said", cx) && drawn("app-lock-quit", cx));
}

#[test]
fn a_way_that_worked_is_kept_for_the_next_start() {
    in_profile(&format!("{CHILD}kept_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_way_that_worked_is_kept_for_the_next_start"]
fn kept_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    let os = system(&ws, Ok(Way::Polkit), cx);
    ws.update_in(cx, |ws, w, cx| ws.lock_choose(5, w, cx));
    cx.run_until_parked();
    // What the next start reads.
    let saved = crate::app_settings::load().0.app_lock_proven;
    assert_eq!(saved, kept(Way::Polkit));
    let next = |saved: &str, cx: &mut VisualTestContext| {
        let saved = saved.to_owned();
        ws.update(cx, |ws, cx| {
            let lock = Locking::new(5, &saved, None, cx);
            ws.lock.proven = lock.proven;
            ws.lock.proven
        })
    };
    for other in ["", "polkit", "polkit another-computer", "a later way"] {
        assert_eq!(next(other, cx), None, "{other}");
    }
    assert_eq!(next(&saved, cx), Some(Way::Polkit));
    // So a wrong password in the first minutes of a run offers no Quit.
    ws.update(cx, |ws, cx| ws.lock_auto(Why::Sleep, cx));
    cx.run_until_parked();
    say(&os, Answer::No);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(is_locked(&ws, cx) && !drawn("app-lock-quit", cx));
    // Another way than the one that worked: that is the doubt.
    *os.way.lock().expect("way") = Ok(Way::WindowsPassword);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(is_locked(&ws, cx) && drawn("app-lock-quit", cx));
}

#[test]
fn a_policy_alone_never_locks_somebody_out() {
    in_profile(&format!("{CHILD}policy_no_way_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_policy_alone_never_locks_somebody_out"]
fn policy_no_way_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    let os = system(&ws, Err(NoWay::NoPassword), cx);
    TEST_POLICY.with(|p| *p.borrow_mut() = Some(("a policy", vec![(SETTING, "by the company")])));
    // As at the start of a computer that has the policy.
    ws.update(cx, |ws, cx| {
        ws.lock_follow(cx);
        ws.lock_page_init(cx);
    });
    cx.run_until_parked();
    ws.update(cx, |ws, cx| ws.lock_auto(Why::Sleep, cx));
    cx.run_until_parked();
    assert!(!is_locked(&ws, cx));
    assert!(ws.read_with(cx, |ws, _| ws.banner.is_some()), "it is said");
    // The account got a password meanwhile.
    *os.way.lock().expect("way") = Ok(Way::WindowsPassword);
    ws.update(cx, |ws, cx| ws.lock_auto(Why::Sleep, cx));
    cx.run_until_parked();
    assert!(is_locked(&ws, cx));
    TEST_POLICY.with(|p| *p.borrow_mut() = None);
}

/// The clock of the timer stands still while the computer sleeps.
#[test]
fn an_input_after_a_long_sleep_comes_too_late() {
    let t = Instant::now();
    let input = Input::new(t);
    let wall = input.wall.get();
    assert!(input.note(t, wall + 9 * MIN), "off");
    input.limit.set(Some(5 * MIN));
    assert!(input.note(t + MIN, wall + 13 * MIN));
    assert!(!input.note(t + 2 * MIN, wall + 18 * MIN));
    assert_eq!(input.at.get(), t + MIN, "not noted");
    // A clock that was set back is no reason.
    assert!(input.note(t + 2 * MIN, wall));
}

#[test]
fn a_start_after_a_lock_begins_locked() {
    in_profile(&format!("{CHILD}start_child"));
}

/// M1: Force Quit, the start menu, `--new`: the card is there first, and nothing the start was for happens behind it.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_start_after_a_lock_begins_locked"]
fn start_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    cx.executor().allow_parking();
    system(&ws, Ok(Way::MacOwner), cx);
    ws.update(cx, |ws, cx| {
        live_tab(ws, "db1", Some("prod"), cx);
        ws.restore_last = true;
        ws.write_last_session_now(cx);
        ws.save_settings();
    });
    lock(&ws, cx);
    // It stands for another program: the keys pressed in the next one are not its own.
    ws.update(cx, |ws, _| ws._subs.clear());
    let last = (myxterm_paths::config_dir().expect("dir")).join("last-session.toml");
    // It is still there and locked, then the system ended it.
    for killed in [false, true] {
        let tabs = std::fs::read_to_string(&last).expect("the last tabs");
        if killed {
            ws.update(cx, |ws, _| ws.lock.held = None);
        }
        LOCKED.set(false);
        let (next, cx) = cx.cx.add_window_view(Workspace::new);
        let os = system(&next, Ok(Way::MacOwner), cx);
        cx.run_until_parked();
        assert!(is_locked(&next, cx), "killed: {killed}");
        assert!(drawn("app-lock", cx) && drawn("app-lock-quit", cx));
        next.update(cx, |ws, cx| {
            assert!(ws.lock.start_waits && ws.tabs.len() == 1, "only Hosts");
            ws.tabs_changed(cx);
        });
        cx.executor().advance_clock(MIN);
        cx.run_until_parked();
        next.update(cx, |ws, cx| ws.write_last_session_now(cx));
        assert_eq!(std::fs::read_to_string(&last).expect("text"), tabs, "kept");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!((is_locked(&next, cx), asked(&os)), (false, 1));
        next.read_with(cx, |ws, _| {
            assert!(!ws.lock.start_waits);
            assert!(ws.tabs.iter().any(|t| matches!(t, Tab::Cold(_))), "now");
        });
    }
    // Unlocked: the next one is open.
    let (next, cx) = cx.cx.add_window_view(Workspace::new);
    cx.run_until_parked();
    assert!(!is_locked(&next, cx));
}

#[test]
fn what_comes_from_outside_waits_or_shows_the_card() {
    in_profile(&format!("{CHILD}outside_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by what_comes_from_outside_waits_or_shows_the_card"]
fn outside_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    let os = system(&ws, Ok(Way::MacOwner), cx);
    let go = |way, cx: &mut VisualTestContext| ws.update(cx, |ws, cx| ws.way_in(way, cx));
    for way in WayIn::ALL {
        assert_eq!(go(way, cx), Pass::Go, "{way:?}");
    }
    os.admin.store(true, Ordering::SeqCst);
    lock(&ws, cx);
    for (way, pass) in [
        (WayIn::Start, Pass::Later),
        (WayIn::HandedOver, Pass::Later),
        (WayIn::DropKey, Pass::No),
        (WayIn::Notification, Pass::No),
        (WayIn::Tray, Pass::Go),
        (WayIn::Quit, Pass::No),
    ] {
        assert_eq!(go(way, cx), pass, "{way:?}");
    }
    cx.run_until_parked();
    assert!(
        drawn("app-lock-admin", cx),
        "it isn't covered, so it is said"
    );
    // What waits is done once, in its order, and not without end.
    let done: Rc<std::cell::RefCell<Vec<usize>>> = Rc::default();
    ws.update(cx, |ws, _| {
        for i in 0..2 * LATER_MAX {
            let done = done.clone();
            ws.lock_later(move |_, _, _| done.borrow_mut().push(i));
        }
    });
    cx.run_until_parked();
    assert!(done.borrow().is_empty());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(!is_locked(&ws, cx));
    assert_eq!(*done.borrow(), (0..LATER_MAX).collect::<Vec<_>>());
    assert_eq!(*os.hidden.lock().expect("hidden"), [true, false]);
    os.admin.store(false, Ordering::SeqCst);
    lock(&ws, cx);
    assert!(!drawn("app-lock-admin", cx));
}

/// Where the system calls us, or another process does: each asks [`Workspace::way_in`] before it does anything. A new one
/// fails here until it is listed with the way it asks for.
#[test]
fn every_way_in_passes_the_lock() {
    // l10n: not-ui names of functions
    const WAYS: [(&str, &str, &str); 11] = [
        ("cli::asked()", "workspace.rs", "WayIn::Start"),
        ("cli::asked()", "workspaces_view.rs", "WayIn::HandedOver"),
        ("cli::drop_asked()", "workspace.rs", "WayIn::Start"),
        ("cli::link_asked()", "link_card.rs", "WayIn::Link"),
        ("on_open_urls(", "link_card.rs", "WayIn::Link"),
        (
            "handover::take()",
            "workspaces_view.rs",
            "WayIn::HandedOver",
        ),
        (
            "quick_terminal::register(",
            "drop_terminal.rs",
            "WayIn::DropKey",
        ),
        (
            "on_system_notification_response(",
            "pane_alerts.rs",
            "WayIn::Notification",
        ),
        ("Told::Pressed =>", "tray_view.rs", "WayIn::Tray"),
        ("on_window_should_close(", "tab_window.rs", "WayIn::Quit"),
        ("on_window_should_close(", "workspace.rs", "WayIn::Quit"),
    ];
    // Of GPUI, not used so far: a click on the Dock's icon and its menu.
    const CALLS: [&str; 11] = [
        "cli::asked()",
        "cli::drop_asked()",
        "cli::link_asked()",
        "handover::take()",
        "quick_terminal::register(",
        "on_system_notification_response(",
        "Told::Pressed =>",
        "on_window_should_close(",
        "on_open_urls(",
        "on_reopen(",
        "on_app_menu_action(",
    ];
    let mut found = Vec::new();
    for (name, text) in crate::system_dialog::tests::sources() {
        let test = name.contains("test") || matches!(name.as_str(), "cli.rs" | "handover.rs");
        for call in CALLS {
            if !test && text.contains(call) {
                found.push((call, name.clone()));
            }
        }
        for (_, _, way) in WAYS.iter().filter(|(_, file, _)| *file == name) {
            assert!(text.contains(&format!("way_in(app_lock::{way}")), "{name}");
        }
    }
    // A monitor's window of a remote desktop only refuses to close (rdp_view/monitors.rs, a test of its own).
    found.retain(|(_, name)| name != "rdp_view/monitors.rs");
    found.sort();
    let mut listed: Vec<_> = (WAYS.iter())
        .map(|(call, file, _)| (*call, (*file).to_owned()))
        .collect();
    listed.sort();
    assert_eq!(found, listed);
}

#[test]
fn the_menu_locks_from_every_window() {
    in_profile(&format!("{CHILD}menu_child"));
}

/// S3: a window whose root isn't the workspace's has no handler of its own.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_menu_locks_from_every_window"]
fn menu_child(cx: &mut TestAppContext) {
    struct Other;
    impl Render for Other {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }
    let (ws, cx) = open(cx, 1);
    system(&ws, Ok(Way::MacOwner), cx);
    let (_, other) = cx.cx.add_window_view(|_, _| Other);
    other.update(|window, _| window.activate_window());
    other.update(|_, cx| {
        cx.on_action(|_: &LockApp, cx| lock_app(cx));
    });
    other.dispatch_action(LockApp);
    other.run_until_parked();
    assert!(locked());
}

#[test]
fn a_remote_desktop_gives_the_keyboard_back_at_the_lock() {
    in_profile(&format!("{CHILD}desktop_child"));
}

/// APP-110 with PROTO-003: a desktop that took the system's keys lets go of them when MyXterm is locked, before any window
/// is drawn again, and doesn't take them back behind the card.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_remote_desktop_gives_the_keyboard_back_at_the_lock"]
fn desktop_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    system(&ws, Ok(Way::MacOwner), cx);
    let entry = Entry {
        id: "s-lab".into(),
        name: "lab".into(),
        kind: Kind::Rdp,
        host: "192.0.2.10".into(),
        ..Default::default()
    };
    let rdp = ws.update_in(cx, |ws, w, cx| {
        let rdp = cx.new(|cx| crate::rdp_view::RdpView::new(&entry, true, w, cx));
        rdp.update(cx, |v, _| v.connected_for_test(1280, 720));
        let at = ws.push_tab(MAIN_STRIP, Tab::Rdp(rdp.clone()));
        ws.activate(at, w, cx);
        rdp
    });
    cx.run_until_parked();
    let keyboard = |take: bool, cx: &mut VisualTestContext| {
        rdp.update_in(cx, |v, w, cx| v.has_keyboard_for_test(take, w, cx))
    };
    assert!(keyboard(true, cx));
    ws.update(cx, |ws, cx| ws.lock_with(Why::Hand, cx));
    assert!(!keyboard(false, cx));
}

#[test]
fn a_vnc_desktop_gives_the_keyboard_back_at_the_lock() {
    in_profile(&format!("{CHILD}vnc_child"));
}

/// The same for VNC (TRAIN_1_JOINS_R1, B2): a key held while it locks doesn't stay down over there.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_vnc_desktop_gives_the_keyboard_back_at_the_lock"]
fn vnc_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 1);
    system(&ws, Ok(Way::MacOwner), cx);
    let entry = Entry {
        id: "s-lab".into(),
        name: "lab".into(),
        kind: Kind::Vnc,
        host: "192.0.2.10".into(),
        ..Default::default()
    };
    let vnc = ws.update_in(cx, |ws, w, cx| {
        let no_engine: crate::vnc_view::FakeDial = std::rc::Rc::new(|_| None);
        let file = |n: &str| myxterm_paths::config_dir().expect("profile").join(n);
        let vnc = cx.new(|cx| {
            crate::vnc_view::VncView::new_for_test(
                &entry,
                no_engine,
                file("vnc_security.txt"),
                file("cert_pins.txt"),
                w,
                cx,
            )
        });
        let at = ws.push_tab(MAIN_STRIP, Tab::Vnc(vnc.clone()));
        ws.activate(at, w, cx);
        vnc
    });
    cx.run_until_parked();
    let keyboard = |take: bool, cx: &mut VisualTestContext| {
        vnc.update_in(cx, |v, w, cx| v.has_keyboard_for_test(take, w, cx))
    };
    assert!(keyboard(true, cx));
    vnc.update(cx, |v, _| v.sent_for_test.clear());
    ws.update(cx, |ws, cx| ws.lock_with(Why::Hand, cx));
    assert!(!keyboard(false, cx));
    let sent = vnc.read_with(cx, |v, _| v.sent_for_test.clone());
    assert!(sent.iter().any(|c| c.contains("ReleaseAll")), "{sent:?}");
}
