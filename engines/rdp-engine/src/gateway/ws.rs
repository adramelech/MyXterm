//! The client side of WebSocket (RFC 6455), as much as a gateway needs: binary messages, taken as one stream of bytes, and
//! the control frames. No extensions, no text, no allocation.

/// The longest frame a gateway may announce. A packet is at most 64 KiB; more only means several in one frame.
const MAX_FRAME: u64 = 1 << 20;
/// RFC 6455 5.5: a control frame's payload.
pub const MAX_CONTROL: usize = 125;
/// A masked frame's head: two bytes, a 64-bit length, the key.
pub const MAX_HEAD: usize = 14;

const CONTINUATION: u8 = 0x0;
const BINARY: u8 = 0x2;
const CLOSE: u8 = 0x8;
const PING: u8 = 0x9;
const PONG: u8 = 0xA;

/// A frame that breaks the protocol; how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bad(pub &'static str);

/// What [`Decoder::next`] found in the bytes it took.
#[derive(Debug, PartialEq, Eq)]
pub enum Item {
    /// Everything was taken; more is needed.
    More,
    /// The last `n` bytes taken are payload.
    Data(usize),
    Ping([u8; MAX_CONTROL], usize),
    /// The peer closes; its code, when it gave one.
    Close(Option<u16>),
}

/// Reads the server's frames piece by piece, however they are cut.
pub struct Decoder {
    head: [u8; 10],
    have: usize,
    /// The payload bytes of the current data frame that are still to come.
    data: u64,
    /// The current control frame: its opcode and length.
    control: Option<(u8, usize)>,
    body: [u8; MAX_CONTROL],
    body_have: usize,
    /// A message was begun and not finished: only continuations may follow.
    open_message: bool,
}

impl Default for Decoder {
    fn default() -> Self {
        Decoder {
            head: [0; 10],
            have: 0,
            data: 0,
            control: None,
            body: [0; MAX_CONTROL],
            body_have: 0,
            open_message: false,
        }
    }
}

impl Decoder {
    /// Takes bytes from the front of `input`: how many, and what they were.
    pub fn next(&mut self, input: &[u8]) -> Result<(usize, Item), Bad> {
        let mut at = 0;
        loop {
            if self.data > 0 {
                let n = usize::try_from(self.data)
                    .unwrap_or(usize::MAX)
                    .min(input.len() - at);
                if n == 0 {
                    return Ok((at, Item::More));
                }
                self.data -= n as u64;
                return Ok((at + n, Item::Data(n)));
            }
            if let Some((opcode, len)) = self.control {
                let n = (len - self.body_have).min(input.len() - at);
                self.body[self.body_have..self.body_have + n].copy_from_slice(&input[at..at + n]);
                self.body_have += n;
                at += n;
                if self.body_have < len {
                    return Ok((at, Item::More));
                }
                self.control = None;
                match opcode {
                    PING => return Ok((at, Item::Ping(self.body, len))),
                    CLOSE => return Ok((at, Item::Close(close_code(&self.body[..len])?))),
                    _ => continue,
                }
            }
            while self.have < self.need() {
                let Some(&b) = input.get(at) else {
                    return Ok((at, Item::More));
                };
                self.head[self.have] = b;
                self.have += 1;
                at += 1;
                if self.have == 2 {
                    self.check_start()?;
                }
            }
            self.have = 0;
            self.begin()?;
        }
    }

    /// The length of the current head, as far as it is known.
    fn need(&self) -> usize {
        match (self.have, self.head[1] & 0x7F) {
            (0 | 1, _) => 2,
            (_, 126) => 4,
            (_, 127) => 10,
            _ => 2,
        }
    }

