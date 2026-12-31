//! Settings that apply at the next start and the language offer (review TAB_LOOK_R1: M5 to M8, M12, S1 to S3), in the
//! real window with a throw-away profile.

use super::super::close_guard_ui_tests::live_tab;
use super::super::hosts_ui_tests::{in_profile, in_profile_with, open};
use super::super::quit_tests::{QUITS, RELAUNCHES};
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use std::sync::atomic::Ordering;

const CHILD: &str = "workspace::settings_restart::tests::";
const RU: [(&str, &str); 1] = [("MYXTERM_TEST_OS_LANG", "ru-RU")];

fn click(what: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(what).expect(what).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn shown(what: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(what).is_some()
}

fn language_row(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update_in(cx, |ws, window, cx| {
        let d = settings_page::SETTINGS
            .iter()
            .find(|d| d.id == "ui_language")
            .expect("a setting");
        ws.open_settings_at(d, window, cx)
    });
    cx.run_until_parked();
}

/// (quits, new copies started, sheet open).
fn state(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (usize, usize, bool) {
    let sheet = ws.read_with(cx, |ws, _| ws.upd_sheet.is_some());
    (
        QUITS.load(Ordering::SeqCst),
        RELAUNCHES.load(Ordering::SeqCst),
        sheet,
    )
}

/// The App Store edition has the new copy up before it quits; the others start it at the very end.
const UP_BEFORE: usize = crate::edition::STORE as usize;

/// The segment of `code` in the Language row.
fn segment(code: &str) -> &'static str {
    let i = crate::lang::choices_here()
        .iter()
        .position(|c| c.code == code)
        .expect("offered");
    format!("segment-set-ui-language-{i}").leak()
}

#[test]
fn a_chosen_language_says_saved_and_next_start_in_both_languages() {
    in_profile(&format!("{CHILD}pending_child"));
}

/// M8, M12: the row's words come from stored against running, in both languages; nothing else changes its language.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_chosen_language_says_saved_and_next_start_in_both_languages"]
fn pending_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    cx.simulate_resize(gpui::size(px(1280.0), px(1000.0)));
    language_row(&ws, cx);
    assert!(!shown("setting-saved-here-ui_language", cx));
    click(segment("ru"), cx);
    let both = |cx: &mut VisualTestContext| {
        (
            shown("setting-saved-here-ui_language", cx),
            shown("setting-saved-own-ui_language", cx),
            shown("setting-restart", cx),
        )
    };
    assert_eq!(both(cx), (true, true, true), "at the click");
    assert_eq!(crate::app_settings::load().0.ui_language, "ru", "saved");
    assert_eq!(myxterm_l10n::current(), Lang::En, "no live switch");
    let ru = myxterm_l10n::with_lang(Lang::Ru, saved_note);
    assert_ne!(ru, saved_note(), "the second line is Russian");
    // Closed and opened again: still so.
    ws.update_in(cx, |ws, window, cx| {
        let i = (ws.tabs.iter())
            .position(|t| matches!(t, Tab::Settings))
            .expect("tab");
        ws.request_close(vec![i], window, cx);
    });
    cx.run_until_parked();
    assert!(!shown("setting-row-ui_language", cx));
    language_row(&ws, cx);
    assert_eq!(both(cx), (true, true, true), "state, not a flash");
    // The running language again: nothing waits.
    click(segment("en"), cx);
    assert_eq!(both(cx), (false, false, false));
}

#[test]
fn a_settings_restart_asks_when_a_session_is_live() {
    in_profile(&format!("{CHILD}restart_live_child"));
}

/// M7: with a live session the button opens the sheet; Enter and Esc there end nothing; Tab and Space restart.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_settings_restart_asks_when_a_session_is_live"]
fn restart_live_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    cx.simulate_resize(gpui::size(px(1280.0), px(1000.0)));
    let key = ws.update(cx, |ws, cx| live_tab(ws, "db1", Some("prod"), cx));
    ws.update(cx, |ws, cx| ws.choose_language("ru", cx));
    language_row(&ws, cx);
    let alive = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, cx| {
            ws.live_panes(ws.tab_index(key).expect("open"), cx).0 == 1
        })
    };
    for key in ["enter", "escape", "space"] {
        click("setting-restart", cx);
        assert_eq!(state(&ws, cx), (0, 0, true));
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        assert_eq!(state(&ws, cx), (0, 0, false), "{key} is Later");
        assert!(alive(cx));
    }
    click("setting-restart", cx);
    cx.simulate_keystrokes("tab space");
    cx.run_until_parked();
    assert_eq!(state(&ws, cx), (1, UP_BEFORE, false), "Tab, Space");
    cx.cx.update(|app| app.shutdown());
    assert_eq!(RELAUNCHES.load(Ordering::SeqCst), 1, "a new copy starts");
}

