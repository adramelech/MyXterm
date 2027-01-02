//! "Remember RDP passwords" (issue #539), with a throw-away profile and credentials in memory.

use super::hosts_ui_tests::{in_profile_with, open};
use super::*;
use gpui::{TestAppContext, VisualTestContext};

/// Credentials in memory, and a file of trusted certificates in the throw-away profile.
const WITH_PINS: &[(&str, &str)] = &[("MYXTERM_DEMO", "1"), ("MYXTERM_TEST_PINS", "1")];

fn pins() -> myxterm_tlstrust::pins::PinStore {
    let file = crate::rdp_view::pins_path().expect("a pin file");
    myxterm_tlstrust::pins::PinStore::open(&file).expect("pins")
}

/// The computer's certificate is trusted already.
fn trust(host: &str, port: u16) {
    let new = pins().insert_new(
        myxterm_rdp::PIN_SCOPE,
        host,
        port,
        myxterm_tlstrust::CertPin([7; 32]),
    );
    assert!(new.expect("a pin"));
}

#[test]
fn the_box_starts_as_the_setting_says() {
    in_profile_with(
        "workspace::rdp_remember_tests::the_box",
        &[("MYXTERM_DEMO", "1")],
    );
}

/// Off by default; on, the box starts ticked for a saved session, never for PROD, and the person's answer stays.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by the_box_starts_as_the_setting_says"]
fn the_box(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    cx.update(|window, _| window.activate_window());
    let add = |cx: &mut VisualTestContext, name: &str, env: Option<&str>| {
        ws.update(cx, |ws, _| {
            let e = Entry {
                name: name.into(),
                host: "127.0.0.1".into(),
                port: Some(1),
                kind: Kind::Rdp,
                environment: env.map(Into::into),
                ..Entry::default()
            };
            ws.store.as_mut().expect("store").add(e).expect("add")
        })
    };
    let show = |cx: &mut VisualTestContext, id: &str| {
        ws.update_in(cx, |ws, window, cx| {
            let e = ws.entry_by_id(id).cloned().expect("entry");
            ws.open_rdp_tab(&e, window, cx);
        });
        cx.run_until_parked();
        ws.read_with(cx, |ws, _| match ws.tabs.last() {
            Some(Tab::Rdp(v)) => v.clone(),
            _ => panic!("an RDP tab"),
        })
    };
    let (lab, pay) = (add(cx, "lab", None), add(cx, "pay", Some("PROD")));
    assert!(!ws.read_with(cx, |ws, _| ws.rdp_remember), "off by default");
    let off = show(cx, &lab);
    assert_eq!(
        off.read_with(cx, |v, _| v.remember_for_test()),
        (true, false)
    );

    crate::rdp_view::set_remember(true);
    let on = show(cx, &lab);
    assert_eq!(on.read_with(cx, |v, _| v.remember_for_test()), (true, true));
    let prod = show(cx, &pay);
    assert_eq!(
        prod.read_with(cx, |v, _| v.remember_for_test()),
        (true, false)
    );

    // The session becomes PROD while its card waits, and is no longer.
    let set = |cx: &mut VisualTestContext, env: Option<&str>| {
        on.update(cx, |v, cx| v.set_environment(env.map(Into::into), cx));
        cx.run_until_parked();
        on.read_with(cx, |v, _| v.remember_for_test().1)
    };
    assert!(!set(cx, Some("PROD")));
    assert!(set(cx, None));

    // The person's own answer stays, whatever is edited after it.
    let show_on = |cx: &mut VisualTestContext| {
        ws.update_in(cx, |ws, window, cx| {
            let at = (ws.tabs.iter())
                .position(|t| matches!(t, Tab::Rdp(v) if *v == on))
                .expect("tab");
            ws.activate(at, window, cx);
        });
        cx.run_until_parked();
    };
    show_on(cx);
    let at = cx.debug_bounds("rdp-remember").expect("the box").center();
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(!on.read_with(cx, |v, _| v.remember_for_test().1));
    assert!(!set(cx, Some("DEV")));
}

#[test]
fn another_sessions_password_is_offered_by_name() {
    in_profile_with("workspace::rdp_remember_tests::another_session", WITH_PINS);
}

