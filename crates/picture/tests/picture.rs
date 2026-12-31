#![allow(clippy::arithmetic_side_effects)]

use myxterm_picture::{Board, Damage, MAX_SIDE, Move, Placed, Pointer, Rect, TILE, View, size_ok};
use proptest::prelude::*;

fn noise(w: u16, h: u16, seed: u32) -> Vec<u8> {
    let mut s = seed | 1;
    (0..usize::from(w) * usize::from(h) * 4)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s as u8
        })
        .collect()
}

fn view(w: u16, h: u16, p: &[u8]) -> View<'_> {
    View::new(w, h, usize::from(w) * 4, p).unwrap()
}

fn whole(b: &Board) -> Vec<u8> {
    let (w, h) = b.size();
    let r = Rect::new(0, 0, w, h);
    (0..h).flat_map(|y| b.view().row(r, y).to_vec()).collect()
}

#[test]
fn sizes() {
    assert!(size_ok(1, 1) && size_ok(MAX_SIDE, 4320));
    assert!(!size_ok(0, 5) && !size_ok(5, 0) && !size_ok(MAX_SIDE + 1, 1) && !size_ok(8192, 4321));
    assert!(View::new(2, 2, 8, &[0; 16]).is_some());
    // The last row needs no padding.
    assert!(View::new(2, 2, 12, &[0; 20]).is_some());
    assert!(View::new(2, 2, 12, &[0; 19]).is_none());
    assert!(View::new(2, 2, 7, &[0; 16]).is_none());
    assert!(View::new(2, 2, usize::MAX, &[0; 16]).is_none());
}

#[test]
fn one_pixel_marks_one_tile() {
    let (w, h) = (200, 130);
    let mut board = Board::new(w, h).unwrap();
    let mut damage = Damage::new(w, h).unwrap();
    let mut new = whole(&board);
    new[(129 * 200 + 199) * 4] = 1;
    let all = [Rect::new(0, 0, w, h)];
    assert!(board.take(&view(w, h, &new), &all, &mut damage));
    let mut out = Vec::new();
    damage.take(all[0], &mut out);
    assert_eq!(out, [Rect::new(192, 128, 8, 2)]);
    assert!(damage.is_empty());
    // The same picture again: nothing.
    board.take(&view(w, h, &new), &all, &mut damage);
    assert!(damage.is_empty());
}

#[test]
fn runs_join_along_a_row_only() {
    let mut d = Damage::new(64 * 70, 64 * 3).unwrap();
    d.mark(Rect::new(64 * 62, 10, 64 * 4, 60));
    d.mark(Rect::new(0, 0, 1, 1));
    let mut out = Vec::new();
    d.take(Rect::new(0, 0, u16::MAX, u16::MAX), &mut out);
    assert_eq!(
        out,
        [
            Rect::new(0, 0, 64, 64),
            Rect::new(64 * 62, 0, 256, 64),
            Rect::new(64 * 62, 64, 256, 64),
        ]
    );
    assert!(out.len() <= d.most());
}

#[test]
fn the_pointer_is_cut_and_drawn() {
    let p = Pointer::new(
        2,
        2,
        (1, 1),
        [
            [1, 2, 3, 255],
            [255, 255, 255, 0],
            [0, 0, 0, 0],
            [255, 255, 255, 128],
        ]
        .concat()
        .into(),
    )
    .unwrap();
    let at = |x, y| Placed { pointer: &p, x, y };
    assert_eq!(at(0, 0).covers(10, 10), Rect::new(0, 0, 1, 1));
    assert_eq!(at(10, 10).covers(10, 10), Rect::new(9, 9, 1, 1));
    assert!(at(-5, 3).covers(10, 10).is_empty());
    assert!(at(i32::MIN, i32::MAX).covers(10, 10).is_empty());
    let mut tile = [10u8; 16];
    at(5, 5).draw(Rect::new(4, 4, 2, 2), &mut tile);
    assert_eq!(tile[..4], [1, 2, 3, 10]);
    assert_eq!(tile[4..8], [245, 245, 245, 10]);
    assert_eq!(tile[8..12], [10, 10, 10, 10]);
    assert_eq!(tile[12..], [133, 133, 133, 10]);
    // Half of it, on a tile that begins at its second column.
    let mut tile = [10u8; 16];
    at(5, 5).draw(Rect::new(5, 5, 2, 2), &mut tile);
    assert_eq!(tile[..4], [133, 133, 133, 10]);
    assert_eq!(tile[4..], [10; 12]);
    assert!(Pointer::new(2, 2, (2, 0), vec![0; 16].into()).is_none());
    assert!(Pointer::new(257, 1, (0, 0), vec![0; 257 * 4].into()).is_none());
}

