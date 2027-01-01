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

/// What multi-input brought it.
fn mirrored(v: &Entity<TerminalView>, cx: &mut VisualTestContext) -> String {
    v.read_with(cx, |v, _| {
        String::from_utf8_lossy(v.mirrored_for_test()).into_owned()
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

/// What the open sheet says at its bottom.
fn sheet_note(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    ws.read_with(cx, |ws, cx| {
        let (sheet, _) = ws.snip.sheet.as_ref().expect("a sheet");
        sheet
            .read(cx)
            .note_for_test()
            .unwrap_or_default()
            .to_owned()
    })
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

#[test]
fn a_button_puts_its_snippet_into_the_terminal_in_front() {
    in_profile(&format!("{CHILD}bar_child"));
}

/// The bar from its switch to the terminal: one terminal gets the text, without Enter, by the way of a paste; a locked
/// one gets nothing. The buttons are kept, and go with their snippets.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_button_puts_its_snippet_into_the_terminal_in_front"]
fn bar_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let behind = terminal(&ws, cx);
    let v = terminal(&ws, cx);
    let saved = || crate::app_settings::load().0;
    let drawn = |i: usize, cx: &mut VisualTestContext| {
        let name: &'static str = Box::leak(format!("snippet-button-{i}").into_boxed_str());
        cx.debug_bounds(name).is_some()
    };
    assert!(cx.debug_bounds("snippet-bar").is_none(), "off at first");
    cx.dispatch_action(ToggleSnippetBar);
    cx.run_until_parked();
    assert!(cx.debug_bounds("snippet-bar").is_some() && saved().snippet_bar);

    // A new one from the bar has its button at once; one from the panel only when it is ticked.
    click("snippet-button-new", cx);
    cx.simulate_input("Load");
    keys("enter", cx);
    cx.simulate_input("uptime");
    click("snippet-save", cx);
    ws.update_in(cx, |ws, window, cx| {
        ws.edit_snippet(None, "id\nmount", window, cx)
    });
    cx.run_until_parked();
    cx.simulate_input("Two");
    click("snippet-save", cx);
    assert!(drawn(0, cx) && !drawn(1, cx));
    assert_eq!(saved().snippet_buttons.len(), 1);

    click("snippet-button-0", cx);
    assert_eq!(written(&v, cx), "uptime", "and no Enter");
    assert_eq!(written(&behind, cx), "");
    assert!(cx.update(|window, cx| v.focus_handle(cx).is_focused(window)));

    // Watch only: nothing, and it is said.
    v.update(cx, |v, cx| v.press_watch(cx));
    click("snippet-button-0", cx);
    assert_eq!(written(&v, cx), "uptime");
    let said = ws.read_with(cx, |ws, _| ws.toasts.last().map(|t| t.text.to_string()));
    let said = said.unwrap_or_default();
    assert!(
        said.contains("is watch only: nothing was inserted"),
        "{said}"
    );
    v.update(cx, |v, cx| v.press_watch(cx));

    // Several lines wait on the paste card.
    let two = ws.read_with(cx, |ws, _| {
        let all = ws.palette_snippets().iter();
        let two = all.clone().find(|s| s.name == "Two").expect("Two");
        two.id.clone()
    });
    let edit = |id: &str, cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, cx| {
            ws.edit_snippet(Some(id), "", window, cx)
        });
        cx.run_until_parked();
    };
    edit(&two, cx);
    click("snippet-in-bar", cx);
    click("snippet-save", cx);
    click("snippet-button-1", cx);
    let card = v.read_with(cx, |v, _| v.pending_paste_for_test());
    assert_eq!(card.map(|(t, ..)| t).as_deref(), Some("id\nmount"));
    assert_eq!(written(&v, cx), "uptime");
    v.update(cx, |v, _| v.cancel_paste_for_test());

    // Without the tick the button goes and the snippet stays; without the snippet the button goes, too.
    let at = cx.debug_bounds("snippet-button-1").expect("Two").center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert!(sheet_open(cx), "a right-click changes it");
    click("snippet-in-bar", cx);
    click("snippet-save", cx);
    assert!(drawn(0, cx) && !drawn(1, cx));
    assert_eq!(kept(&ws, cx).len(), 2);
    let load = saved().snippet_buttons[0].clone();
    edit(&load, cx);
    click("snippet-remove", cx);
    click("snippet-remove", cx);
    assert!(!drawn(0, cx) && saved().snippet_buttons.is_empty());
}

#[test]
fn the_bar_is_there_after_a_start() {
    in_profile(&format!("{CHILD}bar_start_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_bar_is_there_after_a_start"]
fn bar_start_child(cx: &mut TestAppContext) {
    let dir = myxterm_sessions::data_dir().expect("dir");
    std::fs::create_dir_all(&dir).expect("dir");
    let mut store = Store::load(dir.join("snippets.toml")).expect("load");
    let id = store.add("Load", "uptime").expect("add");
    let mut settings = crate::app_settings::load().0;
    settings.snippet_bar = true;
    // One that another computer removed is no button, and no error.
    settings.snippet_buttons = vec!["gone".into(), id];
    settings.command_suggestions = crate::app_settings::CommandSuggestions::Off;
    crate::app_settings::save(&settings).expect("settings");
    let (_, cx) = start(cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("snippet-button-0").is_some());
    assert!(cx.debug_bounds("snippet-button-1").is_none());
}

/// A tab with multi-input on in all of its terminals: a plain one, one that runs as administrator and a PROD one.
fn group(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> [Entity<TerminalView>; 3] {
    let views = ws.update_in(cx, |ws, window, cx| {
        let panes = [false, true, false].map(|admin| local_pane(ws, admin, window, cx));
        let views = panes.each_ref().map(|p| p.view.clone());
        views[2].update(cx, |v, cx| v.rebind_safety(true, Some("prod".into()), cx));
        let tab = TermTab::new(next_tab_uid(cx), panes.into(), 0, Layout::Grid);
        ws.push_tab(MAIN_STRIP, Tab::Terminal(tab));
        let i = ws.tabs.len() - 1;
        ws.activate(i, window, cx);
        ws.start_multi_input(i, cx);
        views
    });
    cx.run_until_parked();
    // "Include all", as the user presses it: twice.
    let (all, now) = (multi_input::Target::AllGuarded, std::time::Instant::now());
    let press = multi_input::Press {
        clicks: 1,
        repeat: false,
    };
    ws.update(cx, |ws, cx| {
        ws.include_press(MAIN_STRIP, all, press, now, cx);
        let later = now + std::time::Duration::from_secs(1);
        ws.include_press(MAIN_STRIP, all, press, later, cx);
    });
    cx.run_until_parked();
    views
}

#[test]
fn a_button_types_into_one_terminal_of_a_group() {
    in_profile(&format!("{CHILD}bar_group_child"));
}

/// One click, one host: a double-click in the panel goes to the whole group as typing does, a button never, also when
/// its text waited on the paste card or had variables. On PROD a line break waits on the card, one line has no Enter.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_button_types_into_one_terminal_of_a_group"]
fn bar_group_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let ids: Vec<String> = ws.update(cx, |ws, _| {
        let s = ws.snippets().expect("store");
        let texts = [
            ("Load", "uptime"),
            ("Two", "id\nmount"),
            ("Ping", "ping {{h=a}}"),
        ];
        let ids = texts.map(|(n, t)| s.add(n, t).expect("add")).to_vec();
        for id in &ids {
            ws.set_snippet_button(id, true);
        }
        ids
    });
    let [web, admin, db] = group(&ws, cx);
    let to = |v: &Entity<TerminalView>, cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, cx| {
            let i = ws.active_in(window);
            if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(i) {
                t.focused = t.panes.iter().position(|p| p.view == *v).expect("pane");
            }
            window.focus(&v.focus_handle(cx), cx);
        });
        cx.run_until_parked();
    };
    to(&web, cx);
    // The panel and the command box follow the group, as typing does.
    ws.update_in(cx, |ws, window, cx| ws.use_snippet(&ids[0], window, cx));
    cx.run_until_parked();
    assert_eq!(
        (mirrored(&admin, cx), mirrored(&db, cx)),
        ("uptime".into(), "uptime".into())
    );
    click("snippet-button-0", cx);
    assert_eq!(written(&web, cx), "uptimeuptime");
    click("snippet-button-1", cx);
    keys("enter", cx);
    assert_eq!(written(&web, cx), "uptimeuptimeid\nmount");
    click("snippet-button-2", cx);
    click("snippet-use", cx);
    assert_eq!(written(&web, cx), "uptimeuptimeid\nmountping a");
    assert_eq!(mirrored(&admin, cx), "uptime", "nothing more");
    assert_eq!(mirrored(&db, cx), "uptime", "nothing more");
    assert_eq!(written(&db, cx), "");

    to(&db, cx);
    click("snippet-button-0", cx);
    assert_eq!(written(&db, cx), "uptime", "PROD: and no Enter");
    click("snippet-button-1", cx);
    assert_eq!(written(&db, cx), "uptime", "PROD: the card asks");
    let card = db.read_with(cx, |v, _| v.pending_paste_for_test());
    assert!(matches!(card, Some((_, true, false))), "{card:?}");
    keys("escape", cx);
    assert_eq!(mirrored(&web, cx), "");

    // Locked: nothing, neither here nor there.
    web.update(cx, |v, cx| v.press_watch(cx));
    to(&web, cx);
    let before = written(&web, cx);
    click("snippet-button-0", cx);
    assert_eq!(written(&web, cx), before);
    assert_eq!(mirrored(&db, cx), "uptime");
    web.update(cx, |v, cx| v.press_watch(cx));
}

#[test]
fn a_button_that_does_not_fit_is_in_the_bars_menu() {
    in_profile(&format!("{CHILD}bar_more_child"));
}

/// Every button is in sight or in the "»" menu, by mouse and by keyboard. A tick shows the bar, unless the
/// administrator holds it. An editor that is open in another window is never thrown away.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_button_that_does_not_fit_is_in_the_bars_menu"]
fn bar_more_child(cx: &mut TestAppContext) {
    use super::super::settings_page::TEST_POLICY;
    let (ws, cx) = start(cx);
    let v = terminal(&ws, cx);
    let ids: Vec<String> = ws.update(cx, |ws, _| {
        let s = ws.snippets().expect("store");
        (0..40)
            .map(|i| {
                s.add(&format!("Snippet {i:02}"), &format!("run-{i}"))
                    .expect("add")
            })
            .collect()
    });
    TEST_POLICY.with(|p| *p.borrow_mut() = Some(("test", vec![(snippet_bar::SETTING, "held")])));
    ws.update(cx, |ws, cx| {
        ws.set_snippet_button(&ids[0], true);
        ws.toggle_snippet_bar(cx);
        assert!(!ws.snippet_bar.on, "held off");
    });
    TEST_POLICY.with(|p| *p.borrow_mut() = None);
    ws.update(cx, |ws, _| {
        ids[1..]
            .iter()
            .for_each(|id| ws.set_snippet_button(id, true))
    });
    assert!(crate::app_settings::load().0.snippet_bar, "a tick shows it");
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(gpui::size(px(800.0), px(500.0)));
    cx.run_until_parked();
    let bounds = |name: String, cx: &mut VisualTestContext| {
        cx.debug_bounds(Box::leak(name.into_boxed_str()))
    };
    let more = cx.debug_bounds("snippet-button-more").expect("the rest");
    assert!(more.right() <= px(800.0), "{more:?}");
    let shown = (0..40)
        .take_while(|i| bounds(format!("snippet-button-{i}"), cx).is_some())
        .count();
    assert!((1..20).contains(&shown), "{shown}");
    let last = bounds(format!("snippet-button-{}", shown - 1), cx).expect("the last");
    assert!(last.right() <= more.left());

    // Opened with the mouse, the keyboard is still in the terminal: Esc closes the menu and doesn't reach the host.
    click("snippet-button-more", cx);
    let menu = cx.debug_bounds("snippet-more-rows").expect("the menu");
    assert!(
        menu.bottom() <= more.top() && menu.top() >= px(0.0),
        "{menu:?} {more:?}"
    );
    keys("escape", cx);
    assert!(ws.read_with(cx, |ws, _| ws.menu.is_none()));
    assert_eq!(written(&v, cx), "");
    click("snippet-button-more", cx);
    click("snippet-more-0", cx);
    assert_eq!(written(&v, cx), format!("run-{shown}"));
    assert!(ws.read_with(cx, |ws, _| ws.menu.is_none()));
    assert!(cx.update(|window, cx| v.focus_handle(cx).is_focused(window)));
    // With the keyboard down to the last row: it is scrolled to, and Enter presses it.
    cx.update(|_, cx| crate::reveal::watch_keys(cx));
    ws.update_in(cx, |ws, window, cx| {
        let hidden = ids[shown..].to_vec();
        let ev = gpui::ClickEvent::Keyboard(gpui::KeyboardClickEvent::default());
        ws.open_snippet_menu(hidden, &ev, window, cx);
    });
    cx.run_until_parked();
    for _ in shown + 1..40 {
        keys("down", cx);
    }
    let last = bounds(format!("snippet-more-{}", 39 - shown), cx).expect("the last row");
    assert!(last.bottom() <= px(500.0), "{last:?}");
    keys("enter", cx);
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").expect("a key"),
    });
    cx.run_until_parked();
    assert_eq!(written(&v, cx), format!("run-{shown}run-39"));
    assert!(ws.read_with(cx, |ws, _| ws.menu.is_none()));

    // A second window: what is typed in the first one's editor stays.
    ws.update_in(cx, |ws, window, cx| {
        ws.edit_snippet(None, "half typed", window, cx)
    });
    cx.run_until_parked();
    let open = ws.read_with(cx, |ws, _| {
        ws.snip.sheet.as_ref().expect("editor").0.entity_id()
    });
    ws.update_in(cx, |ws, window, cx| {
        let i = ws.tabs.len() - 1;
        ws.move_tab_to_new_window(i, window, cx)
    });
    cx.run_until_parked();
    let handle = ws.read_with(cx, |ws, _| {
        ws.strips.last().and_then(|s| s.handle).expect("window")
    });
    let mut there = VisualTestContext::from_window(handle, cx);
    let cx = &mut there;
    cx.run_until_parked();
    click("snippet-button-new", cx);
    let at = cx
        .debug_bounds("snippet-button-0")
        .expect("there, too")
        .center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    ws.read_with(cx, |ws, _| {
        assert_eq!(ws.snip.sheet.as_ref().map(|s| s.0.entity_id()), Some(open));
    });
}

