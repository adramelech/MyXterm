//! Telnet as a server speaks it (RFC 854): what came in without its commands, and output with them. We offer to echo and
//! ask for the window's size and the terminal type; everything else is refused, first of all variables for the shell's
//! environment (RFC 1572), which were a way in on other servers.

use myxterm_net_servers::shell::Size;

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
/// "Are you there?", "erase a sign", "erase the line", "interrupt".
const AYT: u8 = 246;
const EL: u8 = 248;
const EC: u8 = 247;
const IP: u8 = 244;
const SE: u8 = 240;

const ECHO: u8 = 1;
const SGA: u8 = 3;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;

/// The longest message between SB and SE that is kept.
const MAX_SB: usize = 64;
/// Answers to one client. A right one needs fewer than ten.
const MAX_REPLIES: u32 = 64;

/// What the server says first.
pub const HELLO: [u8; 12] = [
    IAC, WILL, ECHO, IAC, WILL, SGA, IAC, DO, TTYPE, IAC, DO, NAWS,
];

/// The client asks and asks: it wants no shell.
#[derive(Debug, PartialEq, Eq)]
pub struct TooMuch;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum At {
    #[default]
    Text,
    /// After a CR: its LF or NUL belongs to it.
    Cr,
    Iac,
    /// After WILL, WONT, DO or DONT.
    Verb(u8),
    Sb,
    SbIac,
}

/// What a client sends.
#[derive(Default)]
pub struct Incoming {
    at: At,
    sb: Vec<u8>,
    replies: u32,
    /// The window as the client last said it, until somebody takes it.
    pub size: Option<Size>,
    pub term: Option<String>,
    /// The client doesn't want our echo.
    pub no_echo: bool,
}

impl Incoming {
    /// Text goes to `keys`, answers to `reply`.
    pub fn feed(
        &mut self,
        raw: &[u8],
        keys: &mut Vec<u8>,
        reply: &mut Vec<u8>,
    ) -> Result<(), TooMuch> {
        for &b in raw {
            self.at = match (self.at, b) {
                (At::Cr, 0 | b'\n') => At::Text,
                (At::Text | At::Cr, IAC) => At::Iac,
                (At::Text | At::Cr, b) => {
                    keys.push(b);
                    match b {
                        b'\r' => At::Cr,
                        _ => At::Text,
                    }
                }
                (At::Iac, WILL | WONT | DO | DONT) => At::Verb(b),
                (At::Iac, SB) => {
                    self.sb.clear();
                    At::Sb
                }
                (At::Iac, b) => {
                    match b {
                        IAC => keys.push(IAC),
                        IP => keys.push(3),
                        EC => keys.push(0x7f),
                        EL => keys.push(0x15),
                        AYT => self.say(reply, b"\r\n[Yes]\r\n")?,
                        _ => {}
                    }
                    At::Text
                }
                (At::Verb(verb), what) => {
                    self.asked(verb, what, reply)?;
                    At::Text
                }
                (At::Sb, IAC) => At::SbIac,
                (At::SbIac, SE) => {
                    self.told();
                    At::Text
                }
                (At::Sb | At::SbIac, b) => {
                    // One more than may be: too long is seen, but not kept.
                    if self.sb.len() <= MAX_SB {
                        self.sb.push(b);
                    }
                    At::Sb
                }
            };
        }
        Ok(())
    }

    fn say(&mut self, reply: &mut Vec<u8>, what: &[u8]) -> Result<(), TooMuch> {
        self.replies += 1;
        if self.replies > MAX_REPLIES {
            return Err(TooMuch);
        }
        reply.extend_from_slice(what);
        Ok(())
    }

    fn asked(&mut self, verb: u8, what: u8, reply: &mut Vec<u8>) -> Result<(), TooMuch> {
        match (verb, what) {
            // We offered these.
            (DO, ECHO) => self.no_echo = false,
            (DONT, ECHO) => self.no_echo = true,
            (DO | DONT, SGA) => {}
            // It offers what we asked for. The answer to TTYPE is "send it".
            (WILL, TTYPE) => return self.say(reply, &[IAC, SB, TTYPE, 1, IAC, SE]),
            (WILL, NAWS) | (WONT, _) => {}
            (WILL, SGA) => return self.say(reply, &[IAC, DO, SGA]),
            (DO, what) => return self.say(reply, &[IAC, WONT, what]),
            (WILL, what) => return self.say(reply, &[IAC, DONT, what]),
            _ => {}
        }
        Ok(())
    }

    fn told(&mut self) {
        // Only its beginning was kept: that is not what the client said.
        if self.sb.len() > MAX_SB {
            return;
        }
        match self.sb[..] {
            [NAWS, a, b, c, d] => {
                let n = |a, b| u32::from(u16::from_be_bytes([a, b]));
                self.size = Some(Size::of(n(a, b), n(c, d)));
            }
            [TTYPE, 0, ref name @ ..] if name.is_ascii() => {
                self.term = Some(String::from_utf8_lossy(name).into_owned());
            }
            _ => {}
        }
    }
}

