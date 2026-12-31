//! The telnet protocol engine, free of I/O: RFC 854 IAC parsing, RFC 1143-style option state (no negotiation
//! loops), and the options a terminal client needs: BINARY (RFC 856), ECHO (857), SGA (858), TTYPE (1091) and
//! NAWS (1073). Everything else is refused once.
//!
//! [`Telnet::receive`] filters a received chunk in place (protocol bytes removed, the display stream kept) and
//! queues any replies; [`Telnet::encode`] escapes outgoing data. Neither allocates per byte: subnegotiations use a
//! fixed buffer and replies a bounded, reused queue.

pub const IAC: u8 = 255;
pub const DONT: u8 = 254;
pub const DO: u8 = 253;
pub const WONT: u8 = 252;
pub const WILL: u8 = 251;
pub const SB: u8 = 250;
/// The BREAK key of a terminal (RFC 854): a console server turns it into a BREAK on the device's line.
pub const BRK: u8 = 243;
pub const SE: u8 = 240;

/// Option codes this client knows.
pub mod opt {
    pub const BINARY: u8 = 0;
    pub const ECHO: u8 = 1;
    pub const SGA: u8 = 3;
    pub const TTYPE: u8 = 24;
    pub const NAWS: u8 = 31;
}

const TTYPE_IS: u8 = 0;
const TTYPE_SEND: u8 = 1;

/// Longest subnegotiation kept (TTYPE SEND is 1 byte, NAWS 4); longer ones are dropped whole.
pub const SB_MAX: usize = 64;
/// Upper bound on queued protocol replies between two flushes. Replies only follow requests, one per request,
/// so this is never reached by a well-behaved peer; past it replies are dropped, never buffered without bound.
pub const OUT_MAX: usize = 4096;
/// State changes accepted per option. A peer that keeps toggling an option is ignored after this many.
pub const MAX_CHANGES: u8 = 32;

#[derive(Debug, Clone, Copy, Default)]
struct Opt {
    /// We perform the option (we said WILL and they agreed).
    us: bool,
    /// They perform it.
    him: bool,
    /// We sent WILL and wait for DO / DONT.
    will_pending: bool,
    /// We sent DO and wait for WILL / WONT.
    do_pending: bool,
    /// We've already refused their request for us to perform it (WONT sent once).
    refused_local: bool,
    /// We've already refused their offer (DONT sent once).
    refused_remote: bool,
    changes: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Data,
    Iac,
    /// After IAC WILL/WONT/DO/DONT: the option byte comes next.
    Cmd(u8),
    /// After IAC SB: the option byte comes next.
    SbOpt,
    SbData,
    SbIac,
}

/// Options we agree to perform when asked.
fn accept_local(o: u8) -> bool {
    matches!(o, opt::BINARY | opt::SGA | opt::TTYPE | opt::NAWS)
}

/// Options we let the server perform.
fn accept_remote(o: u8) -> bool {
    matches!(o, opt::BINARY | opt::ECHO | opt::SGA)
}

pub struct Telnet {
    state: State,
    opts: [Opt; 256],
    sb_opt: u8,
    sb: [u8; SB_MAX],
    sb_len: usize,
    sb_overflow: bool,
    out: Vec<u8>,
    term_type: Vec<u8>,
    cols: u16,
    rows: u16,
    naws_sent: Option<(u16, u16)>,
    /// The last display byte was CR (NVT: a NUL after CR is padding, not data).
    cr: bool,
    dropped_replies: usize,
}

impl Telnet {
    /// `term_type` is answered to TTYPE SEND (control characters and IAC are removed).
    pub fn new(term_type: &str, cols: u16, rows: u16) -> Telnet {
        Telnet {
            state: State::Data,
            opts: [Opt::default(); 256],
            sb_opt: 0,
            sb: [0; SB_MAX],
            sb_len: 0,
            sb_overflow: false,
            out: Vec::with_capacity(256),
            term_type: term_type
                .bytes()
                .filter(|b| b.is_ascii_graphic())
                .take(40)
                .collect(),
            cols,
            rows,
            naws_sent: None,
            cr: false,
            dropped_replies: 0,
        }
    }

