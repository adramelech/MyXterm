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

/// BUG-284: the list is seconds behind; a guest that was just started or stopped is asked itself. One that says nothing, or
/// is another one by now, keeps the list's word.
#[test]
fn a_guest_that_was_touched_is_asked_itself() {
    let f = fake(|what| match what {
        w if w.contains("/165/status/current") => (
            200,
            r#"{"data":{"name":"web","status":"QQ"}}"#.replace("QQ", "paused"),
        ),
        w if w.contains("/status/current") => (500, String::new()),
        _ => (200, LIST.into()),
    });
    let c = f.client(Some(f.pin));
    let all = c.inventory().unwrap().guests;
    let web = all.iter().find(|g| g.name == "web").expect("web");
    let other = all.iter().find(|g| g.name != "web").expect("another");
    assert_ne!(web.state, State::Paused);
    let t = |g: &Guest, name: &str| (g.id.clone(), name.to_owned());
    let state = |c: &Client, touched: &[(GuestId, String)], id: &GuestId| {
        let all = c.inventory_after(touched).unwrap().guests;
        all.iter().find(|g| g.id == *id).unwrap().state.clone()
    };
    let both = [t(other, &other.name), t(web, "web")];
    assert_eq!(state(&c, &both, &web.id), State::Paused);
    assert_eq!(state(&c, &both, &other.id), other.state);
    assert_eq!(state(&c, &[t(web, "mail")], &web.id), web.state);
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

/// VM 165 "web", which runs when `runs`; its console says `RFB` first.
fn with_console(runs: bool, socket: u16) -> Fake {
    fake(move |what| match what {
        w if w.contains("/status/current") => {
            let state = if runs { "running" } else { "stopped" };
            (
                200,
                format!(r#"{{"data":{{"name":"web","status":"{state}"}}}}"#),
            )
        }
        w if w.contains("/vncproxy?") => (
            200,
            r#"{"data":{"port":"5901","ticket":"PVEVNC:6A::b+/=","password":"p4ss","user":"ops"}}"#
                .into(),
        ),
        w if w.contains("/vncwebsocket?") && matches!(socket, 101 | 102) => {
            (socket, "RFB 003.008\n".into())
        }
        _ => (socket, r#"{"message":"no such ticket\n"}"#.into()),
    })
}

#[test]
fn a_console_carries_the_machines_bytes_both_ways() {
    use std::io::{Read as _, Write as _};
    let f = with_console(true, 101);
    let c = f.client(Some(f.pin));
    let g = guest("pve-1", Form::Machine, 165);
    let mut k = c.console(&g, "web").unwrap();
    assert_eq!(k.password.as_str(), "p4ss");
    assert_eq!(
        f.asked(),
        [
            "GET /api2/json/nodes/pve-1/qemu/165/status/current",
            "POST /api2/json/nodes/pve-1/qemu/165/vncproxy?websocket=1&generate-password=1",
            "GET /api2/json/nodes/pve-1/qemu/165/vncwebsocket?port=5901&vncticket=PVEVNC%3A6A%3A%3Ab%2B%2F%3D",
        ]
    );
    let mut first = [0; 13];
    k.from.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"RFB 003.008\n!", "and the answer to its ping");
    let long = vec![7; 20_000];
    k.to.write_all(&long).unwrap();
    let mut back = vec![0; long.len()];
    k.from.read_exact(&mut back).unwrap();
    assert!(back == long);
    k.to.write_all(b"quit").unwrap();
    assert_eq!(k.from.read(&mut back).unwrap(), 0, "its end");

    // Ended from here: the reader doesn't wait for ever, and nothing more goes out.
    let mut k = c.console(&g, "web").unwrap();
    k.from.read_exact(&mut first).unwrap();
    k.stop.stop();
    assert_eq!(k.from.read(&mut back).unwrap(), 0);
    let sent = (0..100).try_for_each(|_| {
        std::thread::sleep(std::time::Duration::from_millis(5));
        k.to.write_all(b"x")
    });
    assert!(sent.is_err());
}

/// REG-264: a console opens only for the running guest that was picked, over the trusted certificate.
#[test]
fn a_console_is_only_that_of_the_picked_guest() {
    let g = guest("pve-1", Form::Machine, 165);
    let (up, down) = (with_console(true, 101), with_console(false, 101));
    let err = |f: &Fake, pin, name: &str| f.client(pin).console(&g, name).err().unwrap();
    assert_eq!(err(&up, Some(up.pin), "db"), Trouble::NotTheSame);
    assert_eq!(err(&down, Some(down.pin), "web"), Trouble::NotRunning);
    assert!(matches!(err(&up, None, "web"), Trouble::Untrusted(_)));
    assert!(!up.asked().iter().any(|a| a.contains("vnc")));
    // A container: nothing is even asked.
    let (ct, f) = (
        guest("pve-1", Form::Container, 165),
        with_console(true, 101),
    );
    let no = f.client(Some(f.pin)).console(&ct, "web").err().unwrap();
    assert!(matches!(no, Trouble::Refused(_)) && f.asked().is_empty());
    // The server answers but doesn't turn the connection.
    let no = with_console(true, 401);
    assert!(!matches!(
        err(&no, Some(no.pin), "web"),
        Trouble::NotUnderstood
    ));
    let odd = with_console(true, 200);
    assert_eq!(err(&odd, Some(odd.pin), "web"), Trouble::NotUnderstood);
    // It turns it, but not for the key that was sent.
    let odd = with_console(true, 102);
    assert_eq!(err(&odd, Some(odd.pin), "web"), Trouble::NotUnderstood);
}

/// The console of a guest of a real server that is running: MYX_PVE_CONSOLE is its number (see the test above for the
/// other variables). Only its first words are read; no key is sent to it. MYX_IDLE: seconds without a word from either
/// side, after which the server must still answer.
#[test]
#[ignore = "needs a Proxmox server, its token and a running guest in the environment"]
fn lab_a_real_console() {
    use std::io::{Read as _, Write as _};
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
    let c = Client::new(at(Some(pin)), token());
    let all = c.inventory().expect("list").guests;
    let number: u32 = var("MYX_PVE_CONSOLE").parse().expect("a number");
    let g = all.iter().find(|g| g.id.number() == number).expect("there");
    if g.state != State::Running {
        println!("{number} is off: {:?}", c.console(&g.id, &g.name).err());
        return;
    }
    let start = std::time::Instant::now();
    let mut k = c.console(&g.id, &g.name).expect("a console");
    let mut first = [0; 12];
    k.from.read_exact(&mut first).expect("its first words");
    println!(
        "{number}: {:?} after {:?}, a password of {} characters",
        String::from_utf8_lossy(&first),
        start.elapsed(),
        k.password.len()
    );
    if let Ok(idle) = var("MYX_IDLE").parse() {
        std::thread::sleep(std::time::Duration::from_secs(idle));
        k.to.write_all(b"RFB 003.008\n").expect("still open");
        let mut kinds = [0; 2];
        k.from.read_exact(&mut kinds).expect("an answer");
        println!("{number}: after {idle} s it answers {kinds:?}");
    }
    k.stop.stop();
    assert_eq!(k.from.read(&mut first).unwrap_or(0), 0);
}
