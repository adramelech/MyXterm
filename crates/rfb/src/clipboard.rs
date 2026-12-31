//! The Extended Clipboard (rfbproto.rst "Extended Clipboard Pseudo-Encoding"): UTF-8 text in both directions, handed over
//! only when the other side asks. Without it, a server and a client can exchange Latin-1 text only (`ServerCutText`,
//! `ClientCutText`), which has no Cyrillic, Greek or Chinese letters.
//!
//! Only plain text: rich text, HTML, pictures and files are never asked for, offered or read.

use miniz_oxide::deflate::compress_to_vec_zlib;
use miniz_oxide::inflate::{TINFLStatus, decompress_to_vec_zlib_with_limit};

/// The most text taken or given, in bytes of UTF-8.
pub const MAX_TEXT: usize = 1 << 20;

const TEXT: u32 = 1;
const CAPS: u32 = 1 << 24;
const REQUEST: u32 = 1 << 25;
const PEEK: u32 = 1 << 26;
const NOTIFY: u32 = 1 << 27;
const PROVIDE: u32 = 1 << 28;

/// What a server's message says, as far as it is about text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    /// What the server can do.
    Caps(Caps),
    /// The server wants the text it was told about.
    Request,
    /// The server asks whether there is text here.
    Peek,
    /// There is text on the server (`false`: no longer).
    Notify(bool),
    /// The server's text.
    Provide(String),
    /// More text than [`MAX_TEXT`].
    TooLong,
    /// Another format, or nothing usable. Never a reason to end a connection.
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    /// It takes news of text here and asks for it when somebody pastes.
    pub notify: bool,
    /// It takes text.
    pub provide: bool,
}

/// Reads the body of a `ServerCutText` with a negative length.
pub fn parse(b: &[u8]) -> Message {
    let Some((head, rest)) = b.split_first_chunk::<4>() else {
        return Message::Other;
    };
    let flags = u32::from_be_bytes(*head);
    let text = flags & TEXT != 0;
    if flags & CAPS != 0 {
        return Message::Caps(Caps {
            notify: text && flags & NOTIFY != 0,
            provide: text && flags & PROVIDE != 0,
        });
    }
    // One action at a time.
    match flags & (REQUEST | PEEK | NOTIFY | PROVIDE) {
        REQUEST if text => Message::Request,
        PEEK => Message::Peek,
        NOTIFY => Message::Notify(text),
        PROVIDE if text => provided(rest),
        _ => Message::Other,
    }
}

fn provided(zlib: &[u8]) -> Message {
    // The text comes first (it is the lowest format): a length and a NUL-terminated text.
    let limit = MAX_TEXT.saturating_add(5);
    let (data, whole) = match decompress_to_vec_zlib_with_limit(zlib, limit) {
        Ok(d) => (d, true),
        // Servers flush the stream without ending it; what came out is all there is.
        Err(e) => match e.status {
            TINFLStatus::HasMoreOutput => (e.output, false),
            TINFLStatus::FailedCannotMakeProgress | TINFLStatus::NeedsMoreInput => (e.output, true),
            // Broken: half a text is not what was copied.
            _ => return Message::Other,
        },
    };
    let Some((len, text)) = data.split_first_chunk::<4>() else {
        return Message::Other;
    };
    let len = usize::try_from(u32::from_be_bytes(*len)).unwrap_or(usize::MAX);
    if len > MAX_TEXT.saturating_add(1) {
        return Message::TooLong;
    }
    match text.get(..len) {
        Some(t) => {
            let t = t.split(|b| *b == 0).next().unwrap_or(&[]);
            Message::Provide(String::from_utf8_lossy(t).into_owned())
        }
        None if whole => Message::Other,
        None => Message::TooLong,
    }
}

