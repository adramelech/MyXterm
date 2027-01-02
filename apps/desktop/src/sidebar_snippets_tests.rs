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
    let ends: [Ends; 5] = [
        ("Enter", &|cx| keys("enter", cx)),
        ("Ctrl+C", &|cx| {
            web.update(cx, |v, cx| v.type_for_test(b"\x03", cx))
        }),
        ("Enter in another pane", &|cx| {
            focus(&ws, &admin, cx);
            keys("enter", cx);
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
        web.update(cx, |v, cx| v.type_for_test(b"\x15", cx));
        assert!(
            says(cx).is_some(),
            "{what}: Ctrl+U may have cleared nothing"
        );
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

/// Buttons that press Enter for these texts, in their order.
fn with_enter(ws: &Entity<Workspace>, texts: &[&str], cx: &mut VisualTestContext) -> Vec<String> {
    let ids = texts.iter().map(|text| {
        let id = with_button(ws, text, cx);
        ws.update(cx, |ws, _| ws.set_snippet_enter(&id, true, "Load", text));
        id
    });
    let ids = ids.collect();
    ws.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    ids
}

/// What was said last at the bottom of the window. It is taken away.
fn said(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    ws.update(cx, |ws, _| {
        let last = (ws.toasts.pop_if(|t| !t.disclosure)).map(|t| t.text.to_string());
        ws.info.take().or(last).unwrap_or_default()
    })
}

#[test]
fn a_button_presses_enter_only_when_that_is_ticked() {
    in_profile(&format!("{CHILD}enter_child"));
}

/// The tick is in the editor under the one for the button, off at first, and kept in the settings, not with the snippet.
/// The button shows a sign for it. The panel never presses Enter.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_button_presses_enter_only_when_that_is_ticked"]
fn enter_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    let far = Far::new(&ws, DEVICE, cx);
    let v = far.t.view.clone();
    let id = with_button(&ws, "uptime", cx);
    let saved = || crate::app_settings::load().0.snippet_enter;
    let width = |cx: &mut VisualTestContext| {
        let b = cx.debug_bounds("snippet-button-0").expect("the button");
        b.size.width
    };
    let edit = |cx: &mut VisualTestContext| {
        let at = cx.debug_bounds("snippet-button-0").expect("it").center();
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
    };
    far.press(0, cx);
    assert_eq!(written(&v, cx), "uptime", "off at first");
    keys("enter", cx);
    let plain = width(cx);

    edit(cx);
    click("snippet-in-bar", cx);
    assert!(cx.debug_bounds("snippet-enter").is_none(), "no button");
    click("snippet-in-bar", cx);
    click("snippet-enter", cx);
    click("snippet-save", cx);
    assert!(saved().len() == 1 && saved().contains_key(&id));
    assert!(width(cx) > plain, "the sign");
    far.press(0, cx);
    assert_eq!(written(&v, cx), "uptime\ruptime\r");
    assert_eq!(said(&ws, cx), "");
    far.press(0, cx);
    assert_eq!(written(&v, cx), "uptime\ruptime\ruptime\r", "and again");
    // The panel and the command box.
    ws.update_in(cx, |ws, window, cx| ws.use_snippet(&id, window, cx));
    cx.run_until_parked();
    assert!(written(&v, cx).ends_with("\ruptime"));
    keys("enter", cx);

    // The user's own change in the editor, where the tick is in sight, keeps it.
    edit(cx);
    keys("tab", cx);
    cx.simulate_input("x");
    click("snippet-save", cx);
    let text = ws.read_with(cx, |ws, _| ws.snip.get(&id).expect("there").clone());
    assert!(text.text != "uptime" || text.name != "Load");
    far.press(0, cx);
    assert!(written(&v, cx).ends_with(&format!("{}\r", text.text)));

    // Without the button it is gone, also when the button comes back.
    for _ in 0..2 {
        ws.update_in(cx, |ws, window, cx| {
            ws.edit_snippet(Some(&id), "", window, cx)
        });
        cx.run_until_parked();
        click("snippet-in-bar", cx);
        click("snippet-save", cx);
        assert!(saved().is_empty());
    }
    let before = written(&v, cx);
    far.press(0, cx);
    assert_eq!(written(&v, cx), format!("{before}{}", text.text));
}

#[test]
fn enter_is_only_for_one_known_line() {
    in_profile(&format!("{CHILD}line_child"));
}

/// Several lines, a text that asks first, variables, something on the line already.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by enter_is_only_for_one_known_line"]
fn line_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    let far = Far::new(&ws, DEVICE, cx);
    let v = far.t.view.clone();
    let texts = [
        "uptime",
        "id\nmount",
        "ping {{h=a}}",
        "echo \u{202e}x",
        "ping {{h=a}}\nid",
    ];
    with_enter(&ws, &texts, cx);
    let mut want = String::new();
    // What the user typed stands there.
    far.types("rm ", cx);
    click("snippet-button-0", cx);
    want += "rm uptime";
    assert_eq!(written(&v, cx), want);
    assert!(said(&ws, cx).contains("for sure"));
    far.says("uptime", cx);
    click("snippet-button-0", cx);
    want += "uptime";
    assert_eq!(written(&v, cx), want, "nor behind that");
    assert!(said(&ws, cx).contains("for sure"));
    keys("up", cx);
    keys("enter", cx);
    want = written(&v, cx);
    // The shell's history: the keys don't tell what is there.
    keys("up", cx);
    want += "\u{1b}[A";
    far.says("\r\nr1#sh ver", cx);
    click("snippet-button-0", cx);
    want += "uptime";
    assert_eq!(written(&v, cx), want);
    assert!(said(&ws, cx).contains("for sure"));
    keys("enter", cx);
    want += "\r";

    // The paste card asks, and its Enter doesn't press another one.
    for i in [1, 3] {
        far.press(i, cx);
        assert_eq!(written(&v, cx), want, "{i}");
        assert!(said(&ws, cx).contains("asks about this text first"), "{i}");
        keys("enter", cx);
        assert!(!written(&v, cx).ends_with('\r'), "{i}");
        keys("enter", cx);
        want = written(&v, cx);
    }
    // Open, it takes nothing.
    far.press(1, cx);
    said(&ws, cx);
    far.press(0, cx);
    assert!(said(&ws, cx).contains("waits for your answer"));
    keys("escape", cx);
    assert_eq!(written(&v, cx), want);

    // The finished text counts. The sheet says that it runs.
    far.fresh(DEVICE, cx);
    want = written(&v, cx);
    let runs = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, cx| {
            let (sheet, _) = ws.snip.sheet.as_ref().expect("a sheet");
            sheet.read(cx).runs_for_test(cx)
        })
    };
    far.press(2, cx);
    assert!(runs(cx));
    click("snippet-use", cx);
    want += "ping a\r";
    assert_eq!(written(&v, cx), want);
    assert_eq!(said(&ws, cx), "");
    far.press(4, cx);
    assert!(!runs(cx), "two lines: it doesn't promise it");
}

#[test]
fn enter_is_not_pressed_where_it_costs_most() {
    in_profile(&format!("{CHILD}guarded_child"));
}