/// The second session for a computer whose password is saved with the first: named, not ticked; used after the tick; the
/// session's own only with "Always" and once the server took it. Nothing is stored twice.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by another_sessions_password_is_offered_by_name"]
fn another_session(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    cx.update(|window, _| window.activate_window());
    let login = {
        let mut dir = crate::credentials_view::open_store().expect("credentials");
        let mut c = myxterm_vault::Credential::new("RDP first", myxterm_vault::Kind::Password);
        c.username = Some("LAB\\ops".into());
        c.hosts = vec!["192.0.2.1".into()];
        dir.add(c, &myxterm_vault::Secret::from_slice(b"generated-test"))
            .expect("credential")
    };
    trust("192.0.2.1", 1);
    let add = |cx: &mut VisualTestContext, name: &str, change: &dyn Fn(&mut Entry)| {
        let mut e = Entry {
            name: name.into(),
            host: "192.0.2.1".into(),
            port: Some(1),
            kind: Kind::Rdp,
            ..Entry::default()
        };
        e.desktop.embed = Some(true);
        change(&mut e);
        ws.update(cx, |ws, _| {
            ws.store.as_mut().expect("store").add(e).expect("add")
        })
    };
    let settle = |cx: &mut VisualTestContext| {
        for _ in 0..20 {
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        cx.run_until_parked();
    };
    // As a double-click does: the login's record is read first.
    let show = |cx: &mut VisualTestContext, id: &str| {
        ws.update_in(cx, |ws, window, cx| {
            let e = ws.entry_by_id(id).cloned().expect("entry");
            ws.open_entry(&e, true, window, cx);
        });
        settle(cx);
        ws.read_with(cx, |ws, _| match ws.tabs.last() {
            Some(Tab::Rdp(v)) => v.clone(),
            _ => panic!("an RDP tab"),
        })
    };
    let click = |cx: &mut VisualTestContext, id: &'static str| {
        let at = cx.debug_bounds(id).expect(id).center();
        cx.simulate_click(at, gpui::Modifiers::default());
        settle(cx);
    };
    let of = |cx: &mut VisualTestContext, id: &str| {
        ws.read_with(cx, |ws, _| {
            ws.entry_by_id(id).expect("entry").credential.clone()
        })
    };
    let first = add(cx, "first", &|e| {
        e.user = Some("LAB\\ops".into());
        e.credential = Some(login.clone());
    });
    let second = add(cx, "second", &|_| {});
    let root = add(cx, "root", &|e| e.user = Some("root".into()));

    let v = show(cx, &root);
    assert!(cx.debug_bounds("rdp-use-cred").is_none(), "another account");
    assert_eq!(v.read_with(cx, |v, _| v.login_id_for_test()), None);

    let v = show(cx, &second);
    assert!(cx.debug_bounds("rdp-same-login").is_some(), "named");
    assert!(cx.debug_bounds("rdp-always").is_none());
    assert_eq!(
        v.read_with(cx, |v, _| v.login_id_for_test()),
        None,
        "not ticked"
    );
    click(cx, "rdp-use-cred");
    assert_eq!(
        v.read_with(cx, |v, _| v.login_id_for_test()),
        Some(login.clone())
    );
    // Used once: the session stays as it is.
    v.update(cx, |v, cx| v.accepted_for_test(cx));
    settle(cx);
    assert_eq!(of(cx, &second), None);
    click(cx, "rdp-always");
    v.update(cx, |v, cx| v.accepted_for_test(cx));
    settle(cx);
    assert_eq!(of(cx, &second), Some(login.clone()));
    assert!(cx.debug_bounds("rdp-same-login").is_none(), "its own now");
    let stored = crate::credentials_view::open_store().expect("credentials");
    assert_eq!(stored.list().len(), 1, "nothing stored twice");

    // Ticked, and the first session gives its login up before Connect: nothing stored goes out, though the card wasn't
    // drawn anew.
    let late = add(cx, "late", &|_| {});
    let v = show(cx, &late);
    click(cx, "rdp-use-cred");
    let give_up = |ws: &mut Workspace, credential: Option<String>| {
        let store = ws.store.as_mut().expect("store");
        for id in [&first, &second] {
            let mut e = store.get(id).cloned().expect("entry");
            e.credential.clone_from(&credential);
            store.update(e).expect("update");
        }
    };
    ws.update(cx, |ws, _| give_up(ws, None));
    assert_eq!(v.read_with(cx, |v, _| v.login_id_for_test()), None);
    ws.update(cx, |ws, _| give_up(ws, Some(login.clone())));

    // A PROD session leads there too: Connect asks once more, although this session isn't PROD.
    add(cx, "pay", &|e| {
        (e.user, e.environment) = (Some("audit".into()), Some("PROD".into()));
    });
    let third = add(cx, "third", &|_| {});
    let v = show(cx, &third);
    click(cx, "rdp-use-cred");
    click(cx, "rdp-connect");
    assert!(v.read_with(cx, |v, _| v.asks_again_for_test()));
    // The yes names what it does: another tick is another question, and with "Always" it says so.
    let own = crate::same_login::becomes_own_text("RDP first");
    let says = |cx: &mut VisualTestContext| {
        let said = v.read_with(cx, |v, _| v.card_error_for_test());
        said.is_some_and(|t| t.contains(&own))
    };
    assert!(!says(cx));
    click(cx, "rdp-always");
    assert!(!v.read_with(cx, |v, _| v.asks_again_for_test()));
    click(cx, "rdp-connect");
    assert!(v.read_with(cx, |v, _| v.asks_again_for_test()) && says(cx));
    // The session leads elsewhere now: nothing is offered for the new place.
    ws.update(cx, |ws, cx| {
        let mut e = ws.entry_by_id(&third).cloned().expect("entry");
        e.port = Some(2);
        ws.store.as_mut().expect("store").update(e).expect("update");
        cx.notify();
    });
    settle(cx);
    assert_eq!(v.read_with(cx, |v, _| v.login_id_for_test()), None);
}

