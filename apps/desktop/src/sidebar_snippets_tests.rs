//! Snippets from the panel to the terminal, by keys and clicks, in a throw-away profile.

use super::super::admin_ui_tests::local_pane;
use super::super::close_guard_ui_tests::live_tab;
use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};

const CHILD: &str = "workspace::sidebar_snippets::tests::";

fn terminal(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<TerminalView> {
    let v = ws.update_in(cx, |ws, window, cx| {
        let pane = local_pane(ws, false, window, cx);
        let view = pane.view.clone();
        ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pane, cx)));
        ws.activate(ws.tabs.len() - 1, window, cx);
        view
    });
    cx.run_until_parked();
    v
}

fn written(v: &Entity<TerminalView>, cx: &mut VisualTestContext) -> String {
    v.read_with(cx, |v, _| {
        String::from_utf8_lossy(v.written_for_test()).into_owned()
    })
}

fn click(what: &str, cx: &mut VisualTestContext) {
    let s: &'static str = Box::leak(what.to_owned().into_boxed_str());
    let at = cx.debug_bounds(s).expect(s).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn keys(k: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(k);
    cx.run_until_parked();
}

fn kept(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<(String, String)> {
    // What another MyXterm would read.
    let _ = (ws, cx);
    let path = myxterm_sessions::data_dir()
        .expect("dir")
        .join("snippets.toml");
    let s = Store::load(path).expect("load");
    (s.all().iter())
        .map(|s| (s.name.clone(), s.text.clone()))
        .collect()
}

fn sheet_open(cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds("snippet-sheet").is_some()
}

fn start(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (ws, cx) = open(cx, 2);
    cx.update(|_, cx| cx.bind_keys(crate::text_input::key_bindings()));
    cx.simulate_resize(gpui::size(px(1100.0), px(900.0)));
    (ws, cx)
}

#[test]
fn a_snippet_is_written_kept_and_inserted() {
    in_profile(&format!("{CHILD}write_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_snippet_is_written_kept_and_inserted"]
fn write_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let v = terminal(&ws, cx);
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Snippets, cx));
    cx.run_until_parked();
    click("snippets-new", cx);
    assert!(sheet_open(cx));
    cx.simulate_input("Disk use");
    keys("enter", cx);
    cx.simulate_input("df -h");
    // Two more lines; the empty one goes again with Backspace.
    keys("enter", cx);
    cx.simulate_input("mount");
    keys("enter backspace", cx);
    // Esc over changes asks first; typing on forgets that.
    keys("escape", cx);
    assert!(sheet_open(cx));
    cx.simulate_input(" -l");
    keys("escape", cx);
    assert!(sheet_open(cx));
    click("snippet-save", cx);
    assert!(!sheet_open(cx));
    assert_eq!(
        kept(&ws, cx),
        [("Disk use".into(), "df -h\nmount -l".into())]
    );
    assert_eq!(written(&v, cx), "");

    // Changed to one line: chosen already, since it was just saved. Lines pasted into a line become lines.
    click("snippets-edit", cx);
    cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(" /srv\nid\n".into())));
    keys("enter", cx);
    keys(crate::platform::key("cmd-v", "ctrl-v"), cx);
    keys(crate::platform::key("cmd-enter", "ctrl-enter"), cx);
    assert_eq!(kept(&ws, cx)[0].1, "df -h /srv\nid\nmount -l");

    // A double-click: into the terminal in front, no Enter, and the keyboard is there.
    ws.update(cx, |ws, cx| {
        let s = ws.snippets().expect("store");
        s.add("Load", "uptime").expect("add");
        cx.notify();
    });
    cx.run_until_parked();
    let at = cx.debug_bounds("side-snippet-row-1").expect("row").center();
    for n in [1, 2] {
        cx.simulate_event(MouseDownEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: n,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: at,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: n,
        });
        cx.run_until_parked();
        assert_eq!(written(&v, cx), if n == 1 { "" } else { "uptime" });
    }
    assert!(cx.update(|window, cx| v.focus_handle(cx).is_focused(window)));

    // Several lines are a paste of several lines: the paste card shows them first.
    ws.update_in(cx, |ws, window, cx| {
        window.focus(&ws.snip.filter.focus_handle(cx), cx);
    });
    cx.simulate_input("disk");
    keys("down enter", cx);
    assert_eq!(written(&v, cx), "uptime");

    // Remove takes two presses.
    click("snippets-edit", cx);
    click("snippet-remove", cx);
    assert_eq!(kept(&ws, cx).len(), 2);
    click("snippet-remove", cx);
    assert_eq!(kept(&ws, cx), [("Load".into(), "uptime".into())]);
    let settings = crate::app_settings::load().0;
    assert_eq!(settings.side_panel, "snippets");
}

