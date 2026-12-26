//! The other end of a stream may decide the size and answer programs itself (TERM-113). Nobody else's stream does.

use myxterm_terminal::{Grid, Palette, Session, Size, Stream, StreamControl, StreamSpec};
use std::io::{Read, Write};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

struct Script(Receiver<Vec<u8>>, Arc<Control>);

impl Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self.0.recv() {
            // A size, between the bytes before and after it.
            Ok(b) if b[0] == b'#' => {
                if let Some(g) = self.1.grid.get() {
                    g.resize(u16::from(b[1]), u16::from(b[2]));
                }
                self.read(buf)
            }
            Ok(b) if b[0] == b'=' => {
                if let Some(g) = self.1.grid.get() {
                    g.keep(usize::from(b[1]));
                }
                self.read(buf)
            }
            Ok(b) => {
                buf[..b.len()].copy_from_slice(&b);
                Ok(b.len())
            }
            Err(_) => Ok(0),
        }
    }
}

struct Typed(Arc<Mutex<Vec<u8>>>);

impl Write for Typed {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct Control {
    decides: bool,
    grid: OnceLock<Grid>,
    told: Mutex<Vec<(u16, u16)>>,
}

impl StreamControl for Control {
    fn resize(&self, s: Size) {
        self.told.lock().unwrap().push((s.cols, s.rows));
    }
    fn grid(&self, grid: Grid) {
        if self.decides {
            grid.no_replies();
            let _ = self.grid.set(grid);
        }
    }
    fn close(&self) {}
}

fn size(cols: u16, rows: u16) -> Size {
    Size {
        cols,
        rows,
        cell_width: 8,
        cell_height: 16,
    }
}

fn wait(s: &Session, want: &str) {
    for _ in 0..500 {
        let snap = s.snapshot(&Palette::default());
        if snap.lines.iter().any(|l| l.text.contains(want)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("never {want}");
}

/// The session's size after both sides spoke, what the stream was told, and what the terminal answered.
fn talk(decides: bool) -> ((u16, u16), Vec<(u16, u16)>, String) {
    let (tx, rx) = channel::<Vec<u8>>();
    let control = Arc::new(Control {
        decides,
        ..Default::default()
    });
    let typed = Arc::new(Mutex::new(Vec::new()));
    let (c, t) = (control.clone(), typed.clone());
    let spec = StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            Ok(Stream {
                reader: Box::new(Script(rx, c.clone())),
                writer: Box::new(Typed(t)),
                control: c,
                banner: None,
            })
        }),
    };
    let mut s = Session::spawn_stream(spec, size(80, 24), |_| {}).unwrap();
    tx.send(vec![b'#', 50, 10]).unwrap();
    // "Where is the cursor?"
    tx.send(b"\x1b[6nready".to_vec()).unwrap();
    wait(&s, "ready");
    s.resize(size(100, 30));
    s.write(&b"x"[..]);
    for _ in 0..500 {
        if typed.lock().unwrap().ends_with(b"x") {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let now = s.size();
    let told = control.told.lock().unwrap().clone();
    let typed = String::from_utf8(typed.lock().unwrap().clone()).unwrap();
    ((now.cols, now.rows), told, typed)
}

#[test]
fn an_ordinary_stream_follows_the_view_and_its_terminal_answers() {
    let (now, told, typed) = talk(false);
    assert_eq!(now, (100, 30));
    assert!(told.contains(&(100, 30)), "{told:?}");
    assert_eq!(typed, "\x1b[1;1Rx");
}

#[test]
fn a_stream_that_decides_keeps_its_size_and_answers_itself() {
    let (now, told, typed) = talk(true);
    assert_eq!(now, (50, 10));
    assert!(!told.contains(&(100, 30)), "{told:?}");
    assert_eq!(typed, "x");
}

/// As large as the other end likes, but not so large that it costs the other tabs their memory.
#[test]
fn a_huge_size_is_cut() {
    let (tx, rx) = channel::<Vec<u8>>();
    let control = Arc::new(Control {
        decides: true,
        ..Default::default()
    });
    let c = control.clone();
    let spec = StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            Ok(Stream {
                reader: Box::new(Script(rx, c.clone())),
                writer: Box::new(Typed(Arc::default())),
                control: c,
                banner: None,
            })
        }),
    };
    let s = Session::spawn_stream(spec, size(80, 24), |_| {}).unwrap();
    tx.send(b"ready".to_vec()).unwrap();
    wait(&s, "ready");
    let g = control.grid.get().unwrap();
    g.resize(u16::MAX, u16::MAX);
    assert_eq!((s.size().cols, s.size().rows), (1000, 500));
    g.resize(0, 0);
    assert_eq!((s.size().cols, s.size().rows), (2, 1));
}

/// The other end may say how much scrollback is kept: less takes the oldest lines away, more brings none back.
#[test]
fn the_scrollback_has_the_length_the_stream_wants() {
    let (tx, rx) = channel::<Vec<u8>>();
    let control = Arc::new(Control {
        decides: true,
        ..Default::default()
    });
    let c = control.clone();
    let spec = StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            Ok(Stream {
                reader: Box::new(Script(rx, c.clone())),
                writer: Box::new(Typed(Arc::default())),
                control: c,
                banner: None,
            })
        }),
    };
    let s = Session::spawn_stream(spec, size(80, 24), |_| {}).unwrap();
    let lines = |from: usize| (from..from + 100).map(|i| format!("line {i}\r\n"));
    tx.send(lines(0).collect::<String>().into_bytes()).unwrap();
    wait(&s, "line 99");
    assert_eq!(s.scroll_position(), (0, 77));
    s.scroll_to_offset(60);
    tx.send(vec![b'=', 20]).unwrap();
    s.scroll_to_offset(0);
    tx.send(b"cut".to_vec()).unwrap();
    wait(&s, "cut");
    assert_eq!(s.scroll_position(), (0, 20));
    tx.send(lines(100).collect::<String>().into_bytes())
        .unwrap();
    wait(&s, "line 199");
    assert_eq!(s.scroll_position(), (0, 20));
    tx.send(vec![b'=', 200]).unwrap();
    tx.send(lines(200).collect::<String>().into_bytes())
        .unwrap();
    wait(&s, "line 299");
    assert_eq!(s.scroll_position(), (0, 120));
}

/// A shell of this computer: its terminal answers it, and it hears of every new size.
#[cfg(unix)]
#[test]
fn a_local_shell_is_answered_and_told_the_size() {
    let script = "stty raw -echo; printf '\\033[6n'; dd bs=1 count=6 2>/dev/null | od -An -c | tr -d ' \\n'; \
        i=0; while [ $i -lt 100 ]; do case \"$(stty size)\" in '30 100') printf 'SIZE-OK'; break;; esac; \
        i=$((i+1)); sleep 0.1; done; sleep 5";
    let cmd = myxterm_terminal::Command {
        program: Some("/bin/sh".into()),
        args: vec!["-c".into(), script.into()],
        ..Default::default()
    };
    let mut s = Session::spawn(&cmd, size(80, 24), |_| {}).unwrap();
    wait(&s, "033[1;1R");
    s.resize(size(100, 30));
    assert_eq!((s.size().cols, s.size().rows), (100, 30));
    wait(&s, "SIZE-OK");
}
