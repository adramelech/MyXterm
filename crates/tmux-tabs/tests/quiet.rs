//! tmux 3.8 can pause a pane for a slow connection and keep that to itself until it has something else to say
//! (REG-285): after much output that stops, it is asked for an answer, once.

use myxterm_terminal::{Session, Size, Stream, StreamControl, StreamSpec};
use myxterm_tmux::command::ANSWER;
use myxterm_tmux_tabs::Client;
use std::io::{Read, Write};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Said(Receiver<Vec<u8>>, Vec<u8>);

impl Read for Said {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.1.is_empty() {
            match self.0.recv() {
                Ok(b) => self.1 = b,
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.1.len());
        buf[..n].copy_from_slice(&self.1[..n]);
        self.1.drain(..n);
        Ok(n)
    }
}

/// Answers what the client has to know and counts how often it is asked for a sign of life.
struct Tmux {
    out: Sender<Vec<u8>>,
    asked: Arc<Mutex<usize>>,
    line: Vec<u8>,
}

impl Write for Tmux {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.line.extend_from_slice(b);
        while let Some(at) = self.line.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.line.drain(..=at).collect();
            let line = String::from_utf8_lossy(&line);
            for c in line.trim_end().split(" ; ") {
                let text = if c == ANSWER {
                    *self.asked.lock().unwrap() += 1;
                    "\n"
                } else if c.contains("#{version}") {
                    "3.8 1 1 $0 work\n"
                } else if c.starts_with("list-windows") {
                    "@1 0 1 %1 0000,80x24,0,0,1 0000,80x24,0,0,1 one\n"
                } else {
                    ""
                };
                let said = format!("%begin 1 1 1\n{text}%end 1 1 1\n");
                let _ = self.out.send(said.into_bytes());
            }
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct NoControl;
impl StreamControl for NoControl {
    fn resize(&self, _: Size) {}
    fn close(&self) {}
}

#[test]
fn reg_285_much_output_that_stops_is_asked_about_once() {
    let (tx, rx) = channel();
    let asked = Arc::new(Mutex::new(0));
    let (out, count) = (tx.clone(), asked.clone());
    let c = Client::new(|| {});
    let _first = Session::spawn_stream(
        c.gateway(StreamSpec {
            connecting: None,
            connect: Box::new(move || {
                let _ = out.send(b"\x1bP1000p%begin 1 0 0\n%end 1 0 0\n".to_vec());
                Ok(Stream {
                    reader: Box::new(Said(rx, Vec::new())),
                    writer: Box::new(Tmux {
                        out,
                        asked: count,
                        line: Vec::new(),
                    }),
                    control: Arc::new(NoControl),
                    banner: None,
                })
            }),
        }),
        Size {
            cols: 80,
            rows: 24,
            cell_width: 8,
            cell_height: 16,
        },
        |_| {},
    )
    .unwrap();
    for _ in 0..500 {
        if c.model().ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(c.model().ready);
    let pause = |ms| std::thread::sleep(Duration::from_millis(ms));
    tx.send(b"%output %1 a little\n".to_vec()).unwrap();
    pause(1500);
    assert_eq!(*asked.lock().unwrap(), 0, "nothing after a little output");
    // For longer than the wait, but without a pause.
    for _ in 0..15 {
        let line = format!("%output %1 {}\n", "x".repeat(4000));
        tx.send(line.into_bytes()).unwrap();
        pause(100);
    }
    assert_eq!(*asked.lock().unwrap(), 0, "not while it comes");
    pause(2500);
    assert_eq!(*asked.lock().unwrap(), 1, "once it is quiet, once");
}