#[test]
fn a_line_break_at_the_end_presses_no_enter() {
    in_profile(&format!("{CHILD}breaks_child"));
}

/// `snippets.toml` was written by hand. Whatever is at the end of a text, a button, the panel, the command box and the
/// variables put it in without Enter. One that has nothing else, or only an empty variable, says so.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_line_break_at_the_end_presses_no_enter"]
fn breaks_child(cx: &mut TestAppContext) {
    let dir = myxterm_sessions::data_dir().expect("dir");
    std::fs::create_dir_all(&dir).expect("dir");
    let texts = [
        r#""reboot\n""#,
        r#""reboot\r""#,
        r#""reboot\r\n\r\n""#,
        r#""reboot\n  \n""#,
        "\"\"\"\nreboot\n\"\"\"",
        r#""{{what=reboot}}\n""#,
        r#""{{what}}\n""#,
    ];
    let one =
        |(i, t): (usize, &str)| format!("[[snippet]]\nid = \"{i}\"\nname = \"{i}\"\ntext = {t}\n");
    let file: String = texts.into_iter().enumerate().map(one).collect();
    std::fs::write(dir.join("snippets.toml"), format!("version = 1\n{file}")).expect("write");
    let (ws, cx) = start(cx);
    let v = terminal(&ws, cx);
    ws.update(cx, |ws, cx| {
        ws.snippets().expect("understood");
        (0..texts.len()).for_each(|i| ws.set_snippet_button(&i.to_string(), true));
        cx.notify();
    });
    cx.run_until_parked();
    let mut before = String::new();
    for i in 0..6 {
        for by_button in [true, false] {
            match by_button {
                true => click(&format!("snippet-button-{i}"), cx),
                false => ws.update_in(cx, |ws, window, cx| {
                    ws.use_snippet(&i.to_string(), window, cx)
                }),
            }
            cx.run_until_parked();
            if i == 5 {
                click("snippet-use", cx);
            }
            before += "reboot";
            assert_eq!(written(&v, cx), before, "{i}, button: {by_button}");
        }
    }
    click("snippet-button-6", cx);
    click("snippet-use", cx);
    assert!(sheet_open(cx), "nothing to insert: it stays");
    assert!(sheet_note(&ws, cx).contains("values are empty"));
    assert_eq!(written(&v, cx), before);
}

