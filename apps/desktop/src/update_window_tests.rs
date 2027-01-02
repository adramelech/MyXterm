//! The window about a new version, in the real window with a throw-away profile.

use super::super::close_guard_ui_tests::live_tab;
use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use myxterm_update::metadata::Severity;
use myxterm_update::target::InstallKind;
use myxterm_update::{check, metadata, url::HttpsUrl, verify, version};

const CHILD: &str = "workspace::update_window::tests::";

/// A verified offer.
pub(crate) fn found(v: &str, severity: Severity, notes: &str, url: &str) -> Box<check::Found> {
    let release = metadata::Release {
        channel: metadata::Channel::Stable,
        version: version::parse(v).expect("version"),
        date: 1_801_000_000,
        expires: 0,
        notes: notes.into(),
        notes_url: Some(HttpsUrl::parse(url).expect("url")),
        severity,
        advisories: Vec::new(),
        min_safe_version: None,
        x_server_stop: None,
        targets: Default::default(),
        provenance: None,
    };
    let signer = verify::Signer {
        fingerprint: "f".into(),
        short: "f".into(),
        seq: 1,
    };
    Box::new(check::Found {
        verified: verify::Verified {
            release,
            signer,
            new_key_state: None,
            trusted_comment: String::new(),
        },
        metadata: Vec::new(),
        signature: String::new(),
        source: "example.org".into(),
        target_id: None,
        failed_here: false,
    })
}

/// As if a check had found `v`, on a copy that installs updates by itself.
fn offer(ws: &mut Workspace, v: &str, cx: &mut Context<Workspace>) {
    let notes: Vec<String> = (1..=40).map(|i| format!("- Change {i}")).collect();
    ws.upd.found = Some(found(
        v,
        Severity::None,
        &notes.join("\n"),
        "https://example.org/notes",
    ));
    ws.upd.unavailable = None;
    ws.upd.elevated = false;
    ws.upd.kind = InstallKind::AppImage {
        file: "/opt/MyXterm.AppImage".into(),
    };
    cx.notify();
}

/// The window of a demo copy, for the pictures, which are drawn on macOS only.
#[cfg(target_os = "macos")]
pub(crate) fn for_picture(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    offer(ws, "9.1.0", cx);
    ws.upd.found = Some(found(
        "9.1.0",
        Severity::None,
        "Added\n- App lock: a PIN or the system's unlock after some minutes without a key.\n- Remote desktops on several monitors, also through an RD Gateway.\n- Files of a session open in your own editor and are sent back when you save.\n- Record a terminal and play it again later.\n- A queue for transfers, with a limit for the speed.\n- Thai, Vietnamese and Japanese.\n\nChanged\n- The session list starts twice as fast with ten thousand sessions.\n- A new version is shown in a window of its own, once.\n\nFixed\n- SSH servers that are slow to answer the sign-in.\n- Copying from a remote desktop with several lines.\n- The Files panel keeps its width.\n- Tabs that were moved to another window come back there.\n- Serial lines on Windows with more than nine ports.",
        "https://myxterm.org/news",
    ));
    ws.upd_win_ready = true;
}

fn shown(cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.debug_bounds("upd-win").is_some()
}

fn wait(ms: u64, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(ms));
    cx.run_until_parked();
}

