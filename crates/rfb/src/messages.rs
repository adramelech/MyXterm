//! Client-to-server messages after the handshake (rfbproto.rst "Client to Server Messages") and the encoding numbers
//! this client asks for. Every encoder writes a fixed-size array, or into the caller's buffer within its capacity
//! ([`ext_clipboard_provide`]): nothing here allocates.

use crate::handshake::PixelFormat;

/// Encoding numbers (rfbproto.rst "Encodings"). Pixel encodings are positive; pseudo-encodings negative.
pub mod encoding {
    pub const RAW: i32 = 0;
    pub const COPY_RECT: i32 = 1;
    pub const RRE: i32 = 2;
    pub const HEXTILE: i32 = 5;
    pub const ZRLE: i32 = 16;
    /// The server may change the desktop size (a rectangle whose width and height are the new size).
    pub const DESKTOP_SIZE: i32 = -223;
    /// Ends a FramebufferUpdate early (servers that don't know the rectangle count in advance).
    pub const LAST_RECT: i32 = -224;
    /// Extended clipboard (rfbproto.rst "Extended Clipboard Pseudo-encoding"): cut text with a negative length carries
    /// flags and, for text, UTF-8. Asked for only with the clipboard on.
    pub const EXTENDED_CLIPBOARD: i32 = 0xC0A1_E5CEu32 as i32;
}

/// The extended clipboard's flags (rfbproto.rst "Extended Clipboard Pseudo-encoding"): formats in bits 0 to 15,
/// actions in bits 24 to 31. This client handles the text format and the caps, request, notify and provide actions.
pub mod ext_clipboard {
    pub const TEXT: u32 = 1;
    pub const RTF: u32 = 1 << 1;
    pub const HTML: u32 = 1 << 2;
    pub const DIB: u32 = 1 << 3;
    pub const FILES: u32 = 1 << 4;
    /// Every format bit (5 to 15 are reserved for formats).
    pub const FORMATS: u32 = 0xFFFF;
    pub const CAPS: u32 = 1 << 24;
    pub const REQUEST: u32 = 1 << 25;
    pub const PEEK: u32 = 1 << 26;
    pub const NOTIFY: u32 = 1 << 27;
    pub const PROVIDE: u32 = 1 << 28;
    /// Every action bit (29 to 31 are reserved).
    pub const ACTIONS: u32 = 0xFF00_0000;
    /// The most text one provide from this client carries, in wire bytes (CR LF line ends, the NUL not counted): the
    /// size, the text and the NUL fit one stored deflate block (at most 65535 bytes).
    pub const MAX_PROVIDE_TEXT: usize = 65535 - 4 - 1;
}

/// What this client asks for, in preference order: CopyRect (cheapest, used for moves), then ZRLE, Hextile, RRE and
/// Raw, then the two pseudo-encodings. Anything else a server sends is refused by the decoder.
pub const ENCODINGS: [i32; 7] = [
    encoding::COPY_RECT,
    encoding::ZRLE,
    encoding::HEXTILE,
    encoding::RRE,
    encoding::RAW,
    encoding::DESKTOP_SIZE,
    encoding::LAST_RECT,
];

/// [`ENCODINGS`] with the extended clipboard last: what this client asks for with the clipboard on.
pub const ENCODINGS_WITH_CLIPBOARD: [i32; 8] = [
    encoding::COPY_RECT,
    encoding::ZRLE,
    encoding::HEXTILE,
    encoding::RRE,
    encoding::RAW,
    encoding::DESKTOP_SIZE,
    encoding::LAST_RECT,
    encoding::EXTENDED_CLIPBOARD,
];

/// The most encodings [`set_encodings`] writes.
pub const MAX_ENCODINGS: usize = 16;

/// SetPixelFormat (type 0): 3 padding bytes, then the 16-byte format.
pub fn set_pixel_format(pf: &PixelFormat) -> [u8; 20] {
    let mut b = [0u8; 20];
    let (_, format) = b.split_at_mut(4);
    format.copy_from_slice(&pf.encode());
    b
}

