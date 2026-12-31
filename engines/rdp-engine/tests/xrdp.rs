//! Against a real RDP server: xrdp on the Linux CI runner (`.github/workflows/rdp-interop.yml`). Ignored by default;
//! runs only with `MYXTERM_RDP_TEST=1`. The job creates a throwaway user with a random password and passes it in
//! `MYXTERM_RDP_TEST_USER` / `MYXTERM_RDP_TEST_PASSWORD`; nothing here has a default password.
//!
//! What it proves on that server: a session that prefers NLA (the default) offers TLS too, and xrdp (no CredSSP)
//! selects it; first use shows the certificate card with xrdp's certificate; the pinned connection asks for the
//! password only after the certificate (`nla: false`); answered empty, xrdp draws its own sign-in screen, which
//! takes input and disconnects cleanly; answered with the password, xrdp signs in straight away (Client Info
//! autologon); a wrong pin is a hard stop; a session requiring NLA is refused by xrdp instead of falling back.
//! The graphics pipeline is advertised throughout (the runner's xrdp 0.9 has none and sends bitmaps).

use myxterm_rdp::proto::{
    Command, ConnectRequest, Event, FailKind, NlaPolicy, PointerShape, SecretText,
};
use myxterm_rdp::{Client, Update};
use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const ENGINE: &str = env!("CARGO_BIN_EXE_myxterm-rdp-engine");

struct Env {
    host: String,
    port: u16,
    user: String,
    password: Zeroizing<String>,
}

fn env() -> Option<Env> {
    if std::env::var("MYXTERM_RDP_TEST").ok().as_deref() != Some("1") {
        eprintln!("skipped: set MYXTERM_RDP_TEST=1 (CI job rdp-interop)");
        return None;
    }
    Some(Env {
        host: std::env::var("MYXTERM_RDP_TEST_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
        port: std::env::var("MYXTERM_RDP_TEST_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(3389),
        user: std::env::var("MYXTERM_RDP_TEST_USER").expect("MYXTERM_RDP_TEST_USER"),
        password: Zeroizing::new(
            std::env::var("MYXTERM_RDP_TEST_PASSWORD").expect("MYXTERM_RDP_TEST_PASSWORD"),
        ),
    })
}

fn request(e: &Env, policy: NlaPolicy, pin: Option<[u8; 32]>) -> ConnectRequest {
    ConnectRequest {
        relayed: false,
        address_host: e.host.clone(),
        address_port: e.port,
        server_name: e.host.clone(),
        width: 1024,
        height: 768,
        scale: 100,
        policy,
        pin,
        username: e.user.clone(),
        domain: String::new(),
        legacy_graphics: false,
        clipboard: myxterm_rdp::proto::ClipboardMode::Text,
        folders: Vec::new(),
        sound: myxterm_rdp::proto::SoundMode::Off,
        keyboard_layout: myxterm_rdp::layout::US,
        gateway: None,
    }
}

fn start(req: ConnectRequest) -> (Client, Receiver<()>) {
    let (tx, rx) = channel();
    let c = Client::spawn(
        Path::new(ENGINE),
        req,
        Box::new(move || {
            let _ = tx.send(());
        }),
    )
    .expect("spawn engine");
    (c, rx)
}

fn wait(
    client: &Client,
    rx: &Receiver<()>,
    secs: u64,
    done: impl Fn(&Update) -> bool,
) -> Vec<Update> {
    let mut all = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        let _ = rx.recv_timeout(Duration::from_millis(200));
        let mut batch = Vec::new();
        client.poll(&mut batch);
        let stop = batch.iter().any(&done);
        all.extend(batch);
        if stop {
            break;
        }
    }
    all
}

fn first_use_pin(e: &Env) -> [u8; 32] {
    let (c, rx) = start(request(e, NlaPolicy::Prefer, None));
    let seen = wait(&c, &rx, 30, |u| {
        matches!(
            u,
            Update::Exited(_)
                | Update::Event(Event::CertUntrusted(_))
                | Update::Event(Event::Failed { .. })
        )
    });
    let info = seen
        .iter()
        .find_map(|u| match u {
            Update::Event(Event::CertUntrusted(i)) => Some(i.clone()),
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!("xrdp's self-signed certificate must be untrusted at first use: {seen:?}")
        });
    eprintln!(
        "xrdp certificate: subject {:?}, sha256 {}",
        info.subject,
        myxterm_tlstrust::fingerprint_hex(&info.sha256)
    );
    info.sha256
}

/// Waits for pixels: some damage and at least one non-black pixel.
fn wait_for_frame(c: &Client, rx: &Receiver<()>) -> (u16, u16) {
    wait_for_frame_and_pointer(c, rx).0
}

/// As [`wait_for_frame`], and returns the pointer shapes the helper reported on the way.
fn wait_for_frame_and_pointer(c: &Client, rx: &Receiver<()>) -> ((u16, u16), Vec<PointerShape>) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut size = (0, 0);
    let mut pointers = Vec::new();
    while Instant::now() < deadline {
        let _ = rx.recv_timeout(Duration::from_millis(200));
        let mut batch = Vec::new();
        c.poll(&mut batch);
        for u in &batch {
            match u {
                Update::Event(Event::Connected { width, height, .. }) => size = (*width, *height),
                Update::Event(Event::Pointer(p)) => pointers.push(*p),
                Update::Event(Event::Failed {
                    kind,
                    phase,
                    message,
                }) => {
                    panic!("failed: {kind:?} in {phase:?}: {message}")
                }
                Update::Exited(why) => panic!("engine exited: {why:?}"),
                _ => {}
            }
        }
        let drawn = c.with_framebuffer(|fb| {
            let damaged = !fb.take_damage().is_empty();
            damaged
                && fb
                    .data()
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|p| p[0] | p[1] | p[2] != 0)
        });
        if drawn && size != (0, 0) {
            // The pointer may come a moment after the first pixels.
            if pointers.is_empty() {
                let more = wait(c, rx, 5, |u| matches!(u, Update::Event(Event::Pointer(_))));
                pointers.extend(more.iter().filter_map(|u| match u {
                    Update::Event(Event::Pointer(p)) => Some(*p),
                    _ => None,
                }));
            }
            return (size, pointers);
        }
    }
    panic!("no frame from xrdp within 30 s");
}