#[test]
fn a_settings_restart_with_nothing_live_is_one_click() {
    in_profile(&format!("{CHILD}restart_idle_child"));
}

/// M7, S3: nothing live: at once. A waiting update, a transfer or an open editor is never passed over in silence.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_settings_restart_with_nothing_live_is_one_click"]
fn restart_idle_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    cx.simulate_resize(gpui::size(px(1280.0), px(1000.0)));
    ws.update(cx, |ws, cx| ws.choose_language("ru", cx));
    language_row(&ws, cx);
    // A version is waiting: the sheet names it.
    ws.update(cx, |ws, _| {
        // An administrator's MyXterm never installs by itself; CI's Windows runner is one.
        ws.upd.elevated = false;
        ws.upd.kind = myxterm_update::target::InstallKind::WindowsMsi;
        ws.upd.phase = crate::updates::Phase::Ready {
            version: "9.8.7".into(),
        };
        ws.upd.prepared = Some(crate::updates::Prepared::Swap { pairs: Vec::new() });
        assert!(ws.restart_version_note().expect("said").contains("9.8.7"));
    });
    click("setting-restart", cx);
    assert_eq!(state(&ws, cx), (0, 0, true));
    assert!(shown("restart-version", cx));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    ws.update(cx, |ws, _| ws.upd.prepared = None);
    // An open session editor: no restart from the sheet.
    ws.update_in(cx, |ws, window, cx| {
        ws.open_editor(None, Vec::new(), window, cx);
        ws.settings_restart(window, cx);
    });
    cx.run_until_parked();
    assert!(shown("upd-sheet-quit", cx) && !shown("upd-sheet-restart", cx));
    cx.simulate_keystrokes("tab space");
    cx.run_until_parked();
    assert_eq!(state(&ws, cx), (0, 0, false), "Tab stays on Later");
    ws.update_in(cx, |ws, window, cx| ws.close_editor(window, cx));
    cx.run_until_parked();
    click("setting-restart", cx);
    assert_eq!(state(&ws, cx), (1, UP_BEFORE, false), "at once");
    cx.cx.update(|app| app.shutdown());
    assert_eq!(RELAUNCHES.load(Ordering::SeqCst), 1);
    assert_eq!(crate::app_settings::load().0.after_restart, SETTINGS);
}

#[test]
fn every_way_out_asks_about_unsaved_text() {
    in_profile(&format!("{CHILD}unsaved_child"));
}