/// Two consoles in one tab with multi-input on, which take a pasted line each second.
fn consoles(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> [super::super::panel_tests::Term; 2] {
    use super::super::panel_tests::{settle, ssh_tab, tab_of};
    cx.executor().allow_parking();
    let terms = ["r1", "r2"].map(|host| ssh_tab(ws, host, cx));
    let slow = myxterm_sessions::terminal::TerminalOptions {
        paste_line_ms: Some(1000),
        ..Default::default()
    };
    ws.update_in(cx, |ws, window, cx| {
        let [to, from] = (terms.each_ref()).map(|t| ws.tabs[tab_of(ws, t)].key());
        ws.join_tab_into(from, to, window, cx);
        let i = tab_of(ws, &terms[0]);
        ws.activate(i, window, cx);
        ws.start_multi_input(i, cx);
        for t in &terms {
            t.view.update(cx, |v, cx| v.set_options(slow.clone(), cx));
        }
    });
    cx.run_until_parked();
    let (all, now) = (multi_input::Target::AllGuarded, std::time::Instant::now());
    let press = multi_input::Press {
        clicks: 1,
        repeat: false,
    };
    ws.update(cx, |ws, cx| {
        ws.include_press(MAIN_STRIP, all, press, now, cx);
        let later = now + std::time::Duration::from_secs(1);
        ws.include_press(MAIN_STRIP, all, press, later, cx);
    });
    settle(cx);
    terms
}

/// The keyboard goes to `v`, a pane of the tab in front.
fn focus(ws: &Entity<Workspace>, v: &Entity<TerminalView>, cx: &mut VisualTestContext) {
    ws.update_in(cx, |ws, window, cx| {
        let i = ws.active_in(window);
        if let Some(Tab::Terminal(t)) = ws.tabs.get_mut(i) {
            t.focused = t.panes.iter().position(|p| p.view == *v).expect("pane");
        }
        window.focus(&v.focus_handle(cx), cx);
    });
    cx.run_until_parked();
}

fn with_button(ws: &Entity<Workspace>, text: &str, cx: &mut VisualTestContext) -> String {
    let id = ws.update(cx, |ws, cx| {
        let id = (ws.snippets().expect("store")).add("Load", text);
        let id = id.expect("add");
        ws.set_snippet_button(&id, true);
        cx.notify();
        id
    });
    cx.run_until_parked();
    id
}

fn runs(v: &Entity<TerminalView>, cx: &mut VisualTestContext) -> bool {
    v.read_with(cx, |v, _| v.slow_for_test().is_some())
}

#[test]
fn a_buttons_slow_paste_is_stopped_in_its_pane_only() {
    in_profile(&format!("{CHILD}stop_child"));
}

/// Two routers in multi-input, each gets a configuration by a button: Esc in one leaves the other's alone. A paste of the
/// whole group stops in the whole group, but for what a button put into a pane before it.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_buttons_slow_paste_is_stopped_in_its_pane_only"]
fn stop_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let [a, b] = consoles(&ws, cx);
    let id = with_button(&ws, "one\ntwo\nthree", cx);
    let press = |t: &Entity<TerminalView>, cx: &mut VisualTestContext| {
        focus(&ws, t, cx);
        click("snippet-button-0", cx);
        keys("enter", cx);
        assert!(runs(t, cx));
    };
    press(&a.view, cx);
    assert!(!runs(&b.view, cx), "one terminal only");
    press(&b.view, cx);
    keys("escape", cx);
    assert_eq!((runs(&a.view, cx), runs(&b.view, cx)), (true, false));
    // The whole group's, from the panel: it waits behind the one that runs in the first.
    ws.update_in(cx, |ws, window, cx| ws.use_snippet(&id, window, cx));
    cx.run_until_parked();
    keys("enter", cx);
    let lines = |t: &Entity<TerminalView>, cx: &mut VisualTestContext| {
        t.read_with(cx, |v, _| v.slow_for_test().map(|(_, lines, _)| lines))
    };
    assert_eq!((lines(&a.view, cx), lines(&b.view, cx)), (Some(6), Some(3)));
    keys("escape", cx);
    assert_eq!((lines(&a.view, cx), lines(&b.view, cx)), (Some(3), None));
    focus(&ws, &a.view, cx);
    keys("escape", cx);
    // And one that all of them run stops everywhere.
    ws.update_in(cx, |ws, window, cx| ws.use_snippet(&id, window, cx));
    cx.run_until_parked();
    keys("enter", cx);
    assert!(runs(&a.view, cx) && runs(&b.view, cx));
    keys("escape", cx);
    assert!(!runs(&a.view, cx) && !runs(&b.view, cx));
}

