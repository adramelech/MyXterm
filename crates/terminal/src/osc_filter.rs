//! Pre-parser OSC filter (TERM-008, TERM-010; design review OSC8_OSC133_R1 M1, M2, M5, S6).
//!
//! Sits between the byte source (PTY, stream) and vte, and passes every byte through unchanged except operating system
//! commands:
//! - **OSC 133** (shell integration marks) is consumed and reported to the sink as a [`Mark`] at its exact position;
//! - **OSC 8** (hyperlinks) is held until its terminator and validated (URI ≤ [`MAX_URI`] printable ASCII bytes with
//!   an RFC 3986 scheme, params ≤ [`MAX_LINK_PARAMS`], at most 14 `;` inside so vte's 16-parameter split stores
//!   exactly what was validated). A valid link is registered with the sink, which returns an opaque, never-reused
//!   handle; vte then sees `mxl:<handle>` instead of the URI, so a cell never pins more than a few bytes of link
//!   (memory bound, M5). An invalid open becomes a close, so the previous link can't stay active over text meant
//!   for another target;
//! - **OSC 9** and **OSC 777** (messages for the user, TERM-145) are consumed and handed to the sink, cut at
//!   [`MAX_MESSAGE`] bytes; the parser has no use for them;
//! - **every other OSC** passes through, capped at [`MAX_OSC`] stored bytes ([`MAX_OSC52`] for clipboard writes);
//!   beyond the cap the rest is swallowed (an over-long OSC 52 is made undecodable first), so vte's OSC buffer is
//!   bounded (S6).
//!
//! The filter mirrors vte 0.15's state machine exactly where it matters (M1): an OSC starts with `]` in vte's
//! *Escape* state, which C0 controls, DEL, a repeated ESC and bytes ≥ 0x80 don't leave; inside the OSC, C0 controls
//! other than BEL/CAN/SUB/ESC are dropped before the OSC number is read; BEL, CAN, SUB and ESC all terminate (and
//! dispatch) it. Removed sequences are never just deleted (M2): vte gets `ESC \` in their place (the ESC already went
//! through), then the terminator's own effect, so what follows parses exactly as it would have. A differential test
//! checks `filter → vte` against `vte` under random chunking.
//!
//! A sixel picture (`DCS … q`) and kitty's graphics (`APC G`) pass through as well, and with a sink that takes them
//! ([`Sink::pictures`], TERM-116) they are told to it on the way: the parser ignores them.
//!
//! No allocation: one fixed hold buffer per filter, `memchr` over plain text, one pass-through slice per run.

use crate::alerts::{MAX_MESSAGE, Source};
use crate::pictures::Kind;

/// Longest OSC 8 URI kept, in bytes (the common browser limit).
pub const MAX_URI: usize = 2083;
/// Longest OSC 8 parameter list (`id=…`), in bytes.
pub const MAX_LINK_PARAMS: usize = 256;
/// Longest OSC 133 payload, in bytes.
pub const MAX_MARK_PAYLOAD: usize = 128;
/// Stored-byte cap for any other OSC (titles, colours, OSC 7).
pub const MAX_OSC: usize = 4096;
/// Stored-byte cap for OSC 52 clipboard writes: base64 of the 1 MiB the UI accepts, plus the selection parameter.
pub const MAX_OSC52: usize = (1 << 20) / 3 * 4 + 64;
/// `;` allowed inside an OSC 8 body: vte splits an OSC into at most 16 parameters ("8", params, 14 URI parts).
const MAX_LINK_SEMIS: u16 = 14;
/// The URI scheme MyXterm writes in place of a validated OSC 8 target.
pub const HANDLE_SCHEME: &str = "mxl:";

const HOLD: usize = MAX_LINK_PARAMS + 1 + MAX_URI;
const ESC: u8 = 0x1B;

/// An OSC 133 shell-integration mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// `A`: the prompt starts here.
    PromptStart,
    /// `B`: the prompt ends; the command line starts.
    CommandStart,
    /// `C`: the command runs; its output starts.
    OutputStart,
    /// `D[;code]`: the command finished; `None` when no (or no parseable) exit code was given.
    CommandEnd(Option<i32>),
}

