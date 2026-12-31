//! Hostile guests: what they say is read the same however it is cut, never further than allowed, and never panics.
#![allow(clippy::arithmetic_side_effects)]

use myxterm_picture::Rect;
use myxterm_rfb::PixelFormat;
use myxterm_rfb::messages::{
    ENCODINGS, key_event, pointer_event, set_encodings, set_pixel_format, update_request,
};
use myxterm_rfb_server::reader::{MAX_ENCODINGS, MAX_TEXT, Pixels};
use myxterm_rfb_server::{BadFormat, Format, FromGuest, ReadError, Reader, Request, Wants};
use proptest::prelude::*;

fn read(bytes: &[u8], cut: usize) -> (Vec<FromGuest>, Option<ReadError>) {
    let mut r = Reader::new();
    let mut said = Vec::new();
    for mut chunk in bytes.chunks(cut.max(1)) {
        loop {
            match r.feed(chunk) {
                Ok(fed) => {
                    assert!(fed.consumed <= chunk.len());
                    chunk = &chunk[fed.consumed..];
                    match fed.said {
                        Some(s) => said.push(s),
                        None => {
                            assert!(chunk.is_empty());
                            break;
                        }
                    }
                }
                Err(e) => {
                    assert_eq!(r.feed(&[3; 40]), Err(e), "an error stays");
                    return (said, Some(e));
                }
            }
        }
    }
    (said, None)
}

fn text(len: u32, there: usize) -> Vec<u8> {
    let mut b = vec![6, 0, 0, 0];
    b.extend(len.to_be_bytes());
    b.extend(vec![b'a'; there]);
    b
}

#[test]
fn what_our_own_client_says() {
    let (list, n) = set_encodings(&ENCODINGS).unwrap();
    let bytes = [
        &set_pixel_format(&PixelFormat::BGRX32)[..],
        &list[..n],
        &update_request(false, 1, 2, 3, 4),
        &update_request(true, 0, 0, 640, 480),
        &key_event(true, 0xff0d),
        &pointer_event(5, 300, 7),
        &text(3, 3),
        &text(0, 0),
        &key_event(false, 0xff0d),
    ]
    .concat();
    let expected = vec![
        FromGuest::Format(Box::new(Format::native())),
        FromGuest::Encodings(Wants {
            pixels: Some(Pixels::Zrle),
            copy: true,
            resize: true,
        }),
        FromGuest::Request(Request {
            whole: true,
            area: Rect::new(1, 2, 3, 4),
        }),
        FromGuest::Request(Request {
            whole: false,
            area: Rect::new(0, 0, 640, 480),
        }),
        FromGuest::Key {
            down: true,
            sym: 0xff0d,
        },
        FromGuest::Pointer {
            buttons: 5,
            x: 300,
            y: 7,
        },
        FromGuest::Text { len: 3 },
        FromGuest::Text { len: 0 },
        FromGuest::Key {
            down: false,
            sym: 0xff0d,
        },
    ];
    for cut in 1..=bytes.len() {
        assert_eq!(read(&bytes, cut), (expected.clone(), None), "cut {cut}");
    }
}

#[test]
fn what_ends_a_connection() {
    // Fence, continuous updates, size, file transfer (two kinds), restart, QEMU, Tight's own, and a web page.
    for kind in [1, 7, 8, 150, 248, 250, 251, 252, 255, b'G', b'P'] {
        assert_eq!(
            read(&[kind; 30], 7),
            (vec![], Some(ReadError::Unknown(kind)))
        );
    }
    assert_eq!(
        read(&text(MAX_TEXT + 1, 0), 3).1,
        Some(ReadError::TextTooLong(MAX_TEXT + 1))
    );
    // The extended clipboard's negative lengths, down to the smallest.
    for len in [-20i32 as u32, u32::MAX, i32::MIN as u32] {
        assert_eq!(read(&text(len, 20), 3).1, Some(ReadError::TextTooLong(len)));
    }
    let mut many = vec![2, 0];
    many.extend((MAX_ENCODINGS + 1).to_be_bytes());
    assert_eq!(
        read(&many, 9).1,
        Some(ReadError::TooManyEncodings(MAX_ENCODINGS + 1))
    );
    let mut bad = set_pixel_format(&PixelFormat::BGRX32);
    bad[4] = 24;
    assert_eq!(read(&bad, 9).1, Some(ReadError::Format(BadFormat::Size)));
}

#[test]
fn long_messages_leave_nothing_behind() {
    let mut list = vec![2, 0];
    list.extend(MAX_ENCODINGS.to_be_bytes());
    list.extend((0..MAX_ENCODINGS).flat_map(|i| (i32::from(i) + 100).to_be_bytes()));
    assert_eq!(
        read(&list, 1000).0,
        [FromGuest::Encodings(Wants::default())]
    );
    let all = text(MAX_TEXT, MAX_TEXT as usize);
    assert_eq!(read(&all, 4096).0, [FromGuest::Text { len: MAX_TEXT }]);
    assert!(std::mem::size_of::<Reader>() < 80);
}

#[test]
fn within_a_message() {
    let mut r = Reader::new();
    assert!(!r.within());
    r.feed(&[4]).unwrap();
    assert!(r.within());
    r.feed(&[1, 0, 0, 0, 0, 0]).unwrap();
    assert!(r.within());
    assert!(r.feed(&[65]).unwrap().said.is_some());
    assert!(!r.within());
    r.feed(&text(5, 2)).unwrap();
    assert!(r.within());
}

fn message() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        any::<[u8; 16]>().prop_map(|b| [&[0, 0, 0, 0][..], &b].concat()),
        Just(set_pixel_format(&PixelFormat::BGRX32).to_vec()),
        prop::collection::vec(prop_oneof![-320i32..20, any::<i32>()], 0..20).prop_map(|l| {
            let mut b = vec![2, 9];
            b.extend((l.len() as u16).to_be_bytes());
            b.extend(l.iter().flat_map(|e| e.to_be_bytes()));
            b
        }),
        any::<[u8; 9]>().prop_map(|b| [&[3][..], &b].concat()),
        any::<[u8; 7]>().prop_map(|b| [&[4][..], &b].concat()),
        any::<[u8; 5]>().prop_map(|b| [&[5][..], &b].concat()),
        (0usize..40, 0usize..40).prop_map(|(len, there)| text(len as u32, there)),
        prop::collection::vec(any::<u8>(), 0..12),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2000, ..ProptestConfig::default() })]

    #[test]
    fn the_cut_makes_no_difference(messages in prop::collection::vec(message(), 0..12), cut in 1usize..50) {
        let bytes = messages.concat();
        prop_assert_eq!(read(&bytes, usize::MAX), read(&bytes, cut));
    }
}
