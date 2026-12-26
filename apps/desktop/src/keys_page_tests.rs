//! The page, with keys pressed and clicks as a user makes them.

use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};

const CHILD: &str = "workspace::keys_page::tests::";

/// Settings at its Keyboard section, over the shortcuts file of a throw-away profile.
fn page(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (ws, cx) = open(cx, 0);
    cx.simulate_resize(gpui::size(px(1100.0), px(800.0)));
    cx.update(|_, cx| {
        assert_eq!(keybinds::load(), None);
        keybinds::bind(cx);
    });
    cx.dispatch_action(ChangeShortcuts);
    cx.run_until_parked();
    assert!(cx.debug_bounds("keys-card").is_some());
    (ws, cx)
}

fn click(what: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(what).unwrap_or_else(|| panic!("{what}"));
    cx.simulate_click(at.center(), Modifiers::none());
    cx.run_until_parked();
}

fn press(keys: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

/// Enter on the focused button: it clicks when the key comes up.
fn enter(cx: &mut VisualTestContext) {
    press("enter", cx);
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: Keystroke::parse("enter").expect("key"),
    });
    cx.run_until_parked();
}

fn filter(text: &str, ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, cx| {
        let f = ws.keys_page.filter.clone().expect("the filter");
        f.update(cx, |f, cx| f.set_text(text, cx));
        cx.notify();
    });
    cx.run_until_parked();
}

fn said(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    ws.read_with(cx, |ws, _| {
        ws.keys_page.said.clone().map(|s| s.0).unwrap_or_default()
    })
}

fn tabs(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    ws.read_with(cx, |ws, _| ws.tabs.len())
}

/// The command with the chord for a new tab, its Reset button and its name. The App Store edition has no local terminal: there
/// the chord asks where to connect.
const NEW_TAB: (&str, &str, &str) = if crate::edition::STORE {
    ("a-connect", "keys-reset-connect", "Connect\u{2026}")
} else {
    (
        "a-local",
        "keys-reset-new-local-terminal",
        "New local terminal",
    )
};

fn k(mac: &'static str, other: &'static str) -> &'static str {
    crate::platform::key(mac, other)
}

