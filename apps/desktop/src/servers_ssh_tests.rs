use super::*;
use gpui::TestAppContext;
use myxterm_net_servers::End;
use myxterm_vault::MemoryStore;

fn view(cx: &mut TestAppContext) -> (Entity<SshView>, &mut gpui::VisualTestContext) {
    let (v, cx) = cx.add_window_view(|_, cx| SshView::new(cx));
    cx.simulate_resize(gpui::size(px(900.0), px(1000.0)));
    cx.run_until_parked();
    (v, cx)
}

/// SRV-101: off, for this computer only, read-only, strong algorithms, with an end and a password.
#[gpui::test]
fn the_first_settings_are_the_careful_ones(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    v.update(cx, |v, cx| {
        assert!(!v.stand.running());
        assert!(v.wanted(cx).is_err(), "no folder is chosen for anybody");
        v.folder = Some("/some/folder".into());
        v.overwrite = true;
        let (c, w) = v.wanted(cx).expect("wanted");
        assert!(c.ip.is_loopback() && c.stop_after.is_some());
        assert_eq!(w.port, 2222);
        assert!(!w.uploads && !w.overwrite && !w.old && !w.new_key && w.key.is_none());
        v.key.update(cx, |k, cx| k.set_text("not a key", cx));
        assert!(v.wanted(cx).is_err());
    });
}

/// Review R1, M4: a new password for each start, one that is never empty, and once hidden it doesn't come back.
#[gpui::test]
fn the_password_is_shown_until_it_is_hidden(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    let first = v.update(cx, |v, cx| {
        v.show_for_test(true, cx);
        v.access.shown().expect("on the page")
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("srv-secret").is_some());
    assert!(cx.debug_bounds("srv-fingerprint").is_some());
    v.update(cx, |v, cx| {
        v.access.conceal();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("srv-secret").is_none());
    let end = |v: &mut SshView, cx: &mut Context<SshView>| {
        servers_stand::handle(v, Event::Ended(End::Stopped), cx);
    };
    v.update(cx, |v, cx| {
        end(v, cx);
        v.access.open(false, cx).expect("password");
        assert_ne!(v.access.shown().expect("new"), first);
        end(v, cx);
        assert!(v.access.shown().is_none(), "gone with its run");
        v.access.choose_own_for_test();
        assert!(v.access.open(false, cx).is_err(), "never empty");
    });
}

/// ADR-0008: the server's key is in the keychain or nowhere.
#[test]
fn the_server_key_is_kept_or_it_is_said() {
    let store = MemoryStore::new();
    let first = host_key(Some(&store), false).expect("key");
    assert!(first.kept);
    let again = host_key(Some(&store), false).expect("key");
    assert_eq!(first.key.fingerprint(), again.key.fingerprint());
    let fresh = host_key(Some(&store), true).expect("key");
    assert_ne!(first.key.fingerprint(), fresh.key.fingerprint());
    let after = host_key(Some(&store), false).expect("key");
    assert_eq!(fresh.key.fingerprint(), after.key.fingerprint());
    // Something else under its name is not a key.
    store
        .set(KEY_ID, &Secret::from_slice(b"rubbish"))
        .expect("set");
    assert!(host_key(Some(&store), false).expect("key").kept);
    assert!(!host_key(None, false).expect("key").kept);
    let closed = myxterm_vault::Unsupported;
    assert!(!host_key(Some(&closed), false).expect("key").kept);
}
