//! The handshake and the update decoder allocate nothing once their state exists (VNC-ARCH-R2 §7): every read, step,
//! answer, rectangle and failure path runs on the buffers made by `Handshake::new`, `Outbound::new` and
//! `Decoder::new`.

#![allow(clippy::arithmetic_side_effects)]

use myxterm_rfb::messages::{ENCODINGS, encoding};
use myxterm_rfb::update::{Canvas, CutBuffer, Decoder, Event, Limits, MAX_CUT_TEXT};
use myxterm_rfb::{AllowedSet, Choice, Handshake, Outbound, Policy, Secret, Step};
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        // SAFETY: forwarded to the system allocator with the caller's layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        // SAFETY: forwarded to the system allocator.
        unsafe { System.realloc(ptr, layout, new) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocs() -> usize {
    ALLOCS.with(Cell::get)
}

const POLICY: Policy = Policy {
    allowed: AllowedSet::ALL,
    max_width: 3840,
    max_height: 2160,
    max_pixels: 3840 * 2160,
};

/// Runs server turns (built before counting starts) and returns the allocations made while handling them.
fn count(
    policy: Policy,
    turns: &[&[u8]],
    secret: &Secret<'_>,
) -> (usize, Result<Step, myxterm_rfb::Error>) {
    let mut hs = Handshake::new(policy);
    let mut out = Outbound::new();
    let before = allocs();
    let mut last = Ok(Step::NeedMore);
    'turns: for turn in turns {
        let mut fed = 0;
        loop {
            last = hs.step(&mut out);
            out.clear();
            let r = match last {
                Ok(Step::NeedMore) if fed < turn.len() => {
                    hs.receive(&turn[fed..]).map(|n| fed += n)
                }
                Ok(Step::NeedMore) => continue 'turns,
                Ok(Step::Chose { .. }) => hs.proceed(&mut out),
                Ok(Step::NeedPassword(_)) => hs.password(secret, &mut out),
                Ok(Step::StartTls { .. }) => {
                    hs.start_tls(turn.len() - fed).and_then(|()| hs.tls_done())
                }
                Ok(Step::Done(_)) | Err(_) => break 'turns,
            };
            if let Err(e) = r {
                last = Err(e);
                break 'turns;
            }
        }
    }
    let n = allocs() - before;
    (n, last)
}

fn turns() -> Vec<(Policy, Vec<Vec<u8>>, bool)> {
    let init: Vec<u8> = [
        &[7u8, 128, 4, 56][..],
        &[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0],
        &[0, 0, 0, 4],
        b"desk",
    ]
    .concat();
    let challenge = [7u8; 16];
    let ok = [0u8; 4];
    let x509 = |c: Choice| Policy {
        allowed: AllowedSet::EMPTY.with(c),
        ..POLICY
    };
    let vencrypt = |sub: u8| vec![0, 2, 0, 1, 0, 0, 1, sub, 1];
    vec![
        // None, VNC auth, 3.3, VeNCrypt X509None/X509Vnc/X509Plain, then failures.
        (
            POLICY,
            vec![
                [&b"RFB 003.008\n"[..], &[1, 1]].concat(),
                ok.to_vec(),
                init.clone(),
            ],
            true,
        ),
        (
            POLICY,
            vec![
                [&b"RFB 003.007\n"[..], &[1, 2]].concat(),
                challenge.to_vec(),
                [&ok[..], &init].concat(),
            ],
            false,
        ),
        (
            POLICY,
            vec![
                [&b"RFB 003.003\n"[..], &[0, 0, 0, 2], &challenge].concat(),
                [&ok[..], &init].concat(),
            ],
            false,
        ),
        (
            x509(Choice::X509None),
            vec![
                [&b"RFB 003.008\n"[..], &[1, 19]].concat(),
                vencrypt(4),
                [&ok[..], &init].concat(),
            ],
            true,
        ),
        (
            x509(Choice::X509Vnc),
            vec![
                [&b"RFB 003.008\n"[..], &[1, 19]].concat(),
                vencrypt(5),
                challenge.to_vec(),
                [&ok[..], &init].concat(),
            ],
            false,
        ),
        (
            x509(Choice::X509Plain),
            vec![
                [&b"RFB 003.008\n"[..], &[1, 19]].concat(),
                vencrypt(6),
                [&ok[..], &init].concat(),
            ],
            true,
        ),
        (
            POLICY,
            vec![[&b"RFB 003.008\n"[..], &[0, 0, 0, 0, 4], b"nope"].concat()],
            true,
        ),
        (
            POLICY,
            vec![
                [&b"RFB 003.008\n"[..], &[1, 2]].concat(),
                challenge.to_vec(),
                [&[0u8, 0, 0, 1, 0, 0, 0, 2][..], b"no"].concat(),
            ],
            false,
        ),
        (POLICY, vec![b"SSH-2.0-OpenSSH_9.9\r\n".to_vec()], true),
        (
            POLICY,
            vec![
                [&b"RFB 003.008\n"[..], &[1, 1]].concat(),
                ok.to_vec(),
                [&[255u8, 255, 255, 255][..], &init[4..]].concat(),
            ],
            true,
        ),
    ]
}

