//! Clipboard text both ways (rfbproto.rst "ServerCutText" and "ClientCutText", read 2026-12-13): a U8 message type,
//! three padding bytes, a U32 length, then that many bytes of Latin-1 text with LF line ends. The length is the
//! server's to choose, so the cap ([`MAX_CUT_TEXT`], 1 MiB) is ours: longer ends the session.
//!
//! Every stream is fed at every two-way split and byte by byte (split invariance, as `update.rs`).

#![allow(clippy::arithmetic_side_effects)]

use myxterm_rfb::messages::{ENCODINGS, client_cut_text_header};
use myxterm_rfb::update::{Canvas, CutBuffer, DecodeError, Decoder, Event, Limits, MAX_CUT_TEXT};

const LIMITS: Limits = Limits {
    max_width: 64,
    max_height: 64,
    max_pixels: 64 * 64,
};

/// ServerCutText (type 3) carrying `text`.
fn server_cut_text(text: &[u8]) -> Vec<u8> {
    let mut v = vec![3, 0, 0, 0];
    v.extend_from_slice(&(text.len() as u32).to_be_bytes());
    v.extend_from_slice(text);
    v
}

struct Out {
    events: Vec<Event>,
    /// The buffer's text at each `CutText` event.
    texts: Vec<Vec<u8>>,
    error: Option<DecodeError>,
}

/// Feeds `stream` in the given pieces, with a clipboard buffer when `clipboard` is on.
fn run(stream: &[u8], pieces: &[usize], clipboard: bool) -> Out {
    let mut dec = Decoder::new(4, 4, LIMITS, &ENCODINGS).unwrap();
    dec.requested_update();
    let mut px = vec![0u8; 4 * 4 * 4];
    let mut buf = clipboard.then(CutBuffer::new);
    let mut out = Out {
        events: Vec::new(),
        texts: Vec::new(),
        error: None,
    };
    let mut at = 0;
    for &n in pieces.iter().chain(std::iter::once(&usize::MAX)) {
        let end = at + n.min(stream.len() - at);
        let mut data = &stream[at..end];
        at = end;
        loop {
            let mut canvas = Canvas::new(4, 4, &mut px).unwrap();
            match dec.feed_cut(data, &mut canvas, buf.as_mut()) {
                Ok(fed) => {
                    data = &data[fed.consumed..];
                    match fed.event {
                        Some(e) => {
                            if let Event::CutText { .. } = e {
                                out.texts.push(
                                    buf.as_ref().map(|b| b.text().to_vec()).unwrap_or_default(),
                                );
                            }
                            out.events.push(e);
                        }
                        None => break,
                    }
                }
                Err(e) => {
                    out.error = Some(e);
                    return out;
                }
            }
        }
        if at == stream.len() {
            break;
        }
    }
    out
}

/// The same outcome whole, byte by byte and at every two-way split (at most `limit` splits, spread evenly).
fn split_invariant(stream: &[u8], clipboard: bool, limit: usize) -> Out {
    let whole = run(stream, &[stream.len()], clipboard);
    let step = (stream.len() / limit.max(1)).max(1);
    for at in (0..=stream.len()).step_by(step) {
        let o = run(stream, &[at], clipboard);
        assert_eq!(o.events, whole.events, "split at {at}");
        assert_eq!(o.texts, whole.texts, "split at {at}");
        assert_eq!(o.error, whole.error, "split at {at}");
    }
    if stream.len() <= 4096 {
        let o = run(stream, &vec![1; stream.len()], clipboard);
        assert_eq!(
            (o.events, o.texts, o.error),
            (whole.events.clone(), whole.texts.clone(), whole.error),
            "byte by byte"
        );
    }
    whole
}

/// Blocking test 1: 0, 1 and 1 MiB bytes reach the caller's buffer, split anywhere; a bell after each shows the
/// decoder is back at a message boundary.
#[test]
fn server_cut_text_of_0_1_and_1_mib_lands_in_the_callers_buffer_at_any_split() {
    let big: Vec<u8> = (0..MAX_CUT_TEXT).map(|i| (i % 251) as u8).collect();
    for (text, limit) in [(&b""[..], 64), (&b"x"[..], 64), (&big[..], 16)] {
        let mut s = server_cut_text(text);
        s.push(2); // Bell
        let out = split_invariant(&s, true, limit);
        assert_eq!(out.error, None);
        assert_eq!(
            out.events,
            vec![
                Event::CutText {
                    len: text.len() as u32,
                    kept: true
                },
                Event::Bell
            ]
        );
        assert_eq!(out.texts, vec![text.to_vec()]);
    }
}