/// PROD, an administrator's shell, each pane of a multi-input group, "Watch only", and a pane that became one of them while
/// the sheet with the variables was open.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by enter_is_not_pressed_where_it_costs_most"]
fn guarded_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    with_enter(&ws, &["uptime", "ping {{h=a}}"], cx);
    let far = Far::new(&ws, DEVICE, cx);
    let v = far.t.view.clone();
    let prod = |v: &Entity<TerminalView>, on: bool, cx: &mut VisualTestContext| {
        let env = on.then(|| "prod".into());
        v.update(cx, |v, cx| v.rebind_safety(on, env, cx));
        cx.run_until_parked();
    };
    prod(&v, true, cx);
    far.press(0, cx);
    assert_eq!(written(&v, cx), "uptime");
    assert!(said(&ws, cx).contains("PROD or administrator"));
    keys("enter", cx);
    prod(&v, false, cx);
    far.press(1, cx);
    prod(&v, true, cx);
    ws.read_with(cx, |ws, cx| {
        let (sheet, _) = ws.snip.sheet.as_ref().expect("a sheet");
        assert!(!sheet.read(cx).runs_for_test(cx), "it doesn't promise it");
    });
    click("snippet-use", cx);
    assert_eq!(written(&v, cx), "uptime\rping a", "PROD meanwhile");
    assert!(said(&ws, cx).contains("PROD or administrator"));
    keys("enter", cx);
    prod(&v, false, cx);
    v.update(cx, |v, cx| v.press_watch(cx));
    far.press(0, cx);
    assert_eq!(written(&v, cx), "uptime\rping a\r");
    assert!(said(&ws, cx).contains("watch only"));
    v.update(cx, |v, cx| v.press_watch(cx));
    far.press(0, cx);
    assert_eq!(written(&v, cx), "uptime\rping a\ruptime\r");

    let panes = group(&ws, cx);
    for (v, why) in panes
        .iter()
        .zip(["multi-input", "multi-input", "PROD or admin"])
    {
        focus(&ws, v, cx);
        far.press(0, cx);
        assert_eq!(written(v, cx), "uptime");
        let said = said(&ws, cx);
        assert!(said.contains(why), "{said}");
    }
    for v in &panes {
        assert!(!mirrored(v, cx).contains('\r'));
    }
    // An administrator's shell on its own.
    panes[1].update(cx, |v, cx| v.set_member(false, cx));
    focus(&ws, &panes[1], cx);
    keys("enter", cx);
    far.press(0, cx);
    assert_eq!(written(&panes[1], cx), "uptime\ruptime");
    assert!(said(&ws, cx).contains("PROD or administrator"));
}

#[test]
fn enter_is_not_pressed_in_a_program_or_at_a_password() {
    in_profile(&format!("{CHILD}program_child"));
}

/// An editor, a question for a password. At a slow pace Enter comes behind the text, and while a paste runs nothing does.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by enter_is_not_pressed_in_a_program_or_at_a_password"]
fn program_child(cx: &mut TestAppContext) {
    use super::super::panel_tests::{settle, ssh_tab};
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    let t = ssh_tab(&ws, "r1", cx);
    with_enter(&ws, &["uptime"], cx);
    let mut want = String::new();
    for (out, why) in [
        ("\x1b[?1049h", "fills the terminal"),
        ("\x1b[?1049l\r\nops@r1's password: ", "for sure"),
        ("\r\nops@r1:~/keys$ ", ""),
    ] {
        t.tx.send(out.as_bytes().to_vec()).expect("open");
        settle(cx);
        if why.is_empty() {
            // Once by hand at this prompt.
            keys("enter", cx);
            want += "\r";
            t.tx.send(out.as_bytes().to_vec()).expect("open");
            settle(cx);
        }
        click("snippet-button-0", cx);
        want += "uptime";
        let said = said(&ws, cx);
        if why.is_empty() {
            want += "\r";
            assert_eq!(said, "");
        }
        assert!(said.contains(why), "{said}");
        assert_eq!(written(&t.view, cx), want);
        if !why.is_empty() {
            keys("enter", cx);
            want += "\r";
        }
    }
    t.view.update(cx, |v, cx| v.set_options(by_character(), cx));
    for _ in 0..2 {
        t.tx.send(DEVICE.as_bytes().to_vec()).expect("open");
        settle(cx);
        keys("enter", cx);
    }
    t.tx.send(DEVICE.as_bytes().to_vec()).expect("open");
    settle(cx);
    t.sent();
    click("snippet-button-0", cx);
    assert!(runs(&t.view, cx));
    click("snippet-button-0", cx);
    assert!(said(&ws, cx).contains("still running"));
    wait(12_000, cx);
    settle(cx);
    assert_eq!(t.sent(), "uptime\r", "once, and at its end");
    assert!(!t.view.read_with(cx, |v, _| v.alone_line_for_test()));
}

#[test]
fn a_changed_snippet_does_not_run() {
    in_profile(&format!("{CHILD}changed_child"));
}

/// Its name or text changed by sync, by another program or in another MyXterm: a click inserts it and says why. The editor
/// shows it without the tick. A damaged line in the settings is no tick.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_changed_snippet_does_not_run"]
fn changed_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    let far = Far::new(&ws, DEVICE, cx);
    let v = far.t.view.clone();
    let ids = with_enter(&ws, &["uptime"], cx);
    let change = |name: &str, text: &str, cx: &mut VisualTestContext| {
        ws.update(cx, |ws, cx| {
            let new = Snippet {
                id: ids[0].clone(),
                name: name.into(),
                text: text.into(),
            };
            ws.snippets().expect("store").update(new).expect("saved");
            cx.notify();
        });
        cx.run_until_parked();
    };
    let ran = |cx: &mut VisualTestContext| {
        let before = written(&v, cx);
        far.press(0, cx);
        let after = written(&v, cx);
        let ran = after.ends_with('\r');
        assert!(after.len() > before.len());
        if !ran {
            keys("enter", cx);
        }
        ran
    };
    assert!(ran(cx));
    for (name, text) in [("Load", "reboot"), ("Harmless", "uptime")] {
        change(name, text, cx);
        assert!(!ran(cx), "{name}: {text}");
        assert!(said(&ws, cx).contains("changed since"));
    }
    // As it was when it was ticked.
    change("Load", "uptime", cx);
    assert!(ran(cx));
    change("Load", "reboot", cx);
    let edit = |cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, cx| {
            ws.edit_snippet(Some(&ids[0]), "", window, cx)
        });
        cx.run_until_parked();
    };
    edit(cx);
    assert!(sheet_note(&ws, cx).contains("changed since"));
    click("snippet-enter", cx);
    click("snippet-save", cx);
    assert!(ran(cx), "ticked again");
    change("Load", "halt", cx);
    edit(cx);
    click("snippet-save", cx);
    assert!(!ran(cx), "looked at, not ticked");
    assert_eq!(said(&ws, cx), "");
    // Only what the settings say for this very snippet.
    for seal in ["", "00"] {
        let settings = crate::app_settings::Settings {
            snippet_enter: [(ids[0].clone(), seal.to_owned())].into(),
            ..crate::app_settings::load().0
        };
        ws.update(cx, |ws, _| {
            ws.snippet_bar = snippet_bar::SnippetBar::new(&settings);
        });
        assert!(!ran(cx));
    }
}