fn send_input_and_disconnect(c: &Client, rx: &Receiver<()>, size: (u16, u16)) {
    let (w, h) = size;
    c.send_all(&[
        Command::MouseMove { x: w / 2, y: h / 2 },
        Command::MouseButton {
            button: 0,
            down: true,
        },
        Command::MouseButton {
            button: 0,
            down: false,
        },
        Command::Key {
            scancode: 0x1E,
            down: true,
        },
        Command::Key {
            scancode: 0x1E,
            down: false,
        },
        Command::Unicode {
            ch: 'x',
            down: true,
        },
        Command::Unicode {
            ch: 'x',
            down: false,
        },
        Command::Wheel {
            vertical: true,
            units: -120,
        },
        Command::ReleaseAll,
    ]);
    // The session must still be alive after input (a server that disliked it would drop us).
    let after = wait(c, rx, 3, |u| matches!(u, Update::Exited(_)));
    assert!(
        !after.iter().any(|u| matches!(
            u,
            Update::Exited(Some(_)) | Update::Event(Event::Failed { .. })
        )),
        "input broke the session: {after:?}"
    );
    c.disconnect();
    let end = wait(c, rx, 15, |u| matches!(u, Update::Exited(_)));
    assert!(
        end.iter().any(|u| matches!(u, Update::Exited(None))),
        "clean exit after disconnect: {end:?}"
    );
}

/// Waits for the password request of a TLS-only sign-in (`nla: false`) and returns its nonce.
fn wait_for_tls_password_request(c: &Client, rx: &Receiver<()>) -> u64 {
    let asked = wait(c, rx, 30, |u| {
        matches!(
            u,
            Update::Exited(_)
                | Update::Event(Event::NeedPassword { .. })
                | Update::Event(Event::Failed { .. })
        )
    });
    asked
        .iter()
        .find_map(|u| match u {
            Update::Event(Event::NeedPassword { nonce, nla: false }) => Some(*nonce),
            _ => None,
        })
        .unwrap_or_else(|| {
            panic!("the helper asks for the password after TLS, without NLA: {asked:?}")
        })
}