    /// Queues the client's opening offers: WILL TTYPE, WILL NAWS, DO SGA, DO ECHO (the usual character-mode
    /// session). Skip it for "passive" negotiation (the server speaks first).
    pub fn start(&mut self) {
        for o in [opt::TTYPE, opt::NAWS] {
            let s = &mut self.opts[o as usize];
            if !s.us && !s.will_pending {
                s.will_pending = true;
                self.send(&[IAC, WILL, o]);
            }
        }
        for o in [opt::SGA, opt::ECHO] {
            let s = &mut self.opts[o as usize];
            if !s.him && !s.do_pending {
                s.do_pending = true;
                self.send(&[IAC, DO, o]);
            }
        }
    }

    /// Whether we perform option `o`.
    pub fn local(&self, o: u8) -> bool {
        self.opts[o as usize].us
    }

    /// Whether the server performs option `o` (e.g. `opt::ECHO`: it echoes what we type).
    pub fn remote(&self, o: u8) -> bool {
        self.opts[o as usize].him
    }

    /// Replies dropped because the reply queue was full (diagnostics; 0 for a sane peer).
    pub fn dropped_replies(&self) -> usize {
        self.dropped_replies
    }

    /// Queued protocol replies to send to the server.
    pub fn output(&self) -> &[u8] {
        &self.out
    }

    /// Moves the queued replies into `into` (cleared first) without allocating once both buffers have grown.
    pub fn take_output(&mut self, into: &mut Vec<u8>) {
        into.clear();
        std::mem::swap(&mut self.out, into);
    }

    fn send(&mut self, bytes: &[u8]) {
        if self.out.len() + bytes.len() > OUT_MAX {
            self.dropped_replies += 1;
            return;
        }
        self.out.extend_from_slice(bytes);
    }

