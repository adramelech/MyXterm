//! What a guest sees is what is on the screen: every encoding, many pixel formats, moves, the pointer, new sizes.
#![allow(clippy::arithmetic_side_effects)]

mod fake;

use fake::Fake;
use myxterm_picture::{Board, Damage, Move, Placed, Pointer, Rect, View};
use myxterm_rfb::PixelFormat;
use myxterm_rfb::messages::{ENCODINGS, encoding};
use myxterm_rfb::update::{Canvas, Decoder, Event, Limits};
use myxterm_rfb_server::{FromGuest, Guest, Reader, Scene};
use proptest::prelude::*;

fn formats() -> Vec<PixelFormat> {
    let f = |bits, depth, big, c: [(u16, u8); 3]| PixelFormat {
        bits_per_pixel: bits,
        depth,
        big_endian: big,
        true_colour: true,
        red_max: c[0].0,
        green_max: c[1].0,
        blue_max: c[2].0,
        red_shift: c[0].1,
        green_shift: c[1].1,
        blue_shift: c[2].1,
    };
    let mut table = f(8, 8, false, [(0, 0); 3]);
    table.true_colour = false;
    vec![
        PixelFormat::BGRX32,
        f(32, 24, true, [(255, 16), (255, 8), (255, 0)]),
        f(32, 24, false, [(255, 0), (255, 8), (255, 16)]),
        f(32, 24, true, [(255, 24), (255, 16), (255, 8)]),
        f(32, 24, false, [(255, 8), (255, 16), (255, 24)]),
        f(32, 32, false, [(255, 16), (255, 8), (255, 0)]),
        f(32, 30, false, [(1023, 20), (1023, 10), (1023, 0)]),
        f(16, 16, false, [(31, 11), (63, 5), (31, 0)]),
        f(16, 15, true, [(31, 10), (31, 5), (31, 0)]),
        f(8, 8, false, [(7, 0), (7, 3), (3, 6)]),
        f(8, 3, false, [(1, 2), (1, 1), (1, 0)]),
        table,
    ]
}

/// The server's side as the helper will have it: one reader, one guest, one board.
struct Server {
    board: Board,
    damage: Damage,
    reader: Reader,
    guest: Guest,
}

impl Server {
    fn new(w: u16, h: u16) -> Server {
        Server {
            board: Board::new(w, h).unwrap(),
            damage: Damage::new(w, h).unwrap(),
            reader: Reader::new(),
            guest: Guest::new(w, h).unwrap(),
        }
    }

    fn hears(&mut self, mut bytes: &[u8]) {
        loop {
            let fed = self.reader.feed(bytes).unwrap();
            bytes = &bytes[fed.consumed..];
            match fed.said {
                Some(FromGuest::Format(f)) => self.guest.format(f),
                Some(FromGuest::Encodings(w)) => self.guest.wants(w),
                Some(FromGuest::Request(r)) => self.guest.ask(r),
                Some(other) => panic!("{other:?}"),
                None => return assert!(bytes.is_empty()),
            }
        }
    }

    fn screen(&mut self, pixels: &[u8], moves: &[Move], changed: &[Rect]) {
        let (w, h) = self.board.size();
        let view = View::new(w, h, usize::from(w) * 4, pixels).unwrap();
        self.damage.clear();
        for m in moves {
            assert!(self.board.moved(m));
        }
        assert!(self.board.take(&view, changed, &mut self.damage));
        self.guest.changed(moves, &self.damage);
    }

    fn update(&mut self, pointer: Option<Placed<'_>>) -> Vec<u8> {
        let mut out = Vec::new();
        let mut more = self.guest.begin(&mut out).unwrap();
        while more {
            let scene = Scene {
                view: self.board.view(),
                pointer,
            };
            let before = out.len();
            more = self.guest.piece(&scene, &mut out).unwrap();
            assert!(out.len() - before <= usize::from(self.guest.size().0) * 64 * 4 * 2 + 1024);
        }
        out
    }
}

/// Pictures like a screen's: areas of one colour, text-like patterns, few colours, noise.
fn painted(w: u16, h: u16, seed: u64, kind: u8) -> Vec<u8> {
    let mut s = seed | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let palette: Vec<[u8; 4]> = (0..[1, 2, 3, 4, 5, 16, 17, 100, 127, 128][usize::from(kind) % 10])
        .map(|_| next().to_le_bytes()[..4].try_into().unwrap())
        .collect();
    let mut out = Vec::new();
    let mut run = 0u64;
    let mut px = [0; 4];
    while out.len() < usize::from(w) * usize::from(h) * 4 {
        if run == 0 {
            px = match kind / 10 {
                2 => next().to_le_bytes()[..4].try_into().unwrap(),
                _ => palette[next() as usize % palette.len()],
            };
            run = match kind / 10 {
                0 => next() % 700,
                1 => next() % 4,
                _ => next() % 3 / 2,
            };
        } else {
            run -= 1;
        }
        out.extend_from_slice(&px);
    }
    out
}