/// `ms` of the paste's clock.
fn wait(ms: u64, cx: &mut VisualTestContext) {
    for _ in 0..ms.div_ceil(100) {
        // The writer is a real thread: a pause begins only when it has written.
        std::thread::sleep(std::time::Duration::from_millis(2));
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(100));
        cx.run_until_parked();
    }
}

/// Where the strip says that typing in the focused pane goes.
fn typing(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    ws.update_in(cx, |ws, window, cx| {
        let Some(Tab::Terminal(t)) = ws.tabs.get(ws.active_in(window)) else {
            panic!("a terminal in front");
        };
        ws.pill_multi_input(t, true, cx).expect("multi-input")
    })
}

#[test]
fn ctrl_c_elsewhere_leaves_a_buttons_paste_alone() {
    in_profile(&format!("{CHILD}ctrl_c_child"));
}

/// The first Ctrl+C stops the paste of its own pane, the next one is typed into the whole group.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by ctrl_c_elsewhere_leaves_a_buttons_paste_alone"]
fn ctrl_c_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let [a, b] = consoles(&ws, cx);
    with_button(&ws, "one\ntwo\nthree", cx);
    for t in [&a.view, &b.view] {
        focus(&ws, t, cx);
        click("snippet-button-0", cx);
        keys("enter", cx);
    }
    for left in 0..3 {
        b.view.update(cx, |v, cx| v.type_for_test(b"\x03", cx));
        cx.run_until_parked();
        assert_eq!(
            (runs(&a.view, cx), runs(&b.view, cx)),
            (true, false),
            "{left}"
        );
    }
    assert!(mirrored(&a.view, cx).ends_with("\x03\x03"), "they arrived");
}

#[test]
fn a_buttons_paste_ends_before_the_groups_begins() {
    in_profile(&format!("{CHILD}behind_child"));
}