/// BUG-278: the panel left open at the last end said "No snippets yet" over a file full of them.
#[test]
fn a_panel_left_open_shows_its_snippets_after_a_start() {
    in_profile(&format!("{CHILD}left_open_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_panel_left_open_shows_its_snippets_after_a_start"]
fn left_open_child(cx: &mut TestAppContext) {
    let dir = myxterm_sessions::data_dir().expect("dir");
    std::fs::create_dir_all(&dir).expect("dir");
    let mut store = Store::load(dir.join("snippets.toml")).expect("load");
    store.add("Load", "uptime").expect("add");
    let mut settings = crate::app_settings::load().0;
    settings.history_panel = true;
    settings.side_panel = "snippets".into();
    // Suggestions read the file for themselves: they must not be what fills the panel.
    settings.command_suggestions = crate::app_settings::CommandSuggestions::Off;
    crate::app_settings::save(&settings).expect("settings");
    let (ws, cx) = start(cx);
    cx.run_until_parked();
    assert!(ws.read_with(cx, |ws, _| ws.side_shown(Side::Snippets)));
    assert!(cx.debug_bounds("side-snippet-row-0").is_some());
}

#[test]
fn variables_are_asked_for_each_time() {
    in_profile(&format!("{CHILD}variables_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by variables_are_asked_for_each_time"]
fn variables_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    // Without a terminal in front there is nowhere to put it.
    let id = ws.update_in(cx, |ws, window, cx| {
        let s = ws.snippets().expect("store");
        let id = (s.add("Tail", "tail -n {{lines=50}} {{file}} # {{lines}}")).expect("add");
        ws.use_snippet(&id, window, cx);
        assert!(ws.snip.sheet.is_none() && ws.info.is_some());
        id
    });
    let key = ws.update_in(cx, |ws, window, cx| {
        let key = live_tab(ws, "db", Some("prod"), cx);
        ws.activate(ws.tab_index(key).expect("tab"), window, cx);
        key
    });
    cx.run_until_parked();
    let v = ws.read_with(cx, |ws, _| {
        match &ws.tabs[ws.tab_index(key).expect("tab")] {
            Tab::Terminal(t) => t.panes[0].view.clone(),
            _ => panic!("terminal"),
        }
    });
    ws.update_in(cx, |ws, window, cx| ws.use_snippet(&id, window, cx));
    cx.run_until_parked();
    let text = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, cx| {
            let (s, _) = ws.snip.sheet.as_ref().expect("sheet");
            s.read(cx).filled_for_test(cx)
        })
    };
    assert_eq!(text(&ws, cx), "tail -n 50  # 50");
    // The default is selected: typing replaces it.
    cx.simulate_input("5");
    keys("enter", cx);
    cx.simulate_input("/var/log/a b; id");
    assert_eq!(text(&ws, cx), "tail -n 5 /var/log/a b; id # 5");
    assert_eq!(written(&v, cx), "");
    keys("escape", cx);
    // Asked for from the panel: the keyboard is in the terminal afterwards, not in the panel.
    ws.update_in(cx, |ws, window, cx| {
        window.focus(&ws.snip.filter.focus_handle(cx), cx);
        ws.use_snippet(&id, window, cx);
    });
    cx.run_until_parked();
    let before = written(&v, cx);
    click("snippet-use", cx);
    assert!(!sheet_open(cx));
    assert!(cx.update(|window, cx| v.focus_handle(cx).is_focused(window)));
    assert_eq!(written(&v, cx), format!("{before}tail -n 50  # 50"));
    let before = written(&v, cx);
    ws.update_in(cx, |ws, window, cx| ws.use_snippet(&id, window, cx));
    cx.run_until_parked();
    cx.simulate_input("5");
    keys("enter", cx);
    cx.simulate_input("/var/log/a b; id");
    // Another tab comes to the front meanwhile: it still goes where it was asked for.
    let other = terminal(&ws, cx);
    ws.update_in(cx, |ws, window, cx| {
        let (s, _) = ws.snip.sheet.as_ref().expect("sheet");
        window.focus(&s.read(cx).focus_handle(cx), cx);
    });
    click("snippet-use", cx);
    assert!(!sheet_open(cx));
    assert_eq!(
        written(&v, cx),
        format!("{before}tail -n 5 /var/log/a b; id # 5")
    );
    assert_eq!(written(&other, cx), "");

    // For several hosts: only the command field of that page is filled in.
    ws.update_in(cx, |ws, window, cx| ws.run_snippet_on(&id, window, cx));
    cx.run_until_parked();
    click("snippet-use", cx);
    let command = ws.read_with(cx, |ws, cx| {
        ws.tabs.iter().find_map(|t| match t {
            Tab::RunOn(v) => Some(v.read(cx).command_for_test(cx)),
            _ => None,
        })
    });
    assert_eq!(command.as_deref(), Some("tail -n 50  # 50"));
}

#[test]
fn a_password_is_not_kept_unnoticed() {
    in_profile(&format!("{CHILD}secret_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_password_is_not_kept_unnoticed"]
fn secret_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    ws.update_in(cx, |ws, window, cx| {
        ws.edit_snippet(None, "id\nmysql -phunter2", window, cx)
    });
    cx.run_until_parked();
    cx.simulate_input("db");
    click("snippet-save", cx);
    assert!(sheet_open(cx), "warned");
    // Another text is another question.
    click("snippet-line-1", cx);
    keys("enter", cx);
    cx.simulate_input("export A_TOKEN=x");
    click("snippet-save", cx);
    assert!(sheet_open(cx), "warned again");
    assert!(kept(&ws, cx).is_empty());
    click("snippet-save", cx);
    assert!(!sheet_open(cx));
    assert_eq!(kept(&ws, cx).len(), 1);

    // A file that isn't understood: said, not written over.
    let path = myxterm_sessions::data_dir()
        .expect("dir")
        .join("snippets.toml");
    std::fs::write(&path, "version = 9").expect("write");
    ws.update_in(cx, |ws, window, cx| {
        ws.edit_snippet(None, "uptime", window, cx)
    });
    cx.run_until_parked();
    cx.simulate_input("up");
    click("snippet-save", cx);
    assert!(sheet_open(cx), "what was typed is still there");
    assert_eq!(std::fs::read_to_string(&path).expect("read"), "version = 9");
}

#[test]
fn command_suggestions_follow_the_setting_the_snippets_and_a_policy() {
    in_profile(&format!("{CHILD}suggestions_child"));
}

/// TERM-147: off by default and then nothing is read; on, the panes get the snippets that are one plain command, also
/// after a change; a policy lock is off whatever the file says.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by command_suggestions_follow_the_setting_the_snippets_and_a_policy"]
fn suggestions_child(cx: &mut TestAppContext) {
    use super::super::settings_page::{SUGGESTIONS, TEST_POLICY};
    use crate::app_settings::CommandSuggestions;
    use crate::terminal_view::suggest_view::{mode, snippets_for_test};
    use myxterm_suggest::Mode;
    let file = myxterm_sessions::data_dir()
        .expect("dir")
        .join("snippets.toml");
    let mut kept = Store::load(&file).expect("load");
    for (name, text) in [
        ("disk", "df -h"),
        ("two", "cd /srv\nls"),
        ("asks", "ping {{host}}"),
        ("token", "curl --token abc"),
    ] {
        kept.add(name, text).expect("add");
    }
    let (ws, cx) = start(cx);
    let lines = |cx: &mut VisualTestContext| cx.update(|_, cx| snippets_for_test(cx));
    assert_eq!(mode(), Mode::Off);
    assert!(lines(cx).is_empty());
    let set = |to: CommandSuggestions, cx: &mut VisualTestContext| {
        ws.update(cx, |ws, cx| {
            ws.suggestions = to;
            ws.sync_suggestions(cx);
        });
        cx.run_until_parked();
    };
    set(CommandSuggestions::OnKey, cx);
    assert_eq!((mode(), lines(cx)), (Mode::Key, vec!["df -h".to_owned()]));
    ws.update(cx, |ws, cx| {
        ws.snippets()
            .expect("store")
            .add("up", "uptime")
            .expect("add");
        ws.suggest_snippets(cx);
    });
    assert_eq!(lines(cx).len(), 2);
    set(CommandSuggestions::WhileTyping, cx);
    assert_eq!(mode(), Mode::Typing);
    TEST_POLICY.with(|p| {
        *p.borrow_mut() = Some(("test", vec![(SUGGESTIONS, "locked by a test")]));
    });
    set(CommandSuggestions::WhileTyping, cx);
    assert_eq!(mode(), Mode::Off, "a lock is off");
    assert!(lines(cx).is_empty());
    TEST_POLICY.with(|p| *p.borrow_mut() = None);
    ws.update_in(cx, |ws, window, cx| {
        ws.reset_setting(SUGGESTIONS, window, cx)
    });
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.suggestions, CommandSuggestions::Off)
    });
}
