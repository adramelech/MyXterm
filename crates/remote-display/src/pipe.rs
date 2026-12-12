//! Framing of the pipe between the app and one helper (RDP_EMBED_R1 Q2), shared by every remote-desktop protocol.
//!
//! Fixed-layout binary, little-endian, length-prefixed, every length capped: `u32 len | u8 tag | payload[len - 1]`,
//! `len <= MAX_MESSAGE`. Strings are `u16 len | UTF-8`, capped at [`MAX_STRING`]. Nothing is JSON, nothing is a
//! shell string. Each protocol defines its own tags and message set on top of this (and its own version number).
//!
//! The other side is untrusted (the helper relays server data): the [`Reader`] rejects anything truncated,
//! over-long, not UTF-8 or followed by trailing bytes. A [`Writer`] builds into a zeroizing buffer, because a
//! command may carry a password.

use std::io::{self, Read, Write};
use zeroize::{Zeroize, Zeroizing};

/// Largest message in either direction (type byte included). A rect bigger than this arrives in strips.
pub const MAX_MESSAGE: usize = 4 << 20;
pub const MAX_STRING: usize = 4096;

#[derive(Debug)]
pub struct DecodeError(pub &'static str);

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "malformed message: {}", self.0)
    }
}

impl std::error::Error for DecodeError {}

impl From<DecodeError> for io::Error {
    fn from(e: DecodeError) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, e)
    }
}

/// Little-endian writer into a zeroizing buffer (a Password command carries a secret).
pub struct Writer {
    buf: Zeroizing<Vec<u8>>,
}

impl Writer {
    /// A message with this tag; the length is filled in by [`Writer::finish`].
    pub fn new(tag: u8) -> Writer {
        let mut buf = Zeroizing::new(Vec::with_capacity(64));
        buf.extend_from_slice(&[0, 0, 0, 0, tag]);
        Writer { buf }
    }
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn i16(&mut self, v: i16) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn i64(&mut self, v: i64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(v);
        self
    }
    /// Longer strings are cut at a char boundary below [`MAX_STRING`].
    pub fn str(&mut self, s: &str) -> &mut Self {
        let mut end = s.len().min(MAX_STRING);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        self.u16(end as u16);
        self.buf.extend_from_slice(&s.as_bytes()[..end]);
        self
    }
    pub fn bool(&mut self, v: bool) -> &mut Self {
        self.u8(v as u8)
    }
    /// The framed bytes (length filled in).
    pub fn finish(mut self) -> Zeroizing<Vec<u8>> {
        let len = (self.buf.len() - 4) as u32;
        self.buf[..4].copy_from_slice(&len.to_le_bytes());
        self.buf
    }
}

/// Little-endian reader over one message payload.
pub struct Reader<'a> {
    b: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(b: &'a [u8]) -> Reader<'a> {
        Reader { b }
    }
    /// The next `n` bytes, or an error when fewer are left.
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if self.b.len() < n {
            return Err(DecodeError("truncated"));
        }
        let (h, t) = self.b.split_at(n);
        self.b = t;
        Ok(h)
    }
    pub fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16, DecodeError> {
        Ok(u16::from_le_bytes(
            self.take(2)?.try_into().unwrap_or([0; 2]),
        ))
    }
    pub fn i16(&mut self) -> Result<i16, DecodeError> {
        Ok(i16::from_le_bytes(
            self.take(2)?.try_into().unwrap_or([0; 2]),
        ))
    }
    pub fn u32(&mut self) -> Result<u32, DecodeError> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().unwrap_or([0; 4]),
        ))
    }
    pub fn u64(&mut self) -> Result<u64, DecodeError> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().unwrap_or([0; 8]),
        ))
    }
    pub fn i64(&mut self) -> Result<i64, DecodeError> {
        Ok(i64::from_le_bytes(
            self.take(8)?.try_into().unwrap_or([0; 8]),
        ))
    }
    pub fn bool(&mut self) -> Result<bool, DecodeError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DecodeError("bad bool")),
        }
    }
    /// 32 fixed bytes (a SHA-256 fingerprint).
    pub fn fp(&mut self) -> Result<[u8; 32], DecodeError> {
        let mut out = [0u8; 32];
        out.copy_from_slice(self.take(32)?);
        Ok(out)
    }
    pub fn str(&mut self) -> Result<String, DecodeError> {
        let n = usize::from(self.u16()?);
        if n > MAX_STRING {
            return Err(DecodeError("string too long"));
        }
        let s = std::str::from_utf8(self.take(n)?).map_err(|_| DecodeError("not UTF-8"))?;
        Ok(s.to_string())
    }
    /// The payload must be used up exactly.
    pub fn end(&self) -> Result<(), DecodeError> {
        if self.b.is_empty() {
            Ok(())
        } else {
            Err(DecodeError("trailing bytes"))
        }
    }
}