/// The group's paste waits behind one that a button put into the first pane. While that one runs, Esc and typing are for
/// it. Then the group's runs there as in the others, and Esc stops it in all of them.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_buttons_paste_ends_before_the_groups_begins"]
fn behind_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let [a, b] = consoles(&ws, cx);
    with_button(&ws, "one\ntwo\nthree", cx);
    let long = vec!["x"; 20].join("\n");
    let long = ws.update(cx, |ws, _| {
        (ws.snippets().expect("store").add("Long", &long)).expect("add")
    });
    focus(&ws, &a.view, cx);
    click("snippet-button-0", cx);
    keys("enter", cx);
    assert!(
        typing(&ws, cx).contains("stays here"),
        "{}",
        typing(&ws, cx)
    );
    assert!(
        cx.debug_bounds("slow-paste-alone").is_some(),
        "and the card"
    );
    focus(&ws, &b.view, cx);
    assert!(typing(&ws, cx).contains("goes to 2 of 2"));
    ws.update_in(cx, |ws, window, cx| ws.use_snippet(&long, window, cx));
    cx.run_until_parked();
    keys("enter", cx);
    assert!(cx.debug_bounds("slow-paste-alone").is_some(), "still");
    wait(5_000, cx);
    focus(&ws, &a.view, cx);
    assert!(runs(&a.view, cx) && runs(&b.view, cx));
    assert!(cx.debug_bounds("slow-paste").is_some());
    assert!(cx.debug_bounds("slow-paste-alone").is_none(), "the group's");
    assert!(typing(&ws, cx).contains("goes to 2 of 2"));
    keys("escape", cx);
    assert!(!runs(&a.view, cx) && !runs(&b.view, cx));
}

#[test]
fn what_began_in_one_pane_is_not_the_groups() {
    in_profile(&format!("{CHILD}own_child"));
}

/// A character each second.
fn by_character() -> myxterm_sessions::terminal::TerminalOptions {
    myxterm_sessions::terminal::TerminalOptions {
        paste_block: Some(1),
        paste_block_ms: Some(1000),
        ..Default::default()
    }
}

/// The path of an uploaded file, and a paste from before multi-input was switched on: the group's paste waits behind it,
/// and Esc stops only this pane.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by what_began_in_one_pane_is_not_the_groups"]
fn own_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let [a, b] = consoles(&ws, cx);
    let id = with_button(&ws, "one\ntwo\nthree", cx);
    a.view.update(cx, |v, cx| v.set_options(by_character(), cx));
    for path in [true, false] {
        focus(&ws, &a.view, cx);
        if path {
            a.view.update(cx, |v, cx| v.insert_path("'/tmp/a b'", cx));
        } else {
            a.view.update(cx, |v, cx| {
                v.set_member(false, cx);
                v.paste_for_test("four\nfive\n", cx);
            });
            keys("enter", cx);
            a.view.update(cx, |v, cx| v.set_member(true, cx));
        }
        focus(&ws, &b.view, cx);
        ws.update_in(cx, |ws, window, cx| ws.use_snippet(&id, window, cx));
        cx.run_until_parked();
        keys("enter", cx);
        assert!(runs(&a.view, cx) && runs(&b.view, cx));
        focus(&ws, &a.view, cx);
        keys("escape", cx);
        assert_eq!(
            (runs(&a.view, cx), runs(&b.view, cx)),
            (false, true),
            "{path}"
        );
        focus(&ws, &b.view, cx);
        keys("escape", cx);
    }
}

#[test]
fn a_pane_says_that_a_button_was_for_it_alone() {
    in_profile(&format!("{CHILD}alone_child"));
}

/// Enter goes to the whole group, so while the line waits for it, the pane says over its terminal that only it has the
/// line. Outside a group it says nothing.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_pane_says_that_a_button_was_for_it_alone"]
fn alone_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let id = with_button(&ws, "uptime", cx);
    let says = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.debug_bounds("alone-line")
    };
    let single = terminal(&ws, cx);
    click("snippet-button-0", cx);
    assert_eq!(written(&single, cx), "uptime");
    assert_eq!(says(cx), None);
    let [web, admin, _] = group(&ws, cx);
    let insert = |cx: &mut VisualTestContext| {
        focus(&ws, &web, cx);
        click("snippet-button-0", cx);
        assert!(web.read_with(cx, |v, _| v.alone_line_for_test()));
        assert!(
            says(cx).is_some_and(|b| b.size.height > px(20.0)),
            "in sight"
        );
        assert!(!admin.read_with(cx, |v, _| v.alone_line_for_test()));
    };
    type Ends<'a> = (&'a str, &'a dyn Fn(&mut VisualTestContext));
    let ends: [Ends; 6] = [
        ("Enter", &|cx| keys("enter", cx)),
        ("Ctrl+C", &|cx| {
            web.update(cx, |v, cx| v.type_for_test(b"\x03", cx))
        }),
        ("Enter in another pane", &|cx| {
            focus(&ws, &admin, cx);
            keys("enter", cx);
        }),
        ("Ctrl+U", &|cx| {
            web.update(cx, |v, cx| v.type_for_test(b"\x15", cx))
        }),
        ("a click on it", &|cx| click("alone-line", cx)),
        ("out of the group", &|cx| {
            web.update(cx, |v, cx| v.set_member(false, cx))
        }),
    ];
    for (what, end) in ends {
        insert(cx);
        cx.simulate_input(" -p");
        assert!(says(cx).is_some(), "{what}: the line goes on");
        ws.update_in(cx, |ws, window, cx| ws.use_snippet(&id, window, cx));
        assert!(says(cx).is_some(), "{what}: also with a text for all");
        end(cx);
        assert_eq!(says(cx), None, "{what}");
    }
    // The line is still there when the pane is in the group again, or came into it only now.
    let member = |on: bool, cx: &mut VisualTestContext| {
        web.update(cx, |v, cx| v.set_member(on, cx));
        cx.run_until_parked();
    };
    member(true, cx);
    assert!(says(cx).is_some());
    keys("enter", cx);
    member(false, cx);
    click("snippet-button-0", cx);
    assert_eq!(says(cx), None);
    member(true, cx);
    assert!(says(cx).is_some());
    // Locked, Enter goes nowhere.
    web.update(cx, |v, cx| v.press_watch(cx));
    member(true, cx);
    assert_eq!(says(cx), None);
}

