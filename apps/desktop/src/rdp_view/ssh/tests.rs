//! A tab whose way goes through a saved SSH session: what is kept for whom, who carries it, and how it ends.

use super::super::pane_ui_tests::{connected, sent};
use super::*;
use gpui::{TestAppContext, VisualTestContext};
use myxterm_sessions::Engine;

type Tab = Entity<RdpView>;

fn gate(host: &str, engine: Option<Engine>) -> Entry {
    let mut v = Entry {
        id: "s-gate".into(),
        name: "gate".into(),
        host: host.into(),
        user: Some("nobody".into()),
        ..Entry::default()
    };
    v.ssh.engine = engine;
    v
}

/// The sign-in card of a saved session that goes through `via`.
fn card(via: Option<Entry>, cx: &mut TestAppContext) -> (Tab, Entry, &mut VisualTestContext) {
    let (tab, _, cx) = connected(cx);
    let entry = cx.update(|_, cx| {
        let mut e = tab.read(cx).entry.clone();
        e.user = Some("me".into());
        e.desktop.tunnel_via = Some("s-gate".into());
        e
    });
    view(&tab, cx, |v, _| v.phase = Phase::Card);
    edit(&tab, &entry, via, cx);
    (tab, entry, cx)
}

fn edit(tab: &Tab, entry: &Entry, via: Option<Entry>, cx: &mut VisualTestContext) {
    view(tab, cx, |v, cx| {
        v.set_way(entry, via, Vec::new(), cx);
        v.set_entry(entry, cx);
    });
}

fn view<R>(
    tab: &Tab,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&mut RdpView, &mut Context<RdpView>) -> R,
) -> R {
    let r = cx.update(|_, cx| {
        tab.update(cx, |v, cx| {
            cx.notify();
            f(v, cx)
        })
    });
    cx.run_until_parked();
    r
}

/// The strip names both; a certificate, a record and an agreement about folders are the pair's.
#[gpui::test]
fn a_computer_behind_ssh_is_another_computer(cx: &mut TestAppContext) {
    let (tab, mut entry, cx) = card(Some(gate("Gate.example.test", None)), cx);
    let known = |cx: &mut VisualTestContext| {
        view(&tab, cx, |v, _| (v.record_host(), v.address(), v.ssh.key()))
    };
    let (record, shown, key) = known(cx);
    assert_eq!(record, "ssh:gate.example.test:22>192.0.2.10");
    assert_eq!(shown, "Gate.example.test \u{203a} 192.0.2.10:3389");
    assert_eq!(key.as_deref(), Some("ssh:gate.example.test:22"));

    let mut other = gate("gate.example.test", None);
    other.port = Some(2222);
    view(&tab, cx, |v, cx| {
        v.password.update(cx, |p, cx| p.set_for_test("typed", cx))
    });
    edit(&tab, &entry, Some(other), cx);
    let (record, shown, _) = known(cx);
    assert_eq!(record, "ssh:gate.example.test:2222>192.0.2.10");
    assert!(
        shown.starts_with("gate.example.test:2222 \u{203a} "),
        "{shown}"
    );
    assert!(
        view(&tab, cx, |v, cx| v.password.read(cx).is_empty()),
        "what was typed for the computer behind one server isn't kept for another's"
    );

    // The same address behind other jump hosts, or behind a proxy, is another computer.
    let mut places = vec![key];
    let mut via = gate("gate.example.test", None);
    for (jump, proxy) in [
        (Some("hop-a.example.test"), false),
        (Some("hop-b.example.test"), false),
        (None, true),
    ] {
        via.jump = jump.map(Into::into);
        via.ssh.proxy = proxy.then(|| myxterm_sessions::Proxy {
            kind: myxterm_sessions::ProxyKind::Socks5,
            host: "proxy.example.test".into(),
            port: 1080,
            username: None,
            credential: None,
        });
        edit(&tab, &entry, Some(via.clone()), cx);
        view(&tab, cx, |v, _| {
            assert!(v.ssh.shown().is_some_and(|s| !s.contains('|')));
            assert!(!places.contains(&v.ssh.key()));
            places.push(v.ssh.key());
            assert_ne!(v.pin_place(Whose::Computer).0, myxterm_rdp::PIN_SCOPE);
        });
    }

    // Gone: never the names a direct connection has.
    edit(&tab, &entry, None, cx);
    assert_eq!(known(cx).0, "ssh:gone:0>192.0.2.10");
    entry.desktop.tunnel_via = None;
    edit(&tab, &entry, None, cx);
    assert_eq!(
        known(cx),
        ("192.0.2.10".into(), "192.0.2.10:3389".into(), None)
    );
}