fn any_rect() -> impl Strategy<Value = Rect> {
    let side = || prop_oneof![4 => 0u16..260, 1 => any::<u16>()];
    (side(), side(), side(), side()).prop_map(|(x, y, w, h)| Rect::new(x, y, w, h))
}

proptest! {
    /// Moves first, then what changed: the board is the new picture, and every pixel that differs from the old one
    /// lies in a marked tile or in a move's target.
    #[test]
    fn the_board_follows(
        w in 1u16..220, h in 1u16..150, a in any::<u32>(), b in any::<u32>(),
        moves in prop::collection::vec((any_rect(), 0u16..260, 0u16..260), 0..4),
        changed in prop::collection::vec(any_rect(), 0..6),
    ) {
        prop_assume!(a | 1 != b | 1);
        let screen = Rect::new(0, 0, w, h);
        let mut board = Board::new(w, h).unwrap();
        let mut damage = Damage::new(w, h).unwrap();
        board.take(&view(w, h, &noise(w, h, a)), &[screen], &mut damage);
        damage.clear();
        let mut truth = whole(&board);
        for (r, x, y) in moves {
            let m = Move { x, y, to: r };
            let before = truth.clone();
            let ok = board.moved(&m);
            prop_assert_eq!(ok, m.to.inside(w, h) && m.from().inside(w, h));
            if ok {
                for j in 0..usize::from(r.height) {
                    for i in 0..usize::from(r.width) {
                        let at = |x: u16, y: u16| ((usize::from(y) + j) * usize::from(w) + usize::from(x) + i) * 4;
                        let (s, d) = (at(x, y), at(r.x, r.y));
                        truth[d..d + 4].copy_from_slice(&before[s..s + 4]);
                    }
                }
            }
        }
        prop_assert_eq!(&whole(&board), &truth);
        let new = noise(w, h, b);
        for r in &changed {
            let r = r.cut(screen);
            for y in r.y..r.y + r.height {
                let s = (usize::from(y) * usize::from(w) + usize::from(r.x)) * 4;
                let e = s + usize::from(r.width) * 4;
                truth[s..e].copy_from_slice(&new[s..e]);
            }
        }
        prop_assert!(board.take(&view(w, h, &new), &changed, &mut damage));
        prop_assert_eq!(&whole(&board), &truth);
        for r in &changed {
            let r = r.cut(screen);
            prop_assert!(r.is_empty() || damage.touches(r));
        }
        let mut out = Vec::new();
        damage.take(screen, &mut out);
        prop_assert!(damage.is_empty() && out.len() <= damage.most());
        for r in &out {
            prop_assert!(r.inside(w, h) && !r.is_empty() && r.x % TILE == 0 && r.y % TILE == 0);
        }
    }

    /// Nothing outside, no overflow, whatever the numbers.
    #[test]
    fn rectangles_never_overflow(a in any_rect(), b in any_rect(), c in any::<[i32; 4]>()) {
        let cut = a.cut(b);
        prop_assert_eq!(cut, b.cut(a));
        prop_assert!(cut.area() <= a.area().min(b.area()));
        prop_assert!(Rect::from_corners((c[0], c[1], c[2], c[3]), 300, 200).inside(300, 200));
        let mut d = Damage::new(300, 200).unwrap();
        d.mark(a);
        prop_assert_eq!(!d.is_empty(), a.touches(Rect::new(0, 0, 300, 200)));
        let mut out = Vec::new();
        d.take(b, &mut out);
        prop_assert!(!d.touches(b));
    }
}
