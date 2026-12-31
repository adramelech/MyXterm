//! A server that answers anything, in any pieces, with urgent bytes between them. Must never panic or hang; what is shown
//! is what came; what is typed never reads as a window size to the server, and a size is sent only where it may be.
//!
//! The first byte chooses: 1 a command, 2 and 4 when the size is sent, 8 what follows is typed and not from the server.
//! A piece begins with its length; `FF b` is the urgent byte `b`.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_rlogin::{Config, Error, Line, Size, Transport};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

enum Piece {
    Data(Vec<u8>),
    Urgent(u8),
}

struct Server(VecDeque<Piece>);

impl Read for Server {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.0.pop_front() {
                None => return Ok(0),
                Some(Piece::Urgent(b)) => return Err(myxterm_rlogin::urgent(b)),
                Some(Piece::Data(d)) if d.is_empty() => {}
                Some(Piece::Data(mut d)) => {
                    let n = d.len().min(buf.len());
                    buf[..n].copy_from_slice(&d[..n]);
                    if n < d.len() {
                        self.0.push_front(Piece::Data(d.split_off(n)));
                    }
                    return Ok(n);
                }
            }
        }
    }
}

#[derive(Clone, Default)]
struct Sent(Arc<Mutex<Vec<u8>>>);

impl Write for Sent {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Nothing;

impl Line for Nothing {
    fn set_read_timeout(&self, _: Option<Duration>) -> io::Result<()> {
        Ok(())
    }
    fn close(&self) {}
}

fn pieces(mut data: &[u8]) -> VecDeque<Piece> {
    let mut out = VecDeque::new();
    while let Some((&n, rest)) = data.split_first() {
        if let (0xFF, Some((&b, rest))) = (n, rest.split_first()) {
            out.push_back(Piece::Urgent(b));
            data = rest;
            continue;
        }
        let (now, rest) = rest.split_at(rest.len().min(usize::from(n)));
        out.push_back(Piece::Data(now.to_vec()));
        data = rest;
    }
    out
}

const HELLO: &[u8] = b"\0ann\0oper\0xterm/38400\0";
const SIZE: &[u8] = b"\xff\xffss";

fuzz_target!(|data: &[u8]| {
    let Some((&how, input)) = data.split_first() else {
        return;
    };
    let cfg = Config {
        host: "fuzz".into(),
        port: 1,
        user: "oper".into(),
        local_user: "ann".into(),
        connect_timeout: Duration::from_secs(1),
    };
    let command = how & 1 != 0;
    let size = match how & 6 {
        0 => Size::Asked,
        2 => Size::AtStart,
        _ => Size::Never,
    };
    let typed = how & 8 != 0;
    let mut from = if typed {
        VecDeque::from([Piece::Data(vec![0])])
    } else {
        pieces(input)
    };
    if !typed && how & 16 != 0 {
        from.push_front(Piece::Data(vec![0]));
    }
    let came: Vec<u8> = from
        .iter()
        .flat_map(|p| match p {
            Piece::Data(d) => d.as_slice(),
            Piece::Urgent(_) => &[],
        })
        .copied()
        .collect();
    let asked = from.iter().any(|p| matches!(p, Piece::Urgent(0x80)));
    let sent = Sent::default();
    let t = Transport {
        reader: Box::new(Server(from)),
        writer: Box::new(sent.clone()),
        line: Box::new(Nothing),
    };
    let made = if command {
        myxterm_rlogin::shell_over(t, &cfg, b"uptime")
    } else {
        myxterm_rlogin::login_over(t, &cfg, "xterm", size, (80, 24))
    };
    let mut c = match made {
        Ok(c) => c,
        Err(Error::Refused { said, .. }) => {
            assert!(!said.chars().any(char::is_control), "{said:?}");
            return;
        }
        Err(_) => return,
    };
    assert_eq!(came.first(), Some(&0), "let in without the server's answer");
    let mut shown = Vec::new();
    c.reader.read_to_end(&mut shown).expect("read");
    if !command {
        assert_eq!(shown, came[1..], "what came is what is shown");
    }
    if command {
        return;
    }
    let told = sent.0.lock().unwrap().clone();
    let sizes = told[HELLO.len()..].chunks(12).count();
    match size {
        Size::Never => assert_eq!(sizes, 0),
        Size::Asked => assert_eq!(sizes > 0, asked),
        Size::AtStart => assert!(sizes > 0),
    }
    if typed {
        for p in pieces(input) {
            if let Piece::Data(d) = p {
                c.writer.write_all(&d).expect("write");
            }
        }
        let all = sent.0.lock().unwrap();
        let typed = &all[told.len()..];
        assert!(!typed.windows(4).any(|w| w == SIZE), "typed as a size");
    }
});
