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
        Some(Tab::Cold(t)) => t.ask.folder.as_ref().map(|q| q.lines.text.clone()),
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
    for part in ["DC-East", "127.0.0.1, port 1, as ops, through gw1"] {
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

in_demo!(only_the_left_button_gives_an_answer_the_keyboard, left_only);

/// The right or middle button on "Use it", and the Enter after it for another pane: no login is taken, nothing connects.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by only_the_left_button_gives_an_answer_the_keyboard"]
fn left_only(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let id = store(&ws, cx, |s| s.add(entry("db", "DC-East"))).expect("add");
    give(&ws, cx, "DC-East", &login("ops"));
    open_saved(&ws, cx, &id);
    pause(cx);
    let other = cx.update(|_, cx| cx.focus_handle());
    for answer in ["folder-use", "folder-not-now", "folder-never"] {
        let at = cx.debug_bounds(answer).expect(answer).center();
        for button in [gpui::MouseButton::Right, gpui::MouseButton::Middle] {
            cx.update(|window, cx| window.focus(&other, cx));
            cx.simulate_mouse_down(at, button, gpui::Modifiers::none());
            cx.simulate_mouse_up(at, button, gpui::Modifiers::none());
            settle(cx);
            let stays = cx.update(|window, _| other.is_focused(window));
            assert!(stays, "{button:?} on {answer}");
        }
    }
    assert!(asks(&ws, cx).is_some() && connected(&ws, cx).is_none());
    // The left one does answer.
    let at = cx.debug_bounds("folder-use").expect("drawn").center();
    cx.simulate_click(at, gpui::Modifiers::none());
    settle(cx);
    assert!(connected(&ws, cx).is_some());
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
    // So a reconnect through it isn't held up by a login that is never sent, and still notices a change of the folder.
    let through = |e: &Entry| {
        let facts = crate::auto_reconnect::SessionFacts {
            entry: None,
            prod: false,
            jumps: std::slice::from_ref(e),
            builtin_engine: true,
            container: false,
            was_up: true,
        };
        let f = crate::auto_reconnect::facts(true, false, &facts);
        let rev = crate::auto_reconnect::revision(None, std::slice::from_ref(e));
        (f.stored_password, rev)
    };
    let (stored, before) = through(&e);
    assert!(!stored);
    let own = Entry {
        credential: Some(ops.clone()),
        ..e.clone()
    };
    assert!(through(&own).0);
    set(
        &ws,
        cx,
        "DC-East",
        FolderSignIn {
            with: Some(SignInWith::Keys),
            root: None,
        },
    );
    assert_ne!(through(&e).1, before);
    give(&ws, cx, "DC-East", &ops);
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

/// Keeps the person's yes for `id`.
fn agree(ws: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) {
    let offer = ws
        .read_with(cx, |ws, _| ws.folder_offer(id))
        .expect("waits");
    let prod = offer.prod;
    ws.update(cx, |ws, _| ws.folder_agree(vec![offer], prod))
        .expect("agree");
}

in_demo!(the_last_look_knows_a_folders_login, last_look);

/// Review of the code, M1: a sign-in is under way with the folder's login, and the last look before it is sent finds that it
/// no longer is this session's. Each change is made after a yes, and only the first leaves it in place.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_last_look_knows_a_folders_login"]
fn last_look(cx: &mut TestAppContext) {
    use crate::place::{signs, still};
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let (ops, other) = (login("ops"), login("other"));
    let path = vec!["DC-East".to_owned()];
    let folder = |login: Option<&String>| Op::SetFolderSignIn {
        path: path.clone(),
        sign_in: login.map(|id| FolderSignIn {
            with: Some(SignInWith::Login(id.clone())),
            root: None,
        }),
    };
    type Change<'a> = Box<dyn Fn(&mut Store, &str) + 'a>;
    let edit = |f: fn(&mut Entry)| -> Change<'_> {
        Box::new(move |s, id| {
            let mut e = s.get(id).cloned().expect("entry");
            f(&mut e);
            s.update(e).expect("update");
        })
    };
    let op = |op: Op| -> Change<'_> {
        Box::new(move |s, _| {
            s.apply(op.clone()).expect("apply");
        })
    };
    let changes: Vec<(&str, bool, Change)> = vec![
        ("renamed", true, edit(|e| e.name = "db-2".into())),
        (
            "another login of the folder",
            false,
            op(folder(Some(&other))),
        ),
        ("no login of the folder", false, op(folder(None))),
        ("moved out", false, edit(|e| e.folder = vec!["Lab".into()])),
        ("another host", false, edit(|e| e.host = "localhost".into())),
        ("another port", false, edit(|e| e.port = Some(2))),
        (
            "another user",
            false,
            edit(|e| e.user = Some("root".into())),
        ),
        ("another way", false, edit(|e| e.jump = Some("gw1".into()))),
        (
            "never for this session",
            false,
            edit(|e| e.own.sign_in = true),
        ),
        (
            "PROD now",
            false,
            edit(|e| e.environment = Some("PROD".into())),
        ),
        (
            "its team asks first",
            false,
            Box::new(|s, id| {
                s.rewrite(|all, _, _| {
                    let e = all.iter_mut().find(|e| e.id == id).expect("entry");
                    e.team = Some(myxterm_sessions::TeamMark {
                        team: "t".into(),
                        id: "9f2a61c07be4d583".into(),
                        ask: myxterm_sessions::Ask::Changed,
                    });
                })
                .expect("rewrite");
            }),
        ),
        (
            "deleted",
            false,
            Box::new(|s, id| {
                s.remove(id).expect("remove");
            }),
        ),
        // Last: nothing in this profile can be read after it.
        (
            "a damaged file",
            false,
            Box::new(|_, _| {
                let file = crate::workspace::demo_dir().join("sessions.toml");
                std::fs::write(file, "[[session]\nname = ").expect("write");
            }),
        ),
    ];
    for (what, holds, change) in changes {
        store(&ws, cx, |s| s.apply(folder(Some(&ops)))).expect("set");
        let id = store(&ws, cx, |s| s.add(entry("db", "DC-East"))).expect("add");
        let e = store(&ws, cx, |s| s.get(&id).cloned()).expect("entry");
        assert!(!still(&e, &ops).holds(), "{what}: not before the yes");
        agree(&ws, cx, &id);
        let e = store(&ws, cx, |s| s.get(&id).cloned()).expect("entry");
        let under_way = still(&e, &ops);
        assert!(under_way.holds(), "{what}: agreed");
        assert!(!still(&e, &other).holds(), "{what}: another login");
        store(&ws, cx, |s| change(s, &id));
        assert_eq!(under_way.holds(), holds, "{what}");
        assert_eq!(signs(&e).credential.is_some(), holds, "{what}: a new one");
        if what == "a damaged file" {
            return;
        }
    }
    unreachable!("the last change ends it");
}