/// A running connection keeps its way, and PROD that came with it, until it ends.
#[gpui::test]
fn an_edited_way_waits_for_the_end(cx: &mut TestAppContext) {
    let (tab, mut entry, cx) = card(Some(gate("gate.example.test", None)), cx);
    entry.environment = Some("prod".into());
    edit(&tab, &entry, Some(gate("gate.example.test", None)), cx);
    view(&tab, cx, |v, _| v.phase = Phase::Connected);
    entry.environment = None;
    let other = gate("other.example.test", None);
    edit(&tab, &entry, Some(other.clone()), cx);
    view(&tab, cx, |v, _| {
        assert_eq!(v.ssh.shown().as_deref(), Some("gate.example.test"));
        assert!(v.is_prod());
        assert!(!v.goes_through(Some(&other)));
        v.phase = Phase::Card;
    });
    view(&tab, cx, |v, cx| {
        v.settle_edit(cx);
        assert_eq!(v.ssh.shown().as_deref(), Some("other.example.test"));
        assert!(v.goes_through(Some(&other)));
        assert!(!v.is_prod());
    });
}

/// Without the SSH server the same address may be another computer: the saved password waits for a tick there as well.
#[gpui::test]
fn a_saved_password_doesnt_follow_from_ssh_to_direct(cx: &mut TestAppContext) {
    let (tab, mut entry, cx) = card(Some(gate("gate.example.test", None)), cx);
    let state = |cx: &mut VisualTestContext| {
        view(&tab, cx, |v, _| (v.use_credential, v.credential_new_place))
    };
    // As after a sign-in through that server. Other tests in this process sign in to the usual address.
    view(&tab, cx, |v, _| {
        v.host = "192.0.2.77".into();
        v.credential = Some(("c-1".into(), "lab".into(), None));
        (v.use_credential, v.credential_new_place) = (true, false);
    });
    entry.desktop.tunnel_via = None;
    view(&tab, cx, |v, cx| v.set_way(&entry, None, Vec::new(), cx));
    assert_eq!(state(cx), (false, true));
    // Ticked by the person: the next look at the session doesn't take that back.
    view(&tab, cx, |v, cx| {
        (v.use_credential, v.credential_new_place) = (true, false);
        v.set_way(&entry, None, Vec::new(), cx);
    });
    assert_eq!(state(cx), (true, false));
}

/// Review REMOTE_DESKTOPS_CODE_R2: the same where the session was edited while no tab was open.
#[gpui::test]
fn a_computer_known_behind_ssh_only_is_a_new_place_without_it(cx: &mut TestAppContext) {
    let (_, mut entry, cx) = card(None, cx);
    entry.host = "192.0.2.78".into();
    let new = |e: &Entry, cx: &mut VisualTestContext| cx.update(|_, _| known_behind_ssh_only(e));
    let known = |host: &str| {
        let mut h = host_security().expect("a record for the tests");
        h.record_nla(host, RDP_PORT).expect("written");
    };
    known("ssh:gate.example.test:22>192.0.2.78");
    assert!(!new(&entry, cx), "through SSH the pair counts");
    entry.desktop.tunnel_via = None;
    assert!(new(&entry, cx));
    known("192.0.2.78");
    assert!(!new(&entry, cx), "signed in to directly since");
}

