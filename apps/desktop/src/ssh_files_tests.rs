//! SFTP-110 in the real workspace: files-only SSH tabs against the in-process SSH server of crates/ssh, in a throw-away
//! profile (its own `known_hosts`, no agent, no keychain). The engine is the real one.

#[path = "../../../crates/ssh/tests/support/mod.rs"]
pub(in crate::workspace) mod support;

use super::super::hosts_ui_tests::{in_profile_with, open};
use super::*;
use crate::file_conn::Conn;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use russh::MethodKind;
use std::time::{Duration, Instant};
use support::{NoShell, ServerOpts, TestServer};

const PASS: &str = "pw-for-tests";
const HERE: &str = "workspace::ssh_files::tests::";

/// `None`: this machine has no `sftp-server` to answer with, and the tests show nothing. Windows never has one: those tests
/// are ignored there, so that they don't count as passed.
fn sftp_server() -> Option<std::path::PathBuf> {
    [
        "/usr/libexec/sftp-server",
        "/usr/lib/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
    ]
    .iter()
    .map(std::path::PathBuf::from)
    .find(|p| p.exists())
}

fn server(no_shell: Option<NoShell>) -> Option<TestServer> {
    let sftp = sftp_server()?;
    Some(TestServer::start(
        3,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(PASS.into()),
            sftp_server: Some(sftp),
            no_shell,
            ..Default::default()
        },
    ))
}

fn files_account() -> Option<TestServer> {
    server(Some(NoShell::Ends(
        "This service allows sftp connections only.\r\n",
    )))
}

fn session(server: &TestServer, files_only: bool, env: Option<&str>) -> Entry {
    let mut e = myxterm_sessions::entry("reports", "127.0.0.1", Some("alice"), None);
    e.port = Some(server.port());
    e.ssh.engine = Some(myxterm_sessions::Engine::Builtin);
    e.ssh.files_only = files_only;
    e.environment = env.map(str::to_string);
    e
}

/// The person has met this host before, and those of earlier calls.
fn known(server: &TestServer) {
    let file = crate::keys_view::known_hosts_path().expect("a home"); // The App Store edition has its own.
    std::fs::create_dir_all(file.parent().expect("a folder")).expect("made");
    let line = format!(
        "[127.0.0.1]:{} {}\n",
        server.port(),
        server.host_key.to_openssh()
    );
    let before = std::fs::read_to_string(&file).unwrap_or_default();
    std::fs::write(file, before + &line).expect("written");
}

/// What only a terminal needs.
fn asked_for_a_terminal(server: &TestServer) -> Vec<String> {
    (server.events().into_iter())
        .filter(|e| {
            ["pty:", "shell", "exec:", "x11", "resize:", "tcpip"]
                .iter()
                .any(|p| e.starts_with(p))
        })
        .collect()
}

struct Ui<'a> {
    ws: Entity<Workspace>,
    cx: &'a mut VisualTestContext,
}

fn ui(cx: &mut TestAppContext) -> Ui<'_> {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    cx.update(|_, cx| crate::bindings(cx));
    cx.simulate_resize(gpui::size(px(1280.0), px(900.0)));
    Ui { ws, cx }
}