/// SetEncodings (type 2) for at most [`MAX_ENCODINGS`] encodings: the bytes to send are `buf[..len]`, `None` if the
/// list is too long.
pub fn set_encodings(list: &[i32]) -> Option<([u8; 4 + 4 * MAX_ENCODINGS], usize)> {
    if list.len() > MAX_ENCODINGS {
        return None;
    }
    let mut b = [0u8; 4 + 4 * MAX_ENCODINGS];
    b[0] = 2;
    let count = u16::try_from(list.len()).ok()?;
    b[2..4].copy_from_slice(&count.to_be_bytes());
    let (_, rest) = b.split_at_mut(4);
    let (slots, _) = rest.as_chunks_mut::<4>();
    for (slot, e) in slots.iter_mut().zip(list) {
        *slot = e.to_be_bytes();
    }
    let len = list.len().checked_mul(4)?.checked_add(4)?;
    Some((b, len))
}

/// FramebufferUpdateRequest (type 3).
pub fn update_request(incremental: bool, x: u16, y: u16, width: u16, height: u16) -> [u8; 10] {
    let mut b = [0u8; 10];
    b[0] = 3;
    b[1] = u8::from(incremental);
    b[2..4].copy_from_slice(&x.to_be_bytes());
    b[4..6].copy_from_slice(&y.to_be_bytes());
    b[6..8].copy_from_slice(&width.to_be_bytes());
    b[8..10].copy_from_slice(&height.to_be_bytes());
    b
}

/// KeyEvent (type 4): an X11 keysym pressed or released.
pub fn key_event(down: bool, keysym: u32) -> [u8; 8] {
    let mut b = [0u8; 8];
    b[0] = 4;
    b[1] = u8::from(down);
    b[4..8].copy_from_slice(&keysym.to_be_bytes());
    b
}

/// PointerEvent (type 5): buttons 1-8 as bits 0-7 (1 left, 2 middle, 3 right, 4/5 wheel up/down), position.
pub fn pointer_event(buttons: u8, x: u16, y: u16) -> [u8; 6] {
    let mut b = [0u8; 6];
    b[0] = 5;
    b[1] = buttons;
    b[2..4].copy_from_slice(&x.to_be_bytes());
    b[4..6].copy_from_slice(&y.to_be_bytes());
    b
}

/// The header of ClientCutText (type 6): 3 padding bytes, then the text's length (rfbproto.rst "ClientCutText").
/// The text itself (Latin-1, LF line ends) follows it on the wire; the caller writes it from its own buffer, so this
/// encoder stays fixed-size. `None` above [`crate::update::MAX_CUT_TEXT`] bytes.
pub fn client_cut_text_header(len: usize) -> Option<[u8; 8]> {
    let len = u32::try_from(len)
        .ok()
        .filter(|&n| n <= crate::update::MAX_CUT_TEXT)?;
    let mut b = [0u8; 8];
    b[0] = 6;
    b[4..8].copy_from_slice(&len.to_be_bytes());
    Some(b)
}

/// ClientCutText with a negative length (rfbproto.rst "Extended Clipboard Pseudo-encoding"): the header of a message
/// whose `payload` bytes (the flags and what follows them) come next.
fn ext_header(payload: usize) -> Option<[u8; 8]> {
    let n = i32::try_from(payload).ok()?.checked_neg()?;
    let mut b = [0u8; 8];
    b[0] = 6;
    b[4..8].copy_from_slice(&n.to_be_bytes());
    Some(b)
}

/// The extended message carrying only `flags`.
fn ext_flags_only(flags: u32) -> [u8; 12] {
    let mut b = [0u8; 12];
    if let Some(h) = ext_header(4) {
        b[..8].copy_from_slice(&h);
    }
    b[8..12].copy_from_slice(&flags.to_be_bytes());
    b
}

/// This client's caps (rfbproto.rst "Extended Clipboard Pseudo-encoding", sent once, after the server's): the text
/// format only; the actions caps, request, notify and provide (no peek: the local clipboard is never described
/// unasked); and 0 as the largest text the server may send unasked, so a change on the server comes as a notify and
/// its text only on request.
pub fn ext_clipboard_caps() -> [u8; 16] {
    use ext_clipboard::{CAPS, NOTIFY, PROVIDE, REQUEST, TEXT};
    let mut b = [0u8; 16];
    if let Some(h) = ext_header(8) {
        b[..8].copy_from_slice(&h);
    }
    b[8..12].copy_from_slice(&(CAPS | REQUEST | NOTIFY | PROVIDE | TEXT).to_be_bytes());
    b
}

/// A request for the server's text.
pub fn ext_clipboard_request() -> [u8; 12] {
    ext_flags_only(ext_clipboard::REQUEST | ext_clipboard::TEXT)
}