const ALL: [i32; 3] = [encoding::RAW, encoding::HEXTILE, encoding::ZRLE];

#[test]
fn every_encoding_in_every_format() {
    for pf in formats() {
        for e in ALL {
            for kind in 0..30 {
                let (w, h) = (150, 70);
                let mut s = Server::new(w, h);
                let mut c = Fake::new(w, h);
                s.hears(&c.says_format(pf));
                s.hears(&Fake::says_encodings(&[e]));
                s.hears(&c.asks(false));
                let screen = painted(w, h, u64::from(kind) * 77 + 5, kind);
                s.screen(&screen, &[], &[Rect::new(0, 0, w, h)]);
                c.reads(&s.update(None));
                c.assert_shows(&s.board.view(), None);
                assert_eq!(c.table.is_some(), !pf.true_colour);
                assert_eq!(c.seen.keys().copied().collect::<Vec<_>>(), [e]);
                // Nothing changed: nothing to say.
                s.hears(&c.asks(true));
                assert!(!s.guest.ready() && s.update(None).is_empty());
            }
        }
    }
}

/// Every rectangle is whole by itself, also where a block of the zlib stream ends just there: many lengths of noise,
/// which is what fills blocks.
#[test]
fn a_rectangle_never_waits_for_the_next() {
    let (w, h) = (640, 64);
    let mut s = Server::new(w, h);
    let mut c = Fake::new(w, h);
    s.hears(&Fake::says_encodings(&[encoding::ZRLE]));
    s.hears(&c.asks(false));
    c.reads(&s.update(None));
    for turn in 0..400u16 {
        s.hears(&c.asks(true));
        let part = Rect::new(0, 0, 40 + turn * 3 / 2, 64);
        s.screen(&painted(w, h, u64::from(turn) + 1, 29), &[], &[part]);
        c.reads(&s.update(None));
    }
    c.assert_shows(&s.board.view(), None);
}

/// MyXterm's own client reads it too, with its strict limits.
#[test]
fn our_own_client_reads_it() {
    let (w, h) = (300u16, 200u16);
    for e in ALL {
        let mut s = Server::new(w, h);
        let limits = Limits {
            max_width: 4000,
            max_height: 4000,
            max_pixels: 1 << 24,
        };
        let mut decoder = Decoder::new(w, h, limits, &ENCODINGS).unwrap();
        let mut pixels = vec![0u8; usize::from(w) * usize::from(h) * 4];
        s.hears(&Fake::says_encodings(&[e, encoding::COPY_RECT]));
        let whole = Rect::new(0, 0, w, h);
        for turn in 0..40u8 {
            s.hears(&Fake::new(w, h).asks(turn > 0));
            decoder.requested_update();
            let moves = [Move {
                x: 3,
                y: 40,
                to: Rect::new(3, 9, 250, 100),
            }];
            let screen = painted(w, h, u64::from(turn) + 1, turn);
            s.screen(&screen, &moves[..usize::from(turn % 2)], &[whole]);
            let bytes = s.update(None);
            let mut rest = &bytes[..];
            loop {
                let mut canvas = Canvas::new(w, h, &mut pixels).unwrap();
                let fed = decoder.feed(rest, &mut canvas).unwrap();
                rest = &rest[fed.consumed..];
                if fed.event == Some(Event::UpdateEnd) {
                    break;
                }
                assert!(fed.event.is_some() || !rest.is_empty());
            }
            assert!(rest.is_empty());
            let view = s.board.view();
            for y in 0..h {
                let mine = &pixels[usize::from(y) * usize::from(w) * 4..][..usize::from(w) * 4];
                for (a, b) in mine.chunks(4).zip(view.row(whole, y).chunks(4)) {
                    assert_eq!(a[..3], b[..3]);
                }
            }
        }
    }
}

#[test]
fn a_window_that_moves_costs_few_bytes() {
    let (w, h) = (640, 400);
    let mut s = Server::new(w, h);
    let mut c = Fake::new(w, h);
    s.hears(&Fake::says_encodings(&[
        encoding::ZRLE,
        encoding::COPY_RECT,
    ]));
    s.hears(&c.asks(false));
    let screen = painted(w, h, 9, 29);
    s.screen(&screen, &[], &[Rect::new(0, 0, w, h)]);
    c.reads(&s.update(None));
    // Everything goes up by 16 rows; the last 16 are new.
    let m = Move {
        x: 0,
        y: 16,
        to: Rect::new(0, 0, w, h - 16),
    };
    let row = usize::from(w) * 4;
    let mut after = screen[16 * row..].to_vec();
    after.resize(screen.len(), 7);
    s.screen(&after, &[m], &[Rect::new(0, h - 16, w, 16)]);
    s.hears(&c.asks(true));
    let bytes = s.update(None);
    let whole = usize::from(w) * 64 * 4;
    assert!(bytes.len() < whole, "{} bytes", bytes.len());
    assert_eq!(c.seen.get(&encoding::COPY_RECT), None);
    c.reads(&bytes);
    assert_eq!(c.seen.get(&encoding::COPY_RECT), Some(&1));
    c.assert_shows(&s.board.view(), None);
}

