//! The update decoder on arbitrary server bytes. Byte 0 and 1 pick the desktop size (1-64 each); byte 2's low six
//! bits pick the read size, its top bit the clipboard: on, the decoder asks for the extended clipboard
//! (rfbproto.rst "Extended Clipboard Pseudo-encoding") and gets a `CutBuffer`, unless bit 6 is set too (the
//! encoding asked for, no buffer: every message is drained). The rest is the server. Must never panic; a feed
//! never takes more than it was given and, without an event, takes everything; and the result (pixels, events,
//! clipboard text, error) is the same whether the bytes come whole or in reads.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_rfb::messages::{ENCODINGS, ENCODINGS_WITH_CLIPBOARD};
use myxterm_rfb::update::{
    Canvas, CutBuffer, DecodeError, Decoder, Event, Limits, MAX_CUT_TEXT, Provided,
};

const LIMITS: Limits = Limits {
    max_width: 256,
    max_height: 256,
    max_pixels: 256 * 128,
};

type Outcome = (Vec<u8>, Vec<Event>, Vec<Vec<u8>>, Option<DecodeError>);

fn decode(w: u16, h: u16, server: &[u8], read: usize, clipboard: bool, buffer: bool) -> Outcome {
    let encodings: &[i32] = if clipboard {
        &ENCODINGS_WITH_CLIPBOARD
    } else {
        &ENCODINGS
    };
    let mut dec = Decoder::new(w, h, LIMITS, encodings).expect("encodings fit");
    dec.requested_update();
    let mut cut = (clipboard && buffer).then(CutBuffer::new);
    let mut size = (w, h);
    let mut pixels = vec![0u8; usize::from(w) * usize::from(h) * 4];
    let mut events = Vec::new();
    let mut texts = Vec::new();
    for chunk in server.chunks(read).chain(std::iter::once(&[][..])) {
        let mut data = chunk;
        loop {
            let mut canvas =
                Canvas::new(size.0, size.1, &mut pixels).expect("canvas of the decoder's size");
            match dec.feed_cut(data, &mut canvas, cut.as_mut()) {
                Ok(fed) => {
                    assert!(
                        fed.consumed <= data.len(),
                        "took {} of {}",
                        fed.consumed,
                        data.len()
                    );
                    data = &data[fed.consumed..];
                    match fed.event {
                        Some(Event::Resize { width, height }) => {
                            assert!(width > 0 && height > 0 && width <= 256 && height <= 256);
                            assert_eq!(dec.size(), (width, height));
                            size = (width, height);
                            pixels = vec![0u8; usize::from(width) * usize::from(height) * 4];
                            events.push(Event::Resize { width, height });
                        }
                        Some(Event::Damage(r)) => {
                            assert!(u32::from(r.x) + u32::from(r.width) <= u32::from(size.0));
                            assert!(u32::from(r.y) + u32::from(r.height) <= u32::from(size.1));
                            events.push(Event::Damage(r));
                        }
                        Some(e @ (Event::CutText { .. } | Event::ClipProvide(_))) => {
                            let text = cut.as_ref().map(|b| b.text().to_vec()).unwrap_or_default();
                            assert!(text.len() <= MAX_CUT_TEXT as usize);
                            if let Event::ClipProvide(Provided::Text { len }) = e {
                                assert_eq!(text.len(), len as usize, "exactly the declared size");
                            }
                            texts.push(text);
                            events.push(e);
                        }
                        Some(e) => events.push(e),
                        None => {
                            assert!(data.is_empty(), "no event, bytes left");
                            break;
                        }
                    }
                }
                Err(e) => {
                    let mut canvas = Canvas::new(size.0, size.1, &mut pixels).expect("same size");
                    assert_eq!(dec.feed(b"x", &mut canvas), Err(e), "poisoned");
                    return (pixels, events, texts, Some(e));
                }
            }
        }
    }
    (pixels, events, texts, None)
}

fuzz_target!(|data: &[u8]| {
    let [w, h, read, server @ ..] = data else {
        return;
    };
    let (w, h) = (u16::from(w % 64) + 1, u16::from(h % 64) + 1);
    let clipboard = read & 0x80 != 0;
    let buffer = read & 0x40 == 0;
    let whole = decode(w, h, server, server.len().max(1), clipboard, buffer);
    let split = decode(
        w,
        h,
        server,
        usize::from((read & 0x3F) % 17) + 1,
        clipboard,
        buffer,
    );
    assert_eq!(whole, split, "split invariance");
});
