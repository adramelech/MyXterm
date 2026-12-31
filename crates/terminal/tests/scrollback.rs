//! How many lines a terminal keeps is the user's choice (TERM-005). In a process of its own: the number is one for all.

use myxterm_terminal::{
    MAX_SCROLLBACK, Palette, SCROLLBACK_LINES, Session, Size, Stream, StreamControl, StreamSpec,
    scrollback, set_scrollback,
};
use std::io::{Cursor, Read};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

struct Script(Receiver<Vec<u8>>, Cursor<Vec<u8>>);

impl Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let n = self.1.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            match self.0.recv() {
                Ok(b) => self.1 = Cursor::new(b),
                Err(_) => return Ok(0),
            }
        }
    }
}

struct Quiet;

impl StreamControl for Quiet {
    fn resize(&self, _: Size) {}
    fn close(&self) {}
}

fn terminal() -> (Session, Sender<Vec<u8>>) {
    let (tx, rx) = channel();
    let spec = StreamSpec {
        connecting: None,
        connect: Box::new(move || {
            Ok(Stream {
                reader: Box::new(Script(rx, Cursor::default())),
                writer: Box::new(std::io::sink()),
                control: std::sync::Arc::new(Quiet),
                banner: None,
            })
        }),
    };
    let size = Size {
        cols: 20,
        rows: 5,
        cell_width: 8,
        cell_height: 16,
    };
    (Session::spawn_stream(spec, size, |_| {}).unwrap(), tx)
}

/// Prints `n` lines and gives the lines of scrollback there are then.
fn after(s: &Session, tx: &Sender<Vec<u8>>, n: usize, end: &str) -> usize {
    let mut text = "x\r\n".repeat(n);
    text.push_str(end);
    tx.send(text.into_bytes()).unwrap();
    for _ in 0..4000 {
        let snap = s.snapshot(&Palette::default());
        if snap.lines.iter().any(|l| l.text.contains(end)) {
            return snap.history;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("never {end}");
}

#[test]
fn new_terminals_keep_what_was_chosen_and_open_ones_get_more_but_never_less() {
    assert_eq!(scrollback(), SCROLLBACK_LINES);
    set_scrollback(1_000);
    let (s, tx) = terminal();
    assert_eq!(after(&s, &tx, 3_000, "one"), 1_000);

    // More: from now on, without losing what is there.
    set_scrollback(5_000);
    s.keep_more(scrollback());
    assert_eq!(after(&s, &tx, 3_000, "two"), 4_000);
    assert_eq!(after(&s, &tx, 3_000, "three"), 5_000);

    // Less is for new terminals.
    set_scrollback(1_000);
    s.keep_more(scrollback());
    assert_eq!(after(&s, &tx, 10, "four"), 5_000);
    let (s, tx) = terminal();
    assert_eq!(after(&s, &tx, 3_000, "one"), 1_000);

    // Always a limit.
    set_scrollback(usize::MAX);
    assert_eq!(scrollback(), MAX_SCROLLBACK);
    s.keep_more(usize::MAX);
    assert_eq!(
        after(&s, &tx, MAX_SCROLLBACK + 5_000, "end"),
        MAX_SCROLLBACK
    );
}
