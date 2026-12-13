//! Server-to-client messages after the handshake (rfbproto.rst "Server to Client Messages", "Encodings"), decoded
//! sans-IO into a caller-owned canvas.
//!
//! The client asked for 32 bpp little-endian true colour ([`PixelFormat::BGRX32`](crate::PixelFormat::BGRX32)), so a
//! wire pixel is B, G, R, X and a ZRLE compressed pixel is B, G, R. The canvas is BGRA with alpha 255.
//!
//! Everything a server says is checked before it is used: every rectangle lies inside the desktop, sub-rectangles
//! inside their rectangle or tile, palette indices inside the palette, run lengths inside the tile; only requested
//! encodings are accepted; inflated ZRLE data never exceeds what the rectangle's tiles need; and the pixels one
//! update may write are capped (a few bytes of RRE or Hextile can each fill a whole rectangle). Raw rectangles stream
//! straight into the canvas, so no message is ever buffered whole. All buffers are made by [`Decoder::new`] and, for
//! clipboard text, by the caller's [`CutBuffer::new`]: decoding allocates nothing.
//!
//! With the extended clipboard asked for (rfbproto.rst "Extended Clipboard Pseudo-encoding",
//! `docs/protocols/rfb-extended-clipboard.md`), ServerCutText with a negative length carries flags: the server's caps,
//! a request, a notify or a provide. The outer length alone frames each message, and every byte of it is read or
//! drained. A provide's text is inflated from a fresh zlib stream per message straight into the caller's buffer, which
//! is the decompressor's whole window (it cannot refer back past the start of this message's data) and ends at the
//! declared size, so not one byte more is inflated; the size is checked against what the stream yields. Whatever
//! follows the text in the stream (other formats, the NUL, the checksum) is drained without being inflated.

use crate::messages::{encoding, ext_clipboard as ext};
use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};
use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZError, MZFlush, MZStatus};
use zeroize::Zeroize;

/// The largest ServerCutText accepted, and the largest ClientCutText written (rfbproto.rst "ServerCutText",
/// "ClientCutText": the length is a U32, so the cap is ours). A longer server text ends the session. Also the largest
/// text an extended provide may declare (in UTF-8 bytes); a larger one is drained and reported.
pub const MAX_CUT_TEXT: u32 = 1 << 20;
/// The largest extended clipboard message read at all (flags and data); a longer one ends the session.
pub const MAX_EXT_MESSAGE: u32 = 4 + (16 << 20);
/// The largest compressed provide that is inflated; a larger one is drained without inflating and reported.
pub const MAX_EXT_COMPRESSED: u32 = 1 << 20;
/// Pixels one FramebufferUpdate may write (backgrounds, sub-rectangles, copies), as a multiple of the desktop's area.
pub const WORK_FACTOR: u64 = 16;
/// Rectangle area one FramebufferUpdate may cover, as a multiple of the desktop's area (ADR-0014 point 10). The rect
/// count itself is at most 65535 (a u16, also with LastRect).
pub const AREA_FACTOR: u64 = 4;

/// Fixed pieces (headers, one Hextile tile: at most 1 + 4 + 4 + 1 + 255 * 6 bytes, a raw tile 16 * 16 * 4).
const BUF: usize = 2048;
/// Inflated ZRLE data waiting to be parsed. One 64x64 tile needs at most 1 + 64 * 64 * 4 bytes (plain RLE of runs
/// of one); twice that always holds a whole tile plus what inflate wrote after it.
const ZBUF: usize = 32 * 1024;
const TILE: u16 = 64;
const HEX: u16 = 16;

/// A rectangle of the desktop, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

impl Rect {
    fn area(self) -> u64 {
        u64::from(self.width).saturating_mul(u64::from(self.height))
    }
    /// True when the rectangle lies inside `w` x `h`.
    fn inside(self, w: u16, h: u16) -> bool {
        u32::from(self.x).saturating_add(u32::from(self.width)) <= u32::from(w)
            && u32::from(self.y).saturating_add(u32::from(self.height)) <= u32::from(h)
    }
}

/// The pixels the decoder draws into: `width * height` BGRA pixels, rows top to bottom, no padding.
pub struct Canvas<'a> {
    width: u16,
    height: u16,
    pixels: &'a mut [u8],
}

impl<'a> Canvas<'a> {
    /// `None` unless `pixels` holds exactly `width * height * 4` bytes.
    pub fn new(width: u16, height: u16, pixels: &'a mut [u8]) -> Option<Canvas<'a>> {
        let len = usize::from(width)
            .checked_mul(usize::from(height))?
            .checked_mul(4)?;
        (pixels.len() == len).then_some(Canvas {
            width,
            height,
            pixels,
        })
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    /// The bytes of `w` pixels at (`x`, `y`), checked against the canvas.
    fn row(&mut self, x: u16, y: u16, w: u16) -> Result<&mut [u8], DecodeError> {
        let start = usize::from(y)
            .checked_mul(usize::from(self.width))
            .and_then(|p| p.checked_add(usize::from(x)))
            .and_then(|p| p.checked_mul(4))
            .ok_or(DecodeError::Internal)?;
        let end = usize::from(w)
            .checked_mul(4)
            .and_then(|n| start.checked_add(n))
            .ok_or(DecodeError::Internal)?;
        self.pixels.get_mut(start..end).ok_or(DecodeError::Internal)
    }

    fn fill(&mut self, r: Rect, px: [u8; 3]) -> Result<(), DecodeError> {
        let bgra = [px[0], px[1], px[2], 255];
        for y in rows(r) {
            let (chunks, _) = self.row(r.x, y, r.width)?.as_chunks_mut::<4>();
            chunks.fill(bgra);
        }
        Ok(())
    }

    /// Moves `r`'s size of pixels from (`sx`, `sy`) to `r` (overlap allowed, as memmove).
    fn copy(&mut self, sx: u16, sy: u16, r: Rect) -> Result<(), DecodeError> {
        let stride = usize::from(self.width)
            .checked_mul(4)
            .ok_or(DecodeError::Internal)?;
        let len = usize::from(r.width)
            .checked_mul(4)
            .ok_or(DecodeError::Internal)?;
        let at = |x: u16, y: u16| {
            usize::from(y)
                .checked_mul(stride)
                .and_then(|p| usize::from(x).checked_mul(4).and_then(|q| p.checked_add(q)))
                .ok_or(DecodeError::Internal)
        };
        let mut one = |i: u16| -> Result<(), DecodeError> {
            let src = at(sx, sy.checked_add(i).ok_or(DecodeError::Internal)?)?;
            let dst = at(r.x, r.y.checked_add(i).ok_or(DecodeError::Internal)?)?;
            let src_end = src.checked_add(len).ok_or(DecodeError::Internal)?;
            let dst_end = dst.checked_add(len).ok_or(DecodeError::Internal)?;
            if src_end > self.pixels.len() || dst_end > self.pixels.len() {
                return Err(DecodeError::Internal);
            }
            self.pixels.copy_within(src..src_end, dst);
            Ok(())
        };
        // Rows in the order that never reads a row already overwritten.
        if r.y > sy {
            for i in (0..r.height).rev() {
                one(i)?;
            }
        } else {
            for i in 0..r.height {
                one(i)?;
            }
        }
        Ok(())
    }
}

fn rows(r: Rect) -> impl Iterator<Item = u16> {
    (0..r.height).filter_map(move |i| r.y.checked_add(i))
}

/// Where ServerCutText goes when the clipboard is on: made once by the caller (at connect, and only when the
/// clipboard is on), [`MAX_CUT_TEXT`] bytes of capacity (and 4 for a provide's size field), never grown. Wiped before
/// each new text and on drop (the remote's clipboard may hold a password). It also holds the extended clipboard's
/// decompressor, reset with it.
pub struct CutBuffer {
    /// Classic text; or a provide's inflated size field, then its text.
    bytes: Vec<u8>,
    /// Where the text starts in `bytes`.
    start: usize,
    inflater: Box<DecompressorOxide>,
}

impl Default for CutBuffer {
    fn default() -> Self {
        CutBuffer::new()
    }
}

impl CutBuffer {
    pub fn new() -> CutBuffer {
        CutBuffer {
            bytes: Vec::with_capacity(MAX_CUT_TEXT as usize + 4),
            start: 0,
            inflater: Box::default(),
        }
    }

    /// The last text, as the server sent it, complete once [`Event::CutText`] says `kept` (one Latin-1 character per
    /// byte, rfbproto.rst "ServerCutText") or [`Event::ClipProvide`] says [`Provided::Text`] (UTF-8 with CR LF line
    /// ends, the declared size of bytes: a server that counts the NUL in the size leaves it at the end).
    pub fn text(&self) -> &[u8] {
        self.bytes.get(self.start..).unwrap_or(&[])
    }

    /// Wipes the text (the whole capacity) and resets the decompressor.
    pub fn wipe(&mut self) {
        self.bytes.zeroize();
        self.start = 0;
        *self.inflater = DecompressorOxide::new();
    }

    /// Appends without ever growing: `false` (nothing appended) when it would not fit.
    fn append(&mut self, b: &[u8]) -> bool {
        let fits = self
            .bytes
            .len()
            .checked_add(b.len())
            .is_some_and(|n| n <= self.bytes.capacity());
        if fits {
            self.bytes.extend_from_slice(b);
        }
        fits
    }
}

impl Drop for CutBuffer {
    fn drop(&mut self) {
        self.wipe();
    }
}

impl std::fmt::Debug for CutBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CutBuffer({} bytes)", self.text().len())
    }
}

