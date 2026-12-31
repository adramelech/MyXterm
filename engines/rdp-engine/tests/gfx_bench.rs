//! Graphics pipeline (MS-RDPEGFX) against legacy bitmap updates, on a real xrdp 0.10 server: the benchmark asked
//! for by review RDP_TLS_GFX_R1 B-3. Ignored by default; runs only with `MYXTERM_RDP_BENCH=1` on Linux, driven by
//! `benchmarks/rdp-gfx/run.sh` (CI workflow `rdp-bench.yml`), which starts xrdp + xorgxrdp in a Debian container
//! with one throwaway user per connection and a session script that switches its workload when a control file
//! appears (`$CTL/<user>/{text,video,end}`).
//!
//! Each connection (graphics mode x desktop size x round) goes through the same phases on one signed-in session:
//! `idle` (a static xterm), `latency` (a key press and its echo, repeated), `text` (an xterm scrolling 100 lines
//! a second), `video` (ffplay showing a 1280x720 30 fps test pattern), `hidden` (the video, with the tab hidden:
//! `Command::Visible(false)`, which sends Suppress Output). Measured per phase: bytes on the wire both ways (TLS
//! records, counted by a loopback relay in front of xrdp), frame batches the helper delivered (`FrameEnd`), the
//! damaged area the app saw (merged rects, an upper bound of the pixels written), CPU of the helper process, of
//! this process (the app side: the pipe reader writing into the framebuffer) and of the server (xrdp's
//! connection process and the session's Xorg), the helper's RSS, and per connection its peak RSS (VmHWM).
//!
//! Environment: `MYXTERM_RDP_BENCH_USERS` (comma list, one user per connection), `MYXTERM_RDP_TEST_PASSWORD` (the
//! same throwaway password for all of them), `MYXTERM_RDP_BENCH_CTL` (the control directory, shared with the
//! container), `MYXTERM_RDP_BENCH_OUT` (where `results.md` and `results.jsonl` go), optional
//! `MYXTERM_RDP_BENCH_SIZES` (default `1920x1080,3840x2160`), `MYXTERM_RDP_BENCH_ROUNDS` (default 2),
//! `MYXTERM_RDP_TEST_HOST` / `_PORT` (default 127.0.0.1:3389).

use myxterm_rdp::proto::{Command, ConnectRequest, Event, NlaPolicy, SecretText};
use myxterm_rdp::{Client, Update};
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const ENGINE: &str = env!("CARGO_BIN_EXE_myxterm-rdp-engine");
/// `/proc` CPU times are in USER_HZ, which is 100 on every Linux ABI.
const USER_HZ: f64 = 100.0;
const IDLE: Duration = Duration::from_secs(10);
const LOADED: Duration = Duration::from_secs(10);
const HIDDEN: Duration = Duration::from_secs(5);
const KEYS: usize = 40;

struct Cfg {
    host: String,
    port: u16,
    users: Vec<String>,
    password: Zeroizing<String>,
    ctl: PathBuf,
    out: PathBuf,
    sizes: Vec<(u16, u16)>,
    rounds: usize,
    /// A shell command that prints the server's log (xrdp.log), read before and after each connection.
    server_log: String,
    /// Lowercase text that only a connection using the graphics pipeline logs.
    gfx_mark: String,
}

