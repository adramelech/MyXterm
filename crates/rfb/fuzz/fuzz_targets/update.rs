//! The update decoder on arbitrary server bytes. Byte 0 and 1 pick the desktop size (1-64 each), byte 2 the read
//! size; the rest is the server. Must never panic; a feed never takes more than it was given and, without an event,
//! takes everything; and the result (pixels, events, error) is the same whether the bytes come whole or in reads.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_rfb::clipboard;
use myxterm_rfb::messages::encodings;
use myxterm_rfb::update::{Canvas, DecodeError, Decoder, Event, Limits};

const LIMITS: Limits = Limits {
    max_width: 256,
    max_height: 256,
    max_pixels: 256 * 128,
};

fn decode(
    w: u16,
    h: u16,
    server: &[u8],
    read: usize,
) -> (Vec<u8>, Vec<Event>, Option<DecodeError>) {
    let mut dec = Decoder::new(w, h, LIMITS, &encodings(true, true)).expect("encodings fit");
    dec.requested_update();
    dec.keep_cut_text();
    let mut size = (w, h);
    let mut pixels = vec![0u8; usize::from(w) * usize::from(h) * 4];
    let mut events = Vec::new();
    for chunk in server.chunks(read).chain(std::iter::once(&[][..])) {
        let mut data = chunk;
        loop {
            let mut canvas =
                Canvas::new(size.0, size.1, &mut pixels).expect("canvas of the decoder's size");
            match dec.feed(data, &mut canvas) {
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
                        Some(e) => {
                            if matches!(e, Event::CutText { kept: true, .. }) {
                                let _ = clipboard::parse(dec.cut_text());
                            }
                            events.push(e);
                        }
                        None => {
                            assert!(data.is_empty(), "no event, bytes left");
                            break;
                        }
                    }
                }
                Err(e) => {
                    let mut canvas = Canvas::new(size.0, size.1, &mut pixels).expect("same size");
                    assert_eq!(dec.feed(b"x", &mut canvas), Err(e), "poisoned");
                    return (pixels, events, Some(e));
                }
            }
        }
    }
    (pixels, events, None)
}

fuzz_target!(|data: &[u8]| {
    let [w, h, read, server @ ..] = data else {
        return;
    };
    let (w, h) = (u16::from(w % 64) + 1, u16::from(h % 64) + 1);
    let whole = decode(w, h, server, server.len().max(1));
    let split = decode(w, h, server, usize::from(*read % 17) + 1);
    assert_eq!(whole, split, "split invariance");
});