/// What the caller learns from [`Decoder::feed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// These pixels changed.
    Damage(Rect),
    /// The FramebufferUpdate is complete: time for the next FramebufferUpdateRequest.
    UpdateEnd,
    /// The desktop has a new size. The next [`Decoder::feed`] must get a canvas of that size (its contents are
    /// undefined until the server repaints; the caller asks for a full update).
    Resize { width: u16, height: u16 },
    /// The server rang the bell.
    Bell,
    /// The server sent clipboard text of this many bytes (ServerCutText). `kept`: all of it is in the caller's
    /// [`CutBuffer`] ([`Decoder::feed_cut`] got one for every byte of it); otherwise it was read and dropped.
    CutText { len: u32, kept: bool },
    /// Extended clipboard: the server's first caps (later ones are read and ignored). `flags`: its formats and
    /// actions; `text_max`: the largest text it takes unasked (0 without the text format).
    ClipCaps { flags: u32, text_max: u32 },
    /// Extended clipboard: the server asks for the client's clipboard; `text` when the text format is among those
    /// asked.
    ClipRequest { text: bool },
    /// Extended clipboard: the server's clipboard changed; `text` when it holds text.
    ClipNotify { text: bool },
    /// Extended clipboard: the server sent clipboard data (asked or not).
    ClipProvide(Provided),
}

/// What an extended provide carried for this client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provided {
    /// Text of `len` bytes, now in the caller's [`CutBuffer`].
    Text { len: u32 },
    /// No text: other formats only, a size of 0, or no buffer to put it in. Nothing was inflated.
    NoText,
    /// More than [`MAX_EXT_COMPRESSED`] compressed bytes, or a declared size over [`MAX_CUT_TEXT`]: drained.
    TooLarge,
}

/// The result of one [`Decoder::feed`]: bytes taken and at most one event. Without an event every byte was taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fed {
    pub consumed: usize,
    pub event: Option<Event>,
}

/// Why the connection must end. After one, every call returns it again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// A server message type this client never enabled.
    UnknownMessage(u8),
    CutTextTooLong(u32),
    /// An encoding the client did not ask for.
    UnrequestedEncoding(i32),
    /// A rectangle (or CopyRect source) outside the desktop.
    OutOfBounds(Rect),
    /// A RRE or Hextile sub-rectangle outside its rectangle or tile.
    SubrectOutOfBounds,
    /// A Hextile tile that needs a background or foreground colour none of the earlier tiles set.
    HextileNoColour,
    ZrleSubencoding(u8),
    ZrlePaletteIndex,
    ZrleRunTooLong,
    /// Inflated data that cannot be a tile of this size.
    ZrleTileTooLarge,
    /// Inflated data left after the rectangle's last tile.
    ZrleTrailingData,
    /// The compressed data ended before the rectangle's last tile.
    ZrleTruncated,
    /// The zlib stream is corrupt or ended.
    Inflate,
    /// One update wrote more than [`WORK_FACTOR`] times the desktop's pixels.
    WorkBudget,
    /// One update's rectangles covered more than [`AREA_FACTOR`] times the desktop.
    AreaBudget,
    /// A FramebufferUpdate before the client asked for one ([`Decoder::requested_update`]).
    UpdateBeforeRequest,
    DesktopTooLarge {
        width: u16,
        height: u16,
    },
    DesktopEmpty,
    /// The canvas is not the decoder's size (after [`Event::Resize`], or a caller bug).
    CanvasMismatch,
    /// An extended clipboard message that cannot be read.
    ExtClipboard(ExtClipError),
    Internal,
}

/// Why an extended clipboard message ends the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExtClipError {
    /// The length is `i32::MIN`, or too short for the flags.
    Length,
    /// Caps with fewer size bytes than format bits.
    Caps,
    /// The zlib stream, or the message, ended before the declared size of text.
    Truncated,
    /// The zlib stream is corrupt (or asks for a preset dictionary).
    Inflate,
}

/// Size limits for DesktopSize: each side, and in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_width: u16,
    pub max_height: u16,
    pub max_pixels: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    MsgType,
    UpdateHeader,
    /// `left` rectangles still to come in this update (this one included).
    RectHeader {
        left: u16,
    },
    Raw {
        r: Rect,
        left: u16,
        x: u16,
        y: u16,
    },
    CopyRect {
        r: Rect,
        left: u16,
    },
    RreHeader {
        r: Rect,
        left: u16,
    },
    RreSub {
        r: Rect,
        left: u16,
        n: u32,
    },
    Hextile {
        r: Rect,
        left: u16,
        tx: u16,
        ty: u16,
        part: Hex,
    },
    ZrleLen {
        r: Rect,
        left: u16,
    },
    Zrle {
        r: Rect,
        left: u16,
        rest: u32,
        tx: u16,
        ty: u16,
    },
    /// A rectangle is done: report it, then go on.
    RectDone {
        r: Rect,
        left: u16,
    },
    CutHeader,
    ColourMapHeader,
    /// Bytes read and dropped (colour-map entries, the rest of an extended clipboard message), then `then`.
    Skip {
        rest: u32,
        then: Option<Event>,
    },
    /// Extended clipboard: the flags, then `rest` bytes.
    ExtFlags {
        rest: u32,
    },
    /// Extended clipboard caps: the sizes are in `buf`, then `rest` bytes.
    ExtCaps {
        flags: u32,
        rest: u32,
    },
    /// A provide's size field: `have` of its 4 bytes inflated, `rest` compressed bytes left.
    ExtSize {
        rest: u32,
        have: u8,
    },
    /// A provide's text: `have` of `size` bytes inflated, `rest` compressed bytes left.
    ExtText {
        rest: u32,
        size: u32,
        have: u32,
    },
    /// ServerCutText bytes: `rest` of `len` still to come; `keep` while each piece went into the caller's buffer.
    Cut {
        rest: u32,
        len: u32,
        keep: bool,
    },
    Failed(DecodeError),
}

