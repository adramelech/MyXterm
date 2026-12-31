//! What a folder gives, in the real workspace with a throw-away profile and credentials in memory. Every destination is
//! port 1 of this computer, which refuses the connection.

use super::super::hosts_ui_tests::{in_profile_with, open};
use super::*;
use gpui::{TestAppContext, VisualTestContext};
use myxterm_sessions::{Engine, FolderSignIn};
use std::time::Duration;

/// A login that belongs to this computer, in the demo's credentials in memory.
fn login(user: &str) -> String {
    let mut dir = crate::credentials_view::open_store().expect("credentials");
    let mut c = myxterm_vault::Credential::new(user, myxterm_vault::Kind::Password);
    c.username = Some(user.into());
    c.hosts = vec!["127.0.0.1".into()];
    dir.add(c, &myxterm_vault::Secret::from_slice(b"generated-test"))
        .expect("credential")
}

fn entry(name: &str, folder: &str) -> Entry {
    let mut e = Entry {
        name: name.into(),
        host: "127.0.0.1".into(),
        port: Some(1),
        folder: vec![folder.into()],
        kind: Kind::Ssh,
        ..Entry::default()
    };
    e.ssh.engine = Some(Engine::Builtin);
    e
}

fn store<R>(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    act: impl FnOnce(&mut Store) -> R,
) -> R {
    ws.update(cx, |ws, _| act(ws.store.as_mut().expect("store")))
}

fn give(ws: &Entity<Workspace>, cx: &mut VisualTestContext, folder: &str, login: &str) {
    set(
        ws,
        cx,
        folder,
        FolderSignIn {
            with: Some(SignInWith::Login(login.into())),
            root: None,
        },
    );
}

fn set(ws: &Entity<Workspace>, cx: &mut VisualTestContext, folder: &str, sign_in: FolderSignIn) {
    let path = vec![folder.to_owned()];
    let sign_in = Some(sign_in);
    store(ws, cx, |s| s.apply(Op::SetFolderSignIn { path, sign_in })).expect("set");
}

fn open_saved(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) {
    ws.update_in(cx, |ws, window, cx| {
        let e = ws.entry_by_id(id).cloned().expect("entry");
        ws.open_entry(&e, true, window, cx);
    });
    settle(cx);
}

/// The app's own keys, and its window in front.
fn ready(cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        crate::bindings(cx);
        window.activate_window();
    });
}

/// The credentials are read on a thread of their own.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..20 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    cx.run_until_parked();
}

fn pause(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
}