/// A notify: this client's clipboard holds text (`text`), or nothing it would provide (a retraction).
pub fn ext_clipboard_notify(text: bool) -> [u8; 12] {
    ext_flags_only(ext_clipboard::NOTIFY | if text { ext_clipboard::TEXT } else { 0 })
}

/// The text with CR LF line ends, in wire bytes, without the NUL.
fn crlf_len(text: &[u8]) -> Option<usize> {
    let lf = text.iter().filter(|&&b| b == b'\n').count();
    text.len().checked_add(lf)
}

/// The bytes [`ext_clipboard_provide`] writes for `text`: `None` over [`ext_clipboard::MAX_PROVIDE_TEXT`].
pub fn ext_clipboard_provide_len(text: &[u8]) -> Option<usize> {
    let wire = crlf_len(text).filter(|&n| n <= ext_clipboard::MAX_PROVIDE_TEXT)?;
    // Header 8, flags 4, zlib header 2, stored block header 5, size 4, text, NUL 1, Adler-32 4.
    wire.checked_add(8 + 4 + 2 + 5 + 4 + 1 + 4)
}

/// A provide of `text` (UTF-8 with LF line ends, no CR and no NUL: the caller's cleaned text), written at the end of
/// `out` without growing it (rfbproto.rst "Extended Clipboard Pseudo-encoding"). The data is one zlib stream: a
/// single stored block holding the text's size, the text with CR LF line ends, and the NUL that ends it (not counted
/// in the size). Nothing is compressed, so no compressor state exists and the size on the wire says nothing about the
/// text beyond its length. `false`, with nothing written, when the text is over
/// [`ext_clipboard::MAX_PROVIDE_TEXT`] or `out` has no room for it.
pub fn ext_clipboard_provide(text: &[u8], out: &mut Vec<u8>) -> bool {
    let (Some(total), Some(wire)) = (ext_clipboard_provide_len(text), crlf_len(text)) else {
        return false;
    };
    if out.capacity().saturating_sub(out.len()) < total {
        return false;
    }
    let (Ok(size), Some(block)) = (
        u32::try_from(wire),
        wire.checked_add(5).and_then(|n| u16::try_from(n).ok()),
    ) else {
        return false;
    };
    let Some(head) = total.checked_sub(8).and_then(ext_header) else {
        return false;
    };
    out.extend_from_slice(&head);
    out.extend_from_slice(&(ext_clipboard::PROVIDE | ext_clipboard::TEXT).to_be_bytes());
    // zlib: deflate, 32 KiB window, no dictionary, fastest (the header check makes 0x7801 a multiple of 31).
    out.extend_from_slice(&[0x78, 0x01]);
    // A final stored block: LEN and its complement, little-endian.
    out.push(1);
    out.extend_from_slice(&block.to_le_bytes());
    out.extend_from_slice(&(!block).to_le_bytes());
    let mut adler = miniz_oxide::MZ_ADLER32_INIT;
    let mut put = |b: &[u8], out: &mut Vec<u8>| {
        adler = miniz_oxide::mz_adler32_oxide(adler, b);
        out.extend_from_slice(b);
    };
    put(&size.to_be_bytes(), out);
    let mut lines = text.split(|&b| b == b'\n');
    if let Some(first) = lines.next() {
        put(first, out);
    }
    for line in lines {
        put(b"\r\n", out);
        put(line, out);
    }
    put(&[0], out);
    out.extend_from_slice(&adler.to_be_bytes());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts() {
        let pf = set_pixel_format(&PixelFormat::BGRX32);
        assert_eq!(pf[..4], [0, 0, 0, 0]);
        assert_eq!(pf[4..], PixelFormat::BGRX32.encode());
        let (b, n) = set_encodings(&ENCODINGS).unwrap();
        assert_eq!(n, 4 + 4 * ENCODINGS.len());
        assert_eq!(b[..4], [2, 0, 0, 7]);
        assert_eq!(b[4..8], [0, 0, 0, 1]);
        assert_eq!(b[24..28], (-223i32).to_be_bytes());
        assert_eq!(b[28..32], [0xff, 0xff, 0xff, 0x20]);
        assert!(set_encodings(&[0; 17]).is_none());
        assert_eq!(
            update_request(true, 1, 2, 640, 480),
            [3, 1, 0, 1, 0, 2, 2, 128, 1, 224]
        );
        assert_eq!(key_event(true, 0xff0d), [4, 1, 0, 0, 0, 0, 0xff, 0x0d]);
        assert_eq!(pointer_event(0b101, 300, 7), [5, 5, 1, 44, 0, 7]);
    }
}