    /// Records the window size and, if NAWS is on and the size changed, queues the NAWS subnegotiation.
    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.cols = cols;
        self.rows = rows;
        if self.local(opt::NAWS) && self.naws_sent != Some((cols, rows)) {
            self.send_naws();
        }
    }

    fn send_naws(&mut self) {
        let mut msg = [0u8; 3 + 8 + 2];
        msg[..3].copy_from_slice(&[IAC, SB, opt::NAWS]);
        let mut n = 3;
        for b in self
            .cols
            .to_be_bytes()
            .into_iter()
            .chain(self.rows.to_be_bytes())
        {
            msg[n] = b;
            n += 1;
            if b == IAC {
                msg[n] = IAC;
                n += 1;
            }
        }
        msg[n] = IAC;
        msg[n + 1] = SE;
        n += 2;
        self.send(&msg[..n]);
        self.naws_sent = Some((self.cols, self.rows));
    }

    fn send_ttype(&mut self) {
        let mut msg = Vec::with_capacity(6 + self.term_type.len());
        msg.extend_from_slice(&[IAC, SB, opt::TTYPE, TTYPE_IS]);
        msg.extend_from_slice(&self.term_type);
        msg.extend_from_slice(&[IAC, SE]);
        self.send(&msg);
    }

    /// Escapes outgoing data into `out` (appended): IAC is doubled; outside BINARY mode a CR not followed by LF
    /// is sent as CR NUL (RFC 854), so a typed Enter is one line end on every server.
    pub fn encode(&self, data: &[u8], out: &mut Vec<u8>) {
        let binary = self.local(opt::BINARY);
        out.reserve(data.len() + 4);
        for (i, &b) in data.iter().enumerate() {
            match b {
                IAC => out.extend_from_slice(&[IAC, IAC]),
                b'\r' if !binary && data.get(i + 1) != Some(&b'\n') => {
                    out.extend_from_slice(b"\r\0")
                }
                _ => out.push(b),
            }
        }
    }

    /// Filters a received chunk in place: removes IAC commands and negotiation, un-doubles IAC IAC, drops the NUL
    /// of CR NUL outside BINARY mode, and queues replies. Returns the length of the display bytes now at the
    /// front of `buf`. Commands split across chunks are handled (the state carries over).
    pub fn receive(&mut self, buf: &mut [u8]) -> usize {
        let mut w = 0;
        let mut r = 0;
        while r < buf.len() {
            let b = buf[r];
            r += 1;
            match self.state {
                State::Data => {
                    if b == IAC {
                        self.state = State::Iac;
                        continue;
                    }
                    if b == 0 && self.cr && !self.remote(opt::BINARY) {
                        self.cr = false;
                        continue;
                    }
                    self.cr = b == b'\r';
                    buf[w] = b;
                    w += 1;
                }
                State::Iac => match b {
                    IAC => {
                        self.state = State::Data;
                        self.cr = false;
                        buf[w] = IAC;
                        w += 1;
                    }
                    WILL | WONT | DO | DONT => self.state = State::Cmd(b),
                    SB => self.state = State::SbOpt,
                    // NOP, GA, DM, BRK, IP, AO, AYT, EC, EL, a stray SE: nothing to show, nothing to answer.
                    _ => self.state = State::Data,
                },
                State::Cmd(cmd) => {
                    self.state = State::Data;
                    self.negotiate(cmd, b);
                }
                State::SbOpt => {
                    self.sb_opt = b;
                    self.sb_len = 0;
                    self.sb_overflow = false;
                    self.state = State::SbData;
                }
                State::SbData => {
                    if b == IAC {
                        self.state = State::SbIac;
                    } else {
                        self.sb_push(b);
                    }
                }
                State::SbIac => match b {
                    SE => {
                        self.state = State::Data;
                        self.subnegotiation();
                    }
                    IAC => {
                        self.sb_push(IAC);
                        self.state = State::SbData;
                    }
                    _ => {
                        // Malformed (IAC inside SB not doubled): drop the subnegotiation and read this byte as
                        // the command after IAC.
                        self.sb_len = 0;
                        self.state = State::Iac;
                        r -= 1;
                    }
                },
            }
        }
        w
    }

    fn sb_push(&mut self, b: u8) {
        if self.sb_len < SB_MAX {
            self.sb[self.sb_len] = b;
            self.sb_len += 1;
        } else {
            self.sb_overflow = true;
        }
    }

    fn subnegotiation(&mut self) {
        if self.sb_overflow {
            return;
        }
        // Answered once TTYPE is agreed, and also while our own WILL TTYPE is still unanswered: some servers send
        // SEND before (or instead of) their DO (seen on a public BBS, docs/testing/PUBLIC_INTEROP_2026-11-28.md).
        // We volunteered the option, so the request is an acceptance; BSD telnet answers in that state too.
        let ttype = self.opts[opt::TTYPE as usize];
        if self.sb_opt == opt::TTYPE
            && self.sb_len >= 1
            && self.sb[0] == TTYPE_SEND
            && (ttype.us || ttype.will_pending)
        {
            self.send_ttype();
        }
    }

    fn negotiate(&mut self, cmd: u8, o: u8) {
        let s = &mut self.opts[o as usize];
        if s.changes >= MAX_CHANGES {
            return;
        }
        match cmd {
            WILL => {
                if accept_remote(o) {
                    if s.do_pending {
                        s.do_pending = false;
                        s.him = true;
                        s.changes += 1;
                    } else if !s.him {
                        s.him = true;
                        s.changes += 1;
                        self.send(&[IAC, DO, o]);
                    }
                } else if !s.refused_remote {
                    s.refused_remote = true;
                    self.send(&[IAC, DONT, o]);
                }
            }
            WONT => {
                if s.do_pending {
                    // Our DO was refused: no reply (RFC 1143).
                    s.do_pending = false;
                } else if s.him {
                    s.him = false;
                    s.changes += 1;
                    self.send(&[IAC, DONT, o]);
                }
            }
            DO => {
                if accept_local(o) {
                    let enabled = if s.will_pending {
                        s.will_pending = false;
                        s.us = true;
                        true
                    } else if !s.us {
                        s.us = true;
                        self.send(&[IAC, WILL, o]);
                        true
                    } else {
                        false
                    };
                    if enabled {
                        self.opts[o as usize].changes += 1;
                        if o == opt::NAWS {
                            self.send_naws();
                        }
                    }
                } else if !s.refused_local {
                    s.refused_local = true;
                    self.send(&[IAC, WONT, o]);
                }
            }
            DONT => {
                if s.will_pending {
                    s.will_pending = false;
                } else if s.us {
                    s.us = false;
                    s.changes += 1;
                    self.send(&[IAC, WONT, o]);
                    if o == opt::NAWS {
                        self.naws_sent = None;
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> Telnet {
        Telnet::new("xterm-256color", 80, 24)
    }

    /// Feeds `input` and returns (display bytes, replies).
    fn feed(t: &mut Telnet, input: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut buf = input.to_vec();
        let n = t.receive(&mut buf);
        buf.truncate(n);
        let mut out = Vec::new();
        t.take_output(&mut out);
        (buf, out)
    }

    #[test]
    fn plain_data_passes_and_iac_iac_is_one_ff() {
        let mut t = client();
        let (d, o) = feed(&mut t, b"login: \xff\xffok");
        assert_eq!(d, b"login: \xffok");
        assert!(o.is_empty());
    }

    #[test]
    fn commands_are_stripped_even_when_split_across_chunks() {
        let mut t = client();
        let (d1, _) = feed(&mut t, b"ab\xff");
        let (d2, o) = feed(&mut t, &[WILL, opt::ECHO, b'c', IAC, 241 /* NOP */, b'd']);
        assert_eq!(d1, b"ab");
        assert_eq!(d2, b"cd");
        assert_eq!(o, [IAC, DO, opt::ECHO]);
        assert!(t.remote(opt::ECHO));
    }

    #[test]
    fn accepted_options_are_answered_once() {
        let mut t = client();
        let (_, o) = feed(&mut t, &[IAC, WILL, opt::SGA, IAC, WILL, opt::SGA]);
        assert_eq!(
            o,
            [IAC, DO, opt::SGA],
            "a repeat of a mode already on is not acknowledged"
        );
        let (_, o) = feed(&mut t, &[IAC, DO, opt::SGA, IAC, DO, opt::SGA]);
        assert_eq!(o, [IAC, WILL, opt::SGA]);
        assert!(t.local(opt::SGA) && t.remote(opt::SGA));
    }

    #[test]
    fn unknown_options_are_refused_once_without_loops() {
        let mut t = client();
        let req = [IAC, DO, 39, IAC, WILL, 5, IAC, DO, 39, IAC, WILL, 5];
        let (_, o) = feed(&mut t, &req);
        assert_eq!(o, [IAC, WONT, 39, IAC, DONT, 5]);
        let (_, o) = feed(&mut t, &req);
        assert!(o.is_empty(), "no reply storm: {o:?}");
    }

    #[test]
    fn our_offers_are_not_reacknowledged() {
        let mut t = client();
        t.start();
        let mut opening = Vec::new();
        t.take_output(&mut opening);
        assert_eq!(
            opening,
            [
                IAC,
                WILL,
                opt::TTYPE,
                IAC,
                WILL,
                opt::NAWS,
                IAC,
                DO,
                opt::SGA,
                IAC,
                DO,
                opt::ECHO
            ]
        );
        // The server agrees to everything: no WILL/DO is echoed back, only the NAWS size is sent.
        let (_, o) = feed(
            &mut t,
            &[
                IAC,
                DO,
                opt::TTYPE,
                IAC,
                DO,
                opt::NAWS,
                IAC,
                WILL,
                opt::SGA,
                IAC,
                WILL,
                opt::ECHO,
            ],
        );
        assert_eq!(o, [IAC, SB, opt::NAWS, 0, 80, 0, 24, IAC, SE]);
        assert!(t.remote(opt::ECHO) && t.local(opt::NAWS));
        // A refusal of an offer gets no reply either.
        let mut t = client();
        t.start();
        t.take_output(&mut Vec::new());
        let (_, o) = feed(&mut t, &[IAC, DONT, opt::NAWS, IAC, WONT, opt::ECHO]);
        assert!(o.is_empty());
        assert!(!t.local(opt::NAWS) && !t.remote(opt::ECHO));
    }

    #[test]
    fn turning_an_option_off_is_acknowledged() {
        let mut t = client();
        feed(&mut t, &[IAC, WILL, opt::ECHO, IAC, DO, opt::BINARY]);
        let (_, o) = feed(&mut t, &[IAC, WONT, opt::ECHO, IAC, DONT, opt::BINARY]);
        assert_eq!(o, [IAC, DONT, opt::ECHO, IAC, WONT, opt::BINARY]);
        let (_, o) = feed(&mut t, &[IAC, WONT, opt::ECHO, IAC, DONT, opt::BINARY]);
        assert!(o.is_empty(), "already off");
    }

    #[test]
    fn a_toggling_peer_is_ignored_after_the_cap() {
        let mut t = client();
        let mut replies = 0;
        for _ in 0..1000 {
            let (_, o) = feed(&mut t, &[IAC, WILL, opt::ECHO, IAC, WONT, opt::ECHO]);
            replies += o.len() / 3;
        }
        assert!(replies <= MAX_CHANGES as usize, "{replies}");
    }

    #[test]
    fn ttype_send_is_answered_with_xterm_256color() {
        let mut t = client();
        feed(&mut t, &[IAC, DO, opt::TTYPE]);
        let (d, o) = feed(&mut t, &[IAC, SB, opt::TTYPE, TTYPE_SEND, IAC, SE, b'x']);
        assert_eq!(d, b"x");
        let mut want = vec![IAC, SB, opt::TTYPE, TTYPE_IS];
        want.extend_from_slice(b"xterm-256color");
        want.extend_from_slice(&[IAC, SE]);
        assert_eq!(o, want);
        // Not before TTYPE is agreed.
        let mut t = client();
        let (_, o) = feed(&mut t, &[IAC, SB, opt::TTYPE, TTYPE_SEND, IAC, SE]);
        assert!(o.is_empty());
    }

    /// Public interop 2026-11-28: a BBS sent `SB TTYPE SEND` before its `DO TTYPE`, answering our opening
    /// `WILL TTYPE`. The request used to be dropped and the server never learnt the terminal type.
    #[test]
    fn ttype_send_before_do_is_answered_when_we_offered_ttype() {
        let mut t = client();
        t.start();
        let mut opening = Vec::new();
        t.take_output(&mut opening);
        let mut want = vec![IAC, SB, opt::TTYPE, TTYPE_IS];
        want.extend_from_slice(b"xterm-256color");
        want.extend_from_slice(&[IAC, SE]);
        let (_, o) = feed(&mut t, &[IAC, SB, opt::TTYPE, TTYPE_SEND, IAC, SE]);
        assert_eq!(o, want, "our WILL is pending: SEND is an acceptance");
        // The late DO completes our offer silently (no second WILL), and TTYPE is now on.
        let (_, o) = feed(&mut t, &[IAC, DO, opt::TTYPE]);
        assert!(o.is_empty(), "{o:?}");
        assert!(t.local(opt::TTYPE));
        // After the server refuses our offer, a SEND is ignored again.
        let mut t = client();
        t.start();
        t.take_output(&mut opening);
        feed(&mut t, &[IAC, DONT, opt::TTYPE]);
        let (_, o) = feed(&mut t, &[IAC, SB, opt::TTYPE, TTYPE_SEND, IAC, SE]);
        assert!(o.is_empty(), "{o:?}");
    }

    #[test]
    fn naws_is_sent_on_agreement_and_on_resize_only_when_changed() {
        let mut t = client();
        let (_, o) = feed(&mut t, &[IAC, DO, opt::NAWS]);
        assert_eq!(
            o,
            [
                IAC,
                WILL,
                opt::NAWS,
                IAC,
                SB,
                opt::NAWS,
                0,
                80,
                0,
                24,
                IAC,
                SE
            ]
        );
        t.resize(132, 50);
        let mut o = Vec::new();
        t.take_output(&mut o);
        assert_eq!(o, [IAC, SB, opt::NAWS, 0, 132, 0, 50, IAC, SE]);
        t.resize(132, 50);
        t.take_output(&mut o);
        assert!(o.is_empty(), "same size is not resent");
        // 255 in a size byte is doubled.
        t.resize(255, 0x01FF);
        t.take_output(&mut o);
        assert_eq!(
            o,
            [IAC, SB, opt::NAWS, 0, IAC, IAC, 0x01, IAC, IAC, IAC, SE]
        );
        // Without NAWS agreed, a resize only records the size.
        let mut t = client();
        t.resize(100, 40);
        assert!(t.output().is_empty());
        let (_, o) = feed(&mut t, &[IAC, DO, opt::NAWS]);
        assert!(o.ends_with(&[IAC, SB, opt::NAWS, 0, 100, 0, 40, IAC, SE]));
    }

    #[test]
    fn oversized_and_malformed_subnegotiations_are_dropped() {
        let mut t = client();
        feed(&mut t, &[IAC, DO, opt::TTYPE]);
        let mut big = vec![IAC, SB, opt::TTYPE, TTYPE_SEND];
        big.extend(std::iter::repeat_n(b'z', SB_MAX * 4));
        big.extend_from_slice(&[IAC, SE, b'k']);
        let (d, o) = feed(&mut t, &big);
        assert_eq!(d, b"k");
        assert!(o.is_empty(), "oversized SB ignored");
        // IAC inside SB not doubled: the SB is abandoned and the command after IAC still runs.
        let (d, o) = feed(
            &mut t,
            &[IAC, SB, opt::TTYPE, 1, IAC, WILL, opt::ECHO, b'q'],
        );
        assert_eq!(d, b"q");
        assert_eq!(o, [IAC, DO, opt::ECHO]);
    }

    #[test]
    fn cr_nul_is_a_bare_cr_outside_binary_mode() {
        let mut t = client();
        let (d, _) = feed(&mut t, b"a\r\0b\r\nc\0d");
        assert_eq!(d, b"a\rb\r\nc\0d");
        // Split between chunks.
        let (d1, _) = feed(&mut t, b"x\r");
        let (d2, _) = feed(&mut t, b"\0y");
        assert_eq!([d1, d2].concat(), b"x\ry");
        // In BINARY mode NUL is data.
        feed(&mut t, &[IAC, WILL, opt::BINARY]);
        let (d, _) = feed(&mut t, b"\r\0");
        assert_eq!(d, b"\r\0");
    }

    #[test]
    fn encode_doubles_iac_and_pads_bare_cr() {
        let mut t = client();
        let mut out = Vec::new();
        t.encode(b"a\xffb\rc\r\n", &mut out);
        assert_eq!(out, b"a\xff\xffb\r\0c\r\n");
        feed(&mut t, &[IAC, DO, opt::BINARY]);
        assert!(t.local(opt::BINARY));
        out.clear();
        t.encode(b"\r\xff", &mut out);
        assert_eq!(
            out, b"\r\xff\xff",
            "binary: CR is sent as is, IAC still doubled"
        );
    }

    #[test]
    fn term_type_is_sanitised() {
        let mut t = Telnet::new("vt100\x1b[\u{ff}\r", 80, 24);
        feed(&mut t, &[IAC, DO, opt::TTYPE]);
        let (_, o) = feed(&mut t, &[IAC, SB, opt::TTYPE, TTYPE_SEND, IAC, SE]);
        assert_eq!(&o[4..o.len() - 2], b"vt100[");
    }

    /// xorshift64*: deterministic, dependency-free randomness for the fuzz-style tests.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }
        fn byte(&mut self) -> u8 {
            // Bias towards protocol bytes so IAC sequences are common.
            match self.next() % 4 {
                0 => [IAC, WILL, WONT, DO, DONT, SB, SE, 0, b'\r'][(self.next() % 9) as usize],
                _ => self.next() as u8,
            }
        }
    }

    #[test]
    fn random_bytes_never_panic_and_stay_bounded() {
        for seed in 1..=64u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut t = client();
            t.start();
            let mut sink = Vec::new();
            for _ in 0..200 {
                let len = (rng.next() % 300) as usize;
                let mut buf: Vec<u8> = (0..len).map(|_| rng.byte()).collect();
                let n = t.receive(&mut buf);
                assert!(n <= len);
                assert!(t.output().len() <= OUT_MAX);
                if rng.next().is_multiple_of(3) {
                    t.take_output(&mut sink);
                }
                if rng.next().is_multiple_of(7) {
                    t.resize(rng.next() as u16, rng.next() as u16);
                }
            }
        }
    }

    #[test]
    fn escaping_round_trips_for_random_data() {
        for seed in 1..=64u64 {
            let mut rng = Rng(seed | 1);
            for binary in [false, true] {
                let mut tx = client();
                let mut rx = client();
                if binary {
                    feed(&mut tx, &[IAC, DO, opt::BINARY]);
                    feed(&mut rx, &[IAC, WILL, opt::BINARY]);
                }
                let data: Vec<u8> = (0..2000).map(|_| rng.byte()).collect();
                let mut wire = Vec::new();
                tx.encode(&data, &mut wire);
                // Deliver in random chunks.
                let mut got = Vec::new();
                let mut i = 0;
                while i < wire.len() {
                    let n = (1 + rng.next() % 64) as usize;
                    let mut chunk = wire[i..(i + n).min(wire.len())].to_vec();
                    i += chunk.len();
                    let m = rx.receive(&mut chunk);
                    got.extend_from_slice(&chunk[..m]);
                }
                assert_eq!(got, data, "seed {seed}, binary {binary}");
                assert!(rx.output().is_empty(), "data never triggers negotiation");
            }
        }
    }
}