#[test]
fn a_recorded_key_does_nothing_else_and_works_at_once() {
    in_profile(&format!("{CHILD}record_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_recorded_key_does_nothing_else_and_works_at_once"]
fn record_child(cx: &mut TestAppContext) {
    let (ws, cx) = page(cx);
    filter("tunnels", &ws, cx);
    let open_tabs = tabs(&ws, cx);
    click("keys-add-tunnels", cx);
    assert!(cx.debug_bounds("keys-field").is_some());

    // Keys that can't be used: said why, still listening, and none of them did anything.
    press("a", cx);
    assert!(said(&ws, cx).contains("types a character"));
    press("ctrl-c", cx);
    assert!(said(&ws, cx).contains("program in the terminal"));
    press("tab", cx);
    press(k("cmd-enter", "ctrl-enter"), cx);
    assert!(said(&ws, cx).contains("forms"), "{}", said(&ws, cx));
    assert!(cx.debug_bounds("keys-field").is_some());
    ws.read_with(cx, |ws, cx| {
        let f = ws.keys_page.filter.as_ref().expect("filter");
        assert_eq!(f.read(cx).text(), "tunnels", "nothing was typed");
    });
    assert_eq!(keybinds::label("tunnels"), "");

    // One that another command has: no new tab, a question. Esc: no.
    let new_tab = k("cmd-t", "ctrl-shift-t");
    press(new_tab, cx);
    assert_eq!(tabs(&ws, cx), open_tabs, "the key ran nothing");
    assert!(cx.debug_bounds("keys-question").is_some());
    press("escape", cx);
    assert!(cx.debug_bounds("keys-question").is_none());
    assert_eq!(keybinds::label(NEW_TAB.0), k("⌘T", "Ctrl+Shift+T"));

    // A free one: added, saved, and it runs the command from here on.
    click("keys-add-tunnels", cx);
    let free = k("ctrl-cmd-y", "ctrl-shift-y");
    press(free, cx);
    assert!(cx.debug_bounds("keys-field").is_none());
    assert_eq!(keybinds::label("tunnels"), k("⌃⌘Y", "Ctrl+Shift+Y"));
    assert_eq!(tabs(&ws, cx), open_tabs, "recording it didn't run it");
    let file = myxterm_sessions::data_dir().expect("dir").join("keys.toml");
    let text = std::fs::read_to_string(&file).expect("saved");
    assert!(text.contains("tunnels"), "{text}");
    press(free, cx);
    assert_eq!(tabs(&ws, cx), open_tabs + 1, "Tunnels opened");

    // Taken with the keyboard alone: the question has the focus.
    cx.dispatch_action(ChangeShortcuts);
    cx.run_until_parked();
    filter("credentials", &ws, cx);
    click("keys-add-credentials", cx);
    press(new_tab, cx);
    enter(cx);
    assert!(said(&ws, cx).contains(NEW_TAB.2), "{}", said(&ws, cx));
    assert_eq!(keybinds::label(NEW_TAB.0), "");
    assert_eq!(keybinds::label("credentials"), k("⌘T", "Ctrl+Shift+T"));

    // Remove, then the row's own Reset: its key is gone meanwhile, and that is said.
    filter(NEW_TAB.2, &ws, cx);
    click(NEW_TAB.1, cx);
    assert!(said(&ws, cx).contains("stays with"), "{}", said(&ws, cx));
    filter("credentials", &ws, cx);
    click("keys-remove-credentials", cx);
    assert_eq!(keybinds::label("credentials"), "");

    // Reset all asks first.
    click("keys-reset-all", cx);
    assert_ne!(keybinds::label("tunnels"), "");
    press("escape", cx);
    assert!(cx.debug_bounds("keys-reset-all-yes").is_none());
    click("keys-reset-all", cx);
    click("keys-reset-all-yes", cx);
    assert_eq!(keybinds::current(), Keymap::default());
    assert!(
        cx.debug_bounds("keys-reset-all").is_none(),
        "nothing to reset"
    );
}

#[test]
fn recording_ends_with_esc_a_click_elsewhere_or_the_window() {
    in_profile(&format!("{CHILD}end_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by recording_ends_with_esc_a_click_elsewhere_or_the_window"]
fn end_child(cx: &mut TestAppContext) {
    let (ws, cx) = page(cx);
    filter("tunnels", &ws, cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let on =
        |cx: &mut VisualTestContext| ws.read_with(cx, |ws, _| ws.keys_page.listening.is_some());
    let new_tab = k("cmd-t", "ctrl-shift-t");
    let before = tabs(&ws, cx);

    click("keys-add-tunnels", cx);
    assert!(on(cx));
    press("escape", cx);
    assert!(!on(cx));
    click("keys-add-tunnels", cx);
    click("setting-row-keyboard_shortcuts", cx);
    assert!(!on(cx), "a click elsewhere");
    click("keys-add-tunnels", cx);
    cx.deactivate_window();
    cx.run_until_parked();
    assert!(!on(cx), "the window went to the back");
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();

    // Something else took the focus: the key goes where it always goes.
    click("keys-add-tunnels", cx);
    ws.update_in(cx, |ws, window, cx| {
        let f = ws.keys_page.filter.clone().expect("filter");
        window.focus(&f.focus_handle(cx), cx);
    });
    press(new_tab, cx);
    assert!(!on(cx));
    if crate::edition::STORE {
        assert!(ws.read_with(cx, |ws, _| ws.palette.is_some()));
    } else {
        assert_eq!(tabs(&ws, cx), before + 1);
    }
    assert_eq!(keybinds::label("tunnels"), "");
}

#[test]
fn a_letter_beside_a_modifier_is_a_key() {
    let edit = "edit selected session session ctrl+shift+e";
    let new = "new session session ctrl+shift+n";
    assert!(finds(edit, "ctrl shift e") && !finds(new, "ctrl shift e"));
    assert!(finds(new, "ctrl+shift+n") && finds(new, "e") && finds(new, "new s"));
}

#[test]
fn the_list_is_filtered_grouped_and_fits() {
    in_profile(&format!("{CHILD}list_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_list_is_filtered_grouped_and_fits"]
fn list_child(cx: &mut TestAppContext) {
    let (ws, cx) = page(cx);
    // By name, by group, by keys; and one that finds nothing.
    let ids = |q: &str| -> Vec<&'static str> {
        rows(&keybinds::current(), q).iter().map(|r| r.id).collect()
    };
    assert!(ids("split right").contains(&"split-right"));
    assert!(ids("sessions sidebar undo").contains(&"tree-undo"));
    assert_eq!(ids(k("⌘e", "ctrl shift e")), ["edit-session"]);
    assert_eq!(
        ids("").len(),
        keybinds::here().len(),
        "every command is listed"
    );
    filter("no such command", &ws, cx);
    assert!(cx.debug_bounds("keys-none").is_some());

    // The narrowest window: every row stays inside the card, the longest too.
    filter("", &ws, cx);
    cx.simulate_resize(gpui::size(px(480.0), px(800.0)));
    cx.run_until_parked();
    let card = cx.debug_bounds("keys-card").expect("card");
    for id in [
        "search-or-connect",
        "multi-input-not-now",
        "web-tab-controls",
    ] {
        let add: &'static str = format!("keys-add-{id}").leak();
        let b = cx.debug_bounds(add).unwrap_or_else(|| panic!("{add}"));
        assert!(b.left() >= card.left() && b.right() <= card.right(), "{id}");
    }

    // Another section doesn't show the list; a search shows the row alone, with the way here.
    ws.update_in(cx, |ws, window, cx| {
        ws.open_settings(window, cx);
        ws.show_settings_section("Appearance", cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("keys-card").is_none());
    ws.update(cx, |ws, cx| {
        let s = ws.settings_search.clone().expect("search");
        s.update(cx, |s, cx| s.set_text("remap", cx));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("keys-card").is_none());
    click("set-keys", cx);
    assert!(cx.debug_bounds("keys-card").is_some());

    // Help > Keyboard shortcuts leads here as well.
    ws.update_in(cx, |ws, window, cx| {
        ws.open_settings(window, cx);
        ws.open_shortcuts(window, cx);
    });
    cx.run_until_parked();
    press("down enter", cx);
    assert!(
        cx.debug_bounds("keys-card").is_some(),
        "Change shortcuts… is the first row"
    );
}

/// UI_SPEC §5: whoever lets agents work, or takes the key of the command that stops them away, is told that none is left.
#[cfg(feature = "agents")]
#[test]
fn no_key_that_stops_the_agents_is_said() {
    let mut map = Keymap::default();
    assert!(!stop_needs_key(&map, false), "agents off, as delivered");
    assert!(stop_needs_key(&map, true));
    let key = Chord::parse(k("ctrl-cmd-y", "ctrl-shift-y")).unwrap();
    let mac = crate::platform::IS_MAC;
    map.add(keybinds::here(), STOP_AGENTS, key.clone(), false, mac)
        .unwrap();
    assert!(!stop_needs_key(&map, true));
    // Taken by another command.
    map.add(keybinds::here(), "tunnels", key, true, mac)
        .unwrap();
    assert!(stop_needs_key(&map, true));
}

/// A policy can lock the row like any other, and the names agree.
#[test]
fn a_policy_locks_the_page_by_its_row() {
    let d = (settings_page::SETTINGS.iter())
        .find(|d| d.id == SETTING)
        .expect("row");
    assert_eq!((d.section, d.needs), (SECTION, settings_page::Needs::Now));
    assert_eq!(SETTING, "keyboard_shortcuts");
}
