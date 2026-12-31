//! BUG-314 for the kinds of tab that sign in to no file server: a session edited to lead elsewhere isn't open in the tab
//! that is still at the old place. (Files: `ftp_ui_tests.rs`, `ssh_files_tests.rs`.) Nothing here connects anywhere.

use super::super::hosts_ui_tests::{in_profile, open};
use super::*;
use gpui::{TestAppContext, VisualTestContext};
use myxterm_terminal::StreamSpec;

/// What it changes, and how.
type Edit<'a> = (&'a str, &'a dyn Fn(&mut Entry));

/// A session of `kind` at a documentation address.
fn session(kind: Kind) -> Entry {
    let mut e = Entry {
        name: "device".into(),
        kind,
        host: "192.0.2.10".into(),
        user: matches!(kind, Kind::Mosh | Kind::Ssh | Kind::Rdp).then(|| "admin".into()),
        ..Entry::default()
    };
    e.serial.port = "/dev/cu.usbserial-1".into();
    e
}

fn add(ws: &Entity<Workspace>, e: Entry, cx: &mut VisualTestContext) -> Entry {
    ws.update(cx, |ws, _| {
        let id = ws.store.as_mut().expect("store").add(e).expect("add");
        ws.entry_by_id(&id).cloned().expect("entry")
    })
}

/// Saves the edited session, as the editor does.
fn save(ws: &Entity<Workspace>, e: &Entry, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, cx| {
        (ws.store.as_mut().expect("store").update(e.clone())).expect("saved");
        ws.rebind_open(cx);
        ws.tabs_changed(cx);
    });
    cx.run_until_parked();
}

/// A terminal tab of session `id` that shows `identity` and never connects.
fn terminal(ws: &Entity<Workspace>, id: &str, identity: Identity, cx: &mut VisualTestContext) {
    ws.update(cx, |ws, cx| {
        let spec = StreamSpec {
            connecting: None,
            connect: Box::new(|| {
                loop {
                    std::thread::park();
                }
            }),
        };
        let view = TerminalView::open_stream_seeded(spec, identity, b"", cx).expect("view");
        let pane = Pane {
            view,
            session: Some(id.to_owned()),
            files: None,
            conn: None,
            link: None,
            dock: Some(false),
            auto_dock: false,
            member: Member::IDLE,
            guard: Guard::None,
            prod_cluster: false,
        };
        ws.push_tab(MAIN_STRIP, Tab::Terminal(TermTab::single(pane, cx)));
    });
    cx.run_until_parked();
}

/// The lookups that say the session is open in a tab.
fn found(ws: &Entity<Workspace>, e: &Entry, cx: &mut VisualTestContext) -> Vec<&'static str> {
    ws.read_with(cx, |ws, cx| {
        let opens = if e.kind == Kind::Rdp {
            ws.rdp_tab_for(e, cx).is_some()
        } else {
            ws.open_pane_of(&e.id, cx).is_some()
        };
        let no = crate::cold::AlreadyOpen::No;
        [
            ("Enter", opens),
            ("a single click", ws.tab_to_show(&e.id, cx).is_some()),
            ("the mark in the tree", ws.is_open(&e.id, cx)),
            ("a team's question", ws.is_open_live(&e.id, cx)),
            ("Open all", ws.already_open(&e.id, cx) != no),
        ]
        .into_iter()
        .filter_map(|(way, found)| found.then_some(way))
        .collect()
    })
}

/// The tab of `e` is its tab after an edit of its name, notes and label. Adds to `wrong` each of `edits` after which it
/// still is in some way.
fn only_where_it_leads(
    ws: &Entity<Workspace>,
    e: &Entry,
    edits: &[Edit],
    wrong: &mut Vec<String>,
    cx: &mut VisualTestContext,
) {
    let mut same = e.clone();
    same.name = "renamed".into();
    same.notes = Some("rack 4".into());
    same.environment = Some("lab".into());
    let all = found(ws, e, cx);
    assert!(all.len() >= 4, "{:?}: {all:?}", e.kind);
    save(ws, &same, cx);
    assert_eq!(found(ws, &same, cx), all, "{:?}, another name", e.kind);
    for (what, edit) in edits {
        let mut moved = e.clone();
        edit(&mut moved);
        save(ws, &moved, cx);
        let ways = found(ws, &moved, cx);
        if !ways.is_empty() {
            wrong.push(format!("{:?}, {what}: {ways:?}", e.kind));
        }
    }
    save(ws, e, cx);
    assert_eq!(found(ws, e, cx), all, "{:?}, back again", e.kind);
}

fn host(e: &mut Entry) {
    e.host = "192.0.2.99".into();
}

fn port(e: &mut Entry) {
    e.port = Some(2323);
}