fn cfg() -> Option<Cfg> {
    if std::env::var("MYXTERM_RDP_BENCH").ok().as_deref() != Some("1") {
        eprintln!("skipped: set MYXTERM_RDP_BENCH=1 (benchmarks/rdp-gfx/run.sh)");
        return None;
    }
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} is required"));
    let sizes = std::env::var("MYXTERM_RDP_BENCH_SIZES")
        .unwrap_or_else(|_| "1920x1080,3840x2160".into())
        .split(',')
        .map(|s| {
            let (w, h) = s.trim().split_once('x').expect("WxH");
            (w.parse().expect("width"), h.parse().expect("height"))
        })
        .collect();
    Some(Cfg {
        host: std::env::var("MYXTERM_RDP_TEST_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
        port: std::env::var("MYXTERM_RDP_TEST_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(3389),
        users: var("MYXTERM_RDP_BENCH_USERS")
            .split(',')
            .map(|u| u.trim().to_string())
            .collect(),
        password: Zeroizing::new(var("MYXTERM_RDP_TEST_PASSWORD")),
        ctl: PathBuf::from(var("MYXTERM_RDP_BENCH_CTL")),
        out: PathBuf::from(var("MYXTERM_RDP_BENCH_OUT")),
        sizes,
        rounds: std::env::var("MYXTERM_RDP_BENCH_ROUNDS")
            .ok()
            .and_then(|r| r.parse().ok())
            .unwrap_or(3),
        server_log: var("MYXTERM_RDP_BENCH_SERVER_LOG"),
        gfx_mark: var("MYXTERM_RDP_BENCH_GFX_MARK").to_lowercase(),
    })
}

// ---------------------------------------------------------------------------------------------------------------
// The wire: a loopback relay in front of the server that counts the bytes each way.

struct Wire {
    port: u16,
    to_client: Arc<AtomicU64>,
    to_server: Arc<AtomicU64>,
    /// Thread ids of the two pump threads: their CPU is subtracted from the app side's.
    tids: Arc<Mutex<Vec<u32>>>,
}

/// This thread's id, from `/proc/thread-self` (`<pid>/task/<tid>`).
fn thread_id() -> Option<u32> {
    std::fs::read_link("/proc/thread-self")
        .ok()?
        .file_name()?
        .to_str()?
        .parse()
        .ok()
}

fn relay(host: &str, port: u16) -> Wire {
    let listener = TcpListener::bind("127.0.0.1:0").expect("relay bind");
    let local = listener.local_addr().expect("relay addr").port();
    let to_client = Arc::new(AtomicU64::new(0));
    let to_server = Arc::new(AtomicU64::new(0));
    let upstream = format!("{host}:{port}");
    let (tc, ts) = (to_client.clone(), to_server.clone());
    let tids = Arc::new(Mutex::new(Vec::new()));
    let tids2 = tids.clone();
    std::thread::spawn(move || {
        let Ok((client, _)) = listener.accept() else {
            return;
        };
        let server = TcpStream::connect(&upstream).expect("connect to the RDP server");
        let _ = client.set_nodelay(true);
        let _ = server.set_nodelay(true);
        let pump = |mut from: TcpStream, mut to: TcpStream, n: Arc<AtomicU64>| {
            let tids = tids2.clone();
            std::thread::spawn(move || {
                if let Some(t) = thread_id() {
                    tids.lock().unwrap_or_else(|p| p.into_inner()).push(t);
                }
                let mut buf = vec![0u8; 64 * 1024];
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
                let _ = to.shutdown(Shutdown::Write);
            })
        };
        let a = pump(
            server.try_clone().expect("clone"),
            client.try_clone().expect("clone"),
            tc,
        );
        let b = pump(client, server, ts);
        let _ = a.join();
        let _ = b.join();
    });
    Wire {
        port: local,
        to_client,
        to_server,
        tids,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// /proc

fn proc_cpu_ticks(pid: u32) -> u64 {
    stat_cpu_ticks(&format!("/proc/{pid}/stat"))
}

fn stat_cpu_ticks(path: &str) -> u64 {
    let Ok(s) = std::fs::read_to_string(path) else {
        return 0;
    };
    // Fields after the parenthesised comm: state is field 3, utime 14, stime 15.
    let rest = &s[s.rfind(')').map_or(0, |i| i + 2)..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    let num = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    num(11) + num(12)
}

fn proc_status_kib(pid: &str, key: &str) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(key))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0)
}

/// Pids of the processes that serve RDP sessions: xrdp (one forked process per connection) and Xorg (one per
/// session).
fn server_pids() -> Vec<u32> {
    let mut v = Vec::new();
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        if matches!(comm.trim(), "xrdp" | "Xorg") {
            v.push(pid);
        }
    }
    v
}

// ---------------------------------------------------------------------------------------------------------------
// One connection.

struct Conn {
    client: Client,
    wakes: Receiver<()>,
    woken: Arc<AtomicU64>,
    wire: Wire,
    pid: u32,
    /// xrdp's connection process and the session's Xorg (those that appeared with this connection).
    server: Vec<u32>,
    size: (u16, u16),
    fulls: std::cell::Cell<u64>,
    since: Instant,
    /// While measuring the idle phase: what was drawn, when (ms since connected), how much, how many rects.
    trace: std::cell::RefCell<Option<Vec<String>>>,
}

