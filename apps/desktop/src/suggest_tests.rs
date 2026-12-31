//! Command suggestions in a real pane (TERM-147): a fake shell echoes and marks its prompts through the session's pipe.

use super::super::scrollbar_tests::{pane_fed, settle};
use super::*;
use gpui::{TestAppContext, VisualTestContext};
use std::io::Write as _;

const PROMPT: &str = "\x1b]133;A\x07me@lab $ \x1b]133;B\x07";
const HOST: &str = "telnet\n127.0.0.1\n23";

struct Shell<'a> {
    term: Entity<TerminalView>,
    feed: std::io::PipeWriter,
    cx: &'a mut VisualTestContext,
}

impl<'a> Shell<'a> {
    /// At a marked prompt, with `history` typed on this host, oldest first.
    fn new(cx: &'a mut TestAppContext, mode: Mode, history: &[&str]) -> Shell<'a> {
        Self::with_prompt(cx, mode, history, PROMPT)
    }

    fn with_prompt(
        cx: &'a mut TestAppContext,
        mode: Mode,
        history: &[&str],
        prompt: &str,
    ) -> Shell<'a> {
        set_mode(mode);
        // The reader thread delivers the output: not deterministic for the scheduler, so allowed here.
        cx.executor().allow_parking();
        let (term, _wire, feed, cx) = pane_fed(cx, b"");
        // As the workspace does.
        cx.update(|_, cx| {
            for h in history {
                add(h, Some(HOST), cx);
            }
            cx.subscribe(&term, |_, ev: &TerminalEvent, cx| {
                if let TerminalEvent::Command { text, here } = ev {
                    add(text, here.as_deref(), cx);
                }
            })
            .detach();
        });
        let mut s = Shell { term, feed, cx };
        s.says(prompt);
        s
    }

    /// Output of the remote side.
    fn says(&mut self, out: &str) {
        self.feed.write_all(out.as_bytes()).expect("feed");
        settle(self.cx);
    }

    /// Typed with the keyboard and echoed.
    fn types(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.says(text);
    }

    fn runs(&mut self, line: &str) {
        self.types(line);
        self.key("enter");
        self.says(&format!(
            "\r\n\x1b]133;C\x07out\r\n\x1b]133;D;0\x07{PROMPT}"
        ));
    }

    fn key(&mut self, key: &str) {
        self.cx.simulate_keystrokes(key);
        self.cx.run_until_parked();
    }

    fn open_list(&mut self) {
        self.term.update_in(self.cx, |t, window, cx| {
            t.suggest_command(&crate::SuggestCommand, window, cx)
        });
        self.cx.run_until_parked();
    }

    fn grey(&mut self) -> Option<String> {
        self.term.read_with(self.cx, |t, _| t.suggested_for_test())
    }

    fn list(&mut self) -> Option<(Vec<String>, usize)> {
        self.term
            .read_with(self.cx, |t, _| t.suggest_list_for_test())
    }

    fn note(&mut self) -> String {
        self.term
            .read_with(self.cx, |t, _| t.strip_note_for_test())
            .unwrap_or_default()
    }

    /// What was sent since the last call.
    fn sent(&mut self) -> String {
        self.term.update(self.cx, |t, _| {
            String::from_utf8_lossy(&std::mem::take(&mut t.written)).into_owned()
        })
    }
}

fn add(text: &str, here: Option<&str>, cx: &mut App) {
    crate::cmd_history::record(
        text,
        "s1".into(),
        "lab".into(),
        false,
        here.map(Into::into),
        cx,
    );
}

fn word_key() -> &'static str {
    if mac_keys() {
        "alt-right"
    } else {
        "ctrl-right"
    }
}

#[gpui::test]
fn the_rest_of_the_newest_command_shows_and_is_taken_without_enter(cx: &mut TestAppContext) {
    let mut s = Shell::new(cx, Mode::Typing, &["git log", "git status --short"]);
    assert_eq!(s.grey(), None, "nothing on an empty line");
    s.types("git ");
    assert_eq!(s.grey().as_deref(), Some("status --short"));
    // Not part of the terminal: neither what Copy and Save give nor what find searches.
    let text = s.term.read_with(s.cx, |t, _| t.text_for_test());
    assert!(
        text.contains("me@lab $ git") && !text.contains("status"),
        "{text:?}"
    );
    s.sent();
    s.key(word_key());
    assert_eq!(s.sent(), "status");
    assert_eq!(s.grey(), None, "not before its echo");
    s.says("status");
    assert_eq!(s.grey().as_deref(), Some(" --short"));
    s.key("right");
    assert_eq!(s.sent(), " --short", "and no Enter");
    s.says(" --short");
    assert_eq!(s.grey(), None);
    // The key is the shell's again.
    s.key("right");
    assert_eq!(s.sent(), "\x1b[C");
}