/// Nothing starts through a session that is gone or isn't SSH, and never two ways at once.
#[gpui::test]
fn a_way_that_cant_be_used_starts_nothing(cx: &mut TestAppContext) {
    let (tab, mut entry, cx) = card(None, cx);
    let refused = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| tab.update(cx, |v, cx| v.connect(window, cx)));
        cx.run_until_parked();
        view(&tab, cx, |v, _| {
            assert!(matches!(v.phase, Phase::Card) && v.client.is_none());
            v.card_error.clone().unwrap_or_default()
        })
    };
    assert!(refused(cx).contains("no longer exists"));
    let mut rdp = gate("gate.example.test", None);
    rdp.kind = myxterm_sessions::Kind::Rdp;
    edit(&tab, &entry, Some(rdp), cx);
    assert!(refused(cx).contains("is not an SSH session"));
    entry.desktop.gateway = Some(myxterm_sessions::RdpGateway {
        host: "gw.example.test".into(),
        ..Default::default()
    });
    edit(&tab, &entry, Some(gate("gate.example.test", None)), cx);
    assert!(refused(cx).contains("Choose one way"));
    assert!(sent(&tab, cx).is_empty());
}

#[cfg(unix)]
mod programs {
    use super::*;
    use crate::workspace::hosts_ui_tests::in_profile;
    use std::path::Path;
    use std::time::Duration;