fn asks(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Vec<String>> {
    ws.read_with(cx, |ws, _| match ws.tabs.last() {
        Some(Tab::Cold(t)) => t.ask.folder.as_ref().map(|q| q.lines.clone()),
        _ => None,
    })
}

/// The last tab once it connects: its user, and what the pane says.
fn connected(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> Option<(Option<String>, String)> {
    ws.read_with(cx, |ws, cx| match ws.tabs.last() {
        Some(Tab::Terminal(t)) => {
            let v = t.panes[0].view.read(cx);
            match v.identity() {
                Identity::Ssh(t) => Some((t.user.clone(), v.note_texts().join("\n"))),
                _ => panic!("not an SSH pane"),
            }
        }
        _ => None,
    })
}

fn plan(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) -> Option<String> {
    let e = store(ws, cx, |s| s.get(id).cloned()).expect("entry");
    crate::ssh_tab::planned_login(&e)
}

macro_rules! in_demo {
    ($name:ident, $child:ident) => {
        #[test]
        fn $name() {
            in_profile_with(
                concat!("workspace::folder_login::tests::", stringify!($child)),
                &[("MYXTERM_DEMO", "1")],
            );
        }
    };
}

in_demo!(a_folders_login_is_asked_about_once, asked_once);

/// Rules 1, 5 and 8: nothing connects and no login is planned before the yes; the question names folder, login, host,
/// port and route; typing meant for a shell answers nothing; after it the login's user signs in and nothing is asked.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_folders_login_is_asked_about_once"]
fn asked_once(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let ops = login("ops");
    let id = store(&ws, cx, |s| {
        let mut e = entry("db", "DC-East");
        e.jump = Some("gw1".into());
        s.add(e)
    })
    .expect("add");
    give(&ws, cx, "DC-East", &ops);
    assert_eq!(plan(&ws, cx, &id), None, "not before the yes");
    open_saved(&ws, cx, &id);
    let lines = asks(&ws, cx).expect("asks").join("\n");
    for part in ["DC-East", "ops", "127.0.0.1", "port 1", "gw1"] {
        assert!(lines.contains(part), "{part} in {lines}");
    }
    assert!(cx.debug_bounds("folder-row").is_some(), "drawn");
    assert!(
        cx.debug_bounds("cold-connect").is_none(),
        "an answer connects"
    );
    // Type-ahead, then the keys with nothing chosen: none of it is an answer.
    cx.simulate_keystrokes("l s enter");
    pause(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(asks(&ws, cx).is_some() && connected(&ws, cx).is_none());
    cx.simulate_keystrokes("tab enter");
    settle(cx);
    let (user, notes) = connected(&ws, cx).expect("connects");
    assert_eq!(user.as_deref(), Some("ops"));
    assert!(!notes.contains("DC-East"), "{notes}");
    assert_eq!(plan(&ws, cx, &id).as_deref(), Some(ops.as_str()));
    open_saved(&ws, cx, &id);
    assert!(connected(&ws, cx).is_some(), "asked once");
}

in_demo!(not_now_and_never, no);

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by not_now_and_never"]
fn no(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let ops = login("ops");
    let id = store(&ws, cx, |s| s.add(entry("db", "DC-East"))).expect("add");
    give(&ws, cx, "DC-East", &ops);
    // Not now: signs in without it, says so, and asks the next time.
    open_saved(&ws, cx, &id);
    pause(cx);
    cx.simulate_keystrokes("tab tab enter");
    settle(cx);
    let (user, notes) = connected(&ws, cx).expect("connects");
    assert_ne!(user.as_deref(), Some("ops"));
    assert!(notes.contains("DC-East"), "{notes}");
    assert_eq!(plan(&ws, cx, &id), None);
    // Esc: nothing connects.
    open_saved(&ws, cx, &id);
    pause(cx);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(asks(&ws, cx).is_none() && connected(&ws, cx).is_none());
    // Never: the session's own answer, kept.
    open_saved(&ws, cx, &id);
    pause(cx);
    cx.simulate_keystrokes("shift-tab enter");
    settle(cx);
    assert!(connected(&ws, cx).is_some());
    assert!(store(&ws, cx, |s| s.get(&id).expect("entry").own.sign_in));
    open_saved(&ws, cx, &id);
    let (_, notes) = connected(&ws, cx).expect("connects at once");
    assert!(!notes.contains("DC-East"), "{notes}");
}

in_demo!(a_session_changed_under_the_question, changed);

/// The answer is for what was shown: a session that leads elsewhere by then is asked about again.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_session_changed_under_the_question"]
fn changed(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let ops = login("ops");
    let id = store(&ws, cx, |s| s.add(entry("db", "DC-East"))).expect("add");
    give(&ws, cx, "DC-East", &ops);
    open_saved(&ws, cx, &id);
    pause(cx);
    store(&ws, cx, |s| {
        let mut e = s.get(&id).cloned().expect("entry");
        e.port = Some(2);
        s.update(e)
    })
    .expect("update");
    cx.simulate_keystrokes("tab enter");
    settle(cx);
    assert!(connected(&ws, cx).is_none());
    assert!(asks(&ws, cx).expect("again").join("\n").contains("port 2"));
    assert_eq!(plan(&ws, cx, &id), None);
}

in_demo!(nothing_unattended_takes_what_waits, unattended);

/// Rule 4: "Open all" and what else runs with nobody there leave the tab waiting, and nothing agrees by itself. A folder's
/// "become root" is a startup command like one of the session.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by nothing_unattended_takes_what_waits"]
fn unattended(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let ops = login("ops");
    let id = store(&ws, cx, |s| s.add(entry("db", "DC-East"))).expect("add");
    give(&ws, cx, "DC-East", &ops);
    ws.update_in(cx, |ws, window, cx| {
        ws.open_many(std::slice::from_ref(&id), window, cx)
    });
    settle(cx);
    assert!(asks(&ws, cx).is_none() && connected(&ws, cx).is_none());
    let excluded = |ws: &Workspace, _: &App| match ws.tabs.last() {
        Some(Tab::Cold(t)) => ws.cold_exclusion(t),
        _ => panic!("cold"),
    };
    assert_eq!(
        ws.read_with(cx, excluded),
        Some(crate::cold::Exclusion::FolderLogin)
    );
    assert!(store(&ws, cx, |s| s
        .get(&id)
        .expect("entry")
        .agreed
        .is_none()));
    // A run on many hosts leaves the host out and says why, though the agent could sign in.
    let run = |cx: &mut VisualTestContext| {
        let e = store(&ws, cx, |s| s.get(&id).cloned()).expect("entry");
        let env = crate::run_on::AuthEnv {
            agent: true,
            ..Default::default()
        };
        let (mut all, _) = crate::run_on::resolve_all(std::slice::from_ref(&id), &[e], &env);
        all.remove(0).resolved
    };
    match run(cx) {
        Err(myxterm_runon::Exclusion::NeedsSignIn(why)) => assert!(why.contains("DC-East")),
        other => panic!("{other:?}"),
    }
    // A reconnect with nobody there: only what was agreed counts, and then as a session's own would.
    let facts = |cx: &mut VisualTestContext| {
        let e = store(&ws, cx, |s| s.get(&id).cloned()).expect("entry");
        let f = crate::auto_reconnect::facts(
            true,
            false,
            &crate::auto_reconnect::SessionFacts {
                entry: Some(&e),
                prod: false,
                jumps: &[],
                builtin_engine: true,
                container: false,
                was_up: true,
            },
        );
        (f.stored_password, f.remote_command)
    };
    assert_eq!(facts(cx), (false, false));
    set(
        &ws,
        cx,
        "DC-East",
        FolderSignIn {
            with: None,
            root: Some(BecomeRoot::Sudo),
        },
    );
    let offer = ws
        .read_with(cx, |ws, _| ws.folder_offer(&id))
        .expect("root waits");
    ws.update(cx, |ws, _| ws.folder_agree(vec![offer], false))
        .expect("agree");
    assert_eq!(
        ws.read_with(cx, excluded),
        Some(crate::cold::Exclusion::StartupCommand)
    );
    let target = store(&ws, cx, |s| s.get(&id).cloned()).expect("entry");
    assert_eq!(
        target_of(&target).expect("target").options.remote_command,
        Some("sudo -i".into())
    );
    assert_eq!(facts(cx), (false, true), "never by itself");
    assert!(run(cx).is_ok(), "a run has its own command");
    give(&ws, cx, "DC-East", &ops);
    let offer = ws
        .read_with(cx, |ws, _| ws.folder_offer(&id))
        .expect("the login waits");
    ws.update(cx, |ws, _| ws.folder_agree(vec![offer], false))
        .expect("agree");
    assert_eq!(facts(cx), (true, false));
}

in_demo!(a_jump_host_and_an_agent_get_nothing, others);

/// Rules 2 and 3: a hop's own session and an agent's profile take only the login the session names itself.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_jump_host_and_an_agent_get_nothing"]
fn others(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let ops = login("ops");
    let id = store(&ws, cx, |s| s.add(entry("bastion", "DC-East"))).expect("add");
    give(&ws, cx, "DC-East", &ops);
    let offer = ws
        .read_with(cx, |ws, _| ws.folder_offer(&id))
        .expect("waits");
    ws.update(cx, |ws, _| ws.folder_agree(vec![offer], false))
        .expect("agree");
    assert_eq!(plan(&ws, cx, &id).as_deref(), Some(ops.as_str()), "itself");
    let e = store(&ws, cx, |s| s.get(&id).cloned()).expect("entry");
    assert_eq!(crate::ssh_tab::planned_login_as_hop(&e), None);
    #[cfg(feature = "agents")]
    {
        use crate::agents_profiles::live_profile;
        use myxterm_sessions::LabelState;
        let labels = myxterm_sessions::env_labels::EnvLabels::new(Vec::new()).expect("labels");
        let e = Entry {
            user: Some("tester".into()),
            ..e
        };
        let p = live_profile(&e, LabelState::Loaded(&labels), None).expect("a profile");
        assert_eq!(p.pin.target.credential, None);
        assert!(!p.pin.target.methods.password);
    }
}

/// Rule 6: the names of the environments are known before anything looks at what signs a session in.
#[test]
fn the_environment_labels_come_first() {
    let text = include_str!("workspace.rs");
    let labels = text
        .find("match (load_env_labels(), banner)")
        .expect("labels");
    let follow = text.find("crate::place::follow(s.now())").expect("follow");
    assert!(labels < follow);
    assert_eq!(text.matches("crate::place::follow(").count(), 1);
}

/// Rule 7: each reason has a sentence of its own.
#[test]
fn every_reason_is_said() {
    let signs = |state| Resolved {
        sign_in: Source::Folder {
            path: vec!["DC-East".into()],
            value: SignInWith::Login("c-1".into()),
            state,
        },
        ..Resolved::default()
    };
    let texts: std::collections::HashSet<String> =
        [State::Waits, State::TeamFirst, State::SharedWithGateway]
            .into_iter()
            .map(|s| unused_text(&signs(s)).expect("a sentence"))
            .collect();
    assert_eq!(texts.len(), 3);
    assert!(texts.iter().all(|t| t.contains("DC-East")));
    assert_eq!(unused_text(&Resolved::default()), None);
}

in_demo!(a_place_edited_below_the_list, in_place);

/// SESS-128: another host for a session that its folder's login signs in is decided in the session window, as with a login
/// of its own; a description is saved at once and asks nothing.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_place_edited_below_the_list"]
fn in_place(cx: &mut TestAppContext) {
    use crate::session_editor::Detail;
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let ops = login("ops");
    let id = store(&ws, cx, |s| s.add(entry("db", "DC-East"))).expect("add");
    give(&ws, cx, "DC-East", &ops);
    let offer = ws
        .read_with(cx, |ws, _| ws.folder_offer(&id))
        .expect("waits");
    ws.update(cx, |ws, _| ws.folder_agree(vec![offer], false))
        .expect("agree");
    let put = |cx: &mut VisualTestContext, detail, text: &str| {
        ws.update_in(cx, |ws, window, cx| {
            ws.commit_detail(&id, detail, text, window, cx)
        })
        .expect("taken");
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| ws.editor.is_some())
    };
    assert!(!put(cx, Detail::Notes, "rack 4"), "saved at once");
    assert_eq!(plan(&ws, cx, &id).as_deref(), Some(ops.as_str()));
    assert!(put(cx, Detail::Host, "localhost"), "in the window");
    assert_eq!(
        store(&ws, cx, |s| s.get(&id).expect("entry").host.clone()),
        "127.0.0.1"
    );
}

in_demo!(the_editor_shows_the_folders_login, in_the_editor);

/// SESS-002, the session window: "From folder …" with the folder that is in the form, an own value beside it with "Use the
/// folder's", and what Save agrees to: a new session or one whose way changed, never an edit of something else, never PROD.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_editor_shows_the_folders_login"]
fn in_the_editor(cx: &mut TestAppContext) {
    use crate::session_editor::SessionEditor;
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let (ops, own) = (login("ops"), login("own"));
    let id = store(&ws, cx, |s| s.add(entry("db", "DC-East"))).expect("add");
    let prod = store(&ws, cx, |s| {
        let mut e = entry("pay", "DC-East");
        e.environment = Some("PROD".into());
        s.add(e)
    })
    .expect("add");
    give(&ws, cx, "DC-East", &ops);
    let edit = |cx: &mut VisualTestContext, id: Option<&str>| -> Entity<SessionEditor> {
        let id = id.map(str::to_owned);
        ws.update_in(cx, |ws, window, cx| {
            ws.open_editor(id, vec!["DC-East".into()], window, cx)
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| ws.editor.clone()).expect("editor")
    };
    let save = |cx: &mut VisualTestContext, ed: &Entity<SessionEditor>| {
        ed.update(cx, |ed, cx| ed.save_for_test(cx));
        cx.run_until_parked();
        assert!(ws.read_with(cx, |ws, _| ws.editor.is_none()), "saved");
    };
    let folder = "From folder \u{201c}DC-East\u{201d}: ops";

    // Another detail: the login still waits.
    let ed = edit(cx, Some(&id));
    assert_eq!(
        ed.read_with(cx, |ed, cx| ed.login_label_for_test(cx)),
        folder
    );
    assert!(cx.debug_bounds("use-folders").is_none(), "it is used");
    ed.update(cx, |ed, cx| ed.notes_for_test("rack 4", cx));
    save(cx, &ed);
    assert_eq!(
        plan(&ws, cx, &id),
        None,
        "not agreed to by an edit of the notes"
    );

    // Another port: the window named the login and the way.
    let ed = edit(cx, Some(&id));
    ed.update(cx, |ed, cx| ed.port_for_test("2", cx));
    save(cx, &ed);
    assert_eq!(plan(&ws, cx, &id).as_deref(), Some(ops.as_str()));

    // PROD asks in its own pane.
    let ed = edit(cx, Some(&prod));
    ed.update(cx, |ed, cx| ed.port_for_test("2", cx));
    for _ in 0..2 {
        ed.update(cx, |ed, cx| ed.save_for_test(cx));
    }
    cx.run_until_parked();
    assert_eq!(store(&ws, cx, |s| s.get(&prod).unwrap().port), Some(2));
    assert_eq!(plan(&ws, cx, &prod), None);
    ws.update_in(cx, |ws, window, cx| ws.close_editor(window, cx));

    // Its own: a login, then the keys, then the folder's again with the button.
    let ed = edit(cx, Some(&id));
    ed.update_in(cx, |ed, window, cx| {
        ed.pick_login_for_test(Some(own.clone()), window, cx)
    });
    save(cx, &ed);
    assert_eq!(plan(&ws, cx, &id).as_deref(), Some(own.as_str()));
    let ed = edit(cx, Some(&id));
    ed.update_in(cx, |ed, window, cx| {
        ed.pick_login_for_test(None, window, cx)
    });
    save(cx, &ed);
    assert_eq!(plan(&ws, cx, &id), None);
    assert!(store(&ws, cx, |s| s.offer(&id)).is_none(), "its own answer");
    let ed = edit(cx, Some(&id));
    assert_eq!(
        ed.read_with(cx, |ed, cx| ed.login_label_for_test(cx)),
        "SSH keys / agent"
    );
    let at = cx.debug_bounds("use-folders").expect("button").center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        ed.read_with(cx, |ed, cx| ed.login_label_for_test(cx)),
        folder
    );
    save(cx, &ed);
    assert_eq!(plan(&ws, cx, &id).as_deref(), Some(ops.as_str()));

    // "Login for new sessions": only where the folder has none, only until something is chosen, and saved as its own.
    ws.update(cx, |ws, _| ws.new_session_login = Some(own.clone()));
    let ed = edit(cx, None);
    assert_eq!(
        ed.read_with(cx, |ed, cx| ed.login_label_for_test(cx)),
        folder
    );
    ed.update(cx, |ed, cx| ed.folder_for_edit("Lab", cx));
    cx.run_until_parked();
    assert_eq!(
        ed.read_with(cx, |ed, cx| ed.login_label_for_test(cx)),
        "own"
    );
    ed.update(cx, |ed, cx| ed.folder_for_edit("DC-East", cx));
    cx.run_until_parked();
    assert_eq!(
        ed.read_with(cx, |ed, cx| ed.login_label_for_test(cx)),
        folder
    );
    ed.update(cx, |ed, cx| {
        ed.folder_for_edit("Lab", cx);
        ed.host_for_test("127.0.0.1", cx);
    });
    save(cx, &ed);
    let saved = store(&ws, cx, |s| s.entries().last().cloned()).expect("new one");
    assert_eq!(saved.credential.as_deref(), Some(own.as_str()));
    // A deleted one counts as none, and an existing session never gets it.
    ws.update(cx, |ws, _| ws.new_session_login = Some("gone".into()));
    let ed = edit(cx, None);
    ed.update(cx, |ed, cx| ed.folder_for_edit("Lab", cx));
    cx.run_until_parked();
    assert_eq!(
        ed.read_with(cx, |ed, cx| ed.login_label_for_test(cx)),
        "SSH keys / agent"
    );
}

in_demo!(the_folders_sheet_lists_every_host, the_sheet);

/// Rule 5 and 7, the folder's sheet: each session with host, port and route; PROD and a host outside the login's list
/// aren't ticked; the setting without an agreement uses nothing; one Undo takes back both; a list that is out of date
/// saves nothing.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_folders_sheet_lists_every_host"]
fn the_sheet(cx: &mut TestAppContext) {
    use super::super::folder_sheet::FolderSheet;
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let ops = login("ops");
    let add = |cx: &mut VisualTestContext, name: &str, edit: &dyn Fn(&mut Entry)| {
        let mut e = entry(name, "Rack 7");
        edit(&mut e);
        store(&ws, cx, |s| s.add(e)).expect("add")
    };
    let db = add(cx, "db", &|e| e.jump = Some("127.0.0.1:2222".into()));
    let pay = add(cx, "pay", &|e| e.environment = Some("PROD".into()));
    let far = add(cx, "far", &|e| e.host = "localhost".into());
    let own = add(cx, "own", &|e| e.credential = Some("c-x".into()));
    let sheet = |cx: &mut VisualTestContext| -> Entity<FolderSheet> {
        ws.update_in(cx, |ws, window, cx| {
            assert!(ws.folder_menu_key(&["Rack 7".to_owned()], "g", window, cx));
        });
        settle(cx);
        let view = ws.read_with(cx, |ws, _| ws.sheet.as_ref().map(|s| s.view.clone()));
        view.expect("sheet")
            .downcast::<FolderSheet>()
            .expect("folder sheet")
    };
    let choose = |cx: &mut VisualTestContext, s: &Entity<FolderSheet>| {
        let value = FolderSignIn {
            with: Some(SignInWith::Login(ops.clone())),
            root: None,
        };
        s.update(cx, |s, cx| s.choose(value, cx));
        settle(cx);
    };
    let press = |cx: &mut VisualTestContext, id: &'static str| {
        // In this small window the toast of the step before lies over the buttons until it goes.
        ws.update(cx, |ws, cx| {
            ws.toasts.clear();
            cx.notify();
        });
        cx.run_until_parked();
        let at = cx.debug_bounds(id).expect(id).center();
        cx.simulate_click(at, gpui::Modifiers::default());
        settle(cx);
    };

    let row_of = |cx: &mut VisualTestContext, s: &Entity<FolderSheet>, name: &str| {
        let at = s.read_with(cx, |s, _| s.shown().iter().position(|r| r.0 == name));
        ["folder-row-0", "folder-row-1", "folder-row-2"][at.expect("row")]
    };

    let s = sheet(cx);
    assert!(
        s.read_with(cx, |s, _| s.shown().is_empty()),
        "nothing chosen"
    );
    choose(cx, &s);
    let shown = s.read_with(cx, |s, _| s.shown());
    let row = |name: &str| shown.iter().find(|r| r.0 == name).cloned().expect("row");
    assert_eq!(
        shown.len(),
        3,
        "the one with its own login stays out: {shown:?}"
    );
    assert_eq!(row("db").1, "127.0.0.1, port 1, through 127.0.0.1:2222");
    assert!(row("db").2 && !row("db").3);
    assert!(!row("pay").2, "PROD is never ticked by itself");
    assert!(
        !row("far").2 && row("far").3,
        "not in the login's host list"
    );
    let says = s.read_with(cx, |s, _| s.sentences().join("\n"));
    assert!(says.contains("PROD") && says.contains("1 session has its own sign-in"));

    // The setting alone: every session still waits.
    press(cx, "folder-save");
    assert!(ws.read_with(cx, |ws, _| ws.sheet.is_none()));
    for id in [&db, &pay, &far, &own] {
        assert_eq!(plan(&ws, cx, id), None);
    }
    assert!(ws.read_with(cx, |ws, _| ws.folder_offer(&db)).is_some());

    // With the ticked ones, and Undo.
    let s = sheet(cx);
    // Something moved under the open list: nothing is saved, and the list is the new one.
    store(&ws, cx, |s| {
        let mut e = s.get(&db).cloned().unwrap();
        e.port = Some(2);
        s.update(e)
    })
    .expect("update");
    press(cx, "folder-use-all");
    assert_eq!(plan(&ws, cx, &db), None, "not what was shown");
    assert!(cx.debug_bounds("folder-error").is_some());
    let shown = s.read_with(cx, |s, _| s.shown());
    let moved = shown.iter().find(|r| r.0 == "db").expect("db");
    assert!(moved.1.starts_with("127.0.0.1, port 2"), "{moved:?}");
    assert!(!moved.2, "another place: ticked anew by the person");
    let row = row_of(cx, &s, "db");
    press(cx, row);
    press(cx, "folder-use-all");
    assert_eq!(plan(&ws, cx, &db).as_deref(), Some(ops.as_str()));
    assert_eq!(plan(&ws, cx, &pay), None);
    ws.update(cx, |ws, cx| ws.tree_undo(None, cx));
    cx.run_until_parked();
    assert_eq!(plan(&ws, cx, &db), None, "undone");

    // PROD, chosen by name, with the keyboard.
    let s = sheet(cx);
    let row = row_of(cx, &s, "pay");
    press(cx, row);
    press(cx, "folder-use-all");
    assert_eq!(plan(&ws, cx, &pay).as_deref(), Some(ops.as_str()));
    assert_eq!(plan(&ws, cx, &far), None, "its password stays here");

    // The Credentials page: how many, and which folder; forgetting names it.
    assert_eq!(
        crate::vault_io::folders_using(&ops),
        [("Rack 7".to_owned(), 3)]
    );
}

in_demo!(open_all_asks_once_for_all, open_all);

/// "Open all": one question that lists every host, never PROD; without it the tabs wait.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by open_all_asks_once_for_all"]
fn open_all(cx: &mut TestAppContext) {
    use super::super::sidebar_tree::Stop;
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let ops = login("ops");
    let ids: Vec<String> = ["a", "b"]
        .map(|n| store(&ws, cx, |s| s.add(entry(n, "Rack 7"))).expect("add"))
        .into();
    let prod = store(&ws, cx, |s| {
        let mut e = entry("pay", "Rack 7");
        e.environment = Some("PROD".into());
        s.add(e)
    })
    .expect("add");
    let mut all = ids.clone();
    all.push(prod.clone());
    let ask = |cx: &mut VisualTestContext| {
        let all = all.clone();
        ws.update_in(cx, |ws, window, cx| {
            ws.request_open_many(all, "Rack 7".into(), window, cx)
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            ws.tree.confirm.as_ref().map(|c| c.lines.clone())
        })
    };
    let answer = |cx: &mut VisualTestContext, stop| {
        ws.update_in(cx, |ws, window, cx| ws.close_confirm(stop, window, cx));
        settle(cx);
    };
    give(&ws, cx, "Rack 7", &ops);
    let lines = ask(cx).expect("a question for three sessions");
    let text = lines.join("\n");
    assert!(text.contains("ops"), "{text}");
    assert_eq!(text.matches("127.0.0.1, port 1").count(), 2, "{text}");
    assert!(!text.contains("pay"), "{text}");
    answer(cx, Stop::Cancel);
    assert!(ws.read_with(cx, |ws, _| ws.folder_offer(&ids[0])).is_some());

    ask(cx);
    answer(cx, Stop::Alt);
    for id in &all {
        assert_eq!(plan(&ws, cx, id), None);
    }
    let cold = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, _| {
            ws.tabs.iter().filter(|t| matches!(t, Tab::Cold(_))).count()
        })
    };
    assert_eq!(cold(cx), 3, "they wait for Connect");

    ask(cx);
    answer(cx, Stop::Confirm);
    for id in &ids {
        assert_eq!(plan(&ws, cx, id).as_deref(), Some(ops.as_str()));
    }
    assert_eq!(plan(&ws, cx, &prod), None, "PROD asks in its own tab");
}

