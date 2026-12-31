//! The sign-in, arbitrary bytes. Byte 0 picks the kind, what the password check and the person say, and the read size.
//! Never panics; the same however the bytes are cut; nobody comes in without both a right password and a yes; and what
//! is written stays short.

#![no_main]

use libfuzzer_sys::fuzz_target;
use myxterm_rfb_server::handshake::{Handshake, Offer, Refused, Step};

fn sign_in(
    offer: Offer,
    bytes: &[u8],
    cut: usize,
    right: bool,
    yes: bool,
) -> (Vec<u8>, Result<Step, Refused>) {
    let mut out = Vec::new();
    let mut hs = Handshake::new(offer, [7; 16], &mut out);
    let mut last = Step::NeedMore;
    for mut chunk in bytes.chunks(cut) {
        loop {
            let (n, step) = match hs.feed(chunk, &mut out) {
                Ok(v) => v,
                Err(e) => {
                    assert_eq!(hs.feed(b"x", &mut out), Err(e));
                    return (out, Err(e));
                }
            };
            assert!(n <= chunk.len());
            chunk = &chunk[n..];
            last = step;
            let ok = match step {
                Step::NeedMore => {
                    assert!(chunk.is_empty());
                    break;
                }
                Step::StartTls => hs.tls_done(0),
                Step::Check => {
                    if let Some((name, password)) = hs.given() {
                        assert!(name.len() <= 64 && password.len() <= 64);
                    }
                    let _ = hs.response_fits(b"password");
                    hs.checked(right, &mut out)
                }
                Step::Ask => hs.answer(yes, &mut out),
                Step::Init => {
                    assert!(right && yes);
                    hs.init(80, 60, &mut out).expect("a size");
                    return (out, Ok(step));
                }
            };
            if let Err(e) = ok {
                return (out, Err(e));
            }
        }
    }
    (out, Ok(last))
}

fuzz_target!(|data: &[u8]| {
    let [pick, bytes @ ..] = data else { return };
    let offer = if pick & 1 == 0 {
        Offer::Password
    } else {
        Offer::X509Plain
    };
    let (right, yes) = (pick & 2 == 0, pick & 4 == 0);
    let whole = sign_in(offer, bytes, bytes.len().max(1), right, yes);
    assert_eq!(
        whole,
        sign_in(offer, bytes, usize::from(pick >> 3) + 1, right, yes)
    );
    assert!(whole.0.len() < 200);
});
