//! OSC 7 working-directory reports (TERM-011): `ESC ] 7 ; file://host/path` ended by BEL or ST.
//!
//! The remote side is untrusted (REG-014, REG-016): the payload is length-capped, percent-decoded strictly, must be
//! UTF-8, absolute, free of control and invisible format characters and of `..` segments; the host is a plain host
//! name. Anything else is ignored. Shells don't send OSC 7 by themselves; the snippet users can add is in
//! `docs/user/OSC7.md`. The host in a report is only a claim: anything printed into the terminal (`cat`, a log line)
//! can contain a report, so a consumer must match it against the bound host exactly ([`same_host`]) and treat a
//! follow as a convenience, never as authentication.
//!
//! The scanner sits on the PTY read path, so it never allocates per byte: in the ground state it only looks for ESC,
//! and a capture buffer of at most [`MAX_OSC7_LEN`] bytes is reused. [`Osc7Watcher`] adds what the PTY thread needs
//! under hostile output (design review R1 M6): repeats are dropped before parsing, parsing reuses buffers, and reports are
//! coalesced into a latest-only [`CwdSlot`] with at most one pending wake-up, so a flood can't grow a queue.

use std::sync::{Arc, Mutex};

/// Longest OSC 7 payload accepted (bytes after `7;`). Longer reports are dropped whole.
pub const MAX_OSC7_LEN: usize = 4096;

/// A directory reported by the shell running in the terminal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkingDir {
    /// The host the shell says it runs on, lower-cased; empty when the URL had none (`file:///path`).
    pub host: String,
    /// Absolute POSIX path, decoded and normalised (no `.`, no empty segments, no trailing `/` except the root).
    pub path: String,
}

/// Parses an OSC 7 payload (the bytes after `7;`). `None` for anything malformed.
pub fn parse_osc7(payload: &[u8]) -> Option<WorkingDir> {
    let mut out = WorkingDir::default();
    let mut scratch = Vec::new();
    parse_osc7_into(payload, &mut out, &mut scratch).then_some(out)
}

/// Invisible Unicode format characters (bidi overrides and isolates, zero-width, soft hyphen, BOM): they pass
/// `char::is_control` but can make a displayed path lie about itself (design review R1 M5).
fn is_format_char(c: char) -> bool {
    matches!(c, '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}')
}

/// [`parse_osc7`] into caller-owned buffers: no allocation once `out` and `scratch` have grown to the report's size.
/// Returns false (with `out` in an unspecified state) for anything malformed.
pub fn parse_osc7_into(payload: &[u8], out: &mut WorkingDir, scratch: &mut Vec<u8>) -> bool {
    if payload.len() > MAX_OSC7_LEN {
        return false;
    }
    let Ok(text) = std::str::from_utf8(payload) else {
        return false;
    };
    if !text
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("file://"))
    {
        return false;
    }
    let rest = &text[7..];
    let Some(slash) = rest.find('/') else {
        return false;
    };
    let (host, encoded) = rest.split_at(slash);
    if host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return false;
    }
    if !percent_decode_into(encoded.as_bytes(), scratch) {
        return false;
    }
    let Ok(decoded) = std::str::from_utf8(scratch) else {
        return false;
    };
    if decoded.chars().any(|c| c.is_control() || is_format_char(c)) {
        return false;
    }
    out.path.clear();
    for segment in decoded.split('/') {
        match segment {
            "" | "." => {}
            ".." => return false,
            s => {
                out.path.push('/');
                out.path.push_str(s);
            }
        }
    }
    if out.path.is_empty() {
        out.path.push('/');
    }
    out.host.clear();
    out.host
        .extend(host.chars().map(|c| c.to_ascii_lowercase()));
    true
}

/// Strict `%XX` decoding into `out` (cleared first); a bad escape rejects the whole path. `%2F` decodes to `/`, which
/// then separates segments like a literal slash (so `%2e%2e` traversal is still refused).
fn percent_decode_into(s: &[u8], out: &mut Vec<u8>) -> bool {
    out.clear();
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%' {
            let digit = |j: usize| s.get(j).and_then(|&b| (b as char).to_digit(16));
            let (Some(hi), Some(lo)) = (digit(i + 1), digit(i + 2)) else {
                return false;
            };
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    true
}

