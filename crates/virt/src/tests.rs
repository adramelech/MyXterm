use super::fake::{Fake, HOST, fake};
use super::*;

const SECRET: &str = "0b6f5e8c-1111-4222-8333-944455556666";

trait Asked {
    fn client(&self, pin: Option<CertPin>) -> Client;
}

impl Asked for Fake {
    fn client(&self, pin: Option<CertPin>) -> Client {
        let at = At {
            kind: Kind::Proxmox,
            host: HOST.into(),
            port: 8006,
            // Nobody else's word counts here, so the test says the same on every computer.
            trust: Trust::Roots(vec![other_root()]),
            pin,
            connect_to: Some(self.addr),
        };
        Client::new(at, Token::new("ops@pve!myxterm", SECRET).unwrap())
    }
}

fn other_root() -> rustls::pki_types::CertificateDer<'static> {
    let key = rcgen::KeyPair::generate().unwrap();
    let mut p = rcgen::CertificateParams::new(vec![]).unwrap();
    p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    p.self_signed(&key).unwrap().der().clone()
}

/// What a real server said, shortened, with rows no server should send.
const LIST: &str = r#"{"data":[
 {"type":"node","node":"pve-2","status":"offline"},{"type":"node","node":"pve-1","status":"online","maxcpu":16},
 {"type":"storage","node":"pve-1","storage":"local"},
 {"type":"qemu","node":"pve-1","vmid":165,"name":"web","status":"running","template":0,"tags":"lab;web","maxcpu":2,"maxmem":2147483648,"uptime":90,"cpu":0.01},
 {"type":"lxc","node":"pve-1","vmid":"166","name":"dns","status":"stopped","lock":"backup"},
 {"type":"qemu","node":"pve-2","vmid":101,"status":"unknown"},
 {"type":"qemu","node":"pve-1","vmid":900,"name":"tpl","status":"stopped","template":1},
 {"type":"qemu","node":"../x","vmid":102,"name":"a","status":"running"},
 {"type":"qemu","node":"pve-1","vmid":7,"name":"b","status":"running"},
 {"type":"qemu","node":"pve-1","vmid":165.9,"name":"b","status":"running"},{"type":"qemu","node":"pve-1","vmid":"+168","name":"b"},
 {"type":"qemu","node":"pve-1","vmid":"1/../","name":"b","status":"running"},
 {"type":"qemu","node":"pve-1","vmid":167,"name":"x\u202e\u001b[2Jy","status":"od\u0007d"},
 {"type":3}, null]}"#;

fn guest(node: &str, form: Form, number: u32) -> GuestId {
    GuestId {
        node: node.into(),
        form,
        number,
    }
}

#[test]
fn the_list_is_read_and_odd_rows_are_not() {
    let i = proxmox::read_for_tests(LIST);
    let nodes: Vec<_> = i
        .nodes
        .iter()
        .map(|n| (n.name.as_str(), n.online))
        .collect();
    assert_eq!(nodes, [("pve-1", true), ("pve-2", false)]);
    let g: Vec<_> = (i.guests.iter())
        .map(|g| (g.id.node(), g.id.number(), g.name.as_str(), g.state.clone()))
        .collect();
    assert_eq!(
        g,
        [
            ("pve-1", 165, "web", State::Running),
            ("pve-1", 166, "dns", State::Stopped),
            ("pve-1", 167, "x[2Jy", State::Other("odd".into())),
            ("pve-2", 101, "", State::Unknown),
        ]
    );
    let (web, dns) = (&i.guests[0], &i.guests[1]);
    assert_eq!(
        (web.id.form(), dns.id.form()),
        (Form::Machine, Form::Container)
    );
    assert_eq!(
        (web.tags.join(" "), web.processors, web.memory, web.uptime),
        ("lab web".into(), 2, 2 << 30, 90)
    );
    assert_eq!(dns.lock, "backup");
}