/// Reads one frame header: `(tag, payload length)`. `Ok(None)` at a clean end of stream.
pub fn read_header(r: &mut impl Read) -> io::Result<Option<(u8, usize)>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > MAX_MESSAGE {
        return Err(DecodeError("bad length").into());
    }
    let mut tag = [0u8; 1];
    r.read_exact(&mut tag)?;
    Ok(Some((tag[0], len - 1)))
}

/// Reads one whole frame and decodes it with `decode` (the helper side reads its commands this way). `Ok(None)` at
/// end of stream. The scratch buffer is wiped before and after use (not just cleared): a password frame's bytes
/// never stay in this reused buffer (RDP_TAB_IMPL_R2 N2).
pub fn read_frame<T>(
    r: &mut impl Read,
    scratch: &mut Zeroizing<Vec<u8>>,
    decode: impl FnOnce(u8, &[u8]) -> Result<T, DecodeError>,
) -> io::Result<Option<T>> {
    let Some((tag, len)) = read_header(r)? else {
        return Ok(None);
    };
    scratch.zeroize();
    scratch.resize(len, 0);
    let read = r.read_exact(&mut scratch[..]);
    let decoded = read.map(|()| decode(tag, &scratch[..]));
    scratch.zeroize();
    Ok(Some(decoded??))
}

/// Writes one rect frame with tag `tag`: header, then `h` rows of `w * 4` bytes from `rows` (stride `stride` bytes).
/// The caller has already split it so `8 + w * h * 4 < MAX_MESSAGE` ([`strip_rows`]).
#[allow(clippy::too_many_arguments)]
pub fn write_rect(
    out: &mut impl Write,
    tag: u8,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    rows: &[u8],
    stride: usize,
) -> io::Result<()> {
    let row = usize::from(w) * 4;
    let len = 1 + 8 + row * usize::from(h);
    if len > MAX_MESSAGE {
        return Err(io::Error::other("rect too large for one message"));
    }
    let mut head = [0u8; 13];
    head[..4].copy_from_slice(&(len as u32).to_le_bytes());
    head[4] = tag;
    head[5..7].copy_from_slice(&x.to_le_bytes());
    head[7..9].copy_from_slice(&y.to_le_bytes());
    head[9..11].copy_from_slice(&w.to_le_bytes());
    head[11..13].copy_from_slice(&h.to_le_bytes());
    out.write_all(&head)?;
    for r in 0..usize::from(h) {
        let start = r * stride;
        let slice = rows
            .get(start..start + row)
            .ok_or_else(|| io::Error::other("rect rows out of range"))?;
        out.write_all(slice)?;
    }
    Ok(())
}

/// How many rows of a `w`-pixel-wide rect fit in one message.
pub fn strip_rows(w: u16) -> u16 {
    let row = usize::from(w.max(1)) * 4;
    (((MAX_MESSAGE - 16) / row).min(usize::from(u16::MAX))) as u16
}
