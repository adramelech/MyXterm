//! The extended clipboard (rfbproto.rst "Extended Clipboard Pseudo-encoding", read 2026-12-13; MyXterm's notes in
//! `docs/protocols/rfb-extended-clipboard.md`). In short, as this client relies on it:
//!
//! - pseudo-encoding 0xC0A1E5CE; with it, the cut-text length is an S32: positive is classic Latin-1 text, negative
//!   is extended and its absolute value counts every byte after it, the 4-byte flags included;
//! - flags: formats in bits 0 to 15 (0 text, 1 rtf, 2 html, 3 dib, 4 files), actions in bits 24 to 31 (24 caps,
//!   25 request, 26 peek, 27 notify, 28 provide); without caps, one action bit;
//! - caps: one U32 per format bit after the flags (ascending bit order: our reading);
//! - request, peek and notify: the flags alone;
//! - provide: one zlib stream holding, per format bit (ascending: our reading), a U32 size and the data; text is
//!   UTF-8 with CR LF line ends and a NUL after it that the size does not count. Servers that count it are accepted
//!   too: the core takes exactly the declared size, the NUL inside it or not.
//!
//! Every stream is fed whole, byte by byte and at every two-way split (split invariance, as `update.rs`).

#![allow(clippy::arithmetic_side_effects)]

use myxterm_rfb::messages::{
    ENCODINGS, ENCODINGS_WITH_CLIPBOARD, encoding, ext_clipboard as ext, ext_clipboard_caps,
    ext_clipboard_notify, ext_clipboard_provide, ext_clipboard_provide_len, ext_clipboard_request,
};
use myxterm_rfb::update::{
    Canvas, CutBuffer, DecodeError, Decoder, Event, ExtClipError, Limits, MAX_CUT_TEXT,
    MAX_EXT_COMPRESSED, MAX_EXT_MESSAGE, Provided,
};
use std::io::Read;

const LIMITS: Limits = Limits {
    max_width: 64,
    max_height: 64,
    max_pixels: 64 * 64,
};

/// An extended ServerCutText: type 3, padding, the negative length, the flags, then `payload`.
fn ext_msg(flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = vec![3, 0, 0, 0];
    v.extend_from_slice(&(-(4 + payload.len() as i32)).to_be_bytes());
    v.extend_from_slice(&flags.to_be_bytes());
    v.extend_from_slice(payload);
    v
}

/// A message with this raw length field (no body).
fn with_length(len: u32) -> Vec<u8> {
    let mut v = vec![3, 0, 0, 0];
    v.extend_from_slice(&len.to_be_bytes());
    v
}

fn classic(text: &[u8]) -> Vec<u8> {
    let mut v = vec![3, 0, 0, 0];
    v.extend_from_slice(&(text.len() as u32).to_be_bytes());
    v.extend_from_slice(text);
    v
}

/// A complete zlib stream of `data`.
fn zlib(data: &[u8]) -> Vec<u8> {
    let mut z = flate2::Compress::new(flate2::Compression::default(), true);
    let mut out = Vec::with_capacity(data.len() + 1024);
    z.compress_vec(data, &mut out, flate2::FlushCompress::Finish)
        .unwrap();
    out
}

/// The provide's inflated payload: per (format bit, data), ascending, a U32 size and the data.
fn inner(formats: &[(u32, &[u8])]) -> Vec<u8> {
    let mut v = Vec::new();
    for (_, d) in formats {
        v.extend_from_slice(&(d.len() as u32).to_be_bytes());
        v.extend_from_slice(d);
    }
    v
}

fn bits(formats: &[(u32, &[u8])]) -> u32 {
    formats.iter().fold(0, |a, (b, _)| a | b)
}

/// A provide of these formats, compressed as one complete zlib stream.
fn provide(formats: &[(u32, &[u8])]) -> Vec<u8> {
    ext_msg(ext::PROVIDE | bits(formats), &zlib(&inner(formats)))
}

#[derive(Debug, PartialEq)]
struct Out {
    events: Vec<Event>,
    /// The buffer's bytes at each `CutText` and `ClipProvide` event.
    texts: Vec<Vec<u8>>,
    error: Option<DecodeError>,
}