/// A guest that shows the screen and may be told to copy; and the pointer it sees.
fn copying(at: Option<Placed<'_>>) -> (Server, Fake) {
    let (w, h) = (640, 400);
    let mut s = Server::new(w, h);
    let mut c = Fake::new(w, h);
    s.hears(&Fake::says_encodings(&[
        encoding::ZRLE,
        encoding::COPY_RECT,
    ]));
    s.guest.pointer(at);
    s.hears(&c.asks(false));
    s.screen(&painted(w, h, 9, 29), &[], &[Rect::new(0, 0, w, h)]);
    c.reads(&s.update(at));
    s.hears(&c.asks(true));
    (s, c)
}

/// The guest's picture has the pointer in it: a copy from under it would leave a second one behind.
#[test]
fn a_move_from_under_the_pointer_is_no_copy() {
    let pointer = Pointer::new(20, 12, (3, 3), painted(20, 12, 4, 22).into()).unwrap();
    let at = Some(Placed {
        pointer: &pointer,
        x: 50,
        y: 50,
    });
    for (x, copies) in [(20, None), (300, Some(&1))] {
        let (mut s, mut c) = copying(at);
        let to = Rect::new(400, 200, 100, 100);
        s.screen(&[0; 640 * 400 * 4], &[Move { x, y: 20, to }], &[]);
        c.reads(&s.update(at));
        assert_eq!(c.seen.get(&encoding::COPY_RECT), copies);
        c.assert_shows(&s.board.view(), at);
    }
}

/// The rest of an update shows the screen as it is by then: a copy after it could be of pixels that came later.
#[test]
fn a_move_during_an_update_is_no_copy() {
    let (mut s, mut c) = copying(None);
    let whole = Rect::new(0, 0, 640, 400);
    s.screen(&painted(640, 400, 10, 29), &[], &[whole]);
    let mut out = Vec::new();
    assert!(s.guest.begin(&mut out).unwrap());
    let scene = Scene {
        view: s.board.view(),
        pointer: None,
    };
    assert!(s.guest.piece(&scene, &mut out).unwrap());
    // From a part that was not sent yet to one that was, and then that part changes.
    let to = Rect::new(0, 0, 300, 60);
    let black = [0; 640 * 400 * 4];
    s.screen(&black, &[Move { x: 0, y: 300, to }], &[]);
    s.screen(&black, &[], &[Rect::new(0, 300, 300, 60)]);
    out.extend(s.update(None));
    c.reads(&out);
    s.hears(&c.asks(true));
    c.reads(&s.update(None));
    assert_eq!(c.seen.get(&encoding::COPY_RECT), None);
    c.assert_shows(&s.board.view(), None);
}

#[test]
fn a_new_size_goes_alone_and_an_old_guest_sees_grey() {
    let (w, h) = (200, 100);
    for follows in [true, false] {
        let mut s = Server::new(w, h);
        let mut c = Fake::new(w, h);
        let list = [encoding::ZRLE, encoding::DESKTOP_SIZE];
        s.hears(&Fake::says_encodings(&list[..1 + usize::from(follows)]));
        s.hears(&c.asks(false));
        c.reads(&s.update(None));
        s.hears(&c.asks(true));
        assert!(!s.guest.ready());
        let (nw, nh) = (150, 130);
        s.board = Board::new(nw, nh).unwrap();
        s.damage = Damage::new(nw, nh).unwrap();
        s.guest.resized(nw, nh);
        s.screen(&painted(nw, nh, 3, 5), &[], &[Rect::new(0, 0, nw, nh)]);
        assert!(s.guest.ready());
        let bytes = s.update(None);
        c.reads(&bytes);
        if follows {
            assert_eq!(bytes.len(), 4 + 12);
            assert_eq!((c.width, c.height), (150, 130));
            assert_eq!(s.guest.size(), (150, 130));
            assert!(!s.guest.ready());
            s.hears(&c.asks(true));
            c.reads(&s.update(None));
        } else {
            assert_eq!(s.guest.size(), (200, 100));
        }
        c.assert_shows(&s.board.view(), None);
    }
}

