//! What a guest says, arbitrary bytes. Byte 0 picks the read size. Never panics; a feed takes no more than it was
//! given and, when it tells nothing, all of it; the result is the same however the bytes are cut; an error stays.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_rfb_server::{FromGuest, ReadError, Reader};

fn read(bytes: &[u8], cut: usize) -> (Vec<FromGuest>, Option<ReadError>) {
    let mut r = Reader::new();
    let mut said = Vec::new();
    for mut chunk in bytes.chunks(cut) {
        loop {
            match r.feed(chunk) {
                Ok(fed) => {
                    assert!(fed.consumed <= chunk.len());
                    chunk = &chunk[fed.consumed..];
                    match fed.said {
                        Some(s) => said.push(s),
                        None => {
                            assert!(chunk.is_empty(), "nothing told, bytes left");
                            break;
                        }
                    }
                }
                Err(e) => {
                    assert_eq!(r.feed(b"x"), Err(e));
                    return (said, Some(e));
                }
            }
        }
    }
    (said, None)
}

fuzz_target!(|data: &[u8]| {
    let [cut, bytes @ ..] = data else { return };
    let whole = read(bytes, bytes.len().max(1));
    assert_eq!(
        whole,
        read(bytes, usize::from(cut % 23) + 1),
        "split invariance"
    );
});