in_demo!(a_move_says_what_it_changes, a_move);

/// The hint after a move, its list, and Undo.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_move_says_what_it_changes"]
fn a_move(cx: &mut TestAppContext) {
    use crate::session_tree::Key;
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let ops = login("ops");
    let id = store(&ws, cx, |s| s.add(entry("db", "Lab"))).expect("add");
    store(&ws, cx, |s| s.add(entry("x", "Rack 7"))).expect("add");
    give(&ws, cx, "Rack 7", &ops);
    let go = |cx: &mut VisualTestContext, to: &str| {
        ws.update(cx, |ws, cx| {
            assert!(ws.move_keys(&[Key::Session(id.clone())], &[to.to_owned()], cx));
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| {
            let t = ws.toasts.last().expect("toast");
            (t.id, t.text.clone(), t.actions.clone())
        })
    };
    let (toast, text, actions) = go(cx, "Rack 7");
    assert!(text.contains("1 session can sign in"), "{text}");
    assert_eq!(plan(&ws, cx, &id), None, "a move agrees to nothing");
    let action = *actions.last().expect("action");
    assert!(matches!(action, toasts::ToastAction::UseFolders(_)));
    ws.update_in(cx, |ws, window, cx| {
        ws.run_toast_action(toast, action, window, cx)
    });
    settle(cx);
    let at = cx.debug_bounds("folder-use-all").expect("list").center();
    cx.simulate_click(at, gpui::Modifiers::default());
    settle(cx);
    assert_eq!(plan(&ws, cx, &id).as_deref(), Some(ops.as_str()));
    let (_, text, actions) = go(cx, "Lab");
    assert!(text.contains("no longer gets a login"), "{text}");
    assert_eq!(actions.len(), 1, "only Undo");
    assert_eq!(plan(&ws, cx, &id), None);
}

in_demo!(a_remote_desktop_asks_on_its_card, a_desktop);

/// The same question on the sign-in card of a remote desktop: nothing is taken before the answer, and "Never" ends it.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_remote_desktop_asks_on_its_card"]
fn a_desktop(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let ops = login("ops");
    let mut ids = Vec::new();
    for name in ["win1", "win2"] {
        let mut e = entry(name, "Rack 7");
        e.kind = Kind::Rdp;
        e.ssh = Default::default();
        e.desktop.embed = Some(true);
        ids.push(store(&ws, cx, |s| s.add(e)).expect("add"));
    }
    give(&ws, cx, "Rack 7", &ops);
    for (id, button, takes) in [
        (&ids[0], "rdp-folder-use", true),
        (&ids[1], "rdp-folder-never", false),
    ] {
        ws.update_in(cx, |ws, window, cx| {
            let e = ws.entry_by_id(id).cloned().expect("entry");
            ws.open_rdp_tab(&e, window, cx);
        });
        settle(cx);
        let view = ws.read_with(cx, |ws, _| match ws.tabs.last() {
            Some(Tab::Rdp(v)) => v.clone(),
            _ => panic!("an RDP tab"),
        });
        let (lines, _) = view.read_with(cx, |v, _| v.folder_for_test());
        assert!(lines.join(" ").contains("127.0.0.1, port 1"), "{lines:?}");
        assert_eq!(view.read_with(cx, |v, _| v.login_id_for_test()), None);
        let at = cx.debug_bounds(button).expect(button).center();
        cx.simulate_click(at, gpui::Modifiers::default());
        settle(cx);
        assert_eq!(plan(&ws, cx, id), None, "the click was on its way before");
        pause(cx);
        cx.simulate_click(at, gpui::Modifiers::default());
        settle(cx);
        let (lines, says) = view.read_with(cx, |v, _| v.folder_for_test());
        assert!(lines.is_empty() && says.is_none(), "{lines:?} {says:?}");
        assert_eq!(
            view.read_with(cx, |v, _| v.login_id_for_test()),
            takes.then(|| ops.clone())
        );
    }
}

impl Workspace {
    /// A folder "Rack 7" with a login of its own and what it leads to: `what` is the sheet, the editor, a pane, a remote
    /// desktop, "open" (Open all) or the Credentials page.
    #[cfg(target_os = "macos")]
    pub(in super::super) fn folder_sign_in_for_picture(
        &mut self,
        what: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        (self.editor, self.tree.confirm) = (None, None);
        let path = vec!["Rack 7".to_owned()];
        if !self.store.iter().any(|s| s.folders().contains(&path)) {
            let ops = login("ops");
            let store = self.store.as_mut().expect("store");
            let hosts = [("db-1", None), ("db-2", None), ("pay", Some("PROD"))];
            for (name, env) in hosts {
                let mut e = entry(name, "Rack 7");
                e.environment = env.map(Into::into);
                e.jump = (name == "db-2").then(|| "bastion01".into());
                store.add(e).expect("add");
            }
            let mut far = entry("backup", "Rack 7");
            far.host = "192.0.2.44".into();
            store.add(far).expect("add");
            let mut win = entry("win", "Rack 7");
            win.kind = Kind::Rdp;
            win.ssh = Default::default();
            win.desktop.embed = Some(true);
            store.add(win).expect("add");
            let sign_in = Some(FolderSignIn {
                with: Some(SignInWith::Login(ops.clone())),
                root: Some(BecomeRoot::Sudo),
            });
            let path = path.clone();
            (store.apply(Op::SetFolderSignIn { path, sign_in })).expect("set");
            crate::vault_io::read_details_blocking(&[ops]).expect("read");
        }
        let all: Vec<Entry> = (self.store.iter())
            .flat_map(|s| s.entries())
            .filter(|e| e.folder == path)
            .cloned()
            .collect();
        let of = |name: &str| all.iter().find(|e| e.name == name).cloned().expect(name);
        match what {
            "sheet" => self.open_folder_sheet(&path, w, cx),
            "editor" => self.edit(Some(of("db-1")), Vec::new(), w, cx),
            "pane" => self.open_entry(&of("db-2"), true, w, cx),
            "prod" => self.open_entry(&of("pay"), true, w, cx),
            "rdp" => self.open_rdp_tab(&of("win"), w, cx),
            "open" => {
                let ids = all.iter().map(|e| e.id.clone()).collect();
                self.request_open_many(ids, "Rack 7".into(), w, cx)
            }
            _ => self.open_credentials(w, cx),
        }
    }
}