/// Where the filter's output goes.
pub trait Sink {
    /// Bytes for the VT parser, in order.
    fn bytes(&mut self, bytes: &[u8]);
    /// An OSC 133 mark: everything before it has been passed to [`Sink::bytes`].
    fn mark(&mut self, mark: Mark);
    /// A validated OSC 8 target (`id` is the `id=` parameter, if any). Returns its handle.
    fn link(&mut self, id: Option<&str>, uri: &str) -> u64;
    /// What follows `9;` or `777;` in such an OSC, at most [`MAX_MESSAGE`] bytes. Not every one is a message
    /// ([`crate::alerts::is_message`]).
    fn message(&mut self, _source: Source, _payload: &[u8]) {}
    /// Whether the sink takes pictures; asked once per call of [`OscFilter::feed`].
    fn pictures(&self) -> bool {
        false
    }
    /// A picture begins, its bytes come in pieces, and it ends: `whole` unless it was broken off. By then everything
    /// up to its end has been passed to [`Sink::bytes`].
    fn picture_begin(&mut self, _kind: Kind) {}
    fn picture_bytes(&mut self, _kind: Kind, _bytes: &[u8]) {}
    fn picture_end(&mut self, _kind: Kind, _whole: bool) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum St {
    /// Anything but vte's Escape / OSC states: only an ESC matters.
    Ground,
    /// vte's Escape state.
    Escape,
    /// After `]`: reading the OSC number.
    Prefix,
    /// Holding an OSC 8 body.
    Link,
    /// Holding an OSC 133 body.
    Mark,
    /// Holding an OSC 9 or OSC 777 body.
    Message(Source),
    /// Passing another OSC through.
    Other,
    /// Swallowing the rest of an over-long OSC until its terminator.
    Swallow,
    /// After `ESC P`: its numbers, up to the letter that says what it is. `bad` once it can't be sixel.
    Dcs,
    /// After `ESC _`: the first character says whether it is kitty's.
    Apc,
    Picture(Kind),
}

/// Counters for diagnostics.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FilterStats {
    pub links: u64,
    pub links_dropped: u64,
    pub marks: u64,
    pub marks_dropped: u64,
    pub osc_truncated: u64,
}

pub struct OscFilter {
    st: St,
    num: [u8; 8],
    num_len: usize,
    hold: Box<[u8]>,
    hold_len: usize,
    bad: bool,
    semis: u16,
    other_len: usize,
    other_cap: usize,
    other_52: bool,
    pub stats: FilterStats,
}

impl Default for OscFilter {
    fn default() -> Self {
        Self::new()
    }
}

/// Offset of the next ESC: a short linear look first (escapes are dense in colour output, where a SIMD search
/// costs more than it saves), then `memchr` for long plain runs (the OSC 7 scanner measured the same trade-off).
#[inline]
fn next_esc(s: &[u8]) -> Option<usize> {
    let head = s.len().min(16);
    if let Some(k) = s[..head].iter().position(|&b| b == ESC) {
        return Some(k);
    }
    memchr::memchr(ESC, &s[head..]).map(|k| k + head)
}

/// C0 bytes vte drops inside an OSC string.
#[inline]
fn osc_ignored(b: u8) -> bool {
    matches!(b, 0x00..=0x06 | 0x08..=0x17 | 0x19 | 0x1C..=0x1F)
}

#[inline]
fn is_terminator(b: u8) -> bool {
    matches!(b, 0x07 | 0x18 | 0x1A | ESC)
}

/// Whether vte stays in its Escape state on `b` (C0 controls are executed there, DEL / ESC / ≥ 0x80 ignored).
#[inline]
fn keeps_escape(b: u8) -> bool {
    matches!(b, 0x00..=0x17 | 0x19 | 0x1B..=0x1F | 0x7F..=0xFF)
}

/// The state vte is in after a terminator, and the bytes to feed after `ESC \` so it ends up there.
#[inline]
fn after(term: u8) -> St {
    if term == ESC { St::Escape } else { St::Ground }
}

impl OscFilter {
    pub fn new() -> Self {
        OscFilter {
            st: St::Ground,
            num: [0; 8],
            num_len: 0,
            hold: vec![0u8; HOLD].into_boxed_slice(),
            hold_len: 0,
            bad: false,
            semis: 0,
            other_len: 0,
            other_cap: 0,
            other_52: false,
            stats: FilterStats::default(),
        }
    }

    /// Back to the ground state, dropping anything held (the caller aborts vte's sequence itself, e.g. with CAN).
    pub fn reset(&mut self) {
        self.st = St::Ground;
        self.hold_len = 0;
        self.num_len = 0;
    }