#[test]
fn a_slow_paste_says_at_its_end_that_its_line_waits() {
    in_profile(&format!("{CHILD}end_child"));
}

/// The last line of a button's slow paste has no Enter. The pane says so when it is there, unless the group's Enter came
/// after it meanwhile. In the narrow pane of a split all of it is in sight, and not over the line it is about.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_slow_paste_says_at_its_end_that_its_line_waits"]
fn end_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let [a, b] = consoles(&ws, cx);
    with_button(&ws, "one\ntwo\nthree", cx);
    let press = |cx: &mut VisualTestContext| {
        focus(&ws, &a.view, cx);
        click("snippet-button-0", cx);
        keys("enter", cx);
        assert!(runs(&a.view, cx));
        assert!(cx.debug_bounds("alone-line").is_none(), "the card says it");
    };
    press(cx);
    wait(5_000, cx);
    assert!(!runs(&a.view, cx));
    let low = cx.debug_bounds("alone-line").expect("it waits");
    a.tx.send(b"\x1b[99;1H".to_vec()).expect("open");
    super::super::panel_tests::settle(cx);
    let high = cx.debug_bounds("alone-line").expect("still");
    assert!(high.top() < low.top(), "{high:?} {low:?}");
    cx.simulate_resize(gpui::size(px(640.0), px(600.0)));
    super::super::panel_tests::settle(cx);
    let narrow = cx.debug_bounds("alone-line").expect("still");
    let pane = (a.view.read_with(cx, |v, _| v.bounds_for_test())).expect("drawn");
    assert!(
        narrow.size.height > high.size.height,
        "all of it, in more lines"
    );
    assert!(narrow.left() >= pane.left() && narrow.right() <= pane.right());
    assert!(narrow.bottom() <= pane.bottom(), "{narrow:?} {pane:?}");
    keys("enter", cx);
    assert!(cx.debug_bounds("alone-line").is_none());
    press(cx);
    focus(&ws, &b.view, cx);
    keys("enter", cx);
    wait(5_000, cx);
    assert!(!runs(&a.view, cx));
    assert!(cx.debug_bounds("alone-line").is_none(), "that ran it");
    // The card of the paste itself, with all it can say: whole, and not over the line of the terminal it is about.
    for (at, home) in [
        ("top", "\x1b[2J\x1b[H"),
        ("top", "\x1b[2J\x1b[6;1H"),
        ("bottom", "\x1b[2J\x1b[99;1H"),
    ] {
        a.tx.send(home.as_bytes().to_vec()).expect("open");
        super::super::panel_tests::settle(cx);
        press(cx);
        cx.simulate_input("x");
        super::super::panel_tests::settle(cx);
        let pane = (a.view.read_with(cx, |v, _| v.bounds_for_test())).expect("drawn");
        let card = cx.debug_bounds("slow-paste").expect("the card");
        assert_eq!(
            card.top() > pane.center().y,
            at == "top",
            "{card:?} {pane:?}"
        );
        assert_eq!(
            card.bottom() < pane.center().y,
            at == "bottom",
            "{card:?} {pane:?}"
        );
        for part in [
            "slow-paste",
            "slow-paste-alone",
            "slow-paste-text",
            "slow-paste-stop",
        ] {
            let b = cx.debug_bounds(part).expect(part);
            assert!(
                b.left() >= pane.left() && b.right() <= pane.right(),
                "{part}: {b:?} {pane:?}"
            );
            assert!(
                b.top() >= card.top() && b.bottom() <= card.bottom(),
                "{part}: {b:?} {card:?}"
            );
        }
        click("slow-paste-stop", cx);
        assert!(!runs(&a.view, cx));
    }
    // Stopped inside a line, its start waits.
    a.view.update(cx, |v, cx| v.set_options(by_character(), cx));
    press(cx);
    keys("escape", cx);
    assert!(cx.debug_bounds("alone-line").is_some());
}

#[test]
fn nothing_is_inserted_while_a_paste_runs() {
    in_profile(&format!("{CHILD}busy_child"));
}

/// Then the sheet with the variables stays, and says why. The same for an open box "Compose text".
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by nothing_is_inserted_while_a_paste_runs"]
fn busy_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let [a, _] = consoles(&ws, cx);
    with_button(&ws, "ping {{host=a}}", cx);
    focus(&ws, &a.view, cx);
    click("snippet-button-0", cx);
    a.view.update(cx, |v, cx| {
        v.set_options(by_character(), cx);
        v.insert_path("/tmp/a", cx);
    });
    let before = written(&a.view, cx);
    click("snippet-use", cx);
    assert!(sheet_open(cx));
    assert!(sheet_note(&ws, cx).contains("A paste is still running"));
    a.view.update(cx, |v, cx| v.stop_slow(cx));
    a.view
        .update_in(cx, |v, window, cx| v.compose(window, cx))
        .expect("the box");
    click("snippet-use", cx);
    assert!(sheet_open(cx));
    assert!(sheet_note(&ws, cx).contains("Compose text"));
    assert_eq!(written(&a.view, cx), before);
}

#[test]
fn the_bars_menu_is_never_blank() {
    in_profile(&format!("{CHILD}blank_child"));
}