/// Where a Hextile tile is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hex {
    Sub,
    Raw,
    Head { sub: u8 },
    Subrects { sub: u8, n: u8 },
}

const HEX_RAW: u8 = 1;
const HEX_BG: u8 = 2;
const HEX_FG: u8 = 4;
const HEX_ANY: u8 = 8;
const HEX_COLOURED: u8 = 16;

pub struct Decoder {
    state: State,
    width: u16,
    height: u16,
    limits: Limits,
    requested: [i32; crate::messages::MAX_ENCODINGS],
    requested_len: usize,
    buf: Box<[u8; BUF]>,
    have: usize,
    need: usize,
    /// Hextile colours, kept from tile to tile within a rectangle.
    bg: Option<[u8; 3]>,
    fg: Option<[u8; 3]>,
    /// Pixels written and rectangle area covered in this update, and their caps.
    work: u64,
    budget: u64,
    area: u64,
    area_budget: u64,
    /// The client has sent a FramebufferUpdateRequest.
    asked: bool,
    zlib: Box<InflateState>,
    zbuf: Box<[u8; ZBUF]>,
    zstart: usize,
    zend: usize,
    /// One decoded ZRLE tile (BGRA), blitted only when complete.
    tile: Box<[u8; TILE as usize * TILE as usize * 4]>,
    pending: Option<Event>,
    /// The server's extended clipboard caps came (the first one counts).
    caps_seen: bool,
}

enum Progress {
    /// State changed or bytes were taken: go on.
    More,
    /// Out of bytes.
    Wait,
    Event(Event),
}

impl Decoder {
    /// A decoder for a desktop of `width` x `height` (from ServerInit, already checked) that asked for `encodings`
    /// (at most [`crate::messages::MAX_ENCODINGS`]; Raw is always accepted).
    pub fn new(width: u16, height: u16, limits: Limits, encodings: &[i32]) -> Option<Decoder> {
        if encodings.len() > crate::messages::MAX_ENCODINGS {
            return None;
        }
        let mut requested = [encoding::RAW; crate::messages::MAX_ENCODINGS];
        for (slot, e) in requested.iter_mut().zip(encodings) {
            *slot = *e;
        }
        Some(Decoder {
            state: State::MsgType,
            width,
            height,
            limits,
            requested,
            requested_len: encodings.len(),
            buf: Box::new([0; BUF]),
            have: 0,
            need: 1,
            bg: None,
            fg: None,
            work: 0,
            budget: budget(width, height, WORK_FACTOR),
            area: 0,
            area_budget: budget(width, height, AREA_FACTOR),
            asked: false,
            zlib: InflateState::new_boxed(DataFormat::Zlib),
            zbuf: Box::new([0; ZBUF]),
            zstart: 0,
            zend: 0,
            tile: Box::new([0; TILE as usize * TILE as usize * 4]),
            pending: None,
            caps_seen: false,
        })
    }

    /// The engine wrote a FramebufferUpdateRequest. Until the first one, an update from the server is an error.
    pub fn requested_update(&mut self) {
        self.asked = true;
    }

    /// The desktop size the next canvas must have.
    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// Takes server bytes, draws into `canvas` and stops at the first event. Call again with the rest (and with an
    /// empty slice after an event: one may be pending) until it returns no event. Clipboard text is read and dropped
    /// (the clipboard is off).
    pub fn feed(&mut self, data: &[u8], canvas: &mut Canvas<'_>) -> Result<Fed, DecodeError> {
        self.feed_cut(data, canvas, None)
    }

    /// [`Decoder::feed`] with the clipboard on: ServerCutText goes into `cut` (wiped first), and
    /// [`Event::CutText`] says `kept` when every byte of it did. A caller must pass the same buffer for every feed of
    /// a message: one that stops passing it in the middle of a provide gets `Provided::NoText` with the partial text
    /// left in the buffer (wipe it).
    pub fn feed_cut(
        &mut self,
        data: &[u8],
        canvas: &mut Canvas<'_>,
        mut cut: Option<&mut CutBuffer>,
    ) -> Result<Fed, DecodeError> {
        if let State::Failed(e) = self.state {
            return Err(e);
        }
        if canvas.width != self.width || canvas.height != self.height {
            return Err(self.fail(DecodeError::CanvasMismatch));
        }
        if let Some(event) = self.pending.take() {
            return Ok(Fed {
                consumed: 0,
                event: Some(event),
            });
        }
        let mut c = 0usize;
        loop {
            match self.advance(data, &mut c, canvas, cut.as_deref_mut()) {
                Ok(Progress::More) => {}
                Ok(Progress::Wait) => {
                    return Ok(Fed {
                        consumed: c,
                        event: None,
                    });
                }
                Ok(Progress::Event(e)) => {
                    return Ok(Fed {
                        consumed: c,
                        event: Some(e),
                    });
                }
                Err(e) => return Err(self.fail(e)),
            }
        }
    }

    fn fail(&mut self, e: DecodeError) -> DecodeError {
        self.state = State::Failed(e);
        e
    }

    fn expect(&mut self, state: State, need: usize) {
        self.state = state;
        self.need = need;
        self.have = 0;
    }

    /// Copies bytes into `buf` until `need` are there.
    fn fill(&mut self, data: &[u8], c: &mut usize) -> Result<bool, DecodeError> {
        let room = self.need.saturating_sub(self.have);
        let avail = data.len().saturating_sub(*c);
        let take = room.min(avail);
        let end = self.have.checked_add(take).ok_or(DecodeError::Internal)?;
        let to = c.checked_add(take).ok_or(DecodeError::Internal)?;
        match (self.buf.get_mut(self.have..end), data.get(*c..to)) {
            (Some(dst), Some(src)) => dst.copy_from_slice(src),
            _ => return Err(DecodeError::Internal),
        }
        self.have = end;
        *c = to;
        Ok(self.have >= self.need)
    }

    fn msg(&self) -> &[u8] {
        self.buf.get(..self.need).unwrap_or(&[])
    }

    fn spend(&mut self, pixels: u64) -> Result<(), DecodeError> {
        self.work = self.work.saturating_add(pixels);
        if self.work > self.budget {
            return Err(DecodeError::WorkBudget);
        }
        Ok(())
    }

    fn requested(&self, e: i32) -> bool {
        e == encoding::RAW
            || self
                .requested
                .get(..self.requested_len)
                .is_some_and(|l| l.contains(&e))
    }

    /// The next rectangle header, or the end of the update.
    fn next_rect(&mut self, left: u16) -> Progress {
        match left.checked_sub(1) {
            Some(0) | None => {
                self.expect(State::MsgType, 1);
                Progress::Event(Event::UpdateEnd)
            }
            Some(n) => {
                self.expect(State::RectHeader { left: n }, 12);
                Progress::More
            }
        }
    }

