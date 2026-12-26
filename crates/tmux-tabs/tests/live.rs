//! Against a real tmux on another computer. Not run by itself: it needs a host.
//!
//! `MXT_SSH`: a program that runs its last argument on the host (`ssh` with a key; `-tt` is put before it for a
//! terminal). `MXT_IN`: what to put before every command there (`podman exec -i box`), `MXT_TTY`: the same with a
//! terminal. `MXT_SLOW`: bytes a second that the connection takes at most. The host needs tmux and a session called `mxlive` is made and removed there.
//!
//! `MXT_SSH=… cargo test -p myxterm-tmux-tabs --test live -- --ignored --nocapture`

#![cfg(unix)]

use myxterm_terminal::{Palette, Session, Size, Stream, StreamControl, StreamSpec};
use myxterm_tmux::layout::Axis;
use myxterm_tmux_tabs::{Client, News};
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn var(n: &str) -> String {
    std::env::var(n).unwrap_or_default()
}

/// Runs `cmd` on the host and returns what it prints.
fn there(cmd: &str) -> String {
    let o = Command::new(var("MXT_SSH"))
        .arg(format!("{} {cmd}", var("MXT_IN")))
        .stdin(Stdio::null())
        .output()
        .expect("MXT_SSH");
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn tmux(args: &str) -> String {
    there(&format!("tmux -u {args}"))
}

/// A slow line.
struct Slow<R>(R, usize);

impl<R: Read> Read for Slow<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min((self.1 / 50).max(1));
        std::thread::sleep(Duration::from_millis(20));
        self.0.read(&mut buf[..n])
    }
}

struct Killer(Mutex<Child>);

impl StreamControl for Killer {
    fn close(&self) {
        let _ = self.0.lock().unwrap().kill();
    }
}

fn control() -> StreamSpec {
    let cmd = myxterm_tmux::control(&myxterm_tmux::Target::Name("mxlive".into())).unwrap();
    // The login shell's part.
    let cmd = if var("MXT_TTY").is_empty() {
        cmd
    } else {
        format!("{} {}", var("MXT_TTY"), cmd.trim_start_matches("exec "))
    };
    StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            let mut c = Command::new(var("MXT_SSH"))
                .args(["-tt", &cmd])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            Ok(Stream {
                reader: match var("MXT_SLOW").parse() {
                    Ok(n) => Box::new(Slow(c.stdout.take().unwrap(), n)),
                    Err(_) => Box::new(c.stdout.take().unwrap()),
                },
                writer: Box::new(c.stdin.take().unwrap()),
                control: Arc::new(Killer(Mutex::new(c))),
                banner: None,
            })
        }),
    }
}

fn session(spec: StreamSpec) -> Session {
    let size = Size {
        cols: 80,
        rows: 24,
        cell_width: 8,
        cell_height: 16,
    };
    Session::spawn_stream(spec, size, |_| {}).unwrap()
}

fn screen(s: &Session) -> String {
    let snap = s.snapshot(&Palette::default());
    let v: Vec<&str> = snap.lines.iter().map(|l| l.text.trim_end()).collect();
    v.join("\n").trim_end().to_string()
}

fn patience() -> Duration {
    Duration::from_secs(if var("MXT_SLOW").is_empty() { 25 } else { 60 })
}