/// The setting is only for where a password can be kept: the system's store is asked first, off the UI thread.
#[test]
fn the_store_is_asked_before_the_box_is_ticked() {
    let src = include_str!("rdp_view.rs");
    let f = &src[src.find("fn preset_remember(").expect("fn")..];
    let f = &f[..f.find("\n    }\n").expect("end")];
    let asks = f.find("can_store()").expect("asks");
    assert!(f.find("background_executor()").expect("off the UI thread") < asks);
    assert!(asks < f.find("v.remember = true").expect("ticks"));
    let view = include_str!("credentials_view.rs");
    let f = &view[view.find("fn can_store(").expect("fn")..];
    assert!(f[..300].contains("probe_platform_store().is_ok()"));
}

#[test]
fn an_edit_never_leaves_another_sessions_login_ticked() {
    in_profile_with(
        "workspace::rdp_remember_tests::edited_under_the_tick",
        WITH_PINS,
    );
}

/// The tick is for one session's login at one computer (review SAME_LOGIN_CODE_R1, M1). A: the session's own login is
/// removed, and the same record is offered as another session's. B: the session is edited to a second computer of the
/// same login. Neither starts ticked, and Connect has nothing stored to send.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by an_edit_never_leaves_another_sessions_login_ticked"]
fn edited_under_the_tick(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    cx.update(|window, _| window.activate_window());
    let login = {
        let mut dir = crate::credentials_view::open_store().expect("credentials");
        let mut c = myxterm_vault::Credential::new("RDP first", myxterm_vault::Kind::Password);
        c.username = Some("LAB\\ops".into());
        c.hosts = vec!["192.0.2.1".into(), "192.0.2.2".into()];
        dir.add(c, &myxterm_vault::Secret::from_slice(b"generated-test"))
            .expect("credential")
    };
    trust("192.0.2.1", 1);
    trust("192.0.2.2", 1);
    let add = |cx: &mut VisualTestContext, name: &str, host: &str, credential: Option<String>| {
        let mut e = Entry {
            name: name.into(),
            host: host.into(),
            port: Some(1),
            kind: Kind::Rdp,
            user: Some("LAB\\ops".into()),
            credential,
            ..Entry::default()
        };
        e.desktop.embed = Some(true);
        ws.update(cx, |ws, _| {
            ws.store.as_mut().expect("store").add(e).expect("add")
        })
    };
    let settle = |cx: &mut VisualTestContext| {
        for _ in 0..20 {
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        cx.run_until_parked();
    };
    let show = |cx: &mut VisualTestContext, id: &str| {
        ws.update_in(cx, |ws, window, cx| {
            let e = ws.entry_by_id(id).cloned().expect("entry");
            ws.open_entry(&e, true, window, cx);
        });
        settle(cx);
        ws.read_with(cx, |ws, _| match ws.tabs.last() {
            Some(Tab::Rdp(v)) => v.clone(),
            _ => panic!("an RDP tab"),
        })
    };
    let edit = |cx: &mut VisualTestContext, id: &str, change: &dyn Fn(&mut Entry)| {
        ws.update(cx, |ws, cx| {
            let mut e = ws.entry_by_id(id).cloned().expect("entry");
            change(&mut e);
            ws.store.as_mut().expect("store").update(e).expect("update");
            cx.notify();
        });
        settle(cx);
    };
    let click = |cx: &mut VisualTestContext, id: &'static str| {
        let at = cx.debug_bounds(id).expect(id).center();
        cx.simulate_click(at, gpui::Modifiers::default());
        settle(cx);
    };
    // Named, but nothing of it is chosen: the next Connect has no stored login.
    let only_named = |cx: &mut VisualTestContext, v: &gpui::Entity<crate::rdp_view::RdpView>| {
        assert!(cx.debug_bounds("rdp-same-login").is_some(), "named");
        assert!(cx.debug_bounds("rdp-always").is_none(), "not ticked");
        v.read_with(cx, |v, _| {
            assert_eq!(v.login_id_for_test(), None);
            assert!(!v.always_for_test());
        });
    };
    add(cx, "first", "192.0.2.1", Some(login.clone()));
    add(cx, "other", "192.0.2.2", Some(login.clone()));

    // A: its own login, ticked as always; then it is taken from the session.
    let own = add(cx, "own", "192.0.2.1", Some(login.clone()));
    let v = show(cx, &own);
    assert_eq!(
        v.read_with(cx, |v, _| v.login_id_for_test()),
        Some(login.clone())
    );
    edit(cx, &own, &|e| e.credential = None);
    only_named(cx, &v);

    // Both in one edit: its own login is taken away and it leads to the other computer.
    let both = add(cx, "both", "192.0.2.1", Some(login.clone()));
    let v = show(cx, &both);
    assert_eq!(
        v.read_with(cx, |v, _| v.login_id_for_test()),
        Some(login.clone())
    );
    edit(cx, &both, &|e| {
        (e.credential, e.host) = (None, "192.0.2.2".into());
    });
    only_named(cx, &v);

    // B: ticked, with "Always", for the first computer; then the session leads to the second.
    let second = add(cx, "second", "192.0.2.1", None);
    let v = show(cx, &second);
    click(cx, "rdp-use-cred");
    click(cx, "rdp-always");
    assert!(v.read_with(cx, |v, _| v.always_for_test()));
    // A new name changes neither the computer nor whose login it is: the answer stays.
    edit(cx, &second, &|e| e.name = "second, renamed".into());
    assert_eq!(
        v.read_with(cx, |v, _| v.login_id_for_test()),
        Some(login.clone())
    );
    edit(cx, &second, &|e| e.host = "192.0.2.2".into());
    only_named(cx, &v);
}

