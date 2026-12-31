//! What a guest says after the sign-in (rfbproto.rst "Client to Server Messages"), sans-IO.
//!
//! Messages have a fixed length, but for two: the list of encodings (at most [`MAX_ENCODINGS`]) and the clipboard's text
//! (at most [`MAX_TEXT`] bytes). Neither is kept: encodings are sorted into [`Wants`] one by one, text is counted and
//! dropped, because no clipboard is offered. So the reader holds 20 bytes and nothing else.
//!
//! A message this server hasn't offered ends the connection: its length is not known, and everything after it would be
//! read as something it is not. The same goes for file transfer, chat and restart, which other servers have. After an
//! error every call gives the error again.
//!
//! Every message that changes something is reported, also one that is of no use to anybody, so that the caller can count
//! and slow a guest down.

use crate::pixels::{BadFormat, Format};
use myxterm_picture::Rect;
use myxterm_rfb::PixelFormat;
use myxterm_rfb::messages::encoding;

/// The most encodings a guest may name. TigerVNC names about 30.
pub const MAX_ENCODINGS: u16 = 1024;
/// The longest clipboard text read (and dropped): a guest may copy something large for itself and must not lose its
/// connection for it.
pub const MAX_TEXT: u32 = 16 << 20;

/// The pixels' encoding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pixels {
    #[default]
    Raw,
    Hextile,
    Zrle,
}

/// What a guest can take, of all that this server can give.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wants {
    /// The first in the guest's list that this server has.
    pub pixels: Option<Pixels>,
    pub copy: bool,
    /// The screen may change its size.
    pub resize: bool,
}

impl Wants {
    fn add(&mut self, encoding: i32) {
        let pixels = match encoding {
            encoding::RAW => Pixels::Raw,
            encoding::HEXTILE => Pixels::Hextile,
            encoding::ZRLE => Pixels::Zrle,
            encoding::COPY_RECT => {
                self.copy = true;
                return;
            }
            encoding::DESKTOP_SIZE => {
                self.resize = true;
                return;
            }
            _ => return,
        };
        self.pixels.get_or_insert(pixels);
    }
}

/// FramebufferUpdateRequest: `whole` pictures even if nothing changed, or only what did. The area is as the guest
/// said it, and may lie outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub whole: bool,
    pub area: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FromGuest {
    Format(Box<Format>),
    Encodings(Wants),
    Request(Request),
    /// A key symbol (X11), pressed or released. A key held down comes again and again as pressed.
    Key {
        down: bool,
        sym: u32,
    },
    /// Where the pointer is, and buttons 1 to 8 as bits 0 to 7.
    Pointer {
        buttons: u8,
        x: u16,
        y: u16,
    },
    /// Clipboard text of this many bytes. It was dropped.
    Text {
        len: u32,
    },
}

/// The result of one [`Reader::feed`]: bytes taken, and at most one message. Without a message every byte was taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fed {
    pub consumed: usize,
    pub said: Option<FromGuest>,
}

/// Why the connection must end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// A message this server didn't offer.
    Unknown(u8),
    Format(BadFormat),
    TooManyEncodings(u16),
    /// More text than [`MAX_TEXT`], or the extended clipboard, which wasn't offered (its length is negative).
    TextTooLong(u32),
}

#[derive(Clone, Copy, Debug)]
enum State {
    Kind,
    Fixed(Kind),
    Encodings { left: u16, wants: Wants },
    Text { left: u32, len: u32 },
    Failed(ReadError),
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Format,
    Encodings,
    Request,
    Key,
    Pointer,
    Text,
}

pub struct Reader {
    state: State,
    buf: [u8; 20],
    have: usize,
    need: usize,
}

impl Default for Reader {
    fn default() -> Reader {
        Reader::new()
    }
}

impl Reader {
    pub fn new() -> Reader {
        Reader {
            state: State::Kind,
            buf: [0; 20],
            have: 0,
            need: 1,
        }
    }

    /// Whether a message has begun and is not complete: a guest may be silent between messages, not within one.
    pub fn within(&self) -> bool {
        self.have > 0 || !matches!(self.state, State::Kind | State::Failed(_))
    }