/// EDITOR_COMMANDER_R1 M2: text in an editor tab that isn't saved, and nothing else: no restart and no quit passes it over.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by every_way_out_asks_about_unsaved_text"]
fn unsaved_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    cx.executor().allow_parking();
    cx.simulate_resize(gpui::size(px(1280.0), px(1000.0)));
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("a.conf");
    std::fs::write(&file, "one\n").expect("write");
    let path = file.display().to_string();
    ws.update_in(cx, |ws, window, cx| {
        ws.open_text(Place::Local, &path, false, window, cx);
    });
    cx.run_until_parked();
    let tab = ws.read_with(cx, |ws, _| {
        (ws.tabs.iter())
            .find_map(|t| match t {
                Tab::Editor(v) => Some(v.clone()),
                _ => None,
            })
            .expect("open")
    });
    tab.update(cx, |v, cx| v.type_for_test("x", cx));
    cx.run_until_parked();
    type Way = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
    let ways: [(&str, Way); 6] = [
        ("setting", |ws, w, cx| ws.settings_restart(w, cx)),
        ("update", |ws, w, cx| ws.updates_restart_request(w, cx)),
        ("sheet", |ws, w, cx| {
            ws.upd_sheet = Some(update_view::UpdateSheet {
                mode: update_view::SheetMode::Revert,
                focus: SheetButton::RestartNow,
            });
            ws.sheet_act(crate::updates::SheetAction::RestartNow, w, cx);
        }),
        ("quit", |ws, w, cx| assert!(!ws.request_quit(w, cx))),
        ("tab", |ws, w, cx| {
            let i = (ws.tabs.iter()).position(|t| matches!(t, Tab::Editor(_)));
            ws.request_close(vec![i.expect("open")], w, cx);
        }),
        ("log out", |_, _, cx| crate::workspace::quit_guarded(cx)),
    ];
    for (name, way) in ways {
        ws.update_in(cx, way);
        cx.run_until_parked();
        assert!(shown("edits-guard", cx), "{name} asks");
        assert_eq!(state(&ws, cx), (0, 0, false), "{name}");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(!shown("edits-guard", cx), "{name}: Enter is Cancel");
        assert_eq!(state(&ws, cx), (0, 0, false), "{name}");
        tab.read_with(cx, |v, _| assert!(v.unsaved(), "{name}"));
        ws.read_with(cx, |ws, _| {
            assert!(!ws.upd.restart_after && !ws.upd.revert_on_quit, "{name}");
        });
    }
    // Agreed to: it restarts.
    ws.update_in(cx, |ws, w, cx| ws.settings_restart(w, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("tab enter");
    cx.run_until_parked();
    assert_eq!(state(&ws, cx), (1, UP_BEFORE, false));
}

/// Who ends the app: each of these asks first ([`Workspace::request_quit`], [`Workspace::restart_now`]) or closes the last
/// tab, which asked. A new caller has to as well, and is then added here.
#[test]
fn every_end_of_the_app_is_known() {
    let calls = |src: &str| src.matches("quit_app(cx)").count();
    assert_eq!(calls(include_str!("update_view.rs")), 0);
    assert_eq!(calls(include_str!("command_bar.rs")), 1);
    assert_eq!(calls(include_str!("settings_restart.rs")), 4);
    assert_eq!(calls(include_str!("workspace.rs")), 5);
}

#[cfg(feature = "mac-app-store")]
#[test]
fn a_restart_macos_refuses_leaves_myxterm_open() {
    in_profile(&format!("{CHILD}refused_child"));
}

/// Review MAS code R1, H7: without a new copy MyXterm neither quits nor forgets that it is still running: the next ordinary
/// quit starts nothing.
#[cfg(feature = "mac-app-store")]
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_restart_macos_refuses_leaves_myxterm_open"]
fn refused_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    cx.simulate_resize(gpui::size(px(1280.0), px(1000.0)));
    ws.update(cx, |ws, cx| ws.choose_language("ru", cx));
    language_row(&ws, cx);
    *crate::updates::NEXT_COPY.lock().expect("lock") = Some("no");
    for _ in 0..2 {
        click("setting-restart", cx);
        assert_eq!(state(&ws, cx), (0, 0, false), "still open");
        ws.read_with(cx, |ws, _| {
            let t = ws.toasts.iter().find(|t| t.lasting).expect("said");
            assert_eq!(t.actions, [ToastAction::Quit]);
            assert!(ws.after_restart.is_empty() && !ws.upd.restart_after);
            assert!(ws.next_copy.is_none(), "it can be tried again");
        });
    }
    click("toast-action-Quit MyXterm", cx);
    assert_eq!(state(&ws, cx), (1, 0, false));
    cx.cx.update(|app| app.shutdown());
    assert_eq!(RELAUNCHES.load(Ordering::SeqCst), 0, "an ordinary quit");
}

#[test]
fn after_a_settings_restart_every_tab_waits_for_connect() {
    in_profile(&format!("{CHILD}cold_child"));
}