    fn advance(
        &mut self,
        data: &[u8],
        c: &mut usize,
        canvas: &mut Canvas<'_>,
        cut: Option<&mut CutBuffer>,
    ) -> Result<Progress, DecodeError> {
        match self.state {
            State::Failed(e) => Err(e),
            State::RectDone { r, left } => {
                let next = self.next_rect(left);
                if let Progress::Event(e) = next {
                    self.pending = Some(e);
                }
                Ok(Progress::Event(Event::Damage(r)))
            }
            State::Raw { r, left, x, y } => self.raw(data, c, canvas, r, left, x, y),
            State::Zrle {
                r,
                left,
                rest,
                tx,
                ty,
            } => self.zrle(data, c, canvas, r, left, rest, tx, ty),
            State::Skip { rest, then } => {
                let (_, rest) = take(data, c, rest)?;
                if rest == 0 {
                    self.expect(State::MsgType, 1);
                    return Ok(then.map_or(Progress::More, Progress::Event));
                }
                self.state = State::Skip { rest, then };
                Ok(Progress::Wait)
            }
            State::ExtSize { rest, have } => self.ext_size(data, c, cut, rest, have),
            State::ExtText { rest, size, have } => self.ext_text(data, c, cut, rest, size, have),
            State::Cut { rest, len, keep } => {
                let (piece, rest) = take(data, c, rest)?;
                // Kept only while every piece reached the buffer (a caller that stops passing it gets `kept: false`).
                let keep = keep && cut.is_some_and(|b| b.append(piece));
                if rest == 0 {
                    self.expect(State::MsgType, 1);
                    return Ok(Progress::Event(Event::CutText { len, kept: keep }));
                }
                self.state = State::Cut { rest, len, keep };
                Ok(Progress::Wait)
            }
            _ => {
                if !self.fill(data, c)? {
                    return Ok(Progress::Wait);
                }
                self.parsed(canvas, cut)
            }
        }
    }

    /// A fixed-size piece is in `buf`.
    fn parsed(
        &mut self,
        canvas: &mut Canvas<'_>,
        cut: Option<&mut CutBuffer>,
    ) -> Result<Progress, DecodeError> {
        let m = self.msg();
        match self.state {
            State::MsgType => match m.first().copied().unwrap_or(0) {
                0 if !self.asked => Err(DecodeError::UpdateBeforeRequest),
                0 => {
                    self.expect(State::UpdateHeader, 3);
                    Ok(Progress::More)
                }
                // The client set true colour, so entries don't matter; dropped (at most 65535 * 6 bytes).
                1 => {
                    self.expect(State::ColourMapHeader, 5);
                    Ok(Progress::More)
                }
                2 => {
                    self.expect(State::MsgType, 1);
                    Ok(Progress::Event(Event::Bell))
                }
                3 => {
                    self.expect(State::CutHeader, 7);
                    Ok(Progress::More)
                }
                t => Err(DecodeError::UnknownMessage(t)),
            },
            State::UpdateHeader => {
                let n = be16(m, 1);
                self.work = 0;
                self.area = 0;
                if n == 0 {
                    self.expect(State::MsgType, 1);
                    return Ok(Progress::Event(Event::UpdateEnd));
                }
                self.expect(State::RectHeader { left: n }, 12);
                Ok(Progress::More)
            }
            State::CutHeader => {
                let len = be32(m, 3);
                // Negative as an S32: extended, when it was asked for (rfbproto.rst "Extended Clipboard
                // Pseudo-encoding"); otherwise far over the cap.
                if len > i32::MAX as u32 && self.requested(encoding::EXTENDED_CLIPBOARD) {
                    return self.ext_header(len);
                }
                if len > MAX_CUT_TEXT {
                    return Err(DecodeError::CutTextTooLong(len));
                }
                let keep = match cut {
                    Some(b) => {
                        b.wipe();
                        true
                    }
                    None => false,
                };
                if len == 0 {
                    self.expect(State::MsgType, 1);
                    return Ok(Progress::Event(Event::CutText { len, kept: keep }));
                }
                self.state = State::Cut {
                    rest: len,
                    len,
                    keep,
                };
                Ok(Progress::More)
            }
            State::ColourMapHeader => {
                let n = u32::from(be16(m, 3)).saturating_mul(6);
                Ok(self.drain(n, None))
            }
            State::ExtFlags { rest } => {
                let flags = be32(m, 0);
                self.ext_flags(flags, rest, cut)
            }
            State::ExtCaps { flags, rest } => {
                // One size per format bit, in ascending bit order: text (bit 0) comes first.
                let text_max = if flags & ext::TEXT != 0 {
                    be32(m, 0)
                } else {
                    0
                };
                Ok(self.caps(flags, text_max, rest))
            }
            State::RectHeader { left } => self.rect_header(left),
            State::CopyRect { r, left } => {
                let (sx, sy) = (be16(m, 0), be16(m, 2));
                let src = Rect { x: sx, y: sy, ..r };
                if !src.inside(self.width, self.height) {
                    return Err(DecodeError::OutOfBounds(src));
                }
                self.spend(r.area())?;
                canvas.copy(sx, sy, r)?;
                self.state = State::RectDone { r, left };
                Ok(Progress::More)
            }
            State::RreHeader { r, left } => {
                let n = be32(m, 0);
                let bg = pixel(m, 4);
                self.spend(r.area())?;
                canvas.fill(r, bg)?;
                if n == 0 {
                    self.state = State::RectDone { r, left };
                } else {
                    self.expect(State::RreSub { r, left, n }, 12);
                }
                Ok(Progress::More)
            }
            State::RreSub { r, left, n } => {
                let px = pixel(m, 0);
                let s = Rect {
                    x: be16(m, 4),
                    y: be16(m, 6),
                    width: be16(m, 8),
                    height: be16(m, 10),
                };
                if !s.inside(r.width, r.height) {
                    return Err(DecodeError::SubrectOutOfBounds);
                }
                let abs = Rect {
                    x: r.x.saturating_add(s.x),
                    y: r.y.saturating_add(s.y),
                    ..s
                };
                self.spend(s.area())?;
                canvas.fill(abs, px)?;
                match n.checked_sub(1) {
                    Some(0) | None => self.state = State::RectDone { r, left },
                    Some(n) => self.expect(State::RreSub { r, left, n }, 12),
                }
                Ok(Progress::More)
            }
            State::Hextile {
                r,
                left,
                tx,
                ty,
                part,
            } => self.hextile(canvas, r, left, tx, ty, part),
            State::ZrleLen { r, left } => {
                let rest = be32(m, 0);
                self.zstart = 0;
                self.zend = 0;
                self.state = State::Zrle {
                    r,
                    left,
                    rest,
                    tx: 0,
                    ty: 0,
                };
                Ok(Progress::More)
            }
            _ => Err(DecodeError::Internal),
        }
    }

    /// Drops `rest` bytes, then reports `then`.
    fn drain(&mut self, rest: u32, then: Option<Event>) -> Progress {
        if rest == 0 {
            self.expect(State::MsgType, 1);
            return then.map_or(Progress::More, Progress::Event);
        }
        self.state = State::Skip { rest, then };
        Progress::More
    }

    /// An extended clipboard message's length (negative as an S32): its absolute value counts the flags and
    /// everything after them. `i32::MIN` has no absolute value and ends the session before any arithmetic.
    fn ext_header(&mut self, len: u32) -> Result<Progress, DecodeError> {
        let signed = i32::from_be_bytes(len.to_be_bytes());
        let n = signed
            .checked_neg()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(DecodeError::ExtClipboard(ExtClipError::Length))?;
        let rest = n
            .checked_sub(4)
            .ok_or(DecodeError::ExtClipboard(ExtClipError::Length))?;
        if n > MAX_EXT_MESSAGE {
            return Err(DecodeError::CutTextTooLong(n));
        }
        self.expect(State::ExtFlags { rest }, 4);
        Ok(Progress::More)
    }