#[test]
#[ignore = "needs an RDP server: MYXTERM_RDP_TEST=1 (CI job rdp-interop)"]
fn xrdp_end_to_end() {
    let Some(e) = env() else { return };
    let pin = first_use_pin(&e);

    // 1. TLS (xrdp has no NLA), pinned, answered with no password: xrdp's own logon screen is drawn.
    let (c, rx) = start(request(&e, NlaPolicy::Prefer, Some(pin)));
    let nonce = wait_for_tls_password_request(&c, &rx);
    c.send(&Command::Password {
        nonce,
        secret: SecretText(Zeroizing::new(String::new())),
        blank: false,
    });
    let (size, pointers) = wait_for_frame_and_pointer(&c, &rx);
    eprintln!("logon screen: {}x{}, pointer {pointers:?}", size.0, size.1);
    // Issue #324: xrdp sets its own pointer (a bitmap) for the logon screen; the helper names its shape.
    assert!(
        !pointers.is_empty(),
        "the helper reports the server's pointer"
    );
    send_input_and_disconnect(&c, &rx, size);
    drop(c);

    // 2. TLS with the throwaway user's password in the Client Info PDU (INFO_AUTOLOGON). xrdp then skips its logon
    //    screen and starts a session; the runner has no X server, so no pixels may follow. What this checks: the
    //    connection sequence with credentials completes and the session ends cleanly. That xrdp accepted the
    //    password is checked by the CI job in xrdp's log ("login successful for user ...").
    let (c, rx) = start(request(&e, NlaPolicy::Prefer, Some(pin)));
    // The helper asks only after the pinned certificate is verified; the password goes out only now.
    let nonce = wait_for_tls_password_request(&c, &rx);
    c.send(&Command::Password {
        nonce,
        secret: SecretText(e.password.clone()),
        blank: false,
    });
    let seen = wait(&c, &rx, 30, |u| {
        matches!(
            u,
            Update::Exited(_)
                | Update::Event(Event::Connected { .. })
                | Update::Event(Event::Failed { .. })
        )
    });
    let size = seen
        .iter()
        .find_map(|u| match u {
            Update::Event(Event::Connected { width, height, .. }) => Some((*width, *height)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the signed-in connection must complete: {seen:?}"));
    eprintln!("signed-in connection: {}x{}", size.0, size.1);
    send_input_and_disconnect(&c, &rx, size);
    drop(c);

    // 3. A wrong pin is a hard stop.
    let (c, rx) = start(request(&e, NlaPolicy::Prefer, Some([0x5A; 32])));
    let seen = wait(&c, &rx, 30, |u| matches!(u, Update::Exited(_)));
    assert!(
        seen.iter()
            .any(|u| matches!(u, Update::Event(Event::CertChanged { .. }))),
        "{seen:?}"
    );
    drop(c);

    // 4. NLA required: xrdp doesn't offer it, so the session is refused (no fallback to TLS-only). xrdp selects
    //    Standard RDP Security for an NLA-only request (or answers with a negotiation failure).
    let (c, rx) = start(request(&e, NlaPolicy::Require, Some(pin)));
    let seen = wait(&c, &rx, 30, |u| {
        matches!(
            u,
            Update::Exited(_) | Update::Event(Event::Connected { .. })
        )
    });
    let failed = seen.iter().find_map(|u| match u {
        Update::Event(Event::Failed { kind, message, .. }) => Some((*kind, message.clone())),
        _ => None,
    });
    match failed {
        Some((FailKind::NlaNotOffered, _)) | Some((FailKind::StandardSecurityOnly, _)) => {}
        other => panic!("an NLA session against xrdp must be refused, got {other:?} / {seen:?}"),
    }
}

/// A manual probe of any server, without a password: `MYXTERM_RDP_PROBE=host:port` (optionally
/// `MYXTERM_RDP_PROBE_USER`, `MYXTERM_RDP_PROBE_SHOT=/path/shot.ppm`, `MYXTERM_RDP_PROBE_REQUIRE_NLA=1`,
/// `MYXTERM_RDP_PROBE_LEGACY=1`). Prefers NLA by default. Trusts the certificate for this run only, then: on an NLA
/// sign-in it stops at the password request (nothing secret is ever sent); on TLS without NLA it answers with no
/// password, waits for the server's own sign-in screen, writes it as a PPM and disconnects. Prints what happened.
/// `MYXTERM_RDP_PROBE_PASSWORD_FILE` (a test account's, on a lab server) signs in for real instead.
#[test]
#[ignore = "manual: MYXTERM_RDP_PROBE=host:port"]
fn probe_without_password() {
    let Ok(target) = std::env::var("MYXTERM_RDP_PROBE") else {
        return;
    };
    let (host, port) = target.rsplit_once(':').expect("host:port");
    let e = Env {
        host: host.trim_matches(|c| c == '[' || c == ']').to_string(),
        port: port.parse().expect("port"),
        user: std::env::var("MYXTERM_RDP_PROBE_USER").unwrap_or_default(),
        password: Zeroizing::new(String::new()),
    };
    let policy = if std::env::var("MYXTERM_RDP_PROBE_REQUIRE_NLA").is_ok() {
        NlaPolicy::Require
    } else {
        NlaPolicy::Prefer
    };
    let legacy = std::env::var("MYXTERM_RDP_PROBE_LEGACY").is_ok();
    let with = |pin| {
        let mut r = request(&e, policy, pin);
        r.legacy_graphics = legacy;
        r
    };
    // First attempt: an OS-trusted certificate goes straight on; an untrusted one is pinned for the second.
    let (c, rx) = start(with(None));
    let seen = wait(&c, &rx, 30, |u| {
        matches!(
            u,
            Update::Exited(_)
                | Update::Event(Event::CertUntrusted(_))
                | Update::Event(Event::Failed { .. })
                | Update::Event(Event::NeedPassword { .. })
        )
    });
    let (c, rx, seen) = match seen.iter().find_map(|u| match u {
        Update::Event(Event::CertUntrusted(i)) => Some(i.sha256),
        _ => None,
    }) {
        Some(pin) => {
            eprintln!(
                "probe: certificate not trusted by the OS, sha256 {}; pinned for this run",
                myxterm_tlstrust::fingerprint_hex(&pin)
            );
            drop(c);
            let (c, rx) = start(with(Some(pin)));
            let seen = wait(&c, &rx, 30, |u| {
                matches!(
                    u,
                    Update::Exited(_)
                        | Update::Event(Event::Failed { .. })
                        | Update::Event(Event::NeedPassword { .. })
                )
            });
            (c, rx, seen)
        }
        None => (c, rx, seen),
    };
    for u in &seen {
        if let Update::Event(Event::Failed {
            kind,
            phase,
            message,
        }) = u
        {
            let card = myxterm_rdp::failure_card(
                *kind,
                *phase,
                message,
                myxterm_rdp::CardContext {
                    policy,
                    legacy_graphics: legacy,
                },
            );
            eprintln!(
                "probe: FAILED\n  card: {}\n  details: {}",
                card.summary, card.details
            );
            return;
        }
    }
    let Some((nonce, nla)) = seen.iter().find_map(|u| match u {
        Update::Event(Event::NeedPassword { nonce, nla }) => Some((*nonce, *nla)),
        _ => None,
    }) else {
        eprintln!("probe: no password request: {seen:?}");
        return;
    };
    // The lab: a whole sign-in, with the test account's password from a file (never on a command line).
    let file = std::env::var("MYXTERM_RDP_PROBE_PASSWORD_FILE").ok();
    let secret = file.as_ref().map(|f| {
        let text = Zeroizing::new(std::fs::read_to_string(f).expect("the password file"));
        Zeroizing::new(text.trim_end_matches(['\r', '\n']).to_string())
    });
    if nla && secret.is_none() {
        eprintln!(
            "probe: X.224 selected NLA, TLS verified, the helper asks for the NLA password: stopping here (no \
             password is sent by this probe)"
        );
        c.disconnect();
        return;
    }
    let with = if secret.is_some() { "the" } else { "no" };
    eprintln!("probe: TLS verified, NLA {nla}; answering with {with} password");
    c.send(&Command::Password {
        nonce,
        secret: SecretText(secret.unwrap_or_default()),
        blank: false,
    });
    let size = wait_for_frame(&c, &rx);
    // Let the sign-in screen finish drawing.
    let _ = wait(&c, &rx, 3, |u| matches!(u, Update::Exited(_)));
    eprintln!("probe: connected, {}x{}", size.0, size.1);
    if let Ok(path) = std::env::var("MYXTERM_RDP_PROBE_SHOT") {
        let ppm = c.with_framebuffer(|fb| {
            let mut out = format!("P6\n{} {}\n255\n", fb.width(), fb.height()).into_bytes();
            for p in fb.data().as_chunks::<4>().0 {
                out.extend_from_slice(&[p[2], p[1], p[0]]);
            }
            out
        });
        std::fs::write(&path, ppm).expect("write the shot");
        eprintln!("probe: wrote {path}");
    }
    send_input_and_disconnect(&c, &rx, size);
}
