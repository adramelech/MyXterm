//! Once a guest has had its first pictures, reading it and sending it more allocates nothing.
#![allow(clippy::arithmetic_side_effects)]

use myxterm_alloc_count::{serial, start};
use myxterm_picture::{Board, Damage, Rect, View};
use myxterm_rfb::messages::{encoding, key_event, set_encodings, update_request};
use myxterm_rfb_server::{FromGuest, Guest, Reader, Scene};

#[global_allocator]
static GLOBAL: myxterm_alloc_count::Counting = myxterm_alloc_count::Counting;

const W: u16 = 640;
const H: u16 = 300;

#[test]
fn a_warm_guest_costs_no_allocation() {
    let mut s = serial();
    for e in [encoding::RAW, encoding::HEXTILE, encoding::ZRLE] {
        let mut board = Board::new(W, H).unwrap();
        let mut damage = Damage::new(W, H).unwrap();
        let mut guest = Guest::new(W, H).unwrap();
        let mut reader = Reader::new();
        let (list, n) = set_encodings(&[e, encoding::COPY_RECT]).unwrap();
        let said = reader.feed(&list[..n]).unwrap().said;
        let Some(FromGuest::Encodings(w)) = said else {
            panic!()
        };
        guest.wants(w);
        // Noise needs the most room: Raw's size, and a bit more for ZRLE.
        let mut out = Vec::with_capacity(usize::from(W) * usize::from(H) * 5);
        let mut pixels = vec![0u8; usize::from(W) * usize::from(H) * 4];
        let whole = [Rect::new(0, 0, W, H)];
        let mut seed = 1u32;
        let mut turn = |measure: bool, s: &mut myxterm_alloc_count::Serial| {
            for (i, p) in pixels.iter_mut().enumerate() {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *p = if i % 9 < 4 { (seed >> 24) as u8 } else { 3 };
            }
            let ask = update_request(true, 0, 0, W, H);
            let key = key_event(true, 65);
            let m = measure.then(|| start(s));
            let view = View::new(W, H, usize::from(W) * 4, &pixels).unwrap();
            damage.clear();
            board.take(&view, &whole, &mut damage);
            guest.changed(&[], &damage);
            assert!(reader.feed(&key).unwrap().said.is_some());
            let Some(FromGuest::Request(r)) = reader.feed(&ask).unwrap().said else {
                panic!()
            };
            guest.ask(r);
            out.clear();
            let mut more = guest.begin(&mut out).unwrap();
            assert!(more);
            while more {
                let scene = Scene {
                    view: board.view(),
                    pointer: None,
                };
                more = guest.piece(&scene, &mut out).unwrap();
            }
            m.map(|m| m.stop().total())
        };
        turn(false, &mut s);
        turn(false, &mut s);
        for _ in 0..5 {
            assert_eq!(turn(true, &mut s), Some(0), "encoding {e}");
        }
    }
}
