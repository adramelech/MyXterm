use super::super::scrollbar_tests::{Wire, settle, test_stream};
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use myxterm_sessions::{Engine, RootPassword};
use myxterm_ssh::HopLabel;
use myxterm_sshterm::{Connected, HopSummary, Request};
use std::io::Write as _;

const KEY: &str = "SHA256:known";
const RANDOM: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];
const SUDO: &str = "[MyXterm 0102030405060708] password for ops: ";

fn target(command: &str) -> crate::connect::SshTarget {
    let mut t = crate::connect::parse("ops@web-1.example").expect("target");
    t.options.engine = Some(Engine::Builtin);
    t.options.remote_command = Some(command.into());
    t.options.root_password = Some(RootPassword {
        credential: "c-1".into(),
        keys: vec![KEY.into()],
        unsure: false,
    });
    t
}

struct Host(Entity<TerminalView>);
impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // As every window's root (BUG-241).
        crate::held_key::guard(div().size_full()).child(self.0.clone())
    }
}

struct Pane<'a> {
    term: Entity<TerminalView>,
    wire: Wire,
    feed: std::io::PipeWriter,
    tx: tokio::sync::mpsc::Sender<Request>,
    cx: &'a mut VisualTestContext,
}

impl<'a> Pane<'a> {
    /// A pane that signs in with the built-in engine and becomes root with `sudo -i`.
    fn new(prod: bool, cx: &'a mut TestAppContext) -> Pane<'a> {
        // The stream is read on a thread of its own, which wakes the pane.
        cx.executor().allow_parking();
        let (spec, wire, feed) = test_stream();
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        let mut t = target("sudo -i");
        t.root = Some((How::Sudo, Mark::new(RANDOM)));
        let (host, cx) = cx.add_window_view(|window, cx| {
            let term = TerminalView::open_engine(spec, Identity::Ssh(t), rx, prod, cx).expect("v");
            term.update(cx, |v, _| {
                v.bind_session(Some("s-1".into()), prod, prod.then(|| "prod".into()));
            });
            window.focus(&term.focus_handle(cx), cx);
            Host(term)
        });
        cx.simulate_resize(gpui::size(px(1000.0), px(600.0)));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let term = host.read_with(cx, |h, _| h.0.clone());
        Pane {
            term,
            wire,
            feed,
            tx,
            cx,
        }
    }

    fn sign_in(&mut self, key: &str, known: bool) {
        let hop = HopSummary {
            label: HopLabel {
                index: 0,
                count: 1,
                host: "web-1.example".into(),
                port: 22,
                user: "ops".into(),
            },
            algorithm: "ssh-ed25519".into(),
            fingerprint: key.into(),
            known,
            certificate_hold: None,
            method: "publickey",
            legacy: Vec::new(),
        };
        let up = Request::Connected(Connected { hops: vec![hop] });
        self.tx.try_send(up).expect("queue");
        settle(self.cx);
    }

    fn says(&mut self, text: &str) {
        self.feed.write_all(text.as_bytes()).expect("feed");
        settle(self.cx);
        self.wait(400);
    }

    fn wait(&mut self, ms: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(ms));
        self.cx.run_until_parked();
    }

    fn click_in_terminal(&mut self) {
        let at = (self.term).read_with(self.cx, |t, _| t.bounds.expect("laid out").center());
        self.cx.simulate_click(at, Modifiers::default());
        self.wait(400);
    }

    fn button(&mut self) -> bool {
        self.cx.debug_bounds("root-send").is_some()
    }

    fn press(&mut self) {
        let at = self.cx.debug_bounds("root-send").expect("button").center();
        self.cx.simulate_click(at, Modifiers::default());
    }

    fn sent(&self) -> String {
        String::from_utf8_lossy(&self.wire.0.lock().expect("wire")).into_owned()
    }
}

#[gpui::test]
fn the_button_comes_with_the_question_and_only_for_somebody_who_is_there(cx: &mut TestAppContext) {
    let mut p = Pane::new(false, cx);
    p.sign_in(KEY, true);
    // The strip says what was started, whoever the server says it is.
    let who = p.term.read_with(p.cx, |v, cx| v.who_and_how(cx));
    assert!(who.contains("ops@web-1.example") && who.contains("sudo to root at sign-in"));
    p.says(SUDO);
    assert!(!p.button(), "nobody is known to be there");
    assert!(p.cx.debug_bounds("root-why").is_some());
    p.click_in_terminal();
    assert!(p.button());
    assert_eq!(p.sent(), "", "nothing is sent by itself");
    // A key is an answer of the person: no button any more.
    p.cx.simulate_input("x");
    p.wait(400);
    assert!(!p.button());
}