    const CHILD: &str = "rdp_view::ssh::tests::";

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// Connects with stand-ins for ssh and the engine; what the tab said at the end, and what it started.
    fn run(tab: &Tab, ssh: &str, cx: &mut VisualTestContext) -> (String, Vec<String>) {
        let dir = std::env::temp_dir().join(format!(
            "myxterm-rdp-ssh-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let program = script(&dir, "ssh", ssh);
        // Says nothing and stays, like an engine that waits for the computer.
        let engine = script(&dir, "engine", "exec sleep 30");
        view(tab, cx, |v, cx| {
            v.ssh.program_for_test = Some(program);
            v.ssh.engine_for_test = Some(engine);
            v.password.update(cx, |p, cx| p.set_for_test("pw", cx));
        });
        cx.update(|window, cx| tab.update(cx, |v, cx| v.connect(window, cx)));
        for _ in 0..1000 {
            view(tab, cx, |v, cx| v.pump(cx));
            if view(tab, cx, |v, _| !matches!(v.phase, Phase::Connecting(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let end = view(tab, cx, |v, _| {
            assert!(v.client.is_none() && v.ssh.tunnel.is_none() && v.ssh.sign_in.is_none());
            match &v.phase {
                Phase::Ended { summary, text, .. } => {
                    summary.clone().unwrap_or_else(|| text.clone())
                }
                _ => v.card_error.clone().expect("an end"),
            }
        });
        let _ = std::fs::remove_dir_all(&dir);
        (end, sent(tab, cx))
    }

    /// The person signs in to the SSH server in the desktop's own tab; the helper starts when the way is open, and
    /// Disconnect ends both.
    #[test]
    fn the_ssh_password_is_asked_in_this_tab() {
        in_profile(&format!(
            "{CHILD}programs::the_ssh_password_is_asked_in_this_tab_child"
        ));
    }

    #[gpui::test]
    #[ignore = "run in a throw-away profile by the test of the same name"]
    fn the_ssh_password_is_asked_in_this_tab_child(cx: &mut TestAppContext) {
        use crate::workspace::ssh_test_server::{ServerOpts, TestServer};
        use std::io::Read;
        cx.executor().allow_parking();
        let server = TestServer::start(
            3,
            ServerOpts {
                methods: vec![russh::MethodKind::Password],
                password: Some("pw-for-tests".into()),
                ..Default::default()
            },
        );
        let known = crate::keys_view::known_hosts_path().expect("a home");
        std::fs::create_dir_all(known.parent().unwrap()).unwrap();
        let key = server.host_key.to_openssh();
        std::fs::write(known, format!("[127.0.0.1]:{} {key}\n", server.port())).unwrap();
        let computer = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        computer.set_nonblocking(true).unwrap();
        let port = computer.local_addr().unwrap().port();

        let mut via = gate("127.0.0.1", Some(Engine::Builtin));
        (via.user, via.port) = (Some("alice".into()), Some(server.port()));
        let (tab, mut entry, cx) = card(Some(via.clone()), cx);
        (entry.host, entry.port) = ("127.0.0.1".into(), Some(port));
        edit(&tab, &entry, Some(via), cx);
        let dir = std::env::temp_dir().join(format!("myxterm-rdp-in-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = script(&dir, "engine", "exec sleep 30");
        view(&tab, cx, |v, cx| {
            v.ssh.engine_for_test = Some(engine);
            v.password.update(cx, |p, cx| p.set_for_test("pw", cx));
        });
        cx.update(|window, cx| {
            tab.update(cx, |v, cx| {
                v.connect(window, cx);
                window.focus(&v.focus, cx);
            })
        });
        let until = |what: &str,
                     cx: &mut VisualTestContext,
                     done: &mut dyn FnMut(&mut VisualTestContext) -> bool| {
            for _ in 0..1000 {
                cx.run_until_parked();
                if done(cx) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("{what}: {:?}", server.events());
        };
        until("a question", cx, &mut |cx| {
            view(&tab, cx, |v, cx| v.ssh.asks(cx))
        });
        assert!(sent(&tab, cx).is_empty(), "the helper waits for the answer");
        assert_eq!(server.count("direct-tcpip"), 0);
        // Long enough on screen to take keys.
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        cx.simulate_input("pw-for-tests");
        cx.simulate_keystrokes("enter");
        until("the helper", cx, &mut |cx| {
            view(&tab, cx, |v, _| !v.sent_for_test.is_empty())
        });
        assert_eq!(sent(&tab, cx), ["Relayed(\"\", 0, 127.0.0.1)"]);
        assert_eq!(server.count("auth:password:alice:ok"), 1);
        assert_eq!(server.count(&format!("direct-tcpip:127.0.0.1:{port}")), 1);
        let (mut behind, _) = computer.accept().expect("the SSH server dialled it");

        view(&tab, cx, |v, cx| v.cancel(cx));
        behind.set_nonblocking(false).unwrap();
        behind
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        assert_eq!(behind.read(&mut [0; 8]).expect("it ends"), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_prod_desktops_ssh_server_is_never_trusted_by_enter() {
        in_profile(&format!(
            "{CHILD}programs::a_prod_desktops_ssh_server_is_never_trusted_by_enter_child"
        ));
    }

    /// Review REMOTE_DESKTOPS_CODE_R1 M2: the SSH session is an ordinary one, the desktop behind it is PROD: the card with
    /// the server's new key says PROD. Enter trusts nothing in either case.
    #[gpui::test]
    #[ignore = "run in a throw-away profile by the test of the same name"]
    fn a_prod_desktops_ssh_server_is_never_trusted_by_enter_child(cx: &mut TestAppContext) {
        use crate::workspace::ssh_test_server::{ServerOpts, TestServer};
        cx.executor().allow_parking();
        cx.update(|cx| {
            cx.set_global(crate::host_key_rule::HostKeyRule::new(Some(&[]), false));
        });
        let known = crate::keys_view::known_hosts_path().expect("a home");
        let dir = std::env::temp_dir().join(format!("myxterm-rdp-prod-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Never started: the way to it isn't open.
        let engine = script(&dir, "engine", "exec sleep 30");
        for prod in [true, false] {
            let server = TestServer::start(3, ServerOpts::default());
            let mut via = gate("127.0.0.1", Some(Engine::Builtin));
            (via.user, via.port) = (Some("alice".into()), Some(server.port()));
            let (tab, _, cx) = card(Some(via), cx);
            cx.update(|window, cx| {
                window.activate_window();
                tab.update(cx, |v, cx| {
                    v.prod = prod;
                    v.ssh.engine_for_test = Some(engine.clone());
                    v.password.update(cx, |p, cx| p.set_for_test("pw", cx));
                    v.connect(window, cx);
                    if prod {
                        v.connect(window, cx);
                    }
                    window.focus(&v.focus, cx);
                })
            });
            let mut asks = false;
            for _ in 0..1000 {
                cx.run_until_parked();
                asks = view(&tab, cx, |v, cx| v.ssh.asks(cx));
                if asks {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(asks, "prod {prod}: {:?}", server.events());
            cx.executor().advance_clock(Duration::from_secs(2));
            cx.run_until_parked();
            cx.simulate_keystrokes("enter");
            // The write would be on another thread.
            for _ in 0..50 {
                cx.run_until_parked();
                std::thread::sleep(Duration::from_millis(10));
            }
            let trusted = std::fs::read_to_string(&known)
                .is_ok_and(|t| t.contains(&format!("]:{} ", server.port())));
            assert!(
                !trusted,
                "prod {prod}: a card in a desktop's tab has no default"
            );
            let marked = cx.debug_bounds("auth-card-prod").is_some();
            assert_eq!(marked, prod, "the desktop's PROD is on the card");
            view(&tab, cx, |v, cx| v.cancel(cx));
        }
    }

    #[gpui::test]
    fn ssh_that_cant_sign_in_is_said_or_followed_by_our_own(cx: &mut TestAppContext) {
        let _ = cx;
        in_profile(&format!(
            "{CHILD}programs::ssh_that_cant_sign_in_is_said_or_followed_by_our_own_child"
        ));
    }

    /// The helper never learns the address, only the name its certificate must carry. The system's ssh asks nothing: where
    /// nobody chose it, MyXterm's own sign-in goes on, but never past a changed key.
    #[gpui::test]
    #[ignore = "run in a throw-away profile by the test of the same name"]
    fn ssh_that_cant_sign_in_is_said_or_followed_by_our_own_child(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let gate = |engine| {
            let mut v = gate("127.0.0.1", engine);
            v.port = Some(port);
            v
        };
        let unknown = "echo 'Host key verification failed.' >&2; exit 255";
        let changed = "printf '%s\\n' '@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @' 'Host key verification failed.' >&2; exit 255";
        let relayed = ["Relayed(\"\", 0, 192.0.2.10)".to_string()];

        let (tab, entry, cx) = card(Some(gate(Some(Engine::Builtin))), cx);
        let (end, started) = run(&tab, "exit 1", cx);
        assert!(end.contains("refused the connection"), "{end}");
        assert!(
            started.is_empty(),
            "the helper waits for the way: {started:?}"
        );
        if crate::edition::STORE {
            return;
        }

        edit(&tab, &entry, Some(gate(Some(Engine::System))), cx);
        let (end, started) = run(&tab, unknown, cx);
        assert!(end.contains("isn't saved yet"), "{end}");
        assert_eq!(started, relayed);

        edit(&tab, &entry, Some(gate(None)), cx);
        // What ~/.ssh/config makes of the session's host (review M1).
        let config = |host: &str| {
            format!(
                "if [ \"$1\" = -G ]; then printf 'user nobody\\nhostname {host}\\nport {port}\\n'; exit 0; fi\n{unknown}"
            )
        };
        let (end, started) = run(&tab, &config("127.0.0.1"), cx);
        assert!(
            end.contains("refused the connection"),
            "our own went on: {end}"
        );
        assert_eq!(started, relayed);
        let (end, _) = run(&tab, &config("10.8.0.5"), cx);
        assert!(
            end.contains(&format!("nobody@10.8.0.5:{port}")) && end.contains("Nothing was sent"),
            "{end}"
        );
        let (end, _) = run(&tab, unknown, cx);
        assert!(end.contains("didn't say where"), "{end}");

        let (end, started) = run(&tab, changed, cx);
        assert!(end.contains("different host key"), "{end}");
        assert_eq!(started, relayed);
    }
}
