//! A runbook from the sheet to the terminal's line, by clicks and keys, in a throw-away profile.

use super::super::close_guard_ui_tests::live_tab_in;
use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};

const CHILD: &str = "workspace::runbook_panel::tests::";
const TEXT: &str =
    "# Restart\nLook first.\n```sh\n# a comment\nuptime\nkill {{pid=1}}\n```\n- done";

fn click(what: &str, cx: &mut VisualTestContext) {
    super::super::sidebar_monitor::tests::click(Box::leak(what.to_owned().into_boxed_str()), cx);
}

fn keys(k: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(k);
    cx.run_until_parked();
}

fn written(v: &Entity<TerminalView>, cx: &mut VisualTestContext) -> String {
    v.read_with(cx, |v, _| {
        String::from_utf8_lossy(v.written_for_test()).into_owned()
    })
}

fn sheet_open(cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds("snippet-sheet").is_some()
}

fn paste(text: &str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into())));
    keys(crate::platform::key("cmd-v", "ctrl-v"), cx);
}

/// A tab of the saved session "web-1", in the folder shop / web; its id and terminal.
fn session(
    ws: &Entity<Workspace>,
    env: Option<&str>,
    container: Option<myxterm_containers::Place>,
    cx: &mut VisualTestContext,
) -> (String, Entity<TerminalView>) {
    let of = ws.update_in(cx, |ws, window, cx| {
        let key = live_tab_in(ws, "web-1", env, container, cx);
        let i = ws.tab_index(key).expect("tab");
        ws.activate(i, window, cx);
        let Some(Tab::Terminal(t)) = ws.tabs.get(i) else {
            panic!("no terminal");
        };
        let id = t.panes[0].session.clone().expect("session");
        let view = t.panes[0].view.clone();
        let store = ws.store.as_mut().expect("store");
        let mut e = store.get(&id).expect("entry").clone();
        e.folder = vec!["shop".into(), "web".into()];
        store.update(e).expect("folder");
        (id, view)
    });
    cx.run_until_parked();
    of
}

fn start(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (ws, cx) = open(cx, 2);
    cx.update(|_, cx| cx.bind_keys(crate::text_input::key_bindings()));
    cx.simulate_resize(gpui::size(px(1200.0), px(1000.0)));
    (ws, cx)
}

/// Which row of the list this command is.
fn row_of(ws: &Entity<Workspace>, text: &str, cx: &mut VisualTestContext) -> usize {
    ws.read_with(cx, |ws, _| {
        let d = ws.runbook.drawn.borrow();
        (d.lines.iter().position(|l| l.command() == Some(text))).expect(text)
    })
}

#[test]
fn a_runbook_is_written_and_a_press_puts_its_command_into_the_line() {
    in_profile(&format!("{CHILD}write_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_runbook_is_written_and_a_press_puts_its_command_into_the_line"]
fn write_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let (id, v) = session(&ws, None, None, cx);
    ws.update(cx, |ws, cx| ws.toggle_side_panel(Side::Runbook, cx));
    cx.run_until_parked();
    // The session's own, then its folder's; both are still to be written.
    click("runbook-edit-0", cx);
    assert!(sheet_open(cx));
    paste(TEXT, cx);
    keys(crate::platform::key("cmd-enter", "ctrl-enter"), cx);
    assert!(!sheet_open(cx));
    let kept = Store::load((myxterm_sessions::data_dir().expect("dir")).join("runbooks.toml"))
        .expect("load");
    assert_eq!(kept.get(&rb::id_of_session(&id)), Some(TEXT));
    assert_eq!(written(&v, cx), "", "nothing is typed by writing it");

    // One press: into the line, without Enter, and the keyboard is there. A double-click is one press.
    let at = row_of(&ws, "uptime", cx);
    click(&format!("runbook-command-{at}"), cx);
    assert_eq!(written(&v, cx), "uptime");
    assert!(cx.update(|window, cx| v.focus_handle(cx).is_focused(window)));
    let spot = (cx.debug_bounds(Box::leak(format!("runbook-command-{at}").into_boxed_str())))
        .expect("row")
        .center();
    cx.simulate_event(MouseDownEvent {
        position: spot,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position: spot,
        button: MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 2,
    });
    cx.run_until_parked();
    assert_eq!(written(&v, cx), "uptime");

    // Drawn as another command than the row holds now: nothing is put there, and it says so.
    ws.update_in(cx, |ws, window, cx| {
        let target = crate::snippet_sheet::Target {
            view: v.downgrade(),
            label: "web-1".into(),
            prod: false,
            alone: false,
            enter: Enter::No,
        };
        assert!(ws.runbook.note.is_none());
        ws.use_runbook_command((at, "reboot"), target, window, cx);
        assert!(ws.runbook.note.take().is_some());
    });
    assert_eq!(written(&v, cx), "uptime");

    // By keys; a variable is asked for first.
    cx.update(|window, cx| {
        let h = ws.read(cx).runbook.focus.clone();
        window.focus(&h, cx);
    });
    keys("down enter", cx);
    assert!(sheet_open(cx), "asks for pid");
    assert_eq!(written(&v, cx), "uptime");
    keys("enter", cx);
    assert!(!sheet_open(cx));
    assert_eq!(written(&v, cx), "uptimekill 1");

    // An empty text takes the note away.
    click("runbook-edit-0", cx);
    ws.update(cx, |ws, cx| {
        let owner = Owner::Session(id.clone());
        ws.save_runbook(&owner, "", cx).expect("save");
    });
    assert!(ws.read_with(cx, |ws, _| {
        ws.runbook.text(Some(&rb::id_of_session(&id))).is_none()
    }));
}

#[test]
fn a_command_of_a_runbook_never_presses_enter() {
    in_profile(&format!("{CHILD}no_enter_child"));
}

/// Not even one with the name and the text of a snippet whose button presses it.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_command_of_a_runbook_never_presses_enter"]
fn no_enter_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let (id, v) = session(&ws, None, None, cx);
    const ASKS: &str = "kill {{pid=1}}";
    ws.update(cx, |ws, cx| {
        ws.set_enter_at_prompt(false, cx);
        for text in ["uptime", ASKS] {
            let store = ws.snippets().expect("store");
            let id = store.add("web-1", text).expect("add");
            ws.set_snippet_button(&id, true);
            ws.set_snippet_enter(&id, true, "web-1", text);
        }
        let owner = Owner::Session(id);
        ws.save_runbook(&owner, TEXT, cx).expect("save");
        ws.toggle_side_panel(Side::Runbook, cx);
    });
    cx.run_until_parked();
    let mut want = String::new();
    for (button, text, put) in [(0, "uptime", "uptime"), (1, ASKS, "kill 1")] {
        let at = row_of(&ws, text, cx);
        for (what, enter) in [
            (format!("snippet-button-{button}"), "\r"),
            (format!("runbook-command-{at}"), ""),
        ] {
            click(&what, cx);
            if sheet_open(cx) {
                keys("enter", cx);
            }
            want += &format!("{put}{enter}");
            assert_eq!(written(&v, cx), want, "{what}");
        }
    }
}

