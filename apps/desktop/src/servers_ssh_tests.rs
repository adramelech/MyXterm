use super::*;
use gpui::TestAppContext;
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
        assert!(w.shell.is_none() && w.folder.is_some());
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
        v.access.open(Whose::Anybody, cx).expect("password");
        assert_ne!(v.access.shown().expect("new"), first);
        end(v, cx);
        assert!(v.access.shown().is_none(), "gone with its run");
        v.access.choose_own_for_test("", cx);
        assert!(v.access.open(Whose::Anybody, cx).is_err(), "never empty");
    });
}

/// Code review R1, C-S3: a short one only for somebody who says so, for one run; and many who guess together wait.
#[gpui::test]
fn a_short_password_needs_a_yes(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    assert!(cx.debug_bounds("srv-short").is_none());
    v.update(cx, |v, cx| {
        v.access.choose_own_for_test("cisco", cx);
        assert!(v.access.open(Whose::Anybody, cx).is_err());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("srv-short").is_some() && cx.debug_bounds("srv-weak").is_some());
    v.update(cx, |v, cx| {
        v.access.want_it_short_for_test();
        let gate = v.access.open(Whose::Anybody, cx).expect("wanted");
        let ip = |n: u8| std::net::IpAddr::from([10, 0, 0, n]);
        for n in 1..=20 {
            assert!(!gate.opens(ip(n), USER, b"wrong"));
        }
        assert!(!gate.may(ip(99)), "all have to wait");
        v.access.close(cx);
        assert!(v.access.open(Whose::Anybody, cx).is_err(), "asked again");
        v.access.choose_own_for_test("twelve signs", cx);
        assert!(v.access.open(Whose::Anybody, cx).is_ok());
    });
}

/// Code review R1, C-S2: what was copied goes with the run that it opened.
#[gpui::test]
fn a_copied_password_ends_with_its_run(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    v.update(cx, |v, cx| v.show_for_test(true, cx));
    cx.run_until_parked();
    let at = cx.debug_bounds("srv-secret-copy").expect("button").center();
    cx.simulate_click(at, gpui::Modifiers::none());
    let there = |cx: &mut gpui::VisualTestContext| {
        cx.read_from_clipboard()
            .and_then(|i| i.text())
            .unwrap_or_default()
    };
    let password = v.read_with(cx, |v, _| v.access.shown().expect("shown"));
    assert_eq!(there(cx), password);
    v.update(cx, |v, cx| {
        servers_stand::handle(v, Event::Ended(End::Stopped), cx);
    });
    assert_eq!(there(cx), "");
}

/// SRV-101: the shell is a second switch. It says what it is, needs no folder, asks before every start on a network, and
/// is off again after its run.
#[gpui::test]
fn the_shell_is_a_switch_of_its_own(cx: &mut TestAppContext) {
    let (v, cx) = view(cx);
    assert!(cx.debug_bounds("srv-warn").is_none());
    v.update(cx, |v, cx| {
        assert!(v.question().is_none(), "nothing to ask for files");
        v.shell = true;
        assert!(v.wanted(cx).is_err(), "a folder is still wanted");
        v.files = false;
        let (_, w) = v.wanted(cx).expect("without a folder");
        assert!(w.folder.is_none());
        assert_eq!(w.shell, Some(Duration::from_secs(15 * 60)));
        assert!(v.question().expect("a question").always);
        assert!(v.guests_in_control().is_none(), "nothing listens yet");
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("srv-warn").is_some());
    v.update(cx, |v, cx| {
        v.show_for_test(true, cx);
        assert_eq!(v.guests_in_control(), Some(1));
        assert_eq!(v.address(&v.stand.open[0]), "ssh -p 2222 myxterm@127.0.0.1");
        v.files = true;
        assert_eq!(
            v.address(&v.stand.open[0]),
            "sftp://myxterm@127.0.0.1:2222/"
        );
        let failed = End::Failed(StartError::Elevated);
        servers_stand::handle(v, Event::Ended(failed), cx);
        assert!(v.shell, "it is asked for again after a correction");
        servers_stand::handle(v, Event::Ended(End::Stopped), cx);
        assert!(!v.shell && v.guests_in_control().is_none());
    });
}

/// A keychain whose question was refused once.
struct Refuses<'a>(&'a MemoryStore, std::sync::atomic::AtomicBool);

impl SecretStore for Refuses<'_> {
    fn get(&self, id: &str) -> myxterm_vault::Result<Option<Secret>> {
        match self.1.load(std::sync::atomic::Ordering::Relaxed) {
            true => myxterm_vault::Unsupported.get(id),
            false => self.0.get(id),
        }
    }
    fn set(&self, id: &str, secret: &Secret) -> myxterm_vault::Result<()> {
        self.0.set(id, secret)
    }
    fn delete(&self, id: &str) -> myxterm_vault::Result<bool> {
        self.0.delete(id)
    }
}

/// Code review R1, C-S4: "it can't be read now" is not "there is none".
#[test]
fn a_key_that_cannot_be_read_is_never_replaced() {
    let store = MemoryStore::new();
    let first = host_key(Some(&store), false, true).expect("key");
    assert!(first.kept);
    let rsa = |h: &Host| h.rsa.as_ref().expect("for old devices").fingerprint();
    let refused = Refuses(&store, true.into());
    let once = host_key(Some(&refused), false, true).expect("key");
    assert!(!once.kept);
    assert_ne!(once.key.fingerprint(), first.key.fingerprint());
    refused.1.store(false, std::sync::atomic::Ordering::Relaxed);
    let again = host_key(Some(&refused), false, true).expect("key");
    assert!(again.kept);
    assert_eq!(again.key.fingerprint(), first.key.fingerprint());
    assert_eq!(rsa(&again), rsa(&first), "old devices know it again, too");
    let lines = again.known_hosts("192.0.2.1:22".parse().expect("address"));
    assert_eq!(lines.expect("lines").lines().count(), 2);
    // A new key means both.
    host_key(Some(&store), true, false).expect("key");
    assert!(store.get(OLD_KEY_ID).expect("store").is_none());
}

/// ADR-0008: the server's key is in the keychain or nowhere.
#[test]
fn the_server_key_is_kept_or_it_is_said() {
    let store = MemoryStore::new();
    let first = host_key(Some(&store), false, false).expect("key");
    assert!(first.kept);
    let again = host_key(Some(&store), false, false).expect("key");
    assert_eq!(first.key.fingerprint(), again.key.fingerprint());
    let fresh = host_key(Some(&store), true, false).expect("key");
    assert_ne!(first.key.fingerprint(), fresh.key.fingerprint());
    let after = host_key(Some(&store), false, false).expect("key");
    assert_eq!(fresh.key.fingerprint(), after.key.fingerprint());
    // Something else under its name is not a key.
    store
        .set(KEY_ID, &Secret::from_slice(b"rubbish"))
        .expect("set");
    assert!(host_key(Some(&store), false, false).expect("key").kept);
    assert!(!host_key(None, false, false).expect("key").kept);
    let closed = myxterm_vault::Unsupported;
    assert!(!host_key(Some(&closed), false, false).expect("key").kept);
}