/// S3: one PROD and one lab tab come back cold, whatever "Restore last session" and "Connect restored tabs" say, and
/// once only.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by after_a_settings_restart_every_tab_waits_for_connect"]
fn cold_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    cx.executor().allow_parking();
    ws.update(cx, |ws, cx| {
        live_tab(ws, "db1", Some("prod"), cx);
        live_tab(ws, "lab1", None, cx);
        ws.restore_last = false;
        ws.connect_restored = true;
        ws.settings_restart_now(cx);
        ws.write_last_session_now(cx);
        ws.save_settings();
    });
    let how = crate::app_settings::load().0.after_restart;
    assert_eq!(how, TABS);
    // The next start.
    let (next, cx) = cx.cx.add_window_view(Workspace::new);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(3));
    cx.run_until_parked();
    next.read_with(cx, |ws, _| {
        let cold = (ws.tabs.iter())
            .filter(|t| matches!(t, Tab::Cold(_)))
            .count();
        assert_eq!((ws.tabs.len(), cold), (3, 2), "Hosts and two cold tabs");
        assert!(!ws.wsp.queue.is_active(), "nothing waits to connect");
    });
    assert_eq!(crate::app_settings::load().0.after_restart, "", "told once");
    let last = myxterm_sessions::data_dir()
        .expect("dir")
        .join("last-session.toml");
    assert!(!last.exists(), "Restore last session is off");
}

#[test]
fn the_language_offer_moves_no_terminal_and_no_focus() {
    in_profile_with(&format!("{CHILD}offer_child"), &RU);
}

/// M5, S1: a toast in the offered language that stays; the grid and the keyboard are the same before, during and
/// after; "Switch to" saves and the toast says when it applies.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_language_offer_moves_no_terminal_and_no_focus"]
fn offer_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let text = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| {
            assert!(ws.banner.is_none(), "no banner");
            (ws.toasts.iter())
                .find(|t| t.language.is_some())
                .map(|t| t.text.clone())
        })
    };
    let offer = text(cx).expect("offered at the first start");
    assert!(
        offer.chars().any(|c| ('а'..='я').contains(&c)),
        "in Russian: {offer}"
    );
    // An SSH tab in front.
    let key = ws.update(cx, |ws, cx| live_tab(ws, "lab1", None, cx));
    ws.update_in(cx, |ws, window, cx| {
        ws.toasts.clear();
        ws.activate(ws.tab_index(key).expect("tab"), window, cx)
    });
    cx.run_until_parked();
    let place = |cx: &mut VisualTestContext| {
        let strip = cx.debug_bounds("strip-row").expect("strip");
        let grid = ws.read_with(cx, |ws, cx| {
            let Tab::Terminal(t) = &ws.tabs[ws.tab_index(key).expect("tab")] else {
                panic!("terminal")
            };
            t.panes[0].view.read(cx).grid_size()
        });
        let focus = cx.update(|window, cx| window.focused(cx));
        (strip, grid, focus)
    };
    let before = place(cx);
    assert!(before.1.0 > 20 && before.2.is_some(), "{before:?}");
    ws.update(cx, |ws, cx| ws.offer_language(cx));
    cx.run_until_parked();
    assert!(shown("language-toast", cx));
    assert_eq!(place(cx), before, "shown");
    // No timer ends it.
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(600));
    cx.run_until_parked();
    assert_eq!(text(cx), Some(offer.clone()));
    assert!(!crate::app_settings::load().0.language_note_shown);
    let label = myxterm_l10n::with_lang(Lang::Ru, || {
        tr!(
            ctx = "toast action",
            note = "{language} is the language's own name, in the nominative (Deutsch, Русский, Українська).",
            "Switch to {language}",
            language = "Русский"
        )
    });
    click(format!("toast-action-{label}").leak(), cx);
    let saved = myxterm_l10n::with_lang(Lang::Ru, saved_note);
    assert_eq!(text(cx).as_deref(), Some(saved), "the same toast, saved");
    assert_eq!(place(cx), before, "answered");
    let s = crate::app_settings::load().0;
    assert_eq!(
        (s.ui_language.as_str(), s.language_note_shown),
        ("ru", true)
    );
    // Its "Restart now" is the row's: a live session asks first.
    let restart = myxterm_l10n::with_lang(Lang::Ru, || ToastAction::RestartNow.label());
    click(format!("toast-action-{restart}").leak(), cx);
    assert_eq!(state(&ws, cx), (0, 0, true));
}

#[test]
fn the_language_offer_comes_back_until_answered() {
    in_profile_with(&format!("{CHILD}offer_again_child"), &RU);
}

