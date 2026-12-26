//! Against a real Remote Desktop Gateway (PROTO-106). Ignored by default, and it needs a gateway of your own; nothing here
//! has a default address, name or password, and none is printed.
//!
//! `MYXTERM_RDG_ADDRESS` host:port that is dialled (a port forward, say); `MYXTERM_RDG_NAME` the gateway's name (certificate,
//! Host header, always as port 443); `MYXTERM_RDG_USER` / `_PASSWORD`; `MYXTERM_RDG_COMPUTER` name:port as the gateway knows the computer;
//! `MYXTERM_RDG_COMPUTER_USER` / `_COMPUTER_PASSWORD` (default: the gateway's). Certificates that the system doesn't trust
//! are pinned for the run. Each test says which more it takes.

use myxterm_rdp::proto::{
    ClipboardMode, Command, ConnectRequest, Event, FailKind, FailPhase, GatewayLimits,
    GatewayRequest, NlaPolicy, SecretText, SoundMode,
};
use myxterm_rdp::{Client, Update};
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

fn var(name: &str) -> Option<String> {
    std::env::var(format!("MYXTERM_RDG_{name}")).ok()
}

fn need(name: &str) -> String {
    var(name).unwrap_or_else(|| panic!("MYXTERM_RDG_{name} is not set"))
}

fn host_port(s: &str) -> (String, u16) {
    let (h, p) = s.rsplit_once(':').expect("name:port");
    (h.into(), p.parse().expect("a port"))
}

/// One connection: what it is asked to do, changed by each test.
#[derive(Clone)]
struct Case {
    user: String,
    password: Zeroizing<String>,
    computer: String,
    gateway_pin: Option<[u8; 32]>,
    accept: bool,
    /// How long the desktop stays up once it has pixels, and whether the mouse moves meanwhile.
    stay: Duration,
    mouse: bool,
}

impl Case {
    fn new() -> Case {
        Case {
            user: need("USER"),
            password: need("PASSWORD").into(),
            computer: need("COMPUTER"),
            gateway_pin: None,
            accept: true,
            stay: Duration::from_secs(3),
            mouse: true,
        }
    }

    fn request(&self, pin: Option<[u8; 32]>) -> ConnectRequest {
        let split = |u: &str| match u.split_once('\\') {
            Some((d, u)) => (d.to_string(), u.to_string()),
            None => (String::new(), u.to_string()),
        };
        let (address_host, address_port) = host_port(&need("ADDRESS"));
        let (server_name, target_port) = host_port(&self.computer);
        let (gw_domain, gw_user) = split(&self.user);
        let (domain, username) = split(&var("COMPUTER_USER").unwrap_or_else(|| self.user.clone()));
        ConnectRequest {
            address_host,
            address_port,
            server_name,
            width: 1280,
            height: 800,
            scale: 100,
            policy: NlaPolicy::Require,
            pin,
            username,
            domain,
            legacy_graphics: false,
            clipboard: ClipboardMode::Text,
            folders: Vec::new(),
            sound: SoundMode::Off,
            gateway: Some(GatewayRequest {
                host: need("NAME"),
                port: 443,
                target_port,
                pin: self.gateway_pin,
                username: gw_user,
                domain: gw_domain,
            }),
        }
    }
}

#[derive(Debug, Default)]
struct Seen {
    gateway_asked: usize,
    computer_asked: usize,
    consent: Option<String>,
    limits: Option<GatewayLimits>,
    gateway_changed: bool,
    connected: bool,
    drawn: bool,
    stayed: Duration,
    failed: Option<(FailKind, FailPhase, String)>,
    exited: Option<Option<String>>,
}

impl Seen {
    /// The card's details, for the log.
    fn print(&self, name: &str) {
        eprintln!(
            "{name}: gateway asked {}, computer asked {}, limits {:?}, connected {}, drawn {}, up {:.0?}, failed {:?}, exit {:?}",
            self.gateway_asked,
            self.computer_asked,
            self.limits,
            self.connected,
            self.drawn,
            self.stayed,
            self.failed,
            self.exited
        );
        if let Some(t) = &self.consent {
            eprintln!(
                "  message: {} characters, {} lines",
                t.chars().count(),
                t.lines().count()
            );
        }
    }