in_demo!(a_yes_counts_for_one_engine, one_engine);

/// Review of the code, M1 and S8: the login goes out only on the engine that the session had when the person agreed. A
/// tunnel runs on the built-in one whatever the session says; a tab of the system's ssh stays with it when the session is
/// changed. A session's own login isn't bound to an engine. And each says why it asks for a password.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_yes_counts_for_one_engine"]
fn one_engine(cx: &mut TestAppContext) {
    use crate::place::{signs_on, still_on};
    use crate::ssh_tab::{TunnelPlan, tunnel_plan};
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let ops = login("ops");
    let id = store(&ws, cx, |s| s.add(entry("db", "DC-East"))).expect("add");
    give(&ws, cx, "DC-East", &ops);
    let read = |cx: &mut VisualTestContext| store(&ws, cx, |s| s.get(&id).cloned()).expect("entry");
    let tunnel = |cx: &mut VisualTestContext| -> TunnelPlan {
        let t = myxterm_tunnels::Tunnel {
            id: "t".into(),
            name: "t".into(),
            kind: myxterm_tunnels::Kind::Local,
            bind_port: 18080,
            target_host: Some("localhost".into()),
            target_port: Some(80),
            engine: myxterm_tunnels::Engine::Builtin,
            via: myxterm_tunnels::Via::Session(id.clone()),
            ..Default::default()
        };
        tunnel_plan(&t, &[read(cx)]).expect("plan")
    };
    // The user it would sign in as is the login's only when the login is used.
    let user = |p: &TunnelPlan| p.by_hand().expect("attempt").attempt.target.hop.user;

    let waits = tunnel(cx);
    assert!(waits.unread_credentials().is_empty(), "not even read");
    assert_ne!(user(&waits), "ops");
    agree(&ws, cx, &id);
    let agreed = tunnel(cx);
    assert_eq!(agreed.unread_credentials(), std::slice::from_ref(&ops));
    // With nobody there: the same plan, and what it makes takes no stored password (issue #327).
    let attempt = agreed.automatic()().expect("an attempt by itself");
    assert_eq!(attempt.target.hop.user, "ops");
    assert!(attempt.target.unattended);
    assert_eq!(user(&agreed), "ops");
    let builtin = read(cx);
    let on = still_on(&builtin, Engine::Builtin, &ops);
    assert!(on.holds());
    assert!(!still_on(&builtin, Engine::System, &ops).holds());
    #[cfg(unix)]
    if crate::connect::control_dir().is_some() {
        // A tab of the system's ssh whose session is on the built-in engine by now.
        let mut target = target_of(&builtin).expect("target");
        let mut cmd = target.command();
        let plan = crate::ssh_tab::system_sign_in(&mut target, Some(&builtin), false, &mut cmd);
        assert!(plan.expect("plan").planned().is_none());
    }
    let text = other_engine_text(&builtin, Engine::System).expect("says why");
    assert!(text.contains("DC-East") && text.contains("ops"), "{text}");
    assert_eq!(other_engine_text(&builtin, Engine::Builtin), None);

    // Changed to the system's ssh and agreed to again, while the first sign-in is under way.
    store(&ws, cx, |s| {
        let mut e = s.get(&id).cloned().expect("entry");
        e.ssh.engine = Some(Engine::System);
        s.update(e)
    })
    .expect("update");
    if crate::edition::STORE {
        return; // The App Store edition has one engine.
    }
    assert!(!on.holds(), "waits again");
    agree(&ws, cx, &id);
    let system = read(cx);
    assert_eq!(
        signs_on(&system, Engine::System).credential,
        Some(ops.clone())
    );
    assert!(!on.holds(), "agreed for the other engine");
    let over_system = tunnel(cx);
    assert!(over_system.unread_credentials().is_empty());
    assert_ne!(user(&over_system), "ops");
    let text = other_engine_text(&system, Engine::Builtin).expect("says why");
    assert!(text.contains("DC-East") && text.contains("ops"), "{text}");
    #[cfg(unix)]
    if crate::connect::control_dir().is_some() {
        let mut target = target_of(&system).expect("target");
        let mut cmd = target.command();
        let plan = crate::ssh_tab::system_sign_in(&mut target, Some(&system), false, &mut cmd);
        let planned = plan.expect("plan").planned().expect("the login");
        assert_eq!(planned.id, ops);
        assert!(planned.still.holds());
    }

    // Its own login goes with it.
    store(&ws, cx, |s| {
        let mut e = s.get(&id).cloned().expect("entry");
        e.credential = Some(ops.clone());
        s.update(e)
    })
    .expect("update");
    assert!(still_on(&read(cx), Engine::Builtin, &ops).holds());
}