#[gpui::test]
fn end_takes_all_and_every_other_key_goes_to_the_shell(cx: &mut TestAppContext) {
    let mut s = Shell::new(cx, Mode::Typing, &["uptime"]);
    for (key, sent) in [
        ("shift-right", "\x1b[1;2C"),
        ("tab", "\t"),
        ("ctrl-e", "\x05"),
    ] {
        s.types("up");
        assert_eq!(s.grey().as_deref(), Some("time"), "{key}");
        s.sent();
        s.key(key);
        assert_eq!(s.sent(), sent);
        assert_eq!(s.grey(), None, "{key}: the line is not followed any more");
        s.key("ctrl-c");
        s.says(&format!("^C\r\n{PROMPT}"));
    }
    s.types("up");
    s.sent();
    s.key("end");
    assert_eq!(s.sent(), "time");
}

#[gpui::test]
fn production_and_admin_never_get_grey_text(cx: &mut TestAppContext) {
    let mut s = Shell::new(cx, Mode::Typing, &["systemctl restart nginx"]);
    s.types("sys");
    assert!(s.grey().is_some());
    s.sent();
    for (prod, admin) in [(true, false), (false, true)] {
        s.term.update(s.cx, |t, cx| {
            t.bind_session(Some("s1".into()), prod, prod.then(|| "prod".into()));
            t.admin_override = Some(admin);
            cx.notify();
        });
        s.cx.run_until_parked();
        assert_eq!(s.grey(), None);
        s.key("right");
        assert_eq!(s.sent(), "\x1b[C", "an arrow key stays an arrow key");
        s.key("ctrl-c");
        s.says(&format!("^C\r\n{PROMPT}"));
        s.types("sys");
        s.sent();
        // On its key, and the choice is only typed.
        s.open_list();
        assert_eq!(s.list().expect("list").0, ["systemctl restart nginx"]);
        s.key("enter");
        assert_eq!(s.sent(), "temctl restart nginx");
        s.key("ctrl-c");
        s.says(&format!("^C\r\n{PROMPT}"));
        s.types("sys");
        s.sent();
    }
}

/// Every place where what is typed is not known for sure: no grey text, no list, and Right is the shell's.
#[gpui::test]
fn nothing_shows_where_the_line_is_not_known(cx: &mut TestAppContext) {
    let quiet = |s: &mut Shell, why: &str| {
        assert_eq!(s.grey(), None, "{why}");
        s.open_list();
        assert!(s.list().is_none(), "{why}");
        assert!(!s.note().is_empty(), "{why}: the key says why");
    };
    let mut s = Shell::with_prompt(cx, Mode::Typing, &["uptime"], "me@lab $ ");
    s.types("up");
    quiet(&mut s, "a shell without marks");
    s.says(&format!("\r\n{PROMPT}"));
    s.key("ctrl-c");
    s.says(&format!("^C\r\n{PROMPT}"));
    // Echo off: the key is sent, the screen doesn't show it.
    s.cx.simulate_input("up");
    settle(s.cx);
    quiet(&mut s, "no echo");
    s.says("up");
    assert!(s.grey().is_some(), "the echo came");
    s.says("\x1b[?1049h\x1b[H$ up");
    quiet(&mut s, "a full-screen program");
    s.says("\x1b[?1049l");
    assert!(s.grey().is_some());
    // A program that asks: not a prompt.
    s.key("enter");
    s.says("\r\n\x1b]133;C\x07Name: ");
    s.types("up");
    quiet(&mut s, "a program's question");
    s.key("ctrl-c");
    s.says(&format!("^C\r\n{PROMPT}"));
    s.types("up");
    assert!(s.grey().is_some());
    s.term.update(s.cx, |t, cx| t.set_member(true, cx));
    s.cx.run_until_parked();
    quiet(&mut s, "several panes get the input");
    s.term.update(s.cx, |t, cx| t.set_member(false, cx));
    s.cx.run_until_parked();
    assert!(s.grey().is_some());
    s.key("left");
    s.says("\x1b[D");
    quiet(&mut s, "the cursor went back in the line");
}