impl Ui<'_> {
    fn add(&mut self, e: Entry) -> Entry {
        self.ws.update(self.cx, |ws, _| {
            let id = ws.store.as_mut().expect("store").add(e).expect("add");
            ws.entry_by_id(&id).cloned().expect("entry")
        })
    }

    fn open(&mut self, e: &Entry) {
        let e = e.clone();
        self.ws.update_in(self.cx, |ws, window, cx| {
            ws.open_entry(&e, false, window, cx)
        });
        self.cx.run_until_parked();
    }

    fn files_tab(&mut self, e: &Entry) -> Entity<CommanderView> {
        self.ws.read_with(self.cx, |ws, cx| {
            let i = ws.ssh_files_tab_of(e, cx).expect("a files tab");
            match &ws.tabs[i] {
                Tab::Commander(v) => v.clone(),
                _ => unreachable!(),
            }
        })
    }

    /// Saves session `e` as it leads to `server`, under another name.
    fn moved(&mut self, e: &Entry, server: &TestServer) -> Entry {
        let mut moved = e.clone();
        moved.port = Some(server.port());
        moved.name = "elsewhere".into();
        self.save(&moved);
        moved
    }

    /// Saves the edited session `e`, as the editor does.
    fn save(&mut self, e: &Entry) {
        self.ws.update(self.cx, |ws, cx| {
            (ws.store.as_mut().expect("store").update(e.clone())).expect("saved");
            ws.rebind_open(cx);
            ws.tabs_changed(cx);
        });
        self.cx.run_until_parked();
    }

    /// `old`, the files at the place that session `e` led to before, isn't the session's tab in any way, and says where
    /// it is by the name it had.
    fn not_its_tab(&mut self, old: &Entity<CommanderView>, e: &Entry) {
        self.ws.read_with(self.cx, |ws, cx| {
            assert!(!ws.is_open(&e.id, cx) && !ws.is_open_live(&e.id, cx));
            assert_eq!(ws.already_open(&e.id, cx), crate::cold::AlreadyOpen::No);
            assert!(ws.ssh_files_tab_of(e, cx).is_none());
            assert_eq!(ws.tab_to_show(&e.id, cx), None, "a click shows no tab");
            assert_eq!(old.read(cx).title(), "reports");
            assert!(old.read(cx).carrier_up(cx), "and it goes on");
        });
    }

    fn pane(&mut self, v: &Entity<CommanderView>) -> Entity<TerminalView> {
        v.read_with(self.cx, |v, _| v.carrier().cloned().expect("a carrier"))
    }

    /// The newest one.
    fn terminal(&mut self) -> Entity<TerminalView> {
        self.ws.read_with(self.cx, |ws, _| {
            let t = ws.tabs.iter().rev().find_map(|t| match t {
                Tab::Terminal(t) => Some(t.pane().view.clone()),
                _ => None,
            });
            t.expect("a terminal")
        })
    }

    /// The button of the note that the account has no terminal.
    fn press_open_files(&mut self) {
        self.until("the offer", |ui| ui.drawn("note-open-files"));
        let at = (self.cx.debug_bounds("note-open-files").expect("drawn")).center();
        self.cx.simulate_click(at, Modifiers::none());
        self.cx.run_until_parked();
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let start = Instant::now();
        loop {
            self.cx.run_until_parked();
            if done(self) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn drawn(&mut self, id: &'static str) -> bool {
        self.cx.debug_bounds(id).is_some()
    }

    /// Until `pane` asks for something, and the card has been there long enough to take keys.
    fn asks(&mut self, pane: &Entity<TerminalView>) {
        self.until("a question", |ui| {
            pane.read_with(ui.cx, |p, cx| p.needs_attention(cx)) && !ui.drawn("hk-once")
        });
        (self.cx.executor()).advance_clock(Duration::from_secs(2));
        self.cx.run_until_parked();
    }

    fn sign_in(&mut self, pane: &Entity<TerminalView>, server: &TestServer) {
        let user = "auth:password:alice:ok";
        let before = server.count(user);
        self.asks(pane);
        self.cx.simulate_input(PASS);
        self.cx.simulate_keystrokes("enter");
        self.until("signed in", |_| server.count(user) > before);
    }

    fn listed(&mut self, v: &Entity<CommanderView>) {
        let v = v.clone();
        self.until("the list", |ui| {
            v.read_with(ui.cx, |v, cx| {
                v.connection().read(cx).conn == Conn::Ready && !v.remote_names().is_empty()
            })
        });
    }
}

macro_rules! in_child {
    ($(#[$doc:meta])* $test:ident, $child:ident $(, $needs_none:literal)?) => {
        $(#[$doc])*
        #[test]
        fn $test() {
            // A child that finds none ends well, and nobody sees what it printed.
            let needs_none: &[&str] = &[$($needs_none)?];
            if needs_none.is_empty() && sftp_server().is_none() {
                eprintln!("SKIPPED, nothing was tested: no sftp-server on this machine");
            }
            in_profile_with(
                &format!("{HERE}{}", stringify!($child)),
                &[("SSH_AUTH_SOCK", "")],
            );
        }
    };
}

in_child!(
    /// The host's key and the password are asked for in the tab, then the files are there; the server is never asked for a
    /// PTY, a shell or a command.
    #[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
    a_files_only_session_opens_its_files,
    opens_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn opens_child(cx: &mut TestAppContext) {
    let Some(server) = files_account() else {
        return;
    };
    let mut ui = ui(cx);
    let e = ui.add(session(&server, true, None));
    ui.open(&e);
    let v = ui.files_tab(&e);
    ui.until("the question about the host's key", |ui| {
        ui.drawn("hk-once")
    });
    assert_eq!(server.count("auth:"), 0, "{:?}", server.events());
    let once = ui.cx.debug_bounds("hk-once").expect("drawn").center();
    (ui.cx.executor()).advance_clock(Duration::from_secs(2));
    ui.cx.simulate_click(once, Modifiers::none());
    let pane = ui.pane(&v);
    ui.sign_in(&pane, &server);
    ui.listed(&v);
    assert_eq!(asked_for_a_terminal(&server), Vec::<String>::new());
    assert!(!ui.drawn("cmd-carrier"), "the list is there instead");
    v.read_with(ui.cx, |v, _| {
        assert_eq!(v.title(), "reports");
        assert!(v.remote_names().iter().any(|n| n == "Cargo.toml"));
    });
    // The keyboard was in the pane, and is on the list now.
    let list = v.read_with(ui.cx, |v, cx| v.focus_handle(cx));
    assert!(ui.cx.update(|window, _| list.is_focused(window)));

    // One tab per session, and nobody signs in again.
    ui.open(&e);
    assert_eq!(ui.files_tab(&e), v);
    ui.ws.read_with(ui.cx, |ws, cx| {
        assert_eq!(ws.tabs.len(), 2, "Hosts and the files");
        assert!(ws.is_open(&e.id, cx) && ws.is_open_live(&e.id, cx));
    });
    assert_eq!(server.count("auth:password:alice:ok"), 1);

    // A transfer in it is named once, in the words for a connection of its own.
    ui.ws.update(ui.cx, |ws, cx| {
        let i = ws.ssh_files_tab_of(&e, cx).expect("the tab");
        assert!(!ws.close_asks(&[i], cx), "idle: closes at once");
        let files = v.read(cx).connection().clone();
        files.update(cx, |c, _| {
            let copy = vec![(1, "image.iso".into(), 1 << 30)];
            c.transfers
                .started(copy, true, myxterm_files::Mode::Copy, "/srv".into())
        });
        assert!(ws.close_asks(&[i], cx));
        let s = ws.close_sheet_text(&[i], cx);
        let said = format!("{} {}", s.body, s.tail);
        assert_eq!(said.matches("transfer").count(), 1, "named once: {s:?}");
        assert!(said.contains("stops part-way"), "{s:?}");
        assert!(ws.closing_work(&[i], None, cx).is_empty());
        files.update(cx, |c, _| c.transfers.active.clear());
    });

    // The tab goes, and its connection with it.
    let link = v.read_with(ui.cx, |v, cx| {
        v.connection().read(cx).link().cloned().expect("a link")
    });
    assert!(link.is_up());
    drop((v, pane));
    ui.ws.update_in(ui.cx, |ws, window, cx| {
        let i = ws.ssh_files_tab_of(&e, cx).expect("the tab");
        ws.request_close(vec![i], window, cx)
    });
    ui.until("the end", |_| !link.is_up());
    ui.ws
        .read_with(ui.cx, |ws, _| assert!(ws.ssh_files.is_empty()));
}

in_child!(
    /// "Open files only" of a normal session: this time only. Its tab isn't the session's.
    #[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
    files_only_for_once,
    once_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn once_child(cx: &mut TestAppContext) {
    let Some(server) = server(None) else { return };
    known(&server);
    let mut ui = ui(cx);
    let e = ui.add(session(&server, false, None));
    let id = e.id.clone();
    ui.ws
        .update_in(ui.cx, |ws, window, cx| ws.open_files_only(&id, window, cx));
    let v = ui.files_tab(&e);
    let pane = ui.pane(&v);
    ui.sign_in(&pane, &server);
    ui.listed(&v);
    assert_eq!(asked_for_a_terminal(&server), Vec::<String>::new());
    ui.ws.read_with(ui.cx, |ws, cx| {
        assert!(!ws.is_open(&e.id, cx) && !ws.is_open_live(&e.id, cx));
        assert!(ws.snapshot(true, cx).tabs.is_empty(), "not remembered");
        assert_eq!(ws.entry_by_id(&e.id), Some(&e), "the session is as it was");
    });

    // Opening the session is its terminal, on a connection of its own.
    ui.open(&e);
    let terminal = ui.terminal();
    ui.sign_in(&terminal, &server);
    ui.until("a shell", |_| server.count("shell") == 1);
    ui.ws.read_with(ui.cx, |ws, _| assert_eq!(ws.tabs.len(), 3));
}

in_child!(
    /// PROD guards files without a terminal as it guards a terminal: Reconnect takes two presses and the close asks. A
    /// session that becomes PROD guards at once.
    #[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
    prod_guards_a_files_only_tab,
    prod_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn prod_child(cx: &mut TestAppContext) {
    let Some(server) = files_account() else {
        return;
    };
    known(&server);
    let mut ui = ui(cx);
    let e = ui.add(session(&server, true, None));
    ui.open(&e);
    let v = ui.files_tab(&e);
    let pane = ui.pane(&v);
    ui.sign_in(&pane, &server);
    ui.listed(&v);
    assert!(!v.read_with(ui.cx, |v, cx| v.asks_on_close(cx)));

    // Marked PROD while it is open.
    let mut prod = e.clone();
    prod.environment = Some("prod".into());
    ui.ws.update(ui.cx, |ws, cx| {
        ws.store
            .as_mut()
            .expect("store")
            .update(prod.clone())
            .expect("saved");
        ws.sync_ssh_files(cx);
    });
    ui.cx.run_until_parked();
    v.read_with(ui.cx, |v, cx| {
        assert_eq!(v.environment().as_deref(), Some("prod"));
        assert!(v.is_prod() && v.asks_on_close(cx));
    });
    assert!(pane.read_with(ui.cx, |p, _| p.link().prod()));

    // The connection ends on the server's side: the pane with its Reconnect is in place of the list.
    let link = v.read_with(ui.cx, |v, cx| {
        v.connection().read(cx).link().cloned().expect("a link")
    });
    let port = server.port();
    drop(server);
    ui.until("the end", |ui| {
        !link.is_up() && pane.read_with(ui.cx, |p, _| p.exited())
    });
    ui.cx.run_until_parked();
    assert!(ui.drawn("cmd-carrier"));
    let again = TestServer::start(
        3,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(PASS.into()),
            port: Some(port),
            ..Default::default()
        },
    );
    ui.open(&prod);
    std::thread::sleep(Duration::from_millis(300));
    ui.cx.run_until_parked();
    assert!(
        again.events().is_empty(),
        "armed only: {:?}",
        again.events()
    );
    assert!(
        (ui.ws.read_with(ui.cx, |ws, _| ws.banner.clone()))
            .is_some_and(|b| b.contains("is PROD: open it again"))
    );
    ui.open(&prod);
    ui.until("asked for the password again", |ui| {
        ui.drawn("auth-card") && !pane.read_with(ui.cx, |p, _| p.exited())
    });
    assert_eq!(ui.files_tab(&prod), v, "in the same tab");
    assert_eq!(asked_for_a_terminal(&again), Vec::<String>::new());
}

in_child!(
    /// Reconnected, the files are on the new connection.
    #[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
    a_files_only_tab_reconnects_in_place,
    reconnects_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn reconnects_child(cx: &mut TestAppContext) {
    let Some(server) = files_account() else {
        return;
    };
    known(&server);
    let mut ui = ui(cx);
    let e = ui.add(session(&server, true, None));
    ui.open(&e);
    let v = ui.files_tab(&e);
    let pane = ui.pane(&v);
    ui.sign_in(&pane, &server);
    ui.listed(&v);
    pane.update(ui.cx, |p, cx| p.disconnect(cx));
    ui.until("the end", |ui| pane.read_with(ui.cx, |p, _| p.exited()));
    assert!(ui.drawn("cmd-carrier"));
    ui.open(&e);
    ui.sign_in(&pane, &server);
    ui.listed(&v);
    assert_eq!(server.count("auth:password:alice:ok"), 2);
    assert_eq!(asked_for_a_terminal(&server), Vec::<String>::new());
    assert!(!ui.drawn("cmd-carrier"));
}

in_child!(
    /// No SFTP on the server: single files by path, in the same place, and still no terminal.
    without_sftp_it_offers_single_files,
    scp_child,
    "needs no sftp-server"
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn scp_child(cx: &mut TestAppContext) {
    let server = TestServer::start(
        3,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(PASS.into()),
            exec_shell: true,
            ..Default::default()
        },
    );
    known(&server);
    let mut ui = ui(cx);
    let e = ui.add(session(&server, true, None));
    ui.open(&e);
    let v = ui.files_tab(&e);
    let pane = ui.pane(&v);
    ui.sign_in(&pane, &server);
    ui.until("SCP", |ui| {
        v.read_with(ui.cx, |v, cx| {
            matches!(v.connection().read(cx).conn, Conn::Scp(_))
        })
    });
    ui.cx.run_until_parked();
    assert!(ui.drawn("cmd-carrier"));
    // The keyboard went to the path.
    let path = v.read_with(ui.cx, |v, cx| v.focus_handle(cx));
    assert!(ui.cx.update(|window, _| path.is_focused(window)));
    assert_eq!((server.count("pty:"), server.count("shell")), (0, 0));
}

in_child!(
    /// "Open all" and a restored workspace leave it waiting for its own Connect, like an FTP session.
    #[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
    opened_with_others_it_waits,
    waits_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn waits_child(cx: &mut TestAppContext) {
    let Some(server) = files_account() else {
        return;
    };
    let mut ui = ui(cx);
    let e = ui.add(session(&server, true, None));
    let ids = [e.id.clone()];
    ui.ws
        .update_in(ui.cx, |ws, window, cx| ws.open_many(&ids, window, cx));
    ui.cx.run_until_parked();
    ui.ws.read_with(ui.cx, |ws, _| {
        let Some(Tab::Cold(t)) = ws.tabs.get(1) else {
            panic!("a tab that waits")
        };
        assert_eq!(ws.cold_exclusion(t), Some(crate::cold::Exclusion::Files));
    });
    assert!(server.events().is_empty(), "{:?}", server.events());
    // It has no place in a split, whatever a saved workspace says.
    ui.ws.update_in(ui.cx, |ws, window, cx| {
        assert!(ws.entry_pane(&e, window, cx).is_err())
    });
}

in_child!(
    /// BUG-313: a terminal tab of an account without a terminal says so and opens nothing by itself; its button opens the
    /// files of the same account.
    #[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
    an_account_without_a_terminal_opens_its_files_from_the_note,
    note_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn note_child(cx: &mut TestAppContext) {
    let Some(server) = files_account() else {
        return;
    };
    known(&server);
    let mut ui = ui(cx);
    let e = ui.add(session(&server, false, None));
    ui.open(&e);
    let terminal = ui.terminal();
    ui.sign_in(&terminal, &server);
    ui.until("the end", |ui| terminal.read_with(ui.cx, |p, _| p.exited()));
    ui.until("the offer", |ui| ui.drawn("note-open-files"));
    ui.ws.read_with(ui.cx, |ws, _| {
        assert_eq!(ws.tabs.len(), 2, "Hosts and the terminal")
    });
    ui.press_open_files();
    let v = ui.files_tab(&e);
    let pane = ui.pane(&v);
    ui.sign_in(&pane, &server);
    ui.listed(&v);
    assert_eq!(server.count("shell"), 1, "the terminal tab's own");
    // The session leads elsewhere now: the note is about the account it was.
    ui.ws.update_in(ui.cx, |ws, window, cx| {
        let i = ws.ssh_files_tab_of(&e, cx).expect("the tab");
        ws.request_close(vec![i], window, cx);
        let mut moved = e.clone();
        moved.host = "192.0.2.9".into();
        (ws.store.as_mut().expect("store").update(moved)).expect("saved");
        ws.open_files_of(&terminal, window, cx);
        assert!(ws.ssh_files.is_empty());
        assert!((ws.banner.as_deref()).is_some_and(|b| b.contains("somewhere else")));
    });
}

in_child!(
    /// The same for a typed address: the files of that address, for its user, and no session is made.
    #[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
    a_typed_address_without_a_terminal_opens_its_files,
    typed_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn typed_child(cx: &mut TestAppContext) {
    let Some(server) = files_account() else {
        return;
    };
    known(&server);
    let mut ui = ui(cx);
    let target = target_of(&session(&server, false, None)).expect("a target");
    ui.ws.update_in(ui.cx, |ws, window, cx| {
        ws.open_quick(target, false, window, cx)
    });
    let terminal = ui.terminal();
    ui.sign_in(&terminal, &server);
    ui.press_open_files();
    let v = ui.ws.read_with(ui.cx, |ws, _| {
        let v = ws.tabs.iter().find_map(|t| match t {
            Tab::Commander(v) => Some(v.clone()),
            _ => None,
        });
        v.expect("the files")
    });
    let pane = ui.pane(&v);
    ui.sign_in(&pane, &server);
    ui.listed(&v);
    ui.ws.read_with(ui.cx, |ws, cx| {
        assert!(ws.saved_entries().is_empty());
        assert_eq!(ws.tabs.len(), 3);
        assert_eq!(ws.snapshot(true, cx).tabs.len(), 1, "the terminal only");
    });
}

in_child!(
    /// Review R1 B1: a session edited to lead elsewhere isn't open in the tab that shows its old host's files. Opening it
    /// (Enter, a double-click, the palette) signs in at the new place, in a tab of its own.
    #[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
    an_edited_session_never_opens_its_old_hosts_files,
    moved_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn moved_child(cx: &mut TestAppContext) {
    let (Some(a), Some(b)) = (files_account(), files_account()) else {
        return;
    };
    known(&a);
    known(&b);
    let mut ui = ui(cx);
    let e = ui.add(session(&a, true, None));
    ui.open(&e);
    let old = ui.files_tab(&e);
    let pane = ui.pane(&old);
    ui.sign_in(&pane, &a);
    ui.listed(&old);

    let moved = ui.moved(&e, &b);
    ui.not_its_tab(&old, &moved);
    ui.open(&moved);
    let new = ui.files_tab(&moved);
    assert_ne!(new, old);
    let pane = ui.pane(&new);
    ui.sign_in(&pane, &b);
    ui.listed(&new);
    assert_eq!(a.count("auth:password:alice:ok"), 1);
    ui.ws.read_with(ui.cx, |ws, cx| {
        assert_eq!(ws.tabs.len(), 3, "Hosts and both");
        assert_eq!(new.read(cx).title(), "elsewhere");
        assert!(ws.is_open(&e.id, cx) && ws.is_open_live(&e.id, cx));
    });
    // From now on that one is the session's, and the old one again once the session leads back there.
    ui.open(&moved);
    assert_eq!(ui.files_tab(&moved), new);
    ui.save(&e);
    assert_eq!(ui.files_tab(&e), old);
    ui.open(&e);
    ui.ws.read_with(ui.cx, |ws, _| {
        assert_eq!(ws.tabs.len(), 3);
        assert!(matches!(&ws.tabs[ws.active_of(MAIN_STRIP)], Tab::Commander(v) if *v == old));
    });
}

in_child!(
    /// Review R2 S1: the files of a PROD host stay PROD when their session is edited to lead to a host that isn't. A
    /// session that becomes PROD guards at once wherever it leads, and an edit at the same place counts both ways.
    #[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
    a_moved_session_never_takes_prod_off_its_old_hosts_files,
    moved_prod_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn moved_prod_child(cx: &mut TestAppContext) {
    let (Some(a), Some(b)) = (files_account(), files_account()) else {
        return;
    };
    known(&a);
    known(&b);
    let mut ui = ui(cx);
    let e = ui.add(session(&a, true, Some("prod")));
    ui.open(&e);
    let old = ui.files_tab(&e);
    let pane = ui.pane(&old);
    ui.sign_in(&pane, &a);
    ui.listed(&old);
    let is = |ui: &mut Ui, v: &Entity<CommanderView>, prod: bool, when: &str| {
        let pane = ui.pane(v);
        v.read_with(ui.cx, |v, cx| {
            assert_eq!(v.is_prod(), prod, "{when}");
            assert_eq!(v.asks_on_close(cx), prod, "{when}: the close question");
            assert_eq!(v.connection().read(cx).is_prod(), prod, "{when}: deletes");
            assert_eq!(pane.read(cx).link().prod(), prod, "{when}: Reconnect");
        });
        let env = ui
            .ws
            .read_with(ui.cx, |ws, cx| ws.tab_env(&Tab::Commander(v.clone()), cx));
        assert_eq!(env.as_deref() == Some("prod"), prod, "{when}: the strip");
    };
    is(&mut ui, &old, true, "PROD");
    let lab = |e: &Entry| Entry {
        environment: Some("lab".into()),
        ..e.clone()
    };
    ui.save(&lab(&e));
    is(&mut ui, &old, false, "the same host, now lab");
    ui.save(&e);
    is(&mut ui, &old, true, "and back");

    let moved = ui.moved(&lab(&e), &b);
    is(&mut ui, &old, true, "the session leads elsewhere");
    ui.not_its_tab(&old, &moved);
    ui.open(&moved);
    let new = ui.files_tab(&moved);
    let pane = ui.pane(&new);
    ui.sign_in(&pane, &b);
    ui.listed(&new);
    is(&mut ui, &new, false, "the new host's files");
    ui.save(&e);
    is(&mut ui, &new, true, "a session that becomes PROD");
    ui.save(&lab(&e));
    is(&mut ui, &old, false, "leads there again, and is lab");
}

in_child!(
    /// The same for "Open files only" of a session that opens a terminal.
    #[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
    open_files_only_never_shows_the_old_hosts_files,
    moved_once_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn moved_once_child(cx: &mut TestAppContext) {
    let (Some(a), Some(b)) = (server(None), server(None)) else {
        return;
    };
    known(&a);
    known(&b);
    let mut ui = ui(cx);
    let e = ui.add(session(&a, false, None));
    let once = |ui: &mut Ui| {
        ui.ws.update_in(ui.cx, |ws, window, cx| {
            ws.open_files_only(&e.id, window, cx)
        });
        ui.cx.run_until_parked();
    };
    once(&mut ui);
    let old = ui.files_tab(&e);
    let pane = ui.pane(&old);
    ui.sign_in(&pane, &a);
    ui.listed(&old);

    let moved = ui.moved(&e, &b);
    ui.not_its_tab(&old, &moved);
    once(&mut ui);
    let new = ui.files_tab(&moved);
    assert_ne!(new, old);
    let pane = ui.pane(&new);
    ui.sign_in(&pane, &b);
    ui.listed(&new);
    assert_eq!(a.count("auth:password:alice:ok"), 1);
    once(&mut ui);
    assert_eq!(ui.files_tab(&moved), new);
    ui.ws.read_with(ui.cx, |ws, _| assert_eq!(ws.tabs.len(), 3));
}

in_child!(
    /// The same for "Open files" in a terminal tab whose account has no terminal (BUG-313).
    #[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
    the_notes_button_never_shows_the_old_hosts_files,
    moved_note_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn moved_note_child(cx: &mut TestAppContext) {
    let (Some(a), Some(b)) = (files_account(), files_account()) else {
        return;
    };
    known(&a);
    known(&b);
    let mut ui = ui(cx);
    let e = ui.add(session(&a, false, None));
    ui.open(&e);
    let terminal = ui.terminal();
    ui.sign_in(&terminal, &a);
    ui.press_open_files();
    let old = ui.files_tab(&e);
    let pane = ui.pane(&old);
    ui.sign_in(&pane, &a);
    ui.listed(&old);

    let moved = ui.moved(&e, &b);
    ui.open(&moved);
    let second = ui.terminal();
    assert_ne!(second, terminal);
    ui.sign_in(&second, &b);
    ui.press_open_files();
    let new = ui.files_tab(&moved);
    assert_ne!(new, old);
    let pane = ui.pane(&new);
    ui.sign_in(&pane, &b);
    ui.listed(&new);
    assert_eq!(a.count("auth:password:alice:ok"), 2, "the first two tabs");
    assert_eq!(b.count("auth:password:alice:ok"), 2);
}

in_child!(
    /// Review R1 S3: a question that comes while the files are listed is there to be answered, and the list comes back.
    #[cfg_attr(windows, ignore = "not verified on Windows: no sftp-server there")]
    a_later_question_takes_the_lists_place,
    asks_later_child
);

#[gpui::test]
#[ignore = "runs in a throw-away profile"]
fn asks_later_child(cx: &mut TestAppContext) {
    let Some(server) = files_account() else {
        return;
    };
    known(&server);
    let mut ui = ui(cx);
    let e = ui.add(session(&server, true, None));
    ui.open(&e);
    let v = ui.files_tab(&e);
    let pane = ui.pane(&v);
    ui.sign_in(&pane, &server);
    ui.listed(&v);
    assert!(!ui.drawn("cmd-carrier"));

    let hop = myxterm_ssh::HopLabel {
        index: 0,
        count: 1,
        host: "127.0.0.1".into(),
        port: server.port(),
        user: "alice".into(),
    };
    let (card, mut answer) = myxterm_sshterm::Card::for_test(
        myxterm_sshterm::Ask::SystemPassword { hop },
        None,
        myxterm_sshterm::RememberOffer::None,
    );
    pane.update(ui.cx, |p, cx| p.ask_for_test(card, cx));
    ui.cx.run_until_parked();
    assert!(ui.drawn("cmd-carrier") && ui.drawn("auth-card"));
    // The keyboard was on the list, so it is on the card, and the answer gets where it is waited for.
    ui.asks(&pane);
    ui.cx.simulate_input("later");
    ui.cx.simulate_keystrokes("enter");
    ui.cx.run_until_parked();
    assert!(matches!(
        answer.try_recv(),
        Ok(myxterm_sshterm::Reply::Answer(_))
    ));
    assert!(!ui.drawn("cmd-carrier"), "the list again");
    let list = v.read_with(ui.cx, |v, cx| v.focus_handle(cx));
    assert!(ui.cx.update(|window, _| list.is_focused(window)));
    assert_eq!(server.count("auth:password:alice:ok"), 1);
}