#[gpui::test]
fn another_key_or_a_new_one_gets_no_button(cx: &mut TestAppContext) {
    for (key, known) in [("SHA256:other", true), (KEY, false)] {
        let mut p = Pane::new(false, cx);
        p.term.update(p.cx, |v, cx| v.opened_by_hand(cx));
        p.sign_in(key, known);
        p.says(SUDO);
        p.click_in_terminal();
        assert!(!p.button(), "{key} {known}");
        assert!(p.term.read_with(p.cx, |v, _| v.root.step.is_none()));
    }
}

#[gpui::test]
fn other_questions_get_no_button(cx: &mut TestAppContext) {
    for line in [
        "Password: ",
        "[sudo] password for ops: ",
        "[MyXterm 0102030405060708] password for root: ",
        "[MyXterm 0102030405060708] password for ops: x",
        "\x1b[?1049h[MyXterm 0102030405060708] password for ops: ",
        "\x1b[?25l[MyXterm 0102030405060708] password for ops: ",
    ] {
        let mut p = Pane::new(false, cx);
        p.term.update(p.cx, |v, cx| v.opened_by_hand(cx));
        p.sign_in(KEY, true);
        p.says(line);
        assert!(!p.button(), "{line:?}");
    }
}

/// The vault's answer is written only while everything is as it was at the press.
#[gpui::test]
fn the_answer_of_the_vault_counts_for_the_moment_of_the_press_only(cx: &mut TestAppContext) {
    type Between = fn(&mut Pane);
    let cases: [(&str, Between, bool); 6] = [
        ("nothing", |_| {}, true),
        ("output", |p| p.says("\r\nSorry\r\n"), false),
        ("a key", |p| p.cx.simulate_input("y"), false),
        (
            "watch only",
            |p| p.term.update(p.cx, |v, cx| v.press_watch(cx)),
            false,
        ),
        (
            "PROD meanwhile",
            |p| {
                p.term
                    .update(p.cx, |v, cx| v.rebind_safety(true, Some("prod".into()), cx))
            },
            false,
        ),
        (
            "not on screen",
            |p| p.term.update(p.cx, |v, _| v.set_output_watch(true)),
            false,
        ),
    ];
    for (what, between, goes) in cases {
        let mut p = Pane::new(false, cx);
        p.term.update(p.cx, |v, cx| v.opened_by_hand(cx));
        p.sign_in(KEY, true);
        p.says(SUDO);
        assert!(p.button(), "{what}");
        p.wait(600);
        let pressed = p.term.update(p.cx, |v, cx| {
            let (m, now) = (v.root_moment(), cx.background_executor().now());
            let step = v.root.step.as_mut().expect("step");
            let Press::Go(pressed) = step.press(false, &m, now) else {
                panic!("{what}: not taken");
            };
            pressed
        });
        between(&mut p);
        p.wire.0.lock().expect("wire").clear();
        p.term.update(p.cx, |v, cx| {
            let got: Result<_, String> = Ok(myxterm_vault::Secret::from_slice(b"hunter2"));
            v.root_answer(got, &pressed, false, cx);
        });
        settle(p.cx);
        assert_eq!(p.sent(), if goes { "hunter2\r" } else { "" }, "{what}");
        assert!(!p.button() || !goes, "{what}: once");
    }
}

/// M12: on PROD the first press only asks, and one that comes too early is none.
#[gpui::test]
fn prod_asks_twice_and_early_presses_do_nothing(cx: &mut TestAppContext) {
    let mut p = Pane::new(true, cx);
    p.term.update(p.cx, |v, cx| v.opened_by_hand(cx));
    p.sign_in(KEY, true);
    p.says(SUDO);
    let armed =
        |p: &Pane| (p.term).read_with(p.cx, |v, _| v.root.step.as_ref().and_then(|s| s.offered()));
    p.press();
    assert_eq!(armed(&p), Some(false), "dead at first");
    p.wait(600);
    p.press();
    assert_eq!(armed(&p), Some(true));
    p.press();
    assert_eq!(armed(&p), Some(true), "a double-click is no second press");
    assert!(p.term.read_with(p.cx, |v, _| v.root.ask.is_none()));
    assert_eq!(p.sent(), "");
}