#[test]
fn no_allocation_while_handshaking() {
    let cases = turns();
    let password = Secret::Password(b"password");
    let credentials = Secret::UserPassword {
        user: b"user",
        password: b"password",
    };
    for (i, (policy, script, user)) in cases.iter().enumerate() {
        let script: Vec<&[u8]> = script.iter().map(Vec::as_slice).collect();
        let secret = if *user { &credentials } else { &password };
        let (n, last) = count(*policy, &script, secret);
        assert_eq!(n, 0, "case {i} allocated {n} times (ended {last:?})");
        // The first six reach ServerInit; the rest are failure paths.
        assert_eq!(
            matches!(last, Ok(Step::Done(_))),
            i < 6,
            "case {i}: {last:?}"
        );
    }
}

#[test]
fn the_counter_works() {
    let before = allocs();
    let v = std::hint::black_box(vec![1u8; 64]);
    assert!(allocs() > before);
    drop(v);
}

fn header(x: u16, y: u16, w: u16, h: u16, enc: i32) -> Vec<u8> {
    [
        &x.to_be_bytes()[..],
        &y.to_be_bytes(),
        &w.to_be_bytes(),
        &h.to_be_bytes(),
        &enc.to_be_bytes(),
    ]
    .concat()
}

#[test]
fn no_allocation_while_decoding_updates() {
    // Built before counting: one update with every encoding, a bell, discarded clipboard text, a resize.
    let mut raw = header(0, 0, 32, 32, encoding::RAW);
    raw.extend((0..32 * 32 * 4).map(|i| i as u8));
    let mut copy = header(32, 0, 32, 32, encoding::COPY_RECT);
    copy.extend_from_slice(&[0, 0, 0, 0]);
    let mut rre = header(0, 32, 32, 32, encoding::RRE);
    rre.extend_from_slice(&[0, 0, 0, 1, 1, 2, 3, 0, 4, 5, 6, 0, 0, 1, 0, 1, 0, 9, 0, 9]);
    let mut hex = header(32, 32, 32, 32, encoding::HEXTILE);
    hex.extend_from_slice(&[2 | 4 | 8, 1, 1, 1, 0, 2, 2, 2, 0, 1, 0x11, 0x33]);
    hex.extend_from_slice(&[1]);
    hex.extend((0..16 * 16 * 4).map(|i| i as u8));
    hex.extend_from_slice(&[2, 7, 7, 7, 0, 0]);
    let mut z = flate2::Compress::new(flate2::Compression::default(), true);
    // Plain RLE: one colour, a run of 1 + 16 * 255 + 15 = 4096 pixels.
    let plain: Vec<u8> = [&[
        128u8, 1, 2, 3, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
        255, 15,
    ][..]]
    .concat();
    let mut packed = Vec::with_capacity(1024);
    z.compress_vec(&plain, &mut packed, flate2::FlushCompress::Sync)
        .unwrap();
    let mut zrle = header(64, 0, 64, 64, encoding::ZRLE);
    zrle.extend_from_slice(&(packed.len() as u32).to_be_bytes());
    zrle.extend_from_slice(&packed);
    let mut stream = vec![0, 0, 0, 5];
    for r in [&raw, &copy, &rre, &hex, &zrle] {
        stream.extend_from_slice(r);
    }
    stream.push(2);
    stream.extend_from_slice(&[3, 0, 0, 0, 0, 0, 0, 3, b'a', b'b', b'c']);
    stream.extend_from_slice(&[0, 0, 0, 1]);
    stream.extend_from_slice(&header(0, 0, 100, 50, encoding::DESKTOP_SIZE));

    let mut dec = Decoder::new(
        128,
        64,
        Limits {
            max_width: 4096,
            max_height: 4096,
            max_pixels: 4096 * 4096,
        },
        &ENCODINGS,
    )
    .unwrap();
    dec.requested_update();
    let mut pixels = vec![0u8; 128 * 64 * 4];
    let mut events = Vec::with_capacity(64);
    let before = allocs();
    for chunk in stream.chunks(7) {
        let mut data = chunk;
        loop {
            let mut canvas = Canvas::new(128, 64, &mut pixels).unwrap();
            let fed = dec.feed(data, &mut canvas).unwrap();
            data = &data[fed.consumed..];
            match fed.event {
                Some(e) => events.push(e),
                None => break,
            }
            if matches!(events.last(), Some(Event::Resize { .. })) {
                break;
            }
        }
    }
    let n = allocs() - before;
    assert_eq!(n, 0, "decoding allocated {n} times");
    assert_eq!(events.len(), 9, "{events:?}");
    assert_eq!(
        events.last(),
        Some(&Event::Resize {
            width: 100,
            height: 50
        })
    );
}

