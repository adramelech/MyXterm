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