    /// The flags of an extended clipboard message (rfbproto.rst "Extended Clipboard Pseudo-encoding"): caps when the
    /// caps bit is set, else exactly one of request, notify and provide. Anything else (peek, no action, several,
    /// reserved bits) is drained without an event: a future action must not end the session.
    fn ext_flags(
        &mut self,
        flags: u32,
        rest: u32,
        cut: Option<&mut CutBuffer>,
    ) -> Result<Progress, DecodeError> {
        let text = flags & ext::TEXT != 0;
        if flags & ext::CAPS != 0 {
            let need = (flags & ext::FORMATS).count_ones().saturating_mul(4);
            let left = rest
                .checked_sub(need)
                .ok_or(DecodeError::ExtClipboard(ExtClipError::Caps))?;
            if need == 0 {
                return Ok(self.caps(flags, 0, left));
            }
            self.expect(
                State::ExtCaps { flags, rest: left },
                usize::try_from(need).map_err(|_| DecodeError::Internal)?,
            );
            return Ok(Progress::More);
        }
        Ok(match flags & ext::ACTIONS {
            ext::REQUEST => self.drain(rest, Some(Event::ClipRequest { text })),
            ext::NOTIFY => self.drain(rest, Some(Event::ClipNotify { text })),
            ext::PROVIDE => match cut {
                Some(b) => {
                    // The buffer holds the latest server clipboard, so whatever this provide brings replaces it. A
                    // fresh stream per message.
                    b.wipe();
                    if !text {
                        self.drain(rest, Some(Event::ClipProvide(Provided::NoText)))
                    } else if rest > MAX_EXT_COMPRESSED {
                        self.drain(rest, Some(Event::ClipProvide(Provided::TooLarge)))
                    } else {
                        b.bytes.resize(4, 0);
                        self.state = State::ExtSize { rest, have: 0 };
                        Progress::More
                    }
                }
                None => self.drain(rest, Some(Event::ClipProvide(Provided::NoText))),
            },
            _ => self.drain(rest, None),
        })
    }

    /// Caps read: the first of a connection is reported (once the message is drained), later ones are not.
    fn caps(&mut self, flags: u32, text_max: u32, rest: u32) -> Progress {
        let first = !std::mem::replace(&mut self.caps_seen, true);
        self.drain(rest, first.then_some(Event::ClipCaps { flags, text_max }))
    }

    /// A provide's size field: the first 4 bytes of the buffer.
    fn ext_size(
        &mut self,
        data: &[u8],
        c: &mut usize,
        cut: Option<&mut CutBuffer>,
        mut rest: u32,
        have: u8,
    ) -> Result<Progress, DecodeError> {
        let Some(b) = cut else {
            // The caller stopped passing its buffer: nothing can be kept.
            return Ok(self.drain(rest, Some(Event::ClipProvide(Provided::NoText))));
        };
        let out = b.bytes.get_mut(..4).ok_or(DecodeError::Internal)?;
        match ext_inflate(&mut b.inflater, data, c, &mut rest, out, usize::from(have))? {
            Inflated::Wait(at) => {
                let have = u8::try_from(at).map_err(|_| DecodeError::Internal)?;
                self.state = State::ExtSize { rest, have };
                Ok(Progress::Wait)
            }
            Inflated::Full => {
                let size = be32(&b.bytes, 0);
                if size == 0 || size > MAX_CUT_TEXT {
                    b.wipe();
                    let what = if size == 0 {
                        Provided::NoText
                    } else {
                        Provided::TooLarge
                    };
                    return Ok(self.drain(rest, Some(Event::ClipProvide(what))));
                }
                // Inside the capacity made at `new`: no allocation.
                let end = usize::try_from(size)
                    .ok()
                    .and_then(|n| n.checked_add(4))
                    .ok_or(DecodeError::Internal)?;
                b.bytes.resize(end, 0);
                b.start = 4;
                self.state = State::ExtText {
                    rest,
                    size,
                    have: 0,
                };
                Ok(Progress::More)
            }
        }
    }

    /// A provide's text: exactly its declared size, then the rest of the message is drained without inflating.
    fn ext_text(
        &mut self,
        data: &[u8],
        c: &mut usize,
        cut: Option<&mut CutBuffer>,
        mut rest: u32,
        size: u32,
        have: u32,
    ) -> Result<Progress, DecodeError> {
        let Some(b) = cut else {
            return Ok(self.drain(rest, Some(Event::ClipProvide(Provided::NoText))));
        };
        let at = usize::try_from(have)
            .ok()
            .and_then(|h| h.checked_add(4))
            .ok_or(DecodeError::Internal)?;
        match ext_inflate(&mut b.inflater, data, c, &mut rest, &mut b.bytes, at)? {
            Inflated::Wait(at) => {
                let have = at
                    .checked_sub(4)
                    .and_then(|h| u32::try_from(h).ok())
                    .ok_or(DecodeError::Internal)?;
                self.state = State::ExtText { rest, size, have };
                Ok(Progress::Wait)
            }
            Inflated::Full => {
                Ok(self.drain(rest, Some(Event::ClipProvide(Provided::Text { len: size }))))
            }
        }
    }

    fn rect_header(&mut self, left: u16) -> Result<Progress, DecodeError> {
        let m = self.msg();
        let r = Rect {
            x: be16(m, 0),
            y: be16(m, 2),
            width: be16(m, 4),
            height: be16(m, 6),
        };
        let enc = i32::from_be_bytes(be32(m, 8).to_be_bytes());
        if !self.requested(enc) {
            return Err(DecodeError::UnrequestedEncoding(enc));
        }
        match enc {
            encoding::DESKTOP_SIZE => {
                if r.width == 0 || r.height == 0 {
                    return Err(DecodeError::DesktopEmpty);
                }
                let pixels = u32::from(r.width).checked_mul(u32::from(r.height));
                if r.width > self.limits.max_width
                    || r.height > self.limits.max_height
                    || pixels.is_none_or(|p| p > self.limits.max_pixels)
                {
                    return Err(DecodeError::DesktopTooLarge {
                        width: r.width,
                        height: r.height,
                    });
                }
                self.width = r.width;
                self.height = r.height;
                self.budget = budget(r.width, r.height, WORK_FACTOR);
                self.area_budget = budget(r.width, r.height, AREA_FACTOR);
                if let Progress::Event(e) = self.next_rect(left) {
                    self.pending = Some(e);
                }
                return Ok(Progress::Event(Event::Resize {
                    width: r.width,
                    height: r.height,
                }));
            }
            encoding::LAST_RECT => {
                self.expect(State::MsgType, 1);
                return Ok(Progress::Event(Event::UpdateEnd));
            }
            _ => {}
        }
        if !r.inside(self.width, self.height) {
            return Err(DecodeError::OutOfBounds(r));
        }
        self.area = self.area.saturating_add(r.area());
        if self.area > self.area_budget {
            return Err(DecodeError::AreaBudget);
        }
        if r.width == 0 || r.height == 0 {
            // Nothing to draw; some encodings still carry a body for an empty rectangle.
            match enc {
                encoding::RAW | encoding::HEXTILE => return Ok(self.next_rect(left)),
                _ => {}
            }
        }
        match enc {
            encoding::RAW => {
                self.spend(r.area())?;
                // `buf` holds the rectangle header; a pixel split across reads starts empty.
                self.have = 0;
                self.state = State::Raw {
                    r,
                    left,
                    x: 0,
                    y: 0,
                };
            }
            encoding::COPY_RECT => self.expect(State::CopyRect { r, left }, 4),
            encoding::RRE => self.expect(State::RreHeader { r, left }, 8),
            encoding::HEXTILE => {
                self.bg = None;
                self.fg = None;
                self.expect(
                    State::Hextile {
                        r,
                        left,
                        tx: 0,
                        ty: 0,
                        part: Hex::Sub,
                    },
                    1,
                );
            }
            encoding::ZRLE => self.expect(State::ZrleLen { r, left }, 4),
            other => return Err(DecodeError::UnrequestedEncoding(other)),
        }
        Ok(Progress::More)
    }