fn click(what: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(what).expect(what).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

#[test]
fn a_new_version_is_shown_once_also_after_a_restart() {
    in_profile(&format!("{CHILD}once_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_new_version_is_shown_once_also_after_a_restart"]
fn once_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    cx.update(|window, _| window.activate_window());
    ws.update(cx, |ws, cx| {
        ws.toasts.clear();
        offer(ws, "9.1.0", cx)
    });
    assert!(!shown(cx), "not before the tabs are back");
    wait(1000, cx);
    assert!(shown(cx));
    assert!(
        ws.read_with(cx, |ws, _| ws.toasts.is_empty()),
        "no toast beside it"
    );
    let seen = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| {
            ws.upd.state.window.as_ref().map(|w| w.version.clone())
        })
    };
    assert_eq!(seen(&ws, cx).as_deref(), Some("9.1.0"));
    // A press that was aimed at what was there before does nothing; then Later closes it, and the small mark stays.
    click("upd-win-later", cx);
    assert!(shown(cx), "too early");
    wait(600, cx);
    click("upd-win-later", cx);
    assert!(!shown(cx));
    assert!(ws.read_with(cx, |ws, _| ws.upd.indicator().is_some()));
    assert_eq!(
        ws.read_with(cx, |ws, _| ws.upd.state.decisions.clone()),
        Default::default()
    );
    // The next check finds it again, the next start too.
    ws.update(cx, |ws, cx| offer(ws, "9.1.0", cx));
    assert!(!shown(cx));
    let (next, cx) = cx.cx.add_window_view(Workspace::new);
    cx.update(|window, _| window.activate_window());
    next.update(cx, |ws, cx| offer(ws, "9.1.0", cx));
    wait(1000, cx);
    assert!(!shown(cx), "after a restart");
    // A newer one is new. Skipped, it is gone with its mark.
    next.update(cx, |ws, cx| offer(ws, "9.2.0", cx));
    assert!(shown(cx));
    wait(600, cx);
    click("upd-win-skip", cx);
    assert!(!shown(cx));
    next.read_with(cx, |ws, _| {
        assert_eq!(ws.upd.state.decisions.skipped, ["9.2.0"]);
        assert!(ws.upd.indicator().is_none());
    });
}

#[test]
fn the_window_waits_for_dialogs_and_questions() {
    in_profile(&format!("{CHILD}waits_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_window_waits_for_dialogs_and_questions"]
fn waits_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    cx.update(|_, cx| cx.bind_keys(crate::key_bindings()));
    wait(1000, cx);
    // A sheet, then the command box.
    ws.update_in(cx, |ws, window, cx| {
        ws.open_editor(None, Vec::new(), window, cx);
        offer(ws, "9.1.0", cx);
    });
    assert!(!shown(cx), "over the session editor");
    ws.update_in(cx, |ws, window, cx| {
        ws.editor = None;
        ws.open_palette(window, cx);
    });
    assert!(!shown(cx), "over the command box");
    // A paste of several lines asks.
    let key = ws.update_in(cx, |ws, window, cx| {
        ws.palette = None;
        let key = live_tab(ws, "db1", None, cx);
        let i = ws.tab_index(key).expect("open");
        ws.activate(i, window, cx);
        key
    });
    let view = ws.read_with(cx, |ws, _| {
        match &ws.tabs[ws.tab_index(key).expect("open")] {
            Tab::Terminal(t) => t.pane().view.clone(),
            _ => panic!("a terminal"),
        }
    });
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("reboot\nreboot\n".into()));
    let paste = crate::platform::key("cmd-v", "ctrl-shift-v");
    view.update_in(cx, |v, window, cx| {
        window.focus(&v.focus_handle(cx), cx);
    });
    ws.update(cx, |ws, _| ws.upd.found = None);
    cx.simulate_keystrokes(paste);
    ws.update(cx, |ws, cx| offer(ws, "9.1.0", cx));
    assert!(
        view.read_with(cx, |v, cx| v.has_question(cx)),
        "the paste card"
    );
    assert!(!shown(cx), "over a question");
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.upd.state.window, None, "not seen")
    });
    cx.simulate_keystrokes("escape");
    assert!(!view.read_with(cx, |v, cx| v.has_question(cx)));
    assert!(shown(cx), "afterwards");
    // A question that comes while it is open has the place.
    view.update_in(cx, |v, window, cx| window.focus(&v.focus_handle(cx), cx));
    cx.simulate_keystrokes(paste);
    assert!(!shown(cx));
    cx.simulate_keystrokes("escape");
    assert!(shown(cx), "and it comes back");
}