fn run_with(stream: &[u8], pieces: &[usize], encodings: &[i32]) -> Out {
    let mut dec = Decoder::new(4, 4, LIMITS, encodings).unwrap();
    dec.requested_update();
    let mut px = vec![0u8; 4 * 4 * 4];
    let mut buf = CutBuffer::new();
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
            match dec.feed_cut(data, &mut canvas, Some(&mut buf)) {
                Ok(fed) => {
                    assert!(fed.consumed <= data.len());
                    data = &data[fed.consumed..];
                    match fed.event {
                        Some(e) => {
                            if matches!(e, Event::CutText { .. } | Event::ClipProvide(_)) {
                                out.texts.push(buf.text().to_vec());
                            }
                            out.events.push(e);
                        }
                        None => {
                            assert!(data.is_empty(), "no event, bytes left");
                            break;
                        }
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

fn run(stream: &[u8], pieces: &[usize]) -> Out {
    run_with(stream, pieces, &ENCODINGS_WITH_CLIPBOARD)
}

/// The same outcome whole, byte by byte (up to 64 KiB) and at every two-way split (at most `limit`, spread evenly),
/// plus at each of `cuts`.
fn split_invariant_at(stream: &[u8], limit: usize, cuts: &[usize]) -> Out {
    let whole = run(stream, &[stream.len()]);
    let step = (stream.len() / limit.max(1)).max(1);
    for at in (0..=stream.len()).step_by(step).chain(cuts.iter().copied()) {
        assert_eq!(run(stream, &[at]), whole, "split at {at}");
    }
    if stream.len() <= 64 << 10 {
        assert_eq!(run(stream, &vec![1; stream.len()]), whole, "byte by byte");
    }
    whole
}

fn split_invariant(stream: &[u8]) -> Out {
    split_invariant_at(stream, 4096, &[])
}

/// What a lone message yields, then a bell (the decoder is back at a message boundary).
fn alone(msg: &[u8]) -> Out {
    let mut s = msg.to_vec();
    s.push(2);
    split_invariant(&s)
}

fn text_of(n: u32) -> Event {
    Event::ClipProvide(Provided::Text { len: n })
}

const NO_TEXT: Event = Event::ClipProvide(Provided::NoText);
const TOO_LARGE: Event = Event::ClipProvide(Provided::TooLarge);

/// Blocking test 1: caps, notify, request, provides (text; text and html; html only) and classic text between them
/// give the same events, buffer and error whole and at every split, including each boundary of length, flags and
/// zlib data.
#[test]
fn every_kind_of_message_is_split_invariant() {
    let caps = ext_msg(
        ext::CAPS | ext::REQUEST | ext::NOTIFY | ext::PROVIDE | ext::TEXT | ext::HTML,
        &[0, 0, 0, 0, 0, 0, 0, 9],
    );
    let notify = ext_msg(ext::NOTIFY | ext::TEXT, &[]);
    let request = ext_msg(ext::REQUEST | ext::TEXT, &[]);
    let p1 = provide(&[(ext::TEXT, "Привет, 世界 \u{1F600}\r\n\0".as_bytes())]);
    let p2 = provide(&[(ext::TEXT, b"two\0"), (ext::HTML, b"<b>two</b>\0")]);
    let p3 = provide(&[(ext::HTML, b"<i>only</i>\0")]);
    let mut stream = Vec::new();
    let mut cuts = Vec::new();
    for m in [
        &caps,
        &notify,
        &classic(b"caf\xe9"),
        &request,
        &p1,
        &classic(b""),
        &p2,
        &p3,
    ] {
        // Each message's length, flags and data boundaries, and one inside its zlib header.
        for off in [0, 1, 4, 8, 12, 13, 14] {
            if off <= m.len() {
                cuts.push(stream.len() + off);
            }
        }
        stream.extend_from_slice(m);
    }
    stream.push(2);
    let out = split_invariant_at(&stream, 4096, &cuts);
    assert_eq!(out.error, None);
    assert_eq!(
        out.events,
        vec![
            Event::ClipCaps {
                flags: ext::CAPS
                    | ext::REQUEST
                    | ext::NOTIFY
                    | ext::PROVIDE
                    | ext::TEXT
                    | ext::HTML,
                text_max: 0
            },
            Event::ClipNotify { text: true },
            Event::CutText { len: 4, kept: true },
            Event::ClipRequest { text: true },
            text_of("Привет, 世界 \u{1F600}\r\n\0".len() as u32),
            Event::CutText { len: 0, kept: true },
            text_of(4),
            NO_TEXT,
            Event::Bell,
        ]
    );
    assert_eq!(
        out.texts,
        vec![
            b"caf\xe9".to_vec(),
            "Привет, 世界 \u{1F600}\r\n\0".as_bytes().to_vec(),
            Vec::new(),
            b"two\0".to_vec(),
            Vec::new(),
        ]
    );
}

/// Blocking test 2: `i32::MIN` (no absolute value), -1 to -3 (shorter than the flags) and one byte over the 16 MiB
/// cap end the session before any arithmetic or reading.
#[test]
fn bad_lengths_end_the_session() {
    for (len, want) in [
        (
            i32::MIN as u32,
            DecodeError::ExtClipboard(ExtClipError::Length),
        ),
        (
            -1i32 as u32,
            DecodeError::ExtClipboard(ExtClipError::Length),
        ),
        (
            -2i32 as u32,
            DecodeError::ExtClipboard(ExtClipError::Length),
        ),
        (
            -3i32 as u32,
            DecodeError::ExtClipboard(ExtClipError::Length),
        ),
        (
            (-(MAX_EXT_MESSAGE as i32) - 1) as u32,
            DecodeError::CutTextTooLong(MAX_EXT_MESSAGE + 1),
        ),
    ] {
        let mut s = with_length(len);
        s.extend_from_slice(&[0x10, 0, 0, 1, 0, 0]);
        let out = split_invariant(&s);
        assert_eq!(out.error, Some(want), "{len:#x}");
        assert!(out.events.is_empty());
    }
    assert_eq!(MAX_EXT_MESSAGE, 4 + (16 << 20));
}

/// Blocking test 2: a provide one byte over the compressed cap is drained without inflating (its bytes are not even
/// zlib) and reported as too large; the next message decodes. At the cap it is inflated.
#[test]
fn a_provide_over_1_mib_compressed_is_drained_and_reported() {
    let junk = vec![0xAB; MAX_EXT_COMPRESSED as usize + 1];
    let mut s = ext_msg(ext::PROVIDE | ext::TEXT, &junk);
    assert_eq!(
        &s[4..8],
        &(-(4 + MAX_EXT_COMPRESSED as i32) - 1).to_be_bytes()
    );
    s.extend(classic(b"next"));
    let out = split_invariant_at(&s, 16, &[]);
    assert_eq!(out.error, None);
    assert_eq!(
        out.events,
        vec![TOO_LARGE, Event::CutText { len: 4, kept: true }]
    );
    // Exactly at the cap: inflated (and this junk is not zlib).
    let at = ext_msg(
        ext::PROVIDE | ext::TEXT,
        &junk[..MAX_EXT_COMPRESSED as usize],
    );
    assert_eq!(
        run(&at, &[at.len()]).error,
        Some(DecodeError::ExtClipboard(ExtClipError::Inflate))
    );
}

/// Blocking test 2: without the pseudo-encoding asked for, a negative length is just a length far over the cap.
#[test]
fn a_negative_length_without_the_encoding_is_too_long() {
    let s = provide(&[(ext::TEXT, b"x\0")]);
    let len = u32::from_be_bytes(s[4..8].try_into().unwrap());
    let out = run_with(&s, &[s.len()], &ENCODINGS);
    assert_eq!(out.error, Some(DecodeError::CutTextTooLong(len)));
}

/// Blocking test 3: 1 MiB of zeros declared as 16 bytes: 16 bytes come out and the rest is never inflated. A declared
/// size of 1 MiB + 1 is too large and nothing reaches the buffer.
#[test]
fn an_inflate_bomb_yields_only_its_declared_size() {
    let mut data = 16u32.to_be_bytes().to_vec();
    data.extend(std::iter::repeat_n(0u8, 1 << 20));
    let s = ext_msg(ext::PROVIDE | ext::TEXT, &zlib(&data));
    assert!(s.len() < 4096, "it compresses well: {}", s.len());
    let out = alone(&s);
    assert_eq!(out.events, vec![text_of(16), Event::Bell]);
    assert_eq!(out.texts, vec![vec![0u8; 16]], "16 bytes out, no more");

    let mut data = (MAX_CUT_TEXT + 1).to_be_bytes().to_vec();
    data.extend(std::iter::repeat_n(b'a', MAX_CUT_TEXT as usize + 1));
    let out = alone(&ext_msg(ext::PROVIDE | ext::TEXT, &zlib(&data)));
    assert_eq!(out.events, vec![TOO_LARGE, Event::Bell]);
    assert_eq!(out.texts, vec![Vec::<u8>::new()]);
}

/// A zlib stream with no final block (sync-flushed, never finished).
fn unfinished(data: &[u8]) -> Vec<u8> {
    let mut z = flate2::Compress::new(flate2::Compression::default(), true);
    let mut out = Vec::with_capacity(data.len() + 1024);
    z.compress_vec(data, &mut out, flate2::FlushCompress::Sync)
        .unwrap();
    out
}

/// Blocking test 4: a stream that never ends (no final block) and fills the whole message: decoding stops at the
/// declared size and drains the rest.
#[test]
fn a_stream_that_never_ends_stops_at_the_declared_size() {
    let mut data = 5u32.to_be_bytes().to_vec();
    data.extend_from_slice(b"hello");
    data.extend(std::iter::repeat_n(b'z', 100_000));
    let out = alone(&ext_msg(ext::PROVIDE | ext::TEXT, &unfinished(&data)));
    assert_eq!(out.events, vec![text_of(5), Event::Bell]);
    assert_eq!(out.texts, vec![b"hello".to_vec()]);
}

/// Blocking test 5: the declared size is checked against what the stream and the message yield.
#[test]
fn length_mismatches_and_broken_streams() {
    let truncated = DecodeError::ExtClipboard(ExtClipError::Truncated);
    let inflate = DecodeError::ExtClipboard(ExtClipError::Inflate);
    // The stream ends (final block) before 4 + size.
    let mut d = 10u32.to_be_bytes().to_vec();
    d.extend_from_slice(b"abc");
    let out = alone(&ext_msg(ext::PROVIDE | ext::TEXT, &zlib(&d)));
    assert_eq!((out.error, out.events), (Some(truncated), vec![]));
    // The stream ends inside the size field.
    let out = alone(&ext_msg(ext::PROVIDE | ext::TEXT, &zlib(&[0, 0])));
    assert_eq!(out.error, Some(truncated));
    // The message ends (its compressed bytes run out) before 4 + size.
    let mut d = 10u32.to_be_bytes().to_vec();
    d.extend_from_slice(b"0123456789");
    let z = zlib(&d);
    let out = alone(&ext_msg(ext::PROVIDE | ext::TEXT, &z[..z.len() - 8]));
    assert_eq!(out.error, Some(truncated));
    // Empty data.
    let out = alone(&ext_msg(ext::PROVIDE | ext::TEXT, &[]));
    assert_eq!(out.error, Some(truncated));
    // Size 0: no text, and the next message decodes.
    let out = alone(&provide(&[(ext::TEXT, b"")]));
    assert_eq!(out.events, vec![NO_TEXT, Event::Bell]);
    // A corrupt zlib header, and a stored block whose length and complement disagree.
    let out = alone(&ext_msg(
        ext::PROVIDE | ext::TEXT,
        &[0x78, 0x00, 1, 2, 3, 4],
    ));
    assert_eq!(out.error, Some(inflate));
    let out = alone(&ext_msg(
        ext::PROVIDE | ext::TEXT,
        &[0x78, 0x01, 0x01, 5, 0, 0, 0, 0, 0, 0, 1, b'x'],
    ));
    assert_eq!(out.error, Some(inflate));
    // A preset dictionary (FDICT) is refused.
    let out = alone(&ext_msg(
        ext::PROVIDE | ext::TEXT,
        &[0x78, 0x20, 0, 0, 0, 1, 0x63, 0, 0],
    ));
    assert_eq!(out.error, Some(inflate));
}

/// The NUL after the text: not counted in the size (the spec), counted (as some servers do), or missing: each gives
/// exactly the declared bytes; what follows them in the stream is not looked at.
#[test]
fn the_nul_inside_or_after_the_size_or_missing() {
    for (data, want) in [
        (&b"\0\0\0\x05hello\0"[..], &b"hello"[..]),
        (b"\0\0\0\x06hello\0", b"hello\0"),
        (b"\0\0\0\x05hello", b"hello"),
    ] {
        let out = alone(&ext_msg(ext::PROVIDE | ext::TEXT, &zlib(data)));
        assert_eq!(out.error, None);
        assert_eq!(out.texts, vec![want.to_vec()]);
    }
}

/// Blocking test 6: each provide is a fresh stream: the second, valid only from a clean state, decodes after a first
/// that never ended.
#[test]
fn each_provide_starts_a_fresh_stream() {
    let mut d = 3u32.to_be_bytes().to_vec();
    d.extend_from_slice(b"one");
    let mut s = ext_msg(ext::PROVIDE | ext::TEXT, &unfinished(&d));
    s.extend(provide(&[(ext::TEXT, b"two")]));
    let out = split_invariant(&s);
    assert_eq!(out.error, None);
    assert_eq!(out.texts, vec![b"one".to_vec(), b"two".to_vec()]);
}

/// Blocking test 6: a provide between two ZRLE rectangles leaves the connection's ZRLE stream intact (the second
/// rectangle continues it).
#[test]
fn a_provide_between_zrle_rectangles_leaves_the_zrle_stream_alone() {
    let mut z = flate2::Compress::new(flate2::Compression::default(), true);
    let zrle = |z: &mut flate2::Compress, px: [u8; 3]| {
        // One 4x4 tile, solid colour.
        let mut out = Vec::with_capacity(256);
        z.compress_vec(
            &[1, px[0], px[1], px[2]],
            &mut out,
            flate2::FlushCompress::Sync,
        )
        .unwrap();
        let mut v = vec![0u8, 0, 0, 1, 0, 0, 0, 0, 0, 4, 0, 4];
        v.extend_from_slice(&encoding::ZRLE.to_be_bytes());
        v.extend_from_slice(&(out.len() as u32).to_be_bytes());
        v.extend_from_slice(&out);
        v
    };
    let mut s = zrle(&mut z, [1, 2, 3]);
    s.extend(provide(&[(ext::TEXT, b"between")]));
    s.extend(zrle(&mut z, [4, 5, 6]));
    let out = split_invariant(&s);
    assert_eq!(out.error, None);
    let damage = Event::Damage(myxterm_rfb::update::Rect {
        x: 0,
        y: 0,
        width: 4,
        height: 4,
    });
    assert_eq!(
        out.events,
        vec![
            damage,
            Event::UpdateEnd,
            text_of(7),
            damage,
            Event::UpdateEnd
        ]
    );
}

/// Blocking test 7: html alone is never inflated (here it is not even zlib); text before html yields the text and
/// the html behind it is never inflated out (here the stream after the text is junk); notify and request without
/// the text bit say so.
#[test]
fn other_formats_are_never_inflated() {
    let out = alone(&ext_msg(ext::PROVIDE | ext::HTML, b"not zlib at all"));
    assert_eq!(out.events, vec![NO_TEXT, Event::Bell]);
    let out = alone(&ext_msg(ext::PROVIDE | ext::RTF | ext::DIB, &[]));
    assert_eq!(out.events, vec![NO_TEXT, Event::Bell]);
    let mut d = 2u32.to_be_bytes().to_vec();
    d.extend_from_slice(b"hi");
    let mut z = unfinished(&d);
    z.extend_from_slice(&[0xFF; 64]);
    let out = alone(&ext_msg(ext::PROVIDE | ext::TEXT | ext::HTML, &z));
    assert_eq!(out.error, None);
    assert_eq!(out.texts, vec![b"hi".to_vec()]);
    let out = alone(&ext_msg(ext::NOTIFY | ext::HTML, &[]));
    assert_eq!(
        out.events,
        vec![Event::ClipNotify { text: false }, Event::Bell]
    );
    let out = alone(&ext_msg(ext::REQUEST | ext::RTF, &[]));
    assert_eq!(
        out.events,
        vec![Event::ClipRequest { text: false }, Event::Bell]
    );
    // A notify or request with bytes after the flags: drained.
    let out = alone(&ext_msg(ext::NOTIFY | ext::TEXT, &[1, 2, 3]));
    assert_eq!(
        out.events,
        vec![Event::ClipNotify { text: true }, Event::Bell]
    );
}

fn sizes(n: u32) -> Vec<u8> {
    (0..n).flat_map(|i| (0x100 + i).to_be_bytes()).collect()
}

/// Blocking test 8: caps with no format, text only, all 16 formats (text's size first), and without text; fewer
/// size bytes than format bits end the session; a second caps is read and ignored.
#[test]
fn caps() {
    let caps = |formats: u32, payload: &[u8]| ext_msg(ext::CAPS | ext::REQUEST | formats, payload);
    let first = |m: &[u8]| alone(m).events.first().copied();
    assert_eq!(
        first(&caps(0, &[])),
        Some(Event::ClipCaps {
            flags: ext::CAPS | ext::REQUEST,
            text_max: 0
        })
    );
    assert_eq!(
        first(&caps(ext::TEXT, &[0, 0, 0x12, 0x34])),
        Some(Event::ClipCaps {
            flags: ext::CAPS | ext::REQUEST | ext::TEXT,
            text_max: 0x1234
        })
    );
    assert_eq!(
        first(&caps(0xFFFF, &sizes(16))),
        Some(Event::ClipCaps {
            flags: ext::CAPS | ext::REQUEST | 0xFFFF,
            text_max: 0x100
        })
    );
    assert_eq!(
        first(&caps(ext::HTML | ext::RTF, &sizes(2))),
        Some(Event::ClipCaps {
            flags: ext::CAPS | ext::REQUEST | ext::HTML | ext::RTF,
            text_max: 0
        })
    );
    // Bytes after the sizes are drained.
    let out = alone(&caps(ext::TEXT, &[0, 0, 0, 7, 9, 9, 9]));
    assert_eq!(out.events.len(), 2);
    // Fewer size bytes than format bits.
    for (f, n) in [(ext::TEXT, 0), (ext::TEXT | ext::HTML, 1), (0xFFFF, 15)] {
        let out = alone(&caps(f, &sizes(n)));
        assert_eq!(
            out.error,
            Some(DecodeError::ExtClipboard(ExtClipError::Caps)),
            "{f:#x}"
        );
    }
    // The first caps of a connection counts; later ones are read and ignored.
    let mut s = caps(ext::TEXT, &[0, 0, 0, 1]);
    s.extend(caps(ext::TEXT, &[0, 0, 0, 2]));
    s.extend(caps(0, &[]));
    let out = alone(&s);
    assert_eq!(
        out.events,
        vec![
            Event::ClipCaps {
                flags: ext::CAPS | ext::REQUEST | ext::TEXT,
                text_max: 1
            },
            Event::Bell
        ]
    );
}

/// Blocking test 9: peek, no action, two actions and a reserved action bit are drained without an event, and the
/// next message decodes.
#[test]
fn unknown_actions_are_drained() {
    for flags in [
        ext::PEEK | ext::TEXT,
        ext::TEXT,
        0,
        ext::REQUEST | ext::NOTIFY | ext::TEXT,
        ext::NOTIFY | ext::PROVIDE | ext::TEXT,
        (1 << 29) | ext::TEXT,
        (1 << 31) | ext::TEXT,
    ] {
        let out = alone(&ext_msg(flags, &[1, 2, 3, 4, 5]));
        assert_eq!(out.error, None, "{flags:#x}");
        assert_eq!(out.events, vec![Event::Bell], "{flags:#x}");
    }
}

/// Blocking test 10: the inflater's window is zeroed between provides: a second provide whose stream refers back into
/// the first one's text (it continues the first stream under a fresh header) cannot yield bytes of the first.
#[test]
fn a_later_provide_cannot_reach_the_text_of_an_earlier_one() {
    let secret = b"correct horse battery staple, correct horse battery staple".to_vec();
    let mut d = (secret.len() as u32).to_be_bytes().to_vec();
    d.extend_from_slice(&secret);
    let mut z = flate2::Compress::new(flate2::Compression::best(), true);
    let mut first = Vec::with_capacity(4096);
    z.compress_vec(&d, &mut first, flate2::FlushCompress::Sync)
        .unwrap();
    // The same bytes again from the same compressor: back-references into the first copy.
    let mut again = Vec::with_capacity(4096);
    z.compress_vec(&d, &mut again, flate2::FlushCompress::Sync)
        .unwrap();
    assert!(again.len() < d.len() / 2, "it refers back: {}", again.len());
    let mut second = first[..2].to_vec();
    second.extend_from_slice(&again);
    let mut s = ext_msg(ext::PROVIDE | ext::TEXT, &first);
    s.extend(ext_msg(ext::PROVIDE | ext::TEXT, &second));
    let out = run(&s, &[s.len()]);
    assert_eq!(out.texts.first(), Some(&secret));
    for t in out.texts.iter().skip(1) {
        assert!(
            !t.windows(5).any(|w| secret.windows(5).any(|s| s == w)),
            "{t:?}"
        );
    }
    // And `wipe` empties the buffer.
    let mut b = CutBuffer::new();
    let mut dec = Decoder::new(4, 4, LIMITS, &ENCODINGS_WITH_CLIPBOARD).unwrap();
    let mut px = vec![0u8; 64];
    let mut canvas = Canvas::new(4, 4, &mut px).unwrap();
    let p = provide(&[(ext::TEXT, b"hunter2")]);
    dec.feed_cut(&p, &mut canvas, Some(&mut b)).unwrap();
    assert_eq!(b.text(), b"hunter2");
    assert_eq!(format!("{b:?}"), "CutBuffer(7 bytes)");
    b.wipe();
    assert!(b.text().is_empty());
}

/// Inflates a client provide's zlib stream (with its checksum checked) as a third party would.
fn inflate_client_provide(msg: &[u8]) -> Vec<u8> {
    assert_eq!(msg[..4], [6, 0, 0, 0]);
    let n = -i32::from_be_bytes(msg[4..8].try_into().unwrap()) as usize;
    assert_eq!(n, msg.len() - 8, "the length counts the flags and the data");
    assert_eq!(
        u32::from_be_bytes(msg[8..12].try_into().unwrap()),
        ext::PROVIDE | ext::TEXT
    );
    let mut out = Vec::new();
    let mut r = flate2::bufread::ZlibDecoder::new(&msg[12..]);
    r.read_to_end(&mut out).unwrap();
    assert!(r.into_inner().is_empty(), "the stream fills the message");
    out
}

/// Blocking test 11: this client's messages, byte for byte; the stored-block provide round-trips through another
/// zlib implementation (checksum included) and through this decoder, for an empty line, CR LF line ends and 16 KiB;
/// it is written within the caller's capacity or not at all.
#[test]
fn encoders() {
    assert_eq!(
        ext_clipboard_caps(),
        [
            6, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xF8, 0x1B, 0, 0, 1, 0, 0, 0, 0
        ]
    );
    assert_eq!(
        ext_clipboard_request(),
        [6, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFC, 0x02, 0, 0, 1]
    );
    assert_eq!(
        ext_clipboard_notify(true),
        [6, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFC, 0x08, 0, 0, 1]
    );
    assert_eq!(
        ext_clipboard_notify(false),
        [6, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFC, 0x08, 0, 0, 0]
    );
    let big: String = "Привет\n".repeat(16384 / 13);
    for text in ["\n", "a\nb", "one\ntwo\n\n", "x", big.as_str()] {
        let n = ext_clipboard_provide_len(text.as_bytes()).unwrap();
        let mut out = Vec::with_capacity(n);
        assert!(ext_clipboard_provide(text.as_bytes(), &mut out));
        assert_eq!((out.len(), out.capacity()), (n, n), "written in place");
        let crlf = text.replace('\n', "\r\n");
        let inner = inflate_client_provide(&out);
        let mut want = (crlf.len() as u32).to_be_bytes().to_vec();
        want.extend_from_slice(crlf.as_bytes());
        want.push(0);
        assert_eq!(inner, want, "size without the NUL, CR LF, the NUL");
        // This decoder reads it too (as if the server had sent it).
        let mut back = out.clone();
        back[0] = 3;
        let got = alone(&back);
        assert_eq!(got.error, None);
        assert_eq!(got.texts, vec![crlf.as_bytes().to_vec()]);
    }
    // No room: nothing written.
    let mut out = Vec::with_capacity(ext_clipboard_provide_len(b"abc").unwrap() - 1);
    out.push(9);
    assert!(!ext_clipboard_provide(b"ab", &mut out));
    assert_eq!(out, [9]);
    // Over one stored block.
    let max = vec![b'a'; ext::MAX_PROVIDE_TEXT];
    assert!(ext_clipboard_provide_len(&max).is_some());
    assert!(ext_clipboard_provide_len(&[b'a'; ext::MAX_PROVIDE_TEXT + 1]).is_none());
    let mut lf = vec![b'a'; ext::MAX_PROVIDE_TEXT - 1];
    lf.push(b'\n');
    assert!(
        ext_clipboard_provide_len(&lf).is_none(),
        "counted with CR LF"
    );
    let n = ext_clipboard_provide_len(&max).unwrap();
    let mut out = Vec::with_capacity(n);
    assert!(ext_clipboard_provide(&max, &mut out));
    assert_eq!(inflate_client_provide(&out).len(), 4 + max.len() + 1);
}