/// What says that tab `ti` is PROD, and what doesn't: its own state (paste guard, second presses), the strips, the
/// question before it is closed and multi-input.
fn guards(
    ws: &Entity<Workspace>,
    ti: usize,
    cx: &mut VisualTestContext,
) -> Vec<(&'static str, bool)> {
    let prod = |env: Option<&str>| myxterm_sessions::is_prod_tag(env);
    ws.read_with(cx, |ws, cx| {
        let t = &ws.tabs[ti];
        let mut all = vec![("the tab strip", prod(ws.tab_env(t, cx).as_deref()))];
        match t {
            Tab::Terminal(t) => {
                let p = t.pane();
                let v = p.view.read(cx);
                all.extend([
                    ("the paste guard", v.link().prod()),
                    ("the identity strip", prod(v.environment())),
                    ("multi-input", ws.pane_guard(p, cx) == Guard::Prod),
                    ("the close question", ws.live_panes(ti, cx).1),
                    ("its command history", ws.history_source(&p.view, cx).2),
                ]);
            }
            Tab::Rdp(v) => all.push(("the tab", v.read(cx).is_prod())),
            Tab::Vnc(v) => all.push(("the tab", v.read(cx).is_prod())),
            Tab::Web(v) => {
                all.push(("the tab", v.read(cx).is_prod()));
                all.push(("the close question", ws.live_panes(ti, cx).1));
            }
            _ => panic!("another kind of tab"),
        }
        all
    })
}

/// BUG-315: PROD tab `ti` of session `e` follows an edit at the same place both ways. After each of `edits`, which lead
/// elsewhere, it is still at the PROD place: nothing takes PROD off it, and a session that becomes PROD puts it on. Adds
/// what is wrong to `wrong`.
fn stays_prod(
    ws: &Entity<Workspace>,
    ti: usize,
    e: &Entry,
    edits: &[Edit],
    wrong: &mut Vec<String>,
    cx: &mut VisualTestContext,
) {
    let with = |e: &Entry, env: Option<&str>| Entry {
        environment: env.map(str::to_string),
        ..e.clone()
    };
    let mut expect = |what: &str, want: bool, cx: &mut VisualTestContext| {
        for (guard, prod) in guards(ws, ti, cx) {
            if prod != want {
                wrong.push(format!("{:?}, {what}: {guard} says {prod}", e.kind));
            }
        }
    };
    save(ws, &with(e, Some("prod")), cx);
    expect("PROD", true, cx);
    save(ws, &with(e, Some("lab")), cx);
    expect("the same place, now lab", false, cx);
    for (what, edit) in edits {
        for env in [None, Some("lab")] {
            save(ws, &with(e, Some("prod")), cx);
            let mut moved = with(e, env);
            edit(&mut moved);
            save(ws, &moved, cx);
            expect(&format!("another {what}, {env:?}"), true, cx);
            moved.notes = Some("edited again".into());
            save(ws, &moved, cx);
            expect(&format!("another {what}, {env:?}, twice"), true, cx);
        }
        save(ws, &with(e, None), cx);
        expect(&format!("back from another {what}"), false, cx);
        let mut moved = with(e, Some("prod"));
        edit(&mut moved);
        save(ws, &moved, cx);
        expect(&format!("another {what} that is PROD"), true, cx);
        save(ws, &with(e, None), cx);
    }
    save(ws, e, cx);
}

/// The tab opened last.
fn last(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    ws.read_with(cx, |ws, _| ws.tabs.len() - 1)
}