#[test]
fn the_administrator_can_forbid_enter() {
    in_profile(&format!("{CHILD}forbidden_child"));
}

/// The button is there without its sign, and the editor says who forbids it instead of asking. What was ticked is kept.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_administrator_can_forbid_enter"]
fn forbidden_child(cx: &mut TestAppContext) {
    use super::super::settings_page::TEST_POLICY;
    TEST_POLICY.with(|p| *p.borrow_mut() = Some(("test", vec![(snippet_bar::ENTER, "held")])));
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    let far = Far::new(&ws, DEVICE, cx);
    let v = far.t.view.clone();
    let ids = with_enter(&ws, &["uptime"], cx);
    far.press(0, cx);
    assert_eq!(written(&v, cx), "uptime");
    ws.update_in(cx, |ws, window, cx| {
        ws.edit_snippet(Some(&ids[0]), "", window, cx)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("snippet-enter").is_none());
    click("snippet-save", cx);
    assert_eq!(crate::app_settings::load().0.snippet_enter.len(), 1);
    TEST_POLICY.with(|p| *p.borrow_mut() = None);
    keys("enter", cx);
    far.press(0, cx);
    assert_eq!(written(&v, cx), "uptime\ruptime\r");
}

/// A shell that marks its prompt (OSC 133).
const MARKED: &str = "\r\n\x1b]133;D\x07\x1b]133;A\x07ops@web:~$ \x1b]133;B\x07";
/// A device that doesn't.
const DEVICE: &str = "\r\nr1#";

/// A terminal whose other end the test plays, and the button that presses Enter.
struct Far<'a> {
    ws: &'a Entity<Workspace>,
    t: super::super::panel_tests::Term,
}

impl<'a> Far<'a> {
    fn new(ws: &'a Entity<Workspace>, first: &str, cx: &mut VisualTestContext) -> Far<'a> {
        let t = super::super::panel_tests::ssh_tab(ws, "web", cx);
        let far = Far { ws, t };
        far.says(first, cx);
        far.by_hand(first, cx);
        far.t.sent();
        far.t.view.update(cx, |v, _| v.forget_written_for_test());
        far
    }

    /// The user pressed Enter at this prompt once: it is known from now on.
    fn by_hand(&self, prompt: &str, cx: &mut VisualTestContext) {
        keys("enter", cx);
        self.says(prompt, cx);
    }

    fn says(&self, out: &str, cx: &mut VisualTestContext) {
        self.t.tx.send(out.as_bytes().to_vec()).expect("open");
        super::super::panel_tests::settle(cx);
    }

    /// Typed, and echoed.
    fn types(&self, text: &str, cx: &mut VisualTestContext) {
        cx.simulate_input(text);
        self.says(text, cx);
    }

    /// A new prompt, and a click on button `i`.
    fn press(&self, i: usize, cx: &mut VisualTestContext) {
        self.says(DEVICE, cx);
        click(&format!("snippet-button-{i}"), cx);
    }

    /// Presses the button; whether Enter came with it, and what was said.
    fn click(&self, cx: &mut VisualTestContext) -> (bool, String) {
        super::super::panel_tests::settle(cx);
        self.t.sent();
        said(self.ws, cx);
        click("snippet-button-0", cx);
        super::super::panel_tests::settle(cx);
        let got = self.t.sent();
        assert!(got.contains('u'), "{got:?}");
        (got.ends_with('\r'), said(self.ws, cx))
    }

    fn runs(&self, cx: &mut VisualTestContext) -> bool {
        self.click(cx).0
    }

    /// Ctrl+C, and a new prompt.
    fn fresh(&self, prompt: &str, cx: &mut VisualTestContext) {
        self.t.view.update(cx, |v, cx| v.type_for_test(b"\x03", cx));
        self.says(prompt, cx);
    }
}

#[test]
fn enter_needs_an_empty_line_at_a_prompt() {
    in_profile(&format!("{CHILD}empty_line_child"));
}

/// Finding 1. An Enter that only took something from a menu leaves its line there. Where the shell marks its prompt, the
/// screen shows it; elsewhere MyXterm doesn't know until Ctrl+C.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by enter_needs_an_empty_line_at_a_prompt"]
fn empty_line_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    with_enter(&ws, &["uptime"], cx);
    let far = Far::new(&ws, MARKED, cx);
    let menu = |far: &Far, cx: &mut VisualTestContext| {
        far.types("rm -rf ", cx);
        keys("tab", cx);
        far.says("site", cx);
        keys("enter", cx);
    };
    assert!(far.runs(cx));
    // Not yet echoed: the prompt on the screen is the one before.
    assert!(!far.runs(cx), "clicked again at once");
    far.fresh(MARKED, cx);
    menu(&far, cx);
    assert!(!far.runs(cx), "marked");
    far.fresh(MARKED, cx);
    // The shell's own history, run: a new prompt, and the screen says so.
    keys("up", cx);
    far.says("ls", cx);
    keys("enter", cx);
    far.says(MARKED, cx);
    assert!(far.runs(cx), "after a line from the history");
    far.fresh(MARKED, cx);
    keys("up", cx);
    far.says("ls", cx);
    keys("enter", cx);
    far.says(&format!("{MARKED}\x1b[s\x1b[30C12:00\x1b[u"), cx);
    assert!(far.runs(cx), "a prompt on the right");
    far.says(MARKED, cx);
    // The cursor went back to the start of what stands there.
    far.types("rm -rf site", cx);
    keys("ctrl-a", cx);
    far.says(&"\x08".repeat(11), cx);
    assert!(!far.runs(cx), "text behind the cursor");

    let far = Far::new(&ws, DEVICE, cx);
    assert!(far.runs(cx));
    far.says(DEVICE, cx);
    assert!(far.runs(cx), "and again");
    far.says(DEVICE, cx);
    menu(&far, cx);
    assert!(!far.runs(cx), "unmarked");
    far.fresh(DEVICE, cx);
    // What stands there can end like a prompt.
    far.types("echo ", cx);
    keys("tab", cx);
    far.says("50%", cx);
    keys("enter", cx);
    far.says("\x07", cx);
    assert!(!far.runs(cx), "unmarked, and it looks like a prompt");
    far.fresh(DEVICE, cx);
    assert!(far.runs(cx), "Ctrl+C clears it");
    far.says(DEVICE, cx);
    far.types("sudo !!", cx);
    keys("enter", cx);
    far.says("\r\nr1#sudo rm x", cx);
    assert!(!far.runs(cx), "the shell shows the line first");

    // A console that was left with half a line.
    let console = Identity::Serial {
        port: "/dev/ttyUSB0".into(),
        settings: "9600 8N1".into(),
        break_len: std::time::Duration::from_millis(250),
    };
    let t = super::super::panel_tests::tab_as(&ws, console, cx);
    let far = Far { ws: &ws, t };
    far.says("\r\nr1(config-if)#", cx);
    assert!(!far.runs(cx), "nobody knows what the console holds");
    keys("enter", cx);
    far.says("\r\nr1(config-if)#", cx);
    keys("enter", cx);
    far.says("\r\nr1(config-if)#", cx);
    assert!(far.runs(cx));
}