/// Review 1.0.2 S4: not for a moment, in no pane of the tab.
#[test]
fn the_window_never_covers_production() {
    in_profile(&format!("{CHILD}prod_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_window_never_covers_production"]
fn prod_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    cx.update(|window, _| window.activate_window());
    wait(1000, cx);
    let [prod, lab] = [Some("prod"), None].map(|env| {
        ws.update_in(cx, |ws, window, cx| {
            let key = live_tab(ws, env.unwrap_or("lab"), env, cx);
            let i = ws.tab_index(key).expect("open");
            ws.activate(i, window, cx);
            key
        })
    });
    let go = |key, cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, cx| {
            let i = ws.tab_index(key).expect("open");
            ws.activate(i, window, cx);
        })
    };
    go(prod, cx);
    ws.update(cx, |ws, cx| offer(ws, "9.1.0", cx));
    assert!(!shown(cx), "over a PROD pane");
    wait(5000, cx);
    assert!(!shown(cx), "nor later");
    ws.read_with(cx, |ws, cx| {
        assert_eq!(ws.upd.state.window, None, "not seen");
        assert!(
            ws.command_blocked(MAIN_STRIP, "a-answer-update", cx)
                .is_some()
        );
    });
    go(lab, cx);
    assert!(shown(cx), "it has waited");
    go(prod, cx);
    assert!(!shown(cx), "it makes way");
    go(lab, cx);
    assert!(shown(cx), "and is not lost");
    // One PROD pane beside another is enough.
    ws.update_in(cx, |ws, window, cx| {
        ws.join_tab_into(prod, lab, window, cx);
        let i = ws.tab_index(lab).expect("open");
        let Tab::Terminal(t) = &ws.tabs[i] else {
            panic!("a terminal")
        };
        assert_eq!(t.panes.len(), 2, "joined");
    });
    go(lab, cx);
    assert!(!shown(cx), "a split with a PROD pane");
}

#[test]
fn the_window_leaves_the_keyboard_to_the_terminal() {
    in_profile(&format!("{CHILD}keys_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_window_leaves_the_keyboard_to_the_terminal"]
fn keys_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    wait(1000, cx);
    let view = ws.update_in(cx, |ws, window, cx| {
        let key = live_tab(ws, "db1", None, cx);
        let i = ws.tab_index(key).expect("open");
        ws.activate(i, window, cx);
        match &ws.tabs[i] {
            Tab::Terminal(t) => t.pane().view.clone(),
            _ => panic!("a terminal"),
        }
    });
    let written = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| {
            String::from_utf8_lossy(v.written_for_test()).into_owned()
        })
    };
    cx.simulate_input("ls");
    ws.update(cx, |ws, cx| offer(ws, "9.1.0", cx));
    assert!(!shown(cx), "in the middle of a line");
    // Each key starts the pause again, and it comes by itself at its end.
    wait(6000, cx);
    cx.simulate_input(" ");
    wait(6000, cx);
    assert!(!shown(cx), "6 seconds after the last key");
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.upd.state.window, None, "not seen")
    });
    wait(4000, cx);
    assert!(shown(cx), "10 seconds after the last key");
    // Once it is there it stays, and the keys are still the terminal's.
    cx.simulate_input("-l");
    assert!(shown(cx));
    wait(600, cx);
    cx.simulate_keystrokes("enter escape");
    assert_eq!(written(cx), "ls -l\r\u{1b}");
    assert!(shown(cx), "Esc was the terminal's");
    // From the command box its buttons have the keyboard, and Later gives it back.
    let can = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, cx| {
            ws.command_blocked(MAIN_STRIP, "a-answer-update", cx)
        })
    };
    assert_eq!(can(cx), None);
    ws.update_in(cx, |ws, window, cx| ws.open_palette(window, cx));
    cx.simulate_input("update window");
    cx.simulate_keystrokes("enter");
    assert!(shown(cx));
    cx.simulate_keystrokes("escape");
    assert!(!shown(cx), "Later");
    assert!(can(cx).is_some());
    cx.simulate_input("x");
    assert_eq!(written(cx), "ls -l\r\u{1b}x");
    ws.update(cx, |ws, cx| offer(ws, "9.2.0", cx));
    assert!(!shown(cx), "the next one waits, too");
    wait(10_000, cx);
    assert!(shown(cx));
    wait(600, cx);
    // On the Hosts page the filter has the keyboard; an Esc that it doesn't need is Later.
    ws.update_in(cx, |ws, window, cx| ws.activate(0, window, cx));
    assert!(shown(cx));
    cx.simulate_input("host");
    assert!(shown(cx));
    cx.simulate_keystrokes("escape escape");
    assert!(!shown(cx));
}