/// Whether an OSC 7 host names the machine a session is bound to: an exact, case-insensitive match with one of
/// `bound` (the session's own host, or what `hostname` printed on it). No short-name or prefix rules: `web01` does not
/// match `web01.prod.example`, and `10` does not match `10.0.0.5` (design review R1 M5). An empty host never matches.
pub fn same_host(reported: &str, bound: &[&str]) -> bool {
    !reported.is_empty()
        && bound
            .iter()
            .any(|b| !b.is_empty() && b.eq_ignore_ascii_case(reported))
}

/// The latest OSC 7 report of one terminal, shared between the PTY thread (writer) and the UI (reader). Holds one
/// value, never a queue: a flood of reports costs one slot and at most one pending wake-up.
#[derive(Debug, Default)]
pub struct CwdSlot {
    inner: Mutex<SlotInner>,
    /// The next report counts even if it equals the one before ([`CwdSlot::expect_repeat`]).
    repeat: std::sync::atomic::AtomicBool,
}

#[derive(Debug, Default)]
struct SlotInner {
    value: WorkingDir,
    have: bool,
    /// A wake-up was sent and the UI hasn't taken the value yet.
    pending: bool,
}

impl CwdSlot {
    pub fn new() -> Arc<CwdSlot> {
        Arc::new(CwdSlot::default())
    }

    /// Stores `wd` (reusing the slot's buffers). True when the reader should be woken (nothing was pending).
    fn store(&self, wd: &WorkingDir) -> bool {
        let Ok(mut s) = self.inner.lock() else {
            return false;
        };
        s.value.host.clone_from(&wd.host);
        s.value.path.clone_from(&wd.path);
        s.have = true;
        !std::mem::replace(&mut s.pending, true)
    }

    /// The latest report if it arrived since the last `take` (UI side; allocates the copy here, not on the PTY thread).
    pub fn take(&self) -> Option<WorkingDir> {
        let mut s = self.inner.lock().ok()?;
        if !std::mem::replace(&mut s.pending, false) {
            return None;
        }
        Some(s.value.clone())
    }