/// Blocking test 1: Latin-1 bytes arrive as they were sent (the helper converts, the core does not touch them), and a
/// second text replaces the first in the buffer.
#[test]
fn the_buffer_holds_the_latest_text_byte_for_byte() {
    let mut s = server_cut_text(b"caf\xe9 \r\n\x00tail");
    s.extend(server_cut_text(b"ab"));
    let out = split_invariant(&s, true, 64);
    assert_eq!(
        out.texts,
        vec![b"caf\xe9 \r\n\x00tail".to_vec(), b"ab".to_vec()]
    );
}

/// Blocking test 1: one byte over the cap, and the largest length a U32 carries, end the session before any text is
/// read, whatever the split.
#[test]
fn server_cut_text_over_1_mib_ends_the_session() {
    for len in [MAX_CUT_TEXT + 1, u32::MAX] {
        for clipboard in [false, true] {
            let mut s = vec![3, 0, 0, 0];
            s.extend_from_slice(&len.to_be_bytes());
            s.extend_from_slice(b"text");
            let out = split_invariant(&s, clipboard, 64);
            assert_eq!(out.error, Some(DecodeError::CutTextTooLong(len)));
            assert!(out.events.is_empty());
        }
    }
}

/// Blocking test 3: with the clipboard off the text is read to its end and dropped: the event says so, and what
/// follows decodes.
#[test]
fn with_the_clipboard_off_text_is_drained_and_never_surfaced() {
    let mut s = server_cut_text(b"secret");
    s.push(2);
    let out = split_invariant(&s, false, 64);
    assert_eq!(
        out.events,
        vec![
            Event::CutText {
                len: 6,
                kept: false
            },
            Event::Bell
        ]
    );
    assert_eq!(out.texts, vec![Vec::<u8>::new()]);
}

/// A caller that stops passing its buffer in the middle of a text gets `kept: false`, never half a text.
#[test]
fn a_text_that_missed_the_buffer_is_not_kept() {
    let s = server_cut_text(b"abcdef");
    let mut dec = Decoder::new(4, 4, LIMITS, &ENCODINGS).unwrap();
    let mut px = vec![0u8; 64];
    let mut buf = CutBuffer::new();
    let mut canvas = Canvas::new(4, 4, &mut px).unwrap();
    let fed = dec.feed_cut(&s[..10], &mut canvas, Some(&mut buf)).unwrap();
    assert_eq!((fed.consumed, fed.event), (10, None));
    let fed = dec.feed(&s[10..], &mut canvas).unwrap();
    assert_eq!(
        fed.event,
        Some(Event::CutText {
            len: 6,
            kept: false
        })
    );
}

/// Blocking test 2: the ClientCutText header is the type, three padding bytes and the big-endian length; over the
/// cap there is none.
#[test]
fn client_cut_text_header_layout_and_cap() {
    assert_eq!(client_cut_text_header(0), Some([6, 0, 0, 0, 0, 0, 0, 0]));
    assert_eq!(
        client_cut_text_header(0x0102_0304 & 0xF_FFFF),
        Some([6, 0, 0, 0, 0, 0x02, 0x03, 0x04])
    );
    assert_eq!(
        client_cut_text_header(MAX_CUT_TEXT as usize),
        Some([6, 0, 0, 0, 0, 0x10, 0, 0])
    );
    assert_eq!(client_cut_text_header(MAX_CUT_TEXT as usize + 1), None);
    assert_eq!(client_cut_text_header(usize::MAX), None);
}

#[test]
fn the_buffer_is_never_printed_and_wipes() {
    let mut b = CutBuffer::new();
    assert!(b.text().is_empty());
    let s = server_cut_text(b"hunter2");
    let mut dec = Decoder::new(4, 4, LIMITS, &ENCODINGS).unwrap();
    let mut px = vec![0u8; 64];
    let mut canvas = Canvas::new(4, 4, &mut px).unwrap();
    dec.feed_cut(&s, &mut canvas, Some(&mut b)).unwrap();
    assert_eq!(b.text(), b"hunter2");
    assert_eq!(format!("{b:?}"), "CutBuffer(7 bytes)");
    b.wipe();
    assert!(b.text().is_empty());
}