#[derive(Clone, Copy, Default)]
struct Snap {
    to_client: u64,
    to_server: u64,
    woken: u64,
    helper: u64,
    app: u64,
    server: u64,
}

struct Phase {
    name: &'static str,
    secs: f64,
    to_client: u64,
    to_server: u64,
    /// UI wake-ups: one per `FrameEnd` the app had not yet looked at (the client coalesces until `poll`).
    wakeups: u64,
    damage_px: u64,
    /// How often the damage had collapsed to the whole desktop (more than the framebuffer's rect slots).
    full_damage: u64,
    /// Idle phase only: each draw.
    trace: Vec<String>,
    helper_cpu: f64,
    app_cpu: f64,
    server_cpu: f64,
    helper_rss_kib: u64,
}

impl Conn {
    fn snap(&self) -> Snap {
        Snap {
            to_client: self.wire.to_client.load(Ordering::Relaxed),
            to_server: self.wire.to_server.load(Ordering::Relaxed),
            woken: self.woken.load(Ordering::Relaxed),
            helper: proc_cpu_ticks(self.pid),
            app: proc_cpu_ticks(std::process::id()).saturating_sub(
                self.wire
                    .tids
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .iter()
                    .map(|t| stat_cpu_ticks(&format!("/proc/self/task/{t}/stat")))
                    .sum(),
            ),
            server: self.server.iter().map(|p| proc_cpu_ticks(*p)).sum(),
        }
    }

    /// Takes events and damage for `dur`; returns (events, damaged pixels). Any failure or exit ends the run.
    fn pump(&self, dur: Duration) -> (u64, u64) {
        let deadline = Instant::now() + dur;
        let (mut events, mut px) = (0u64, 0u64);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let _ = self
                .wakes
                .recv_timeout(left.min(Duration::from_millis(100)));
            events += self.events();
            px += self.take_damage();
        }
        (events, px)
    }

    fn events(&self) -> u64 {
        let mut batch = Vec::new();
        self.client.poll(&mut batch);
        for u in &batch {
            match u {
                Update::Event(Event::Failed {
                    kind,
                    phase,
                    message,
                }) => panic!("failed: {kind:?} in {phase:?}: {message}"),
                Update::Exited(why) => panic!("engine exited: {why:?}"),
                _ => {}
            }
        }
        batch.len() as u64
    }

    fn take_damage(&self) -> u64 {
        self.client.with_framebuffer(|fb| {
            let d = fb.take_damage();
            let px = if d.is_full() {
                self.fulls.set(self.fulls.get() + 1);
                u64::from(fb.width()) * u64::from(fb.height())
            } else {
                d.rects()
                    .iter()
                    .map(|r| u64::from(r.w) * u64::from(r.h))
                    .sum()
            };
            if px > 0
                && let Some(t) = self.trace.borrow_mut().as_mut()
            {
                t.push(format!(
                    "{} ms: {px} px, {}",
                    self.since.elapsed().as_millis(),
                    if d.is_full() {
                        "full (rect slots overflowed)".to_string()
                    } else {
                        format!("{} rects", d.rects().len())
                    }
                ));
            }
            px
        })
    }

    fn measure(&self, name: &'static str, dur: Duration) -> Phase {
        let a = self.snap();
        let fulls = self.fulls.get();
        let t = Instant::now();
        if name == "idle" {
            *self.trace.borrow_mut() = Some(Vec::new());
        }
        let (events, px) = self.pump(dur);
        let trace = self.trace.borrow_mut().take().unwrap_or_default();
        let secs = t.elapsed().as_secs_f64();
        let b = self.snap();
        let cpu = |x: u64, y: u64| (y.saturating_sub(x)) as f64 / USER_HZ / secs * 100.0;
        Phase {
            name,
            secs,
            to_client: b.to_client - a.to_client,
            to_server: b.to_server - a.to_server,
            // Every FrameEnd wakes the UI once; other events wake it too and are subtracted.
            wakeups: (b.woken - a.woken).saturating_sub(events),
            damage_px: px,
            full_damage: self.fulls.get() - fulls,
            trace,
            helper_cpu: cpu(a.helper, b.helper),
            app_cpu: cpu(a.app, b.app),
            server_cpu: cpu(a.server, b.server),
            helper_rss_kib: proc_status_kib(&self.pid.to_string(), "VmRSS:"),
        }
    }

    /// Waits until nothing has been drawn for `quiet` (at most `max`).
    fn settle(&self, quiet: Duration, max: Duration) {
        let end = Instant::now() + max;
        let mut last = Instant::now();
        while Instant::now() < end && last.elapsed() < quiet {
            let _ = self.wakes.recv_timeout(Duration::from_millis(100));
            self.events();
            if self.take_damage() > 0 {
                last = Instant::now();
            }
        }
    }

    /// Key press to the first damage after it, `KEYS` times (alternating `a` and Backspace in the idle xterm).
    fn latency(&self) -> Vec<f64> {
        let (w, h) = self.size;
        self.client.send(&Command::MouseMove {
            x: (w / 8).min(200),
            y: (h / 8).min(200),
        });
        self.settle(Duration::from_millis(800), Duration::from_secs(5));
        let mut v = Vec::with_capacity(KEYS);
        for i in 0..KEYS {
            self.settle(Duration::from_millis(250), Duration::from_secs(3));
            let sc = if i % 2 == 0 { 0x1E } else { 0x0E };
            let t = Instant::now();
            self.client.send_all(&[
                Command::Key {
                    scancode: sc,
                    down: true,
                },
                Command::Key {
                    scancode: sc,
                    down: false,
                },
            ]);
            let end = t + Duration::from_secs(2);
            let mut seen = None;
            while Instant::now() < end {
                let _ = self.wakes.recv_timeout(Duration::from_millis(50));
                self.events();
                if self.take_damage() > 0 {
                    seen = Some(t.elapsed().as_secs_f64() * 1000.0);
                    break;
                }
            }
            if let Some(ms) = seen {
                v.push(ms);
            }
        }
        v
    }
}