#[test]
fn a_folder_has_a_runbook_for_all_its_sessions() {
    in_profile(&format!("{CHILD}folder_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_folder_has_a_runbook_for_all_its_sessions"]
fn folder_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    let (id, _) = session(&ws, None, None, cx);
    let shop = Owner::Folder(vec!["shop".into()]);
    ws.update(cx, |ws, cx| {
        ws.save_runbook(&shop, "```\nid\n```", cx).expect("save");
        ws.toggle_side_panel(Side::Runbook, cx);
    });
    cx.run_until_parked();
    let titles = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| {
            (ws.runbook_parts(&id).into_iter().map(|p| p.title)).collect::<Vec<_>>()
        })
    };
    assert_eq!(titles(cx), ["web-1", "shop / web", "shop"]);
    row_of(&ws, "id", cx);
    // The note goes with the folder.
    ws.update(cx, |ws, cx| {
        let op = Op::RenameFolder {
            path: vec!["shop".into()],
            name: "store".into(),
        };
        ws.tree_apply(op, String::new(), cx).expect("rename");
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(titles(cx), ["web-1", "store / web", "store"]);
    row_of(&ws, "id", cx);
    // A folder that is gone: nothing is kept, and it says so.
    let gone = Owner::Folder(vec!["nowhere".into()]);
    ws.update(cx, |ws, cx| {
        assert!(ws.save_runbook(&gone, "x", cx).is_err());
    });
}

#[test]
fn a_container_has_no_runbook_of_its_host() {
    in_profile(&format!("{CHILD}container_child"));
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_container_has_no_runbook_of_its_host"]
fn container_child(cx: &mut TestAppContext) {
    let (ws, cx) = start(cx);
    use myxterm_containers::{Engine, Id, Inside, Place, What};
    let place = Place {
        inside: Inside::Engine(Engine::Podman, Id::new(&"ab".repeat(32)).expect("id")),
        name: "nginx".into(),
        what: What::Shell,
    };
    let (id, _) = session(&ws, None, Some(place), cx);
    ws.update(cx, |ws, cx| {
        let owner = Owner::Session(id.clone());
        ws.save_runbook(&owner, "```\nreboot\n```", cx)
            .expect("save");
        ws.toggle_side_panel(Side::Runbook, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("side-history").is_some());
    assert!(cx.debug_bounds("runbook-list").is_none());
}

#[cfg(target_os = "macos")]
impl Workspace {
    /// A session with a runbook, its panel open.
    pub(in crate::workspace) fn runbook_for_picture(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = live_tab_in(self, "shop-web-1", Some("prod"), None, cx);
        let i = self.tab_index(key).expect("tab");
        self.activate(i, window, cx);
        let Some(Tab::Terminal(t)) = self.tabs.get(i) else {
            return;
        };
        let owner = Owner::Session(t.panes[0].session.clone().expect("session"));
        let text = "# Restart the shop\nTell the **team** first. The log is in `/var/log/shop`.\n\n1. Look at the load\n2. Restart one server after the other\n\n```sh\n# how busy is it?\nuptime\nsudo systemctl restart {{service=shop}}\n```\n> Never both at once.";
        self.save_runbook(&owner, text, cx).expect("save");
        self.show_side_panel(Side::Runbook, cx);
    }
}
