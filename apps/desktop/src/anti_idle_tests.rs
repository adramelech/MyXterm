//! Anti-idle in a pane (SSH-115): a real terminal on a stream, a clock of the test's own.

use super::super::scrollbar_tests::{Wire, pane_fed, settle};
use super::*;
use gpui::{TestAppContext, VisualTestContext};
use std::io::{PipeWriter, Write as _};

const PROMPT: &[u8] = b"fw01# ";
const MIN: Duration = Duration::from_secs(60);

fn sent(wire: &Wire) -> String {
    String::from_utf8_lossy(&std::mem::take(&mut *wire.0.lock().expect("wire"))).into_owned()
}

fn feed(out: &mut PipeWriter, bytes: &[u8], cx: &mut VisualTestContext) {
    out.write_all(bytes).expect("feed");
    settle(cx);
}

/// One command at the prompt that stands there: typed, echoed, answered.
fn command(t: &Entity<TerminalView>, out: &mut PipeWriter, cx: &mut VisualTestContext) {
    t.update(cx, |t, cx| t.type_for_test(b"show clock", cx));
    feed(out, b"show clock", cx);
    t.update(cx, |t, cx| t.type_for_test(b"\r", cx));
    feed(out, b"\r\n12:00\r\n", cx);
}

/// Nothing happened for `d`: the clocks of the terminal are real ones, the timer's is the test's.
fn quiet(t: &Entity<TerminalView>, d: Duration, cx: &mut VisualTestContext) {
    t.read_with(cx, |t, _| t.session.alerts().since_for_tests(d, d));
    cx.executor().advance_clock(d);
    settle(cx);
}

/// A pane at a prompt that is known.
macro_rules! known {
    ($cx:ident, $setting:expr) => {{
        $cx.executor().allow_parking();
        let (t, wire, mut out, cx) = pane_fed($cx, PROMPT);
        t.update(cx, |t, cx| t.set_anti_idle(Some($setting), cx));
        settle(cx);
        for _ in 0..3 {
            command(&t, &mut out, cx);
            feed(&mut out, PROMPT, cx);
        }
        sent(&wire);
        assert!(t.read_with(cx, |t, _| t.kept_awake() && t.awake_why().is_none()));
        (t, wire, out, cx)
    }};
}

#[gpui::test]
fn it_presses_at_the_known_prompt_and_looks_after(cx: &mut TestAppContext) {
    let (t, wire, _out, cx) = known!(cx, Setting::default());
    let before = t.read_with(cx, |t, _| (t.inputs, t.typed_at));
    quiet(&t, 4 * MIN, cx);
    assert_eq!(sent(&wire), " \x7f");
    // A5: no input of the pane, nothing for the line or the others.
    assert_eq!(t.read_with(cx, |t, _| (t.inputs, t.typed_at)), before);
    assert!(t.read_with(cx, |t, _| t.line_buf.sure_text() == Some("")));
    let tip = t.read_with(cx, |t, _| t.awake_tip()).expect("on");
    assert!(tip.contains("fw01#"), "{tip}");
    cx.executor().advance_clock(SETTLE);
    settle(cx);
    assert!(t.read_with(cx, |t, _| t.kept_awake()));
    // Again after the same time, not sooner.
    quiet(&t, 2 * MIN, cx);
    assert_eq!(sent(&wire), "");
    quiet(&t, 4 * MIN, cx);
    assert_eq!(sent(&wire), " \x7f");
}

#[gpui::test]
fn it_never_answers_and_never_types_into_a_line(cx: &mut TestAppContext) {
    let (t, wire, mut out, cx) = known!(cx, Setting::default());
    let nothing = |what: &str, cx: &mut VisualTestContext| {
        quiet(&t, 4 * MIN, cx);
        assert_eq!(sent(&wire), "", "{what}");
        assert!(t.read_with(cx, |t, _| t.kept_awake()), "{what}");
    };
    feed(&mut out, b"\r\nProceed with reload? [confirm]", cx);
    nothing("a question", cx);
    feed(&mut out, b"\r\n--More--", cx);
    nothing("a pager", cx);
    feed(&mut out, b"\r\nfw01# \x1b[?1049h\x1b[Hfw01# ", cx);
    nothing("the other screen", cx);
    feed(&mut out, b"\x1b[?1049l\r\nfw01# \x1b[?1000h", cx);
    nothing("a program with the mouse", cx);
    feed(&mut out, b"\x1b[?1000l\r\nfw01# rel", cx);
    nothing("the device wrote behind the prompt", cx);
    // Typed here, its echo is late.
    feed(&mut out, b"\r\nfw01# ", cx);
    t.update(cx, |t, cx| t.type_for_test(b"re", cx));
    settle(cx);
    assert_eq!(sent(&wire), "re");
    nothing("half a line", cx);
    t.update(cx, |t, cx| t.type_for_test(b"\x7f\x7f", cx));
    settle(cx);
    sent(&wire);
    // A3: something of MyXterm's own waits for an answer.
    t.update(cx, |t, cx| t.paste_text(Some("a\nb\n".into()), cx));
    assert!(t.read_with(cx, |t, _| t.pending_paste.is_some()));
    nothing("a card", cx);
    t.update(cx, |t, _| t.pending_paste = None);
    t.update(cx, |t, cx| t.press_watch(cx));
    nothing("watch only", cx);
    t.update(cx, |t, cx| t.press_watch(cx));
    quiet(&t, 4 * MIN, cx);
    assert_eq!(sent(&wire), " \x7f", "and with all that over it works");
}