    /// Raw: streams whole pixels into the canvas, a pixel split across reads waits in `buf`.
    #[allow(clippy::too_many_arguments)]
    fn raw(
        &mut self,
        data: &[u8],
        c: &mut usize,
        canvas: &mut Canvas<'_>,
        r: Rect,
        left: u16,
        mut x: u16,
        mut y: u16,
    ) -> Result<Progress, DecodeError> {
        loop {
            if y >= r.height {
                self.state = State::RectDone { r, left };
                return Ok(Progress::More);
            }
            // A pixel split over two reads.
            if self.have > 0 || data.len().saturating_sub(*c) < 4 {
                self.need = 4;
                if !self.fill(data, c)? {
                    self.state = State::Raw { r, left, x, y };
                    return Ok(Progress::Wait);
                }
                let px = pixel(self.msg(), 0);
                self.have = 0;
                let dst = canvas.row(r.x.saturating_add(x), r.y.saturating_add(y), 1)?;
                dst.copy_from_slice(&[px[0], px[1], px[2], 255]);
                (x, y) = step(x, y, 1, r.width);
                continue;
            }
            let avail = data.len().saturating_sub(*c).checked_div(4).unwrap_or(0);
            let run = u16::try_from(avail)
                .unwrap_or(u16::MAX)
                .min(r.width.saturating_sub(x));
            let bytes = usize::from(run)
                .checked_mul(4)
                .ok_or(DecodeError::Internal)?;
            let end = c.checked_add(bytes).ok_or(DecodeError::Internal)?;
            let src = data.get(*c..end).ok_or(DecodeError::Internal)?;
            let dst = canvas.row(r.x.saturating_add(x), r.y.saturating_add(y), run)?;
            let (d, _) = dst.as_chunks_mut::<4>();
            let (s, _) = src.as_chunks::<4>();
            for (d, s) in d.iter_mut().zip(s) {
                *d = [s[0], s[1], s[2], 255];
            }
            *c = end;
            (x, y) = step(x, y, run, r.width);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn hextile(
        &mut self,
        canvas: &mut Canvas<'_>,
        r: Rect,
        left: u16,
        tx: u16,
        ty: u16,
        part: Hex,
    ) -> Result<Progress, DecodeError> {
        let tw = HEX.min(r.width.saturating_sub(tx));
        let th = HEX.min(r.height.saturating_sub(ty));
        let tile = Rect {
            x: r.x.saturating_add(tx),
            y: r.y.saturating_add(ty),
            width: tw,
            height: th,
        };
        let at = |part| State::Hextile {
            r,
            left,
            tx,
            ty,
            part,
        };
        let m = self.msg();
        match part {
            Hex::Sub => {
                let sub = m.first().copied().unwrap_or(0);
                if sub & HEX_RAW != 0 {
                    let n = usize::from(tw)
                        .checked_mul(usize::from(th))
                        .and_then(|p| p.checked_mul(4));
                    self.expect(at(Hex::Raw), n.ok_or(DecodeError::Internal)?);
                    return Ok(Progress::More);
                }
                let need = [(HEX_BG, 4usize), (HEX_FG, 4), (HEX_ANY, 1)]
                    .iter()
                    .filter(|(bit, _)| sub & bit != 0)
                    .map(|(_, n)| *n)
                    .sum::<usize>();
                if need == 0 {
                    return self.hextile_paint(canvas, r, left, tx, ty, tile, sub, 0);
                }
                self.expect(at(Hex::Head { sub }), need);
                Ok(Progress::More)
            }
            Hex::Raw => {
                self.spend(tile.area())?;
                let (pixels, _) = self.buf.get(..self.need).unwrap_or(&[]).as_chunks::<4>();
                let mut it = pixels.iter();
                for y in rows(tile) {
                    let (d, _) = canvas.row(tile.x, y, tw)?.as_chunks_mut::<4>();
                    for d in d.iter_mut() {
                        let s = it.next().ok_or(DecodeError::Internal)?;
                        *d = [s[0], s[1], s[2], 255];
                    }
                }
                // rfbproto: neither colour carries over a raw tile.
                self.bg = None;
                self.fg = None;
                Ok(self.hextile_next(r, left, tx, ty))
            }
            Hex::Head { sub } => {
                let mut head = [0u8; 9];
                if let Some(src) = m.get(..head.len().min(m.len())) {
                    head.get_mut(..src.len())
                        .ok_or(DecodeError::Internal)?
                        .copy_from_slice(src);
                }
                let mut at_byte = 0usize;
                if sub & HEX_BG != 0 {
                    self.bg = Some(pixel(&head, at_byte));
                    at_byte = at_byte.saturating_add(4);
                }
                if sub & HEX_FG != 0 {
                    self.fg = Some(pixel(&head, at_byte));
                    at_byte = at_byte.saturating_add(4);
                }
                let n = if sub & HEX_ANY != 0 {
                    head.get(at_byte).copied().unwrap_or(0)
                } else {
                    0
                };
                if n == 0 {
                    return self.hextile_paint(canvas, r, left, tx, ty, tile, sub, 0);
                }
                let each = if sub & HEX_COLOURED != 0 { 6 } else { 2 };
                self.expect(
                    at(Hex::Subrects { sub, n }),
                    usize::from(n).saturating_mul(each),
                );
                Ok(Progress::More)
            }
            Hex::Subrects { sub, n } => self.hextile_paint(canvas, r, left, tx, ty, tile, sub, n),
        }
    }

    /// Paints a non-raw tile: background, then `n` sub-rectangles from `buf`.
    #[allow(clippy::too_many_arguments)]
    fn hextile_paint(
        &mut self,
        canvas: &mut Canvas<'_>,
        r: Rect,
        left: u16,
        tx: u16,
        ty: u16,
        tile: Rect,
        sub: u8,
        n: u8,
    ) -> Result<Progress, DecodeError> {
        let bg = self.bg.ok_or(DecodeError::HextileNoColour)?;
        self.spend(tile.area())?;
        canvas.fill(tile, bg)?;
        let coloured = sub & HEX_COLOURED != 0;
        let fg = if n > 0 && !coloured {
            Some(self.fg.ok_or(DecodeError::HextileNoColour)?)
        } else {
            None
        };
        let each = if coloured { 6 } else { 2 };
        for i in 0..usize::from(n) {
            let at = i.checked_mul(each).ok_or(DecodeError::Internal)?;
            let m = self
                .buf
                .get(at..at.saturating_add(each))
                .ok_or(DecodeError::Internal)?;
            let (px, geo) = match fg {
                Some(fg) => (fg, m),
                None => (pixel(m, 0), m.get(4..).ok_or(DecodeError::Internal)?),
            };
            let (xy, wh) = (
                geo.first().copied().unwrap_or(0),
                geo.get(1).copied().unwrap_or(0),
            );
            let s = Rect {
                x: u16::from(xy >> 4),
                y: u16::from(xy & 15),
                width: u16::from(wh >> 4).saturating_add(1),
                height: u16::from(wh & 15).saturating_add(1),
            };
            if !s.inside(tile.width, tile.height) {
                return Err(DecodeError::SubrectOutOfBounds);
            }
            self.spend(s.area())?;
            canvas.fill(
                Rect {
                    x: tile.x.saturating_add(s.x),
                    y: tile.y.saturating_add(s.y),
                    ..s
                },
                px,
            )?;
        }
        if coloured {
            // rfbproto: the foreground does not carry over a tile with coloured sub-rectangles.
            self.fg = None;
        }
        Ok(self.hextile_next(r, left, tx, ty))
    }

    fn hextile_next(&mut self, r: Rect, left: u16, tx: u16, ty: u16) -> Progress {
        match next_tile(tx, ty, HEX, r) {
            Some((tx, ty)) => self.expect(
                State::Hextile {
                    r,
                    left,
                    tx,
                    ty,
                    part: Hex::Sub,
                },
                1,
            ),
            None => self.state = State::RectDone { r, left },
        }
        Progress::More
    }

    #[allow(clippy::too_many_arguments)]
    fn zrle(
        &mut self,
        data: &[u8],
        c: &mut usize,
        canvas: &mut Canvas<'_>,
        r: Rect,
        left: u16,
        mut rest: u32,
        mut tx: u16,
        mut ty: u16,
    ) -> Result<Progress, DecodeError> {
        // After the last tile `ty` is the rectangle's height (kept in the state across reads).
        let mut done = r.width == 0 || ty >= r.height;
        // Set when inflate reported a corrupt or ended stream: what it wrote before that is parsed first, so the
        // error a hostile stream gets does not depend on how the bytes were split into reads.
        let mut broken = false;
        loop {
            // Parse whole tiles from what is inflated.
            while !done {
                let tw = TILE.min(r.width.saturating_sub(tx));
                let th = TILE.min(r.height.saturating_sub(ty));
                let src = self
                    .zbuf
                    .get(self.zstart..self.zend)
                    .ok_or(DecodeError::Internal)?;
                let Some(used) = zrle_tile(src, tw, th, self.tile.as_mut_slice())? else {
                    if self.zstart == 0 && self.zend == ZBUF {
                        return Err(DecodeError::ZrleTileTooLarge);
                    }
                    break;
                };
                let tile = Rect {
                    x: r.x.saturating_add(tx),
                    y: r.y.saturating_add(ty),
                    width: tw,
                    height: th,
                };
                self.spend(tile.area())?;
                let row_bytes = usize::from(tw)
                    .checked_mul(4)
                    .ok_or(DecodeError::Internal)?;
                for (i, y) in rows(tile).enumerate() {
                    let from = i.checked_mul(row_bytes).ok_or(DecodeError::Internal)?;
                    let src = self
                        .tile
                        .get(from..from.saturating_add(row_bytes))
                        .ok_or(DecodeError::Internal)?;
                    canvas.row(tile.x, y, tw)?.copy_from_slice(src);
                }
                self.zstart = self.zstart.checked_add(used).ok_or(DecodeError::Internal)?;
                match next_tile(tx, ty, TILE, r) {
                    Some(next) => (tx, ty) = next,
                    None => {
                        (tx, ty) = (0, r.height);
                        done = true;
                    }
                }
            }
            if done && self.zstart < self.zend {
                return Err(DecodeError::ZrleTrailingData);
            }
            if broken {
                return Err(DecodeError::Inflate);
            }
            // Keep the unparsed tail at the front.
            if self.zstart > 0 {
                self.zbuf.copy_within(self.zstart..self.zend, 0);
                self.zend = self.zend.saturating_sub(self.zstart);
                self.zstart = 0;
            }
            let avail = data.len().saturating_sub(*c);
            let take = usize::try_from(rest).unwrap_or(usize::MAX).min(avail);
            let input = data
                .get(*c..c.saturating_add(take))
                .ok_or(DecodeError::Internal)?;
            let out = self
                .zbuf
                .get_mut(self.zend..)
                .ok_or(DecodeError::Internal)?;
            let res = inflate(&mut self.zlib, input, out, MZFlush::None);
            broken = !matches!(res.status, Ok(MZStatus::Ok) | Err(MZError::Buf));
            *c = c
                .checked_add(res.bytes_consumed)
                .ok_or(DecodeError::Internal)?;
            rest = rest
                .checked_sub(u32::try_from(res.bytes_consumed).map_err(|_| DecodeError::Internal)?)
                .ok_or(DecodeError::Internal)?;
            self.zend = self
                .zend
                .checked_add(res.bytes_written)
                .ok_or(DecodeError::Internal)?;
            if res.bytes_written > 0 && done {
                return Err(DecodeError::ZrleTrailingData);
            }
            if broken {
                continue;
            }
            if res.bytes_consumed == 0 && res.bytes_written == 0 {
                if rest == 0 {
                    // All compressed bytes in and nothing more comes out.
                    if !done {
                        return Err(DecodeError::ZrleTruncated);
                    }
                    self.state = State::RectDone { r, left };
                    return Ok(Progress::More);
                }
                if *c >= data.len() {
                    self.state = State::Zrle {
                        r,
                        left,
                        rest,
                        tx,
                        ty,
                    };
                    return Ok(Progress::Wait);
                }
                // Input left but no progress: the output is full of an unparsable tile.
                return Err(DecodeError::ZrleTileTooLarge);
            }
        }
    }
}

enum Inflated {
    /// The output is full.
    Full,
    /// Out of input with the output written up to here: call again with more.
    Wait(usize),
}

/// Inflates from `data` (at most `rest` compressed bytes of it) into `out` from `at` until `out` is full. `out` is the
/// decompressor's whole window and output: it never writes past its end and never refers back before its start, so
/// whatever the stream holds after `out`'s last byte is never inflated. Fatal when the stream ends, breaks or runs
/// out of compressed bytes first. The outcome does not depend on how the bytes were split into reads: the same bytes
/// come out in the same order, and the status is only looked at while `out` still has room.
fn ext_inflate(
    d: &mut DecompressorOxide,
    data: &[u8],
    c: &mut usize,
    rest: &mut u32,
    out: &mut [u8],
    at: usize,
) -> Result<Inflated, DecodeError> {
    use inflate_flags::{
        TINFL_FLAG_HAS_MORE_INPUT, TINFL_FLAG_IGNORE_ADLER32, TINFL_FLAG_PARSE_ZLIB_HEADER,
        TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
    };
    if at >= out.len() {
        return Ok(Inflated::Full);
    }
    let avail = data.len().saturating_sub(*c);
    let take = usize::try_from(*rest).unwrap_or(usize::MAX).min(avail);
    let input = data
        .get(*c..c.saturating_add(take))
        .ok_or(DecodeError::Internal)?;
    // More of this message's compressed bytes are still to come.
    let more = u32::try_from(take).ok().is_none_or(|t| t < *rest);
    // The checksum is not verified: the text is taken once its declared size is out (the transport's integrity is
    // what is relied on).
    let mut flags = TINFL_FLAG_PARSE_ZLIB_HEADER
        | TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF
        | TINFL_FLAG_IGNORE_ADLER32;
    if more {
        flags |= TINFL_FLAG_HAS_MORE_INPUT;
    }
    let (status, consumed, written) = decompress(d, input, out, at, flags);
    *c = c.checked_add(consumed).ok_or(DecodeError::Internal)?;
    *rest = rest
        .checked_sub(u32::try_from(consumed).map_err(|_| DecodeError::Internal)?)
        .ok_or(DecodeError::Internal)?;
    let at = at.checked_add(written).ok_or(DecodeError::Internal)?;
    if at >= out.len() {
        return Ok(Inflated::Full);
    }
    match status {
        TINFLStatus::NeedsMoreInput if *c >= data.len() => Ok(Inflated::Wait(at)),
        TINFLStatus::Done | TINFLStatus::FailedCannotMakeProgress => {
            Err(DecodeError::ExtClipboard(ExtClipError::Truncated))
        }
        _ => Err(DecodeError::ExtClipboard(ExtClipError::Inflate)),
    }
}

fn budget(w: u16, h: u16, factor: u64) -> u64 {
    u64::from(w)
        .saturating_mul(u64::from(h))
        .saturating_mul(factor)
}

/// Takes up to `rest` bytes of `data` from `*c`: the piece taken and what is left of `rest`.
fn take<'d>(data: &'d [u8], c: &mut usize, rest: u32) -> Result<(&'d [u8], u32), DecodeError> {
    let avail = data.len().saturating_sub(*c);
    let n = u32::try_from(avail).unwrap_or(u32::MAX).min(rest);
    let end = c
        .checked_add(usize::try_from(n).map_err(|_| DecodeError::Internal)?)
        .ok_or(DecodeError::Internal)?;
    let piece = data.get(*c..end).ok_or(DecodeError::Internal)?;
    *c = end;
    Ok((piece, rest.saturating_sub(n)))
}

fn be16(b: &[u8], at: usize) -> u16 {
    match b.get(at..at.saturating_add(2)) {
        Some(&[x, y]) => u16::from_be_bytes([x, y]),
        _ => 0,
    }
}

fn be32(b: &[u8], at: usize) -> u32 {
    match b.get(at..at.saturating_add(4)) {
        Some(&[a, c, d, e]) => u32::from_be_bytes([a, c, d, e]),
        _ => 0,
    }
}

/// A 32-bit wire pixel (B, G, R, X) at `at`.
fn pixel(b: &[u8], at: usize) -> [u8; 3] {
    match b.get(at..at.saturating_add(3)) {
        Some(&[b0, g, r]) => [b0, g, r],
        _ => [0; 3],
    }
}

/// The position after `n` pixels in a rectangle `width` wide.
fn step(x: u16, y: u16, n: u16, width: u16) -> (u16, u16) {
    let x = x.saturating_add(n);
    if x >= width {
        (0, y.saturating_add(1))
    } else {
        (x, y)
    }
}

/// The next tile's offset inside `r`, row by row; `None` after the last.
fn next_tile(tx: u16, ty: u16, size: u16, r: Rect) -> Option<(u16, u16)> {
    let nx = tx.saturating_add(size);
    if nx < r.width {
        return Some((nx, ty));
    }
    let ny = ty.saturating_add(size);
    (ny < r.height).then_some((0, ny))
}

/// Reads one ZRLE tile from `src` into `out` (BGRA, `tw` x `th`). `Ok(None)` when `src` holds only part of it.
fn zrle_tile(src: &[u8], tw: u16, th: u16, out: &mut [u8]) -> Result<Option<usize>, DecodeError> {
    let mut cur = Cursor { src, at: 0 };
    match zrle_body(&mut cur, tw, th, out) {
        Ok(()) => Ok(Some(cur.at)),
        Err(Short::More) => Ok(None),
        Err(Short::Bad(e)) => Err(e),
    }
}

enum Short {
    More,
    Bad(DecodeError),
}

impl From<DecodeError> for Short {
    fn from(e: DecodeError) -> Short {
        Short::Bad(e)
    }
}

struct Cursor<'a> {
    src: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], Short> {
        let end = self
            .at
            .checked_add(n)
            .ok_or(Short::Bad(DecodeError::Internal))?;
        let s = self.src.get(self.at..end).ok_or(Short::More)?;
        self.at = end;
        Ok(s)
    }
    fn byte(&mut self) -> Result<u8, Short> {
        self.take(1).map(|b| b.first().copied().unwrap_or(0))
    }
    fn cpixel(&mut self) -> Result<[u8; 4], Short> {
        match self.take(3)? {
            &[b, g, r] => Ok([b, g, r, 255]),
            _ => Err(Short::Bad(DecodeError::Internal)),
        }
    }
    /// A run length: 1 + the sum of bytes up to and including the first that is not 255.
    fn run(&mut self, max: usize) -> Result<usize, Short> {
        let mut n = 1usize;
        loop {
            let b = self.byte()?;
            n = n
                .checked_add(usize::from(b))
                .ok_or(Short::Bad(DecodeError::ZrleRunTooLong))?;
            if n > max {
                return Err(Short::Bad(DecodeError::ZrleRunTooLong));
            }
            if b != 255 {
                return Ok(n);
            }
        }
    }
}