    /// Lets the next report through even if it says the same as the last one. A shell that comes back from another
    /// host which reported nothing says exactly what it said before, and that it said it again is the news.
    pub fn expect_repeat(&self) {
        self.repeat
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// The latest report, if any.
    pub fn latest(&self) -> Option<WorkingDir> {
        let s = self.inner.lock().ok()?;
        s.have.then(|| s.value.clone())
    }
}

/// Watches PTY output for OSC 7 and publishes valid reports to a [`CwdSlot`]. Steady state allocates nothing: a report
/// equal to the previous raw payload is dropped before parsing (unless [`CwdSlot::expect_repeat`] asked for it), and parsing reuses its buffers.
pub struct Osc7Watcher {
    scanner: Osc7Scanner,
    last: Vec<u8>,
    parsed: WorkingDir,
    scratch: Vec<u8>,
    slot: Arc<CwdSlot>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Osc7Watcher {
    /// `wake` runs on the PTY thread when a new report is waiting in `slot` (at most once until the slot is taken).
    pub fn new(slot: Arc<CwdSlot>, wake: Arc<dyn Fn() + Send + Sync>) -> Osc7Watcher {
        Osc7Watcher {
            scanner: Osc7Scanner::new(),
            last: Vec::new(),
            parsed: WorkingDir::default(),
            scratch: Vec::new(),
            slot,
            wake,
        }
    }

    pub fn observe(&mut self, bytes: &[u8]) {
        let Osc7Watcher {
            scanner,
            last,
            parsed,
            scratch,
            slot,
            wake,
        } = self;
        scanner.feed_raw(bytes, |payload| {
            let again = slot
                .repeat
                .swap(false, std::sync::atomic::Ordering::Relaxed);
            if payload == last.as_slice() && !again {
                return;
            }
            last.clear();
            last.extend_from_slice(payload);
            if parse_osc7_into(payload, parsed, scratch) && slot.store(parsed) {
                wake();
            }
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Esc,
    /// `ESC ]`
    Osc,
    /// `ESC ] 7`
    Seven,
    /// Collecting the payload.
    Payload,
    /// ESC inside the payload (maybe the start of ST).
    PayloadEsc,
    /// Inside some other OSC or an over-long payload: skip to its end.
    Skip,
    SkipEsc,
}

/// Finds OSC 7 reports in a byte stream split at arbitrary points. Other sequences pass by untouched (the VT parser
/// still sees every byte; this only watches).
pub struct Osc7Scanner {
    state: State,
    buf: Vec<u8>,
}

impl Default for Osc7Scanner {
    fn default() -> Osc7Scanner {
        Osc7Scanner::new()
    }
}

impl Osc7Scanner {
    pub fn new() -> Osc7Scanner {
        Osc7Scanner {
            state: State::Ground,
            buf: Vec::new(),
        }
    }

    /// Feeds bytes; calls `found` for each complete, valid report (allocates per report: tests and tools; the PTY
    /// thread uses [`Osc7Watcher`]).
    pub fn feed(&mut self, bytes: &[u8], mut found: impl FnMut(WorkingDir)) {
        self.feed_raw(bytes, |payload| {
            if let Some(wd) = parse_osc7(payload) {
                found(wd);
            }
        });
    }

    /// Feeds bytes; calls `found` with the raw payload (after `7;`) of each terminated report, unvalidated.
    pub fn feed_raw(&mut self, bytes: &[u8], mut found: impl FnMut(&[u8])) {
        let mut i = 0;
        while i < bytes.len() {
            if self.state == State::Ground {
                // Fast path: nothing to do until the next ESC.
                // Escapes come every few bytes in colour output: try a short linear scan first, then SIMD
                // `memchr` for long plain runs (measured: osc7_scanner_throughput).
                let rest = &bytes[i..];
                let near = rest.iter().take(16).position(|&b| b == 0x1b);
                let found = near.or_else(|| {
                    rest.get(16..)
                        .and_then(|r| memchr::memchr(0x1b, r))
                        .map(|p| p + 16)
                });
                match found {
                    Some(p) => {
                        i += p + 1;
                        self.state = State::Esc;
                        continue;
                    }
                    None => return,
                }
            }
            let b = bytes[i];
            i += 1;
            self.state = match (self.state, b) {
                // CAN and SUB abort any sequence (as in the VT parser).
                (_, 0x18 | 0x1a) => State::Ground,
                (State::Esc, b']') => State::Osc,
                (State::Esc, 0x1b) => State::Esc,
                (State::Esc, _) => State::Ground,
                (State::Osc, b'7') => State::Seven,
                (State::Osc | State::Seven, 0x07) => State::Ground,
                (State::Osc | State::Seven, 0x1b) => State::SkipEsc,
                (State::Osc, _) => State::Skip,
                (State::Seven, b';') => {
                    self.buf.clear();
                    State::Payload
                }
                (State::Seven, _) => State::Skip,
                (State::Payload, 0x07) => {
                    self.emit(&mut found);
                    State::Ground
                }
                (State::Payload, 0x1b) => State::PayloadEsc,
                (State::Payload, b) => {
                    if self.buf.len() >= MAX_OSC7_LEN {
                        self.buf.clear();
                        State::Skip
                    } else {
                        if self.buf.capacity() == 0 {
                            self.buf.reserve_exact(256);
                        }
                        self.buf.push(b);
                        State::Payload
                    }
                }
                (State::PayloadEsc, b'\\') => {
                    self.emit(&mut found);
                    State::Ground
                }
                // ESC + anything else ends the OSC (unterminated): dropped, and the ESC starts a new sequence.
                (State::PayloadEsc, b']') => State::Osc,
                (State::PayloadEsc, _) => State::Ground,
                (State::Skip, 0x07) => State::Ground,
                (State::Skip, 0x1b) => State::SkipEsc,
                (State::Skip, _) => State::Skip,
                (State::SkipEsc, b']') => State::Osc,
                (State::SkipEsc, _) => State::Ground,
                (State::Ground, _) => State::Ground,
            };
        }
    }

    fn emit(&mut self, found: &mut impl FnMut(&[u8])) {
        found(&self.buf);
        self.buf.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wd(host: &str, path: &str) -> Option<WorkingDir> {
        Some(WorkingDir {
            host: host.into(),
            path: path.into(),
        })
    }

    #[test]
    fn valid_reports_parse_and_normalise() {
        assert_eq!(
            parse_osc7(b"file://web01/home/ops"),
            wd("web01", "/home/ops")
        );
        assert_eq!(
            parse_osc7(b"FILE://Web01.Example.com/"),
            wd("web01.example.com", "/")
        );
        assert_eq!(parse_osc7(b"file:///srv//a/./b/"), wd("", "/srv/a/b"));
    }

    #[test]
    fn percent_encoding_spaces_and_unicode_decode() {
        assert_eq!(
            parse_osc7(b"file://h/var/My%20Files/%D0%BF%D1%80%D0%BE%D0%B5%D0%BA%D1%82"),
            wd("h", "/var/My Files/проект")
        );
        assert_eq!(
            parse_osc7("file://h/tmp/ü x".as_bytes()),
            wd("h", "/tmp/ü x")
        );
        assert_eq!(parse_osc7(b"file://h/a%2"), None, "truncated escape");
        assert_eq!(parse_osc7(b"file://h/a%zz"), None, "bad escape");
        assert_eq!(parse_osc7(b"file://h/%FF%FE"), None, "not UTF-8");
    }

    #[test]
    fn hostile_reports_are_ignored() {
        assert_eq!(parse_osc7(b"file://h/a/../../etc"), None, "traversal");
        assert_eq!(
            parse_osc7(b"file://h/a/%2e%2e/etc"),
            None,
            "encoded traversal"
        );
        assert_eq!(parse_osc7(b"file://h"), None, "no path");
        assert_eq!(parse_osc7(b"relative/path"), None);
        assert_eq!(parse_osc7(b"file://h/a%0Ab"), None, "encoded newline");
        assert_eq!(parse_osc7(b"file://h/a%1B[31m"), None, "encoded escape");
        assert_eq!(
            parse_osc7("file://h/a\u{85}b".as_bytes()),
            None,
            "C1 control"
        );
        assert_eq!(parse_osc7(b"file://us er@h/x"), None, "odd host");
        assert_eq!(parse_osc7(b"file://h%2fevil/x"), None, "encoded host");
        assert_eq!(parse_osc7(b"http://h/x"), None, "not file://");
        let long = format!("file://h/{}", "a".repeat(MAX_OSC7_LEN));
        assert_eq!(parse_osc7(long.as_bytes()), None, "oversized");
    }

    fn scan(chunks: &[&[u8]]) -> Vec<WorkingDir> {
        let mut s = Osc7Scanner::new();
        let mut out = Vec::new();
        for c in chunks {
            s.feed(c, |w| out.push(w));
        }
        out
    }

    #[test]
    fn scanner_finds_reports_split_anywhere_with_either_terminator() {
        let seq = b"prompt$ \x1b]7;file://h/a%20b\x07\x1b[0m more \x1b]7;file://h/c\x1b\\done";
        let whole = scan(&[seq]);
        assert_eq!(
            whole,
            vec![wd("h", "/a b").unwrap(), wd("h", "/c").unwrap()]
        );
        for cut in 1..seq.len() {
            assert_eq!(scan(&[&seq[..cut], &seq[cut..]]), whole, "split at {cut}");
        }
    }

    #[test]
    fn scanner_ignores_other_and_broken_sequences() {
        assert!(
            scan(&[b"\x1b]0;title\x07\x1b]77;file://h/x\x07\x1b]8;;file://h/y\x07"]).is_empty()
        );
        // CAN aborts; an unterminated report never fires; a new OSC 7 after it still works.
        assert!(scan(&[b"\x1b]7;file://h/x\x18\x07"]).is_empty());
        assert_eq!(
            scan(&[b"\x1b]7;file://h/x\x1b]7;file://h/y\x07"]),
            vec![wd("h", "/y").unwrap()]
        );
        // Over-long payloads are skipped whole, and the scanner recovers.
        let mut long = b"\x1b]7;file://h/".to_vec();
        long.extend(std::iter::repeat_n(b'a', MAX_OSC7_LEN * 2));
        long.extend_from_slice(b"\x07\x1b]7;file://h/ok\x07");
        assert_eq!(scan(&[&long]), vec![wd("h", "/ok").unwrap()]);
    }

    #[test]
    fn scanner_reuses_one_bounded_buffer() {
        let mut s = Osc7Scanner::new();
        for _ in 0..100 {
            s.feed(b"\x1b]7;file://h/some/dir\x07", |_| {});
        }
        assert!(s.buf.capacity() <= MAX_OSC7_LEN);
        let mut quiet = Osc7Scanner::new();
        quiet.feed(&[b'x'; 10_000], |_| {});
        assert_eq!(quiet.buf.capacity(), 0, "plain output never allocates");
    }

    #[test]
    fn host_matching_is_exact() {
        assert!(same_host("web01", &["web01"]));
        assert!(same_host(
            "WEB01.example.com",
            &["10.0.0.5", "web01.example.com"]
        ));
        // Design review R1 M5: no short-name or first-octet rules.
        assert!(
            !same_host("web01", &["web01.prod.example"]),
            "nested short name"
        );
        assert!(!same_host("web01.prod.example", &["web01"]));
        assert!(!same_host("10", &["10.0.0.5"]), "first octet");
        assert!(!same_host("10.0.0", &["10.0.0.5"]));
        assert!(same_host("10.0.0.5", &["10.0.0.5"]));
        assert!(!same_host("web02", &["web01"]));
        assert!(!same_host("", &["web01"]), "no host can't be trusted");
        assert!(!same_host("web01", &[""]));
    }

    #[test]
    fn invisible_format_characters_are_refused() {
        for bad in ['\u{202E}', '\u{2066}', '\u{200B}', '\u{FEFF}', '\u{00AD}'] {
            let raw = format!("file://h/tmp/a{bad}b");
            assert_eq!(parse_osc7(raw.as_bytes()), None, "{bad:?}");
        }
        assert_eq!(parse_osc7(b"file://h/tmp/a%E2%80%AEb"), None, "encoded RLO");
    }

    #[test]
    fn watcher_coalesces_a_flood_into_one_slot_and_one_wake() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let slot = CwdSlot::new();
        let wakes = Arc::new(AtomicUsize::new(0));
        let w2 = wakes.clone();
        let mut w = Osc7Watcher::new(
            slot.clone(),
            Arc::new(move || {
                w2.fetch_add(1, Ordering::Relaxed);
            }),
        );
        let a = b"\x1b]7;file://h/a\x07";
        let b = b"\x1b]7;file://h/b\x07";
        for _ in 0..10_000 {
            w.observe(a);
            w.observe(b);
        }
        assert_eq!(wakes.load(Ordering::Relaxed), 1, "one wake until taken");
        assert_eq!(
            slot.take().map(|d| d.path),
            Some("/b".into()),
            "latest wins"
        );
        assert_eq!(slot.take(), None);
        w.observe(b);
        assert_eq!(wakes.load(Ordering::Relaxed), 1, "a repeat is dropped");
        w.observe(a);
        assert_eq!(wakes.load(Ordering::Relaxed), 2);
        assert_eq!(slot.latest().map(|d| d.path), Some("/a".into()));
        // One repeat counts when somebody waits for it, and only one.
        assert!(slot.take().is_some());
        slot.expect_repeat();
        w.observe(a);
        assert_eq!(slot.take().map(|d| d.path), Some("/a".into()));
        w.observe(a);
        assert_eq!(slot.take(), None);
    }

    /// Throughput probe for the PTY hot path (ENGINEERING_RULES §4: measure first). Run with
    /// `cargo test --profile fast -p myxterm-terminal osc7_scanner_throughput -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn osc7_scanner_throughput() {
        use std::time::Instant;
        let plain: Vec<u8> =
            b"drwxr-xr-x  5 user staff  160 Nov 27 10:00 projects\r\n".repeat(1 << 20);
        // Colour-heavy output (ls --color / htop style): an escape every ~12 bytes.
        let ansi: Vec<u8> =
            b"\x1b[01;34mprojects\x1b[0m  \x1b[32mrun.sh\x1b[0m\r\n".repeat(1 << 20);
        for (name, data) in [("plain", &plain), ("ansi", &ansi)] {
            let mut sc = Osc7Scanner::new();
            let mut hits = 0usize;
            let t = Instant::now();
            for chunk in data.chunks(64 * 1024) {
                sc.feed(chunk, |_| hits += 1);
            }
            let s = t.elapsed().as_secs_f64();
            eprintln!(
                "osc7 scan {name}: {:.0} MiB in {:.1} ms = {:.0} MiB/s (reports {hits})",
                data.len() as f64 / 1048576.0,
                s * 1e3,
                data.len() as f64 / 1048576.0 / s
            );
        }
    }
}