#[derive(Clone, Debug)]
enum Turn {
    /// Moves (source, target) and changed places of the next picture.
    Screen(Vec<(u16, u16, Rect)>, Vec<Rect>, u8),
    Pointer(Option<(i32, i32)>),
    Ask(bool),
    /// Sends one update, or only its first pieces.
    Send(u8),
    Encodings(Vec<i32>),
    Format(usize),
}

fn part(w: u16, h: u16) -> impl Strategy<Value = Rect> {
    (0..w, 0..h, 1..=w, 1..=h)
        .prop_map(move |(x, y, a, b)| Rect::new(x, y, a.min(w - x), b.min(h - y)))
}

const W: u16 = 170;
const H: u16 = 140;

fn turn() -> impl Strategy<Value = Turn> {
    let moves = prop::collection::vec((0..W, 0..H, part(W, H)), 0..3);
    prop_oneof![
        4 => (moves, prop::collection::vec(part(W, H), 0..3), 0u8..30)
            .prop_map(|(m, c, k)| Turn::Screen(m, c, k)),
        2 => prop::option::of((-20i32..200, -20i32..160)).prop_map(Turn::Pointer),
        3 => prop::bool::weighted(0.9).prop_map(Turn::Ask),
        4 => prop_oneof![3 => Just(u8::MAX), 1 => 0u8..4].prop_map(Turn::Send),
        1 => Just(vec![encoding::ZRLE, encoding::COPY_RECT]).prop_shuffle().prop_map(Turn::Encodings),
        1 => prop::sample::select(vec![
            vec![encoding::HEXTILE, encoding::COPY_RECT],
            vec![encoding::RAW],
            vec![encoding::ZRLE],
            vec![],
        ])
        .prop_map(Turn::Encodings),
        1 => (0..formats().len()).prop_map(Turn::Format),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 300, ..ProptestConfig::default() })]

    /// Whatever the screen, the pointer and the guest do, and also when the screen goes on changing while an update is
    /// under way: at the end the guest shows the screen.
    #[test]
    fn the_guest_always_catches_up(turns in prop::collection::vec(turn(), 1..40), seed in any::<u64>()) {
        let pointer = Pointer::new(20, 12, (3, 3), painted(20, 12, 4, 22).into()).unwrap();
        let mut s = Server::new(W, H);
        let mut c = Fake::new(W, H);
        s.hears(&Fake::says_encodings(&[encoding::ZRLE, encoding::COPY_RECT]));
        let mut at = None;
        let mut stream = Vec::new();
        let mut truth = vec![0u8; usize::from(W) * usize::from(H) * 4];
        let mut format_due = None;
        for (i, t) in turns.into_iter().enumerate() {
            let place = |at: Option<(i32, i32)>| at.map(|(x, y)| Placed { pointer: &pointer, x, y });
            match t {
                Turn::Screen(moves, changed, kind) => {
                    let moves: Vec<Move> = moves
                        .into_iter()
                        .map(|(x, y, r)| {
                            let to = Rect::new(r.x, r.y, r.width.min(W - x), r.height.min(H - y));
                            Move { x, y, to }
                        })
                        .collect();
                    let new = painted(W, H, seed ^ i as u64, kind);
                    s.screen(&new, &moves, &changed);
                    let _ = &mut truth;
                }
                Turn::Pointer(p) => {
                    at = p;
                    s.guest.pointer(place(at));
                }
                Turn::Ask(incremental) => {
                    let ask = c.asks(incremental);
                    s.hears(&ask);
                }
                Turn::Send(pieces) => {
                    // An update begun earlier goes on first.
                    let mut more = s.guest.begin(&mut stream).unwrap();
                    for _ in 0..pieces {
                        if !more {
                            break;
                        }
                        let scene = Scene { view: s.board.view(), pointer: place(at) };
                        more = s.guest.piece(&scene, &mut stream).unwrap();
                    }
                    if !more {
                        c.reads(&stream);
                        stream.clear();
                    }
                }
                Turn::Encodings(list) => s.hears(&Fake::says_encodings(&list)),
                Turn::Format(n) => format_due = Some(formats()[n]),
            }
            // As real programs do: a new format only between updates, and then a whole picture.
            if stream.is_empty() && let Some(pf) = format_due.take() {
                let says = c.says_format(pf);
                s.hears(&says);
                let ask = c.asks(false);
                s.hears(&ask);
            }
        }
        let place = at.map(|(x, y)| Placed { pointer: &pointer, x, y });
        for _ in 0..3 {
            stream.extend(s.update(place));
            c.reads(&stream);
            stream.clear();
            let ask = c.asks(true);
            s.hears(&ask);
        }
        prop_assert!(!s.guest.ready());
        c.assert_shows(&s.board.view(), place);
    }
}