in_demo!(the_vault_still_has_its_say, vaults_say);

/// Rule 7: a folder's login on its way out meets the vault's own checks. Its list of hosts and "the server refused it" stop
/// it although the person agreed, and so does a changed session. Rule 6: a label that counts as PROD does, too.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_vault_still_has_its_say"]
fn vaults_say(cx: &mut TestAppContext) {
    use crate::place::still;
    use crate::ssh_tab::release_to;
    use myxterm_sessions::env_labels::{EnvColour, EnvLabel, EnvLabels, install};
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let ops = login("ops");
    let mut ids = Vec::new();
    for (name, host) in [("db", "127.0.0.1"), ("far", "192.0.2.7")] {
        let mut e = entry(name, "DC-East");
        e.host = host.into();
        ids.push(store(&ws, cx, |s| s.add(e)).expect("add"));
    }
    give(&ws, cx, "DC-East", &ops);
    for id in &ids {
        agree(&ws, cx, id);
    }
    let send = |cx: &mut VisualTestContext, id: &str| {
        let e = store(&ws, cx, |s| s.get(id).cloned()).expect("entry");
        let to = myxterm_vault::Destination {
            host: &e.host,
            encrypted: true,
            prod: e.is_prod(),
            exact_scope: false,
            confirmed: true,
            user: None,
            in_band: false,
        };
        release_to(&ops, &still(&e, &ops), &to).map(|r| r.username)
    };
    assert_eq!(send(cx, &ids[0]), Ok(Some("ops".into())));
    assert!(send(cx, &ids[1]).is_err(), "not in the login's list");
    crate::ssh_tab::mark_rejected(&ops);
    assert!(send(cx, &ids[0]).is_err(), "a server refused it");
    crate::ssh_tab::clear_rejected(&ops);
    assert!(send(cx, &ids[0]).is_ok());

    store(&ws, cx, |s| {
        let mut e = s.get(&ids[0]).cloned().expect("entry");
        e.environment = Some("Shop".into());
        s.update(e)
    })
    .expect("update");
    assert_eq!(plan(&ws, cx, &ids[0]).as_deref(), Some(ops.as_str()));
    let shop = EnvLabel {
        name: "Shop".into(),
        colour: EnvColour::Orange,
        production_like: true,
    };
    install(EnvLabels::new(vec![shop]).expect("labels"));
    assert_eq!(plan(&ws, cx, &ids[0]), None, "PROD wants a yes of its own");
    assert!(send(cx, &ids[0]).is_err());
}

