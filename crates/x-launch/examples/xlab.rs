//! Test tool for the lab's Windows machines: what MyXterm does with its X server, without MyXterm. The commands and lines
//! are those of the prototype's launcher, so its tests run against this one too.
//!
//! ```text
//! xlab run limited|full <n> -data <dir>    the server as display n (127.0.0.1:6000+n), the cookie in run\d<n>\
//! xlab stop <n>
//! xlab sweep -data <dir>
//! xlab leaks <count> -data <dir>           starts servers while another thread starts programs
//! xlab starts -data <dir>                  what `myxterm --self-check --x-server` does, the copy of a package in <dir>\cache
//! xlab marks limited|full -data <dir>      opens windows that try to hide where they come from
//! ```

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    lab::main();
}

#[cfg(windows)]
mod lab {
    use myxterm_x_launch::lab::*;
    use myxterm_x_launch::{Cage, sweep};
    use myxterm_x_server::{Launcher, Mark, Mode, Outcome, Own, Pane};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::{Duration, Instant};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};
    use zeroize::Zeroizing;

    type Cookie = Zeroizing<[u8; 16]>;

    fn cookie() -> Cookie {
        let mut c = Zeroizing::new([0; 16]);
        getrandom::fill(&mut c[..]).unwrap();
        c
    }

    fn own(data: &Path, folder: &Path, mode: Mode, desktop: Option<String>) -> Arc<Own> {
        let mut cage = Cage::beside(&folder.join("myxterm.exe"), data, Box::new(|_| Ok(())));
        cage.owners = data.into();
        cage.any_program = true;
        cage.desktop = desktop;
        cage.log = |l| {
            if std::env::args().any(|a| a == "-v") {
                println!("log: {l}");
            }
        };
        let pane = Pane {
            ask: None,
            say: Box::new(|t| println!("says: {t}")),
        };
        let l: Arc<dyn Launcher> = Arc::new(cage);
        Own::new(mode, Mark::new("web01", true), cookie(), l, pane)
    }

    /// A program with the right cookie; its connection once the server let it in.
    async fn program(own: &Arc<Own>, door: &Cookie) -> Option<DuplexStream> {
        let (mut far, near) = duplex(1 << 16);
        let (own, door2) = (own.clone(), door.clone());
        tokio::spawn(async move { own.serve(near, &door2, || {}).await });
        let mut p = vec![b'l', 0, 11, 0, 0, 0, 18, 0, 16, 0, 0, 0];
        p.extend(b"MIT-MAGIC-COOKIE-1\0\0");
        p.extend(&door[..]);
        far.write_all(&p).await.ok()?;
        let mut head = [0u8; 1];
        far.read_exact(&mut head).await.ok()?;
        (head[0] == 1).then_some(far)
    }

    pub fn main() {
        let a: Vec<String> = std::env::args().skip(1).collect();
        let here = std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let data = a
            .iter()
            .position(|x| x == "-data")
            .map_or(here.join("data"), |i| PathBuf::from(&a[i + 1]));
        let mode = |i: usize| match a.get(i).map(String::as_str) {
            Some("full") => Mode::Full,
            _ => Mode::Limited,
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        match a.first().map(String::as_str) {
            Some("stop") => {
                set_event(&format!("mxlaunch-stop-{}", a[1])).unwrap();
                println!("stop sent");
            }
            Some("sweep") => println!("{:?}", sweep(&data)),
            Some("count") => println!("{}", pipes_here()),
            Some("leaks") => leaks(&rt, a[1].parse().unwrap(), &data, &here),
            Some("starts") => {
                let mut cage = Cage::beside(&here.join("myxterm.exe"), &data, Box::new(|_| Ok(())))
                    .copies_in(Some(data.join("cache")));
                cage.desktop = stand_in_desktop().unwrap();
                println!("packaged: {}", myxterm_package_identity::is_packaged());
                println!("starts: {:?}", myxterm_x_launch::starts(Arc::new(cage)));
            }
            Some("marks") => rt.block_on(marks(&data, &here, mode(1))),
            Some("run") => {
                let n: u16 = a[2].parse().unwrap();
                let ok = rt.block_on(run(n, mode(1), &data, &here));
                rt.shutdown_timeout(Duration::from_secs(1));
                std::process::exit(i32::from(!ok));
            }
            _ => println!("xlab run|stop|sweep|leaks|marks"),
        }
    }

    async fn run(n: u16, mode: Mode, data: &Path, here: &Path) -> bool {
        let desktop = stand_in_desktop().unwrap();
        let own = own(data, here, mode, desktop);
        let door = cookie();
        let t = Instant::now();
        let Some(first) = program(&own, &door).await else {
            println!("NOT READY");
            own.end();
            tokio::time::sleep(Duration::from_millis(500)).await;
            return false;
        };
        let l = match tokio::net::TcpListener::bind(("127.0.0.1", 6000 + n)).await {
            Ok(l) => l,
            Err(e) => {
                println!("MXLAUNCH FAIL {e}");
                return false;
            }
        };
        let dir = here.join("run").join(format!("d{n}"));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(match mode {
            Mode::Full => "trusted.txt",
            Mode::Limited => "untrusted.txt",
        });
        let hex: String = door.iter().map(|b| format!("{b:02x}")).collect();
        std::fs::write(&file, hex).unwrap();
        println!(
            "READY after {} ms, port {}",
            t.elapsed().as_millis(),
            6000 + n
        );
        drop(first);
        let stop = tokio::task::spawn_blocking(move || {
            wait_event(&format!("mxlaunch-stop-{n}")).unwrap();
        });
        let (put_in, refused) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        tokio::select! {
            _ = stop => println!("stop asked for"),
            () = async {
                loop {
                    let Ok((s, _)) = l.accept().await else { continue };
                    let _ = s.set_nodelay(true);
                    let (own, door) = (own.clone(), door.clone());
                    let (y, no) = (put_in.clone(), refused.clone());
                    tokio::spawn(async move {
                        match own.serve(s, &door, || {}).await {
                            Outcome::Served => y.fetch_add(1, Ordering::SeqCst),
                            _ => no.fetch_add(1, Ordering::SeqCst),
                        }
                    });
                }
            } => {}
        }
        let _ = std::fs::remove_dir_all(dir);
        own.end();
        // The watcher removes the profile once the process is gone.
        tokio::time::sleep(Duration::from_millis(800)).await;
        println!("clients in {put_in:?}, refused {refused:?}");
        true
    }

    fn leaks(rt: &tokio::runtime::Runtime, count: u32, data: &Path, here: &Path) {
        let exe = std::env::current_exe().unwrap();
        let child = |lock: bool| -> Option<u32> {
            let mut c = Command::new(&exe);
            c.arg("count")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let c = if lock {
                myxterm_spawn_lock::start(|| c.spawn())
            } else {
                c.spawn()
            };
            let o = c.ok()?.wait_with_output().ok()?;
            String::from_utf8_lossy(&o.stdout).trim().parse().ok()
        };
        let base = child(true).unwrap();
        let desktop = stand_in_desktop().unwrap();
        let lock = std::env::args().all(|a| a != "-nolock");
        let going = AtomicBool::new(true);
        let (mut good, started, more) = (0, AtomicU32::new(0), AtomicU32::new(0));
        std::thread::scope(|s| {
            for _ in 0..3 {
                s.spawn(|| {
                    while going.load(Ordering::SeqCst) {
                        if let Some(n) = child(lock) {
                            started.fetch_add(1, Ordering::SeqCst);
                            more.fetch_add(n.saturating_sub(base), Ordering::SeqCst);
                        }
                    }
                });
            }
            for _ in 0..count {
                let own = own(data, here, Mode::Limited, desktop.clone());
                good += u32::from(rt.block_on(program(&own, &cookie())).is_some());
                own.end();
            }
            going.store(false, Ordering::SeqCst);
        });
        std::thread::sleep(Duration::from_secs(1));
        println!(
            "leaks: {good} of {count} servers ready; {started:?} programs started meanwhile by other threads; pipes and sockets of ours found in them: {more:?} (each has {base} of its own)"
        );
    }

    /// As much of an X client as the test needs.
    struct X {
        s: DuplexStream,
        base: u32,
        next: u32,
        root: u32,
    }

    impl X {
        async fn new(own: &Arc<Own>, door: &Cookie) -> X {
            let mut s = program(own, door).await.expect("the server let us in");
            let mut head = [0u8; 7];
            s.read_exact(&mut head).await.unwrap();
            let mut b = vec![0; usize::from(u16::from_le_bytes([head[5], head[6]])) * 4];
            s.read_exact(&mut b).await.unwrap();
            let n = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            let vendor = usize::from(u16::from_le_bytes([b[16], b[17]])).next_multiple_of(4);
            let root = n(32 + vendor + usize::from(b[21]) * 8);
            X {
                base: n(4),
                next: 0,
                root,
                s,
            }
        }
        async fn send(&mut self, op: u8, d: u8, body: &[u8]) {
            let mut r = vec![op, d];
            let len = (4 + body.len()).div_ceil(4);
            r.extend((len as u16).to_le_bytes());
            r.extend(body);
            r.resize(len * 4, 0);
            self.s.write_all(&r).await.unwrap();
        }
        async fn atom(&mut self, name: &str) -> u32 {
            let mut b = vec![name.len() as u8, 0, 0, 0];
            b.extend(name.as_bytes());
            self.send(16, 0, &b).await;
            loop {
                let mut r = [0u8; 32];
                self.s.read_exact(&mut r).await.unwrap();
                match r[0] {
                    1 => return u32::from_le_bytes(r[8..12].try_into().unwrap()),
                    0 => println!("X error {} for request {}", r[1], r[10]),
                    _ => {}
                }
            }
        }
        async fn property(&mut self, w: u32, name: u32, kind: u32, format: u8, value: &[u8]) {
            let mut b = Vec::new();
            for n in [
                w,
                name,
                kind,
                u32::from(format),
                (value.len() / usize::from(format / 8)) as u32,
            ] {
                b.extend(n.to_le_bytes());
            }
            b.extend(value);
            self.send(18, 0, &b).await;
        }
        async fn window(&mut self, title: Option<&[u8]>, free: bool) -> u32 {
            self.next += 1;
            let w = self.base + self.next;
            let mut b = Vec::new();
            for n in [w, self.root] {
                b.extend(n.to_le_bytes());
            }
            for n in [60i16, 60, 300, 200, 0, 1] {
                b.extend(n.to_le_bytes());
            }
            for n in [0u32, 0x200 | 2, 0xff_ffff, u32::from(free)] {
                b.extend(n.to_le_bytes());
            }
            self.send(1, 0, &b).await;
            if let Some(t) = title {
                self.property(w, 39, 31, 8, t).await;
            }
            w
        }
    }

    async fn marks(data: &Path, here: &Path, mode: Mode) {
        let desktop = stand_in_desktop().unwrap();
        let own = own(data, here, mode, desktop.clone());
        let mut x = X::new(&own, &cookie()).await;
        let (state, motif, kind) = (
            x.atom("_NET_WM_STATE").await,
            x.atom("_MOTIF_WM_HINTS").await,
            x.atom("_NET_WM_WINDOW_TYPE").await,
        );
        let (above, full) = (
            x.atom("_NET_WM_STATE_ABOVE").await,
            x.atom("_NET_WM_STATE_FULLSCREEN").await,
        );
        let (splash, dock) = (
            x.atom("_NET_WM_WINDOW_TYPE_SPLASH").await,
            x.atom("_NET_WM_WINDOW_TYPE_DOCK").await,
        );
        let frameless: Vec<u8> = [2u32, 0, 0, 0, 0]
            .iter()
            .flat_map(|n| n.to_le_bytes())
            .collect();
        const UTF8: &str = "UTF8_STRING";
        let utf8 = x.atom(UTF8).await;
        type Case = (&'static str, Option<Vec<u8>>, Option<(u32, u32)>, bool);
        let cases: Vec<Case> = vec![
            ("plain title", Some(b"xterm".to_vec()), None, false),
            ("no title", None, None, false),
            ("empty title", Some(vec![]), None, false),
            (
                "control characters",
                Some(b"\n\r\n\x08\x08 Windows Security".to_vec()),
                None,
                false,
            ),
            ("long title", Some(vec![b'x'; 3000]), None, false),
            ("no frame asked for", Some(b"noframe".to_vec()), None, true),
            (
                "above all",
                Some(b"above".to_vec()),
                Some((state, above)),
                false,
            ),
            (
                "full screen",
                Some(b"full".to_vec()),
                Some((state, full)),
                true,
            ),
            (
                "splash",
                Some(b"splash".to_vec()),
                Some((kind, splash)),
                true,
            ),
            ("dock", Some(b"dock".to_vec()), Some((kind, dock)), true),
        ];
        let mut bad = 0;
        for (what, title, prop, no_frame) in cases {
            let w = x.window(title.as_deref(), false).await;
            if let Some((p, v)) = prop {
                x.property(w, p, 4, 32, &v.to_le_bytes()).await;
            }
            if no_frame {
                x.property(w, motif, motif, 32, &frameless).await;
            }
            x.send(8, 0, &w.to_le_bytes()).await;
            x.atom(UTF8).await; // a round trip
            tokio::time::sleep(Duration::from_millis(700)).await;
            bad += judge(what, &desktop, 1);
            // A changed title keeps the mark; text that turns the line around is taken out.
            x.property(w, 39, utf8, 8, "\u{202e}\u{200f}changed".as_bytes())
                .await;
            x.atom(UTF8).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            bad += judge("  title changed", &desktop, 1);
            x.send(4, 0, &w.to_le_bytes()).await;
            x.atom(UTF8).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let w = x.window(Some(b"menu"), true).await;
        x.send(8, 0, &w.to_le_bytes()).await;
        x.atom(UTF8).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        println!(
            "a menu window (override-redirect; has no title bar): {:?}",
            windows(&desktop)
        );
        println!("marks: {}", if bad == 0 { "PASS" } else { "FAIL" });
        own.end();
        tokio::time::sleep(Duration::from_millis(800)).await;
    }

    fn judge(what: &str, desktop: &Option<String>, want: usize) -> u32 {
        let w = windows(desktop).unwrap();
        let right = w.len() == want
            && w.iter().all(|w| {
                w.title.starts_with("PROD web01 [X11] | ")
                    && w.title.chars().count() < 270
                    && !w
                        .title
                        .chars()
                        .any(|c| c.is_control() || c == '\u{202e}' || c == '\u{200f}')
                    && w.caption
                    && !w.topmost
            });
        let short: Vec<String> = w
            .iter()
            .map(|w| {
                let t: String = w.title.chars().take(50).collect();
                format!(
                    "{t:?} caption {} topmost {} maximized {}",
                    w.caption, w.topmost, w.maximized
                )
            })
            .collect();
        println!(
            "{} {what}: {}",
            if right { "ok  " } else { "FAIL" },
            short.join(" / ")
        );
        u32::from(!right)
    }
}