#[test]
fn enter_stays_on_the_sessions_own_computer() {
    in_profile(&format!("{CHILD}nested_child"));
}

/// Finding 2. `ssh prod-db` typed in a session that isn't PROD, with a marked prompt there or without, also from a button.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by enter_stays_on_the_sessions_own_computer"]
fn nested_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    with_enter(&ws, &["uptime", "ssh prod-db"], cx);
    for (here, there) in [
        (MARKED, "\r\nops@prod-db:~$ "),
        (DEVICE, "\r\nprod-db#"),
        (MARKED, MARKED),
    ] {
        let far = Far::new(&ws, here, cx);
        far.types("ssh prod-db", cx);
        keys("enter", cx);
        far.says(there, cx);
        let (ran, why) = far.click(cx);
        assert!(!ran, "{here:?} {there:?}");
        assert!(why.contains("another computer"), "{why}");
        let far = Far::new(&ws, here, cx);
        click("snippet-button-1", cx);
        far.says("ssh prod-db", cx);
        far.says(there, cx);
        assert!(!far.runs(cx), "by a button: {here:?} {there:?}");
    }
    // At a slow pace, and nothing was echoed yet.
    let far = Far::new(&ws, DEVICE, cx);
    (far.t.view).update(cx, |v, cx| v.set_options(by_character(), cx));
    click("snippet-button-1", cx);
    wait(13_000, cx);
    assert!(far.t.sent().ends_with("prod-db\r"));
    far.says("\r\nprod-db#", cx);
    let (_, why) = far.click(cx);
    assert!(why.contains("another computer"), "{why}");
}

fn pace(
    wait: myxterm_sessions::terminal::PasteWait,
    block: Option<u32>,
) -> myxterm_sessions::terminal::TerminalOptions {
    myxterm_sessions::terminal::TerminalOptions {
        paste_wait: wait,
        paste_block: block,
        paste_block_ms: block.map(|_| 1000),
        ..Default::default()
    }
}

#[test]
fn enter_comes_last_at_every_pace() {
    in_profile(&format!("{CHILD}pace_child"));
}

/// Finding 3. Enter waits for the echo where the session's pace does. What may forbid it is asked again when it is due.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by enter_comes_last_at_every_pace"]
fn pace_child(cx: &mut TestAppContext) {
    use myxterm_sessions::terminal::PasteWait;
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    with_enter(&ws, &["uptime"], cx);
    for echo in [PasteWait::Echo, PasteWait::Prompt] {
        for prompt in [DEVICE, MARKED, "\x1b[?2004h\r\nr1#"] {
            let far = Far::new(&ws, prompt, cx);
            (far.t.view).update(cx, |v, cx| v.set_options(pace(echo, None), cx));
            let press = |cx: &mut VisualTestContext| {
                far.t.sent();
                click("snippet-button-0", cx);
                wait(1_000, cx);
                let got = far.t.sent();
                assert!(got.contains("uptime"), "{got:?}");
                assert!(
                    !got.contains('\r'),
                    "nothing shows it yet: {echo:?} {prompt:?}"
                );
            };
            for _ in 0..2 {
                press(cx);
                far.says("uptime", cx);
                wait(1_000, cx);
                assert_eq!(far.t.sent(), "\r", "{echo:?} {prompt:?}");
                far.says(prompt, cx);
            }
            // No echo: the user decides, with one Enter.
            press(cx);
            wait(11_000, cx);
            assert!(cx.debug_bounds("slow-paste-on").is_some());
            keys("enter", cx);
            wait(1_000, cx);
            assert_eq!(far.t.sent(), "\r");
        }
    }
    let far = Far::new(&ws, DEVICE, cx);
    let v = far.t.view.clone();
    v.update(cx, |v, cx| {
        v.set_options(pace(PasteWait::Nothing, Some(2)), cx)
    });
    let notes = |cx: &mut VisualTestContext| {
        v.update(cx, |v, cx| {
            let notes = v.note_texts().join("\n");
            v.dismiss_notes_for_test(cx);
            notes
        })
    };
    let press = |cx: &mut VisualTestContext| {
        far.fresh(DEVICE, cx);
        far.t.sent();
        click("snippet-button-0", cx);
        assert!(runs(&v, cx));
    };
    press(cx);
    wait(6_000, cx);
    assert_eq!(far.t.sent(), "uptime\r");
    press(cx);
    v.update(cx, |v, cx| v.rebind_safety(true, Some("prod".into()), cx));
    wait(6_000, cx);
    assert_eq!(far.t.sent(), "uptime", "PROD meanwhile");
    assert!(notes(cx).contains("PROD"));
    v.update(cx, |v, cx| v.rebind_safety(false, None, cx));
    press(cx);
    v.update(cx, |v, cx| v.set_member(true, cx));
    wait(6_000, cx);
    assert_eq!(far.t.sent(), "uptime", "a group meanwhile");
    assert!(notes(cx).contains("multi-input"));
    v.update(cx, |v, cx| v.set_member(false, cx));
    press(cx);
    keys("escape", cx);
    wait(6_000, cx);
    assert!(!far.t.sent().contains('\r'));
    let notes = notes(cx);
    assert!(notes.contains("stopped inside line 1 of 1"), "{notes}");
    assert!(!notes.contains("other panes"), "{notes}");
}

#[test]
fn a_question_gets_no_enter() {
    in_profile(&format!("{CHILD}question_child"));
}

/// Finding 4. In any language, and a pager, a yes or no, a command that still runs: nothing there looks like a prompt.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_question_gets_no_enter"]
fn question_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    with_enter(&ws, &["uptime"], cx);
    let far = Far::new(&ws, DEVICE, cx);
    for out in [
        "\r\nL\u{f6}senord: ",
        "\r\nHeslo: ",
        "\r\nr1 login: ",
        "\r\ncommit 1\r\n:",
        "\r\n --More-- ",
        "\r\nReload? [confirm]",
        "\r\nGo on? (y/n) ",
        "\r\nstill at it\r\n",
    ] {
        far.fresh(out, cx);
        assert!(!far.runs(cx), "{out:?}");
    }
    for prompt in ["\r\nr1#", "\r\nr1> ", "\r\nops@web:~$ ", "\r\nweb% "] {
        far.fresh(prompt, cx);
        far.by_hand(prompt, cx);
        assert!(far.runs(cx), "{prompt:?}");
    }
}

#[test]
fn enter_works_after_ordinary_use() {
    in_profile(&format!("{CHILD}ordinary_child"));
}

/// Finding 6. A space for a pager, a line from the other panes of a group, a new connection. In tmux, screen and Mosh the
/// reason fits.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by enter_works_after_ordinary_use"]
fn ordinary_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    with_enter(&ws, &["uptime"], cx);
    let far = Far::new(&ws, DEVICE, cx);
    cx.simulate_input("  ");
    far.says(DEVICE, cx);
    assert!(far.runs(cx), "after a pager");
    far.fresh(DEVICE, cx);
    (far.t.view).update(cx, |v, cx| {
        v.send_input(b"ls", cx);
        v.send_input(b"\r", cx);
    });
    far.says(DEVICE, cx);
    assert!(far.runs(cx), "a line of the group");
    far.fresh(DEVICE, cx);
    (far.t.view).update(cx, |v, cx| v.send_input(b"rm x\t\r", cx));
    far.says("\r\nr1#rm x-50%", cx);
    assert!(!far.runs(cx), "with a Tab in it: it stands there");
    far.fresh(DEVICE, cx);
    far.says("\x1b[?1049h", cx);
    let (ran, why) = far.click(cx);
    assert!(
        !ran && why.contains("tmux") && why.contains("Mosh"),
        "{why}"
    );
}