    /// Filters `input` into `sink`. Sequences may be split anywhere across calls.
    pub fn feed(&mut self, input: &[u8], sink: &mut impl Sink) {
        let len = input.len();
        let pictures = sink.pictures();
        let mut i = 0usize;
        // Start of the pass-through range not yet given to the sink.
        let mut pass = 0usize;
        while i < len {
            match self.st {
                St::Ground => match next_esc(&input[i..]) {
                    None => i = len,
                    Some(k) => {
                        i += k + 1;
                        // Almost every escape is CSI: settle it here instead of another trip round the loop.
                        match input.get(i) {
                            Some(&b)
                                if b != b']'
                                    && !keeps_escape(b)
                                    && !(pictures && matches!(b, b'P' | b'_')) =>
                            {
                                i += 1
                            }
                            _ => self.st = St::Escape,
                        }
                    }
                },
                St::Escape => {
                    let b = input[i];
                    if b == b']' {
                        if pass < i {
                            sink.bytes(&input[pass..i]);
                        }
                        i += 1;
                        pass = i;
                        self.num_len = 0;
                        self.st = St::Prefix;
                    } else {
                        i += 1;
                        if pictures && b == b'P' {
                            self.bad = false;
                            self.st = St::Dcs;
                        } else if pictures && b == b'_' {
                            self.st = St::Apc;
                        } else if !keeps_escape(b) {
                            self.st = St::Ground;
                        }
                    }
                }
                St::Dcs => {
                    let b = input[i];
                    i += 1;
                    match b {
                        ESC | 0x18 | 0x1A => self.st = after(b),
                        b'0'..=b'9' | b';' => {}
                        b'q' if !self.bad => {
                            sink.picture_begin(Kind::Sixel);
                            self.st = St::Picture(Kind::Sixel);
                        }
                        0x40..=0x7E => self.st = St::Ground,
                        0x20..=0x3F => self.bad = true,
                        _ => {}
                    }
                }
                St::Apc => {
                    let b = input[i];
                    i += 1;
                    self.st = match b {
                        ESC | 0x18 | 0x1A => after(b),
                        b'G' => {
                            sink.picture_begin(Kind::Kitty);
                            St::Picture(Kind::Kitty)
                        }
                        _ => St::Ground,
                    };
                }
                St::Picture(kind) => {
                    let rest = &input[i..];
                    let end = rest.iter().position(|b| matches!(*b, ESC | 0x18 | 0x1A));
                    sink.picture_bytes(kind, &rest[..end.unwrap_or(rest.len())]);
                    match end {
                        None => i = len,
                        Some(k) => {
                            let b = rest[k];
                            i += k + 1;
                            sink.bytes(&input[pass..i]);
                            pass = i;
                            sink.picture_end(kind, b == ESC);
                            self.st = after(b);
                        }
                    }
                }
                St::Prefix => {
                    let b = input[i];
                    i += 1;
                    pass = i;
                    self.prefix_byte(b, sink);
                }
                St::Link | St::Mark | St::Message(_) => {
                    let b = input[i];
                    i += 1;
                    pass = i;
                    self.hold_byte(b, sink);
                }
                St::Other => {
                    let b = input[i];
                    if is_terminator(b) {
                        i += 1;
                        self.st = after(b);
                    } else if osc_ignored(b) {
                        i += 1;
                    } else if self.other_len >= self.other_cap {
                        // Over the cap: hand vte what it has, poison a clipboard write, swallow the rest.
                        if pass < i {
                            sink.bytes(&input[pass..i]);
                        }
                        if self.other_52 {
                            sink.bytes(b"!");
                        }
                        self.stats.osc_truncated += 1;
                        i += 1;
                        pass = i;
                        self.st = St::Swallow;
                    } else {
                        self.other_len += 1;
                        i += 1;
                    }
                }
                St::Swallow => {
                    // Fast skip to the next possible terminator.
                    let rest = &input[i..];
                    let k = rest
                        .iter()
                        .position(|&b| is_terminator(b))
                        .unwrap_or(rest.len());
                    i += k;
                    pass = i;
                    if i < len {
                        // The terminator itself goes to vte: it ends the (truncated) OSC there.
                        self.st = after(input[i]);
                        i += 1;
                    }
                }
            }
        }
        if pass < len {
            sink.bytes(&input[pass..len]);
        }
    }