in_demo!(ten_thousand_rows_read_the_logins_once, many_rows);

/// Review of the code, M2: the sheet for 10,000 sessions. The logins' file is read once for it, never per row and never to
/// draw; the time has a wide limit here (an unoptimized build on a busy machine), the numbers are in the design.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by ten_thousand_rows_read_the_logins_once"]
fn many_rows(cx: &mut TestAppContext) {
    use super::super::folder_sheet::FolderSheet;
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let ops = login("ops");
    crate::vault_io::read_details_blocking(std::slice::from_ref(&ops)).expect("read");
    let many = (0..10_000).map(|i| {
        let mut e = entry(&format!("host-{i}"), "DC-East");
        e.id = format!("s-{i}");
        e.jump = (i % 3 == 0).then(|| "gw1.example, ops@gw2.example:2222".into());
        if i % 1000 == 0 {
            (e.port, e.environment) = (Some(3), Some("PROD".into()));
        }
        e
    });
    store(&ws, cx, |s| s.import(many.collect())).expect("import");
    give(&ws, cx, "DC-East", &ops);
    let ids: Vec<String> = store(&ws, cx, |s| {
        let mine = s.entries().iter().filter(|e| e.name.starts_with("host-"));
        mine.map(|e| e.id.clone()).collect()
    });
    let before = LOGIN_READS.with(|n| n.get());
    let t = std::time::Instant::now();
    ws.update_in(cx, |ws, window, cx| ws.open_these_sheet(ids, window, cx));
    let took = t.elapsed();
    settle(cx);
    let sheet = ws
        .read_with(cx, |ws, _| ws.sheet.as_ref().map(|s| s.view.clone()))
        .and_then(|v| v.downcast::<FolderSheet>().ok())
        .expect("sheet");
    assert_eq!(sheet.read_with(cx, |s, _| s.shown().len()), 10_000);
    for _ in 0..5 {
        sheet.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }
    let reads = LOGIN_READS.with(|n| n.get()) - before;
    assert_eq!(reads, 1, "one look at the logins for the whole sheet");
    println!("the sheet for 10,000 sessions opened in {took:?}");
    assert!(took < Duration::from_secs(4), "{took:?}");
}

in_demo!(the_sheet_says_what_the_list_cant, sheet_says);