/// The clipboard on (rfbproto.rst "ServerCutText"): the text goes into the caller's buffer, made once before, so
/// keeping it allocates nothing either, up to the 1 MiB cap and across a second text that replaces the first.
#[test]
fn no_allocation_while_keeping_clipboard_text() {
    let cut = |text: &[u8]| {
        let mut v = vec![3u8, 0, 0, 0];
        v.extend_from_slice(&(text.len() as u32).to_be_bytes());
        v.extend_from_slice(text);
        v
    };
    let big = vec![b'z'; MAX_CUT_TEXT as usize];
    let mut stream = cut(b"first");
    stream.extend(cut(&big));
    stream.extend(cut(b""));
    stream.push(2);
    let mut dec = Decoder::new(
        8,
        8,
        Limits {
            max_width: 64,
            max_height: 64,
            max_pixels: 64 * 64,
        },
        &ENCODINGS,
    )
    .unwrap();
    let mut pixels = vec![0u8; 8 * 8 * 4];
    let mut buf = CutBuffer::new();
    let mut events = Vec::with_capacity(16);
    let mut lens = Vec::with_capacity(16);
    let before = allocs();
    for chunk in stream.chunks(4093) {
        let mut data = chunk;
        loop {
            let mut canvas = Canvas::new(8, 8, &mut pixels).unwrap();
            let fed = dec.feed_cut(data, &mut canvas, Some(&mut buf)).unwrap();
            data = &data[fed.consumed..];
            match fed.event {
                Some(e) => {
                    lens.push(buf.text().len());
                    events.push(e);
                }
                None => break,
            }
        }
    }
    let n = allocs() - before;
    assert_eq!(n, 0, "keeping clipboard text allocated {n} times");
    assert_eq!(
        events,
        [
            Event::CutText { len: 5, kept: true },
            Event::CutText {
                len: MAX_CUT_TEXT,
                kept: true
            },
            Event::CutText { len: 0, kept: true },
            Event::Bell
        ]
    );
    assert_eq!(lens, [5, MAX_CUT_TEXT as usize, 0, 0]);
}