    #[track_caller]
    fn refused(&self, kind: FailKind) {
        let (k, phase, m) = self.failed.as_ref().expect("a refusal");
        assert_eq!((*k, *phase), (kind, FailPhase::Gateway), "{m}");
        assert_eq!(
            self.computer_asked, 0,
            "the computer's password is not asked for"
        );
    }
}

fn start(req: ConnectRequest) -> (Client, Receiver<()>) {
    let (tx, rx) = channel();
    let c = Client::spawn(
        Path::new(env!("CARGO_BIN_EXE_myxterm-rdp-engine")),
        req,
        Box::new(move || {
            let _ = tx.send(());
        }),
    )
    .expect("spawn engine");
    (c, rx)
}

/// Runs the case, pinning what is untrusted for this run (at most the two certificates).
fn run(case: &Case) -> Seen {
    let mut case = case.clone();
    let mut pin = None;
    loop {
        let (seen, untrusted, untrusted_gateway) = once(&case, pin);
        match (untrusted, untrusted_gateway) {
            (_, Some(p)) if case.gateway_pin.is_none() => {
                assert_eq!(seen.gateway_asked, 0, "nothing before the certificate");
                case.gateway_pin = Some(p);
            }
            (Some(p), _) if pin.is_none() => pin = Some(p),
            _ => return seen,
        }
    }
}

type Pin = Option<[u8; 32]>;

fn once(case: &Case, pin: Pin) -> (Seen, Pin, Pin) {
    let (c, rx) = start(case.request(pin));
    let mut seen = Seen::default();
    let (mut untrusted, mut untrusted_gateway) = (None, None);
    let begun = Instant::now();
    let mut up: Option<Instant> = None;
    let (mut leaving, mut x) = (false, 10);
    while seen.exited.is_none() {
        assert!(
            up.is_some() || begun.elapsed() < Duration::from_secs(120),
            "no end after two minutes: {seen:?}"
        );
        let _ = rx.recv_timeout(Duration::from_millis(200));
        let mut batch = Vec::new();
        c.poll(&mut batch);
        for u in batch {
            match u {
                Update::Event(Event::NeedGatewayPassword { nonce }) => {
                    seen.gateway_asked += 1;
                    c.send(&Command::GatewayPassword {
                        nonce,
                        secret: SecretText(case.password.clone()),
                    });
                }
                Update::Event(Event::NeedPassword { nonce, .. }) => {
                    seen.computer_asked += 1;
                    let own = var("COMPUTER_PASSWORD").map(Zeroizing::new);
                    c.send(&Command::Password {
                        nonce,
                        secret: SecretText(own.unwrap_or_else(|| case.password.clone())),
                        blank: false,
                    });
                }
                Update::Event(Event::GatewayConsent { nonce, text }) => {
                    seen.consent = Some(text);
                    c.send(&Command::GatewayConsent {
                        nonce,
                        accept: case.accept,
                    });
                }
                Update::Event(Event::GatewayLimits(l)) => seen.limits = Some(l),
                Update::Event(Event::GatewayCertUntrusted(i)) => untrusted_gateway = Some(i.sha256),
                Update::Event(Event::CertUntrusted(i)) => untrusted = Some(i.sha256),
                Update::Event(Event::GatewayCertChanged { .. }) => seen.gateway_changed = true,
                Update::Event(Event::Connected { .. }) => seen.connected = true,
                Update::Event(Event::Failed {
                    kind,
                    phase,
                    message,
                }) => seen.failed = Some((kind, phase, message)),
                Update::Exited(why) => seen.exited = Some(why.map(|w| format!("{w:?}"))),
                _ => {}
            }
        }
        if !seen.drawn && seen.connected {
            seen.drawn = c.with_framebuffer(|fb| {
                !fb.take_damage().is_empty()
                    && (fb.data().as_chunks::<4>().0.iter()).any(|p| p[0] | p[1] | p[2] != 0)
            });
            if seen.drawn {
                up = Some(Instant::now());
            }
        }
        if let Some(up) = up {
            seen.stayed = up.elapsed();
            if case.mouse && !leaving {
                x = 10 + (x + 7) % 600;
                c.send(&Command::MouseMove { x, y: 300 });
            }
            if seen.stayed >= case.stay && !leaving {
                leaving = true;
                c.disconnect();
            }
        }
    }
    (seen, untrusted, untrusted_gateway)
}