/// S1: unanswered it returns at the next start; "Not now" (or its close button) is final.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_language_offer_comes_back_until_answered"]
fn offer_again_child(cx: &mut TestAppContext) {
    let offered = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| ws.toasts.iter().any(|t| t.language.is_some()))
    };
    let (ws, cx) = open(cx, 0);
    assert!(offered(&ws, cx));
    let (second, cx) = cx.cx.add_window_view(Workspace::new);
    cx.run_until_parked();
    assert!(offered(&second, cx), "nobody answered");
    second.update_in(cx, |ws, window, cx| {
        let id = ws
            .toasts
            .iter()
            .find(|t| t.language.is_some())
            .expect("it")
            .id;
        ws.run_toast_action(id, ToastAction::LanguageNotNow, window, cx)
    });
    let (third, cx) = cx.cx.add_window_view(Workspace::new);
    cx.run_until_parked();
    assert!(!offered(&third, cx), "answered once");
}

#[test]
fn one_settings_gear_in_every_state_of_the_command_bar() {
    in_profile(&format!("{CHILD}gear_child"));
}

/// M6: pinned, unpinned and peeking, in a normal and a narrow window, a gear is there, opens Settings, and is the only
/// one: the tab bar's is left out while the peeking bar draws its own over it.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by one_settings_gear_in_every_state_of_the_command_bar"]
fn gear_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    for w in [1280.0, 800.0, 640.0] {
        cx.simulate_resize(gpui::size(px(w), px(600.0)));
        for (pinned, peek) in [(true, false), (false, false), (false, true)] {
            ws.update(cx, |ws, cx| {
                ws.bar_pinned = pinned;
                ws.bar_peek = peek;
                cx.notify();
            });
            cx.run_until_parked();
            let gear = cx.debug_bounds("settings-gear").expect("a gear");
            assert!(gear.right() <= px(w), "{w} {pinned} {peek}: {gear:?}");
            click("settings-gear", cx);
            ws.update_in(cx, |ws, window, cx| {
                assert!(
                    matches!(ws.tabs[ws.active_in(window)], Tab::Settings),
                    "{w} {pinned} {peek}"
                );
                assert_eq!(
                    ws.tabs
                        .iter()
                        .filter(|t| matches!(t, Tab::Settings))
                        .count(),
                    1
                );
                ws.activate(0, window, cx);
            });
            cx.run_until_parked();
        }
    }
}

#[test]
fn the_slim_title_bar_has_the_window_controls_in_the_corner() {
    in_profile(&format!("{CHILD}slim_child"));
}

/// "Slim title bar" (Windows): the drawn controls end in the window's corner with the bar pinned, unpinned and peeking; a
/// mouse click on them is the system's and does nothing here, and without the setting nothing is drawn.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_slim_title_bar_has_the_window_controls_in_the_corner"]
fn slim_child(cx: &mut TestAppContext) {
    const NAMES: [&str; 3] = ["wc-min", "wc-max", "wc-close"];
    let (ws, cx) = open(cx, 0);
    for on in [true, false] {
        crate::platform::TEST_OWN_TITLE_BAR.with(|t| t.set(Some(on)));
        for (pinned, peek) in [(true, false), (false, false), (false, true)] {
            for w in [1280.0, 640.0] {
                ws.update(cx, |ws, cx| {
                    (ws.bar_pinned, ws.bar_peek) = (pinned, peek);
                    cx.notify();
                });
                cx.simulate_resize(gpui::size(px(w), px(600.0)));
                cx.run_until_parked();
                let at = NAMES.map(|n| cx.debug_bounds(n));
                let state = format!("{on} {pinned} {peek} {w}: {at:?}");
                if !on {
                    assert_eq!(at, [None; 3], "{state}");
                    continue;
                }
                let [Some(min), Some(max), Some(close)] = at else {
                    panic!("{state}");
                };
                assert_eq!((close.top(), close.right()), (px(0.0), px(w)), "{state}");
                assert!(
                    min.right() <= max.left() && max.right() <= close.left(),
                    "{state}"
                );
                cx.simulate_click(close.center(), Modifiers::none());
                cx.run_until_parked();
                assert_eq!(QUITS.load(Ordering::SeqCst), 0, "{state}");
            }
        }
    }
}