/// Review of the code, S2 to S4: a login without a list of hosts, sessions that go where the ssh config says, and a way too
/// long for its two lines, which is written out.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_sheet_says_what_the_list_cant"]
fn sheet_says(cx: &mut TestAppContext) {
    use super::super::folder_sheet::FolderSheet;
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let any = {
        let mut dir = crate::credentials_view::open_store().expect("credentials");
        let mut c = myxterm_vault::Credential::new("any", myxterm_vault::Kind::Password);
        c.username = Some("ops".into());
        dir.add(c, &myxterm_vault::Secret::from_slice(b"generated-test"))
            .expect("credential")
    };
    let hops: Vec<String> = (1..=9)
        .map(|i| format!("hop-{i}.a-long-name.example:2222"))
        .collect();
    let mut e = entry("db", "Rack 7");
    e.jump = Some(hops.join(","));
    if !crate::edition::STORE {
        e.ssh.engine = Some(Engine::System);
    }
    store(&ws, cx, |s| s.add(e)).expect("add");
    give(&ws, cx, "Rack 7", &any);
    ws.update_in(cx, |ws, window, cx| {
        ws.open_folder_sheet(&["Rack 7".to_owned()], window, cx)
    });
    settle(cx);
    let sheet = ws
        .read_with(cx, |ws, _| ws.sheet.as_ref().map(|s| s.view.clone()))
        .and_then(|v| v.downcast::<FolderSheet>().ok())
        .expect("sheet");
    let (says, rows) = sheet.read_with(cx, |s, _| (s.sentences().join("\n"), s.shown()));
    assert!(says.contains("no host list"), "{says}");
    assert_eq!(says.contains("OpenSSH"), !crate::edition::STORE, "{says}");
    assert!(hops.iter().all(|h| rows[0].1.contains(h)), "{rows:?}");
    assert!(cx.debug_bounds("folder-whole").is_some(), "written out");
}

/// S2: a way is shown whole. One that is too long even for that says so.
#[test]
fn a_way_is_never_cut_silently() {
    let none = |_: &str| None;
    let mut e = entry("db", "Lab");
    e.user = Some("root".into());
    e.ssh.proxy_command = vec!["nc".into(), "x".repeat(900), "end".into()];
    let place = leads_to(&e, None, &none);
    assert!(place.starts_with("127.0.0.1, port 1, as root, through nc xxx"));
    assert!(place.ends_with(" end"), "{place}");
    e.ssh.proxy_command = vec!["nc".into(), "x".repeat(1100)];
    let place = leads_to(&e, None, &none);
    assert!(place.ends_with("(and 103 more characters)"), "{place}");
    // Nobody read the login's record yet: that its name counts is said.
    let mut e = entry("db", "Lab");
    assert!(leads_to(&e, Some("c-none"), &none).ends_with("with the login's user name"));
    e.kind = Kind::Rdp;
    assert_eq!(leads_to(&e, None, &none), "127.0.0.1, port 1");
    // A folder's name comes from somebody else, too.
    assert!(!folder_name(&["a\u{202e}b".into()]).contains('\u{202e}'));
}