/// ROOT_PASSWORD_R2, B4: Enter that stays down on the button asks and doesn't answer, however long it is held; also on
/// X11, which reports a held key as pairs of up and down. A press of its own answers.
#[gpui::test]
fn on_prod_a_held_enter_is_one_press(cx: &mut TestAppContext) {
    let mut p = Pane::new(true, cx);
    p.term.update(p.cx, |v, cx| v.opened_by_hand(cx));
    p.sign_in(KEY, true);
    p.says(SUDO);
    p.wait(600);
    let armed =
        |p: &Pane| (p.term).read_with(p.cx, |v, _| v.root.step.as_ref().and_then(|s| s.offered()));
    // This session isn't saved, so what the second press comes to is a note.
    let answered = |p: &Pane| (p.term).read_with(p.cx, |v, _| v.break_note.is_some());
    let keystroke = gpui::Keystroke::parse("enter").expect("key");
    let up = gpui::KeyUpEvent {
        keystroke: keystroke.clone(),
    };
    let down = |held, p: &mut Pane| {
        p.cx.simulate_event(gpui::KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: held,
            prefer_character_input: false,
        });
        p.wait(100);
    };
    // The first press, from the keyboard: the button is the first stop that asks.
    for _ in 0..20 {
        p.cx.update(|window, cx| window.focus_next(cx));
        p.cx.run_until_parked();
        down(false, &mut p);
        if armed(&p) == Some(true) {
            break;
        }
        p.cx.simulate_event(up.clone());
        p.cx.run_until_parked();
        if armed(&p) == Some(true) {
            break;
        }
    }
    assert_eq!(armed(&p), Some(true), "it asks");
    for pairs in [false, true] {
        for _ in 0..20 {
            down(true, &mut p);
            if pairs {
                p.cx.simulate_event(up.clone());
            }
        }
        p.cx.simulate_event(up.clone());
        p.cx.run_until_parked();
        assert!(!answered(&p), "a repeat is no answer (pairs: {pairs})");
    }
    assert_eq!(armed(&p), Some(true));
    down(false, &mut p);
    p.cx.simulate_event(up);
    p.cx.run_until_parked();
    assert!(answered(&p), "a press of its own");
    assert_eq!(p.sent(), "");
}

/// A session that isn't saved here, or was changed, releases nothing.
#[gpui::test]
fn a_press_without_its_saved_session_sends_nothing(cx: &mut TestAppContext) {
    let mut p = Pane::new(false, cx);
    p.term.update(p.cx, |v, cx| v.opened_by_hand(cx));
    p.sign_in(KEY, true);
    p.says(SUDO);
    p.wait(600);
    p.press();
    settle(p.cx);
    assert_eq!(p.sent(), "");
    assert!(p.term.read_with(p.cx, |v, _| v.root.ask.is_none()));
}

#[test]
fn a_mark_is_made_only_where_a_password_may_be_offered() {
    let good = target("su -");
    let (how, a) = mark_for(&good, false).expect("offered");
    assert_eq!(how, How::Su);
    let (_, b) = mark_for(&good, false).expect("offered");
    assert_ne!(a, b, "each connection has its own");
    assert!(mark_for(&good, true).is_none(), "unattended");
    type Change = fn(&mut crate::connect::SshTarget);
    let changes: [(&str, Change); 6] = [
        ("no password chosen", |t| t.options.root_password = None),
        ("result unknown", |t| {
            t.options.root_password.as_mut().expect("root").unsure = true
        }),
        ("another command", |t| {
            t.options.remote_command = Some("su - oracle".into())
        }),
        ("the login shell", |t| t.options.remote_command = None),
        ("files only", |t| t.files = Some("x".into())),
        ("the system's ssh", |t| {
            t.options.engine = Some(Engine::System)
        }),
    ];
    for (what, change) in changes {
        // The App Store edition has the built-in engine only.
        if myxterm_paths::MAC_APP_STORE && what == "the system's ssh" {
            continue;
        }
        let mut t = target("su -");
        change(&mut t);
        assert!(mark_for(&t, false).is_none(), "{what}");
    }
    let files = good.for_files();
    assert!(files.root.is_none() && files.options.root_password.is_none());
}

/// M10: one place asks the vault for a password that goes into a terminal, with two callers: the button and the action.
/// Nothing that acts by itself or for others knows it.
#[test]
fn one_place_sends_and_only_a_press_gets_there() {
    let me = include_str!("root_password.rs");
    let me = me.split("#[cfg(test)]").next().expect("code");
    assert_eq!(me.matches("in_band: true").count(), 1);
    assert_eq!(me.matches(".press_root(").count(), 2);
    assert_eq!(me.matches(".root_answer(").count(), 1);
    let mut dirs = vec![std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src"
    ))];
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(dir).expect("src").flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
                continue;
            }
            let name = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            // who.rs only names them, in the table of who asks for a login.
            let test = name.ends_with("_tests.rs") || name == "who.rs";
            if !name.ends_with(".rs") || test || name.starts_with("root_password") {
                continue;
            }
            let src = std::fs::read_to_string(&p).expect("source");
            for word in ["press_root", "root_answer"] {
                assert!(!src.contains(word), "{name}: {word}");
            }
            // The editor sets the credential's own switch; nobody else asks for a release of this kind.
            let releases = src.split("Destination {").skip(1);
            for r in releases {
                let end = r.find('}').unwrap_or(r.len());
                assert!(!r[..end].contains("in_band: true"), "{name}");
            }
            let acts_by_itself = ["agent", "mcp", "runon", "run_on", "multi_input", "snippet"]
                .iter()
                .any(|w| name.starts_with(w))
                || name.starts_with("auto_reconnect");
            assert!(
                !acts_by_itself || !src.contains("SendRootPassword"),
                "{name} must not send it"
            );
        }
    }
}