#[test]
fn a_computer_nobody_trusted_yet_is_offered_no_login() {
    in_profile_with("workspace::rdp_remember_tests::not_trusted_yet", WITH_PINS);
}

/// As with SSH (review SAME_LOGIN_CODE_R1, S1): another session's login is named only for a computer whose certificate is
/// trusted, and a tick given before a question about the certificate doesn't outlive the answer.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_computer_nobody_trusted_yet_is_offered_no_login"]
fn not_trusted_yet(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    cx.update(|window, _| window.activate_window());
    let login = {
        let mut dir = crate::credentials_view::open_store().expect("credentials");
        let mut c = myxterm_vault::Credential::new("RDP first", myxterm_vault::Kind::Password);
        c.username = Some("LAB\\ops".into());
        c.hosts = vec!["192.0.2.1".into()];
        dir.add(c, &myxterm_vault::Secret::from_slice(b"generated-test"))
            .expect("credential")
    };
    let add = |cx: &mut VisualTestContext, name: &str, credential: Option<String>| {
        let mut e = Entry {
            name: name.into(),
            host: "192.0.2.1".into(),
            port: Some(1),
            kind: Kind::Rdp,
            user: Some("LAB\\ops".into()),
            credential,
            ..Entry::default()
        };
        e.desktop.embed = Some(true);
        ws.update(cx, |ws, _| {
            ws.store.as_mut().expect("store").add(e).expect("add")
        })
    };
    let settle = |cx: &mut VisualTestContext| {
        for _ in 0..20 {
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        cx.run_until_parked();
    };
    let show = |cx: &mut VisualTestContext, id: &str| {
        ws.update_in(cx, |ws, window, cx| {
            let e = ws.entry_by_id(id).cloned().expect("entry");
            ws.open_entry(&e, true, window, cx);
        });
        settle(cx);
        ws.read_with(cx, |ws, _| match ws.tabs.last() {
            Some(Tab::Rdp(v)) => v.clone(),
            _ => panic!("an RDP tab"),
        })
    };
    let click = |cx: &mut VisualTestContext, id: &'static str| {
        let at = cx.debug_bounds(id).expect(id).center();
        cx.simulate_click(at, gpui::Modifiers::default());
        settle(cx);
    };
    add(cx, "first", Some(login.clone()));

    // Nothing is trusted, and a certificate trusted for something else there says nothing about the computer.
    pins()
        .insert_new("ftps", "192.0.2.1", 1, myxterm_tlstrust::CertPin([7; 32]))
        .expect("a pin");
    let second = add(cx, "second", None);
    let v = show(cx, &second);
    assert!(cx.debug_bounds("rdp-same-login").is_none());
    assert_eq!(v.read_with(cx, |v, _| v.login_id_for_test()), None);

    // Trusted: named. The certificate is forgotten under the tick: Connect uses nothing stored and dials nobody.
    trust("192.0.2.1", 1);
    let third = add(cx, "third", None);
    let v = show(cx, &third);
    click(cx, "rdp-use-cred");
    assert_eq!(
        v.read_with(cx, |v, _| v.login_id_for_test()),
        Some(login.clone())
    );
    pins()
        .remove(myxterm_rdp::PIN_SCOPE, "192.0.2.1", 1)
        .expect("forgotten");
    click(cx, "rdp-connect");
    assert_eq!(v.read_with(cx, |v, _| v.login_id_for_test()), None);
    assert!(!v.read_with(cx, |v, _| v.is_live()));
    assert!(cx.debug_bounds("rdp-same-login").is_none(), "withdrawn");

    // The question comes under the tick: after "Trust" the next Connect has nothing stored either.
    trust("192.0.2.1", 1);
    let fourth = add(cx, "fourth", None);
    let v = show(cx, &fourth);
    click(cx, "rdp-use-cred");
    click(cx, "rdp-always");
    pins()
        .remove(myxterm_rdp::PIN_SCOPE, "192.0.2.1", 1)
        .expect("forgotten");
    v.update(cx, |v, cx| v.trust_for_test(cx));
    settle(cx);
    assert_eq!(v.read_with(cx, |v, _| v.login_id_for_test()), None);
    assert!(!v.read_with(cx, |v, _| v.always_for_test()));
    assert!(cx.debug_bounds("rdp-same-login").is_none(), "withdrawn");
    // Trusted now: the next card names it again, not ticked.
    let fifth = add(cx, "fifth", None);
    let v = show(cx, &fifth);
    assert!(cx.debug_bounds("rdp-same-login").is_some());
    assert_eq!(v.read_with(cx, |v, _| v.login_id_for_test()), None);

    // Another certificate than the trusted one, under the tick. Left alone, the tick stays: that computer isn't reached.
    // Replaced, the tick was for the old one. A certificate is trusted all the time, so its absence isn't the reason.
    use crate::cert_replace::CertReplaceEvent;
    click(cx, "rdp-use-cred");
    click(cx, "rdp-always");
    let (old, new) = ([7; 32], [8; 32]);
    let card = v.update(cx, |v, cx| v.certificate_changed_for_test(old, new, cx));
    card.update(cx, |_, cx| cx.emit(CertReplaceEvent::Left));
    settle(cx);
    assert_eq!(
        v.read_with(cx, |v, _| v.login_id_for_test()),
        Some(login.clone())
    );
    let card = v.update(cx, |v, cx| v.certificate_changed_for_test(old, new, cx));
    let swap = pins().replace_seen(
        myxterm_rdp::PIN_SCOPE,
        "192.0.2.1",
        1,
        myxterm_tlstrust::CertPin(old),
        myxterm_tlstrust::CertPin(new),
    );
    assert_eq!(
        swap.expect("written"),
        myxterm_tlstrust::pins::Swap::Replaced
    );
    card.update(cx, |_, cx| cx.emit(CertReplaceEvent::Replaced));
    settle(cx);
    assert_eq!(v.read_with(cx, |v, _| v.login_id_for_test()), None);
    assert!(!v.read_with(cx, |v, _| v.always_for_test()));
    assert!(cx.debug_bounds("rdp-same-login").is_none(), "withdrawn");
}