/// A4: whatever the keys did, if the line isn't the prompt again it is over, and the pane says so.
#[gpui::test]
fn it_ends_when_the_device_shows_something_else(cx: &mut TestAppContext) {
    let (t, wire, mut out, cx) = known!(cx, Setting::default());
    quiet(&t, 4 * MIN, cx);
    assert_eq!(sent(&wire), " \x7f");
    feed(&mut out, b" ^H", cx);
    cx.executor().advance_clock(SETTLE);
    settle(cx);
    let (on, note) = t.read_with(cx, |t, _| (t.kept_awake(), t.strip_note_for_test()));
    assert!(!on && note.is_some_and(|n| n.contains("bare prompt")));
    feed(&mut out, b"\r\nfw01# ", cx);
    quiet(&t, 4 * MIN, cx);
    assert_eq!(sent(&wire), "");
}

/// A6, A13: keys of others don't keep it alive; a click on the plate ends it at once and leaves no timer.
#[gpui::test]
fn it_ends_without_the_person(cx: &mut TestAppContext) {
    let one = Setting {
        hours: 1,
        ..Setting::default()
    };
    let (t, wire, mut out, cx) = known!(cx, one);
    t.update(cx, |t, cx| t.send_input(b"show clock\r", cx));
    feed(&mut out, b"show clock\r\n12:00\r\nfw01# ", cx);
    // Looked at in steps: a timer that comes an hour too late means that the computer slept.
    for _ in 0..16 {
        quiet(&t, 4 * MIN, cx);
    }
    let (on, note) = t.read_with(cx, |t, _| (t.kept_awake(), t.strip_note_for_test()));
    assert!(!on && note.is_some_and(|n| n.contains("no key of yours")));
    sent(&wire);
    quiet(&t, 8 * MIN, cx);
    assert_eq!(sent(&wire), "");
    // Off and on again in the session window begins anew.
    t.update(cx, |t, cx| t.set_anti_idle(None, cx));
    t.update(cx, |t, cx| t.set_anti_idle(Some(one), cx));
    assert!(t.read_with(cx, |t, _| t.kept_awake() && t.awake_why().is_some()));
    t.update(cx, |t, cx| t.anti_idle_over(End::Person, cx));
    assert!(t.read_with(cx, |t, _| {
        t.anti.on.as_ref().is_some_and(|o| o.timer.is_none())
    }));
    t.update(cx, |t, cx| t.set_anti_idle(Some(one), cx));
    assert!(
        !t.read_with(cx, |t, _| t.kept_awake()),
        "stopped stays stopped"
    );
}

/// A timer that comes far too late: the computer slept, and somebody else may sit there now.
#[gpui::test]
fn it_ends_when_the_computer_slept(cx: &mut TestAppContext) {
    let (t, wire, _out, cx) = known!(cx, Setting::default());
    // The test's timers are never late; what counts as late is tested where it is decided (`slept`).
    t.read_with(cx, |t, _| {
        t.session.alerts().since_for_tests(60 * MIN, 60 * MIN)
    });
    t.update(cx, |t, cx| t.anti_idle_look(true, cx));
    settle(cx);
    let (on, note) = t.read_with(cx, |t, _| (t.kept_awake(), t.strip_note_for_test()));
    assert!(!on && note.is_some_and(|n| n.contains("slept")));
    assert_eq!(sent(&wire), "");
}

/// A11, A12: nothing is left of it on a connection that ended.
#[gpui::test]
fn a_connection_that_ended_has_no_timer(cx: &mut TestAppContext) {
    let (t, _wire, _out, cx) = known!(cx, Setting::default());
    // What the session reports when the other side ends it (the test's stream never does).
    let inbox = myxterm_terminal::NoticeInbox::default();
    inbox.post(Notice::Exited);
    t.update(cx, |t, cx| t.handle(inbox.take(), cx));
    assert!(t.read_with(cx, |t, _| t.exited && t.anti.on.is_none()));
}

/// The same for "Disconnect".
#[gpui::test]
fn a_connection_ended_by_the_person_has_no_timer(cx: &mut TestAppContext) {
    let (t, _wire, _out, cx) = known!(cx, Setting::default());
    t.update(cx, |t, cx| t.disconnect(cx));
    assert!(t.read_with(cx, |t, _| t.exited && t.anti.on.is_none()));
}
