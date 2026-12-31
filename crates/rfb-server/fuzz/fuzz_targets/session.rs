//! A guest's bytes against a screen that changes after each of its messages, with moves, a pointer and new sizes. The
//! first four bytes pick the size and the changes. The server never panics, stays within its limits, and what it sends
//! is read by the fake guest of the tests without a complaint; when the guest is through, it shows the screen.

#![no_main]

#[path = "../../tests/fake/mod.rs"]
mod fake;

use fake::Fake;
use libfuzzer_sys::fuzz_target;
use myxterm_picture::{Board, Damage, Move, Placed, Pointer, Rect, View};
use myxterm_rfb::PixelFormat;
use myxterm_rfb_server::reader::Request;
use myxterm_rfb_server::{FromGuest, Guest, Reader, Scene};

fuzz_target!(|data: &[u8]| {
    let [w, h, seed, more, bytes @ ..] = data else {
        return;
    };
    let mut bytes = bytes;
    let (w, h) = (u16::from(*w) + 1, u16::from(*h) + 1);
    let mut state = u32::from(*seed) << 8 | u32::from(*more) | 1 << 16;
    let mut next = |max: u16| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        ((state >> 16) % u32::from(max.max(1))) as u16
    };
    let mut reader = Reader::new();
    let (Some(mut board), Some(mut damage), Some(mut guest)) =
        (Board::new(w, h), Damage::new(w, h), Guest::new(w, h))
    else {
        return;
    };
    let mut fake = Fake::new(w, h);
    let shape = Pointer::new(7, 9, (1, 1), vec![0x80; 7 * 9 * 4].into()).expect("a pointer");
    let mut out = Vec::new();
    let mut at = None;
    // The format as it came, for the fake guest.
    for _ in 0..64 {
        let before = bytes;
        let Ok(fed) = reader.feed(bytes) else { return };
        bytes = &bytes[fed.consumed..];
        let mut pf: Option<PixelFormat> = None;
        match fed.said {
            None => break,
            Some(FromGuest::Format(f)) => {
                let raw: [u8; 16] = before[fed.consumed - 16..fed.consumed]
                    .try_into()
                    .expect("whole message");
                pf = Some(PixelFormat::decode(&raw));
                guest.format(f);
            }
            Some(FromGuest::Encodings(w)) => guest.wants(w),
            Some(FromGuest::Request(r)) => guest.ask(r),
            Some(FromGuest::Pointer { x, y, .. }) => {
                at = Some((i32::from(x), i32::from(y)));
                guest.pointer(at.map(|(x, y)| Placed {
                    pointer: &shape,
                    x,
                    y,
                }));
            }
            Some(FromGuest::Key { down, .. }) => {
                let (sw, sh) = board.size();
                if down && sw < 400 {
                    let (nw, nh) = (next(300) + 1, next(200) + 1);
                    board = Board::new(nw, nh).expect("a size");
                    damage = Damage::new(nw, nh).expect("a size");
                    guest.resized(nw, nh);
                } else {
                    let (x, y, tx, ty) = (next(sw), next(sh), next(sw), next(sh));
                    let m = Move {
                        x,
                        y,
                        to: Rect::new(tx, ty, next(sw - x.max(tx)) + 1, next(sh - y.max(ty)) + 1),
                    };
                    assert!(board.moved(&m));
                    damage.clear();
                    guest.changed(&[m], &damage);
                }
            }
            Some(FromGuest::Text { .. }) => {
                let (sw, sh) = board.size();
                let new: Vec<u8> = (0..usize::from(sw) * usize::from(sh) * 4)
                    .map(|i| ((i / 40) as u8).wrapping_mul(*seed))
                    .collect();
                damage.clear();
                let r = Rect::new(next(sw), next(sh), next(sw) + 1, next(sh) + 1);
                let view = View::new(sw, sh, usize::from(sw) * 4, &new).expect("a picture");
                board.take(&view, &[r], &mut damage);
                guest.changed(&[], &damage);
            }
        }
        let place = at.map(|(x, y)| Placed {
            pointer: &shape,
            x,
            y,
        });
        if pf.is_some() {
            fake.pf = pf.expect("a format");
            // Old pixels have the old format: a whole new picture.
            guest.ask(Request {
                whole: true,
                area: Rect::new(0, 0, u16::MAX, u16::MAX),
            });
        }
        send(&mut guest, &board, place, &mut out, &mut fake);
    }
    let place = at.map(|(x, y)| Placed {
        pointer: &shape,
        x,
        y,
    });
    for _ in 0..3 {
        guest.ask(Request {
            whole: false,
            area: Rect::new(0, 0, u16::MAX, u16::MAX),
        });
        send(&mut guest, &board, place, &mut out, &mut fake);
    }
    assert!(!guest.ready());
    fake.assert_shows(&board.view(), place);
});

fn send(
    guest: &mut Guest,
    board: &Board,
    pointer: Option<Placed<'_>>,
    out: &mut Vec<u8>,
    fake: &mut Fake,
) {
    out.clear();
    let mut more = guest.begin(out).expect("begins");
    while more {
        let scene = Scene {
            view: board.view(),
            pointer,
        };
        more = guest.piece(&scene, out).expect("goes on");
    }
    fake.reads(out);
    assert_eq!((fake.width as u16, fake.height as u16), guest.size());
}