/// The extended clipboard (rfbproto.rst "Extended Clipboard Pseudo-encoding"): caps, a notify and a provide of 1 MiB
/// of text, fed in small reads, allocate nothing: the text is inflated straight into the caller's buffer, by the
/// inflater the buffer made at `CutBuffer::new`, and resetting that inflater between provides allocates nothing either.
#[test]
fn no_allocation_while_keeping_extended_clipboard_text() {
    use myxterm_rfb::messages::{ENCODINGS_WITH_CLIPBOARD, ext_clipboard as ext};
    use myxterm_rfb::update::Provided;
    let msg = |flags: u32, payload: &[u8]| {
        let mut v = vec![3u8, 0, 0, 0];
        v.extend_from_slice(&(-(4 + payload.len() as i32)).to_be_bytes());
        v.extend_from_slice(&flags.to_be_bytes());
        v.extend_from_slice(payload);
        v
    };
    let zlib = |text: &[u8]| {
        let mut data = (text.len() as u32).to_be_bytes().to_vec();
        data.extend_from_slice(text);
        let mut z = flate2::Compress::new(flate2::Compression::fast(), true);
        let mut out = Vec::with_capacity(data.len() + 4096);
        z.compress_vec(&data, &mut out, flate2::FlushCompress::Finish)
            .unwrap();
        out
    };
    let big: Vec<u8> = (0..MAX_CUT_TEXT).map(|i| b'a' + (i % 26) as u8).collect();
    let mut stream = msg(
        ext::CAPS | ext::REQUEST | ext::NOTIFY | ext::PROVIDE | ext::TEXT,
        &[0, 0, 0, 0],
    );
    stream.extend(msg(ext::NOTIFY | ext::TEXT, &[]));
    stream.extend(msg(ext::PROVIDE | ext::TEXT, &zlib(b"first")));
    stream.extend(msg(ext::PROVIDE | ext::TEXT, &zlib(&big)));
    stream.extend(msg(ext::PROVIDE | ext::HTML, b"never inflated"));
    stream.push(2);
    let mut dec = Decoder::new(
        8,
        8,
        Limits {
            max_width: 64,
            max_height: 64,
            max_pixels: 64 * 64,
        },
        &ENCODINGS_WITH_CLIPBOARD,
    )
    .unwrap();
    let mut pixels = vec![0u8; 8 * 8 * 4];
    let mut buf = CutBuffer::new();
    let mut events = Vec::with_capacity(16);
    let mut lens = Vec::with_capacity(16);
    let before = allocs();
    for chunk in stream.chunks(1021) {
        let mut data = chunk;
        loop {
            let mut canvas = Canvas::new(8, 8, &mut pixels).unwrap();
            let fed = dec.feed_cut(data, &mut canvas, Some(&mut buf)).unwrap();
            data = &data[fed.consumed..];
            match fed.event {
                Some(e) => {
                    lens.push(buf.text().len());
                    events.push(e);
                }
                None => break,
            }
        }
    }
    buf.wipe();
    let n = allocs() - before;
    assert_eq!(n, 0, "keeping extended clipboard text allocated {n} times");
    assert_eq!(
        events,
        [
            Event::ClipCaps {
                flags: ext::CAPS | ext::REQUEST | ext::NOTIFY | ext::PROVIDE | ext::TEXT,
                text_max: 0
            },
            Event::ClipNotify { text: true },
            Event::ClipProvide(Provided::Text { len: 5 }),
            Event::ClipProvide(Provided::Text { len: MAX_CUT_TEXT }),
            Event::ClipProvide(Provided::NoText),
            Event::Bell
        ]
    );
    assert_eq!(lens[2..4], [5, MAX_CUT_TEXT as usize]);
    assert!(buf.text().is_empty());
}