#[test]
fn the_window_takes_a_keyboard_that_nothing_has() {
    in_profile(&format!("{CHILD}focus_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_window_takes_a_keyboard_that_nothing_has"]
fn focus_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    cx.update(|_, cx| cx.bind_keys(crate::key_bindings()));
    cx.simulate_resize(gpui::size(px(640.0), px(400.0)));
    wait(1000, cx);
    ws.update_in(cx, |ws, window, cx| {
        window.focus(&ws.focus, cx);
        offer(ws, "9.1.0", cx);
    });
    assert!(shown(cx));
    // A small window and a long list: everything is in sight, the list scrolls.
    let all = cx.debug_bounds("upd-win").expect("window");
    for part in [
        "upd-win-notes",
        "upd-win-all",
        "upd-win-skip",
        "upd-win-update",
    ] {
        let b = cx.debug_bounds(part).expect(part);
        assert!(
            all.contains(&b.origin) && all.contains(&b.bottom_right()),
            "{part}"
        );
    }
    assert!(all.top() > px(0.0) && all.bottom() < px(400.0));
    // Tab: All changes, Skip, Later. Enter there is Later.
    cx.simulate_keystrokes("enter");
    assert!(shown(cx), "Enter alone chooses nothing");
    wait(600, cx);
    cx.simulate_keystrokes("tab tab tab enter");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").expect("a key"),
    });
    assert!(!shown(cx));
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.upd.state.decisions, Default::default());
        assert!(matches!(ws.upd.phase, Phase::Idle));
    });
}

#[test]
fn update_does_what_the_updates_tab_does() {
    in_profile(&format!("{CHILD}update_child"));
}

/// Offline after the window came up, so that nothing is really downloaded.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by update_does_what_the_updates_tab_does"]
fn update_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    wait(1000, cx);
    crate::offline::apply(true);
    ws.update(cx, |ws, cx| offer(ws, "9.1.0", cx));
    assert!(!shown(cx), "offline");
    crate::offline::apply(false);
    ws.update(cx, |ws, cx| {
        ws.upd.answer(false);
        cx.notify();
    });
    assert!(!shown(cx), "checks off");
    ws.update(cx, |ws, cx| {
        ws.upd.answer(true);
        ws.upd.policy.checks = Some("off".into());
        cx.notify();
    });
    assert!(!shown(cx), "policy");
    ws.update(cx, |ws, cx| {
        ws.upd.policy.checks = None;
        cx.notify();
    });
    assert!(shown(cx));
    wait(600, cx);
    crate::offline::apply(true);
    let phase = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| match &ws.upd.phase {
            Phase::Failed(why) => why.clone(),
            other => format!("{other:?}"),
        })
    };
    click("upd-win-update", cx);
    assert!(!shown(cx));
    let from_window = phase(cx);
    ws.update(cx, |ws, cx| {
        assert!(matches!(ws.tabs[ws.active_of(MAIN_STRIP)], Tab::Updates));
        ws.upd.phase = Phase::Idle;
        ws.updates_download(false, cx);
    });
    assert_ne!(from_window, "Idle");
    assert_eq!(phase(cx), from_window);
    crate::offline::apply(false);
}

#[test]
fn the_updates_tab_counts_as_seen() {
    in_profile(&format!("{CHILD}tab_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_updates_tab_counts_as_seen"]
fn tab_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 2);
    cx.update(|window, _| window.activate_window());
    wait(1000, cx);
    ws.update_in(cx, |ws, window, cx| {
        ws.open_updates(window, cx);
        offer(ws, "9.1.0", cx);
    });
    assert!(!shown(cx));
    ws.update_in(cx, |ws, window, cx| ws.activate(0, window, cx));
    assert!(!shown(cx), "the tab said it");
    // A copy of a package manager: its command, and no Update.
    ws.update(cx, |ws, cx| {
        offer(ws, "9.2.0", cx);
        ws.upd.kind = InstallKind::Deb;
    });
    assert!(shown(cx));
    assert!(cx.debug_bounds("upd-win-update").is_none());
    assert!(cx.debug_bounds("upd-win-later").is_some());
}
