//! The Proxmox sheet against a made-up server on this computer.

use super::super::hosts_ui_tests::{in_profile, in_profile_with, open};
use super::*;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use myxterm_virt::fake::{Fake, HOST, fake};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CHILD: &str = "workspace::virt_view::tests::";
const SECRET: &str = "0b6f5e8c-1111-4222-8333-944455556666";
const LIST: &str = "GET /api2/json/cluster/resources";

fn server(name: &str, env: Option<&str>) -> Server {
    Server {
        id: String::new(),
        kind: virt::Kind::Proxmox,
        name: name.into(),
        host: HOST.into(),
        port: PROXMOX_PORT,
        token: "ops@pve!myxterm".into(),
        credential: "none".into(),
        environment: env.map(str::to_owned),
    }
}

/// VM 165 "web" runs until it is stopped; container 166 "dns" with the tag prod is off. The list never hears of a change:
/// a real one is up to ten seconds late.
fn proxmox() -> Fake {
    let runs = Mutex::new(true);
    fake(move |what| {
        let mut runs = runs.lock().unwrap();
        let data = |d: &str| (200, format!("{{\"data\":{d}}}"));
        let state = if *runs { "running" } else { "stopped" };
        match what {
            w if w.starts_with(LIST) => data(
                r#"[{"type":"node","node":"pve-1","status":"online"},
                 {"type":"qemu","node":"pve-1","vmid":165,"name":"web","status":"running","maxcpu":2,"maxmem":1073741824},
                 {"type":"lxc","node":"pve-1","vmid":166,"name":"dns","status":"stopped","tags":"lab;prod"}]"#,
            ),
            w if w.contains("/agent/network-get-interfaces") => data(
                r#"{"result":[{"name":"eth0","ip-addresses":[{"ip-address":"192.0.2.7","ip-address-type":"ipv4"}]}]}"#,
            ),
            w if w.starts_with("GET") && w.contains("/status/current") => {
                let name = if w.contains("/166/") { "dns" } else { "web" };
                data(&format!(r#"{{"name":"{name}","status":"{state}"}}"#))
            }
            w if w.starts_with("POST") => {
                *runs = !w.ends_with("/stop");
                data(r#""UPID:pve-1:0001:0002:0003:qmstop:165:ops@pve!myxterm:""#)
            }
            w if w.contains("/tasks/") => data(r#"{"status":"stopped","exitstatus":"OK"}"#),
            _ => (404, String::new()),
        }
    })
}

fn sheet(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<View>> {
    ws.read_with(cx, |ws, _| {
        let s = ws.sheet.as_ref()?;
        Some(
            s.view
                .clone()
                .downcast::<View>()
                .expect("the Proxmox sheet"),
        )
    })
}

fn start(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<View> {
    ws.update_in(cx, |ws, window, cx| ws.open_virt(window, cx));
    cx.run_until_parked();
    sheet(ws, cx).expect("open")
}

fn press(id: &'static str, cx: &mut VisualTestContext) {
    cx.run_until_parked();
    let at = cx.debug_bounds(id).expect(id).center();
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn keys(k: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(k);
    cx.run_until_parked();
}

/// Until `done`; the made-up server answers in real time.
fn until(v: &Entity<View>, cx: &mut VisualTestContext, done: impl Fn(&View) -> bool) {
    for _ in 0..1000 {
        cx.run_until_parked();
        if v.read_with(cx, |v, _| done(v)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("it didn't come");
}

/// Past the first moment, in which a question takes no answer.
fn wait(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(TYPE_AHEAD_GRACE + Duration::from_millis(10));
    cx.run_until_parked();
}

fn says(ip: &str, inner: bool) -> virt::Address {
    virt::Address {
        ip: ip.parse().expect("an address"),
        inner,
    }
}

fn posts(host: &Fake) -> Vec<String> {
    let mut v = host.asked();
    v.retain(|a| a.starts_with("POST"));
    v
}

#[test]
fn nothing_is_sent_before_the_certificate_is_trusted() {
    in_profile(&format!("{CHILD}guests_child"));
}

/// Trusts exactly `pin` for the test's server, whatever was trusted before.
fn pin_as(pins: &std::path::Path, pin: CertPin) {
    let mut p = PinStore::open(pins).expect("pins");
    p.remove(PIN_SCOPE, HOST, PROXMOX_PORT).expect("removed");
    assert!(
        p.insert_new(PIN_SCOPE, HOST, PROXMOX_PORT, pin)
            .expect("pinned")
    );
}

/// REG-268: the token waits for the certificate; a machine is stopped once, after the question; PROD wants its name.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by nothing_is_sent_before_the_certificate_is_trusted"]
fn guests_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let host = Arc::new(proxmox());
    let (ws, cx) = open(cx, 0);
    let file = myxterm_sessions::data_dir().expect("a profile").join(FILE);
    let mut store = virt::Store::load(&file).expect("read");
    store.add(server("lab", None)).expect("saved");
    let v = start(&ws, cx);
    v.update(cx, |v, _| v.s.test = Some((host.addr, SECRET.into())));
    assert_eq!(host.asked(), [""; 0], "nothing before Connect");
    let stopped = |v: &View| v.s.stopped.is_some();

    wait(cx);
    keys("enter", cx);
    until(&v, cx, stopped);
    // The Enter on its way decides nothing; the next one is Close.
    keys("enter", cx);
    v.read_with(cx, |v, _| assert_eq!(v.s.page, Page::Certificate));
    wait(cx);
    keys("enter", cx);
    v.read_with(cx, |v, _| assert_eq!(v.s.page, Page::Servers));
    wait(cx);
    keys("enter", cx);
    until(&v, cx, stopped);
    wait(cx);
    assert_eq!(host.asked(), [""; 0], "the token waited");
    keys("tab enter", cx);
    until(&v, cx, |v| !v.s.inventory.guests.is_empty());
    v.read_with(cx, |v, _| {
        // Only a virtual machine that runs has a screen to open (REG-264).
        let [vm, ct] = [0, 1].map(|i| v.s.inventory.guests[i].clone());
        let with = |g: &Guest, state| has_screen(&Guest { state, ..g.clone() });
        assert!(with(&vm, State::Running) && !with(&vm, State::Stopped));
        assert!(!with(&ct, State::Running), "a container");
    });
    until(&v, cx, |v| !v.s.addresses.is_empty());
    v.read_with(cx, |v, cx| {
        let l = v.s.lines("");
        let cells: Vec<_> = l[0].cells.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(cells, ["VM 165", "web", "running", "pve-1", "192.0.2.7"]);
        assert_eq!(l[1].env.as_deref(), Some("prod"));
        assert!(
            v.s.whose(cx)
                .1
                .starts_with("lab \u{b7} pve.example.test:8006")
        );
    });

    // Cancel first; then the question is answered, and the server hears it once.
    press("virt-stop", cx);
    wait(cx);
    keys("enter", cx);
    assert_eq!(posts(&host), [""; 0], "Cancel is where the keyboard is");
    press("virt-stop", cx);
    until(&v, cx, |v| v.checked());
    wait(cx);
    press("list-sheet-do", cx);
    until(&v, cx, |v| v.said.is_some());
    v.read_with(cx, |v, _| {
        assert_eq!(
            v.said,
            Some((false, "VM 165 \u{201c}web\u{201d} on lab is off.".into()))
        );
    });
    assert_eq!(
        posts(&host),
        ["POST /api2/json/nodes/pve-1/qemu/165/status/stop"]
    );

    // A guest with the tag prod: its name is typed first.
    until(&v, cx, |v| !v.s.asking);
    let is = |v: &View, i: usize| v.s.inventory.guests[i].state.clone();
    v.read_with(cx, |v, _| {
        assert_eq!(
            [is(v, 0), is(v, 1)],
            [State::Stopped, State::Stopped],
            "BUG-284"
        );
    });
    keys("down", cx);
    press("virt-start", cx);
    until(&v, cx, |v| v.checked());
    wait(cx);
    press("list-sheet-do", cx);
    assert_eq!(posts(&host).len(), 1, "not without its name");
    cx.simulate_input("dns");
    press("list-sheet-do", cx);
    until(&v, cx, |v| v.said.is_some());
    assert_eq!(
        posts(&host)[1..],
        ["POST /api2/json/nodes/pve-1/lxc/166/status/start"]
    );

    // The list and the addresses after the start are asked for over the trusted connection: they are in before the count.
    until(&v, cx, |v| !v.s.asking && !v.s.addresses.is_empty());
    v.read_with(cx, |v, _| assert_eq!(is(v, 1), State::Running, "BUG-284"));

    // Another certificate than the trusted one: a stop, and no way to trust it here.
    let pins = crate::rdp_view::pins_path().expect("a pin file");
    pin_as(&pins, CertPin([7; 32]));
    let before = host.asked().len();
    press("virt-refresh", cx);
    until(&v, cx, stopped);
    wait(cx);
    assert!(cx.debug_bounds("virt-trust").is_none());
    keys("tab enter", cx);
    assert_eq!(host.asked().len(), before, "nothing was sent");
    v.read_with(cx, |v, _| assert_eq!(v.s.page, Page::Servers));
    keys("escape", cx);
    assert!(sheet(&ws, cx).is_none());
}

#[test]
fn a_production_console_waits_for_its_card() {
    in_profile(&format!("{CHILD}console_child"));
}

/// REG-264: "Console" of a machine that is PROD by its server or by its own tag opens a tab that asks nothing before
/// the start card, starts as view only and is named in full.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_production_console_waits_for_its_card"]
fn console_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let host = fake(|what| {
        match what {
        w if w.starts_with(LIST) => (
            200,
            r#"{"data":[{"type":"qemu","node":"pve-1","vmid":165,"name":"web","status":"running"},
                {"type":"lxc","node":"pve-1","vmid":166,"name":"dns","status":"running"},
                {"type":"qemu","node":"pve-1","vmid":167,"name":"shop","status":"running","tags":"lab;prod"}]}"#
                .into(),
        ),
        _ => (404, String::new()),
    }
    });
    let (ws, cx) = open(cx, 0);
    let pins = crate::rdp_view::pins_path().expect("a pin file");
    pin_as(&pins, host.pin);
    let file = myxterm_sessions::data_dir().expect("a profile").join(FILE);
    let mut store = virt::Store::load(&file).expect("read");
    store.add(server("live", Some("prod"))).expect("saved");
    store.add(server("plain", None)).expect("saved");

    // The server's row, the machine's row, PROD, its name.
    let cases = [
        (
            0,
            0,
            true,
            "VM 165 \u{201c}web\u{201d} \u{b7} pve-1 (VNC, live)",
        ),
        (
            1,
            2,
            true,
            "VM 167 \u{201c}shop\u{201d} \u{b7} pve-1 (VNC, plain)",
        ),
        (
            1,
            0,
            false,
            "VM 165 \u{201c}web\u{201d} \u{b7} pve-1 (VNC, plain)",
        ),
    ];
    for (srv, row, prod, label) in cases {
        let v = start(&ws, cx);
        v.update(cx, |v, _| {
            v.s.test = Some((host.addr, SECRET.into()));
            v.s.engine = true;
        });
        wait(cx);
        (0..srv).for_each(|_| keys("down", cx));
        keys("enter", cx);
        until(&v, cx, |v| v.s.inventory.guests.len() == 3);
        wait(cx);
        // A container has no such button.
        keys("down", cx);
        assert!(cx.debug_bounds("virt-ssh").is_some());
        assert!(cx.debug_bounds("virt-console").is_none());
        keys(if row == 0 { "up" } else { "down" }, cx);
        press("virt-console", cx);
        assert!(sheet(&ws, cx).is_none(), "the list closed");
        let tab = ws.read_with(cx, |ws, _| match &ws.tabs[ws.active_of(MAIN_STRIP)] {
            Tab::Vnc(v) => v.clone(),
            _ => panic!("no screen"),
        });
        wait(cx);
        tab.read_with(cx, |t, _| {
            assert_eq!((t.is_prod(), t.close_label().as_str()), (prod, label));
            assert_eq!(t.waits_for_test(), (prod, prod), "{label}");
        });
        if prod {
            let asked = host.asked();
            assert!(
                !asked
                    .iter()
                    .any(|a| a.contains("status/current") || a.contains("vnc"))
            );
        }
    }
}

#[test]
fn a_server_is_added_and_removed_with_its_secret() {
    // The memory store of the demo mode instead of this computer's keychain.
    in_profile_with(&format!("{CHILD}form_child"), &[("MYXTERM_DEMO", "1")]);
}

#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_server_is_added_and_removed_with_its_secret"]
fn form_child(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let (ws, cx) = open(cx, 0);
    let v = start(&ws, cx);
    keys("tab enter", cx);
    // Plain http is refused in words, not turned into something else.
    cx.simulate_input("http://pve.example.test:8006");
    keys("enter", cx);
    let said = v.read_with(cx, |v, _| {
        let f = v.s.form.as_ref().expect("the form");
        (f.at, f.error.clone().unwrap_or_default())
    });
    assert!(said.0 == 0 && said.1.contains("https only"), "{said:?}");
    v.update(cx, |v, cx| {
        let f = v.s.form.as_ref().expect("the form");
        f.host.update(cx, |t, cx| t.set_text("", cx));
    });
    cx.simulate_input("https://pve.example.test:8443/");
    // The keyboard goes through the fields and stays in the sheet.
    keys("enter", cx);
    let error = |v: &Entity<View>, cx: &mut VisualTestContext| {
        v.read_with(cx, |v, _| {
            let f = v.s.form.as_ref().expect("the form");
            (f.at, f.error.clone())
        })
    };
    assert_eq!(error(&v, cx).0, 1, "the token's ID is missing");
    cx.simulate_input("ops@pve!myxterm");
    keys("tab", cx);
    cx.simulate_input("short");
    keys("tab", cx);
    cx.simulate_input("Lab");
    keys("tab", cx);
    cx.simulate_input("staging");
    keys("enter", cx);
    assert_eq!(error(&v, cx).0, 2, "not a secret");
    v.update(cx, |v, cx| {
        let f = v.s.form.as_ref().expect("the form");
        f.secret.update(cx, |t, cx| t.set_for_test(SECRET, cx));
    });
    keys("tab tab tab tab enter", cx);
    until(&v, cx, |v| v.s.page == Page::Servers && !v.s.asking);
    let s = v.read_with(cx, |v, _| {
        assert_eq!(v.s.servers.len(), 1);
        v.s.servers[0].clone()
    });
    assert_eq!(
        (
            s.name.as_str(),
            s.host.as_str(),
            s.port,
            s.environment.as_deref()
        ),
        ("Lab", HOST, 8443, Some("staging"))
    );
    let file = v.read_with(cx, |v, _| v.s.file.clone()).expect("a file");
    let text = std::fs::read_to_string(&file).expect("saved");
    assert!(!text.contains(SECRET), "{text}");
    let to = |host: &'static str| myxterm_vault::Destination {
        host,
        encrypted: true,
        prod: false,
        exact_scope: true,
        confirmed: true,
        user: None,
        in_band: false,
    };
    let still = myxterm_sshterm::broker::Still::default();
    let own = |host| tokens().expect("read").release_to(&s.credential, &to(host));
    assert_eq!(
        own(HOST).expect("the secret").secret.expose(),
        SECRET.as_bytes()
    );
    assert!(own("other.example.test").is_err(), "for this host only");
    // BUG-281: a token is no login. No list of passwords has it, and a session that names it gets nothing, not even for
    // the same host.
    assert_eq!(crate::credentials_view::labels(), []);
    let passwords = crate::credentials_view::open_store().expect("read");
    assert!(passwords.get(&s.credential).is_none());
    for host in [HOST, "other.example.test"] {
        assert!(crate::ssh_tab::release_to(&s.credential, &still, &to(host)).is_err());
    }
    let use_ = myxterm_vault::AgentUse::SshHop;
    assert!((passwords.release_for_agent(&s.credential, HOST, &s.token, use_)).is_err());
    // The Credentials page names the server and forgets it with its secret after a second click (BUG-281).
    let other = Server {
        name: "Second".into(),
        ..s.clone()
    };
    let secret = Secret::from_slice(SECRET.as_bytes());
    let other = save(file.clone(), other, secret).expect("saved");
    let page = cx.update(|window, cx| {
        let page = cx.new(|cx| crate::credentials_view::CredentialsView::new(HashMap::new(), cx));
        page.update(cx, |p, cx| p.forget_token(&other.credential, window, cx));
        page
    });
    let names = || -> Vec<String> {
        let all = stored_tokens().expect("read");
        all.into_iter().map(|t| t.1).collect()
    };
    assert_eq!(names(), ["Lab", "Second"], "the first click only asks");
    cx.update(|window, cx| {
        page.update(cx, |p, cx| p.forget_token(&other.credential, window, cx));
        // BUG-277: not the button, which goes away.
        assert!(page.focus_handle(cx).is_focused(window));
    });
    for _ in 0..500 {
        cx.run_until_parked();
        if names().len() == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(names(), ["Lab"]);
    let hosts = virt::Store::load(&file).expect("read");
    assert_eq!(hosts.all().len(), 1, "its server too");
    // Removed only after the question, the secret too.
    press("virt-remove", cx);
    wait(cx);
    press("list-sheet-do", cx);
    until(&v, cx, |v| v.said.is_some() && v.s.servers.is_empty());
    let left = tokens().expect("read");
    assert!(left.list().is_empty() && left.release_to(&s.credential, &to(HOST)).is_err());
}

#[test]
fn nothing_of_one_server_is_shown_for_another() {
    in_profile(&format!("{CHILD}two_servers_child"));
}

/// Review M1: two servers with the same node name and numbers. What the first one answers late, its list or its
/// addresses, never gets into the list of the second.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by nothing_of_one_server_is_shown_for_another"]
fn two_servers_child(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicU8, Ordering::SeqCst};
    cx.executor().allow_parking();
    // What `a` holds back: 1 its list, 2 its addresses. It counts what it sent after that.
    let (holds, sent) = (Arc::new(AtomicU8::new(2)), Arc::new(AtomicU8::new(0)));
    let slow = {
        let (holds, sent) = (holds.clone(), sent.clone());
        move |bit: u8| {
            if holds.load(SeqCst) & bit != 0 {
                while holds.load(SeqCst) & bit != 0 {
                    std::thread::sleep(Duration::from_millis(2));
                }
                sent.fetch_add(1, SeqCst);
            }
        }
    };
    let guest = |name: &str| {
        let row = format!(
            r#"{{"type":"qemu","node":"pve","vmid":100,"name":"{name}","status":"running"}}"#
        );
        (200, format!(r#"{{"data":[{row}]}}"#))
    };
    let a = fake(move |what| {
        if what.starts_with(LIST) {
            slow(1);
            return guest("of-a");
        }
        slow(2);
        let ip = r#"{"ip-address":"192.0.2.7"}"#;
        (
            200,
            format!(r#"{{"data":{{"result":[{{"name":"eth0","ip-addresses":[{ip}]}}]}}}}"#),
        )
    });
    let b = fake(move |what| match what.starts_with(LIST) {
        true => guest("of-b"),
        false => (500, String::new()),
    });
    let (ws, cx) = open(cx, 0);
    let file = myxterm_sessions::data_dir().expect("a profile").join(FILE);
    let mut store = virt::Store::load(&file).expect("read");
    store.add(server("a", None)).expect("saved");
    store.add(server("b", Some("prod"))).expect("saved");
    let v = start(&ws, cx);
    let connect = |name: &str, host: &Fake, cx: &mut VisualTestContext| {
        let pins = crate::rdp_view::pins_path().expect("a pin file");
        pin_as(&pins, host.pin);
        v.update(cx, |v, _| v.s.test = Some((host.addr, SECRET.into())));
        let at = v.read_with(cx, |v, _| v.s.servers.iter().position(|s| s.name == name));
        v.update_in(cx, |v, window, cx| {
            Virt::press(v, "virt-connect", at, window, cx)
        });
        cx.run_until_parked();
    };
    let names = |v: &View| -> Vec<String> {
        (v.s.inventory.guests.iter())
            .map(|g| g.name.clone())
            .collect()
    };
    let shown = |cx: &mut VisualTestContext| {
        v.read_with(cx, |v, _| {
            (v.s.lines("").iter())
                .map(|l| {
                    l.cells
                        .iter()
                        .map(|c| c.text.clone())
                        .collect::<Vec<_>>()
                        .join("|")
                })
                .collect::<Vec<_>>()
        })
    };
    // The late answer goes out, and there is time for it to arrive.
    let let_go = |n: u8, cx: &mut VisualTestContext| {
        holds.store(0, SeqCst);
        for _ in 0..1000 {
            if sent.load(SeqCst) == n {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(sent.load(SeqCst), n, "the late answer was sent");
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            cx.run_until_parked();
        }
    };

    // Its addresses come while the list of servers is shown.
    connect("a", &a, cx);
    until(&v, cx, |v| names(v) == ["of-a"]);
    for _ in 0..1000 {
        if a.asked().iter().any(|w| w.contains("/agent/")) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    press("virt-servers", cx);
    let_go(1, cx);
    v.read_with(cx, |v, _| assert!(v.s.addresses.is_empty()));
    connect("b", &b, cx);
    until(&v, cx, |v| names(v) == ["of-b"]);
    assert_eq!(shown(cx), ["VM 100|of-b|running|pve|"]);

    // Its list comes while the list of servers is shown, and after the other one was opened.
    for early in [true, false] {
        press("virt-servers", cx);
        holds.store(1, SeqCst);
        connect("a", &a, cx);
        let before = sent.load(SeqCst);
        std::thread::sleep(Duration::from_millis(300));
        press("virt-servers", cx);
        if early {
            let_go(before + 1, cx);
            v.read_with(cx, |v, _| assert_eq!(names(v), [""; 0]));
        }
        connect("b", &b, cx);
        assert!(shown(cx).iter().all(|l| l.contains("of-b")));
        if !early {
            let_go(before + 1, cx);
        }
        until(&v, cx, |v| names(v) == ["of-b"]);
        assert_eq!(shown(cx), ["VM 100|of-b|running|pve|"]);
        v.read_with(cx, |v, cx| {
            assert_eq!(v.s.whose(cx).0.as_deref(), Some("prod"))
        });
    }
}

#[test]
fn a_machine_opens_only_the_session_of_its_shown_address() {
    in_profile(&format!("{CHILD}claims_child"));
}

/// Review S1 and L1: a guest may claim any address. Only the shown one opens a session, whose name is on the button;
/// a saved production session makes it PROD by any of them; and a guest without a name has its number typed.
#[gpui::test]
#[ignore = "runs in a throw-away profile, started by a_machine_opens_only_the_session_of_its_shown_address"]
fn claims_child(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx, 0);
    ws.update(cx, |ws, _| {
        for (name, host, env) in [
            ("shop", "192.0.2.7", None),
            ("db", "192.0.2.8", Some("prod")),
            ("bridge", "172.17.0.1", None),
        ] {
            let mut e = myxterm_sessions::entry(name, host, None, None);
            e.environment = env.map(str::to_owned);
            ws.store.as_mut().expect("store").add(e).expect("saved");
        }
    });
    let v = start(&ws, cx);
    v.update(cx, |v, _| {
        v.s.page = Page::Guests;
        v.s.server = Some(server("lab", None));
        v.s.inventory = myxterm_virt::fake::inventory(
            r#"{"data":[{"type":"qemu","node":"pve","vmid":100,"name":"","status":"running"}]}"#,
        );
    });
    let of = |ips: &[(&str, bool)], cx: &mut VisualTestContext| {
        v.update(cx, |v, _| {
            let g = v.s.inventory.guests[0].clone();
            let ips = ips.iter().map(|(ip, inner)| says(ip, *inner)).collect();
            v.s.addresses.insert(g.id.clone(), ips);
            let first = v.s.of_row(0).remove(0);
            let env = v.s.env(&server("lab", None), &g);
            (first.id, first.label, env.is_some())
        })
    };
    let open = |cx: &mut _| of(&[("192.0.2.7", false)], cx);
    assert_eq!(open(cx), ("virt-saved", "Open shop".into(), false));
    let (id, _, prod) = of(&[("192.0.2.9", false), ("192.0.2.8", false)], cx);
    assert_eq!((id, prod), ("virt-ssh", true), "claimed, not shown");
    assert_eq!(
        of(&[("172.17.0.1", true)], cx).0,
        "virt-ssh",
        "of its containers"
    );
    v.read_with(cx, |v, _| {
        let g = &v.s.inventory.guests[0];
        assert_eq!((named(g), what(g)), ("VM 100".into(), "VM 100".into()));
    });
}

#[test]
fn addresses_are_read_as_people_type_them() {
    let a = |t: &str| address(t).map(|(h, p)| format!("{h} {p}"));
    for (typed, read) in [
        ("pve.example.test", "pve.example.test 8006"),
        (" pve.example.test:443 ", "pve.example.test 443"),
        ("https://192.0.2.1:8006/#v1:0", "192.0.2.1 8006"),
        ("2001:db8::1", "2001:db8::1 8006"),
        ("[2001:db8::1]:9000", "2001:db8::1 9000"),
        ("https://[2001:db8::1]/", "2001:db8::1 8006"),
    ] {
        assert_eq!(a(typed).as_deref(), Ok(read), "{typed}");
    }
    assert_eq!(address("pve:x"), Err(Wrong::Port));
    assert_eq!(address("http://pve:8006"), Err(Wrong::Host));
    assert_eq!(address("ssh://pve"), Err(Wrong::Host));
}

#[cfg(target_os = "macos")]
impl Workspace {
    /// Made-up servers and machines for `picture_tests`; nothing is asked.
    pub(in super::super) fn virt_for_picture(
        &mut self,
        page: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_virt(window, cx);
        let sheet = self.sheet.as_ref().expect("the sheet").view.clone();
        let v = sheet.downcast::<View>().expect("the Proxmox sheet");
        v.update(cx, |v, cx| {
            let fill = move |v: &mut View, (): (), _: &mut Context<View>| {
                let s = &mut v.s;
                s.servers = vec![server("lab", None), server("shop", Some("prod"))];
                (s.trouble, s.asking) = (None, false);
                match page {
                    "guests" => {
                        s.page = Page::Guests;
                        s.server = Some(server("lab", None));
                        s.inventory = myxterm_virt::fake::inventory(
                            r#"{"data":[{"type":"node","node":"pve-1","status":"online"},{"type":"node","node":"pve-2","status":"offline"},
                            {"type":"qemu","node":"pve-1","vmid":165,"name":"web","status":"running","maxcpu":2,"maxmem":1073741824},
                            {"type":"qemu","node":"pve-1","vmid":170,"name":"a-machine-with-quite-a-long-name-for-a-row","status":"paused"},
                            {"type":"lxc","node":"pve-1","vmid":166,"name":"dns","status":"stopped","tags":"lab;prod"}]}"#,
                        );
                        let web = s.inventory.guests[0].id.clone();
                        s.addresses.insert(web, vec![says("192.0.2.7", false)]);
                    }
                    "certificate" => {
                        s.page = Page::Certificate;
                        s.server = Some(server("lab", None));
                        s.stopped = Some(Stopped {
                            trusted: None,
                            now: Box::new(CertInfo {
                                subject: "CN=pve.example.test, OU=PVE Cluster Node, O=Proxmox Virtual Environment".into(),
                                issuer: "CN=Proxmox Virtual Environment".into(),
                                sans: vec![HOST.into()],
                                not_before: Some(1_750_000_000),
                                not_after: Some(1_810_000_000),
                                sha256: [0xa7; 32],
                                error: "unknown issuer".into(),
                            }),
                            trust: false,
                            since: Instant::now(),
                        });
                    }
                    _ => {}
                }
            };
            v.ask(async {}, fill, cx);
        });
    }
}
