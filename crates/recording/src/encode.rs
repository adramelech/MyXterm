//! Received bytes → asciicast v2 lines.

use myxterm_sessionlog::{Encoder, Names, clean_line};
use std::io::Write;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Longest title in the header, in characters.
const MAX_TITLE: usize = 160;

/// "Core switch · ops@sw1.example.test:22": the session, user, host and port, nothing else.
pub fn title_for(n: &Names) -> String {
    let mut s = n.session.clone();
    if !n.host.is_empty() && n.host != "local" {
        if !s.is_empty() {
            s.push_str(" · ");
        }
        if !n.user.is_empty() {
            s.push_str(&n.user);
            s.push('@');
        }
        s.push_str(&n.host);
        if !n.port.is_empty() {
            s.push(':');
            s.push_str(&n.port);
        }
    }
    clean_line(&s, MAX_TITLE)
}

/// Writes one recording. Each event is one line, so a file that breaks off plays up to its last whole line.
pub struct CastWriter {
    title: String,
    size: (u16, u16),
    /// Time of the last event since the start. Grows by the wall clock's steps forward; a clock set back adds nothing.
    at: Duration,
    last: SystemTime,
    /// The beginning of a character whose rest has not arrived.
    held: Vec<u8>,
}

impl CastWriter {
    pub fn new(title: String, size: (u16, u16)) -> CastWriter {
        CastWriter {
            title,
            size: (size.0.max(1), size.1.max(1)),
            at: Duration::ZERO,
            last: SystemTime::now(),
            held: Vec::with_capacity(4),
        }
    }

    /// `[1.250000, "o", "…"]`; nothing at all when `body` writes nothing.
    fn event(&self, kind: char, out: &mut Vec<u8>, body: impl FnOnce(&mut Vec<u8>)) {
        let start = out.len();
        let (s, us) = (self.at.as_secs(), self.at.subsec_micros());
        let _ = write!(out, "[{s}.{us:06}, \"{kind}\", \"");
        let empty = out.len();
        body(out);
        if out.len() == empty {
            return out.truncate(start);
        }
        out.extend_from_slice(b"\"]\n");
    }
}

/// `s` inside a JSON string.
fn escape(s: &str, out: &mut Vec<u8>) {
    for b in s.bytes() {
        match b {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            0..=0x1f | 0x7f => {
                let _ = write!(out, "\\u{b:04x}");
            }
            _ => out.push(b),
        }
    }
}

const LOST: &str = "\u{fffd}";

/// The text of `bytes`; a character cut off at the end waits in `held`, a byte that is no UTF-8 becomes U+FFFD.
fn text(held: &mut Vec<u8>, mut bytes: &[u8], out: &mut Vec<u8>) {
    while let (false, Some((&b, rest))) = (held.is_empty(), bytes.split_first()) {
        held.push(b);
        match std::str::from_utf8(held) {
            Ok(s) => {
                escape(s, out);
                held.clear();
            }
            Err(e) if e.error_len().is_none() => {}
            Err(_) => {
                // `b` starts something new: it is looked at again.
                escape(LOST, out);
                held.clear();
                continue;
            }
        }
        bytes = rest;
    }
    while !bytes.is_empty() {
        let e = match std::str::from_utf8(bytes) {
            Ok(s) => return escape(s, out),
            Err(e) => e,
        };
        let (good, bad) = bytes.split_at(e.valid_up_to());
        escape(std::str::from_utf8(good).unwrap_or_default(), out);
        match e.error_len() {
            Some(n) => {
                escape(LOST, out);
                bytes = &bad[n..];
            }
            None => return held.extend_from_slice(bad),
        }
    }
}

impl Encoder for CastWriter {
    fn begin(&mut self, out: &mut Vec<u8>) {
        let started = (self.last.duration_since(UNIX_EPOCH)).map_or(0, |d| d.as_secs());
        let (w, h) = self.size;
        let _ = write!(
            out,
            "{{\"version\": 2, \"width\": {w}, \"height\": {h}, \"timestamp\": {started}, \"title\": \""
        );
        escape(&self.title, out);
        out.extend_from_slice(b"\", \"env\": {\"TERM\": \"xterm-256color\"}}\n");
    }

    fn chunk(&mut self, bytes: &[u8], at: SystemTime, size: (u16, u16), out: &mut Vec<u8>) {
        self.at += at.duration_since(self.last).unwrap_or_default();
        self.last = at;
        if size != self.size && size.0 > 0 && size.1 > 0 {
            self.size = size;
            self.event('r', out, |o| {
                let _ = write!(o, "{}x{}", size.0, size.1);
            });
        }
        let mut held = std::mem::take(&mut self.held);
        self.event('o', out, |o| text(&mut held, bytes, o));
        self.held = held;
    }

    fn finish(&mut self, out: &mut Vec<u8>) {
        if !std::mem::take(&mut self.held).is_empty() {
            self.event('o', out, |o| escape(LOST, o));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(pieces: &[&[u8]]) -> String {
        let (mut held, mut out) = (Vec::new(), Vec::new());
        for p in pieces {
            text(&mut held, p, &mut out);
        }
        let json = format!("\"{}\"", String::from_utf8(out).expect("utf-8"));
        serde_json::from_str(&json).expect("a JSON string")
    }

    #[test]
    fn characters_cut_anywhere_come_out_whole() {
        let s = "a\u{e9}\u{20ac}\u{1f600}\x1b[0m\"\\\r\n\u{7f}z";
        for cut in 0..=s.len() {
            assert_eq!(joined(&[&s.as_bytes()[..cut], &s.as_bytes()[cut..]]), s);
        }
        let single: Vec<&[u8]> = s.as_bytes().chunks(1).collect();
        assert_eq!(joined(&single), s);
    }

    #[test]
    fn bytes_that_are_no_text_are_marked_and_nothing_after_them_is_lost() {
        assert_eq!(joined(&[b"a\xffb"]), "a\u{fffd}b");
        assert_eq!(joined(&[b"a\xe2\x82", b"b"]), "a\u{fffd}b");
        assert_eq!(joined(&[b"\xe2", b"\xe2\x82\xac"]), "\u{fffd}\u{20ac}");
    }
}