fn wait_for(
    c: &Client,
    rx: &Receiver<()>,
    secs: u64,
    done: impl Fn(&Update) -> bool,
) -> Vec<Update> {
    let mut all = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        let _ = rx.recv_timeout(Duration::from_millis(200));
        let mut batch = Vec::new();
        c.poll(&mut batch);
        let stop = batch.iter().any(&done);
        all.extend(batch);
        if stop {
            break;
        }
    }
    all
}

fn request(
    host: &str,
    port: u16,
    user: &str,
    size: (u16, u16),
    pin: Option<[u8; 32]>,
    legacy: bool,
) -> ConnectRequest {
    ConnectRequest {
        relayed: false,
        address_host: host.to_string(),
        address_port: port,
        server_name: host.to_string(),
        width: size.0,
        height: size.1,
        scale: 100,
        policy: NlaPolicy::Prefer,
        pin,
        username: user.to_string(),
        domain: String::new(),
        legacy_graphics: legacy,
        clipboard: myxterm_rdp::proto::ClipboardMode::Off,
        folders: Vec::new(),
        sound: myxterm_rdp::proto::SoundMode::Off,
        keyboard_layout: myxterm_rdp::layout::US,
        gateway: None,
    }
}

fn spawn(req: ConnectRequest) -> (Client, Receiver<()>, Arc<AtomicU64>) {
    let (tx, rx) = channel();
    let woken = Arc::new(AtomicU64::new(0));
    let w = woken.clone();
    let c = Client::spawn(
        Path::new(ENGINE),
        req,
        Box::new(move || {
            w.fetch_add(1, Ordering::Relaxed);
            let _ = tx.send(());
        }),
    )
    .expect("spawn engine");
    (c, rx, woken)
}

fn first_use_pin(cfg: &Cfg) -> [u8; 32] {
    let (c, rx, _) = spawn(request(
        &cfg.host,
        cfg.port,
        &cfg.users[0],
        (1024, 768),
        None,
        false,
    ));
    let seen = wait_for(&c, &rx, 30, |u| {
        matches!(
            u,
            Update::Exited(_)
                | Update::Event(Event::CertUntrusted(_))
                | Update::Event(Event::Failed { .. })
        )
    });
    seen.iter()
        .find_map(|u| match u {
            Update::Event(Event::CertUntrusted(i)) => Some(i.sha256),
            _ => None,
        })
        .unwrap_or_else(|| panic!("xrdp's certificate must be untrusted at first use: {seen:?}"))
}