/// fish and zsh-autosuggestions draw their own: ours stays away, also when theirs comes after ours was drawn.
#[gpui::test]
fn never_on_top_of_the_shells_own_suggestion(cx: &mut TestAppContext) {
    let mut s = Shell::new(cx, Mode::Typing, &["git status"]);
    s.types("gi");
    assert_eq!(s.grey().as_deref(), Some("t status"));
    s.sent();
    // It arrives, and Right is pressed before the next frame.
    s.feed
        .write_all(b"\x1b[90mt log\x1b[0m\x1b[5D")
        .expect("feed");
    let arrived = || s.term.read_with(s.cx, |t, _| t.session.at_prompt("gi"));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !arrived().is_some_and(|a| a.text_after) {
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    s.key("right");
    assert_eq!(s.sent(), "\x1b[C", "the shell takes its own");
    settle(s.cx);
    assert_eq!(s.grey(), None);
}

#[gpui::test]
fn commands_stay_on_their_host(cx: &mut TestAppContext) {
    let mut s = Shell::new(cx, Mode::Typing, &[]);
    s.cx.update(|_, cx| {
        add("uptime -p", Some("telnet\n127.0.0.2\n23"), cx);
        add("uptime -s", None, cx);
    });
    s.types("up");
    assert_eq!(
        s.grey(),
        None,
        "typed on another host, or nobody knows where"
    );
    s.key("ctrl-c");
    s.says(&format!("^C\r\n\x1b]7;file://lab/root\x07{PROMPT}"));
    s.runs("uptime");
    s.types("up");
    assert_eq!(s.grey().as_deref(), Some("time"));
    s.key("ctrl-c");
    s.says(&format!("^C\r\n{PROMPT}"));
    // On to the next host from here: its prompt may look the same and be marked too.
    s.runs("ssh web1");
    s.types("up");
    assert_eq!(s.grey(), None, "the pane may be on web1");
    s.open_list();
    assert!(s.list().is_none() && s.note().contains("another host"));
    s.key("ctrl-c");
    s.says(&format!("^C\r\n{PROMPT}"));
    // web1 reports nothing, and lab comes back in the folder it was in.
    s.says(&format!("logout\r\n\x1b]7;file://lab/root\x07{PROMPT}"));
    s.types("up");
    assert_eq!(s.grey().as_deref(), Some("time"), "back from a silent host");
    s.key("ctrl-c");
    s.says(&format!("^C\r\n{PROMPT}"));
    s.runs("ssh web1");
    s.runs("web1-only");
    s.says("\x1b]7;file://web1/root\x07");
    s.types("up");
    assert_eq!(s.grey(), None, "the shell says so itself");
    s.key("ctrl-c");
    s.says(&format!("^C\r\n\x1b]7;file://lab/root\x07{PROMPT}"));
    s.types("up");
    assert_eq!(s.grey().as_deref(), Some("time"), "home again");
    s.key("ctrl-c");
    s.says(&format!("^C\r\n{PROMPT}"));
    s.types("web1-");
    assert_eq!(s.grey(), None, "what was typed there stays there");
}

/// `ssh web1` typed while a command still runs: this host's next prompt comes before it.
#[gpui::test]
fn a_command_typed_ahead_leaves_the_host_too(cx: &mut TestAppContext) {
    let mut s = Shell::new(cx, Mode::Typing, &["uptime"]);
    s.says(&format!("\r\n\x1b]7;file://lab/root\x07{PROMPT}"));
    s.types("make");
    s.key("enter");
    s.says("\r\n\x1b]133;C\x07building\r\n");
    s.types("ssh web1");
    s.key("enter");
    s.says(&format!(
        "\r\n\x1b]7;file://lab/root\x07{PROMPT}ssh web1\r\n{PROMPT}"
    ));
    s.types("up");
    assert_eq!(s.grey(), None);
}

/// A line the keys don't tell (the shell's history, completion) can leave the host as well.
#[gpui::test]
fn a_recalled_command_that_leaves_the_host_is_seen(cx: &mut TestAppContext) {
    for (line, away) in [("ssh web1", true), ("ls -la", false), ("", true)] {
        let mut s = Shell::new(cx, Mode::Typing, &["uptime"]);
        s.key("up");
        s.says(line);
        s.key("enter");
        s.says(&format!("\r\n{PROMPT}"));
        s.types("up");
        assert_eq!(s.grey().is_none(), away, "{line:?}");
    }
}

#[gpui::test]
fn what_was_hidden_or_looks_secret_is_never_offered(cx: &mut TestAppContext) {
    let mut s = Shell::new(cx, Mode::Typing, &["mysql -u root -pS3cret"]);
    s.types("mys");
    assert_eq!(s.grey(), None);
    s.open_list();
    assert!(s.list().is_none());
    s.key("ctrl-c");
    s.says(&format!("^C\r\n{PROMPT}"));
    // Typed without an echo, then Enter: not recorded, so there is nothing to offer.
    s.cx.simulate_input("hunter2");
    settle(s.cx);
    s.key("enter");
    s.says(&format!("\r\n{PROMPT}"));
    s.types("hun");
    assert_eq!(s.grey(), None);
}

#[gpui::test]
fn the_list_types_the_chosen_command_and_closes_on_any_other_key(cx: &mut TestAppContext) {
    let mut s = Shell::new(cx, Mode::Key, &["ls", "git log", "git status"]);
    s.cx.update(|_, cx| set_snippets(vec!["git pull --rebase".into()], cx));
    s.types("git ");
    assert_eq!(s.grey(), None, "on a key only");
    s.sent();
    s.open_list();
    let all = ["git status", "git log", "git pull --rebase"].map(String::from);
    assert_eq!(s.list(), Some((all.to_vec(), 0)));
    assert!(s.cx.debug_bounds("suggest-list").is_some());
    s.key("down");
    s.key("down");
    s.key("down");
    s.key("up");
    assert_eq!(s.list().expect("list").1, 1);
    assert_eq!(s.sent(), "", "the list has these keys");
    s.key("enter");
    assert_eq!(s.sent(), "log", "without Enter");
    assert!(s.list().is_none());
    s.key("ctrl-c");
    s.says(&format!("log^C\r\n{PROMPT}"));
    s.sent();
    // Esc is the list's, any other key closes it and is typed as always.
    s.open_list();
    assert_eq!(s.list().expect("the newest commands").0[0], "git status");
    s.key("escape");
    assert!(s.list().is_none());
    assert_eq!(s.sent(), "");
    s.open_list();
    s.types("l");
    assert!(s.list().is_none());
    assert_eq!(s.sent(), "l");
    // The line changes under it (a job's message redraws the prompt).
    s.open_list();
    assert!(s.list().is_some());
    s.says("\r\n[1]+ Done\r\nme@lab $ l");
    assert!(s.list().is_none());
    s.key("enter");
    assert_eq!(s.sent(), "\r");
}

#[gpui::test]
fn off_means_nothing_happens(cx: &mut TestAppContext) {
    let mut s = Shell::new(cx, Mode::Off, &["uptime"]);
    s.types("up");
    assert_eq!(s.grey(), None);
    s.term.read_with(s.cx, |t, _| {
        assert!(t.sg.asked.is_none(), "nothing was looked up")
    });
    s.open_list();
    assert!(s.list().is_none());
    s.sent();
    s.key("right");
    assert_eq!(s.sent(), "\x1b[C");
    assert!(!terminal_key_context(true, true, false, false, false).contains(FLAG));
    assert!(terminal_key_context(true, true, false, true, false).contains(FLAG));
}

/// Whatever the paste guard would stop for is never offered, so taking a suggestion types it and nothing else.
#[test]
fn nothing_offered_would_wait_for_the_paste_guard() {
    for ch in (0..=0x10_FFFFu32).filter_map(char::from_u32) {
        if crate::paste_guard::is_hidden(ch) || crate::paste_guard::is_break(ch) {
            assert!(!suggest::offerable(&format!("echo {ch}x")), "{ch:?}");
        }
    }
}

#[test]
fn a_long_suggestion_is_cut_to_the_row() {
    assert_eq!(cut("status", 6).as_deref(), Some("status"));
    assert_eq!(cut("status", 5).as_deref(), Some("stat…"));
    assert_eq!(cut("日本語", 5).as_deref(), Some("日本…"));
    assert_eq!(cut("日本語", 4).as_deref(), Some("日…"));
    assert_eq!(cut("status", 2), None);
}

/// The cost of one key with a full history and many snippets, screen check included (budget 1 ms).
#[gpui::test]
fn one_key_costs_far_less_than_a_millisecond(cx: &mut TestAppContext) {
    let mut s = Shell::new(cx, Mode::Typing, &[]);
    s.cx.update(|_, cx| {
        for n in 0..1000 {
            add(
                &format!("kubectl --context lab -n team-{n} get pods"),
                Some(HOST),
                cx,
            );
        }
        set_snippets((0..2000).map(|n| format!("kubectl top {n}")).collect(), cx);
    });
    s.types("kubectl --context lab -n x");
    let spent = s.term.update(s.cx, |t, cx| {
        let n = 200u32;
        let start = std::time::Instant::now();
        for _ in 0..n {
            t.sg.asked = None;
            assert!(t.suggest_rest(cx).is_none());
        }
        start.elapsed() / n
    });
    println!("lookup and screen check: {spent:?}");
    let limit = if cfg!(debug_assertions) { 20 } else { 1 };
    assert!(spent < std::time::Duration::from_millis(limit), "{spent:?}");
}
