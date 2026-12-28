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
    only_where_it_leads(
        &ws,
        &telnet,
        &[("host", &host), ("port", &port)],
        &mut wrong,
        cx,
    );

    let serial = add(&ws, session(Kind::Serial), cx);
    let identity = Identity::Serial {
        port: myxterm_serial::preferred_path(&serial.serial.port),
        settings: "9600 8N1".into(),
        break_len: std::time::Duration::from_millis(250),
    };
    terminal(&ws, &serial.id, identity, cx);
    let other = |e: &mut Entry| e.serial.port = "/dev/cu.usbserial-2".into();
    only_where_it_leads(&ws, &serial, &[("port", &other)], &mut wrong, cx);

    let mosh = add(&ws, session(Kind::Mosh), cx);
    let identity = Identity::Mosh {
        label: "admin@192.0.2.10".into(),
        launch: Command::default(),
    };
    terminal(&ws, &mosh.id, identity, cx);
    let user = |e: &mut Entry| e.user = Some("root".into());
    let edits: [Edit; 3] = [("host", &host), ("port", &port), ("user", &user)];
    only_where_it_leads(&ws, &mosh, &edits, &mut wrong, cx);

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
    only_where_it_leads(
        &ws,
        &inside,
        &[("host", &host), ("direct", &direct)],
        &mut wrong,
        cx,
    );
    let mut elsewhere = gate.clone();
    host(&mut elsewhere);
    save(&ws, &elsewhere, cx);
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
    assert!(wrong.is_empty(), "{wrong:#?}");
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
    assert!(wrong.is_empty(), "{wrong:#?}");

    let mut moved = web.clone();
    other(&mut moved);
    save(&ws, &moved, cx);
    let new = go(&ws, &moved, cx);
    assert_ne!(new, old, "the old server's page under the new name");
    assert!(new.read_with(cx, |t, _| t.is_live()));
    assert_eq!(go(&ws, &moved, cx), new);
    // An unloaded page is the session's again: it loads the address the session has.
    ws.update(cx, |ws, cx| {
        old.update(cx, |t, cx| t.unload(cx));
        ws.rebind_open(cx);
        assert!(ws.is_open(&moved.id, cx));
    });
}