fn connect(cfg: &Cfg, user: &str, size: (u16, u16), pin: [u8; 32], legacy: bool) -> Conn {
    let before = server_pids();
    let wire = relay(&cfg.host, cfg.port);
    let (client, wakes, woken) = spawn(request(
        "127.0.0.1",
        wire.port,
        user,
        size,
        Some(pin),
        legacy,
    ));
    let asked = wait_for(&client, &wakes, 30, |u| {
        matches!(
            u,
            Update::Exited(_)
                | Update::Event(Event::NeedPassword { .. })
                | Update::Event(Event::Failed { .. })
        )
    });
    let nonce = asked
        .iter()
        .find_map(|u| match u {
            Update::Event(Event::NeedPassword { nonce, nla: false }) => Some(*nonce),
            _ => None,
        })
        .unwrap_or_else(|| panic!("TLS password request expected: {asked:?}"));
    client.send(&Command::Password {
        nonce,
        secret: SecretText(cfg.password.clone()),
        blank: false,
    });
    let seen = wait_for(&client, &wakes, 60, |u| {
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
    let pid = client.pid();
    let mut conn = Conn {
        client,
        wakes,
        woken,
        wire,
        pid,
        server: Vec::new(),
        size,
        fulls: std::cell::Cell::new(0),
        since: Instant::now(),
        trace: std::cell::RefCell::new(None),
    };
    // The session's desktop: wait for the first pixels, then for the drawing to stop.
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end {
        let _ = conn.wakes.recv_timeout(Duration::from_millis(200));
        conn.events();
        if conn.take_damage() > 0 {
            break;
        }
    }
    conn.settle(Duration::from_secs(5), Duration::from_secs(40));
    conn.server = server_pids()
        .into_iter()
        .filter(|p| !before.contains(p))
        .collect();
    conn
}

fn server_log(cfg: &Cfg) -> Vec<String> {
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(&cfg.server_log)
        .output()
        .expect("run the server log command");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

fn signal(cfg: &Cfg, user: &str, what: &str) {
    std::fs::write(cfg.ctl.join(user).join(what), b"").expect("write a control file");
}

struct Run {
    mode: &'static str,
    requested: (u16, u16),
    size: (u16, u16),
    round: usize,
    /// Lines of the server's log, written during this connection, that only the graphics pipeline logs.
    gfx_lines: usize,
    phases: Vec<Phase>,
    latency_ms: Vec<f64>,
    helper_peak_kib: u64,
    server_pids: usize,
}

fn pct(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let i = ((s.len() - 1) as f64 * p).round() as usize;
    s[i]
}

fn run_one(cfg: &Cfg, user: &str, size: (u16, u16), pin: [u8; 32], legacy: bool) -> Run {
    std::fs::create_dir_all(cfg.ctl.join(user)).expect("control dir");
    for f in ["text", "video", "end"] {
        let _ = std::fs::remove_file(cfg.ctl.join(user).join(f));
    }
    let log_before = server_log(cfg).len();
    let c = connect(cfg, user, size, pin, legacy);
    let mut phases = vec![c.measure("idle", IDLE)];
    let latency_ms = c.latency();
    c.settle(Duration::from_secs(1), Duration::from_secs(5));
    signal(cfg, user, "text");
    c.pump(Duration::from_secs(2));
    phases.push(c.measure("text", LOADED));
    signal(cfg, user, "video");
    c.pump(Duration::from_secs(3));
    phases.push(c.measure("video", LOADED));
    c.client.send(&Command::Visible(false));
    c.pump(Duration::from_secs(1));
    phases.push(c.measure("hidden", HIDDEN));
    c.client.send(&Command::Visible(true));
    phases.push(c.measure("shown", Duration::from_secs(3)));
    let helper_peak_kib = proc_status_kib(&c.pid.to_string(), "VmHWM:");
    signal(cfg, user, "end");
    c.client.disconnect();
    let _ = wait_for(&c.client, &c.wakes, 15, |u| matches!(u, Update::Exited(_)));
    let log = server_log(cfg);
    let gfx_lines = log
        .get(log_before..)
        .unwrap_or_default()
        .iter()
        .filter(|l| l.to_lowercase().contains(&cfg.gfx_mark))
        .count();
    Run {
        mode: if legacy { "legacy" } else { "gfx" },
        requested: size,
        gfx_lines,
        size: c.size,
        round: 0,
        phases,
        latency_ms,
        helper_peak_kib,
        server_pids: c.server.len(),
    }
}

fn report(cfg: &Cfg, runs: &[Run]) {
    let mut md = String::new();
    let mut jl = String::new();
    let _ = writeln!(
        md,
        "| mode | desktop | round | phase | s | server→client KiB/s | client→server KiB/s | UI wake-ups/s | damaged Mpx/s (merged rects) | full-desktop damage | \
         helper CPU % | app CPU % | server CPU % | helper RSS MiB |"
    );
    let _ = writeln!(
        md,
        "|---|---|---|---|---|---|---|---|---|---|---|---|---|---|"
    );
    for r in runs {
        for p in &r.phases {
            let _ = writeln!(
                md,
                "| {} | {}x{} | {} | {} | {:.1} | {:.1} | {:.1} | {:.1} | {:.2} | {} | {:.1} | {:.1} | {:.1} | {:.1} |",
                r.mode,
                r.size.0,
                r.size.1,
                r.round,
                p.name,
                p.secs,
                p.to_client as f64 / 1024.0 / p.secs,
                p.to_server as f64 / 1024.0 / p.secs,
                p.wakeups as f64 / p.secs,
                p.damage_px as f64 / 1e6 / p.secs,
                p.full_damage,
                p.helper_cpu,
                p.app_cpu,
                p.server_cpu,
                p.helper_rss_kib as f64 / 1024.0
            );
            let _ = writeln!(
                jl,
                "{{\"mode\":\"{}\",\"width\":{},\"height\":{},\"round\":{},\"phase\":\"{}\",\"secs\":{:.3},\
                 \"bytes_to_client\":{},\"bytes_to_server\":{},\"wakeups\":{},\"damage_px\":{},\"full_damage\":{},\
                 \"helper_cpu_pct\":{:.3},\"app_cpu_pct\":{:.3},\"server_cpu_pct\":{:.3},\"helper_rss_kib\":{}}}",
                r.mode,
                r.size.0,
                r.size.1,
                r.round,
                p.name,
                p.secs,
                p.to_client,
                p.to_server,
                p.wakeups,
                p.damage_px,
                p.full_damage,
                p.helper_cpu,
                p.app_cpu,
                p.server_cpu,
                p.helper_rss_kib
            );
        }
    }
    let _ = writeln!(
        md,
        "\n| mode | desktop | round | key-to-echo median ms | p95 ms | echoes seen | helper peak RSS MiB | server pids | GFX log lines |"
    );
    let _ = writeln!(md, "|---|---|---|---|---|---|---|---|---|");
    for r in runs {
        let _ = writeln!(
            md,
            "| {} | {}x{} | {} | {:.1} | {:.1} | {}/{} | {:.1} | {} | {} |",
            r.mode,
            r.size.0,
            r.size.1,
            r.round,
            pct(&r.latency_ms, 0.5),
            pct(&r.latency_ms, 0.95),
            r.latency_ms.len(),
            KEYS,
            r.helper_peak_kib as f64 / 1024.0,
            r.server_pids,
            r.gfx_lines
        );
        let _ = writeln!(
            jl,
            "{{\"mode\":\"{}\",\"width\":{},\"height\":{},\"round\":{},\"latency_ms\":[{}],\"helper_peak_kib\":{}}}",
            r.mode,
            r.size.0,
            r.size.1,
            r.round,
            r.latency_ms
                .iter()
                .map(|v| format!("{v:.2}"))
                .collect::<Vec<_>>()
                .join(","),
            r.helper_peak_kib
        );
    }
    let _ = writeln!(md, "\nDraws during the idle phase (ms since connected):\n");
    for r in runs {
        let idle = &r.phases[0];
        let _ = writeln!(
            md,
            "- {} {}x{} round {}: {}",
            r.mode,
            r.size.0,
            r.size.1,
            r.round,
            if idle.trace.is_empty() {
                "none".to_string()
            } else {
                idle.trace.join("; ")
            }
        );
    }
    std::fs::create_dir_all(&cfg.out).expect("out dir");
    std::fs::write(cfg.out.join("results.md"), &md).expect("results.md");
    std::fs::write(cfg.out.join("results.jsonl"), &jl).expect("results.jsonl");
    println!("{md}");
}

impl Conn {
    /// Presses `n` keys in the xterm (alternating `a` and Backspace); how many of them drew something.
    fn keys_drawn(&self, n: usize) -> usize {
        let mut drawn = 0;
        for i in 0..n {
            self.settle(Duration::from_millis(250), Duration::from_secs(3));
            let sc = if i % 2 == 0 { 0x1E } else { 0x0E };
            self.client.send_all(&[
                Command::Key {
                    scancode: sc,
                    down: true,
                },
                Command::Key {
                    scancode: sc,
                    down: false,
                },
            ]);
            let end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < end {
                let _ = self.wakes.recv_timeout(Duration::from_millis(50));
                self.events();
                if self.take_damage() > 0 {
                    drawn += 1;
                    break;
                }
            }
        }
        drawn
    }

    /// (width, height, pixels that are not black) of the picture the app would show.
    fn picture(&self) -> (u16, u16, usize) {
        self.client.with_framebuffer(|fb| {
            let lit = fb
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] != 0 || p[1] != 0 || p[2] != 0)
                .count();
            (fb.width(), fb.height(), lit)
        })
    }
}

/// RC1 S11.04: after the desktop is resized (what hiding the sidebar does), xrdp 0.10 with the graphics pipeline
/// left the tab black for good: it closes the graphics channel and opens it again, and the engine refused the
/// second open. Here: resize a signed-in session several times, both ways; after each one the picture has the new
/// size, is not black, and keys typed into the xterm are drawn. The same with legacy graphics where the server
/// offers a resize there.
#[test]
#[ignore = "needs xrdp 0.10 with xorgxrdp: benchmarks/rdp-gfx/run.sh (CI workflow rdp-bench)"]
fn a_resized_desktop_keeps_drawing() {
    let Some(cfg) = cfg() else { return };
    let pin = first_use_pin(&cfg);
    // The last two users: the benchmark takes its own from the front.
    let users: Vec<&String> = cfg.users.iter().rev().take(2).collect();
    assert_eq!(users.len(), 2, "two users needed");
    let mut bad = Vec::new();
    for (user, legacy) in users.into_iter().zip([false, true]) {
        let mode = if legacy { "legacy" } else { "gfx" };
        std::fs::create_dir_all(cfg.ctl.join(user)).expect("control dir");
        let mut c = connect(&cfg, user, (1280, 800), pin, legacy);
        // The xterm takes the keys once the pointer is over it.
        c.client.send(&Command::MouseMove { x: 160, y: 100 });
        c.settle(Duration::from_millis(800), Duration::from_secs(5));
        let before = c.keys_drawn(6);
        eprintln!(
            "{mode}: before any resize {before} of 6 keys drew, picture {:?}",
            c.picture()
        );
        if before < 5 {
            bad.push(format!(
                "{mode}: before any resize only {before} of 6 keys drew"
            ));
        }
        for (step, (w, h)) in [(1600u16, 900u16), (1024, 768), (1600, 900), (1280, 800)]
            .into_iter()
            .enumerate()
        {
            c.client.send(&Command::Resize {
                width: w,
                height: h,
                scale: 100,
            });
            let seen = wait_for(&c.client, &c.wakes, 40, |u| {
                matches!(
                    u,
                    Update::Exited(_)
                        | Update::Event(Event::DesktopSize { .. })
                        | Update::Event(Event::ResizeUnavailable)
                        | Update::Event(Event::Failed { .. })
                )
            });
            let resized = seen.iter().any(|u| {
                matches!(u, Update::Event(Event::DesktopSize { width, height }) if (*width, *height) == (w, h))
            });
            if !resized {
                let unavailable = seen
                    .iter()
                    .any(|u| matches!(u, Update::Event(Event::ResizeUnavailable)));
                if legacy && unavailable && step == 0 {
                    eprintln!("legacy: the server offers no resize; nothing to check");
                } else {
                    let what: Vec<String> = seen
                        .iter()
                        .filter(|u| !matches!(u, Update::Event(Event::FrameEnd)))
                        .map(|u| format!("{u:?}"))
                        .collect();
                    bad.push(format!(
                        "{mode} step {step}: no resize to {w}x{h}: {what:?}"
                    ));
                }
                break;
            }
            c.size = (w, h);
            c.settle(Duration::from_secs(2), Duration::from_secs(30));
            let (fw, fh, lit) = c.picture();
            let drawn = c.keys_drawn(6);
            eprintln!("{mode} step {step}: {fw}x{fh}, {lit} lit pixels, {drawn} of 6 keys drew");
            if (fw, fh) != (w, h) {
                bad.push(format!(
                    "{mode} step {step}: picture is {fw}x{fh}, not {w}x{h}"
                ));
            }
            if lit == 0 {
                bad.push(format!(
                    "{mode} step {step}: the picture is black after the resize"
                ));
            }
            if drawn < 5 {
                bad.push(format!(
                    "{mode} step {step}: only {drawn} of 6 keys drew after the resize"
                ));
            }
        }
        signal(&cfg, user, "end");
        c.client.disconnect();
        let _ = wait_for(&c.client, &c.wakes, 15, |u| matches!(u, Update::Exited(_)));
    }
    assert!(bad.is_empty(), "resize checks failed:\n{}", bad.join("\n"));
}

#[test]
#[ignore = "needs xrdp 0.10 with xorgxrdp: benchmarks/rdp-gfx/run.sh (CI workflow rdp-bench)"]
fn gfx_vs_legacy() {
    let Some(cfg) = cfg() else { return };
    if !cfg!(target_os = "linux") {
        panic!("the benchmark reads /proc: Linux only");
    }
    let need = cfg.rounds * cfg.sizes.len() * 2;
    assert!(
        cfg.users.len() >= need,
        "{need} users needed (one session per connection), got {}",
        cfg.users.len()
    );
    let pin = first_use_pin(&cfg);
    let mut runs = Vec::new();
    let mut users = cfg.users.iter();
    for round in 0..cfg.rounds {
        for &size in &cfg.sizes {
            // Alternate which mode goes first, so a drift over the job does not favour one of them.
            let order = if round % 2 == 0 {
                [false, true]
            } else {
                [true, false]
            };
            for legacy in order {
                let user = users.next().expect("a user per connection");
                eprintln!(
                    "round {round}, {}x{}, {}: {user}",
                    size.0,
                    size.1,
                    if legacy { "legacy" } else { "gfx" }
                );
                let mut r = run_one(&cfg, user, size, pin, legacy);
                r.round = round;
                runs.push(r);
            }
        }
    }
    report(&cfg, &runs);

    // Gates (RDP_LAND_R1 L-4): what must hold whatever the ratios. Ratios and latency are reported, not gated.
    let mut bad = Vec::new();
    for r in &runs {
        let id = format!("{} {}x{} round {}", r.mode, r.size.0, r.size.1, r.round);
        if r.size != r.requested {
            bad.push(format!(
                "{id}: asked for {}x{}, got {}x{}",
                r.requested.0, r.requested.1, r.size.0, r.size.1
            ));
        }
        // The path really taken: the graphics pipeline only when asked for, never with legacy graphics.
        if (r.mode == "gfx") != (r.gfx_lines > 0) {
            bad.push(format!(
                "{id}: {} server log lines with {:?}",
                r.gfx_lines, cfg.gfx_mark
            ));
        }
        if r.server_pids == 0 {
            bad.push(format!("{id}: no server processes found for the session"));
        }
        let phase = |n: &str| r.phases.iter().find(|p| p.name == n).expect("phase");
        let idle = phase("idle");
        // A static desktop: nothing drawn, and the helper at the tick floor (3 ticks in 10 s).
        if idle.wakeups > 0 || idle.helper_cpu > 0.3 {
            bad.push(format!(
                "{id}: static desktop: {} wake-ups, helper CPU {:.2} %",
                idle.wakeups, idle.helper_cpu
            ));
        }
        if r.latency_ms.len() < KEYS * 9 / 10 {
            bad.push(format!(
                "{id}: only {} of {KEYS} key presses drew anything",
                r.latency_ms.len()
            ));
        }
        let video = phase("video");
        if video.wakeups == 0 || video.damage_px == 0 {
            bad.push(format!("{id}: nothing drawn during the video"));
        }
        let shown = phase("shown");
        if shown.damage_px == 0 {
            bad.push(format!("{id}: no repaint after the tab was shown again"));
        }
        // A 4K desktop needs about 256 MiB (1.0.0); the helper's soft limit is 512 MiB (alloc_cap.rs).
        if r.helper_peak_kib > 288 * 1024 {
            bad.push(format!(
                "{id}: helper peak RSS {} MiB > 288 MiB",
                r.helper_peak_kib / 1024
            ));
        }
    }
    assert!(
        bad.is_empty(),
        "benchmark gates failed:\n{}",
        bad.join("\n")
    );
}