fn wait(what: &str, mut ok: impl FnMut() -> bool) {
    let until = Instant::now() + patience();
    while !ok() {
        assert!(Instant::now() < until, "waited in vain: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The pane looks here as it does there.
fn same(what: &str, s: &Session, pane: u32) {
    let until = Instant::now() + patience();
    loop {
        let there = tmux(&format!("capture-pane -p -t %{pane}"));
        let there: Vec<&str> = there.lines().map(str::trim_end).collect();
        let there = there.join("\n").trim_end().to_string();
        let here = screen(s);
        if here == there {
            println!("ok: {what}");
            return;
        }
        assert!(
            Instant::now() < until,
            "{what}\n--- here {:?}\n{here}\n--- there\n{there}",
            s.size()
        );
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn opened(c: &Client) -> (u32, u32) {
    let mut got = None;
    wait("a new pane", || {
        for n in c.take().1 {
            match n {
                News::Opened { window, pane } => got = Some((window, pane)),
                News::Refused(t) => panic!("{t}"),
                News::TooMany(w) => panic!("window {w}"),
            }
        }
        got.is_some_and(|(w, p)| c.model().window(w).is_some_and(|w| w.all.has(p)))
    });
    got.unwrap()
}

#[test]
#[ignore = "needs a host with tmux: see the top of this file"]
fn a_real_tmux_shows_its_panes_here() {
    println!("{}", there("tmux -V").trim());
    tmux("kill-session -t =mxlive");
    tmux("new-session -d -s mxlive -x 100 -y 30");
    // Something from before, longer than the screen, with a wrapped line, colours and wide characters.
    tmux(
        "send-keys -t mxlive: \"PS1='$ '; clear; seq 1 60; head -c 150 /dev/zero | tr '\\0' a; echo; echo -e '\\e[31mred\\e[0m \\u6f22\\u5b57 \\u0436'\" Enter",
    );
    std::thread::sleep(Duration::from_secs(1));

    let c = Client::new(|| {});
    let first = session(c.gateway(control()));
    wait("the windows", || {
        if let Some(e) = &c.model().end {
            panic!("{e:?}\n{}", screen(&first));
        }
        c.model().first.is_some()
    });
    c.accept();
    let m = c.model();
    println!("tmux {} server {:?}", m.version, m.server);
    let (w, p) = (m.windows[0].id, m.first.unwrap());
    same("the picture at the beginning", &first, p);
    assert!(first.transcript().contains("\n17\n18\n19\n"), "scrollback");
    assert!(
        first.transcript().contains(&"a".repeat(150)),
        "a wrapped line is one line:\n{}",
        first.transcript()
    );

    c.set_sizes(vec![(w, (70, 20))]);
    wait("the size", || {
        first.size().cols == 70 && first.size().rows == 20
    });
    same("another size", &first, p);

    first.write(&b"echo typed; printf '\\xd0\\xb6 \\xe6\\xbc\\xa2|\\n'\r"[..]);
    wait("typing", || screen(&first).contains("ж 漢|"));
    same("typing", &first, p);

    let t = Instant::now();
    first.write(&b"seq 1 200000; echo done-$((1+1))\r"[..]);
    wait("much output", || screen(&first).contains("done-2"));
    println!("200000 lines in {:?}", t.elapsed());
    same("much output", &first, p);

    // A second pane while the first one never stops.
    first.write(&b"yes flood\r"[..]);
    wait("the flood", || screen(&first).contains("flood\nflood"));
    c.split(p, false);
    let (_, p2) = opened(&c);
    let second = session(c.pane(p2));
    let t = Instant::now();
    while !screen(&second).contains(['$', '#']) {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "no prompt: {:?} {:?}\n{:#?}\nthere:\n{}",
            screen(&second),
            second.exit_reason(),
            c.model(),
            tmux(&format!("capture-pane -p -t %{p2}"))
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let t = Instant::now();
    second.write(&b"echo quick-$((40+2))\r"[..]);
    wait("typing beside the flood", || {
        screen(&second).contains("quick-42")
    });
    println!("typing beside a flood answered in {:?}", t.elapsed());
    let t = Instant::now();
    first.write(&b"\x03"[..]);
    while !screen(&first).trim_end().ends_with('$') {
        assert!(
            t.elapsed() < patience(),
            "Ctrl+C didn't stop the flood: {:?}\nthere:\n{}\n{}",
            screen(&first),
            tmux(&format!("capture-pane -p -t %{p}")),
            tmux("list-clients")
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("Ctrl+C took {:?}", t.elapsed());
    same("after the flood", &first, p);
    same("the pane beside it", &second, p2);

    c.resize_pane(p, Axis::Cols, 20);
    wait("a moved line", || {
        first.size().cols == 20 && second.size().cols == 49
    });
    same("a narrow pane", &first, p);
    same("a wide pane", &second, p2);

    // Full-screen programs.
    let vi = if there("sh -c 'command -v vim'").trim().is_empty() {
        "vi"
    } else {
        "vim"
    };
    there("sh -c 'seq 1 500 | sed s/$/,漢字ж/ >/tmp/mxl'");
    second.write(format!("{vi} -u NONE /tmp/mxl\r").into_bytes());
    std::thread::sleep(Duration::from_secs(2));
    assert!(
        second.alt_screen() && screen(&second).contains("漢"),
        "alternate {}\n{}",
        second.alt_screen(),
        screen(&second)
    );
    second.write(&b"\x06\x06jjj"[..]);
    same(vi, &second, p2);
    c.resize_pane(p, Axis::Cols, 30);
    wait("vi's size", || second.size().cols == 39);
    same("vi in another size", &second, p2);
    // A new terminal on a pane with a full-screen program: also what is behind it.
    drop(second);
    let second = session(c.pane(p2));
    same("vi drawn anew", &second, p2);
    assert!(second.alt_screen());
    second.write(&b":q!\r"[..]);
    wait("vi's end", || !second.alt_screen());
    same("the screen behind vi", &second, p2);
    if !there("sh -c 'command -v htop'").trim().is_empty() {
        second.write(&b"htop\r"[..]);
        wait("htop", || screen(&second).contains("Load average"));
        second.write(&b"q"[..]);
        wait("htop's end", || !second.alt_screen());
        same("after htop", &second, p2);
    }

    // A paste of two lines waits at a prompt with bracketed paste, and is typed in `cat`.
    second.write(&b"clear; cat >/dev/null\r"[..]);
    same("cat", &second, p2);
    assert!(c.paste(p2, "one \"$HOME\" #{pid} \\ ж\ntwo; kill-server"));
    wait("a paste", || {
        let s = screen(&second);
        s.contains("one \"$HOME\" #{pid} \\ ж") && s.contains("two; kill-server")
    });
    second.write(&b"\r\x04"[..]);

    c.zoom(p2);
    wait("zoom", || {
        let m = c.model();
        m.window(w)
            .is_some_and(|w| w.shown.panes().len() == 1 && w.all.panes().len() == 2)
    });
    wait("the zoomed size", || second.size().cols == 70);
    same("zoomed", &second, p2);
    c.zoom(p2);

    c.rename(w, "a \"b\" #(id) ж");
    wait("the new name", || {
        c.model().window(w).unwrap().name == "a \"b\" #(id) ж"
    });
    c.new_window(w);
    let (w2, p3) = opened(&c);
    let third = session(c.pane(p3));
    wait("the new window's prompt", || !screen(&third).is_empty());
    c.set_sizes(vec![(w, (70, 20)), (w2, (90, 25))]);
    std::thread::sleep(Duration::from_secs(2));
    println!(
        "sizes of two windows: {:?} {:?}",
        third.size(),
        c.model().window(w).map(|w| (w.all.w, w.all.h))
    );

    // Somebody else at the same session, in a terminal of another size.
    let mut other = Command::new(var("MXT_SSH"))
        .args([
            "-tt",
            &format!(
                "stty cols 60 rows 15; {} env TERM=xterm tmux -u attach -t =mxlive",
                var("MXT_TTY")
            ),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(4));
    println!(
        "with a 60x15 terminal attached: {:?}, clients:\n{}",
        c.model().window(w).map(|w| (w.all.w, w.all.h)),
        tmux("list-clients")
    );
    same("beside another client", &first, p);
    let _ = other.kill();
    let _ = other.wait();

    c.kill_pane(p2);
    wait("the closed pane", || second.exit_reason().is_some());
    println!(
        "closed pane: {:?} {:?}",
        second.exit_reason(),
        second.end_kind()
    );

    // Leaving: everything goes on there.
    drop(third);
    c.detach();
    wait("the end", || first.exit_reason().is_some());
    println!("detached: {:?} {:?}", first.exit_reason(), first.end_kind());
    let left = tmux("list-windows -t =mxlive");
    assert_eq!(left.lines().count(), 2, "{left}");

    // And again.
    let c = Client::new(|| {});
    let first = session(c.gateway(control()));
    wait("the windows again", || c.model().first.is_some());
    assert_eq!(c.model().server, m.server);
    same("attached again", &first, c.model().first.unwrap());
    tmux("kill-session -t =mxlive");
    wait("the session's end", || c.model().end.is_some());
    println!("killed: {:?}", c.model().end);
}
