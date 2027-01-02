//! Development tool and interop check: connects the real VNC engine to a server through the app's own `Session`
//! (the same checks the tab runs), saves an early full frame and the last one as PPM, and prints what happened.
//! Direct route, non-PROD. Of the last picture it says how many colours it has: one means an empty screen.
//!
//! `cargo run -p myxterm-vnc --example vnc_snapshot -- <engine> <host> <port> <out-dir> [seconds]`
//!
//! Environment:
//! - `VNC_SNAPSHOT_ALLOWED=tls`: allow TLS only (as "Require TLS"); default: everything.
//! - `VNC_SNAPSHOT_TRUST=1`: when the system does not trust the certificate, print it and connect again trusting
//!   exactly that certificate (the trust card's answer).
//! - `MYXTERM_VNC_TEST_PASSWORD`: answers a password request (test servers only; never printed). Without it a
//!   password request ends the run.
//! - `VNC_SNAPSHOT_USER=<name>`: the account for a server that asks for one (a Mac).
//! - `VNC_SNAPSHOT_TYPE=<text>`: once connected, types the text and Enter (key down and up per character), after
//!   moving the pointer to `VNC_SNAPSHOT_POINT=x,y` if given.

use myxterm_vnc::policy::Path;
use myxterm_vnc::proto::{
    DEFAULT_MAX_PIXELS, Event, MAX_SIDE, Request, Secret, Transport, allowed,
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
        let server = TcpStream::connect((host.as_str(), port)).expect("dial the server");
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

fn save_ppm(fb: &myxterm_remote_display::Framebuffer, path: &std::path::Path) {
    let (w, h) = (usize::from(fb.width()), usize::from(fb.height()));
    let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
    let data = fb.data();
    for y in 0..h {
        let row = &data[y * fb.stride()..];
        for x in 0..w {
            let p = &row[x * 4..x * 4 + 4];
            out.extend_from_slice(&[p[2], p[1], p[0]]);
        }
    }
    std::fs::write(path, out).expect("write ppm");
}

fn hex(b: &[u8]) -> String {
    b.iter()
        .map(|x| format!("{x:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

enum Outcome {
    Done,
    Trust(Request),
}

struct Run {
    engine: std::path::PathBuf,
    server: (String, u16),
    dir: std::path::PathBuf,
    secs: u64,
    t0: Instant,
}

impl Run {
    fn ms(&self) -> u128 {
        self.t0.elapsed().as_millis()
    }

    /// Saves it, and says enough about it to tell a screen from an empty one without looking.
    fn last_picture(&self, fb: &myxterm_remote_display::Framebuffer) {
        save_ppm(fb, &self.dir.join("vnc_last.ppm"));
        let (w, h) = (usize::from(fb.width()), usize::from(fb.height()));
        let mut colours = std::collections::HashSet::new();
        for y in 0..h {
            for p in fb.data()[y * fb.stride()..][..w * 4].as_chunks::<4>().0 {
                colours.insert([p[0], p[1], p[2]]);
            }
        }
        println!("last picture: {w}x{h}, {} colours", colours.len());
    }

    fn attempt(&self, mut request: Request) -> Outcome {
        let (local, down, up) = counting_proxy(self.server.0.clone(), self.server.1);
        request.port = local;
        let route = Route {
            prod: false,
            path: Path::Direct,
        };
        let client = myxterm_vnc::Client::spawn(&self.engine, request.clone(), Box::new(|| {}))
            .expect("start the engine");
        let mut s = Session::new(client, Sequence::new(request, route));
        let mut connected_at = None;
        let mut frames = 0u32;
        let mut typed = false;
        let mut out = Vec::new();
        // The first start of a program can take half a minute on a busy Mac, so the time for connecting counts from the
        // engine's first word.
        let start = Duration::from_secs(120);
        let mut deadline = Instant::now() + start;
        let mut spoke = false;
        while Instant::now() < deadline {
            out.clear();
            s.poll(&mut out);
            for u in out.drain(..) {
                let e = match u {
                    Update::Event(e) => e,
                    Update::Exited(why) => {
                        println!("[{:>6} ms] engine exited: {why:?}", self.ms());
                        return Outcome::Done;
                    }
                };
                if !spoke {
                    spoke = true;
                    deadline = Instant::now() + Duration::from_secs(self.secs + 30);
                }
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
                            return Outcome::Done;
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
                        let retry = s.sequence().retry_trusting();
                        s.disconnect();
                        if std::env::var_os("VNC_SNAPSHOT_TRUST").is_some()
                            && let Some(r) = retry
                        {
                            return Outcome::Trust(r);
                        }
                        return Outcome::Done;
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
                            s.disconnect();
                            return Outcome::Done;
                        };
                        println!(
                            "[{:>6} ms] the server asks for a password ({kind:?}): answering",
                            self.ms()
                        );
                        let secret =
                            Secret::new(zeroize::Zeroizing::new(pw)).expect("password size");
                        let user = std::env::var("VNC_SNAPSHOT_USER")
                            .ok()
                            .map(|u| Secret::new(zeroize::Zeroizing::new(u)).expect("name size"));
                        if let Err(v) = s.credentials(user, secret) {
                            println!("credentials refused by the Sequence: {}", v.0);
                            return Outcome::Done;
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
                        return Outcome::Done;
                    }
                    Event::Closed { reason } => {
                        println!(
                            "[{:>6} ms] Closed: {reason:?}, {} ms after Connected",
                            self.ms(),
                            connected_at.map_or(0, |c: Instant| c.elapsed().as_millis())
                        );
                        s.with_framebuffer(|fb| self.last_picture(fb));
                        return Outcome::Done;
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
                    let bytes = down.load(Ordering::Relaxed);
                    if frames <= 6 {
                        println!(
                            "[{:>6} ms] update {frames}: {} ms after Connected, {} rects, {area} px, {bytes} bytes down",
                            self.ms(),
                            c.elapsed().as_millis(),
                            damage.rects().len()
                        );
                    }
                    if frames == 2 {
                        s.with_framebuffer(|fb| save_ppm(fb, &self.dir.join("vnc_first.ppm")));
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
        s.with_framebuffer(|fb| self.last_picture(fb));
        println!(
            "done: {frames} updates, {} bytes down, {} bytes up, connected {}",
            down.load(Ordering::Relaxed),
            up.load(Ordering::Relaxed),
            s.sequence().connected()
        );
        s.disconnect();
        std::thread::sleep(Duration::from_millis(300));
        Outcome::Done
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!("usage: vnc_snapshot <engine> <host> <port> <out-dir> [seconds]");
        std::process::exit(2);
    }
    let run = Run {
        engine: std::path::PathBuf::from(&a[1]),
        server: (a[2].clone(), a[3].parse().expect("port")),
        dir: std::path::PathBuf::from(&a[4]),
        secs: a.get(5).and_then(|s| s.parse().ok()).unwrap_or(10),
        t0: Instant::now(),
    };
    let tls_only = std::env::var("VNC_SNAPSHOT_ALLOWED").is_ok_and(|v| v == "tls");
    let request = Request {
        transport: Transport::Tcp,
        host: "127.0.0.1".into(),
        port: 0,
        tls_name: a[2].clone(),
        allowed: if tls_only { allowed::TLS } else { allowed::ALL },
        max_width: MAX_SIDE,
        max_height: MAX_SIDE,
        max_pixels: DEFAULT_MAX_PIXELS,
        pin: None,
        fast: false,
        clipboard: false,
        account_first: std::env::var_os("VNC_SNAPSHOT_USER").is_some(),
    };
    if let Outcome::Trust(r) = run.attempt(request) {
        println!("--- connecting again, trusting only that certificate");
        run.attempt(r);
    }
}