/// Something about the snippets changes while the menu is open: its rows are there in the very next frame.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_bars_menu_is_never_blank"]
fn blank_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    terminal(&ws, cx);
    let id = with_button(&ws, "uptime", cx);
    ws.update_in(cx, |ws, window, cx| {
        let ev = gpui::ClickEvent::Keyboard(gpui::KeyboardClickEvent::default());
        ws.open_snippet_menu(vec![id], &ev, window, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("snippet-more-0").is_some());
    ws.update(cx, |ws, cx| {
        ws.snippet_bar.marks_changed();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("snippet-more-0").is_some());
}

#[test]
fn a_line_with_a_break_at_its_end_runs_on_hosts() {
    in_profile(&format!("{CHILD}run_on_child"));
}

/// Written by hand. One of several lines is still refused.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_line_with_a_break_at_its_end_runs_on_hosts"]
fn run_on_child(cx: &mut TestAppContext) {
    let dir = myxterm_sessions::data_dir().expect("dir");
    std::fs::create_dir_all(&dir).expect("dir");
    let texts = [r#""uptime\n""#, r#""df {{what=-h}}\r\n""#, r#""id\nmount""#];
    let one =
        |(i, t): (usize, &str)| format!("[[snippet]]\nid = \"{i}\"\nname = \"{i}\"\ntext = {t}\n");
    let file: String = texts.into_iter().enumerate().map(one).collect();
    std::fs::write(dir.join("snippets.toml"), format!("version = 1\n{file}")).expect("write");
    let (ws, cx) = start(cx);
    ws.update(cx, |ws, _| ws.snippets().map(|_| ()).expect("understood"));
    let command = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, cx| {
            ws.tabs.iter().find_map(|t| match t {
                Tab::RunOn(v) => Some(v.read(cx).command_for_test(cx)),
                _ => None,
            })
        })
    };
    for (i, want) in ["uptime", "df -h", "df -h"].into_iter().enumerate() {
        ws.update_in(cx, |ws, window, cx| {
            ws.run_snippet_on(&i.to_string(), window, cx)
        });
        cx.run_until_parked();
        if i == 1 {
            click("snippet-use", cx);
        }
        assert_eq!(command(&ws, cx).as_deref(), Some(want), "{i}");
    }
}

#[test]
fn an_answer_to_a_buttons_paste_stays_in_its_pane() {
    in_profile(&format!("{CHILD}answer_child"));
}

/// The paste waits for the prompt because its program asks something, and the card says "You can type an answer". That is
/// for the pane whose paste it is. Afterwards typing goes to the group again.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_answer_to_a_buttons_paste_stays_in_its_pane"]
fn answer_child(cx: &mut TestAppContext) {
    use super::super::panel_tests::settle;
    let (ws, cx) = start(cx);
    let [a, b] = consoles(&ws, cx);
    let waits = myxterm_sessions::terminal::TerminalOptions {
        paste_wait: myxterm_sessions::terminal::PasteWait::Prompt,
        ..Default::default()
    };
    a.view.update(cx, |v, cx| v.set_options(waits, cx));
    let says = |out: &str, cx: &mut VisualTestContext| {
        a.tx.send(out.as_bytes().to_vec()).expect("open");
        settle(cx);
    };
    let wait = |ms: u64, cx: &mut VisualTestContext| {
        wait(ms, cx);
        settle(cx);
    };
    says("r1#", cx);
    with_button(&ws, "erase\nend", cx);
    focus(&ws, &a.view, cx);
    click("snippet-button-0", cx);
    keys("enter", cx);
    wait(200, cx);
    says("erase", cx);
    wait(200, cx);
    says("\r\nErase all? [yes/no] ", cx);
    wait(11_000, cx);
    let stuck = a.view.read_with(cx, |v, _| v.slow_for_test());
    assert_eq!(stuck, Some((1, 2, true)), "it waits for an answer");
    assert!(typing(&ws, cx).contains("stays here"));
    assert!(cx.debug_bounds("slow-paste-alone").is_some());
    cx.simulate_input("yes");
    keys("enter", cx);
    assert!(cx.debug_bounds("slow-paste-alone").is_some(), "it goes on");
    assert!(written(&a.view, cx).ends_with("yes\r"));
    assert_eq!(mirrored(&b.view, cx), "", "nobody asked there");
    says("\r\nr1#", cx);
    wait(2_000, cx);
    says("end", cx);
    wait(500, cx);
    says("\r\nr1#", cx);
    wait(2_000, cx);
    assert!(!runs(&a.view, cx));
    assert!(
        cx.debug_bounds("alone-line").is_some(),
        "the last line waits"
    );
    cx.simulate_input("ls");
    assert_eq!(mirrored(&b.view, cx), "ls");
}

#[test]
fn a_row_of_the_bars_menu_gives_the_keyboard_back() {
    in_profile(&format!("{CHILD}row_child"));
}

/// The row that was pressed with Enter goes. When nothing is inserted, or the variables are cancelled, the terminal has the
/// keyboard, not nobody.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_row_of_the_bars_menu_gives_the_keyboard_back"]
fn row_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let v = terminal(&ws, cx);
    cx.update(|window, _| window.activate_window());
    let plain = with_button(&ws, "uptime", cx);
    let asks = with_button(&ws, "ping {{host}}", cx);
    let press = |id: &str, cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, cx| {
            let ev = gpui::ClickEvent::Keyboard(gpui::KeyboardClickEvent::default());
            ws.open_snippet_menu(vec![id.to_owned()], &ev, window, cx);
        });
        cx.run_until_parked();
        assert!(!cx.update(|window, cx| v.focus_handle(cx).is_focused(window)));
        keys("enter", cx);
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").expect("a key"),
        });
        cx.run_until_parked();
    };
    let has =
        |cx: &mut VisualTestContext| cx.update(|window, cx| v.focus_handle(cx).is_focused(window));
    v.update(cx, |v, cx| v.press_watch(cx));
    press(&plain, cx);
    assert_eq!(written(&v, cx), "");
    assert!(has(cx), "refused");
    v.update(cx, |v, cx| v.press_watch(cx));
    press(&asks, cx);
    assert!(sheet_open(cx));
    keys("escape", cx);
    assert!(!sheet_open(cx) && has(cx), "cancelled");
}

#[test]
fn a_button_without_its_snippet_does_not_count() {
    in_profile(&format!("{CHILD}count_child"));
}