#[test]
fn addresses_somebody_can_connect_to_come_first() {
    let qemu = r#"[{"name":"lo","ip-addresses":[{"ip-address":"127.0.0.1"},{"ip-address":"::1"}]},
      {"name":"docker0","ip-addresses":[{"ip-address":"172.17.0.1"}]},{"name":"x"},
      {"name":"eth0","ip-addresses":[{"ip-address":"fe80::1"},{"ip-address":"2001:db8::5"},{"ip-address":"192.0.2.5"},{"ip-address":"-oProxyCommand=x"},
       {"ip-address":"::ffff:127.0.0.1"},{"ip-address":"::ffff:169.254.1.1"},{"ip-address":"255.255.255.255"},{"ip-address":"224.0.0.1"},
       {"ip-address":"ff02::1"},{"ip-address":"0.0.0.1"},{"ip-address":"::ffff:192.0.2.5"}]}]"#;
    let ips: Vec<_> = (proxmox::usable_for_tests(qemu).iter())
        .map(|a| (a.ip.to_string(), a.inner))
        .collect();
    let of = |ip: &str, inner| (ip.to_owned(), inner);
    assert_eq!(
        ips,
        [
            of("192.0.2.5", false),
            of("2001:db8::5", false),
            of("172.17.0.1", true)
        ]
    );
    let old = r#"[{"name":"lo","inet":"127.0.0.1/8"},{"name":"eth0","inet":"192.0.2.7/24","inet6":"fe80::2/64"}]"#;
    assert_eq!(
        proxmox::usable_for_tests(old),
        [Address {
            ip: "192.0.2.7".parse().unwrap(),
            inner: false
        }]
    );
}