    /// Takes bytes up to the end of the first message that is worth telling. Call again with the rest until it tells
    /// nothing.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Fed, ReadError> {
        let mut consumed = 0usize;
        loop {
            let rest = bytes.get(consumed..).unwrap_or(&[]);
            match self.advance(rest) {
                Ok((_, Next::Wait)) => {
                    return Ok(Fed {
                        consumed: bytes.len(),
                        said: None,
                    });
                }
                Ok((taken, Next::More)) => consumed = consumed.saturating_add(taken),
                Ok((taken, Next::Said(said))) => {
                    self.expect(State::Kind, 1);
                    return Ok(Fed {
                        consumed: consumed.saturating_add(taken),
                        said: Some(said),
                    });
                }
                Err(e) => {
                    self.state = State::Failed(e);
                    return Err(e);
                }
            }
        }
    }

    fn expect(&mut self, state: State, need: usize) {
        self.state = state;
        self.have = 0;
        self.need = need;
    }

    /// Fills `buf` up to `need` bytes: how many it took and whether they are all there.
    fn fill(&mut self, bytes: &[u8]) -> (usize, bool) {
        let end = self.need.min(self.buf.len());
        let room = self.buf.get_mut(self.have..end).unwrap_or(&mut []);
        let taken = room.len().min(bytes.len());
        for (to, from) in room.iter_mut().zip(bytes) {
            *to = *from;
        }
        self.have = self.have.saturating_add(taken);
        (taken, self.have >= end)
    }

    fn advance(&mut self, bytes: &[u8]) -> Result<(usize, Next), ReadError> {
        match self.state {
            State::Failed(e) => Err(e),
            State::Text { left, len } => {
                let take = u32::try_from(bytes.len()).unwrap_or(u32::MAX).min(left);
                let left = left.saturating_sub(take);
                let taken = usize::try_from(take).unwrap_or(bytes.len());
                if left == 0 {
                    return Ok((taken, Next::Said(FromGuest::Text { len })));
                }
                self.state = State::Text { left, len };
                Ok((taken, Next::Wait))
            }
            State::Kind => {
                let Some(kind) = bytes.first() else {
                    return Ok((0, Next::Wait));
                };
                let (kind, need) = match kind {
                    0 => (Kind::Format, 19),
                    2 => (Kind::Encodings, 3),
                    3 => (Kind::Request, 9),
                    4 => (Kind::Key, 7),
                    5 => (Kind::Pointer, 5),
                    6 => (Kind::Text, 7),
                    other => return Err(ReadError::Unknown(*other)),
                };
                self.expect(State::Fixed(kind), need);
                Ok((1, Next::More))
            }
            State::Fixed(kind) => {
                let (taken, all) = self.fill(bytes);
                if !all {
                    return Ok((taken, Next::Wait));
                }
                Ok((taken, self.fixed(kind)?))
            }
            State::Encodings { left, mut wants } => {
                let (taken, all) = self.fill(bytes);
                if !all {
                    return Ok((taken, Next::Wait));
                }
                wants.add(i32::from_be_bytes(self.four(0)));
                let left = left.saturating_sub(1);
                if left == 0 {
                    return Ok((taken, Next::Said(FromGuest::Encodings(wants))));
                }
                self.expect(State::Encodings { left, wants }, 4);
                Ok((taken, Next::More))
            }
        }
    }

    fn two(&self, at: usize) -> u16 {
        let b = |i: usize| self.buf.get(at.saturating_add(i)).copied().unwrap_or(0);
        u16::from_be_bytes([b(0), b(1)])
    }

    fn four(&self, at: usize) -> [u8; 4] {
        std::array::from_fn(|i| self.buf.get(at.saturating_add(i)).copied().unwrap_or(0))
    }

    /// A message whose bytes after the first are all in `buf`.
    fn fixed(&mut self, kind: Kind) -> Result<Next, ReadError> {
        Ok(Next::Said(match kind {
            Kind::Format => {
                let bytes: [u8; 16] = std::array::from_fn(|i| {
                    self.buf.get(i.saturating_add(3)).copied().unwrap_or(0)
                });
                let format =
                    Format::new(&PixelFormat::decode(&bytes)).map_err(ReadError::Format)?;
                FromGuest::Format(Box::new(format))
            }
            Kind::Encodings => {
                let left = self.two(1);
                if left > MAX_ENCODINGS {
                    return Err(ReadError::TooManyEncodings(left));
                }
                let wants = Wants::default();
                if left > 0 {
                    self.expect(State::Encodings { left, wants }, 4);
                    return Ok(Next::More);
                }
                FromGuest::Encodings(wants)
            }
            Kind::Request => FromGuest::Request(Request {
                whole: self.buf[0] == 0,
                area: Rect::new(self.two(1), self.two(3), self.two(5), self.two(7)),
            }),
            Kind::Key => FromGuest::Key {
                down: self.buf[0] != 0,
                sym: u32::from_be_bytes(self.four(3)),
            },
            Kind::Pointer => FromGuest::Pointer {
                buttons: self.buf[0],
                x: self.two(1),
                y: self.two(3),
            },
            Kind::Text => {
                let len = u32::from_be_bytes(self.four(3));
                if len > MAX_TEXT {
                    return Err(ReadError::TextTooLong(len));
                }
                if len > 0 {
                    self.expect(State::Text { left: len, len }, 0);
                    return Ok(Next::More);
                }
                FromGuest::Text { len }
            }
        }))
    }
}

enum Next {
    /// All bytes are taken.
    Wait,
    More,
    Said(FromGuest),
}
