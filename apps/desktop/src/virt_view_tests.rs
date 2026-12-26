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

/// VM 165 "web" runs until it is stopped; container 166 "dns" with the tag prod is off.
fn proxmox() -> Fake {
    let runs = Mutex::new(true);
    fake(move |what| {
        let mut runs = runs.lock().unwrap();
        let data = |d: &str| (200, format!("{{\"data\":{d}}}"));
        let state = if *runs { "running" } else { "stopped" };
        match what {
            w if w.starts_with(LIST) => data(&format!(
                r#"[{{"type":"node","node":"pve-1","status":"online"}},
                 {{"type":"qemu","node":"pve-1","vmid":165,"name":"web","status":"{state}","maxcpu":2,"maxmem":1073741824}},
                 {{"type":"lxc","node":"pve-1","vmid":166,"name":"dns","status":"stopped","tags":"lab;prod"}}]"#
            )),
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

fn posts(host: &Fake) -> Vec<String> {
    let mut v = host.asked();
    v.retain(|a| a.starts_with("POST"));
    v
}

#[test]
fn nothing_is_sent_before_the_certificate_is_trusted() {
    in_profile(&format!("{CHILD}guests_child"));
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

    keys("enter", cx);
    until(&v, cx, stopped);
    // The Enter on its way decides nothing; the next one is Close.
    keys("enter", cx);
    v.read_with(cx, |v, _| assert_eq!(v.s.page, Page::Certificate));
    wait(cx);
    keys("enter", cx);
    v.read_with(cx, |v, _| assert_eq!(v.s.page, Page::Servers));
    keys("enter", cx);
    until(&v, cx, stopped);
    wait(cx);
    assert_eq!(host.asked(), [""; 0], "the token waited");
    keys("tab enter", cx);
    until(&v, cx, |v| !v.s.inventory.guests.is_empty());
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

    // Another certificate than the trusted one: a stop, and no way to trust it here.
    let pins = crate::rdp_view::pins_path().expect("a pin file");
    PinStore::open(&pins)
        .and_then(|mut p| p.replace(PIN_SCOPE, HOST, PROXMOX_PORT, CertPin([7; 32])))
        .expect("pinned");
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
    };
    let rel = crate::ssh_tab::release_to(&s.credential, &to(HOST)).expect("the secret");
    assert_eq!(rel.secret.expose(), SECRET.as_bytes());
    assert!(
        crate::ssh_tab::release_to(&s.credential, &to("other.example.test")).is_err(),
        "for this host only"
    );
    // Removed only after the question, the secret too.
    press("virt-remove", cx);
    wait(cx);
    press("list-sheet-do", cx);
    until(&v, cx, |v| v.said.is_some() && v.s.servers.is_empty());
    assert!(crate::ssh_tab::release_to(&s.credential, &to(HOST)).is_err());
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
}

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
                        s.addresses.insert(web, vec!["192.0.2.7".parse().expect("one")]);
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