fn zrle_body(cur: &mut Cursor<'_>, tw: u16, th: u16, out: &mut [u8]) -> Result<(), Short> {
    let count = usize::from(tw)
        .checked_mul(usize::from(th))
        .ok_or(DecodeError::Internal)?;
    let (pixels, _) = out.as_chunks_mut::<4>();
    let pixels = pixels.get_mut(..count).ok_or(DecodeError::Internal)?;
    let sub = cur.byte()?;
    match sub {
        0 => {
            for p in pixels.iter_mut() {
                *p = cur.cpixel()?;
            }
        }
        1 => {
            let p = cur.cpixel()?;
            pixels.fill(p);
        }
        2..=16 => {
            let mut palette = [[0u8; 4]; 16];
            let n = usize::from(sub);
            for p in palette.iter_mut().take(n) {
                *p = cur.cpixel()?;
            }
            let bits: u8 = match sub {
                2 => 1,
                3 | 4 => 2,
                _ => 4,
            };
            let row_bytes = usize::from(tw)
                .checked_mul(usize::from(bits))
                .ok_or(DecodeError::Internal)?
                .div_ceil(8);
            let mask = u8::MAX >> (8u8.saturating_sub(bits));
            for row in pixels.chunks_mut(usize::from(tw).max(1)) {
                let packed = cur.take(row_bytes)?;
                let mut shift = 8u8;
                let mut byte = packed.iter();
                let mut current = 0u8;
                for p in row.iter_mut() {
                    if shift == 8 {
                        current = *byte.next().ok_or(DecodeError::Internal)?;
                        shift = 0;
                    }
                    shift = shift.saturating_add(bits);
                    let index = (current >> (8u8.saturating_sub(shift))) & mask;
                    *p = *palette
                        .get(usize::from(index))
                        .filter(|_| usize::from(index) < n)
                        .ok_or(DecodeError::ZrlePaletteIndex)?;
                }
            }
        }
        128 => {
            let mut i = 0usize;
            while i < count {
                let p = cur.cpixel()?;
                let n = cur.run(count.saturating_sub(i))?;
                let end = i.saturating_add(n);
                pixels.get_mut(i..end).ok_or(DecodeError::Internal)?.fill(p);
                i = end;
            }
        }
        130..=255 => {
            let n = usize::from(sub.saturating_sub(128));
            let mut palette = [[0u8; 4]; 127];
            for p in palette.iter_mut().take(n) {
                *p = cur.cpixel()?;
            }
            let mut i = 0usize;
            while i < count {
                let b = cur.byte()?;
                let index = usize::from(b & 127);
                if index >= n {
                    return Err(Short::Bad(DecodeError::ZrlePaletteIndex));
                }
                let len = if b & 128 != 0 {
                    cur.run(count.saturating_sub(i))?
                } else {
                    1
                };
                let end = i.saturating_add(len);
                let p = *palette.get(index).ok_or(DecodeError::Internal)?;
                pixels.get_mut(i..end).ok_or(DecodeError::Internal)?.fill(p);
                i = end;
            }
        }
        other => return Err(Short::Bad(DecodeError::ZrleSubencoding(other))),
    }
    Ok(())
}