/// What goes to a client.
#[derive(Default)]
pub struct Outgoing {
    /// The last byte was a CR.
    cr: bool,
}

impl Outgoing {
    pub fn text(&mut self, text: &[u8], out: &mut Vec<u8>) {
        for &b in text {
            // A CR is followed by LF or NUL.
            if self.cr && b != b'\n' {
                out.push(0);
            }
            self.cr = b == b'\r';
            out.push(b);
            if b == IAC {
                out.push(IAC);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(i: &mut Incoming, raw: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let (mut keys, mut reply) = (Vec::new(), Vec::new());
        // Byte by byte is the same as at once.
        for b in raw {
            i.feed(&[*b], &mut keys, &mut reply).expect("not too much");
        }
        (keys, reply)
    }

    #[test]
    fn keys_come_out_clean() {
        let i = &mut Incoming::default();
        let raw = b"ls\r\0a\r\nb\nc\r\rd\xff\xffe\xff\xf4\xff\xf7\xff\xf1f";
        let (keys, reply) = feed(i, raw);
        assert_eq!(keys, b"ls\ra\rb\nc\r\rd\xffe\x03\x7ff");
        assert!(reply.is_empty());
    }

    #[test]
    fn it_takes_the_size_and_the_type_and_refuses_the_rest() {
        let i = &mut Incoming::default();
        let answers = [
            IAC, DO, ECHO, IAC, DO, SGA, IAC, WILL, TTYPE, IAC, WILL, NAWS, IAC, SB, NAWS, 0, 132,
            0, 50, IAC, SE,
        ];
        let (keys, reply) = feed(i, &answers);
        assert!(keys.is_empty());
        assert_eq!(reply, [IAC, SB, TTYPE, 1, IAC, SE]);
        assert_eq!(
            i.size.take(),
            Some(Size {
                cols: 132,
                rows: 50
            })
        );
        let (_, reply) = feed(i, b"\xff\xfa\x18\0XTERM\xff\xf0");
        assert!(reply.is_empty());
        assert_eq!(i.term.as_deref(), Some("XTERM"));
        // Variables for the environment, line mode, binary: no.
        let (_, reply) = feed(i, &[IAC, WILL, 39, IAC, DO, 39, IAC, WILL, 34, IAC, DO, 0]);
        assert_eq!(
            reply,
            [IAC, DONT, 39, IAC, WONT, 39, IAC, DONT, 34, IAC, WONT, 0]
        );
        // They come all the same.
        let (keys, reply) = feed(i, b"\xff\xfa\x27\0\0LD_PRELOAD\x01/tmp/x\xff\xf0k");
        assert_eq!((&keys[..], &reply[..]), (&b"k"[..], &b""[..]));
        assert!(i.size.is_none());
    }

    #[test]
    fn foolish_sizes_and_messages_without_end() {
        let i = &mut Incoming::default();
        let mut size = |raw: &[u8]| {
            feed(i, raw);
            i.size.take().map(|s| (s.cols, s.rows))
        };
        assert_eq!(size(b"\xff\xfa\x1f\0\0\0\0\xff\xf0"), Some((80, 24)));
        assert_eq!(size(b"\xff\xfa\x1f\0\x01\0\x01\xff\xf0"), Some((2, 2)));
        // 65535 is sent as IAC IAC IAC IAC.
        let most = b"\xff\xfa\x1f\xff\xff\xff\xff\xff\xff\xff\xff\xff\xf0";
        assert_eq!(size(most), Some((500, 500)));
        assert_eq!(size(b"\xff\xfa\x1f\0\x50\0\xff\xf0"), None, "too short");
        let long = [&b"\xff\xfa\x18\0"[..], &[b'x'; 1 << 20], b"\xff\xf0"].concat();
        feed(i, &long);
        assert!(i.sb.len() <= MAX_SB + 1);
        assert_eq!(i.term, None, "a cut name is no name");
        let name = |n: usize| [&b"\xff\xfa\x18\0"[..], &vec![b'x'; n], b"\xff\xf0"].concat();
        feed(i, &name(MAX_SB - 1));
        assert_eq!(i.term, None);
        feed(i, &name(MAX_SB - 2));
        assert_eq!(i.term.as_ref().map(String::len), Some(MAX_SB - 2));
    }

    #[test]
    fn endless_questions_are_the_end() {
        let i = &mut Incoming::default();
        let (mut keys, mut reply) = (Vec::new(), Vec::new());
        let raw = [IAC, DO, 99].repeat(1000);
        assert_eq!(i.feed(&raw, &mut keys, &mut reply), Err(TooMuch));
        assert!(reply.len() <= 3 * MAX_REPLIES as usize);
    }

    #[test]
    fn output_with_its_signs() {
        let mut o = Outgoing::default();
        let mut out = Vec::new();
        for piece in [&b"a\r\nb\r"[..], b"c\xff", b"\r", b"\n"] {
            o.text(piece, &mut out);
        }
        assert_eq!(out, b"a\r\nb\r\0c\xff\xff\r\n");
    }
}