    fn prefix_byte(&mut self, b: u8, sink: &mut impl Sink) {
        if osc_ignored(b) {
            return;
        }
        let num = &self.num[..self.num_len];
        if is_terminator(b) {
            // An OSC with only a number: OSC 8 / 133 without a body are no-ops for vte; others pass.
            if num == b"8" || num == b"133" {
                self.drop_with(b, sink);
            } else {
                sink.bytes(b"]");
                sink.bytes(num);
                sink.bytes(&[b]);
                self.st = after(b);
            }
            return;
        }
        if b == b';' {
            if num == b"8" {
                self.begin_hold(St::Link);
            } else if num == b"133" {
                self.begin_hold(St::Mark);
            } else if num == b"9" {
                self.begin_hold(St::Message(Source::Osc9));
            } else if num == b"777" {
                self.begin_hold(St::Message(Source::Osc777));
            } else {
                self.begin_other(b, sink);
            }
            return;
        }
        if self.num_len < self.num.len() {
            self.num[self.num_len] = b;
            self.num_len += 1;
        } else {
            // Longer than any number we act on: an ordinary OSC.
            self.begin_other(b, sink);
        }
    }

    fn begin_hold(&mut self, st: St) {
        self.st = st;
        self.hold_len = 0;
        self.bad = false;
        self.semis = 0;
    }

    /// Passes the held prefix plus `b` to vte and continues as an ordinary OSC.
    fn begin_other(&mut self, b: u8, sink: &mut impl Sink) {
        let num = &self.num[..self.num_len];
        self.other_52 = num == b"52";
        self.other_cap = if self.other_52 { MAX_OSC52 } else { MAX_OSC };
        self.other_len = self.num_len + usize::from(b != b';');
        sink.bytes(b"]");
        sink.bytes(num);
        sink.bytes(&[b]);
        self.st = St::Other;
    }

    fn hold_byte(&mut self, b: u8, sink: &mut impl Sink) {
        if osc_ignored(b) {
            return;
        }
        if is_terminator(b) {
            match self.st {
                St::Link => self.finish_link(b, sink),
                St::Message(source) => {
                    // CAN and SUB break a sequence off: half a message is none.
                    if !matches!(b, 0x18 | 0x1A) {
                        sink.message(source, &self.hold[..self.hold_len]);
                    }
                    self.drop_with(b, sink);
                }
                _ => self.finish_mark(b, sink),
            }
            return;
        }
        if let St::Message(_) = self.st {
            if self.hold_len < MAX_MESSAGE {
                self.hold[self.hold_len] = b;
                self.hold_len += 1;
            }
            return;
        }
        if self.st == St::Mark {
            // Only the kind and the exit code matter; options (`aid=`, `cmdline_url=`) may be long: kept up to the
            // cap, the rest ignored.
            if self.hold_len < MAX_MARK_PAYLOAD {
                self.hold[self.hold_len] = b;
                self.hold_len += 1;
            }
            return;
        }
        let cap = HOLD;
        if b == b';' {
            self.semis = self.semis.saturating_add(1);
        } else if !(0x21..=0x7E).contains(&b) {
            // Spaces, DEL and anything non-ASCII: never part of a link we keep (bidi, homographs, zero-width).
            self.bad = true;
            return;
        }
        if self.bad {
            return;
        }
        if self.hold_len < cap {
            self.hold[self.hold_len] = b;
            self.hold_len += 1;
        } else {
            self.bad = true;
        }
    }

    /// Feeds `ESC \` in place of a removed sequence (vte is in its Escape state: the ESC went through), then the
    /// terminator's own effect: CAN/SUB execute, ESC starts the next escape, BEL does nothing more.
    fn drop_with(&mut self, term: u8, sink: &mut impl Sink) {
        sink.bytes(b"\\");
        if term != 0x07 {
            sink.bytes(&[term]);
        }
        self.st = after(term);
    }

    fn finish_mark(&mut self, term: u8, sink: &mut impl Sink) {
        let mark = if self.bad {
            None
        } else {
            parse_mark(&self.hold[..self.hold_len])
        };
        // vte returns to ground on `\` first, so the mark is recorded outside any half-parsed sequence.
        sink.bytes(b"\\");
        match mark {
            Some(m) => {
                self.stats.marks += 1;
                sink.mark(m);
            }
            None => self.stats.marks_dropped += 1,
        }
        if term != 0x07 {
            sink.bytes(&[term]);
        }
        self.st = after(term);
    }

