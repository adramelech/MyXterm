//! Development tool and interop check (PROTO-004 step 7): connects the real VNC engine to a server through the
//! app's own `Session` (the same checks the tab runs), directly or through `ssh -W` the way the tab does it
//! (`myxterm_tunnels::stdio`, `RelayTunnel`, `Transport::Relay`), saves an early and the last frame as PNG and
//! prints what happened. Non-PROD.
//!
//! `cargo run -p myxterm-vnc --example vnc_snapshot -- <engine> <host> <port> <out-dir> [seconds]`
//!
//! `<host> <port>` is the VNC server; through a tunnel, as the SSH server sees it (`127.0.0.1 5901`: a server on
//! the SSH server itself).
//!
//! Environment:
//! - `VNC_SNAPSHOT_ALLOWED=tls`: allow TLS only (as "Require TLS"); default: everything.
//! - `VNC_SNAPSHOT_TRUST=1`: when the system does not trust the certificate, print it and connect again trusting
//!   exactly that certificate (the trust card's answer).
//! - `MYXTERM_VNC_TEST_PASSWORD`: answers a password request (test servers only; never printed). Without it a
//!   password request ends the run.
//! - `VNC_SNAPSHOT_TYPE=<text>`: once connected, types the text and Enter (key down and up per character), after
//!   moving the pointer to `VNC_SNAPSHOT_POINT=x,y` if given.
//! - `VNC_SNAPSHOT_VIA=user@host:port`: go through `ssh -W` to that SSH server (the system OpenSSH client with the
//!   tab's options: keys only, strict host keys). `VNC_SNAPSHOT_VIA_IDENTITY=<key file>` is its `-i`;
//!   `VNC_SNAPSHOT_VIA_KNOWN_HOSTS=<file>` its `UserKnownHostsFile` (default: the app's own choice).
//!
//! The last line is `OUTCOME=<word>` and the exit status says the same (see [`End`]): `connected` (0, at least one
//! update arrived) or why not, so a script can expect a failure as well as a success.

use myxterm_tunnels::SshVia;
use myxterm_tunnels::stdio::relay::{Limits, Outcome as TunnelOutcome, RelayTunnel};
use myxterm_tunnels::stdio::{Lost, SshFailure, Unreachable};
use myxterm_vnc::policy::{self, Path, SshReach, TunnelEnd, TunnelLost, TunnelNames};
use myxterm_vnc::proto::{
    DEFAULT_MAX_PIXELS, Event, FailKind, MAX_SIDE, Request, Secret, Transport, allowed,
};
use myxterm_vnc::sequence::{Route, Sequence};
use myxterm_vnc::session::{Session, Update};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// A local TCP proxy that counts the bytes each way (the engine dials it instead of the server). One connection.
fn counting_proxy(host: String, port: u16) -> (u16, Arc<AtomicU64>, Arc<AtomicU64>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    let local = listener.local_addr().expect("addr").port();
    let down = Arc::new(AtomicU64::new(0));
    let up = Arc::new(AtomicU64::new(0));
    let (d, u) = (down.clone(), up.clone());
    std::thread::spawn(move || {
        let Ok((client, _)) = listener.accept() else {
            return;
        };
        // Nothing listening there: the engine sees its connection closed, as if it had dialled the server.
        let Ok(server) = TcpStream::connect((host.as_str(), port)) else {
            return;
        };
        let pipe = |mut from: TcpStream, mut to: TcpStream, n: Arc<AtomicU64>| {
            std::thread::spawn(move || {
                let mut buf = [0u8; 65536];
                loop {
                    match from.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => {
                            n.fetch_add(k as u64, Ordering::Relaxed);
                            if to.write_all(&buf[..k]).is_err() {
                                break;
                            }
                        }
                    }
                }
                let _ = to.shutdown(std::net::Shutdown::Write);
            })
        };
        pipe(server.try_clone().unwrap(), client.try_clone().unwrap(), d);
        pipe(client, server, u);
    });
    (local, down, up)
}