macro_rules! in_child {
    ($(#[$doc:meta])* $test:ident, $child:ident) => {
        $(#[$doc])*
        #[test]
        fn $test() {
            in_profile(concat!("workspace::tab_place::tests::", stringify!($child)));
        }
    };
}

in_child!(
    an_edited_telnet_serial_or_mosh_session_is_not_open_in_its_old_tab,
    terminals_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn terminals_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut wrong = Vec::new();
    let telnet = add(&ws, session(Kind::Telnet), cx);
    let at = |via| Identity::Telnet {
        host: "192.0.2.10".into(),
        port: 23,
        via,
    };
    terminal(&ws, &telnet.id, at(None), cx);
    let edits: [Edit; 2] = [("host", &host), ("port", &port)];
    only_where_it_leads(&ws, &telnet, &edits, &mut wrong, cx);
    let ti = last(&ws, cx);
    stays_prod(&ws, ti, &telnet, &edits, &mut wrong, cx);

    let serial = add(&ws, session(Kind::Serial), cx);
    let identity = Identity::Serial {
        port: myxterm_serial::preferred_path(&serial.serial.port),
        settings: "9600 8N1".into(),
        break_len: std::time::Duration::from_millis(250),
    };
    terminal(&ws, &serial.id, identity, cx);
    let other = |e: &mut Entry| e.serial.port = "/dev/cu.usbserial-2".into();
    only_where_it_leads(&ws, &serial, &[("port", &other)], &mut wrong, cx);
    let ti = last(&ws, cx);
    stays_prod(&ws, ti, &serial, &[("port", &other)], &mut wrong, cx);

    let mosh = add(&ws, session(Kind::Mosh), cx);
    let identity = Identity::Mosh {
        label: "admin@192.0.2.10".into(),
        run: crate::mosh_tab::MoshRun::System(Command::default()),
    };
    terminal(&ws, &mosh.id, identity, cx);
    let user = |e: &mut Entry| e.user = Some("root".into());
    let edits: [Edit; 3] = [("host", &host), ("port", &port), ("user", &user)];
    only_where_it_leads(&ws, &mosh, &edits, &mut wrong, cx);
    let ti = last(&ws, cx);
    stays_prod(&ws, ti, &mosh, &edits, &mut wrong, cx);

    let ssh = add(&ws, session(Kind::Ssh), cx);
    let target = target_of(&ssh).expect("a target");
    terminal(&ws, &ssh.id, Identity::Ssh(target), cx);
    let jump = |e: &mut Entry| e.jump = Some("192.0.2.1".into());
    let edits: [Edit; 4] = [
        ("host", &host),
        ("port", &port),
        ("user", &user),
        ("jump host", &jump),
    ];
    only_where_it_leads(&ws, &ssh, &edits, &mut wrong, cx);
    let ti = last(&ws, cx);
    stays_prod(&ws, ti, &ssh, &edits, &mut wrong, cx);

    let local = add(&ws, session(Kind::Local), cx);
    let shell = Identity::Local { shell: "sh".into() };
    terminal(&ws, &local.id, shell, cx);
    let kind = |e: &mut Entry| e.kind = Kind::Ssh;
    only_where_it_leads(&ws, &local, &[("kind", &kind)], &mut wrong, cx);

    // Through an SSH session: where that one leads is part of the way.
    let gate = add(&ws, session(Kind::Ssh), cx);
    let mut inside = session(Kind::Telnet);
    inside.desktop.tunnel_via = Some(gate.id.clone());
    let inside = add(&ws, inside, cx);
    let via = ws.read_with(cx, |ws, _| ws.telnet_via(&inside).expect("a way"));
    terminal(&ws, &inside.id, at(via), cx);
    let direct = |e: &mut Entry| e.desktop.tunnel_via = None;
    let edits: [Edit; 2] = [("host", &host), ("direct", &direct)];
    only_where_it_leads(&ws, &inside, &edits, &mut wrong, cx);
    let ti = last(&ws, cx);
    stays_prod(&ws, ti, &inside, &edits, &mut wrong, cx);
    // PROD by the SSH session it goes through, which then leads to another server that isn't.
    let mut prod_gate = gate.clone();
    prod_gate.environment = Some("prod".into());
    save(&ws, &prod_gate, cx);
    let mut elsewhere = gate.clone();
    host(&mut elsewhere);
    save(&ws, &elsewhere, cx);
    for (guard, _) in guards(&ws, ti, cx).into_iter().filter(|(_, prod)| !prod) {
        wrong.push(format!("Telnet, its PROD server moved: {guard} says false"));
    }
    for way in found(&ws, &inside, cx) {
        wrong.push(format!("Telnet, through another server: {way}"));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

in_child!(
    an_edited_desktop_session_is_not_open_in_its_old_tab,
    desktops_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn desktops_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut wrong = Vec::new();
    let rdp = add(&ws, session(Kind::Rdp), cx);
    ws.update_in(cx, |ws, window, cx| ws.open_rdp_tab(&rdp, window, cx));
    let view = ws.read_with(cx, |ws, _| match ws.tabs.last() {
        Some(Tab::Rdp(v)) => v.clone(),
        _ => panic!("no RDP tab"),
    });
    view.update(cx, |v, _| v.connected_for_test(800, 600));
    let user = |e: &mut Entry| e.user = Some("root".into());
    let gate = add(&ws, session(Kind::Ssh), cx);
    let tunnel = |e: &mut Entry| e.desktop.tunnel_via = Some(gate.id.clone());
    let edits: [Edit; 4] = [
        ("host", &host),
        ("port", &port),
        ("user", &user),
        ("tunnel", &tunnel),
    ];
    only_where_it_leads(&ws, &rdp, &edits, &mut wrong, cx);
    let ti = last(&ws, cx);
    stays_prod(&ws, ti, &rdp, &edits, &mut wrong, cx);

    let mut vnc = session(Kind::Vnc);
    // Dials nothing by itself.
    vnc.environment = Some("prod".into());
    let vnc = add(&ws, vnc, cx);
    ws.update_in(cx, |ws, window, cx| ws.open_vnc_tab(&vnc, window, cx));
    let view = ws.read_with(cx, |ws, _| match ws.tabs.last() {
        Some(Tab::Vnc(v)) => v.clone(),
        _ => panic!("no VNC tab"),
    });
    view.update(cx, |v, _| v.connected_for_test());
    // How it finds the tab that Enter goes to: `vnc_view`'s own tests.
    let edits: [Edit; 3] = [("host", &host), ("port", &port), ("tunnel", &tunnel)];
    only_where_it_leads(&ws, &vnc, &edits, &mut wrong, cx);
    let ti = last(&ws, cx);
    stays_prod(&ws, ti, &vnc, &edits, &mut wrong, cx);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

in_child!(
    /// A split or a duplicate of a tab that stayed at the old PROD host is on that host, and is PROD like it.
    a_copy_of_a_tab_at_the_old_place_is_prod_too,
    copies_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn copies_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut e = session(Kind::Ssh);
    e.environment = Some("prod".into());
    let e = add(&ws, e, cx);
    let old = Identity::Ssh(target_of(&e).expect("a target"));
    let mut moved = e.clone();
    host(&mut moved);
    moved.environment = Some("lab".into());
    let new = Identity::Ssh(target_of(&moved).expect("a target"));
    let first = |at: &Identity, cx: &mut VisualTestContext| {
        ws.read_with(cx, |ws, cx| ws.first_safety(Some(&e.id), at, cx).prod)
    };
    assert!(first(&old, cx));
    terminal(&ws, &e.id, old.clone(), cx);
    let bind = |ws: &mut Workspace, cx: &mut Context<Workspace>| ws.rebind_open(cx);
    ws.update(cx, bind);
    save(&ws, &moved, cx);
    assert!(first(&old, cx) && !first(&new, cx));
    // With no such tab nothing says that it was PROD.
    let ti = last(&ws, cx);
    ws.update_in(cx, |ws, window, cx| ws.close(ti, window, cx));
    assert!(!first(&old, cx));
}

in_child!(an_edited_web_session_is_not_open_in_its_old_tab, web_child);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn web_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    let mut wrong = Vec::new();
    let mut web = session(Kind::Web);
    web.web.url = "https://192.0.2.10/device/1".into();
    let web = add(&ws, web, cx);
    let go = |ws: &Entity<Workspace>, e: &Entry, cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, cx| ws.open_entry(e, false, window, cx));
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| match &ws.tabs[ws.active_of(MAIN_STRIP)] {
            Tab::Web(v) => v.clone(),
            _ => panic!("no web tab in front"),
        })
    };
    let old = go(&ws, &web, cx);
    assert!(old.read_with(cx, |t, _| t.is_live()));
    let other = |e: &mut Entry| e.web.url = "https://192.0.2.99/device/1".into();
    let path = |e: &mut Entry| e.web.url = "https://192.0.2.10/device/2".into();
    let plain = |e: &mut Entry| e.web.url = "http://192.0.2.10/device/1".into();
    let edits: [Edit; 3] = [("host", &other), ("path", &path), ("scheme", &plain)];
    only_where_it_leads(&ws, &web, &edits, &mut wrong, cx);
    let ti = last(&ws, cx);
    stays_prod(&ws, ti, &web, &edits, &mut wrong, cx);
    assert!(wrong.is_empty(), "{wrong:#?}");

    let mut moved = web.clone();
    other(&mut moved);
    save(&ws, &moved, cx);
    let new = go(&ws, &moved, cx);
    assert_ne!(new, old, "the old server's page under the new name");
    assert!(new.read_with(cx, |t, _| t.is_live()));
    assert_eq!(go(&ws, &moved, cx), new);
    // An unloaded page is the session's again: it loads the address the session has, by the rules of that one.
    let prod = |e: &Entry| Entry {
        environment: Some("prod".into()),
        ..e.clone()
    };
    save(&ws, &prod(&web), cx);
    save(&ws, &moved, cx);
    ws.update(cx, |ws, cx| {
        assert!(old.read(cx).is_prod() && !old.read(cx).leads_there(&moved));
        assert!(!new.read(cx).is_prod(), "it is where the session leads");
        old.update(cx, |t, cx| t.unload(cx));
        assert!(ws.is_open(&moved.id, cx));
        assert!(!old.read(cx).is_prod());
    });
    ws.update_in(cx, |_, window, cx| {
        old.update(cx, |t, cx| {
            t.start(window, cx);
            assert!(t.is_live() && t.leads_there(&moved));
        });
    });
}