#[test]
fn the_sheet_keeps_its_word() {
    in_profile(&format!("{CHILD}word_child"));
}

/// Finding 7. The sheet said "Nothing runs yet", and the pane changed without a new frame: it presses no Enter.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_sheet_keeps_its_word"]
fn word_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    with_enter(&ws, &["uptime {{x=1}}"], cx);
    let far = Far::new(&ws, DEVICE, cx);
    for said_so in [false, true] {
        far.fresh(DEVICE, cx);
        click("snippet-button-0", cx);
        let v = far.t.view.clone();
        v.update(cx, |v, cx| v.set_member(!said_so, cx));
        cx.run_until_parked();
        far.t.sent();
        ws.update(cx, |ws, cx| {
            v.update(cx, |v, cx| v.set_member(false, cx));
            let (sheet, _) = ws.snip.sheet.as_ref().expect("a sheet").clone();
            sheet.update(cx, |s, cx| s.use_for_test(cx));
        });
        super::super::panel_tests::settle(cx);
        let want = if said_so { "uptime 1\r" } else { "uptime 1" };
        assert_eq!(far.t.sent(), want);
    }
}

#[test]
fn what_a_button_ran_is_in_the_history() {
    in_profile(&format!("{CHILD}remarks_child"));
}

/// The remarks. A tab in a text written by hand completes something, so it gets no Enter.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by what_a_button_ran_is_in_the_history"]
fn remarks_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = myxterm_sessions::data_dir().expect("dir");
    std::fs::create_dir_all(&dir).expect("dir");
    let file = "version = 1\n[[snippet]]\nid = \"t\"\nname = \"Load\"\ntext = \"uptime\\tx\"\n";
    std::fs::write(dir.join("snippets.toml"), file).expect("write");
    let (ws, cx) = start(cx);
    ws.update(cx, |ws, cx| {
        ws.snippets().map(|_| ()).expect("understood");
        ws.set_snippet_button("t", true);
        ws.set_snippet_enter("t", true, "Load", "uptime\tx");
        cx.notify();
    });
    let far = Far::new(&ws, DEVICE, cx);
    click("snippet-button-0", cx);
    super::super::panel_tests::settle(cx);
    assert_eq!(far.t.sent(), "uptime\tx");
    assert!(said(&ws, cx).contains("a tab"));
    ws.update(cx, |ws, _| ws.set_snippet_button("t", false));
    with_enter(&ws, &["uptime"], cx);
    far.fresh(DEVICE, cx);
    assert!(far.runs(cx));
    let kept = cx.update(|_, cx| {
        let h = cx.default_global::<crate::cmd_history::History>();
        h.entries().iter().any(|e| e.text == "uptime")
    });
    assert!(kept);
}

#[test]
fn enter_works_after_a_tab_on_a_router() {
    in_profile(&format!("{CHILD}router_child"));
}

/// Nothing marks the prompt there, and nearly every command is completed with Tab. After its Enter the screen tells whether a
/// bare prompt waits, or a line that the shell only put there.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by enter_works_after_a_tab_on_a_router"]
fn router_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    with_enter(&ws, &["uptime"], cx);
    let far = Far::new(&ws, DEVICE, cx);
    let long = format!("\r\x1b[Kweb% echo {}50%", "x".repeat(60));
    // The prompt, what is typed there, and what the other end answers to the Enter; whether a bare prompt waits then.
    let steps: [(&str, &[&str], &str, bool); 14] = [
        ("r1#", &["sh int", "tab"], "\r\nGi0/1 up\r\nr1#", true),
        (
            "r1#",
            &["sh int", "tab"],
            "\r\nGi0/1 up\r\n --More-- ",
            false,
        ),
        ("r1#", &["sh int", "tab"], "\r\nGi0/1 up\r\n", false),
        ("r1#", &["conf", "tab"], "\r\nr1(config)#", true),
        (
            "r1(config)#",
            &["int g0", "tab"],
            "\r\nr1(config-if)#",
            true,
        ),
        ("r1(config)#", &["sh", "tab"], "\r\nr1(config)#no ", false),
        ("r1>", &["en", "tab"], "\r\nr1#", true),
        ("r1#", &["up"], "\r\nr1#", true),
        (
            "ops@web:~$ ",
            &["cd si", "tab"],
            "\r\nops@web:~/site$ ",
            true,
        ),
        // The menu of zsh, fzf, `!!` that is shown first: the line stands there and hasn't run.
        (
            "web% ",
            &["rm -rf ", "tab"],
            "\r\x1b[Kweb% rm -rf site",
            false,
        ),
        ("web% ", &["echo ", "tab"], "\r\x1b[Kweb% echo 50%", false),
        ("web% ", &["ctrl-r", "rm"], "\r\x1b[Kweb% rm -rf 50%", false),
        ("web% ", &["!!"], "\r\nweb% sudo rm $", false),
        ("web% ", &["echo ", "tab"], &long, false),
    ];
    for (prompt, typed, answer, bare) in steps {
        far.fresh(&format!("\r\n{prompt}"), cx);
        far.by_hand(&format!("\r\n{prompt}"), cx);
        for t in typed {
            match *t {
                "tab" | "up" | "ctrl-r" => keys(t, cx),
                text => cx.simulate_input(text),
            }
            far.says("~", cx);
        }
        assert!(!far.t.view.read_with(cx, |v, _| v.not_run("x").is_none()));
        keys("enter", cx);
        assert!(
            !far.t.view.read_with(cx, |v, _| v.not_run("x").is_none()),
            "too soon"
        );
        far.says(answer, cx);
        // Again on the line that stands there.
        if !bare {
            keys("tab", cx);
            keys("enter", cx);
            far.says(answer.trim_start_matches("\r\n"), cx);
        }
        let end = answer.rsplit('\n').next().expect("a line");
        assert_eq!(far.runs(cx), bare, "{prompt:?} {typed:?} {end:?}");
    }
    // A pager in between.
    far.fresh(DEVICE, cx);
    cx.simulate_input("sh int");
    keys("tab", cx);
    keys("enter", cx);
    far.says("\r\nGi0/1 up\r\n --More-- ", cx);
    cx.simulate_input(" ");
    far.says("\r          \rGi0/2 up\r\nr1#", cx);
    assert!(far.runs(cx), "after the pager");
    // `q`: the same prompt is back, and what was typed isn't behind it.
    far.fresh(DEVICE, cx);
    far.types("sh int", cx);
    keys("enter", cx);
    far.says("\r\nGi0/1 up\r\n --More-- ", cx);
    cx.simulate_input("q");
    far.says("\r          \rr1#", cx);
    assert!(far.runs(cx), "after q");
    far.fresh(DEVICE, cx);
    cx.simulate_input("rm");
    far.says("r", cx);
    assert!(!far.runs(cx), "half of what was typed is there");
    // A configuration that ends in a line break.
    far.fresh(DEVICE, cx);
    (far.t.view).update(cx, |v, cx| v.paste_for_test("sh ver\nsh int\n", cx));
    cx.run_until_parked();
    keys("enter", cx);
    far.says("sh ver\r\nr1#sh int\r\nGi0/1 up\r\nr1#", cx);
    assert!(far.runs(cx), "after a paste");
    // Another user's shell: once by hand.
    far.fresh("\r\nops@web:~$ ", cx);
    assert!(!far.runs(cx));
    far.fresh("\r\nops@web:~$ ", cx);
    far.by_hand("\r\nops@web:~$ ", cx);
    assert!(far.runs(cx));
}