    fn finish_link(&mut self, term: u8, sink: &mut impl Sink) {
        if self.semis == 0 && !self.bad {
            // `OSC 8 ; x`: fewer than three parameters, a no-op for vte. Keep it one.
            self.drop_with(term, sink);
            return;
        }
        let body = &self.hold[..self.hold_len];
        let split = body.iter().position(|&b| b == b';');
        let valid = (!self.bad && self.semis <= MAX_LINK_SEMIS)
            .then_some(())
            .and(split)
            .and_then(|k| {
                let (params, uri) = (&body[..k], &body[k + 1..]);
                if uri.is_empty() {
                    return Some(None); // a close
                }
                if params.len() > MAX_LINK_PARAMS || uri.len() > MAX_URI || !valid_uri(uri) {
                    return None;
                }
                let id = params
                    .split(|&b| b == b':')
                    .find_map(|kv| kv.strip_prefix(b"id="));
                Some(Some((id, uri)))
            });
        match valid {
            Some(Some((id, uri))) => {
                // Both are printable ASCII (checked byte by byte above).
                let id = id.map(|i| std::str::from_utf8(i).unwrap_or(""));
                let uri = std::str::from_utf8(uri).unwrap_or("");
                let h = sink.link(id, uri);
                self.stats.links += 1;
                let mut buf = [0u8; 64];
                let n = format_handle_osc(&mut buf, h, id.is_some());
                sink.bytes(&buf[..n]);
            }
            Some(None) => sink.bytes(b"]8;;"),
            None => {
                // Invalid open (or close with garbage): a canonical close in its place.
                self.stats.links_dropped += 1;
                sink.bytes(b"]8;;");
            }
        }
        sink.bytes(&[term]);
        self.st = after(term);
    }
}

