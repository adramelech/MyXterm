//! Lab only: MyXterm's part of the X server without a screen, driven from standard input. Every byte goes the way of the app:
//! Own → Cage → View. `xmac <folder with the server> <limited|full> <socket for the programs> <width>x<height>`
//!
//! Commands: `list`, `png <file>`, `type <text>`, `key <keysym hex>`, `click <x> <y> [button]`, `drag <x> <y> <x> <y>`,
//! `paste <text>`, `copy`, `size <w> <h>`, `front <n>`, `close <n>`, `hide`, `show`, `latency <n>`, `wait <ms>`, `quit`.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use myxterm_x_launch::Cage;
    use myxterm_x_server::{Cookie, Mark, Mode, Own, Pane};
    use myxterm_x_view::{Notice, View};
    use std::io::{BufRead, Write};
    use std::path::Path;
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::{Duration, Instant};

    type Door = (
        Box<dyn Fn() -> std::io::Result<std::os::unix::net::UnixStream> + Send + Sync>,
        Cookie,
    );

    fn cookie() -> Cookie {
        let mut c = Cookie::new([0; 16]);
        getrandom::fill(&mut c[..]).expect("random");
        c
    }

    /// Uncompressed, so that no picture crate is needed: a PAM file, which `sips` does not read but every script does.
    fn save(v: &View, file: &str) {
        let (w, h, d) = v.with_framebuffer(|f| (f.width(), f.height(), f.data().to_vec()));
        let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
        d.as_chunks::<4>()
            .0
            .iter()
            .for_each(|p| out.extend([p[2], p[1], p[0]]));
        println!("{file}: {w}x{h} {:?}", std::fs::write(file, out));
    }

    pub fn main() {
        let a: Vec<String> = std::env::args().skip(1).collect();
        let [folder, mode, at, size] = &a[..] else {
            panic!("folder mode socket WxH");
        };
        let (w, h) = size.split_once('x').expect("WxH");
        let size: (u16, u16) = (w.parse().expect("w"), h.parse().expect("h"));
        let mode = if mode == "full" {
            Mode::Full
        } else {
            Mode::Limited
        };
        let (tell, notices) = mpsc::channel();
        let view: Arc<Mutex<Option<View>>> = Arc::default();
        let mut cage = Cage::beside(
            &Path::new(folder).join("myxterm"),
            Path::new("/nowhere"),
            Box::new(|_| Ok(())),
        );
        cage.any_program = true;
        cage.starter = std::env::var_os("XMAC_STARTER").map(Into::into);
        cage.max = myxterm_x_view::MAX;
        cage.log = |l| println!("  server: {l}");
        let to = view.clone();
        let back: Arc<Mutex<Option<Door>>> = Arc::default();
        let its = back.clone();
        cage.show = Some(Box::new(move |v| {
            let tell = tell.clone();
            let t = Instant::now();
            let look = v.look;
            let tell = Box::new(move |n| {
                look();
                let _ = tell.send((Instant::now(), n));
            });
            *its.lock().expect("door") = Some((v.door, v.programs));
            let new = View::open(v.stream, &v.cookie, size, tell).map_err(|e| e.to_string())?;
            println!(
                "window manager after {:.1} ms",
                t.elapsed().as_secs_f64() * 1e3
            );
            *to.lock().expect("view") = Some(new);
            Ok(())
        }));
        let door = cookie();
        println!(
            "cookie {}",
            door.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        let say = Box::new(|t| println!("  tab: {t}"));
        let own = Own::new(
            mode,
            Mark::new("lab", false),
            cookie(),
            Arc::new(cage),
            Pane { ask: None, say },
        );
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let _ = std::fs::remove_file(at);
        let listener = {
            let _in = rt.enter();
            tokio::net::UnixListener::bind(at).expect("socket")
        };
        let serve = own.clone();
        rt.spawn(async move {
            while let Ok((c, _)) = listener.accept().await {
                let (own, door) = (serve.clone(), door.clone());
                tokio::spawn(async move {
                    println!("  client: {:?}", own.serve(c, &door, || {}).await)
                });
            }
        });
        for line in std::io::stdin().lock().lines() {
            let line = line.expect("line");
            let mut w = line.split_whitespace();
            let what = w.next().unwrap_or("");
            let n: Vec<f64> = w.clone().filter_map(|s| s.parse().ok()).collect();
            let g = view.lock().expect("view");
            if what == "wait" {
                drop(g);
                std::thread::sleep(Duration::from_millis(n[0] as u64));
                continue;
            }
            let Some(v) = g.as_ref() else {
                println!("no server yet ({line})");
                continue;
            };
            match what {
                "paste" => {
                    println!("paste {}", v.paste(line[6..].replace("\\n", "\n")));
                    continue;
                }
                "copy" => {
                    let t = Instant::now();
                    let d = back.lock().expect("door");
                    let (door, cookie) = d.as_ref().expect("a server");
                    let got = door().and_then(|s| myxterm_x_view::copy(s, cookie));
                    println!("copy {:.1} ms: {got:?}", t.elapsed().as_secs_f64() * 1e3);
                    continue;
                }
                _ => {}
            }
            run(
                v,
                what,
                &n,
                line.split_once(' ').map_or("", |l| l.1),
                &notices,
            );
            let _ = std::io::stdout().flush();
            if what == "quit" {
                break;
            }
        }
        own.end();
        *view.lock().expect("view") = None;
        let _ = std::fs::remove_file(at);
        std::thread::sleep(Duration::from_millis(100));
    }

    fn run(
        v: &View,
        what: &str,
        n: &[f64],
        rest: &str,
        notices: &mpsc::Receiver<(Instant, Notice)>,
    ) {
        use myxterm_vnc::input::{Keyboard, Mouse};
        use myxterm_vnc::proto::Command;
        let mut keys = Keyboard::new();
        let mut mouse = Mouse::new();
        let p = |i: usize| n[i] as u16;
        match what {
            "list" => v.windows().iter().for_each(|w| println!("  {w:?}")),
            "png" => save(v, rest),
            "type" => {
                rest.chars().chain(['\n']).for_each(|c| {
                    assert!(v.input(keys.typed(c)));
                });
            }
            "key" => {
                let keysym = u32::from_str_radix(rest, 16).expect("hex");
                v.input(vec![
                    Command::Key { keysym, down: true },
                    Command::Key {
                        keysym,
                        down: false,
                    },
                ]);
            }
            "click" => {
                let b = 1 << (n.get(2).copied().unwrap_or(1.0) as u8 - 1);
                v.input(vec![
                    mouse.button(b, true, p(0), p(1)),
                    mouse.button(b, false, p(0), p(1)),
                ]);
            }
            "drag" => {
                let mut c = vec![mouse.button(1, true, p(0), p(1))];
                c.extend((1..=10).map(|i| {
                    let at = |a: f64, b: f64| (a + (b - a) * f64::from(i) / 10.0) as u16;
                    mouse.moved(at(n[0], n[2]), at(n[1], n[3]))
                }));
                c.push(mouse.button(1, false, p(2), p(3)));
                v.input(c);
            }
            "size" => v.resize(p(0), p(1)),
            "front" | "close" => {
                if let Some(w) = v.windows().get(n[0] as usize) {
                    if what == "front" {
                        v.bring_to_front(w.id)
                    } else {
                        v.close(w.id)
                    }
                }
            }
            "hide" | "show" => v.set_shown(what == "show"),
            "latency" => {
                let (mut sum, mut max, mut got) = (0f64, 0f64, 0);
                for _ in 0..p(0) {
                    std::thread::sleep(Duration::from_millis(40));
                    v.with_framebuffer(|f| {
                        let _ = f.take_damage();
                    });
                    while notices.try_recv().is_ok() {}
                    let t = Instant::now();
                    v.input(keys.typed('a'));
                    if let Ok((at, _)) = notices.recv_timeout(Duration::from_millis(500)) {
                        let ms = at.duration_since(t).as_secs_f64() * 1e3;
                        (sum, max, got) = (sum + ms, max.max(ms), got + 1);
                    }
                }
                println!(
                    "key to picture: {got} of {}, mean {:.2} ms, max {max:.2} ms",
                    p(0),
                    sum / f64::from(got)
                );
            }
            _ => {}
        }
    }
}
