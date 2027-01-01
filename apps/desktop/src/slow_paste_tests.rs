//! A slow paste in a real pane (TERM-104): the pace, the card, the keyboard, and every way it ends.

use super::super::scrollbar_tests::{Wire, pane_fed, settle};
use super::*;
use gpui::{TestAppContext, VisualTestContext};
use std::io::Write as _;
use std::time::Duration;

/// What the device got since the last call.
fn sent(wire: &Wire) -> String {
    String::from_utf8_lossy(&std::mem::take(&mut *wire.0.lock().expect("wire"))).into_owned()
}

struct Console<'a> {
    term: Entity<TerminalView>,
    wire: Wire,
    feed: std::io::PipeWriter,
    cx: &'a mut VisualTestContext,
}

impl<'a> Console<'a> {
    fn new(cx: &'a mut TestAppContext, options: TerminalOptions) -> Console<'a> {
        cx.executor().allow_parking();
        let (term, wire, feed, cx) = pane_fed(cx, b"sw1#");
        term.update(cx, |t, cx| t.set_options(options, cx));
        settle(cx);
        sent(&wire);
        Console {
            term,
            wire,
            feed,
            cx,
        }
    }

    fn says(&mut self, out: &str) {
        self.feed.write_all(out.as_bytes()).expect("feed");
        settle(self.cx);
    }

    /// What arrived at the device after `ms` more milliseconds.
    fn after(&mut self, ms: u64) -> String {
        for _ in 0..ms.div_ceil(10) {
            // The writer is a real thread: a pause begins only when it has written.
            std::thread::sleep(Duration::from_millis(1));
            self.cx.executor().advance_clock(Duration::from_millis(10));
            self.cx.run_until_parked();
        }
        settle(self.cx);
        sent(&self.wire)
    }

    fn paste(&mut self, text: &str) {
        self.term
            .update(self.cx, |t, cx| t.pasted(text, false, false, cx));
        settle(self.cx);
    }

    fn state(&mut self) -> Option<(usize, usize, bool)> {
        self.term.read_with(self.cx, |t, _| t.slow_for_test())
    }

    fn last_note(&mut self) -> String {
        self.term.read_with(self.cx, |t, _| {
            t.notes.last().map(|n| n.text.clone()).unwrap_or_default()
        })
    }

    fn shown(&mut self, what: &'static str) -> bool {
        self.cx.run_until_parked();
        self.cx.debug_bounds(what).is_some()
    }
}

fn every(line_ms: u32) -> TerminalOptions {
    TerminalOptions {
        paste_line_ms: Some(line_ms),
        ..Default::default()
    }
}

fn waits(paste_wait: PasteWait) -> TerminalOptions {
    TerminalOptions {
        paste_wait,
        ..Default::default()
    }
}

#[gpui::test]
fn lines_go_one_by_one_and_the_card_counts_them(cx: &mut TestAppContext) {
    let mut c = Console::new(cx, every(1000));
    let size = c.term.read_with(c.cx, |t, _| t.grid_size());
    c.paste("one\ntwo\nthree\n");
    assert_eq!(c.after(0), "one\r");
    assert_eq!(c.state(), Some((1, 3, false)));
    assert!(c.shown("slow-paste") && !c.shown("slow-paste-on"));
    assert_eq!(c.term.read_with(c.cx, |t, _| t.grid_size()), size);
    assert_eq!(c.after(900), "");
    assert_eq!(c.after(200), "two\r");
    assert_eq!(c.after(1100), "three\r");
    c.after(1100);
    assert_eq!(c.state(), None);
    assert!(!c.shown("slow-paste") && c.last_note().is_empty());

    // Without a pace, and for one line, nothing changes.
    c.paste("show version");
    assert_eq!((c.after(0), c.state()), ("show version".into(), None));
    c.term.update(c.cx, |t, cx| t.set_options(every(0), cx));
    c.paste("a\nb\n");
    assert_eq!((c.after(0), c.state()), ("a\rb\r".into(), None));
}

#[gpui::test]
fn typing_is_held_back_and_esc_or_ctrl_c_stops(cx: &mut TestAppContext) {
    let mut c = Console::new(cx, every(1000));
    for stop in ["escape", "ctrl-c"] {
        c.paste("one\ntwo\n");
        assert_eq!(c.after(0), "one\r");
        c.cx.simulate_keystrokes("x");
        c.cx.simulate_keystrokes("enter");
        assert_eq!(c.after(100), "", "not into the middle of it");
        assert!(c.state().is_some());
        c.cx.simulate_keystrokes(stop);
        assert_eq!((c.after(3000), c.state()), (String::new(), None));
        assert_eq!(c.last_note(), "The paste stopped after line 1 of 2.");
    }
    c.cx.simulate_keystrokes("x");
    assert_eq!(c.after(0), "x", "the keyboard is back");

    // A second paste, a BREAK and mouse reports don't get into it either.
    c.says("\x1b[?1000h\x1b[?1006h");
    c.paste("one\ntwo\n");
    c.term
        .update(c.cx, |t, cx| t.paste_text(Some("other".into()), cx));
    assert!(c.term.read_with(c.cx, |t, cx| t.mouse_busy(cx)));
    assert_eq!(c.after(3000), "one\rtwo\r");
    let note = c.term.read_with(c.cx, |t, _| t.strip_note_for_test());
    assert!(note.is_some_and(|n| n.contains("still running")));
}

#[gpui::test]
fn it_waits_for_the_echo_and_then_for_the_user(cx: &mut TestAppContext) {
    let mut c = Console::new(cx, waits(PasteWait::Echo));
    c.paste("vlan 10\nsecret\nend\n");
    assert_eq!(c.after(100), "vlan 10");
    c.says("vlan 10");
    assert_eq!(c.after(100), "\r");
    c.says("\r\nPassword: ");
    assert_eq!(c.after(100), "secret");
    assert_eq!(c.after(9000), "", "no echo: it doesn't guess");
    assert!(!c.shown("slow-paste-on"));
    c.after(1500);
    assert!(c.shown("slow-paste-on"));
    c.cx.simulate_keystrokes("x");
    assert_eq!(c.after(100), "");
    c.cx.simulate_keystrokes("enter");
    assert_eq!(c.after(100), "\r", "Enter once, from the paste");
    c.says("\r\nsw1#");
    assert_eq!(c.after(100), "end");
    c.cx.simulate_keystrokes("escape");
    assert_eq!(
        c.last_note(),
        "The paste stopped inside line 3 of 3. The start of that line was sent."
    );
}

/// A pager in the middle: its keys are the user's, and the paste goes on by itself at the prompt.
#[gpui::test]
fn a_program_that_asks_gets_its_answer(cx: &mut TestAppContext) {
    let mut c = Console::new(cx, waits(PasteWait::Prompt));
    c.paste("sh run\nend\n");
    assert_eq!(c.after(100), "sh run");
    c.says("sh run");
    assert_eq!(c.after(100), "\r");
    c.says("\r\nhostname sw1\r\n --More-- ");
    c.cx.simulate_keystrokes("q");
    assert_eq!(c.after(10_500), "");
    c.cx.simulate_keystrokes("q");
    assert_eq!(c.after(0), "q");
    c.says("\r\nsw1#");
    assert_eq!(c.after(300), "end");
}

#[gpui::test]
fn the_end_of_the_session_and_a_lock_end_it(cx: &mut TestAppContext) {
    let mut c = Console::new(cx, every(1000));
    c.paste("one\ntwo\nthree\n");
    assert_eq!(c.after(0), "one\r");
    c.term.update(c.cx, |t, _| t.lock_input_for_test(true));
    assert_eq!((c.after(1500), c.state()), (String::new(), None));
    assert_eq!(c.last_note(), "The paste stopped after line 1 of 3.");
    c.term.update(c.cx, |t, _| t.lock_input_for_test(false));

    c.paste("one\ntwo\n");
    assert_eq!(c.after(0), "one\r");
    let (_, other) = std::io::pipe().expect("pipe");
    drop(std::mem::replace(&mut c.feed, other));
    c.term.update(c.cx, |t, _| t.session.shut_down());
    settle(c.cx);
    assert_eq!((c.after(1500), c.state()), (String::new(), None));
    assert_eq!(c.last_note(), "The paste stopped after line 1 of 2.");
}

/// The whole group's paste is stopped in another pane: one that is for this pane alone isn't that one.
#[gpui::test]
fn the_stop_of_the_group_leaves_a_paste_of_its_own(cx: &mut TestAppContext) {
    let mut c = Console::new(cx, every(100));
    for alone in [true, false] {
        c.term.update(c.cx, |t, cx| {
            if alone {
                t.pasted("one\ntwo\n", false, true, cx);
            } else {
                t.send_paste("one\ntwo\n", false, cx);
            }
            t.stop_group_paste(cx);
        });
        let want = if alone { "one\rtwo\r" } else { "one\r" };
        assert_eq!(c.after(2000), want);
    }
}

/// Text for this pane alone waits at its prompt until a line break runs it, or it is cancelled or deleted. At any pace, and
/// not by a line break in a bracketed paste.
#[gpui::test]
fn a_line_for_this_pane_waits_until_it_is_run(cx: &mut TestAppContext) {
    enum Do {
        Here(&'static str),
        All(&'static str),
        Key(u8),
        Other(u8),
    }
    use Do::*;
    let mut c = Console::new(cx, every(0));
    let steps = [
        (Here("a"), true),
        (All("b"), true),
        (All("c\nd"), false),
        (Here("a\nb\n"), false),
        (Here("a\nb"), true),
        (Key(b'x'), true),
        // Ctrl+U: not every shell clears the line with it (cmd.exe, PowerShell), and nobody says which one this is.
        (Key(21), true),
        (Other(21), true),
        (Key(3), false),
        (Here("a"), true),
        (Key(b'\n'), false),
        (Here("a"), true),
        (Key(3), false),
        (Here("a"), true),
        (Other(b'\r'), false),
    ];
    let in_a_block = [
        (Here("a\nb\n"), true),
        (All("c\nd\n"), true),
        (Key(b'\r'), false),
    ];
    for ms in [0, 10] {
        c.term.update(c.cx, |t, cx| t.set_options(every(ms), cx));
        for (mode, steps) in [("l", &steps[..]), ("h", &in_a_block)] {
            c.says(&format!("\x1b[?2004{mode}"));
            for (i, (what, waits)) in steps.iter().enumerate() {
                c.term.update(c.cx, |t, cx| match *what {
                    Here(text) => t.pasted(text, false, true, cx),
                    All(text) => t.send_paste(text, false, cx),
                    Key(k) => {
                        t.typed(vec![k], cx);
                    }
                    Other(k) => t.send_input(&[k], cx),
                });
                c.after(200);
                assert_eq!(c.state(), None);
                let flag = c.term.read_with(c.cx, |t, _| t.alone_line_for_test());
                assert_eq!(flag, *waits, "{ms} ms, {mode}, step {i}");
            }
        }
    }
    // Deleted, character by character.
    c.term.update(c.cx, |t, cx| {
        t.set_options(every(0), cx);
        t.typed(vec![3], cx);
        t.pasted("ab", false, true, cx);
        t.typed(vec![0x7f], cx);
        assert!(t.alone_line_for_test());
        t.typed(vec![0x7f], cx);
        assert!(!t.alone_line_for_test());
        // Also when Tab was used in the session.
        t.typed(b"l\t\r".to_vec(), cx);
        t.pasted("a", false, true, cx);
        t.typed(vec![0x7f], cx);
        assert!(!t.alone_line_for_test());
    });
    // Stopped: between two lines nothing waits, in a bracketed paste all of it does.
    c.term.update(c.cx, |t, cx| t.set_options(every(1000), cx));
    for (mode, waits) in [("l", false), ("h", true)] {
        c.says(&format!("\x1b[?2004{mode}"));
        let text = "one\ntwo\nthree\n";
        c.term.update(c.cx, |t, cx| t.pasted(text, false, true, cx));
        while c.state().is_some_and(|(line, ..)| line == 0) {
            c.after(100);
        }
        c.term.update(c.cx, |t, cx| t.typed(vec![0x1b], cx));
        assert_eq!(c.state(), None);
        let flag = c.term.read_with(c.cx, |t, _| t.alone_line_for_test());
        assert_eq!(flag, waits, "stopped, {mode}");
    }
}

/// The group's Enter ran the line, then its paste is stopped in the first line: nothing of this pane's own is left. Without
/// that Enter it still stands there.
#[gpui::test]
fn a_line_the_group_ran_does_not_come_back(cx: &mut TestAppContext) {
    let slowly = TerminalOptions {
        paste_block: Some(1),
        paste_block_ms: Some(1000),
        ..Default::default()
    };
    let mut c = Console::new(cx, slowly);
    for ran in [true, false] {
        c.term.update(c.cx, |t, cx| {
            t.pasted("ab", false, true, cx);
            if ran {
                t.send_input(b"\r", cx);
            }
            t.send_paste("xyz\n", false, cx);
        });
        let mut sent = String::new();
        while !sent.contains('x') {
            sent += &c.after(100);
        }
        assert_eq!(sent, if ran { "ab\rx" } else { "abx" });
        c.term.update(c.cx, |t, cx| t.typed(vec![0x1b], cx));
        assert_eq!(c.state(), None);
        let flag = c.term.read_with(c.cx, |t, _| t.alone_line_for_test());
        assert_eq!(flag, !ran);
    }
}

/// Right after a tab closed under the user's fingers nothing is inserted, and that is said.
#[gpui::test]
fn an_insert_after_a_tab_closed_says_why_not(cx: &mut TestAppContext) {
    let c = Console::new(cx, every(0));
    let insert = |c: &mut Console| c.term.update(c.cx, |t, cx| t.insert_here("ls", cx));
    let mut c = c;
    c.cx.update(|_, cx| crate::held_key::rest(cx));
    let why = insert(&mut c).expect_err("dropped");
    assert!(why.contains("just closed"), "{why}");
    c.cx.update(|_, cx| crate::held_key::rested(cx));
    assert_eq!(insert(&mut c), Ok(()));
    assert_eq!(c.after(0), "ls");
}

/// What the others typed goes with their paste that is stopped, and the pane says so. Once.
#[gpui::test]
fn what_is_dropped_with_the_groups_paste_is_said(cx: &mut TestAppContext) {
    let mut c = Console::new(cx, every(100));
    let dropped = "What came from the other panes during this paste was not sent here.";
    let start = |c: &mut Console| {
        c.term.update(c.cx, |t, cx| {
            t.notes.clear();
            t.pasted("one\ntwo\n", false, true, cx);
        });
    };
    start(&mut c);
    c.term.update(c.cx, |t, cx| t.stop_group_paste(cx));
    assert_eq!(c.last_note(), "", "nothing waited");
    c.term.update(c.cx, |t, cx| {
        t.send_input(b"ls\r", cx);
        t.send_input(b"\x03", cx);
        t.send_input(b"\x03", cx);
    });
    assert_eq!(c.last_note(), dropped);
    assert_eq!(c.after(2000), "one\rtwo\r");
    // Stopped here, the group's goes, too.
    start(&mut c);
    c.term.update(c.cx, |t, cx| {
        t.send_paste("three\nfour\n", false, cx);
        t.typed(vec![0x1b], cx);
    });
    let notes = (c.term).read_with(c.cx, |t, _| {
        t.notes.iter().map(|n| n.text.clone()).collect::<Vec<_>>()
    });
    assert_eq!(notes, ["The paste stopped after line 1 of 2.", dropped]);
}

/// Other panes of the group: their keys come after the paste, in order; their stop stops it here.
#[gpui::test]
fn keys_from_other_panes_follow_the_paste(cx: &mut TestAppContext) {
    let mut c = Console::new(cx, every(100));
    c.term.update(c.cx, |t, cx| {
        t.send_paste("one\ntwo\n", false, cx);
        t.send_input(b"l", cx);
        t.send_input(b"s\r", cx);
    });
    assert_eq!(c.after(2000), "one\rtwo\rls\r");
    c.term.update(c.cx, |t, cx| {
        t.send_paste("one\ntwo\n", false, cx);
        t.send_input(b"\x03", cx);
    });
    assert_eq!(c.after(2000), "one\r");
}

/// Number 26, finding 6: what was typed before the connection was lost isn't on the new one's line.
#[gpui::test]
fn a_new_connection_begins_with_an_empty_line(cx: &mut TestAppContext) {
    let c = Console::new(cx, every(0));
    c.term.update(c.cx, |t, cx| {
        t.typed(b"half".to_vec(), cx);
        assert_eq!(t.line_buf.sure_text(), Some("half"));
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(|| Err(std::io::Error::other("no"))),
        };
        let identity = t.identity.clone();
        t.restart(Launch::Stream(spec), identity, cx)
            .expect("started");
        assert_eq!(t.line_buf.sure_text(), Some(""));
        assert!(t.asked.is_none(), "nothing was typed there yet");
    });
}