/// `]8;id=mxl<h>;mxl:<h>` (or without the id) into `buf`; returns its length.
fn format_handle_osc(buf: &mut [u8; 64], h: u64, with_id: bool) -> usize {
    let mut digits = [0u8; 20];
    let mut n = 0;
    let mut v = h;
    loop {
        digits[n] = b'0' + (v % 10) as u8;
        n += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let mut out = 0;
    let mut put = |s: &[u8], out: &mut usize| {
        buf[*out..*out + s.len()].copy_from_slice(s);
        *out += s.len();
    };
    put(b"]8;", &mut out);
    if with_id {
        put(b"id=mxl", &mut out);
        for d in digits[..n].iter().rev() {
            put(&[*d], &mut out);
        }
    }
    put(b";", &mut out);
    put(HANDLE_SCHEME.as_bytes(), &mut out);
    for d in digits[..n].iter().rev() {
        put(&[*d], &mut out);
    }
    out
}

/// The handle in a stored `mxl:<n>` URI.
pub fn parse_handle(uri: &str) -> Option<u64> {
    let d = uri.strip_prefix(HANDLE_SCHEME)?;
    if d.is_empty() || d.len() > 20 || !d.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    d.parse().ok()
}

/// A URI MyXterm keeps as a link: printable ASCII, an RFC 3986 scheme of at least two characters (so `C:\…` is
/// not a URI), at most [`MAX_URI`] bytes.
pub fn valid_uri(uri: &[u8]) -> bool {
    if uri.is_empty() || uri.len() > MAX_URI || !uri.iter().all(|b| (0x21..=0x7E).contains(b)) {
        return false;
    }
    let Some(colon) = uri.iter().position(|&b| b == b':') else {
        return false;
    };
    let scheme = &uri[..colon];
    scheme.len() >= 2
        && scheme[0].is_ascii_alphabetic()
        && scheme
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
}

/// `A`, `B`, `C`, `D` or `D;<code>`, each optionally followed by `;key=value` options.
fn parse_mark(p: &[u8]) -> Option<Mark> {
    let (&kind, rest) = p.split_first()?;
    let rest = match rest.split_first() {
        None => &[][..],
        Some((b';', r)) => r,
        Some(_) => return None,
    };
    Some(match kind {
        b'A' => Mark::PromptStart,
        b'B' => Mark::CommandStart,
        b'C' => Mark::OutputStart,
        b'D' => {
            let field = rest.split(|&b| b == b';').next().unwrap_or(&[]);
            Mark::CommandEnd(parse_code(field))
        }
        _ => return None,
    })
}

fn parse_code(f: &[u8]) -> Option<i32> {
    let (neg, digits) = match f.split_first() {
        Some((b'-', d)) => (true, d),
        _ => (false, f),
    };
    if digits.is_empty() || digits.len() > 10 || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut v: i64 = 0;
    for d in digits {
        v = v * 10 + i64::from(d - b'0');
    }
    i32::try_from(if neg { -v } else { v }).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Rec {
        out: Vec<u8>,
        marks: Vec<(usize, Mark)>,
        links: Vec<(Option<String>, String)>,
        messages: Vec<(Source, Vec<u8>)>,
    }

    impl Sink for Rec {
        fn bytes(&mut self, b: &[u8]) {
            self.out.extend_from_slice(b);
        }
        fn mark(&mut self, m: Mark) {
            self.marks.push((self.out.len(), m));
        }
        fn link(&mut self, id: Option<&str>, uri: &str) -> u64 {
            self.links.push((id.map(str::to_string), uri.to_string()));
            self.links.len() as u64
        }
        fn message(&mut self, source: Source, payload: &[u8]) {
            self.messages.push((source, payload.to_vec()));
        }
    }

    fn run(chunks: &[&[u8]]) -> Rec {
        let mut f = OscFilter::new();
        let mut r = Rec::default();
        for c in chunks {
            f.feed(c, &mut r);
        }
        r
    }

    fn whole(input: &[u8]) -> Rec {
        run(&[input])
    }

    /// Every split point and byte-by-byte feeding give the same output as one call.
    fn same_any_split(input: &[u8]) {
        let one = whole(input);
        for k in 0..=input.len() {
            let r = run(&[&input[..k], &input[k..]]);
            assert_eq!(r.out, one.out, "split at {k}");
            assert_eq!(r.marks, one.marks, "split at {k}");
            assert_eq!(r.links, one.links, "split at {k}");
            assert_eq!(r.messages, one.messages, "split at {k}");
        }
        let bytes: Vec<&[u8]> = input.chunks(1).collect();
        let r = run(&bytes);
        assert_eq!(r.out, one.out, "byte by byte");
    }

    #[test]
    fn plain_text_and_csi_pass_through_untouched() {
        let s = b"hello \x1b[31mred\x1b[0m\r\n\x1b]0;title\x07\x1bP1$r\x1b\\ok";
        assert_eq!(whole(s).out, s);
        same_any_split(s);
    }

    #[test]
    fn osc133_is_consumed_with_bel_and_st_and_reported_in_place() {
        let r = whole(b"a\x1b]133;A\x07b\x1b]133;D;1\x1b\\c");
        assert_eq!(r.out, b"a\x1b\\b\x1b\\\x1b\\c");
        assert_eq!(
            r.marks,
            vec![(3, Mark::PromptStart), (6, Mark::CommandEnd(Some(1)))]
        );
        same_any_split(b"a\x1b]133;A\x07b\x1b]133;D;1\x1b\\c\x1b]133;C;cmdline=ls\x07");
    }

    #[test]
    fn mark_payloads() {
        assert_eq!(parse_mark(b"A"), Some(Mark::PromptStart));
        assert_eq!(parse_mark(b"A;aid=1;cl=m"), Some(Mark::PromptStart));
        assert_eq!(parse_mark(b"B"), Some(Mark::CommandStart));
        assert_eq!(parse_mark(b"C"), Some(Mark::OutputStart));
        assert_eq!(parse_mark(b"D"), Some(Mark::CommandEnd(None)));
        assert_eq!(parse_mark(b"D;0"), Some(Mark::CommandEnd(Some(0))));
        assert_eq!(
            parse_mark(b"D;130;aid=x"),
            Some(Mark::CommandEnd(Some(130)))
        );
        assert_eq!(parse_mark(b"D;-1"), Some(Mark::CommandEnd(Some(-1))));
        assert_eq!(parse_mark(b"D;99999999999"), Some(Mark::CommandEnd(None)));
        assert_eq!(parse_mark(b"D;x"), Some(Mark::CommandEnd(None)));
        assert_eq!(parse_mark(b"AB"), None);
        assert_eq!(parse_mark(b"Z"), None);
        assert_eq!(parse_mark(b""), None);
    }

    #[test]
    fn oversize_and_malformed_marks_are_bounded_and_still_substituted() {
        let mut big = b"\x1b]133;D;0;".to_vec();
        big.extend(std::iter::repeat_n(b'x', 10_000));
        big.extend(b"\x07after");
        let r = whole(&big);
        // Long options are ignored past the cap; the mark itself is still the shell's.
        assert_eq!(r.marks, vec![(2, Mark::CommandEnd(Some(0)))]);
        assert_eq!(r.out, b"\x1b\\after");
        let r = whole(b"\x1b]133;Q\x07x\x1b]133\x07y");
        assert!(r.marks.is_empty());
        assert_eq!(r.out, b"\x1b\\x\x1b\\y");
    }

    #[test]
    fn a_removed_sequence_never_glues_its_neighbours_together() {
        // Unfiltered vte: the OSC's ESC aborts the CSI and `1m` prints. Filtered: `ESC \` in its place does the same.
        let r = whole(b"\x1b[3\x1b]133;A\x071m");
        assert_eq!(r.out, b"\x1b[3\x1b\\1m");
        // ESC as terminator: the ESC that ends the OSC starts the next sequence.
        let r = whole(b"\x1b]133;B\x1b[1mX");
        assert_eq!(r.out, b"\x1b\\\x1b[1mX");
        // CAN terminates (and is executed), it doesn't abort silently.
        let r = whole(b"\x1b]133;A\x18X");
        assert_eq!(r.out, b"\x1b\\\x18X");
        assert_eq!(r.marks.len(), 1);
    }

    #[test]
    fn osc8_links_are_validated_and_rewritten_to_handles() {
        let r = whole(b"\x1b]8;;https://example.com/a?b=1\x1b\\link\x1b]8;;\x1b\\");
        assert_eq!(r.links, vec![(None, "https://example.com/a?b=1".into())]);
        assert_eq!(r.out, b"\x1b]8;;mxl:1\x1b\\link\x1b]8;;\x1b\\");
        let r = whole(b"\x1b]8;id=42:x=y;file:///etc/hosts\x07t\x1b]8;;\x07");
        assert_eq!(
            r.links,
            vec![(Some("42".into()), "file:///etc/hosts".into())]
        );
        assert_eq!(r.out, b"\x1b]8;id=mxl1;mxl:1\x07t\x1b]8;;\x07");
        same_any_split(b"x\x1b]8;id=1;https://a.test/\x07t\x1b]8;;\x07y");
    }

    #[test]
    fn invalid_links_become_a_close() {
        for bad in [
            &b"\x1b]8;;javascript\x07"[..],             // no scheme separator
            b"\x1b]8;;c:\\x\\calc.exe\x07",             // one-letter scheme (drive)
            b"\x1b]8;;https://a b\x07",                 // space
            "\x1b]8;;https://\u{202e}a\x07".as_bytes(), // bidi override
            b"\x1b]8;;1http:x\x07",                     // scheme must start with a letter
        ] {
            let r = whole(bad);
            assert!(r.links.is_empty(), "{bad:?}");
            assert_eq!(r.out, b"\x1b]8;;\x07", "{bad:?}");
        }
        let mut long = b"\x1b]8;;https://a.test/".to_vec();
        long.extend(std::iter::repeat_n(b'a', MAX_URI));
        long.push(0x07);
        let r = whole(&long);
        assert!(r.links.is_empty());
        assert_eq!(r.out, b"\x1b]8;;\x07");
        // Exactly at the cap is fine.
        let mut ok = b"\x1b]8;;https://a.test/".to_vec();
        ok.extend(std::iter::repeat_n(b'a', MAX_URI - 15));
        ok.push(0x07);
        assert_eq!(whole(&ok).links.len(), 1);
        // More semicolons than vte keeps: the stored URI would differ from the validated one.
        let mut semis = b"\x1b]8;;https://a.test/".to_vec();
        semis.extend(b";".repeat(14));
        semis.push(0x07);
        assert!(whole(&semis).links.is_empty());
        let mut params = b"\x1b]8;id=".to_vec();
        params.extend(std::iter::repeat_n(b'p', MAX_LINK_PARAMS));
        params.extend(b";https://a.test/\x07");
        assert!(whole(&params).links.is_empty());
    }

    #[test]
    fn vte_quirks_cant_bypass_the_filter() {
        // ESC LF ] opens an OSC in vte (C0 keeps the Escape state); so do ESC ESC ], ESC DEL ], ESC 0xC3 ].
        for opener in [&b"\x1b\n]"[..], b"\x1b\x1b]", b"\x1b\x7f]", b"\x1b\xc3]"] {
            let mut s = opener.to_vec();
            s.extend(b"8;;bad link\x07");
            let r = whole(&s);
            assert!(r.links.is_empty(), "{opener:?}");
            assert!(r.out.ends_with(b"]8;;\x07"), "{opener:?}: {:?}", r.out);
            let mut m = opener.to_vec();
            m.extend(b"133;A\x07");
            assert_eq!(whole(&m).marks.len(), 1, "{opener:?}");
        }
        // vte drops C0 inside the OSC before reading the number: ESC ] NUL 8 ;; is OSC 8.
        let r = whole(b"\x1b]\x008;;https://a.test/\x07");
        assert_eq!(r.links.len(), 1);
        let r = whole(b"\x1b]1\x0233;A\x07");
        assert_eq!(r.marks.len(), 1);
        // CAN / SUB end the OSC and it is dispatched: validated like BEL.
        let r = whole(b"\x1b]8;;bad link\x18x");
        assert_eq!(r.out, b"\x1b]8;;\x18x");
        // An ESC intermediate (ESC ( ]) is not an OSC.
        assert_eq!(whole(b"\x1b(]8;;x\x07").out, b"\x1b(]8;;x\x07");
        // Nested: a second OSC inside the first ends the first at its ESC.
        let r = whole(b"\x1b]8;;https://a.test/\x1b]8;;https://b.test/\x07");
        assert_eq!(r.links.len(), 2);
    }

    #[test]
    fn other_oscs_pass_but_are_capped() {
        let s = b"\x1b]0;my title\x07\x1b]104\x07\x1b]52;c;aGVsbG8=\x1b\\";
        assert_eq!(whole(s).out, s);
        same_any_split(s);
        let mut t = b"\x1b]2;".to_vec();
        t.extend(std::iter::repeat_n(b'x', MAX_OSC * 3));
        t.extend(b"\x07ok");
        let r = whole(&t);
        assert!(r.out.len() < MAX_OSC + 16, "{}", r.out.len());
        assert!(r.out.ends_with(b"\x07ok"));
        let mut c = b"\x1b]52;c;".to_vec();
        c.extend(std::iter::repeat_n(b'A', MAX_OSC52 + 10));
        c.extend(b"\x07");
        let r = whole(&c);
        assert!(r.out.len() <= MAX_OSC52 + 8);
        assert!(
            r.out.ends_with(b"!\x07"),
            "an over-long clipboard write is made undecodable"
        );
    }

    #[test]
    fn messages_are_consumed_cut_and_never_reach_the_parser() {
        let s = b"a\x1b]9;Build done\x07b\x1b]777;notify;Deploy;ok?\x1b\\c\x1b]99;x\x07";
        let r = whole(s);
        assert_eq!(r.out, b"a\x1b\\b\x1b\\\x1b\\c\x1b]99;x\x07");
        assert_eq!(
            r.messages,
            [
                (Source::Osc9, b"Build done".to_vec()),
                (Source::Osc777, b"notify;Deploy;ok?".to_vec())
            ]
        );
        same_any_split(s);
        let mut long = b"\x1b]9;".to_vec();
        long.extend(std::iter::repeat_n(b'x', MAX_MESSAGE * 20));
        long.extend(b"\x07after");
        let r = whole(&long);
        assert_eq!(r.messages[0].1.len(), MAX_MESSAGE);
        assert_eq!(r.out, b"\x1b\\after");
        // Broken off: no message, and the parser still sees the byte that did it.
        let r = whole(b"\x1b]9;half\x18x");
        assert!(r.messages.is_empty());
        assert_eq!(r.out, b"\x1b\\\x18x");
    }

    #[test]
    fn unterminated_sequences_hold_nothing_unbounded() {
        let mut f = OscFilter::new();
        let mut r = Rec::default();
        f.feed(b"\x1b]8;;https://a.test/", &mut r);
        for _ in 0..1000 {
            f.feed(&[b'a'; 1024], &mut r);
        }
        assert!(r.out.is_empty() || r.out == b"\x1b");
        f.feed(b"\x07after", &mut r);
        assert!(r.links.is_empty());
        assert!(r.out.ends_with(b"]8;;\x07after"));
    }

    #[test]
    fn handles_round_trip() {
        let mut b = [0u8; 64];
        let n = format_handle_osc(&mut b, 1234567, true);
        assert_eq!(&b[..n], b"]8;id=mxl1234567;mxl:1234567");
        assert_eq!(parse_handle("mxl:1234567"), Some(1234567));
        assert_eq!(parse_handle("mxl:"), None);
        assert_eq!(parse_handle("mxl:1x"), None);
        assert_eq!(parse_handle("https://x"), None);
        let n = format_handle_osc(&mut b, u64::MAX, true);
        assert!(n < 64);
    }

    #[test]
    fn uri_grammar() {
        assert!(valid_uri(b"https://a"));
        assert!(valid_uri(b"ssh://h"));
        assert!(valid_uri(b"x-custom+1.2:payload"));
        assert!(!valid_uri(b"c:\\windows"));
        assert!(!valid_uri(b":x"));
        assert!(!valid_uri(b"no-colon"));
        assert!(!valid_uri(b"ht tp://x"));
    }
}