/// The limit is for buttons that are there. Ids of removed snippets go when the list changes, but never while the file
/// can't be read: they may all be in it.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_button_without_its_snippet_does_not_count"]
fn count_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let saved = || crate::app_settings::load().0.snippet_buttons;
    let most = snippet_bar::MAX_BUTTONS;
    let ids: Vec<String> = ws.update(cx, |ws, cx| {
        let s = ws.snippets().expect("store");
        let ids: Vec<String> = (0..most)
            .map(|i| s.add(&format!("s{i:03}"), "id").expect("add"))
            .collect();
        ws.snippet_bar.on = true;
        ws.snippet_bar.buttons = (1..most).map(|i| format!("gone-{i}")).collect();
        ws.snippet_bar.buttons.push(ids[0].clone());
        cx.notify();
        ids
    });
    cx.run_until_parked();
    let more = |cx: &mut VisualTestContext| {
        click("snippet-button-new", cx);
        cx.simulate_input("More");
        keys("enter", cx);
        cx.simulate_input("ls");
        click("snippet-save", cx);
        !sheet_open(cx)
    };
    assert!(more(cx), "one button is there");
    assert_eq!(saved().len(), 2);
    assert_eq!(saved()[0], ids[0]);
    // Full: said before anything is saved.
    ws.update(cx, |ws, _| ws.snippet_bar.buttons = ids.clone());
    let before = kept(&ws, cx).len();
    assert!(!more(cx) && kept(&ws, cx).len() == before);
    keys("escape escape", cx);
    // A list written by hand: more ids than there can be buttons, and the first ones of removed snippets.
    ws.update(cx, |ws, cx| {
        let mut list: Vec<String> = (0..most).map(|i| format!("gone-{i}")).collect();
        list.extend(ids.iter().cloned());
        let settings = crate::app_settings::Settings {
            snippet_bar: true,
            snippet_buttons: list.clone(),
            ..crate::app_settings::load().0
        };
        ws.snippet_bar = snippet_bar::SnippetBar::new(&settings);
        ws.save_settings();
        assert_eq!(saved(), list, "nothing is cut off");
        cx.notify();
    });
    let n = ws.update_in(cx, |ws, window, _| ws.snippet_buttons(window).len());
    assert_eq!(n, most, "all that are there");
    // Not read, or not understood: nothing goes but the one that is meant.
    let path = myxterm_sessions::data_dir()
        .expect("dir")
        .join("snippets.toml");
    std::fs::write(&path, "version = 1\nsnippet = 3").expect("write");
    for damaged in [false, true] {
        ws.update(cx, |ws, cx| {
            ws.snip = SnippetsPanel::new(cx);
            assert!(!damaged || ws.snippets().is_err());
            ws.snippet_bar.buttons = ids.clone();
            ws.set_snippet_button(&ids[1], false);
        });
        assert_eq!(saved().len(), most - 1, "damaged: {damaged}");
    }
}

#[test]
fn the_bar_measures_its_buttons_once() {
    in_profile(&format!("{CHILD}drawn_child"));
}

/// The same words are drawn frame after frame, until a snippet, the list or a mark of the sync changes.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_bar_measures_its_buttons_once"]
fn drawn_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    terminal(&ws, cx);
    let id = with_button(&ws, "uptime", cx);
    let drawn = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        ws.update_in(cx, |ws, window, _| ws.snippet_buttons(window))
    };
    let same = |a: &_, b: &_| std::rc::Rc::ptr_eq(a, b);
    let first = drawn(cx);
    assert!(same(&first, &drawn(cx)), "another frame");
    ws.update(cx, |ws, _| {
        let s = ws.snippets().expect("store");
        let mut one = s.get(&id).expect("there").clone();
        one.name = "A much longer name".into();
        s.update(one).expect("update");
    });
    let before = cx.debug_bounds("snippet-button-0").expect("drawn").size;
    let named = drawn(cx);
    assert!(!same(&first, &named));
    let after = cx.debug_bounds("snippet-button-0").expect("drawn").size;
    assert!(after.width > before.width, "{before:?} {after:?}");
    with_button(&ws, "id", cx);
    let two = drawn(cx);
    assert_eq!((named.len(), two.len()), (1, 2));
    ws.update(cx, |ws, _| ws.snippet_bar.marks_changed());
    assert!(!same(&two, &drawn(cx)));
}

#[test]
fn a_click_while_a_paste_waits_is_answered() {
    in_profile(&format!("{CHILD}waits_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_click_while_a_paste_waits_is_answered"]
fn waits_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let v = terminal(&ws, cx);
    with_button(&ws, "id\nmount", cx);
    click("snippet-button-0", cx);
    let card = |cx: &mut VisualTestContext| v.read_with(cx, |v, _| v.pending_paste_for_test());
    assert!(card(cx).is_some());
    click("snippet-button-0", cx);
    let said = ws.read_with(cx, |ws, _| ws.toasts.last().map(|t| t.text.to_string()));
    let said = said.unwrap_or_default();
    assert!(said.contains("A paste waits"), "{said}");
    assert!(card(cx).is_some() && written(&v, cx).is_empty());
}

#[test]
fn what_is_open_in_the_other_window_is_said() {
    in_profile(&format!("{CHILD}other_child"));
}

/// One window at a time has a sheet of the snippets. The other one says what to do about it: the editor and the variables
/// are two things.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by what_is_open_in_the_other_window_is_said"]
fn other_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    terminal(&ws, cx);
    let id = with_button(&ws, "ping {{host}}", cx);
    for (fills, want) in [(true, "asks for the values"), (false, "Save or close")] {
        ws.update_in(cx, |ws, window, cx| match fills {
            true => ws.use_snippet(&id, window, cx),
            false => ws.edit_snippet(Some(&id), "", window, cx),
        });
        cx.run_until_parked();
        assert!(sheet_open(cx));
        let said = ws.update_in(cx, |ws, window, cx| {
            ws.edit_snippet(None, "", window, cx);
            ws.info.clone().unwrap_or_default()
        });
        assert!(said.contains(want), "{said}");
        cx.run_until_parked();
        keys("escape", cx);
        assert!(!sheet_open(cx));
    }
}
