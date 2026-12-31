//! Client-to-server messages after the handshake (rfbproto.rst "Client to Server Messages") and the encoding numbers
//! this client asks for. Every encoder writes a fixed-size array: nothing here allocates.

use crate::handshake::PixelFormat;

/// Encoding numbers (rfbproto.rst "Encodings"). Pixel encodings are positive; pseudo-encodings negative.
pub mod encoding {
    pub const RAW: i32 = 0;
    pub const COPY_RECT: i32 = 1;
    pub const RRE: i32 = 2;
    pub const HEXTILE: i32 = 5;
    pub const TIGHT: i32 = 7;
    pub const ZRLE: i32 = 16;
    /// The server may change the desktop size (a rectangle whose width and height are the new size).
    pub const DESKTOP_SIZE: i32 = -223;
    /// Ends a FramebufferUpdate early (servers that don't know the rectangle count in advance).
    pub const LAST_RECT: i32 = -224;
    /// JPEG quality 8 of 0 to 9: without a quality a server sends no JPEG.
    pub const QUALITY_8: i32 = -24;
    /// Compression level 1 of 0 to 9, the fast one.
    pub const COMPRESS_1: i32 = -255;
    /// UTF-8 clipboard text ([`crate::clipboard`]).
    pub const EXTENDED_CLIPBOARD: i32 = 0xC0A1_E5CE_u32 as i32;
}

/// What this client asks for, in preference order: CopyRect (cheapest, used for moves), then ZRLE, Hextile, RRE and
/// Raw, then the two pseudo-encodings. Anything else a server sends is refused by the decoder. [`encodings`] adds what a
/// session asks for on top.
pub const ENCODINGS: [i32; 7] = [
    encoding::COPY_RECT,
    encoding::ZRLE,
    encoding::HEXTILE,
    encoding::RRE,
    encoding::RAW,
    encoding::DESKTOP_SIZE,
    encoding::LAST_RECT,
];

/// The encodings of a session. `fast`: Tight with JPEG pictures first, a little less exact and much less to send where
/// much moves. `clipboard`: the Extended Clipboard.
pub fn encodings(fast: bool, clipboard: bool) -> Vec<i32> {
    let mut list = ENCODINGS.to_vec();
    if fast {
        list.insert(1, encoding::TIGHT);
        list.extend([encoding::QUALITY_8, encoding::COMPRESS_1]);
    }
    if clipboard {
        list.push(encoding::EXTENDED_CLIPBOARD);
    }
    list
}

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