    /// The first two bytes: refused before the length is even read.
    fn check_start(&self) -> Result<(), Bad> {
        let (a, b) = (self.head[0], self.head[1]);
        let (fin, opcode) = (a & 0x80 != 0, a & 0x0F);
        if a & 0x70 != 0 {
            return Err(Bad("a frame uses an extension that was not agreed"));
        }
        if b & 0x80 != 0 {
            return Err(Bad("a server's frame is masked"));
        }
        match opcode {
            CLOSE | PING | PONG if !fin => Err(Bad("a control frame is fragmented")),
            CLOSE | PING | PONG if b & 0x7F > MAX_CONTROL as u8 => {
                Err(Bad("a control frame is too long"))
            }
            CLOSE | PING | PONG => Ok(()),
            BINARY if self.open_message => Err(Bad("a message begins inside another")),
            CONTINUATION if !self.open_message => {
                Err(Bad("a continuation without a message before it"))
            }
            BINARY | CONTINUATION => Ok(()),
            _ => Err(Bad("a frame of an unexpected type")),
        }
    }

    fn begin(&mut self) -> Result<(), Bad> {
        let h = &self.head;
        let (fin, opcode) = (h[0] & 0x80 != 0, h[0] & 0x0F);
        let len = match h[1] & 0x7F {
            126 => {
                let n = u64::from(u16::from_be_bytes([h[2], h[3]]));
                if n < 126 {
                    return Err(Bad("a length is not in its shortest form"));
                }
                n
            }
            127 => {
                let mut b = [0; 8];
                b.copy_from_slice(&h[2..10]);
                let n = u64::from_be_bytes(b);
                if n <= u64::from(u16::MAX) {
                    return Err(Bad("a length is not in its shortest form"));
                }
                n
            }
            n => u64::from(n),
        };
        if len > MAX_FRAME {
            return Err(Bad("a frame is too long"));
        }
        if opcode & 0x8 != 0 {
            self.control = Some((opcode, len as usize));
            self.body_have = 0;
        } else {
            self.open_message = !fin;
            self.data = len;
        }
        Ok(())
    }
}

fn close_code(body: &[u8]) -> Result<Option<u16>, Bad> {
    match body {
        [] => Ok(None),
        [_] => Err(Bad("a close frame has half a code")),
        [a, b, ..] => Ok(Some(u16::from_be_bytes([*a, *b]))),
    }
}

/// The head of a client's frame with `len` payload bytes, masked with `key`.
fn head(opcode: u8, len: usize, key: [u8; 4]) -> ([u8; MAX_HEAD], usize) {
    let mut h = [0; MAX_HEAD];
    h[0] = 0x80 | opcode;
    let n = if len < 126 {
        h[1] = 0x80 | len as u8;
        2
    } else if let Ok(short) = u16::try_from(len) {
        h[1] = 0x80 | 126;
        h[2..4].copy_from_slice(&short.to_be_bytes());
        4
    } else {
        h[1] = 0x80 | 127;
        h[2..10].copy_from_slice(&(len as u64).to_be_bytes());
        10
    };
    h[n..n + 4].copy_from_slice(&key);
    (h, n + 4)
}

/// Appends one frame made of `parts` to `out`. RFC 6455 5.3: every frame has a fresh random `key`.
fn frame(out: &mut Vec<u8>, opcode: u8, parts: &[&[u8]], key: [u8; 4]) {
    let len = parts.iter().map(|p| p.len()).sum();
    let (h, n) = head(opcode, len, key);
    out.extend_from_slice(&h[..n]);
    let start = out.len();
    for p in parts {
        out.extend_from_slice(p);
    }
    for (i, b) in out[start..].iter_mut().enumerate() {
        *b ^= key[i % 4];
    }
}

pub fn binary(out: &mut Vec<u8>, parts: &[&[u8]], key: [u8; 4]) {
    frame(out, BINARY, parts, key);
}

pub fn pong(out: &mut Vec<u8>, payload: &[u8], key: [u8; 4]) {
    frame(out, PONG, &[payload], key);
}

/// Code 1000: a normal end.
pub fn close(out: &mut Vec<u8>, key: [u8; 4]) {
    frame(out, CLOSE, &[&1000u16.to_be_bytes()], key);
}