/// S2: the question says that it is PROD.
#[test]
fn the_question_says_prod() {
    let signs = Resolved {
        sign_in: Source::Folder {
            path: vec!["DC-East".into()],
            value: SignInWith::Login("c-1".into()),
            state: State::Waits,
        },
        ..Resolved::default()
    };
    let dir = tempfile::tempdir().expect("dir");
    let mut s = Store::load(dir.path().join("sessions.toml")).expect("store");
    let id = s.add(entry("db", "DC-East")).expect("add");
    let sign_in = Some(FolderSignIn {
        with: Some(SignInWith::Login("c-1".into())),
        root: None,
    });
    let path = vec!["DC-East".to_owned()];
    s.apply(Op::SetFolderSignIn { path, sign_in }).expect("set");
    let (e, offer) = (s.get(&id).expect("entry"), s.offer(&id).expect("waits"));
    let says = |prod| question(e, &offer, &signs, prod, &|_| None).text.join("\n");
    assert!(says(true).contains("This is PROD."));
    assert!(!says(false).contains("PROD"));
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
            .map(|s| unused_text(&signs(s), &Logins::default()).expect("a sentence"))
            .collect();
    assert_eq!(texts.len(), 3);
    assert!(texts.iter().all(|t| t.contains("DC-East")));
    assert_eq!(unused_text(&Resolved::default(), &Logins::default()), None);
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
        (e.port, e.environment) = (Some(3), Some("PROD".into()));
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
    ed.update(cx, |ed, cx| ed.port_for_test("4", cx));
    for _ in 0..2 {
        ed.update(cx, |ed, cx| ed.save_for_test(cx));
    }
    cx.run_until_parked();
    assert_eq!(store(&ws, cx, |s| s.get(&prod).unwrap().port), Some(4));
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
    let pay = add(cx, "pay", &|e| {
        (e.port, e.environment) = (Some(3), Some("PROD".into()));
    });
    // The same machine without the tag, and one behind it.
    let twin = add(cx, "twin", &|e| e.port = Some(3));
    add(cx, "behind", &|e| e.jump = Some("ops@127.0.0.1:3".into()));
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
        let rows = [
            "folder-row-0",
            "folder-row-1",
            "folder-row-2",
            "folder-row-3",
            "folder-row-4",
        ];
        rows[at.expect("row")]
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
        5,
        "the one with its own login stays out: {shown:?}"
    );
    assert_eq!(
        row("db").1,
        "127.0.0.1, port 1, as ops, through 127.0.0.1:2222"
    );
    assert!(row("db").2 && !row("db").3);
    assert!(!row("pay").2, "PROD is never ticked by itself");
    assert!(!row("twin").2 && !row("behind").2, "nor its host or a hop");
    assert!(
        !row("far").2 && row("far").3,
        "not in the login's host list"
    );
    let says = s.read_with(cx, |s, _| s.sentences().join("\n"));
    assert!(says.contains("3 are PROD") && says.contains("1 session has its own sign-in"));
    assert!(
        !says.contains("no host list") && !says.contains("OpenSSH"),
        "{says}"
    );

    // The setting alone: every session still waits.
    press(cx, "folder-save");
    assert!(ws.read_with(cx, |ws, _| ws.sheet.is_none()));
    for id in [&db, &pay, &twin, &far, &own] {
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
        [("Rack 7".to_owned(), 5)]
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
    // A name that looks like a place.
    let ids: Vec<String> = ["a", "db \u{b7} good.example, port 22"]
        .map(|n| store(&ws, cx, |s| s.add(entry(n, "Rack 7"))).expect("add"))
        .into();
    let prod = store(&ws, cx, |s| {
        let mut e = entry("pay", "Rack 7");
        (e.port, e.environment) = (Some(3), Some("PROD".into()));
        s.add(e)
    })
    .expect("add");
    let twin = store(&ws, cx, |s| {
        let mut e = entry("twin", "Rack 7");
        e.port = Some(3);
        s.add(e)
    })
    .expect("add");
    let mut all = ids.clone();
    all.extend([prod.clone(), twin.clone()]);
    let ask = |cx: &mut VisualTestContext| {
        let all = all.clone();
        ws.update_in(cx, |ws, window, cx| {
            ws.request_open_many(all, "Rack 7".into(), window, cx)
        });
        settle(cx);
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
    let places: Vec<&String> = (lines.iter()).filter(|l| l.contains("(session")).collect();
    assert_eq!(places.len(), 2, "{text}");
    assert!((places.iter()).all(|l| l.starts_with("127.0.0.1, port 1, as ops (session")));
    assert!(!text.contains("pay") && !text.contains("twin"), "{text}");
    assert!(!text.contains("OpenSSH"), "{text}");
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
    assert_eq!(cold(cx), 4, "they wait for Connect");

    ask(cx);
    answer(cx, Stop::Confirm);
    for id in &ids {
        assert_eq!(plan(&ws, cx, id).as_deref(), Some(ops.as_str()));
    }
    for id in [&prod, &twin] {
        assert_eq!(plan(&ws, cx, id), None, "PROD asks in its own tab");
    }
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
        assert!(
            lines.join(" ").contains("127.0.0.1, port 1, as ops?"),
            "{lines:?}"
        );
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

/// VAULT-102: a login whose password is in 1Password.
#[cfg(all(unix, not(feature = "mac-app-store")))]
fn login_in_a_manager(user: &str) -> String {
    let mut c = myxterm_vault::Credential::new(user, myxterm_vault::Kind::Password);
    c.username = Some(user.into());
    c.hosts = vec!["127.0.0.1".into()];
    c.source = Some(super::super::password_manager_tests::item());
    (crate::credentials_view::open_store().expect("credentials"))
        .add_external(c)
        .expect("added")
}

#[cfg(all(unix, not(feature = "mac-app-store")))]
in_demo!(a_folders_login_in_a_password_manager, from_a_manager);

/// FOLDER_SIGN_IN_CODE_R1, "For the merge": the question says which manager is asked, reading the login's record asks none,
/// none is asked where nobody is there, and the plan holds only as long as the yes.
#[cfg(all(unix, not(feature = "mac-app-store")))]
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_folders_login_in_a_password_manager"]
fn from_a_manager(cx: &mut TestAppContext) {
    use super::super::password_manager_tests::{first_card, first_question, known};
    use super::super::ssh_files::tests::support::{ServerOpts, TestServer};
    cx.executor().allow_parking();
    let server = TestServer::start(
        3,
        ServerOpts {
            methods: vec![russh::MethodKind::Password],
            ..Default::default()
        },
    );
    known(&server);
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let alice = login_in_a_manager("alice");
    // No such program is confirmed here: asking it would be an error.
    crate::vault_io::read_details_blocking(std::slice::from_ref(&alice)).expect("only the record");
    let id = store(&ws, cx, |s| {
        let mut e = entry("db", "DC-East");
        e.port = Some(server.port());
        s.add(e)
    })
    .expect("add");
    give(&ws, cx, "DC-East", &alice);
    open_saved(&ws, cx, &id);
    let lines = asks(&ws, cx).expect("asks").join("\n");
    let place = format!("127.0.0.1, port {}, as alice", server.port());
    let want = format!("Get its password from 1Password and send it to {place}?");
    assert!(lines.contains(&want), "{lines}");
    assert!(!lines.contains("you type it"), "{lines}");
    let e = store(&ws, cx, |s| s.get(&id).cloned()).expect("entry");
    assert!(crate::ssh_tab::planned(&e).is_none(), "not before the yes");
    // The list of "Open all" says it, too.
    let offer = (ws.read_with(cx, |ws, _| ws.folder_offer(&id))).expect("waits");
    let list = store(&ws, cx, |s| list_lines(s, &[offer], &Logins::default())).join("\n");
    assert!(list.contains("alice (1Password)"), "{list}");

    agree(&ws, cx, &id);
    let plan = crate::ssh_tab::planned(&e).expect("after the yes");
    assert_eq!(plan.id, alice);
    assert_eq!(plan.external, Some(ProviderKind::OnePassword));
    // One card more, the manager's own: nothing asks for the same yes again.
    let card = first_card(&e, false);
    let mut at = card.at.clone();
    assert!(at.on(myxterm_vault::at_sign_in::Event::Again));
    assert_eq!(at.phase(), myxterm_vault::at_sign_in::Phase::Working);
    // With nobody there the attempt reaches the server and ends there: no card, no manager, no password.
    let before = server.count("auth:none");
    let alone = first_question(&e, false, None);
    assert!(matches!(alone, Some(myxterm_sshterm::Request::Failed(_))));
    assert!(server.count("auth:none") > before, "{:?}", server.events());
    assert_eq!(server.count("auth:password"), 0);

    // The manager is still being asked, and the folder gets another login: what comes back is for nobody.
    assert!(plan.still.holds());
    let other = login("other");
    give(&ws, cx, "DC-East", &other);
    assert!(!plan.still.holds());
    assert!(crate::ssh_tab::planned(&e).is_none());
}

in_demo!(the_answer_is_the_press_for_a_password_manager, one_press);

/// FOLDER_SIGN_IN_CODE_R1, "For the merge", 6 and 8: "Use it" and the yes of "Open all" are a person's press on these tabs, so
/// a password manager isn't asked about in one more card.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_answer_is_the_press_for_a_password_manager"]
fn one_press(cx: &mut TestAppContext) {
    use super::super::sidebar_tree::Stop;
    use super::super::workspaces_view::{PARKED_PANES, PRESSED_SEEN};
    cx.executor().allow_parking();
    PARKED_PANES.with(|p| p.set(true));
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let ops = login("ops");
    let ids = ["a", "b", "c"].map(|n| store(&ws, cx, |s| s.add(entry(n, "DC-East"))).expect("add"));
    give(&ws, cx, "DC-East", &ops);
    let seen = || PRESSED_SEEN.with(|p| std::mem::take(&mut *p.borrow_mut()));
    open_saved(&ws, cx, &ids[0]);
    pause(cx);
    assert!(asks(&ws, cx).is_some() && seen().is_empty());
    cx.simulate_keystrokes("tab enter");
    settle(cx);
    assert_eq!(seen(), [true], "its own answer");
    ws.update_in(cx, |ws, window, cx| {
        ws.request_open_many(ids[1..].to_vec(), "DC-East".into(), window, cx)
    });
    settle(cx);
    assert!(ws.read_with(cx, |ws, _| ws.tree.confirm.is_some()) && seen().is_empty());
    ws.update_in(cx, |ws, window, cx| {
        ws.close_confirm(Stop::Confirm, window, cx)
    });
    settle(cx);
    assert_eq!(seen(), [true, true], "one yes for both");
    PARKED_PANES.with(|p| p.set(false));
}

#[cfg(all(unix, not(feature = "mac-app-store")))]
in_demo!(
    where_a_password_manager_cant_be_asked_yet_it_is_said,
    not_there_yet
);

/// The same for what can't ask a manager yet: a remote desktop has no question that would lead to nothing, agreed to or not,
/// and that of a session on the system's ssh says that the password is typed.
#[cfg(all(unix, not(feature = "mac-app-store")))]
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by where_a_password_manager_cant_be_asked_yet_it_is_said"]
fn not_there_yet(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    ready(cx);
    let alice = login_in_a_manager("alice");
    let desktop = store(&ws, cx, |s| {
        let mut e = entry("win", "Rack 7");
        e.kind = Kind::Rdp;
        e.ssh = Default::default();
        e.desktop.embed = Some(true);
        s.add(e)
    })
    .expect("add");
    let system = store(&ws, cx, |s| {
        let mut e = entry("db", "Rack 7");
        e.ssh.engine = Some(Engine::System);
        s.add(e)
    })
    .expect("add");
    give(&ws, cx, "Rack 7", &alice);
    for agreed in [false, true] {
        if agreed {
            agree(&ws, cx, &desktop);
        }
        ws.update_in(cx, |ws, window, cx| {
            let e = ws.entry_by_id(&desktop).cloned().expect("entry");
            ws.open_rdp_tab(&e, window, cx);
        });
        settle(cx);
        let (lines, says) = ws.read_with(cx, |ws, cx| match ws.tabs.last() {
            Some(Tab::Rdp(v)) => v.read(cx).folder_for_test(),
            _ => panic!("an RDP tab"),
        });
        assert!(lines.is_empty(), "{lines:?}");
        assert!(
            says.as_ref().is_some_and(|s| s.contains("is in 1Password")),
            "agreed {agreed}: {says:?}"
        );
    }
    let offer = (ws.read_with(cx, |ws, _| ws.folder_offer(&system))).expect("waits");
    let text = store(&ws, cx, |s| {
        let e = s.get(&system).expect("entry");
        question(e, &offer, &s.resolve(e), false, &|_| None).text
    });
    let text = text.join("\n");
    assert!(text.contains("you type it") && text.contains("Send its password to"));
    assert!(!text.contains("Get its password from"), "{text}");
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
                e.jump = (name == "db-2").then(|| "jump.example:2222".into());
                // A machine of its own: what leads to a PROD session's host isn't ticked.
                if env.is_some() {
                    e.port = Some(3);
                }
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