/// REG-263: the certificate decides before the token is sent; a changed one is a stop.
#[test]
fn nothing_is_sent_to_a_server_whose_certificate_is_not_trusted() {
    let f = fake(|_| (200, LIST.into()));
    match f.client(None).inventory() {
        Err(Trouble::Untrusted(info)) => assert_eq!(info.sha256, f.pin.0),
        other => panic!("{other:?}"),
    }
    let g = guest("pve-1", Form::Machine, 165);
    match f.client(Some(CertPin([7; 32]))).act(&g, "web", Act::Stop) {
        Err(Trouble::Changed { trusted, now }) => {
            assert_eq!((trusted, now.sha256), ([7; 32], f.pin.0));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(f.asked(), Vec::<String>::new());
    assert_eq!(f.client(Some(f.pin)).inventory().unwrap().guests.len(), 4);
    let head = f.heard.lock().unwrap()[0].to_lowercase();
    assert!(head.contains(&format!(
        "authorization: pveapitoken=ops@pve!myxterm={SECRET}\r\n"
    )));
    assert!(head.contains("host: pve.example.test:8006\r\n"));
}

#[test]
fn refusals_are_told_apart_and_a_redirect_is_not_followed() {
    let of = |status: u16, body: &'static str| {
        let f = fake(move |_| (status, body.into()));
        let r = f.client(Some(f.pin)).inventory().unwrap_err();
        assert_eq!(f.asked().len(), 1);
        r
    };
    assert_eq!(of(401, ""), Trouble::Token);
    assert_eq!(
        of(
            403,
            "{\"message\":\"Permission check failed (/vms/199, VM.PowerMgmt)\\n\",\"data\":null}"
        ),
        Trouble::NotAllowed("Permission check failed (/vms/199, VM.PowerMgmt)".into())
    );
    assert_eq!(of(302, ""), Trouble::NotUnderstood);
    assert_eq!(of(200, "<html>"), Trouble::NotUnderstood);
    assert_eq!(of(200, "{\"data\":null}"), Trouble::NotUnderstood);
    assert_eq!(of(500, "x\u{1b}"), Trouble::Refused("HTTP 500".into()));
    let gone = At {
        connect_to: Some("127.0.0.1:1".parse().unwrap()),
        ..fake(|_| (0, String::new())).client(None).at
    };
    let c = Client::new(gone, Token::new("ops@pve!myxterm", SECRET).unwrap());
    assert!(matches!(c.inventory(), Err(Trouble::NoServer(_))));
}

const TASK: &str = "UPID:pve-1:000BBC93:053818FE:6B2FF519:qmstop:165:ops@pve!myxterm:";

/// REG-264: a guest is touched only while its number still belongs to the one that was shown, and once.
#[test]
fn an_act_is_for_the_guest_that_was_shown_and_is_sent_once() {
    let serve = |name: &'static str, end: &'static str| {
        fake(move |what| match what {
            w if w.ends_with("/status/current") => {
                (200, format!(r#"{{"data":{{"name":"{name}"}}}}"#))
            }
            w if w.starts_with("POST ") => (200, format!(r#"{{"data":"{TASK}"}}"#)),
            _ => (
                200,
                format!(r#"{{"data":{{"status":"stopped","exitstatus":"{end}"}}}}"#),
            ),
        })
    };
    let g = guest("pve-1", Form::Machine, 165);
    let f = serve("web", "OK");
    assert_eq!(
        f.client(Some(f.pin)).act(&g, "web", Act::Stop),
        Ok(Done::Well)
    );
    assert_eq!(
        f.asked(),
        [
            "GET /api2/json/nodes/pve-1/qemu/165/status/current".to_owned(),
            "POST /api2/json/nodes/pve-1/qemu/165/status/stop".into(),
            format!("GET /api2/json/nodes/pve-1/tasks/{TASK}/status"),
        ]
    );
    let f = serve("web", "VM quit/powerdown failed - got timeout");
    assert_eq!(
        f.client(Some(f.pin)).act(&g, "web", Act::Shutdown),
        Ok(Done::Failed(
            "VM quit/powerdown failed - got timeout".into()
        ))
    );
    let f = serve("mail", "OK");
    assert_eq!(
        f.client(Some(f.pin)).act(&g, "web", Act::Stop),
        Err(Trouble::NotTheSame)
    );
    assert_eq!(f.asked().len(), 1, "asked, not touched");
    // The answer is lost: nobody knows, and it isn't sent again.
    let f = fake(|w| match w.starts_with("POST ") {
        true => (0, String::new()),
        false => (200, r#"{"data":{"name":"web"}}"#.into()),
    });
    assert_eq!(
        f.client(Some(f.pin)).act(&g, "web", Act::Start),
        Err(Trouble::Unsure)
    );
    assert_eq!(
        f.asked().iter().filter(|w| w.starts_with("POST")).count(),
        1
    );
}

/// Review S3 and S4: after the request was sent nothing says "not done" that can't know; before it, a refusal keeps the
/// server's own words.
#[test]
fn an_answer_that_cannot_be_read_is_not_told_as_not_done() {
    let of = |now: (u16, &'static str), post: (u16, &'static str)| {
        let f = fake(move |w| {
            let (status, body) = if w.starts_with("POST ") { post } else { now };
            (status, body.into())
        });
        let r = (f.client(Some(f.pin))).act(&guest("pve-1", Form::Machine, 165), "web", Act::Stop);
        let posts = f.asked().iter().filter(|w| w.starts_with("POST")).count();
        (r, posts)
    };
    let web = (200, r#"{"data":{"name":"web","vmid":165}}"#);
    for body in ["<html>", r#"{"data":7}"#, "{}", ""] {
        assert_eq!(of(web, (200, body)), (Ok(Done::StillAtIt), 1), "{body}");
    }
    for status in [302, 404] {
        assert_eq!(of(web, (status, "")), (Err(Trouble::Unsure), 1));
    }
    let gone = (500, r#"{"message":"Configuration file does not exist\n"}"#);
    let refused = Trouble::Refused("Configuration file does not exist".into());
    assert_eq!(of(gone, web), (Err(refused), 0));
    let other = (200, r#"{"data":{"name":"web","vmid":"166"}}"#);
    assert_eq!(of(other, web), (Err(Trouble::NotTheSame), 0));
}

#[test]
fn guests_without_an_agent_do_not_hold_up_the_others() {
    let f = fake(|w| match w {
        w if w.contains("/qemu/165/agent/") => (
            200,
            r#"{"data":{"result":[{"name":"eth0","ip-addresses":[{"ip-address":"192.0.2.5"}]}]}}"#
                .into(),
        ),
        w if w.contains("/lxc/166/interfaces") => (
            200,
            r#"{"data":[{"name":"eth0","inet":"192.0.2.6/24"}]}"#.into(),
        ),
        w if w.contains("/qemu/167/") => (0, String::new()),
        _ => (
            500,
            r#"{"message":"QEMU guest agent is not running\n","data":null}"#.into(),
        ),
    });
    let ids = [
        guest("pve-1", Form::Machine, 160),
        guest("pve-1", Form::Machine, 165),
        guest("pve-1", Form::Container, 166),
    ];
    let mut got = Vec::new();
    f.client(Some(f.pin))
        .addresses(&ids, |g, ips| got.push((g.number(), ips[0].ip.to_string())));
    got.sort();
    assert_eq!(
        got,
        [(165, "192.0.2.5".to_owned()), (166, "192.0.2.6".into())]
    );
}

#[test]
fn details_are_checked_and_the_secret_is_in_no_debug_text() {
    for good in ["root@pam!x", "a.b@corp@ad!my-token_1"] {
        assert!(Token::new(good, SECRET).is_ok(), "{good}");
    }
    for bad in [
        "root@pam",
        "root!x",
        "@pam!x",
        "a b@pam!x",
        "a@pam!x=y",
        "a@pam!x\r\nX: y",
        "a:b@pam!x",
    ] {
        assert!(
            matches!(Token::new(bad, SECRET), Err(Wrong::Token)),
            "{bad}"
        );
    }
    for bad in [
        "",
        "short",
        "a\r\nX: yyyyyyyy",
        "\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}",
    ] {
        assert!(
            matches!(Token::new("root@pam!x", bad), Err(Wrong::Secret)),
            "{bad:?}"
        );
    }
    let f = fake(|_| (401, String::new()));
    let text = format!("{:?} {:?}", f.client(None), f.client(None).inventory());
    assert!(!text.contains(SECRET), "{text}");
    for (host, ok) in [
        ("pve.lan", true),
        ("192.0.2.1", true),
        ("fd00::1", true),
        ("a/b", false),
        ("a:1", false),
        ("", false),
        ("-x", false),
        ("a..b", false),
    ] {
        assert_eq!(is_host(host), ok, "{host}");
    }
}

/// A real server: MYX_PVE_HOST, MYX_PVE_TOKEN, MYX_PVE_SECRET. MYX_PVE_ACT names the guests to start and stop, as
/// "165 166"; no other one is touched, and only guests of MYX_PVE_ADDRESSES ("from-to") are asked for addresses.
#[test]
#[ignore = "needs a Proxmox server and its token in the environment"]
fn lab_a_real_server() {
    let var = |n: &str| std::env::var(n).unwrap_or_default();
    let at = |pin| At {
        kind: Kind::Proxmox,
        host: var("MYX_PVE_HOST"),
        port: PROXMOX_PORT,
        trust: Trust::Platform,
        pin,
        connect_to: None,
    };
    let token = || Token::new(&var("MYX_PVE_TOKEN"), &var("MYX_PVE_SECRET")).expect("a token");
    let pin = match Client::new(at(None), token()).inventory() {
        Err(Trouble::Untrusted(info)) => CertPin(info.sha256),
        other => panic!("its certificate should be its own: {other:?}"),
    };
    let wrong = Client::new(at(Some(CertPin([1; 32]))), token()).inventory();
    assert!(matches!(wrong, Err(Trouble::Changed { .. })), "{wrong:?}");
    let bad = Token::new(
        &var("MYX_PVE_TOKEN"),
        "00000000-0000-0000-0000-000000000000",
    )
    .unwrap();
    let r = Client::new(at(Some(pin)), bad).inventory();
    assert_eq!(r, Err(Trouble::Token));
    println!("certificate: untrusted at first, a wrong pin stops, a wrong token is told");

    let c = Client::new(at(Some(pin)), token());
    let start = std::time::Instant::now();
    let all = c.inventory().expect("list");
    println!(
        "{} nodes, {} guests in {:?}",
        all.nodes.len(),
        all.guests.len(),
        start.elapsed()
    );
    let range = var("MYX_PVE_ADDRESSES");
    let (from, to) = range.split_once('-').expect("from-to");
    let (from, to): (u32, u32) = (from.parse().unwrap(), to.parse().unwrap());
    let ask: Vec<GuestId> = (all.guests.iter())
        .filter(|g| g.state == State::Running && (from..=to).contains(&g.id.number()))
        .map(|g| g.id.clone())
        .collect();
    let mut n = 0;
    let start = std::time::Instant::now();
    c.addresses(&ask, |_, _| n += 1);
    println!(
        "{n} of {} running guests gave addresses in {:?}",
        ask.len(),
        start.elapsed()
    );
    for number in var("MYX_PVE_ACT")
        .split_whitespace()
        .map(|n| n.parse::<u32>().unwrap())
    {
        let find = || {
            let all = c.inventory().unwrap().guests;
            all.into_iter()
                .find(|g| g.id.number() == number)
                .expect("there")
        };
        let g = find();
        assert_eq!(g.state, State::Stopped, "only a stopped one is tried");
        assert_eq!(
            c.act(&g.id, "another name", Act::Start),
            Err(Trouble::NotTheSame)
        );
        println!("{number} start: {:?}", c.act(&g.id, &g.name, Act::Start));
        println!("{number} is {:?}", c.act(&g.id, &g.name, Act::Start));
        if g.id.form() == Form::Container {
            std::thread::sleep(std::time::Duration::from_secs(8));
            let mut got = 0;
            c.addresses(std::slice::from_ref(&g.id), |_, ips| got = ips.len());
            println!("{number} has {got} addresses");
            println!(
                "{number} shutdown: {:?}",
                c.act(&g.id, &g.name, Act::Shutdown)
            );
        } else {
            println!("{number} stop: {:?}", c.act(&g.id, &g.name, Act::Stop));
        }
    }
}