#[test]
fn without_the_switch_enter_always_comes_but_for_three_things() {
    in_profile(&format!("{CHILD}off_child"));
}

/// "Press Enter only at an empty prompt" is off: no prompt was ever seen, half a line, a question for a password, an editor,
/// another computer, an administrator's shell. Never on PROD, in a group, with two lines, or for a changed snippet.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by without_the_switch_enter_always_comes_but_for_three_things"]
fn off_child(cx: &mut TestAppContext) {
    use myxterm_sessions::terminal::PasteWait;
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    let texts = ["uptime", "id\nmount", "uptime {{x=1}}"];
    let ids = with_enter(&ws, &texts, cx);
    ws.update(cx, |ws, cx| ws.set_enter_at_prompt(false, cx));
    assert!(!crate::app_settings::load().0.snippet_enter_prompt, "kept");
    let t = super::super::panel_tests::ssh_tab(&ws, "web", cx);
    let far = Far { ws: &ws, t };
    let v = far.t.view.clone();
    assert!(far.runs(cx), "nothing on the screen yet");
    for out in [
        "r1#no ",
        "\r\nPassword: ",
        "\r\n --More-- ",
        "\x1b[?1049h",
        "\x1b[?1049l\r\n(Reading database ... 45%",
    ] {
        far.says(out, cx);
        let (ran, why) = far.click(cx);
        assert!(ran, "{out:?}: {why}");
    }
    assert!(far.runs(cx), "at once again");
    far.types("ssh prod-db", cx);
    keys("enter", cx);
    assert!(far.runs(cx), "another computer");
    // The sheet says it.
    click("snippet-button-2", cx);
    ws.read_with(cx, |ws, cx| {
        let (sheet, _) = ws.snip.sheet.as_ref().expect("a sheet");
        assert!(sheet.read(cx).runs_for_test(cx));
    });
    keys("escape", cx);

    // The three, also when they come up before the Enter of a slow session is due.
    let env = |on: bool, cx: &mut VisualTestContext| {
        let env = on.then(|| "prod".into());
        v.update(cx, |v, cx| v.rebind_safety(on, env, cx));
        cx.run_until_parked();
    };
    env(true, cx);
    assert!(!far.runs(cx), "PROD");
    env(false, cx);
    v.update(cx, |v, cx| v.set_member(true, cx));
    assert!(!far.runs(cx), "a group");
    v.update(cx, |v, cx| v.set_member(false, cx));
    click("snippet-button-1", cx);
    assert!(said(&ws, cx).contains("asks about this text first"));
    keys("enter", cx);
    super::super::panel_tests::settle(cx);
    assert!(!far.t.sent().ends_with('\r'), "two lines");
    v.update(cx, |v, cx| v.set_options(pace(PasteWait::Echo, None), cx));
    for prod in [false, true] {
        far.fresh(DEVICE, cx);
        far.t.sent();
        click("snippet-button-0", cx);
        wait(1_000, cx);
        assert_eq!(far.t.sent(), "uptime", "it waits for the echo");
        env(prod, cx);
        far.says("uptime", cx);
        wait(1_000, cx);
        assert_eq!(far.t.sent(), if prod { "" } else { "\r" });
    }
    env(false, cx);
    v.update(cx, |v, cx| v.set_options(Default::default(), cx));
    ws.update(cx, |ws, cx| {
        let new = Snippet {
            id: ids[0].clone(),
            name: "Load".into(),
            text: "uptime -p".into(),
        };
        ws.snippets().expect("store").update(new).expect("saved");
        cx.notify();
    });
    cx.run_until_parked();
    assert!(!far.runs(cx), "changed");

    // An administrator's shell on its own.
    let [_, admin, _] = group(&ws, cx);
    admin.update(cx, |v, cx| v.set_member(false, cx));
    with_enter(&ws, &["whoami"], cx);
    focus(&ws, &admin, cx);
    click("snippet-button-3", cx);
    assert_eq!(written(&admin, cx), "whoami\r");
}