/// A `ClientCutText` with a negative length around `body`.
fn message(flags: u32, body: &[u8]) -> Vec<u8> {
    let len = i32::try_from(body.len().saturating_add(4)).unwrap_or(i32::MAX);
    let mut out = vec![6, 0, 0, 0];
    out.extend_from_slice(&len.saturating_neg().to_be_bytes());
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// What this client can do: text only, and nothing without being asked first.
pub fn caps() -> Vec<u8> {
    message(
        CAPS | REQUEST | PEEK | NOTIFY | PROVIDE | TEXT,
        &0u32.to_be_bytes(),
    )
}

pub fn request() -> Vec<u8> {
    message(REQUEST | TEXT, &[])
}

/// There is text here (`false`: none).
pub fn notify(text: bool) -> Vec<u8> {
    message(if text { NOTIFY | TEXT } else { NOTIFY }, &[])
}

/// `None`: longer than [`MAX_TEXT`].
pub fn provide(text: &str) -> Option<Vec<u8>> {
    if text.len() > MAX_TEXT {
        return None;
    }
    // The protocol's line ends are CR LF.
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    let len = u32::try_from(text.len().saturating_add(1)).ok()?;
    let mut data = Vec::with_capacity(text.len().saturating_add(5));
    data.extend_from_slice(&len.to_be_bytes());
    data.extend_from_slice(text.as_bytes());
    data.push(0);
    Some(message(PROVIDE | TEXT, &compress_to_vec_zlib(&data, 6)))
}

/// `ClientCutText` for a server without the extension: Latin-1 with bare LF. `None`: a letter that Latin-1 doesn't have,
/// or longer than [`MAX_TEXT`]. Nothing is replaced by question marks.
pub fn latin1(text: &str) -> Option<Vec<u8>> {
    if text.len() > MAX_TEXT {
        return None;
    }
    let mut out = vec![6, 0, 0, 0, 0, 0, 0, 0];
    for ch in text.replace("\r\n", "\n").chars() {
        out.push(u8::try_from(u32::from(ch)).ok()?);
    }
    let len = u32::try_from(out.len().saturating_sub(8)).ok()?;
    out.get_mut(4..8)?.copy_from_slice(&len.to_be_bytes());
    Some(out)
}

/// The text of a plain `ServerCutText`.
pub fn from_latin1(b: &[u8]) -> String {
    b.iter().map(|b| char::from(*b)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(m: &[u8]) -> &[u8] {
        assert_eq!(m[0], 6);
        let len = i32::from_be_bytes([m[4], m[5], m[6], m[7]]);
        assert_eq!(Some(len.unsigned_abs() as usize), m.len().checked_sub(8));
        assert!(len < 0);
        &m[8..]
    }

    #[test]
    fn text_goes_there_and_back() {
        let m = provide("Привет\nworld").unwrap();
        assert_eq!(parse(body(&m)), Message::Provide("Привет\r\nworld".into()));
        assert_eq!(parse(body(&request())), Message::Request);
        assert_eq!(parse(body(&notify(true))), Message::Notify(true));
        assert_eq!(parse(body(&notify(false))), Message::Notify(false));
        let both = Caps {
            notify: true,
            provide: true,
        };
        assert_eq!(parse(body(&caps())), Message::Caps(both));
    }

    /// TigerVNC flushes its zlib stream and doesn't end it.
    #[test]
    fn a_stream_without_an_end_is_read() {
        use std::io::Write;
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&4u32.to_be_bytes()).unwrap();
        z.write_all(b"abc\0").unwrap();
        z.flush().unwrap();
        let mut b = (PROVIDE | TEXT).to_be_bytes().to_vec();
        b.extend_from_slice(z.get_ref());
        assert_eq!(parse(&b), Message::Provide("abc".into()));
    }

    /// Review REMOTE_DESKTOPS_CODE_R1 L5: a damaged stream gives nothing, not the part before the damage.
    #[test]
    fn a_broken_stream_is_no_text() {
        let mut d = 4u32.to_be_bytes().to_vec();
        d.extend_from_slice(b"abc\0");
        let mut b = (PROVIDE | TEXT).to_be_bytes().to_vec();
        b.extend_from_slice(&compress_to_vec_zlib(&d, 1));
        assert_eq!(parse(&b), Message::Provide("abc".into()));
        let last = b.len() - 1;
        b[last] ^= 1;
        assert_eq!(parse(&b), Message::Other, "the checksum is wrong");
        b.truncate(last - 3);
        // A block of a kind that doesn't exist, after the whole text.
        b[6] &= !1;
        b.extend_from_slice(&[0xff; 8]);
        assert_eq!(parse(&b), Message::Other);
    }

    /// Too long, other formats, lies about the length and rubbish: nothing of it is text, nothing panics.
    #[test]
    fn what_is_not_text_is_left_alone() {
        let packed = |len: u32, data: &[u8]| {
            let mut d = len.to_be_bytes().to_vec();
            d.extend_from_slice(data);
            let mut b = (PROVIDE | TEXT).to_be_bytes().to_vec();
            b.extend_from_slice(&compress_to_vec_zlib(&d, 1));
            parse(&b)
        };
        assert_eq!(packed(100, b"abc"), Message::Other);
        assert_eq!(packed(u32::MAX, b"abc"), Message::TooLong);
        let long = vec![b'a'; MAX_TEXT + 100];
        assert_eq!(packed(long.len() as u32, &long), Message::TooLong);
        assert_eq!(packed(3, b"a\0b"), Message::Provide("a".into()));
        assert_eq!(parse(&[]), Message::Other);
        assert_eq!(parse(&(PROVIDE | 2).to_be_bytes()), Message::Other);
        assert_eq!(parse(&(PROVIDE | TEXT).to_be_bytes()), Message::Other);
        assert_eq!(parse(&(REQUEST | 2).to_be_bytes()), Message::Other);
        assert_eq!(
            parse(&[0xff; 40]),
            Message::Caps(Caps {
                notify: true,
                provide: true
            })
        );
        assert!(provide(&"a".repeat(MAX_TEXT + 1)).is_none());
    }

    #[test]
    fn latin1_never_changes_a_letter() {
        let m = latin1("caf\u{e9}\r\n").unwrap();
        assert_eq!(m, [6, 0, 0, 0, 0, 0, 0, 5, b'c', b'a', b'f', 0xe9, b'\n']);
        assert_eq!(latin1("Привет"), None);
        assert_eq!(latin1("10 \u{20ac}"), None);
        assert_eq!(from_latin1(&[0xe9, b'a']), "\u{e9}a");
    }
}