impl Workspace {
    /// A second session for a computer whose login is saved with the first, with its sign-in card up.
    #[cfg(target_os = "macos")]
    pub(super) fn same_login_for_picture(
        &mut self,
        kind: Kind,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Nothing is offered on this computer's own address; the SSH card below is given its login.
        let host = if kind == Kind::Rdp {
            "192.0.2.1"
        } else {
            "127.0.0.1"
        };
        let login = {
            let mut dir = crate::credentials_view::open_store().expect("credentials");
            let mut c = myxterm_vault::Credential::new("ops@db", myxterm_vault::Kind::Password);
            c.username = Some("ops".into());
            c.hosts = vec![host.into()];
            dir.add(c, &myxterm_vault::Secret::from_slice(b"generated-test"))
                .expect("credential")
        };
        crate::vault_io::read_details_blocking(std::slice::from_ref(&login)).expect("read");
        if kind == Kind::Rdp {
            trust(host, 9);
        }
        let store = self.store.as_mut().expect("store");
        let mut add = |name: &str, credential: Option<String>, env: Option<&str>| {
            let mut e = Entry {
                name: name.into(),
                host: host.into(),
                port: Some(9),
                user: Some("ops".into()),
                kind,
                credential,
                environment: env.map(Into::into),
                ..Entry::default()
            };
            e.desktop.embed = (kind == Kind::Rdp).then_some(true);
            e.ssh.engine = (kind == Kind::Ssh).then_some(myxterm_sessions::Engine::Builtin);
            store.add(e).expect("add")
        };
        add("database", Some(login), Some("PROD"));
        let id = add("database, reports", None, None);
        let e = self.entry_by_id(&id).cloned().expect("entry");
        if kind == Kind::Rdp {
            self.open_rdp_tab(&e, w, cx);
            if let Some(Tab::Rdp(v)) = self.tabs.last() {
                v.update(cx, |v, _| v.tick_saved_for_test());
            }
            return;
        }
        self.open_entry(&e, true, w, cx);
        let hop = myxterm_ssh::HopLabel {
            index: 0,
            count: 1,
            host: "127.0.0.1".into(),
            port: 9,
            user: "ops".into(),
        };
        let (card, reply) = myxterm_sshterm::Card::for_test(
            myxterm_sshterm::Ask::SystemPassword { hop },
            None,
            myxterm_sshterm::RememberOffer::Offered {
                label: "ops@127.0.0.1:9".into(),
                store: "system keychain".into(),
            },
        );
        // Somebody waits for the answer as long as the picture is taken.
        std::mem::forget(reply);
        let card = card.with_login(myxterm_sshterm::LoginOffer {
            label: "ops@db".into(),
            from: "database".into(),
            unproven: false,
        });
        if let Some(Tab::Terminal(t)) = self.tabs.last() {
            t.panes[0].view.update(cx, |v, cx| v.ask_for_test(card, cx));
        }
    }
}