#[test]
fn the_switch_is_in_the_settings_and_a_policy_holds_it_on() {
    in_profile(&format!("{CHILD}switch_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_switch_is_in_the_settings_and_a_policy_holds_it_on"]
fn switch_child(cx: &mut TestAppContext) {
    use super::super::settings_page::TEST_POLICY;
    let (ws, cx) = start(cx);
    let on = || snippet_bar::only_at_prompt();
    assert!(on() && crate::app_settings::load().0.snippet_enter_prompt);
    with_enter(&ws, &["uptime"], cx);
    ws.update_in(cx, |ws, window, cx| {
        let tip = |ws: &Workspace| ws.snippet_buttons(window)[0].tip.to_string();
        assert!(tip(ws).contains("if an empty prompt waits"));
        ws.set_enter_at_prompt(false, cx);
        assert!(tip(ws).ends_with("A click presses Enter, too."));
        assert!(!on());
        ws.reset_setting(snippet_bar::AT_PROMPT, window, cx);
        assert!(on(), "reset");
        ws.set_enter_at_prompt(false, cx);
    });
    let policy = ("test", vec![(snippet_bar::AT_PROMPT, "held")]);
    TEST_POLICY.with(|p| *p.borrow_mut() = Some(policy));
    assert!(on(), "locked on");
    TEST_POLICY.with(|p| *p.borrow_mut() = None);
    assert!(!on(), "the user's own choice is kept");
}

#[test]
fn an_unmarked_shell_in_a_marking_one_needs_one_enter() {
    in_profile(&format!("{CHILD}sudo_child"));
}

/// `sudo -i` from a shell that marks its prompts into one that doesn't, and back. Not on another computer, nor in a
/// here-document.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_unmarked_shell_in_a_marking_one_needs_one_enter"]
fn sudo_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    with_enter(&ws, &["uptime"], cx);
    let far = Far::new(&ws, MARKED, cx);
    let root = "\r\nroot@web:~# ";
    far.types("sudo -i", cx);
    keys("enter", cx);
    far.says(root, cx);
    assert!(!far.runs(cx), "not yet");
    far.fresh(root, cx);
    far.by_hand(root, cx);
    assert!(far.runs(cx), "once by hand");
    far.says(root, cx);
    assert!(far.runs(cx), "and again");
    far.says(MARKED, cx);
    assert!(far.runs(cx), "back");
    far.fresh(MARKED, cx);
    far.types("cat <<x", cx);
    for _ in 0..2 {
        keys("enter", cx);
        far.says("\r\n> ", cx);
    }
    assert!(!far.runs(cx), "a here-document");
    far.fresh(MARKED, cx);
    far.types("db", cx);
    for _ in 0..2 {
        keys("enter", cx);
        far.says("\r\nops@db:~$ ", cx);
    }
    let (ran, why) = far.click(cx);
    assert!(
        !ran && why.contains("another computer"),
        "an alias for ssh: {why}"
    );
}

#[test]
fn the_first_click_in_a_new_session_runs() {
    in_profile(&format!("{CHILD}first_child"));
}

/// Nothing was typed there yet, and its prompt is in plain sight. Not while output still comes, in a session that runs a
/// command of its own, at a console, or behind what was typed.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_first_click_in_a_new_session_runs"]
fn first_child(cx: &mut TestAppContext) {
    use super::super::panel_tests::tab_as;
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    with_enter(&ws, &["uptime"], cx);
    let ssh = |command: Option<&str>| {
        let mut target = crate::connect::SshTarget {
            host: "web".into(),
            ..Default::default()
        };
        target.options.remote_command = command.map(str::to_owned);
        Identity::Ssh(target)
    };
    let telnet = Identity::Telnet {
        host: "web".into(),
        port: 23,
        via: None,
    };
    let local = Identity::Local { shell: "sh".into() };
    let login = "Last login: Thu Dec 31\r\nops@web:~$ ";
    for (identity, runs) in [
        (ssh(None), true),
        (local, true),
        (ssh(Some("sudo -i")), false),
        (telnet, false),
    ] {
        let name = format!("{identity:?}");
        let far = Far {
            ws: &ws,
            t: tab_as(&ws, identity, cx),
        };
        far.says(login, cx);
        super::super::panel_tests::settle(cx);
        far.t.view.update(cx, |v, _| {
            let ready = v.not_run("x").is_none();
            assert_eq!(ready, runs, "{name}");
            v.drawn_now_for_test();
            assert!(v.not_run("x").is_some(), "{name}: it may go on");
        });
        super::super::panel_tests::settle(cx);
        assert_eq!(far.runs(cx), runs, "{name}");
        if runs {
            far.says("uptime\r\n up\r\nops@web:~$ ", cx);
            assert!(far.runs(cx), "and again");
        }
    }
    let far = Far {
        ws: &ws,
        t: tab_as(&ws, ssh(None), cx),
    };
    far.says(login, cx);
    far.types("rm ", cx);
    assert!(!far.runs(cx), "something was typed");
}

#[test]
fn a_machine_that_is_saved_as_prod_gets_no_enter() {
    in_profile(&format!("{CHILD}saved_twice_child"));
}

/// A quick connection, or a second session without the label, to the machine of a saved PROD session or through it.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_machine_that_is_saved_as_prod_gets_no_enter"]
fn saved_twice_child(cx: &mut TestAppContext) {
    use crate::terminal_view::Identity;
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    with_enter(&ws, &["uptime", "uptime {{x=1}}", "id\nuptime"], cx);
    // A PROD session for as long as `f` runs.
    let saved = |kind,
                 host: &str,
                 port,
                 cx: &mut VisualTestContext,
                 f: &mut dyn FnMut(&mut VisualTestContext)| {
        let mut e = myxterm_sessions::entry("the real one", host, Some("root"), None);
        (e.kind, e.port, e.environment) = (kind, port, Some("prod".into()));
        let add = |ws: &mut Workspace, _: &mut Context<Workspace>| {
            ws.store
                .as_mut()
                .expect("store")
                .add(e.clone())
                .expect("add")
        };
        let id = ws.update(cx, add);
        f(cx);
        ws.update(cx, |ws, _| {
            ws.store
                .as_mut()
                .expect("store")
                .remove(&id)
                .expect("remove");
        });
    };
    let telnet = |port| Identity::Telnet {
        host: "sw1".into(),
        port,
        via: None,
    };
    let jump = Identity::Ssh(crate::connect::SshTarget {
        jump: Some("ops@other,ops@gate:2200".into()),
        host: "db".into(),
        ..Default::default()
    });
    // Written in another way than the saved one.
    let jump6 = Identity::Ssh(crate::connect::SshTarget {
        jump: Some("ops@[2001:DB8:0::5]".into()),
        host: "db".into(),
        ..Default::default()
    });
    // The system's ssh may have the port from ~/.ssh/config. The App Store edition never asks it.
    let mut system = crate::connect::SshTarget {
        host: "web".into(),
        ..Default::default()
    };
    system.options.engine = Some(myxterm_sessions::Engine::System);
    let mut system_jump = system.clone();
    system_jump.host = "db".into();
    system_jump.jump = Some("other,gate".into());
    let (system, system_jump) = (Identity::Ssh(system), Identity::Ssh(system_jump));
    // rsh has another port than rlogin, and both are the same machine.
    let rlogin = |host: &str, sessions: &[myxterm_sessions::Entry]| {
        let mut e = myxterm_sessions::entry("old one", host, Some("ops"), None);
        (e.kind, e.port) = (Kind::Rlogin, Some(514));
        e.desktop.tunnel_via = sessions.first().map(|s| s.id.clone());
        Box::new(crate::rlogin::Plan::of(&e, sessions).expect("a plan"))
    };
    let rsh = Identity::Rlogin(rlogin("old", &[]));
    let mut gate = myxterm_sessions::entry("gate", "gate", Some("ops"), None);
    (gate.id, gate.port) = ("s-gate".into(), Some(2200));
    let carried = rlogin("sw2", &[gate]);
    let carried_telnet = Identity::Telnet {
        host: "sw2".into(),
        port: 23,
        via: carried.via.clone(),
    };
    let carried = Identity::Rlogin(carried);
    let store = crate::edition::STORE;
    let far = Far::new(&ws, DEVICE, cx);
    let v = far.t.view.clone();
    let web = Identity::Ssh(crate::connect::SshTarget {
        host: "web".into(),
        port: Some(22),
        ..Default::default()
    });
    for (pane, kind, host, port, runs) in [
        (&web, Kind::Ssh, "WEB", None, false),
        (&web, Kind::Ssh, "web", Some(22), false),
        (&web, Kind::Mosh, "web", None, false),
        (&web, Kind::Ssh, "web", Some(2222), true),
        (&web, Kind::Telnet, "web", None, true),
        (&jump, Kind::Ssh, "gate", Some(2200), false),
        (&jump, Kind::Ssh, "gate", None, true),
        (&jump6, Kind::Ssh, "2001:db8::5", None, false),
        (&system, Kind::Ssh, "web", Some(2222), store),
        (&system_jump, Kind::Ssh, "gate", Some(2200), store),
        (&telnet(23), Kind::Telnet, "sw1", None, false),
        (&telnet(2001), Kind::Telnet, "sw1", Some(2001), false),
        (&telnet(2002), Kind::Telnet, "sw1", Some(2001), true),
        (&rsh, Kind::Rlogin, "old", None, false),
        (&rsh, Kind::Telnet, "old", None, true),
        (&carried, Kind::Ssh, "gate", Some(2200), false),
        (&carried, Kind::Ssh, "other", None, true),
        (&carried_telnet, Kind::Ssh, "gate", Some(2200), false),
    ] {
        let what = format!("{kind:?} {host} {port:?}");
        v.update(cx, |v, _| v.identity_for_test(pane.clone()));
        saved(kind, host, port, cx, &mut |cx| {
            far.fresh(DEVICE, cx);
            let (ran, why) = far.click(cx);
            assert_eq!(ran, runs, "{what}: {why}");
            assert_eq!(why.contains("is saved as PROD"), !runs, "{what}: {why}");
            if runs {
                return;
            }
            // The sheet for a variable doesn't promise it either.
            far.fresh(DEVICE, cx);
            click("snippet-button-1", cx);
            ws.read_with(cx, |ws, cx| {
                let (sheet, _) = ws.snip.sheet.as_ref().expect("a sheet");
                assert!(!sheet.read(cx).runs_for_test(cx), "{what}");
            });
            far.t.sent();
            click("snippet-use", cx);
            super::super::panel_tests::settle(cx);
            assert_eq!(far.t.sent(), "uptime 1", "{what}");
            assert!(said(&ws, cx).contains("is saved as PROD"), "{what}");
        });
        far.fresh(DEVICE, cx);
        assert!(far.runs(cx), "without it: {what}");
    }
    // Saved while the sheet was open, and while a slow paste ran.
    v.update(cx, |v, _| v.identity_for_test(web));
    far.fresh(DEVICE, cx);
    click("snippet-button-1", cx);
    far.t.sent();
    saved(Kind::Ssh, "web", None, cx, &mut |cx| {
        click("snippet-use", cx);
        super::super::panel_tests::settle(cx);
        assert_eq!(far.t.sent(), "uptime 1");
    });
    far.fresh(DEVICE, cx);
    v.update(cx, |v, cx| {
        v.set_options(pace(Default::default(), Some(2)), cx);
        v.dismiss_notes_for_test(cx);
    });
    far.t.sent();
    click("snippet-button-0", cx);
    saved(Kind::Ssh, "web", None, cx, &mut |cx| {
        wait(6_000, cx);
        assert_eq!(far.t.sent(), "uptime");
        let notes = v.read_with(cx, |v, _| v.note_texts().join("\n"));
        assert!(notes.contains("is saved as PROD"), "{notes}");
    });
    v.update(cx, |v, cx| v.set_options(Default::default(), cx));
    // Two lines: the card asks, and nothing is there yet.
    far.fresh(DEVICE, cx);
    far.t.sent();
    said(&ws, cx);
    saved(Kind::Ssh, "web", None, cx, &mut |cx| {
        click("snippet-button-2", cx);
        let why = said(&ws, cx);
        assert!(why.contains("asks about this text first"), "{why}");
        keys("escape", cx);
        assert_eq!(far.t.sent(), "");
    });
    // The file can't be understood any more, and the list still shows the session.
    let path = ws.update(cx, |ws, _| {
        let store = ws.store.as_mut().expect("store");
        let mut e = myxterm_sessions::entry("the real one", "web", Some("root"), None);
        e.environment = Some("prod".into());
        store.add(e).expect("add");
        store.path().to_owned()
    });
    std::fs::write(path, "no sessions").expect("write");
    far.fresh(DEVICE, cx);
    let (ran, why) = far.click(cx);
    assert!(!ran && why.contains("is saved as PROD"), "{why}");
}

#[test]
fn an_enter_that_cannot_be_typed_is_said() {
    in_profile(&format!("{CHILD}untyped_child"));
}

/// The text is there, and when Enter is due the terminal takes none: it is not kept for the next shell, it does not wake a
/// terminal that came back by itself, a note says so, and the history has no line that never ran.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_enter_that_cannot_be_typed_is_said"]
fn untyped_child(cx: &mut TestAppContext) {
    use myxterm_sessions::terminal::PasteWait;
    cx.executor().allow_parking();
    let (ws, cx) = start(cx);
    with_enter(&ws, &["uptime"], cx);
    let kept = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let h = cx.default_global::<crate::cmd_history::History>();
            h.entries().iter().any(|e| e.text == "uptime")
        })
    };
    type Stop = fn(&mut TerminalView, &mut Context<TerminalView>);
    let stops: [(&str, Stop); 4] = [
        ("its log failed", |v, _| v.lock_input_for_test(true)),
        ("it reconnects", |v, cx| v.try_for_test(1, cx)),
        ("it came back by itself", |v, cx| {
            v.try_for_test(1, cx);
            v.auto_up_for_test(cx);
            v.age_hold_for_test();
        }),
        ("a tab has just closed", |_, cx| crate::held_key::rest(cx)),
    ];
    for (what, stop) in stops {
        let far = Far::new(&ws, DEVICE, cx);
        let v = far.t.view.clone();
        v.update(cx, |v, cx| v.set_options(pace(PasteWait::Echo, None), cx));
        far.t.sent();
        click("snippet-button-0", cx);
        wait(1_000, cx);
        assert_eq!(far.t.sent(), "uptime", "{what}");
        let held = v.update(cx, |v, cx| {
            v.dismiss_notes_for_test(cx);
            stop(v, cx);
            v.unattended_for_test()
        });
        far.says("uptime", cx);
        wait(1_000, cx);
        assert_eq!(far.t.sent(), "", "{what}");
        let notes = v.read_with(cx, |v, _| v.note_texts().join("\n"));
        assert!(notes.contains("Inserted without Enter"), "{what}: {notes}");
        assert!(!kept(cx), "{what}");
        v.read_with(cx, |v, _| {
            assert_eq!(v.unattended_for_test(), held, "{what}: still held");
        });
        cx.update(|_, cx| crate::held_key::rested(cx));
    }
    // Without a pace the text doesn't get there either.
    let far = Far::new(&ws, DEVICE, cx);
    far.t.view.update(cx, |v, _| v.lock_input_for_test(true));
    far.t.sent();
    said(&ws, cx);
    click("snippet-button-0", cx);
    super::super::panel_tests::settle(cx);
    assert_eq!(far.t.sent(), "");
    let why = said(&ws, cx);
    assert!(why.contains("nothing was inserted"), "{why}");
    assert!(!kept(cx));
    far.t.view.update(cx, |v, _| v.lock_input_for_test(false));
    // Its queue is full: the other end takes nothing.
    ws.update(cx, |ws, cx| ws.set_enter_at_prompt(false, cx));
    let other_end = far.t.written.clone();
    let stuck = other_end.lock().expect("the other end");
    far.t.view.update(cx, |v, cx| {
        for _ in 0..myxterm_terminal::INPUT_QUEUE + 2 {
            v.type_for_test(b"x", cx);
        }
        v.dismiss_notes_for_test(cx);
    });
    click("snippet-button-0", cx);
    let notes = (far.t.view).read_with(cx, |v, _| v.note_texts().join("\n"));
    drop(stuck);
    assert!(notes.contains("nothing was inserted"), "{notes}");
    assert!(!notes.contains("without Enter"), "{notes}");
    assert!(!kept(cx));
    ws.update(cx, |ws, cx| ws.set_enter_at_prompt(true, cx));
    far.fresh(DEVICE, cx);
    assert!(far.runs(cx));
    assert!(kept(cx));
}