/// Writes the framebuffer (BGRX) as an 8-bit RGB PNG.
fn save_png(fb: &myxterm_remote_display::Framebuffer, path: &std::path::Path) {
    let (w, h) = (usize::from(fb.width()), usize::from(fb.height()));
    if w == 0 || h == 0 {
        return;
    }
    let mut rgb = Vec::with_capacity(w * h * 3);
    let data = fb.data();
    for y in 0..h {
        let row = &data[y * fb.stride()..];
        for x in 0..w {
            let p = &row[x * 4..x * 4 + 4];
            rgb.extend_from_slice(&[p[2], p[1], p[0]]);
        }
    }
    let file = std::fs::File::create(path).expect("create png");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().expect("png header");
    writer.write_image_data(&rgb).expect("write png");
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// How a run ended: the word of the last line (`OUTCOME=<word>`) and the exit status.
#[derive(Clone, Debug, PartialEq, Eq)]
struct End {
    word: String,
    code: i32,
}

impl End {
    fn new(word: impl Into<String>, code: i32) -> End {
        End {
            word: word.into(),
            code,
        }
    }

    /// Connected and at least one update drawn.
    fn connected() -> End {
        End::new("connected", 0)
    }
}

/// The word and status for a failure the engine reported. Policy refusals (MyXterm would not use what the server
/// offers) are 12, the server's own refusal 13, TLS 22, anything else 40 with the kind in the word.
fn fail_end(kind: FailKind) -> End {
    match kind {
        FailKind::AuthFailed => End::new("auth-failed", 10),
        FailKind::NoAllowedType => End::new("refused-no-allowed-type", 12),
        FailKind::VeNCryptNoX509 => End::new("refused-vencrypt-no-x509", 12),
        FailKind::VersionCannotMeetPolicy => End::new("refused-version", 12),
        FailKind::Refused => End::new("refused-by-server", 13),
        FailKind::Tls | FailKind::BytesBeforeTls => End::new("tls-failed", 22),
        other => End::new(format!("failed-{other:?}"), 40),
    }
}

/// The word and status for a tunnel end (the card the tab would show; 30-36).
fn tunnel_word(end: TunnelEnd) -> End {
    match end {
        TunnelEnd::ForwardClosed => End::new("tunnel-no-server", 30),
        TunnelEnd::HostKeyUnknown => End::new("tunnel-host-key-unknown", 31),
        TunnelEnd::HostKeyChanged => End::new("tunnel-host-key-changed", 31),
        TunnelEnd::AuthFailed => End::new("tunnel-auth-failed", 32),
        TunnelEnd::SshUnreachable(_) => End::new("tunnel-unreachable", 33),
        TunnelEnd::NoAnswer => End::new("tunnel-no-answer", 34),
        TunnelEnd::Died(_) => End::new("tunnel-died", 35),
        _ => End::new("tunnel-other", 36),
    }
}

/// ssh's failed end before any server byte, as the tab maps it (`vnc_view::tunnel_end`).
fn ssh_end(f: SshFailure, status: Option<i32>) -> TunnelEnd {
    match f {
        SshFailure::HostKeyUnknown => TunnelEnd::HostKeyUnknown,
        SshFailure::HostKeyChanged => TunnelEnd::HostKeyChanged,
        SshFailure::AuthFailed => TunnelEnd::AuthFailed,
        SshFailure::ForwardClosed => TunnelEnd::ForwardClosed,
        SshFailure::Unreachable(u) => TunnelEnd::SshUnreachable(match u {
            Unreachable::NotFound => SshReach::NotFound,
            Unreachable::Refused => SshReach::Refused,
            Unreachable::TimedOut => SshReach::TimedOut,
            Unreachable::NoRoute => SshReach::NoRoute,
            Unreachable::NoReason => SshReach::NoReason,
        }),
        SshFailure::RefusedOptions => TunnelEnd::SshRefusedOptions,
        SshFailure::Other => TunnelEnd::Other(status),
    }
}

/// The tunnel's own end, as the tab decides it (`vnc_view::tunnel_ended`); `None` for a clean end (the helper
/// reports it).
fn tunnel_outcome_end(o: &TunnelOutcome) -> Option<TunnelEnd> {
    Some(match o {
        TunnelOutcome::Clean => return None,
        TunnelOutcome::NoServerByte => TunnelEnd::ForwardClosed,
        TunnelOutcome::NoAnswer => TunnelEnd::NoAnswer,
        TunnelOutcome::Failed {
            failure, status, ..
        } => ssh_end(*failure, *status),
        TunnelOutcome::Died { how, .. } => TunnelEnd::Died(match how {
            Lost::StoppedAnswering => TunnelLost::StoppedAnswering,
            Lost::ClosedByServer => TunnelLost::ClosedByServer,
            Lost::Lost => TunnelLost::Lost,
        }),
    })
}

/// The `-o UserKnownHostsFile=` value for `path`, quoted and with `%` doubled like the app's own.
fn known_hosts_value(path: &str) -> Result<String, String> {
    if path.contains('"') || path.chars().any(char::is_control) {
        return Err("the known_hosts path can't be passed to ssh".into());
    }
    Ok(format!(
        "UserKnownHostsFile=\"{}\"",
        path.replace('%', "%%")
    ))
}

/// The SSH server a tunnelled run goes through.
struct Via {
    carrier: SshVia,
    /// The `-o UserKnownHostsFile=` value, or `None` for the app's own choice.
    known_hosts: Option<String>,
    names: TunnelNames,
}

/// What an attempt led to.
enum Attempt {
    End(End),
    Trust(Request),
}

struct Run {
    engine: std::path::PathBuf,
    server: (String, u16),
    dir: std::path::PathBuf,
    secs: u64,
    t0: Instant,
    via: Option<Via>,
}

impl Run {
    fn ms(&self) -> u128 {
        self.t0.elapsed().as_millis()
    }

    /// Starts the engine: dialling a counting proxy (direct), or speaking through ssh (the tab's `open_tunnel`).
    #[allow(clippy::type_complexity)]
    fn start(
        &self,
        mut request: Request,
    ) -> Result<
        (
            myxterm_vnc::Client,
            Option<RelayTunnel>,
            Option<(Arc<AtomicU64>, Arc<AtomicU64>)>,
        ),
        End,
    > {
        let Some(via) = &self.via else {
            let (local, down, up) = counting_proxy(self.server.0.clone(), self.server.1);
            request.port = local;
            let client = myxterm_vnc::Client::spawn(&self.engine, request, Box::new(|| {}))
                .expect("start the engine");
            return Ok((client, None, Some((down, up))));
        };
        let other = |what: String| {
            println!("[{:>6} ms] {what}", self.ms());
            End::new("tunnel-other", 36)
        };
        let program =
            myxterm_tunnels::stdio::stdio_program().ok_or_else(|| other("no system ssh".into()))?;
        let args = myxterm_tunnels::stdio::stdio_args(
            &via.carrier,
            &self.server.0,
            self.server.1,
            via.known_hosts.as_deref(),
        )
        .map_err(|e| other(format!("ssh arguments: {e}")))?;
        let child = myxterm_tunnels::stdio::spawn_stdio(&program, &args)
            .map_err(|e| other(format!("couldn't start ssh: {e}")))?;
        let (client, relay) =
            myxterm_vnc::Client::spawn_relayed(&self.engine, request, Box::new(|| {}))
                .expect("start the engine");
        let relay = RelayTunnel::start(child, relay, Limits::DEFAULT, Box::new(|| {}))
            .map_err(|e| other(format!("couldn't start the tunnel: {e}")))?;
        println!(
            "[{:>6} ms] ssh -W {}:{} through {}",
            self.ms(),
            self.server.0,
            self.server.1,
            via.carrier.destination
        );
        Ok((client, Some(relay), None))
    }

    fn attempt(&self, request: Request) -> Attempt {
        let path = match &self.via {
            Some(v) => {
                let host = v.carrier.parts().map(|(_, h, _)| h).unwrap_or_default();
                policy::path_for(Some(&host), &self.server.0)
            }
            None => Path::Direct,
        };
        let route = Route { prod: false, path };
        let (client, mut tunnel, counts) = match self.start(request.clone()) {
            Ok(s) => s,
            Err(end) => return Attempt::End(end),
        };
        let bytes = || {
            counts.as_ref().map_or_else(
                || "bytes: not counted (tunnel)".to_string(),
                |(d, u)| {
                    format!(
                        "BYTES_DOWN={} BYTES_UP={}",
                        d.load(Ordering::Relaxed),
                        u.load(Ordering::Relaxed)
                    )
                },
            )
        };
        let mut s = Session::new(client, Sequence::new(request, route));
        let end = self.drive(&mut s, &mut tunnel);
        println!("{}, connected {}", bytes(), s.sequence().connected());
        s.disconnect();
        if let Some(t) = tunnel.take() {
            // The tab's clean end: the helper's goodbye, then ssh's stdin, TERM, KILL; wait until ssh is gone.
            t.mark_ending();
            if let Some(h) = t.close(Limits::DEFAULT) {
                let _ = h.join();
            }
        } else {
            std::thread::sleep(Duration::from_millis(300));
        }
        end
    }

    /// The tunnel decided the end (read before the helper's events, as the tab does).
    fn tunnel_ended(&self, tunnel: &mut Option<RelayTunnel>) -> Option<End> {
        let t = tunnel.as_ref()?;
        let o = t.outcome()?;
        let end = tunnel_outcome_end(&o)?;
        let lines = match &o {
            TunnelOutcome::Failed { lines, .. } | TunnelOutcome::Died { lines, .. }
                if !lines.is_empty() =>
            {
                lines.clone()
            }
            _ => t.lines(),
        };
        let names = self
            .via
            .as_ref()
            .map(|v| v.names.clone())
            .unwrap_or_default();
        let card = policy::tunnel_card(end, &names);
        println!(
            "[{:>6} ms] tunnel ended: {o:?}; card \u{201c}{}\u{201d}",
            self.ms(),
            card.title
        );
        if !lines.is_empty() {
            println!("ssh said:\n{}", policy::ssh_details(&lines));
        }
        if let Some(t) = tunnel.take()
            && let Some(h) = t.stop()
        {
            let _ = h.join();
        }
        Some(tunnel_word(end))
    }

    fn drive(
        &self,
        s: &mut Session<myxterm_vnc::Client>,
        tunnel: &mut Option<RelayTunnel>,
    ) -> Attempt {
        let ending = |tunnel: &Option<RelayTunnel>| {
            if let Some(t) = tunnel {
                t.mark_ending();
            }
        };
        let mut connected_at = None;
        let mut frames = 0u32;
        let mut typed = false;
        let mut out = Vec::new();
        // Through a tunnel: past the 30 s first-byte timer, so its end is what this run reports.
        let extra = if tunnel.is_some() { 45 } else { 30 };
        let deadline = Instant::now() + Duration::from_secs(self.secs + extra);
        while Instant::now() < deadline {
            if let Some(end) = self.tunnel_ended(tunnel) {
                s.disconnect();
                return Attempt::End(end);
            }
            out.clear();
            s.poll(&mut out);
            for u in out.drain(..) {
                let e = match u {
                    Update::Event(e) => e,
                    Update::Exited(why) => {
                        println!("[{:>6} ms] engine exited: {why:?}", self.ms());
                        ending(tunnel);
                        return Attempt::End(End::new("engine-exited", 42));
                    }
                };
                match e {
                    Event::Security {
                        minor,
                        offered,
                        chosen,
                        ..
                    } => {
                        println!(
                            "[{:>6} ms] Security: RFB 3.{minor}, offered {offered:?}, chosen type {chosen}",
                            self.ms()
                        );
                        if let Err(v) = s.go() {
                            println!("[{:>6} ms] Go refused by the Sequence: {}", self.ms(), v.0);
                            ending(tunnel);
                            return Attempt::End(End::new("refused-by-sequence", 12));
                        }
                    }
                    Event::TlsSubtype { subtype } => {
                        println!("[{:>6} ms] VeNCrypt subtype {subtype}", self.ms())
                    }
                    Event::CertUntrusted(info) => {
                        println!(
                            "[{:>6} ms] certificate not trusted: subject {:?}, SHA-256 {}, why: {}",
                            self.ms(),
                            info.subject,
                            hex(&info.sha256),
                            info.error
                        );
                        ending(tunnel);
                        let retry = s.sequence().retry_trusting();
                        if std::env::var_os("VNC_SNAPSHOT_TRUST").is_some()
                            && let Some(r) = retry
                        {
                            return Attempt::Trust(r);
                        }
                        return Attempt::End(End::new("cert-untrusted", 20));
                    }
                    Event::CertChanged { pinned, presented } => {
                        println!(
                            "[{:>6} ms] certificate changed: pinned {}, presented {}",
                            self.ms(),
                            hex(&pinned),
                            hex(&presented.sha256)
                        );
                        ending(tunnel);
                        return Attempt::End(End::new("cert-changed", 21));
                    }
                    Event::TlsVerified { sha256 } => {
                        println!(
                            "[{:>6} ms] TLS verified, SHA-256 {}",
                            self.ms(),
                            hex(&sha256)
                        )
                    }
                    Event::NeedPassword { kind, .. } => {
                        let Ok(pw) = std::env::var("MYXTERM_VNC_TEST_PASSWORD") else {
                            println!(
                                "[{:>6} ms] the server asks for a password ({kind:?}); none given: stop",
                                self.ms()
                            );
                            ending(tunnel);
                            return Attempt::End(End::new("password-needed", 11));
                        };
                        println!(
                            "[{:>6} ms] the server asks for a password ({kind:?}): answering",
                            self.ms()
                        );
                        let secret =
                            Secret::new(zeroize::Zeroizing::new(pw)).expect("password size");
                        if let Err(v) = s.credentials(None, secret) {
                            println!("credentials refused by the Sequence: {}", v.0);
                            ending(tunnel);
                            return Attempt::End(End::new("refused-by-sequence", 12));
                        }
                    }
                    Event::Connected {
                        width,
                        height,
                        tls,
                        auth,
                        name,
                    } => {
                        connected_at = Some(Instant::now());
                        // The new desktop's own full damage (a black canvas) is not an update from the server;
                        // a server rect that arrived before this point merged into it, so ask for the whole
                        // screen once more: every update counted below is the server's.
                        s.with_framebuffer(|fb| fb.take_damage());
                        s.refresh();
                        s.flush();
                        println!(
                            "[{:>6} ms] Connected: {width}x{height}, tls {tls}, auth {auth:?}, name {:?}",
                            self.ms(),
                            name.as_str()
                        );
                    }
                    Event::Failed {
                        kind,
                        numbers,
                        detail,
                        ..
                    } => {
                        println!(
                            "[{:>6} ms] Failed: {kind:?} {:?} numbers {:?}",
                            self.ms(),
                            detail.as_str(),
                            &numbers[..3]
                        );
                        ending(tunnel);
                        return Attempt::End(fail_end(kind));
                    }
                    Event::Closed { reason } => {
                        println!("[{:>6} ms] Closed: {reason:?}", self.ms());
                        ending(tunnel);
                        return Attempt::End(End::new("closed", 41));
                    }
                    other => println!("[{:>6} ms] {other:?}", self.ms()),
                }
            }
            // FrameEnd is the reader's business (it wakes the UI); an update shows as damage on the framebuffer.
            if let Some(c) = connected_at {
                let damage = s
                    .with_framebuffer(|fb| fb.take_damage())
                    .unwrap_or_default();
                if !damage.is_empty() {
                    frames += 1;
                    let area: u64 = damage
                        .rects()
                        .iter()
                        .map(|r| u64::from(r.w) * u64::from(r.h))
                        .sum();
                    if frames <= 6 {
                        println!(
                            "[{:>6} ms] update {frames}: {} ms after Connected, {} rects, {area} px",
                            self.ms(),
                            c.elapsed().as_millis(),
                            damage.rects().len()
                        );
                    }
                    if frames == 1 {
                        s.with_framebuffer(|fb| save_png(fb, &self.dir.join("vnc_first.png")));
                    }
                }
                if !typed
                    && c.elapsed() >= Duration::from_secs(2)
                    && let Ok(text) = std::env::var("VNC_SNAPSHOT_TYPE")
                {
                    typed = true;
                    // `VNC_SNAPSHOT_POINT=x,y`: the pointer goes there first (focus follows the pointer on a bare X
                    // display). No button is pressed.
                    if let Ok(at) = std::env::var("VNC_SNAPSHOT_POINT")
                        && let Some((x, y)) = at.split_once(',')
                        && let (Ok(x), Ok(y)) = (x.parse(), y.parse())
                    {
                        s.pointer(0, x, y);
                        s.flush();
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    let mut keys: Vec<u32> = text.chars().map(u32::from).collect();
                    keys.push(0xff0d); // Return
                    for k in keys {
                        let ok = s.key(k, true) && s.key(k, false);
                        s.flush();
                        if !ok {
                            println!("key {k:#x} refused");
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    println!(
                        "[{:>6} ms] typed {} characters and Return",
                        self.ms(),
                        text.chars().count()
                    );
                }
                if c.elapsed() >= Duration::from_secs(self.secs) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        ending(tunnel);
        let Some(_) = connected_at else {
            println!("[{:>6} ms] nothing decided in time", self.ms());
            return Attempt::End(End::new("timeout", 3));
        };
        s.with_framebuffer(|fb| save_png(fb, &self.dir.join("vnc_last.png")));
        println!("{frames} updates");
        Attempt::End(if frames > 0 {
            End::connected()
        } else {
            End::new("no-frame", 1)
        })
    }
}

/// The tunnel settings from the environment, or `None` for a direct run.
fn via_from_env(target: &str, port: u16) -> Result<Option<Via>, String> {
    let Ok(destination) = std::env::var("VNC_SNAPSHOT_VIA") else {
        return Ok(None);
    };
    let carrier = SshVia {
        destination,
        jump: None,
        identity_file: std::env::var("VNC_SNAPSHOT_VIA_IDENTITY").ok(),
    };
    let (_, host, ssh_port) = carrier.parts().map_err(|e| e.to_string())?;
    let known_hosts = match std::env::var("VNC_SNAPSHOT_VIA_KNOWN_HOSTS") {
        Ok(p) => Some(known_hosts_value(&p)?),
        Err(_) => myxterm_tunnels::stdio::known_hosts_option().map_err(|e| e.to_string())?,
    };
    let names = TunnelNames {
        via: carrier.destination.clone(),
        ssh: format!("{host}:{}", ssh_port.unwrap_or(22)),
        target: format!("{target}:{port}"),
        jump: false,
    };
    Ok(Some(Via {
        carrier,
        known_hosts,
        names,
    }))
}

fn finish(end: End) -> ! {
    println!("OUTCOME={}", end.word);
    std::process::exit(end.code);
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!("usage: vnc_snapshot <engine> <host> <port> <out-dir> [seconds]");
        finish(End::new("usage", 2));
    }
    let Ok(port) = a[3].parse::<u16>() else {
        eprintln!("not a port: {}", a[3]);
        finish(End::new("usage", 2));
    };
    let via = match via_from_env(&a[2], port) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("VNC_SNAPSHOT_VIA: {e}");
            finish(End::new("usage", 2));
        }
    };
    let run = Run {
        engine: std::path::PathBuf::from(&a[1]),
        server: (a[2].clone(), port),
        dir: std::path::PathBuf::from(&a[4]),
        secs: a.get(5).and_then(|s| s.parse().ok()).unwrap_or(10),
        t0: Instant::now(),
        via,
    };
    std::fs::create_dir_all(&run.dir).expect("create the output directory");
    let tls_only = std::env::var("VNC_SNAPSHOT_ALLOWED").is_ok_and(|v| v == "tls");
    let allowed = if tls_only { allowed::TLS } else { allowed::ALL };
    // Through a tunnel the helper gets no address at all, only the name its certificate must carry (as the tab).
    let request = match &run.via {
        Some(_) => Request {
            transport: Transport::Relay,
            host: String::new(),
            port: 0,
            tls_name: a[2].clone(),
            allowed,
            max_width: MAX_SIDE,
            max_height: MAX_SIDE,
            max_pixels: DEFAULT_MAX_PIXELS,
            pin: None,
            // A snapshot tool: server text is dropped, never printed.
            clipboard: myxterm_vnc::proto::ClipboardMode::Off,
        },
        None => Request {
            transport: Transport::Tcp,
            host: "127.0.0.1".into(),
            port: 0,
            tls_name: a[2].clone(),
            allowed,
            max_width: MAX_SIDE,
            max_height: MAX_SIDE,
            max_pixels: DEFAULT_MAX_PIXELS,
            pin: None,
            // A snapshot tool: server text is dropped, never printed.
            clipboard: myxterm_vnc::proto::ClipboardMode::Off,
        },
    };
    let end = match run.attempt(request) {
        Attempt::End(e) => e,
        Attempt::Trust(r) => {
            println!("--- connecting again, trusting only that certificate");
            match run.attempt(r) {
                Attempt::End(e) => e,
                // A second untrusted certificate after trusting the first: not what was trusted.
                Attempt::Trust(_) => End::new("cert-untrusted", 20),
            }
        }
    };
    finish(end);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_engine_failure_has_its_own_word_and_a_failing_status() {
        assert_eq!(fail_end(FailKind::AuthFailed), End::new("auth-failed", 10));
        assert_eq!(
            fail_end(FailKind::NoAllowedType),
            End::new("refused-no-allowed-type", 12)
        );
        assert_eq!(
            fail_end(FailKind::VeNCryptNoX509),
            End::new("refused-vencrypt-no-x509", 12)
        );
        assert_eq!(fail_end(FailKind::Tls).code, 22);
        assert_eq!(fail_end(FailKind::Network), End::new("failed-Network", 40));
        assert_ne!(End::connected().code, fail_end(FailKind::Timeout).code);
    }

    #[test]
    fn tunnel_ends_map_as_the_tab_maps_them() {
        let word = |o: TunnelOutcome| tunnel_outcome_end(&o).map(|e| tunnel_word(e).word);
        assert_eq!(word(TunnelOutcome::Clean), None);
        assert_eq!(
            word(TunnelOutcome::NoServerByte).as_deref(),
            Some("tunnel-no-server")
        );
        let failed = |failure| TunnelOutcome::Failed {
            failure,
            status: Some(255),
            lines: Vec::new(),
        };
        // `stdio forwarding failed` (nothing listens at the target) is the same card as no server byte.
        assert_eq!(
            word(failed(SshFailure::ForwardClosed)).as_deref(),
            Some("tunnel-no-server")
        );
        assert_eq!(
            word(failed(SshFailure::HostKeyUnknown)).as_deref(),
            Some("tunnel-host-key-unknown")
        );
        assert_eq!(
            word(failed(SshFailure::AuthFailed)).as_deref(),
            Some("tunnel-auth-failed")
        );
        assert_eq!(
            word(TunnelOutcome::NoAnswer).as_deref(),
            Some("tunnel-no-answer")
        );
        assert_eq!(
            policy::tunnel_card(TunnelEnd::ForwardClosed, &TunnelNames::default()).title,
            "The tunnel reached no VNC server"
        );
    }

    #[test]
    fn the_known_hosts_path_is_quoted_and_escaped_like_the_apps() {
        assert_eq!(
            known_hosts_value("/tmp/a b/known%hosts").unwrap(),
            "UserKnownHostsFile=\"/tmp/a b/known%%hosts\""
        );
        assert!(known_hosts_value("/tmp/a\"b").is_err());
        assert!(known_hosts_value("/tmp/a\nb").is_err());
    }
}
