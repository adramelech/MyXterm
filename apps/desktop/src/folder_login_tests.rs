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
    let offer = ws.read_with(cx, |ws, _| ws.folder_offer(&id)).expect("waits");
    ws.update(cx, |ws, _| ws.folder_agree(vec![offer], false))
        .expect("agree");
    let put = |cx: &mut VisualTestContext, detail, text: &str| {
        ws.update_in(cx, |ws, window, cx| ws.commit_detail(&id, detail, text, window, cx))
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