/// `MYXTERM_RDG_USERS`: more spellings of the same account, separated by commas (`NAME\user`, `user@name`).
#[test]
#[ignore = "needs a gateway: MYXTERM_RDG_*"]
fn signs_in_and_draws() {
    let mut users = vec![need("USER")];
    users.extend(
        var("USERS")
            .iter()
            .flat_map(|u| u.split(',').map(String::from)),
    );
    for (i, user) in users.into_iter().enumerate() {
        let seen = run(&Case {
            user,
            ..Case::new()
        });
        seen.print(&format!("spelling {i}"));
        assert!(seen.drawn && seen.failed.is_none());
        assert_eq!((seen.gateway_asked, seen.computer_asked), (1, 1));
        assert_eq!(seen.exited, Some(None), "a clean end");
    }
}

#[test]
#[ignore = "needs a gateway: MYXTERM_RDG_*"]
fn a_wrong_password_is_the_gateways_refusal() {
    let seen = run(&Case {
        password: Zeroizing::new("not-this-one".into()),
        ..Case::new()
    });
    seen.print("wrong password");
    assert_eq!(seen.gateway_asked, 1, "sent once");
    seen.refused(FailKind::Authentication);
}

#[test]
#[ignore = "needs a gateway: MYXTERM_RDG_*"]
fn a_changed_certificate_stops_before_the_password() {
    let seen = run(&Case {
        gateway_pin: Some([0x5A; 32]),
        ..Case::new()
    });
    seen.print("changed certificate");
    assert!(seen.gateway_changed && seen.gateway_asked == 0);
}

/// `MYXTERM_RDG_FORBIDDEN`: name:port of a computer that the resource policy doesn't allow. `MYXTERM_RDG_OFF`: one that it
/// allows and that is off.
#[test]
#[ignore = "needs a gateway: MYXTERM_RDG_*"]
fn computers_the_gateway_does_not_reach() {
    for (name, kind) in [
        ("FORBIDDEN", FailKind::GatewayDenied),
        ("OFF", FailKind::GatewayTarget),
    ] {
        let seen = run(&Case {
            computer: need(name),
            ..Case::new()
        });
        seen.print(name);
        seen.refused(kind);
    }
}

/// `MYXTERM_RDG_OUTSIDER` / `_OUTSIDER_PASSWORD`: a right account that the connection policy doesn't let in.
#[test]
#[ignore = "needs a gateway: MYXTERM_RDG_*"]
fn a_user_outside_the_policy_is_refused() {
    let seen = run(&Case {
        user: need("OUTSIDER"),
        password: need("OUTSIDER_PASSWORD").into(),
        ..Case::new()
    });
    seen.print("outside the policy");
    seen.refused(FailKind::GatewayDenied);
}

/// `MYXTERM_RDG_ROUNDS` (3): the same connection again and again, as Reconnect does.
#[test]
#[ignore = "needs a gateway: MYXTERM_RDG_*"]
fn reconnects() {
    let rounds = var("ROUNDS").map_or(3, |r| r.parse().expect("a number"));
    for i in 1..=rounds {
        let seen = run(&Case::new());
        seen.print(&format!("round {i}"));
        assert!(seen.drawn && seen.failed.is_none());
    }
}

/// Whatever the gateway is set to now, for `MYXTERM_RDG_SECONDS` (3) with (`MYXTERM_RDG_MOUSE=1`) or without the mouse, and
/// with its message declined by `MYXTERM_RDG_DECLINE=1`. Prints what came; asserts nothing.
#[test]
#[ignore = "needs a gateway: MYXTERM_RDG_*"]
fn shows_what_happens() {
    let seen = run(&Case {
        stay: Duration::from_secs(var("SECONDS").map_or(3, |s| s.parse().expect("seconds"))),
        mouse: var("MOUSE").is_some(),
        accept: var("DECLINE").is_none(),
        ..Case::new()
    });
    seen.print("now");
}
