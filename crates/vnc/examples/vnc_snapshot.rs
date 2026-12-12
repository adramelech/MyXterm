//! Development tool: connects the real VNC engine to a server through the app's own `Session` (the same checks the
//! tab runs), saves the first full frame and a later one as PPM, and prints what happened. View only: no input is
//! ever sent. Direct route, non-PROD, no password (a server that asks for one ends the run).
//!
//! `cargo run -p myxterm-vnc --example vnc_snapshot -- <engine> <host> <port> <out-dir> [seconds]`

use myxterm_vnc::policy::Path;
use myxterm_vnc::proto::{DEFAULT_MAX_PIXELS, Event, MAX_SIDE, Request, Transport, allowed};
use myxterm_vnc::sequence::{Route, Sequence};
use myxterm_vnc::session::{Session, Update};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// A local TCP proxy that counts the bytes each way (the engine dials it instead of the server).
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

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!("usage: vnc_snapshot <engine> <host> <port> <out-dir> [seconds]");
        std::process::exit(2);
    }
    let engine = std::path::PathBuf::from(&a[1]);
    let port: u16 = a[3].parse().expect("port");
    let dir = std::path::PathBuf::from(&a[4]);
    let secs: u64 = a.get(5).and_then(|s| s.parse().ok()).unwrap_or(10);
    let (local, down, up) = counting_proxy(a[2].clone(), port);
    let request = Request {
        transport: Transport::Tcp,
        host: "127.0.0.1".into(),
        port: local,
        tls_name: a[2].clone(),
        allowed: allowed::ALL,
        max_width: MAX_SIDE,
        max_height: MAX_SIDE,
        max_pixels: DEFAULT_MAX_PIXELS,
        pin: None,
    };
    let route = Route {
        prod: false,
        path: Path::Direct,
    };
    let client = myxterm_vnc::Client::spawn(&engine, request.clone(), Box::new(|| {}))
        .expect("start the engine");
    let mut s = Session::new(client, Sequence::new(request, route));
    let t0 = Instant::now();
    let mut connected_at = None;
    let mut frames = 0u32;
    let mut first_frame = None;
    let mut out = Vec::new();
    while t0.elapsed() < Duration::from_secs(secs + 20) {
        out.clear();
        s.poll(&mut out);
        for u in out.drain(..) {
            match u {
                Update::Event(e) => match e {
                    Event::Security {
                        minor,
                        offered,
                        chosen,
                        ..
                    } => {
                        println!(
                            "[{:>6} ms] Security: RFB 3.{minor}, offered {offered:?}, chosen type {chosen}",
                            t0.elapsed().as_millis()
                        );
                        s.go().expect("go");
                    }
                    Event::NeedPassword { kind, .. } => {
                        println!("the server asks for a password ({kind:?}): not handled here");
                        s.disconnect();
                        return;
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
                            t0.elapsed().as_millis(),
                            name.as_str()
                        );
                    }
                    Event::Failed { kind, detail, .. } => {
                        println!("Failed: {kind:?} {:?}", detail.as_str());
                        return;
                    }
                    Event::Closed { reason } => {
                        println!("Closed: {reason:?}");
                        return;
                    }
                    other => println!("[{:>6} ms] {other:?}", t0.elapsed().as_millis()),
                },
                Update::Exited(why) => {
                    println!("engine exited: {why:?}");
                    return;
                }
            }
        }
        // FrameEnd is the reader's business (it wakes the UI); an update shows as damage on the framebuffer.
        if let Some(c) = connected_at {
            let damage = s.with_framebuffer(|fb| fb.take_damage()).unwrap_or_default();
            if !damage.is_empty() {
                frames += 1;
                let ms = c.elapsed().as_millis();
                let bytes = down.load(Ordering::Relaxed);
                let area: u64 = damage
                    .rects()
                    .iter()
                    .map(|r| u64::from(r.w) * u64::from(r.h))
                    .sum();
                if first_frame.is_none() {
                    first_frame = Some((ms, bytes));
                    s.with_framebuffer(|fb| save_ppm(fb, &dir.join("vnc_first.ppm")));
                    println!(
                        "[{:>6} ms] first frame: {ms} ms after Connected, {bytes} bytes from the server so far, \
                         {} rects, {area} px, full {}",
                        t0.elapsed().as_millis(),
                        damage.rects().len(),
                        damage.is_full()
                    );
                } else if frames <= 8 {
                    println!(
                        "[{:>6} ms] update {frames}: {} rects, {area} px, {bytes} bytes down in total",
                        t0.elapsed().as_millis(),
                        damage.rects().len()
                    );
                }
            }
            if c.elapsed() >= Duration::from_secs(secs) {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    s.with_framebuffer(|fb| save_ppm(fb, &dir.join("vnc_last.ppm")));
    println!(
        "done: {frames} updates seen, {} bytes down, {} bytes up, sequence connected {}",
        down.load(Ordering::Relaxed),
        up.load(Ordering::Relaxed),
        s.sequence().connected()
    );
    s.disconnect();
    std::thread::sleep(Duration::from_millis(300));
}
